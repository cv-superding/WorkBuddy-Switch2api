//! OpenAI 兼容的 API 反代（把 Switch 管理的账号包装成 `/v1/chat/completions`）。
//!
//! 设计要点：
//! - 与 Switch 共用同一份账号库（`accounts.json`）与同一套刷新逻辑，
//!   所以不存在「两个进程各自刷新同一个 refresh token」的问题；
//! - 出站强制 `stream: true`（与上游一致），客户端要非流式时在本地聚合；
//! - 账号选择：健康账号轮转，失败的号冷却一段时间后自动回到池子。

use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use chrono::{FixedOffset, Local, NaiveDateTime, TimeZone, Timelike};

use super::account::{is_envelope, load_accounts};
use super::config::{home_dir, now_ms};
use super::edition::{desktop_user_agent, desktop_version, edition_of, Edition};
use super::official;
use super::refresh::refresh_account_token;
use super::sse::SseDecoder;

#[path = "proxy_config.rs"]
mod proxy_config;

const CONFIG_FILE: &str = "proxy.json";
/// 国内版 **chat** 上游基址：官方桌面端 `product.json` 的 `endpoint` 与 5.8.3
/// 真机抓包都是 `https://www.workbuddy.cn`。
///
/// 🔴 `www.codebuddy.cn` / `copilot.tencent.com` 是 CodeBuddy IDE / CLI 的入口。
/// 拿 WorkBuddy 的 token 去打这两个域名、再配 `X-IDE-*` 头族，会被上游按
/// 「非官方桌面端形态」识别：**首条请求放行，随后整个会话连同 refresh token
/// 一起吊销**（issue #11，APISIX HTML 401 → 12153 `refresh token revoked`）。
/// 同类项目已用同一套形态修复并验证（TraeWorkAssistant#278 / PR #279）。
const CN_CHAT_ENDPOINT: &str = "https://www.workbuddy.cn";
/// 国内版 chat 请求的 `X-Domain`：必须与 chat host 一致，官方桌面端固定这个值。
const CN_CHAT_DOMAIN: &str = "www.workbuddy.cn";
/// token 剩余有效期小于该值时先刷新再出站。
const REFRESH_MARGIN_MS: i64 = 2 * 60 * 60 * 1000;
/// 单账号失败后的冷却时间。
const COOLDOWN: Duration = Duration::from_secs(120);

/// 账号被上游**风控限制**（`11140`）后的**起始**冷却时长：3 小时。
///
/// 🔴🔴 这里曾经写死 6 小时，后来按「腾讯云开发者社区说停 2~4 小时」改成 3 小时 ——
/// **社区那个口径对本案不成立**。2026-10-29 实测：
/// - 同一账号换出口 IP（走代理）仍然 403 ⇒ 与 IP 无关，绑的是账号
/// - 用户反馈已等 **2 天**仍未恢复 ⇒ 不是「几小时自解」那类内容安全临时抖动
/// - 8 个国际号里 5 个可测的**全部** 403 ⇒ 更像批量标记，而非单次误触
///
/// 所以改成**递增冷却**：3h → 6h → 12h → 24h（封顶）。
/// 好处是既保留「万一真自愈了」的自动回池能力，又不会在长时间受限的号上
/// 每 3 小时白撞一次（反复重试被认为会加重风控评分）。
/// 一旦该号成功出字，计数清零，下次再被限重新从 3 小时起步。
const RESTRICTED_COOLDOWN_BASE: Duration = Duration::from_secs(3 * 60 * 60);
/// 递增冷却的上限：24 小时。
const RESTRICTED_COOLDOWN_MAX: Duration = Duration::from_secs(24 * 60 * 60);

// ---------------------------------------------------- 池策略（对齐社区实现）
//
// 参数取自开源实现 `dsh-workbuddy2api` 的池策略（2026-10 版本），
// 它那套值是在真实风控下趟出来的，不是拍脑袋：
//
// | 项 | 值 |
// |---|---|
// | 会话粘性 | 同一会话固定一个号，TTL 30 分钟滚动续期 |
// | 并发上限 | 单号 3 / 国际版号 2 / 整池 8 |
// | 限流 429 | 600s 基数指数退避，封顶 2h，**已在冷却中不翻倍** |
// | 5xx | 连续 3 次熔断，30m 起翻倍封顶 6h |
//
// 我们原来的选号只有一个 cursor 轮转：多账号在同一 IP 上高频互换，
// 正是风控判定「账号共享/批量使用」最典型的形状 —— 2026-10-29 国际版
// 5/5 号被批量限制（11140）大概率与之相关。这一组参数就是针对它。

/// 会话粘性 TTL：同一会话在这段时间内固定用同一个账号，到期滚动续期。
///
/// 为什么要粘：同一段对话在多个账号之间跳，等于「一个人一会儿在上海一会儿在纽约」，
/// 既是风控的异常信号，也会让上游的会话态/缓存失效。
const STICKY_TTL: Duration = Duration::from_secs(30 * 60);

/// 单账号在途请求上限（国际版号更保守：号少、风控更敏感）。
const MAX_INFLIGHT_DOMESTIC: u32 = 3;
const MAX_INFLIGHT_INTERNATIONAL: u32 = 2;
/// 整池在途上限。
const MAX_INFLIGHT_POOL: u32 = 8;

/// 429 软冷却基数与封顶。
const RATE_LIMIT_BASE: Duration = Duration::from_secs(600);
const RATE_LIMIT_MAX: Duration = Duration::from_secs(2 * 60 * 60);

/// 5xx 熔断：连续失败达到阈值即断开，时长翻倍、封顶 6 小时。
const BREAKER_THRESHOLD: u32 = 3;
const BREAKER_BASE: Duration = Duration::from_secs(30 * 60);
const BREAKER_MAX: Duration = Duration::from_secs(6 * 60 * 60);

/// 单个请求内**换号重试**的最大次数。
///
/// 只在上游返回「可换号解决」的错误时用（429 / 5xx）；
/// 参数错误、内容被拦这类客户端错误直接透传，换号只会浪费别的账号。
const MAX_ACCOUNT_RETRY: usize = 2;

/// 上游**连接层**失败（DNS 解析不了 / 超时 / 连接被拒绝 / TLS 重置）的最大重试次数。
///
/// 🔴 连接层失败**不是账号的问题**，绝不能拿它去冷却账号。
/// 以前这里无条件 `mark_failed`，于是网络一抖就把整池冻 120 秒：
/// 国际版只有 3 个号，几下就冻空 ⇒ 客户端收到
/// `503 国际版的账号当前都不可用（冷却中，或需要重新登录）`，过两分钟又好了，
/// 然后网络再抖 → 再冻 —— 表现为「一会儿报错停下来、一会儿又能用」反复横跳。
/// （2026-10-11 与 `refresh.rs` 里 `code=-1` 那个坑同源。）
///
/// 2026-10-26 从 **1 次** 提到 3 次：用户看到客户端打出
/// `502: error sending request for url (https://www.workbuddy.ai/v2/chat/completions)`
/// 连续 5 次，以为账号被封了 —— 其实只是直连线路在抖（当时 socket 探测 191ms 正常，
/// 过几分钟自行恢复）。反代**走直连、不读系统代理**，线路一抖就只有这一条路可走，
/// 只重试 1 次太浅，容易把瞬时抖动放大成「全线故障」的观感。
const MAX_TRANSPORT_RETRY: usize = 3;

/// 连接层失败的退避梯度：400ms → 1s → 2s。
///
/// 不取更长：这是在**等网络**，不是等上游处理；客户端（ARTEX / zcode / DSH）
/// 自己还有外层重试，反代这边拖太久只会让用户觉得「卡住了」。
const TRANSPORT_RETRY_BACKOFF_MS: [u64; MAX_TRANSPORT_RETRY] = [400, 1_000, 2_000];

/// 入站「思考强度」相关字段名，原样透传给上游。
///
/// 🔴 上游真正认的是 `reasoning_effort`（实测：加它之后 `deepseek-v4-pro` /
/// `deepseek-v4.1-flash` 立即开始返回 `reasoning_content` 与非零 `reasoning_tokens`；
/// 而 `thinking`（含 `budget_tokens`）与 `enable_thinking` 上游一律忽略）。
/// 其余几个是 pi-ai 按 `compat.thinkingFormat` 可能发出的其它拼写，一并透传，
/// 免得换个客户端又踩一遍「参数被吃掉」。
const REASONING_PASSTHROUGH: &[&str] = &[
    "reasoning_effort",
    "thinking",
    "reasoning",
    "enable_thinking",
    "chat_template_kwargs",
];

/// 标准采样 / 输出控制参数，**原样透传**。
///
/// 🔴 这些以前全被丢掉（`build_upstream_body` 只转 model/messages/stream/
/// temperature/top_p/max_tokens/tools），后果是「客户端设了等于没设」：
/// JSON 模式不生效、stop 序列不生效、`seed` 不可复现、Agent 无法禁止并行工具调用。
///
/// 实测（2026-10-21，国内版 `codebuddy.cn`，假模型 oracle：
/// 过校验 → `11102 model not found`）：下面每一个上游都接受，无一报 11101。
/// 所以丢弃它们没有收益，只是静默降级。
const PASSTHROUGH_PARAMS: &[&str] = &[
    "temperature",
    "top_p",
    "max_tokens",
    "stop",
    "frequency_penalty",
    "presence_penalty",
    "response_format",
    "parallel_tool_calls",
    "seed",
    "stream_options",
    "user",
    "logprobs",
    "top_logprobs",
];

/// 需要从 system prompt 里抹掉的**第三方 agent 身份声明**。
///
/// 社区实测（2026-10-21，群友反馈）：腾讯风控会识别系统提示词里固定的
/// 「DeepSeek Harness」身份声明，命中就把整条请求判成 `11128 unapproved channel`；
/// DSH 自带 `includeHarnessIdentity` 开关，关掉它（或把声明从提示词里删掉）即可恢复。
///
/// 🔴 2026-10-28 起**国内版**也按「指令文本指纹」拦 11128
/// （同为开源实现 `dsh-workbuddy2api` 的实测结论，与本机现象一致）：
/// `system` / `developer` / **`assistant` 历史** 里出现 `DeepSeek Harness`
/// 就整条拒；`user` / `tool` 消息里的品牌名不触发。
///
/// 因此清洗**不能只在 11128 自愈时做**（那样每个新会话都要先撞一次 400），
/// 必须在默认路径对国内版主动执行 —— 见 [`neutralize_domestic_fingerprints`]。
///
/// 替换词取 **`DeepSeek`** 而不是整段删掉或换成 `Assistant`：
/// 它就是原短语的前缀，「powered by DeepSeek Harness」→「powered by DeepSeek」
/// 语义零损失；换成 `Assistant` 会出现「powered by Assistant」这种病句。
const IDENTITY_DECLARATIONS: &[&str] = &[
    "DeepSeek Harness",
    "deepseek-harness",
    "DeepSeek-Harness",
];

/// 把 system 文本里的第三方身份声明替换成中性称呼（ASCII 大小写不敏感）。
///
/// 返回 `None` = 没有命中，调用方不必改动原串。
///
/// 实现按**字节**逐位比较、按 `char` 步进：既不破坏 UTF-8 边界，
/// 也不需要为大小写转换预先做整串 lower（那样会改变字节偏移）。
fn strip_identity_declarations(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut hit = false;
    'outer: while i < bytes.len() {
        for phrase in IDENTITY_DECLARATIONS {
            let p = phrase.as_bytes();
            if i + p.len() <= bytes.len()
                && bytes[i..i + p.len()]
                    .iter()
                    .zip(p.iter())
                    .all(|(a, b)| a.eq_ignore_ascii_case(b))
            {
                out.push_str("DeepSeek");
                i += p.len();
                hit = true;
                continue 'outer;
            }
        }
        // 未命中：按完整字符推进一步（保证落在 UTF-8 边界上）
        let ch = text[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    if hit {
        Some(out)
    } else {
        None
    }
}

/// 把**被空格包围的裸 `@`** 换成全角 `＠`，返回 `None` 表示没命中。
///
/// 国内版 11128 的第二道判据（2026-10-28，见 [`IDENTITY_DECLARATIONS`]）：
/// 同一条消息里出现**裸 `@` 提及**（两侧都是空格）且同时出现
/// 「`@` 前缀是路径」那段说明 → 拒。
///
/// 只动 ` @ ` 这一种形态，因此：
/// - `@file`、`@scope/pkg`（@ 在词首，前面不是空格）→ 不动
/// - `someone@example.com`（两侧无空格）→ 不动
/// - `@"..."`（后面不是空格）→ 不动
///
/// 全角 `＠` 在语义上与 `@` 等价，模型读到不会误解，但不再命中该指纹。
fn neutralize_bare_at(text: &str) -> Option<String> {
    if !text.contains(" @ ") {
        return None;
    }
    Some(text.replace(" @ ", " ＠ "))
}

/// 非用户文本里的第三方客户端**自述句**（上游按「你是 XX 客户端」判非官方渠道）。
///
/// 只改身份句本身，**不动行为指令**（工具用法 / 环境说明 / 任务规则原样保留）。
/// user / tool 内容不在此列 —— 那是用户数据，改了会让模型看到与磁盘不一致的内容。
fn strip_client_identity_phrases(text: &str) -> Option<String> {
    let mut out = text.to_string();
    let mut hit = false;
    for (from, to) in [
        (
            "You are ZCode, an interactive agent",
            "You are a helpful AI assistant.",
        ),
        (
            "You are an interactive agent in TraeCode",
            "You are an interactive agent",
        ),
        (
            "Sisyphus-Junior - Focused executor from OhMyOpenCode",
            "Sisyphus-Junior - Focused executor",
        ),
        // Claude Code 的环境注入片段。上游按「长前缀 + 这句」的组合判非官方渠道；
        // 只把 `Main` 换成 `Default`，语义与分支信息都不丢。
        (
            "Main branch (you will usually use this for PRs)",
            "Default branch (you will usually use this for PRs)",
        ),
    ] {
        if out.contains(from) {
            out = out.replace(from, to);
            hit = true;
        }
    }
    // Claude Code / Codex CLI 的自述句整句替换（到句号或换行为止）。
    for prefix in [
        "You are Claude Code",
        "You are a coding agent running in the Codex CLI",
    ] {
        if let Some(next) = replace_identity_sentence(&out, prefix) {
            out = next;
            hit = true;
        }
    }
    if hit {
        Some(out)
    } else {
        None
    }
}

/// 通用「自我介绍 + 来源」句式：
/// `You are [an] <≤3 个修饰词> [agent|assistant|model|AI|LLM] powered by/built on/…`
///
/// 上游把这种句式当成非官方客户端（单独的品牌词反而放行），因此整句换成中性句。
/// 动词窗口限 300 字节、修饰词限 3 个，避免误伤
/// `You are free to use tools built by ...` 这类动宾句。
fn strip_generic_identity_sentences(text: &str) -> Option<String> {
    const VERBS: &[&str] = &[
        "powered by",
        "built on",
        "built by",
        "created by",
        "developed by",
        "made by",
        "trained by",
    ];
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    // cursor = 已经写进 out 的位置；scan = 当前搜索位置。两者必须分开：
    // 候选句没命中时只推进 scan，否则末尾补写会连同前面的正文一起丢掉。
    let mut cursor = 0usize;
    let mut scan = 0usize;
    let mut hit = false;
    while let Some(rel) = lower[scan..].find("you are") {
        let start = scan + rel;
        let prev_ok = start == 0
            || !text[..start]
                .chars()
                .next_back()
                .map(|c| c.is_alphanumeric())
                .unwrap_or(false);
        let after = start + "you are".len();
        let boundary_ok = text[after..]
            .chars()
            .next()
            .map(|c| c.is_whitespace())
            .unwrap_or(false);
        if !prev_ok || !boundary_ok {
            scan = after;
            continue;
        }
        let window_end = cut_at(text, (after + 300).min(text.len()));
        let window = &text[after..window_end];
        let line_end = window.find('\n').unwrap_or(window.len());
        let clause = &window[..line_end];
        let clause_lower = clause.to_ascii_lowercase();
        let mut best: Option<(usize, usize)> = None;
        for verb in VERBS {
            if let Some(p) = clause_lower.find(verb) {
                if best.map(|(bp, _)| p < bp).unwrap_or(true) {
                    best = Some((p, verb.len()));
                }
            }
        }
        let Some((verb_pos, verb_len)) = best else {
            scan = after;
            continue;
        };
        if !is_identity_sentence_prefix(clause[..verb_pos].trim()) {
            scan = after;
            continue;
        }
        let tail = &clause[verb_pos + verb_len..];
        let end_rel = sentence_end(tail).unwrap_or(tail.len());
        let end = after + verb_pos + verb_len + end_rel;
        out.push_str(&text[cursor..start]);
        out.push_str("You are a helpful AI assistant.");
        cursor = end;
        scan = end;
        hit = true;
    }
    if !hit {
        return None;
    }
    out.push_str(&text[cursor..]);
    Some(out)
}

/// `prefix` 是否形如「冠词 + 0~3 个修饰词 + 可选身份名词」。
fn is_identity_sentence_prefix(prefix: &str) -> bool {
    let mut words: Vec<&str> = prefix
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| c == ',' || c == ':'))
        .filter(|w| !w.is_empty())
        .collect();
    if words.first().map(|w| {
        w.eq_ignore_ascii_case("a") || w.eq_ignore_ascii_case("an") || w.eq_ignore_ascii_case("the")
    }) == Some(true)
    {
        words.remove(0);
    }
    let noun = words
        .last()
        .map(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "agent" | "assistant" | "model" | "ai" | "llm"
            )
        })
        .unwrap_or(false);
    words.len() - usize::from(noun) <= 3
}

/// 句号后必须跟空白（或到句尾）才算句子结束，避免切在 `v1.2` 这类小数上。
fn sentence_end(tail: &str) -> Option<usize> {
    for (i, b) in tail.bytes().enumerate() {
        if b == b'.' {
            let next = tail[i + 1..].chars().next();
            if next.map(|c| c.is_whitespace()).unwrap_or(true) {
                return Some(i + 1);
            }
        }
    }
    None
}

/// 把从 `prefix` 开始、到下一个句号/换行为止的整句换成中性自述。
///
/// 找不到句号/换行、或句子超过 800 字节时，只替换 `prefix` 本身 —— 避免把
/// 后面整段行为指令一起吞掉。
fn replace_identity_sentence(text: &str, prefix: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    let needle = prefix.to_ascii_lowercase();
    let pos = lower.find(&needle)?;
    let tail = &text[pos..];
    let end = match (tail.find('.').map(|i| i + 1), tail.find('\n')) {
        (Some(dot), Some(nl)) => Some(dot.min(nl)),
        (Some(dot), None) => Some(dot),
        (None, Some(nl)) => Some(nl),
        (None, None) => None,
    }
    .filter(|end| *end <= 800)
    .unwrap_or(prefix.len());
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..pos]);
    out.push_str("You are a helpful AI assistant.");
    out.push_str(&tail[end..]);
    Some(out)
}

/// 删掉 Claude Code 2.1.37+ 注入在 system 首部的**计费归因头**。
///
/// 上游把 `x-anthropic-billing-header` / `...-hdr` 当保留关键字，出现即
/// `11128 unapproved channel`。整行删除（值里可能还有 `cch=` 等参数，
/// 只删到分号会把键名留在出站文本里）。
fn strip_billing_header_lines(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut hit = false;
    for line in text.split_inclusive('\n') {
        let lower = line.trim_start().to_ascii_lowercase();
        if lower.starts_with("x-anthropic-billing-header:")
            || lower.starts_with("x-anthropic-billing-hdr:")
        {
            hit = true;
            continue;
        }
        out.push_str(line);
    }
    if hit {
        Some(out)
    } else {
        None
    }
}

/// 非用户文本里的客户端品牌词（ZCode / DSH）。
///
/// 只处理 system / developer 与工具描述；assistant 历史里的品牌词可能是事实内容，
/// 只做身份句清洗，不做全量替换。
fn replace_client_brand(text: &str) -> Option<String> {
    let mut out = text.to_string();
    let mut hit = false;
    if out.contains("ZCode") {
        out = out
            .replace("ZCode's", "the assistant's")
            .replace("ZCode", "the assistant");
        hit = true;
    }
    // DSH 是 DeepSeek Harness 的缩写。DSH 内置工具的 description 由客户端自己
    // 注入，用户侧插件改不到；国内版网关会把含 DSH 特征的完整请求判成非官方
    // 渠道（issue #9）。这里只在 system/developer 与工具描述里做中性化替换，
    // 不碰 user/tool 消息与 assistant 历史。
    if out.contains("DSH") || out.contains("engines.dsh") {
        out = out
            .replace("DSH's", "the client's")
            .replace("engines.dsh", "engines.client")
            .replace("DSH", "client");
        hit = true;
    }
    if hit {
        Some(out)
    } else {
        None
    }
}

/// 非用户文本的客户端身份清洗总入口。`brand = true` 时连品牌词一起替换。
fn neutralize_client_identity(text: &str, brand: bool) -> Option<String> {
    let mut out = text.to_string();
    let mut hit = false;
    if let Some(v) = strip_client_identity_phrases(&out) {
        out = v;
        hit = true;
    }
    if let Some(v) = strip_generic_identity_sentences(&out) {
        out = v;
        hit = true;
    }
    if let Some(v) = strip_billing_header_lines(&out) {
        out = v;
        hit = true;
    }
    if brand {
        if let Some(v) = replace_client_brand(&out) {
            out = v;
            hit = true;
        }
    }
    if hit {
        Some(out)
    } else {
        None
    }
}

/// **国内版**出站前的主动清洗：抹掉渠道校验会认的「指令文本指纹」。
///
/// 为什么必须主动做（而不是等 11128 再自愈）：
/// 自愈是在**已经撞墙之后**才发生，每个新会话都要多花一次 400 + 一次重发；
/// 而且自愈只对 `unapproved channel` 变体生效，对「文本指纹」这一道命中不了。
///
/// 清洗范围严格对齐上游实测判据：
/// - 角色：`system` / `developer` / `assistant`（**assistant 历史也被扫描**，
///   否则「上一轮提到过品牌名」会让后续每一轮都复发）
/// - 载体：字符串 content、multipart 的 text 块、以及 tool 的 description
/// - `user` / `tool` 内容不动（实测不触发，改了反而有损用户内容）
fn neutralize_domestic_fingerprints(messages: &mut Value, degraded: &mut Vec<String>) {
    let Some(arr) = messages.as_array_mut() else {
        return;
    };
    let mut hits = 0usize;
    for item in arr.iter_mut() {
        let role = item.get("role").and_then(Value::as_str).unwrap_or("");
        if !matches!(role, "system" | "developer" | "assistant") {
            continue;
        }
        // 提前算成 bool：后面要 get_mut(item)，不能再持有 role 的借用。
        let is_system_prompt = matches!(role, "system" | "developer");
        let Some(content) = item.get_mut("content") else {
            continue;
        };
        match content {
            Value::String(s) => {
                let mut next = s.clone();
                // 先摘 DSH 工具指导段（按空行整段判断），再做单点替换；
                // 顺序反了的话裸 @ 变全角 ＠ 会破坏段落锚点。
                if is_system_prompt {
                    if let Some(v) = strip_dsh_tool_guidance(&next) {
                        next = v;
                        hits += 1;
                    }
                }
                if let Some(v) = strip_identity_declarations(&next) {
                    next = v;
                    hits += 1;
                }
                if let Some(v) = neutralize_bare_at(&next) {
                    next = v;
                    hits += 1;
                }
                if let Some(v) = neutralize_client_identity(&next, is_system_prompt) {
                    next = v;
                    hits += 1;
                }
                *s = next;
            }
            Value::Array(parts) => {
                for part in parts.iter_mut() {
                    // 先拷成 owned String 再写回：避免同时持有只读借用与可变借用。
                    let Some(mut next) = part
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                    else {
                        continue;
                    };
                    if is_system_prompt {
                        if let Some(v) = strip_dsh_tool_guidance(&next) {
                            next = v;
                            hits += 1;
                        }
                    }
                    if let Some(v) = strip_identity_declarations(&next) {
                        next = v;
                        hits += 1;
                    }
                    if let Some(v) = neutralize_bare_at(&next) {
                        next = v;
                        hits += 1;
                    }
                    if let Some(v) = neutralize_client_identity(&next, is_system_prompt) {
                        next = v;
                        hits += 1;
                    }
                    part["text"] = Value::String(next);
                }
            }
            _ => {}
        }
    }
    if hits > 0 {
        degraded.push(format!("国内版渠道指纹清洗 {hits} 处"));
    }
}

/// DSH（DeepSeek Harness）部署指令里会被国内版 11128 判成「非官方渠道」的
/// **文件工具指导段落**（issue #9）。
///
/// 上游按「指令文本指纹」识别第三方 agent 框架：persona + read / apply_patch /
/// glob / grep 等文件工具说明会被拦；任务跟踪 / Bash / CUA 等其余段落放行。
/// 因此按空行切段、整段摘掉命中的指导段，保留 persona 与其余段落。
///
/// 强特征（DSH 特有的措辞）命中至少一段才动手，避免误伤普通系统提示词里
/// 只写了「Read a file before editing」之类通用句子的情况。
const DSH_TOOL_STRONG_MARKERS: &[(&str, &str)] = &[
    (
        "tokens prefixed with",
        "are paths the user explicitly referenced",
    ),
    ("non-zero exits are reported as", "[exit code: n]"),
    ("use the read tool", "not shell commands like cat"),
    ("prefer apply_patch over separate edit calls", ""),
    ("use the glob tool", "not shell find"),
    ("use the grep tool", "not shell grep"),
];

/// 弱特征：只有与强特征同时出现（说明整条 system 就是 DSH 的部署指令）才摘。
const DSH_TOOL_WEAK_MARKERS: &[(&str, &str)] = &[
    ("read an existing file before overwriting it with write", ""),
    ("read a file before editing it unless you just created", ""),
];

fn matches_tool_marker(paragraph_lower: &str, markers: &[(&str, &str)]) -> bool {
    markers.iter().any(|(anchor, extra)| {
        paragraph_lower.contains(anchor) && (extra.is_empty() || paragraph_lower.contains(extra))
    })
}

fn is_dsh_tool_guidance(paragraph: &str) -> bool {
    let lower = paragraph.to_ascii_lowercase();
    matches_tool_marker(&lower, DSH_TOOL_STRONG_MARKERS)
        || matches_tool_marker(&lower, DSH_TOOL_WEAK_MARKERS)
}

/// 摘掉 DSH 文件工具指导段落，返回 `None` 表示没有命中（原样放行）。
///
/// 只在整条 system 至少命中一段强特征时才处理；摘完为空则不动（不能把
/// system prompt 整条清空）。
fn strip_dsh_tool_guidance(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n");
    let paragraphs: Vec<&str> = normalized.split("\n\n").collect();
    let has_strong = paragraphs.iter().any(|p| {
        matches_tool_marker(&p.to_ascii_lowercase(), DSH_TOOL_STRONG_MARKERS)
    });
    if !has_strong {
        return None;
    }
    let mut dropped = 0usize;
    let kept: Vec<&str> = paragraphs
        .into_iter()
        .filter(|p| {
            if is_dsh_tool_guidance(p) {
                dropped += 1;
                false
            } else {
                true
            }
        })
        .collect();
    if dropped == 0 {
        return None;
    }
    let cleaned = kept.join("\n\n");
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return None;
    }
    Some(cleaned.to_string())
}

/// 工具声明收敛成官方 Chat Completions 形态：
/// `{"type":"function","function":{name,description,parameters[,strict]}}`。
///
/// 老客户端可能把 `{name, description, parameters}` 直接放在根层；上游只认
/// 包了一层的 `function` 结构。ZCode / Codex 这类现代客户端的结构本来就对，
/// 此函数对它们是 no-op。
fn normalize_tools_shape(tools: &mut Value, degraded: &mut Vec<String>) {
    let Some(arr) = tools.as_array_mut() else {
        return;
    };
    let mut changed = false;
    for tool in arr.iter_mut() {
        let Some(obj) = tool.as_object_mut() else {
            continue;
        };
        if !obj.contains_key("function") {
            let Some(name) = obj.get("name").and_then(Value::as_str) else {
                continue;
            };
            let mut func = serde_json::Map::new();
            func.insert("name".to_string(), json!(name));
            for key in ["description", "parameters", "strict"] {
                if let Some(v) = obj.get(key) {
                    func.insert(key.to_string(), v.clone());
                }
            }
            obj.clear();
            obj.insert("type".to_string(), json!("function"));
            obj.insert("function".to_string(), Value::Object(func));
            changed = true;
        } else if obj.get("type").and_then(Value::as_str) != Some("function") {
            obj.insert("type".to_string(), json!("function"));
            changed = true;
        }
    }
    if changed {
        degraded.push("tools-shape".to_string());
    }
}

/// 工具描述同样在扫描范围内（`tools[].function.description`）。
fn neutralize_domestic_tool_descriptions(tools: &mut Value, degraded: &mut Vec<String>) {
    let Some(arr) = tools.as_array_mut() else {
        return;
    };
    let mut hits = 0usize;
    for tool in arr.iter_mut() {
        let Some(mut next) = tool
            .get("function")
            .and_then(|f| f.get("description"))
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            continue;
        };
        if let Some(v) = strip_identity_declarations(&next) {
            next = v;
            hits += 1;
        }
        if let Some(v) = neutralize_bare_at(&next) {
            next = v;
            hits += 1;
        }
        if let Some(v) = neutralize_client_identity(&next, true) {
            next = v;
            hits += 1;
        }
        tool["function"]["description"] = Value::String(next);
    }
    if hits > 0 {
        degraded.push(format!("国内版工具描述清洗 {hits} 处"));
    }
}

/// 最大强度归一化（11128 自愈重试用，见 [`build_upstream_body_ex`]）。
///
/// 上游对「负载是不是官方客户端发的」有一套**不公开**的规则，且会随策略变动：
/// 2026-10-09 判环境注入块（`gitStatus:`）、2026-10-17 判 `developer` 角色，
/// 2026-10-21 再测前者已放行、只剩后者。既然规则会漂，就留一条「全部收敛」的退路：
/// 收到 `unapproved channel` 时用这个函数重造一份最保守的请求再试一次。
///
/// 三件事：
/// 1. **角色收敛** —— 只保留 `system` / `user` / `assistant` / `tool`，
///    其它一律按 `system` 处理（`developer` 及其它未知别名）。
/// 2. **去掉 `name`** —— 部分客户端在这里写 agent 名，属于身份声明。
/// 3. **内容块拍平** —— 数组 content 合并成一个字符串，避开多块解析差异。
fn sanitize_messages_aggressive(messages: &mut Value, degraded: &mut Vec<String>) {
    let Some(arr) = messages.as_array_mut() else {
        return;
    };
    let mut touched = false;
    for m in arr.iter_mut() {
        // 1. 角色收敛
        let role = m.get("role").and_then(Value::as_str).unwrap_or("").to_string();
        let mapped = match role.as_str() {
            "system" | "user" | "assistant" | "tool" => None,
            // developer 及其它未知角色 → system（语义最接近，且上游认识）
            _ => Some("system"),
        };
        if let Some(new_role) = mapped {
            m["role"] = Value::String(new_role.to_string());
            touched = true;
        }
        // 2. 去掉 name
        if m.as_object().map(|o| o.contains_key("name")).unwrap_or(false) {
            if let Some(o) = m.as_object_mut() {
                o.remove("name");
            }
            touched = true;
        }
        // 3. 内容块拍平成字符串
        if let Some(parts) = m.get("content").and_then(Value::as_array) {
            let flat: String = parts
                .iter()
                .filter_map(|p| {
                    p.get("text")
                        .and_then(Value::as_str)
                        .or_else(|| p.as_str())
                        .map(str::to_string)
                })
                .collect::<Vec<_>>()
                .join("\n");
            m["content"] = Value::String(flat);
            touched = true;
        }
        // 4. 抹掉第三方 agent 身份声明（见 IDENTITY_DECLARATIONS）。
        //    只对 system 生效 —— 用户消息里的同名词是正常内容，不该动。
        if m.get("role").and_then(Value::as_str) == Some("system") {
            if let Some(text) = m.get("content").and_then(Value::as_str) {
                if let Some(cleaned) = strip_identity_declarations(text) {
                    m["content"] = Value::String(cleaned);
                    touched = true;
                }
            }
        }
    }
    if touched {
        degraded.push("aggressive-normalize".to_string());
    }
}

/// 把 `tool_choice` 归一成上游认识的形式（**只吃字符串**）。
///
/// 🔴 OpenAI 规范里 `tool_choice` 允许对象：
/// `{"type":"function","function":{"name":"f"}}`。
/// 上游对这个对象形式直接 400：
/// `11101 Unmarshal chat params failed with error: json: cannot unmarshal object …`
/// （2026-10-21 实测）。而**函数名字符串 `"f"` 上游是接受的**，
/// 所以对象形式可以无损降级成「函数名」——强制调用语义完整保留。
///
/// 返回 `None` = 无法安全转换，调用方应**丢弃**该字段（发过去只会 400）。
fn normalize_tool_choice(v: &Value) -> Option<Value> {
    match v {
        // 字符串（"auto" / "none" / "required" / 函数名）上游原样接受。
        Value::String(s) if !s.trim().is_empty() => Some(v.clone()),
        Value::Object(map) => {
            let ty = map.get("type").and_then(Value::as_str).unwrap_or("");
            match ty {
                // 指定函数 → 用函数名（上游接受的字符串形式，语义最接近）。
                "function" => Some(
                    map.get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(|name| json!(name))
                        .unwrap_or_else(|| json!("required")),
                ),
                "auto" | "none" | "required" => Some(json!(ty)),
                // Anthropic 的 {"type":"any"} / {"type":"tool"} 语义
                "any" => Some(json!("required")),
                "tool" => map
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|n| json!(n))
                    .or_else(|| Some(json!("required"))),
                // allowed_tools 之类：退化成 auto，别把请求打死。
                "allowed" | "allowed_tools" => Some(json!("auto")),
                _ => None,
            }
        }
        _ => None,
    }
}
/// 单次请求体上限。
///
/// axum 默认只给 2 MB（`DEFAULT_LIMIT`），长上下文会话（几十万 token）序列化后
/// 很容易超过，会被直接 413 掉、且报错信息里看不到原因。这里显式放宽到 64 MB：
/// 足以容纳百万级 token 的上下文，同时仍留一个防止内存被打爆的上界。
const MAX_REQUEST_BODY: usize = 64 * 1024 * 1024;

// ---------------------------------------------------------------- 配置

/// 一个版本的接入点：**监听地址、鉴权 key、开关三者各自独立**。
///
/// 为什么必须分开：国内版（`.workbuddy` / `www.codebuddy.cn`）与国际版
/// （`.workbuddy-ai` / `www.workbuddy.ai`）的**凭证与模型列表完全不互通** ——
/// 上游会校验 token 的 issuer，拿国内版的号去打国际版域名必然被拒。
/// 两边各给一个入口之后：
/// - 客户端按**端口**区分连哪一版，不再依赖「用模型名猜版本」；
/// - 两边各用一把 key，便于分别授权 / 撤销；
/// - `GET /v1/models` 只列本版本的模型，不会被另一版的模型误导。
/// 额外的 API Key：每一把可以限定可用模型（留空 = 不限）。
///
/// 场景：多客户端 / 多人共用同一个反代入口 —— 给 Codex 一把只能看 `deepseek*` 的 key，
/// 给朋友一把只放行某个模型的 key，出问题单独撤销，不用改主 key。
/// 主 key（`Endpoint::api_key`）仍然有效且拥有全权限。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ApiKeyEntry {
    #[serde(default)]
    pub key: String,
    /// 备注，只用于界面辨认（如「Codex」「同事」）。
    #[serde(default)]
    pub note: String,
    /// 允许的模型：支持 `*` 通配（`deepseek*` / `*flash` / `*`）；**空 = 不限制**。
    #[serde(default)]
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Endpoint {
    #[serde(default)]
    pub enabled: bool,
    /// `host:port`。留空时由 [`ProxyConfig::resolved`] 补成该版本的默认端口。
    #[serde(default)]
    pub listen: String,
    /// 主 key：留空 = 不鉴权（仅在 `127.0.0.1` 这类本机监听时才建议留空）。拥有全权限。
    #[serde(default)]
    pub api_key: String,
    /// 额外 key（可限定模型）；主 key 为空但这里有值也照样要求鉴权。
    #[serde(default)]
    pub api_keys: Vec<ApiKeyEntry>,
    /// 参与**这个入口**反代的 uid；留空 = 该版本的全部账号。
    ///
    /// 两个入口各存一份：国内版用哪几个号和国际版用哪几个号本来就是两个独立决定，
    /// 共用一个名单只会让人在两处改同一件事。
    #[serde(default)]
    pub accounts: Vec<String>,
    /// **额外放行**的模型：上游列表里没有、但本入口实测可用的。
    ///
    /// 🔴 为什么必须有它：上游的 `/v2/enterprises/personal/models` 是**给客户端 UI 看的展示列表**，
    /// 里面混着 `default-model` / `fast-model` / `primary-model` / `deep-model` 这类「模式名」，
    /// **不等于可用模型全集**。实测（2026-10-11）：`deepseek-v4.1-flash` 在国际版上游
    /// `/v2/chat/completions` 上是 200 成功的，却**完全不在国际版的列表里**
    /// （那 29 KB JSON 里 `"deepseek"` 出现 0 次）；反过来列表里的 `deep-model` 直发反而 11102。
    ///
    /// 版本防火墙是按列表判定归属的，于是这类「能用但没列出」的模型会被误判成另一版专属、
    /// 直接 400 掉。填进这里的模型：
    /// ① 会并入本入口 `GET /v1/models` 的返回；
    /// ② **跳过版本防火墙**（用户显式声明优先于自动推断）。
    #[serde(default)]
    pub extra_models: Vec<String>,
    /// **客户端模型别名**：`客户端写的名字 → 上游真实模型 ID`。
    ///
    /// Cursor / Claude Code / 一些 IDE 插件会把 `model` 写死（如 `gpt-4o`、
    /// `claude-4.6-sonnet-medium`），而上游只认自己的 ID。这里做一层入口内的
    /// 改写：请求进来先把 `model` 换成目标 ID，再走版本防火墙 / 选号 / 出站；
    /// 别名本身也会列进 `GET /v1/models`，客户端下拉里直接能看到。
    ///
    /// 同类项目（Buddy2api / workbuddy2api-panel）是硬编码一张别名表；我们改成
    /// 每个入口可配，跟着上游模型更新即可，不用发版。
    #[serde(default)]
    pub aliases: HashMap<String, String>,
    /// 积分保护阈值：某账号最近一次观察到的剩余积分 ≤ 该值时不派发（0 = 关闭）。
    /// 余额取「积分统计」的本地观察快照（`credit_usage_snapshots.json`），不实时查上游。
    #[serde(default)]
    pub min_credits: f64,
    /// 临期积分优先：打开后，首次分配的轮转顺序改为「最先到期的桶 → 桶内临期总量降序」。
    /// 默认关闭；关闭、快照过期、截止日非法时一律回退匀速轮转。
    #[serde(default)]
    pub expiry_priority: ExpiryPriorityConfig,
}

/// 临期积分优先的配置（入口级）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExpiryPriorityConfig {
    #[serde(default)]
    pub enabled: bool,
    /// 截止日 `YYYY-MM-DD`（按 Asia/Shanghai 自然日）。空 = 未设置。
    #[serde(default)]
    pub deadline: String,
    /// 当前反代在用账号的临期包剩余总量 ≤ 该值时，后台自动全量重扫临期榜；
    /// 同时作为扫描时剔除低余量临期包的阈值（≤ 0 表示不启用）。
    #[serde(
        default = "default_low_credit_threshold",
        skip_serializing_if = "is_default_low_credit_threshold"
    )]
    pub low_credit_threshold: f64,
}

fn default_low_credit_threshold() -> f64 {
    crate::modules::expiry_priority::DEFAULT_LOW_CREDIT_THRESHOLD
}

fn is_default_low_credit_threshold(value: &f64) -> bool {
    (*value - default_low_credit_threshold()).abs() < f64::EPSILON
}

impl Default for ExpiryPriorityConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            deadline: String::new(),
            low_credit_threshold: default_low_credit_threshold(),
        }
    }
}

impl Default for Endpoint {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: String::new(),
            api_key: String::new(),
            api_keys: Vec::new(),
            accounts: Vec::new(),
            extra_models: Vec::new(),
            aliases: HashMap::new(),
            min_credits: 0.0,
            expiry_priority: ExpiryPriorityConfig::default(),
        }
    }
}

/// 国内版入口的默认监听地址（沿用 v1 的默认值，老用户升级后地址不变）。
pub const DEFAULT_LISTEN_DOMESTIC: &str = "127.0.0.1:7863";
/// 国际版入口的默认监听地址。
pub const DEFAULT_LISTEN_INTERNATIONAL: &str = "127.0.0.1:7864";

/// 反代配置：**两个入口彼此独立** —— 各有开关、监听地址、API Key、账号名单。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    /// 国内版入口。
    #[serde(default)]
    pub domestic: Endpoint,
    /// 国际版入口。
    #[serde(default)]
    pub international: Endpoint,
    /// 反代**出网**代理：反代请求上游时走的代理，形如 `http://127.0.0.1:7897`。
    ///
    /// 留空 = **直连**（并且会显式关掉 reqwest 的“跟随环境变量代理”，
    /// 避免 GUI 从 shell 继承了 `HTTP_PROXY` 却没人知道）。
    /// `direct` / `none` 也视为直连，方便临时关掉。
    ///
    /// 为什么需要它：反代原来硬编码直连，直连线路一抖就整片 502
    /// （`error sending request for url (...)`），而用户本机往往已经有可用的
    /// 梯子。社区实现（buddy-proxy / workbuddy2api-hub）都做了「按号/按池固定出口」，
    /// 这里先提供**全局出口**这一档。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_proxy: Option<String>,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            domestic: Endpoint::default(),
            international: Endpoint::default(),
            upstream_proxy: None,
        }
    }
}

impl ProxyConfig {
    /// 实际生效的出网代理地址（`None` = 直连）。
    ///
    /// 优先级：配置文件 → 环境变量 `WB_UPSTREAM_PROXY`。
    /// `""` / `direct` / `none` 都按直连处理，方便临时关掉而不用删字段。
    pub fn effective_upstream_proxy(&self) -> Option<String> {
        let raw = self
            .upstream_proxy
            .clone()
            .or_else(|| std::env::var("WB_UPSTREAM_PROXY").ok())?;
        let v = raw.trim().to_string();
        if v.is_empty() || v.eq_ignore_ascii_case("direct") || v.eq_ignore_ascii_case("none") {
            None
        } else {
            Some(v)
        }
    }

    /// 给上游请求用的 client builder 套上出网策略。
    ///
    /// 🔴 未配置时必须显式 `.no_proxy()`：reqwest 默认会读 `HTTP_PROXY` /
    /// `HTTPS_PROXY` / `ALL_PROXY` 环境变量。GUI 应用从 shell 启动时会继承这些变量，
    /// 于是「我明明没配代理」却实际走了代理，行为不可预期、排查极难。
    /// 显式声明直连，配置说了算。
    pub fn apply_upstream_proxy(&self, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        match self.effective_upstream_proxy() {
            Some(url) => match reqwest::Proxy::all(&url) {
                Ok(p) => builder.proxy(p),
                // 地址写错不该让整个入口起不来：退回直连并留一条日志。
                Err(e) => {
                    eprintln!("[反代] 出网代理地址无效，已退回直连：{url} ({e})");
                    builder.no_proxy()
                }
            },
            None => builder.no_proxy(),
        }
    }

    /// 取某个版本的接入点。
    pub fn endpoint(&self, e: Edition) -> &Endpoint {
        match e {
            Edition::Domestic => &self.domestic,
            Edition::International => &self.international,
        }
    }

    /// 同上，可变引用。
    pub fn endpoint_mut(&mut self, e: Edition) -> &mut Endpoint {
        match e {
            Edition::Domestic => &mut self.domestic,
            Edition::International => &mut self.international,
        }
    }

    /// 把空着的监听地址补成该版本的默认端口。**读配置后必调** ——
    /// 配置文件里写 `"domestic": {"enabled": true}` 也是合法的，端口取默认值。
    pub fn resolved(mut self) -> Self {
        for e in Edition::ALL {
            let d = default_listen_of(e);
            let ep = self.endpoint_mut(e);
            if ep.listen.trim().is_empty() {
                ep.listen = d.to_string();
            }
        }
        self
    }

    /// 有没有任何一个入口被启用。
    pub fn any_enabled(&self) -> bool {
        Edition::ALL.iter().any(|&e| self.endpoint(e).enabled)
    }
}

/// 某版本的默认监听地址。
pub fn default_listen_of(e: Edition) -> &'static str {
    match e {
        Edition::Domestic => DEFAULT_LISTEN_DOMESTIC,
        Edition::International => DEFAULT_LISTEN_INTERNATIONAL,
    }
}

/// v1 时代的**扁平**配置：`{ enabled, listen, api_key, accounts }`。
///
/// 只用于读 —— 读到就迁移并立刻落盘（见 [`load_proxy_config`]）。
#[derive(Deserialize)]
struct LegacyConfig {
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    listen: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    accounts: Vec<String>,
}

/// v2 的过渡结构：已有两个入口，但账号名单还是**两边共用**的一份。
#[derive(Deserialize, Default)]
struct V2Endpoint {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    listen: String,
    #[serde(default)]
    api_key: String,
}

#[derive(Deserialize, Default)]
struct V2Config {
    #[serde(default)]
    domestic: V2Endpoint,
    #[serde(default)]
    international: V2Endpoint,
    #[serde(default)]
    accounts: Vec<String>,
}

impl ProxyConfig {
    /// v1 扁平配置 → 现行结构。
    ///
    /// 旧的 `listen` / `api_key` / `enabled` / `accounts` 归到**国内版**（那是 v1
    /// 时代唯一存在的一档），国际版保持默认关闭 —— 不擅自替用户开启一个以前
    /// 不存在的监听端口。
    fn from_legacy(old: LegacyConfig) -> Self {
        ProxyConfig {
            domestic: Endpoint {
                enabled: old.enabled.unwrap_or(false),
                listen: old.listen.unwrap_or_default(),
                api_key: old.api_key.unwrap_or_default(),
                accounts: old.accounts,
                ..Endpoint::default()
            },
            international: Endpoint::default(),
            // 旧配置没有出网代理概念 → 保持直连，不擅自改网络行为。
            upstream_proxy: None,
        }
        .resolved()
    }

    /// v2（两边共用一份名单）→ 现行结构（各持一份）。
    ///
    /// 把那份名单**同时**发给两个入口即可 —— 行为完全等价，因为每个入口本来就
    /// 只能用到属于自己版本的号，不会因为多拿到另一版的 uid 而越界。
    fn from_v2(old: V2Config) -> Self {
        ProxyConfig {
            domestic: Endpoint {
                enabled: old.domestic.enabled,
                listen: old.domestic.listen,
                api_key: old.domestic.api_key,
                accounts: old.accounts.clone(),
                ..Endpoint::default()
            },
            international: Endpoint {
                enabled: old.international.enabled,
                listen: old.international.listen,
                api_key: old.international.api_key,
                accounts: old.accounts,
                ..Endpoint::default()
            },
            // v2 也没有出网代理字段 → 直连。
            upstream_proxy: None,
        }
        .resolved()
    }
}

fn config_path() -> std::path::PathBuf {
    home_dir().join(".wb-switch").join(CONFIG_FILE)
}

/// 读配置。**能识别并自动迁移 v1 的扁平格式**。
pub fn load_proxy_config() -> ProxyConfig {
    proxy_config::locked(|| {
        load_proxy_config_unlocked(&config_path(), true, |path| std::fs::read_to_string(path))
            .unwrap_or_else(|err| {
                eprintln!("[反代] {err}，使用默认配置");
                ProxyConfig::default().resolved()
            })
    })
}

/// Call under the shared configuration lock. Only a missing file is a first-run default.
fn load_proxy_config_unlocked(
    path: &std::path::Path,
    migrate: bool,
    read: impl FnOnce(&std::path::Path) -> std::io::Result<String>,
) -> Result<ProxyConfig, String> {
    let text = match read(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ProxyConfig::default().resolved());
        }
        Err(err) => return Err(format!("{path:?} 读取失败: {err}")),
    };
    let value: Value = serde_json::from_str(&text)
        .map_err(|err| format!("{path:?} 解析失败: {err}"))?;
    let object = value.as_object()
        .ok_or_else(|| format!("{path:?} 结构不对: 配置必须是 JSON 对象"))?;
    let has_endpoints = object.contains_key("domestic") || object.contains_key("international");

    // 现行结构：两个入口，各自的 `accounts` 在入口内部（顶层没有 `accounts`）。
    if has_endpoints && !object.contains_key("accounts") {
        return serde_json::from_value::<ProxyConfig>(value)
            .map(ProxyConfig::resolved)
            .map_err(|err| format!("{path:?} 结构不对: {err}"));
    }

    // Serde defaults must not turn an empty or unrelated document into a legacy config.
    if !has_endpoints && !["enabled", "listen", "api_key", "accounts"].iter()
        .any(|key| object.contains_key(*key)) {
        return Err(format!("{path:?} 无法识别配置结构"));
    }

    // 需要迁移：v2（两个入口 + 顶层共用名单）或 v1（完全扁平）。
    let cfg = if has_endpoints {
        serde_json::from_value::<V2Config>(value).map(ProxyConfig::from_v2)
    } else {
        serde_json::from_value::<LegacyConfig>(value).map(ProxyConfig::from_legacy)
    }.map_err(|err| format!("{path:?} 旧版配置迁移失败: {err}"))?;

    if migrate {
        write_proxy_config_at(path, &cfg)
            .map_err(|err| format!("{path:?} 迁移结果写回失败: {err}"))?;
    }
    eprintln!("[反代] 检测到旧版配置，已迁移为「国内版 / 国际版」两个独立入口");
    Ok(cfg)
}

fn validated_config(cfg: &ProxyConfig) -> Result<ProxyConfig, String> {
    let mut cfg = cfg.clone().resolved();
    for edition in Edition::ALL {
        let ep = cfg.endpoint_mut(edition);
        ep.listen = proxy_config::normalize_listen(&ep.listen, default_listen_of(edition))?;
    }
    Ok(cfg)
}

/// Legacy full-config persistence remains available, sharing the same lock as edition patches.
pub fn save_proxy_config(cfg: &ProxyConfig) -> Result<(), String> {
    save_proxy_config_at(&config_path(), cfg, |_| ())
}

pub fn save_and_apply_proxy_config(cfg: &ProxyConfig) -> Result<Vec<(Edition, Result<(), String>)>, String> {
    save_proxy_config_at(&config_path(), cfg, apply_config_unlocked)
}

fn save_proxy_config_at<R>(
    path: &std::path::Path,
    cfg: &ProxyConfig,
    apply: impl FnOnce(&ProxyConfig) -> R,
) -> Result<R, String> {
    let cfg = validated_config(cfg)?;
    proxy_config::update(|| Ok(cfg), |_| Ok(()), |cfg| write_proxy_config_at(path, cfg), apply)
}

pub fn save_proxy_edition_config(edition: Edition, endpoint: Endpoint) -> Result<Vec<(Edition, Result<(), String>)>, String> {
    save_proxy_edition_config_with_upstream(edition, endpoint, None)
}

/// Omitted shared proxy preserves its latest value; Some(None) explicitly selects direct access.
pub fn save_proxy_edition_config_with_upstream(
    edition: Edition,
    endpoint: Endpoint,
    upstream_proxy: Option<Option<String>>,
) -> Result<Vec<(Edition, Result<(), String>)>, String> {
    save_proxy_edition_config_at(
        &config_path(), edition, endpoint, upstream_proxy,
        |path| std::fs::read_to_string(path),
        |cfg| vec![(edition, apply_endpoint(cfg, edition))],
    )
}

fn save_proxy_edition_config_at<R>(
    path: &std::path::Path,
    edition: Edition,
    mut endpoint: Endpoint,
    upstream_proxy: Option<Option<String>>,
    read: impl FnOnce(&std::path::Path) -> std::io::Result<String>,
    apply: impl FnOnce(&ProxyConfig) -> R,
) -> Result<R, String> {
    // Validate before even reading/migrating configuration: invalid input has no disk/runtime effects.
    endpoint.listen = proxy_config::normalize_listen(&endpoint.listen, default_listen_of(edition))?;
    proxy_config::update(
        || load_proxy_config_unlocked(path, false, read),
        |cfg| {
            *cfg.endpoint_mut(edition) = endpoint;
            if let Some(upstream) = upstream_proxy { cfg.upstream_proxy = upstream; }
            Ok(())
        },
        |cfg| write_proxy_config_at(path, cfg),
        apply,
    )
}

fn write_proxy_config_at(path: &std::path::Path, cfg: &ProxyConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- 账号池

struct AccountLease {
    uid: String,
    /// 这个号属于哪一档。国内版和国际版的模型列表不同，
    /// 拿国际版专属的 model 去打国内版网关会被拒，所以选号必须认版本。
    edition: Edition,
    failed_at: Option<Instant>,
    /// 被上游**风控限制**（`11140 request illegal`）的截止时刻。
    ///
    /// 🔴 这类限制是**账号级且长时**的，和 120 秒的抖动冷却完全不同：
    /// 2026-10-29 实测国际版 5/5 可用号全部 403
    /// `{"code":11140,"msg":"request illegal","displayMsg":{"en":"Your account has
    /// been restricted due to unusual activity"}}`，而**同一个 token** 读
    /// `/v2/enterprises/personal/models` 仍 200 —— 号没被注销，是被限制对话。
    /// 国内版同在一条网络下 200 正常，所以既不是 IP 也不是网络。
    ///
    /// 用 120 秒冷却去等它，只会每两分钟再撞一次 403：既刷屏，又可能让风控评分更差。
    restricted_until: Option<Instant>,
    /// 累计被风控限制的次数，用于**递增冷却**（见 `RESTRICTED_COOLDOWN_BASE`）。
    /// 成功出字后清零。
    restrict_strikes: u32,
    /// 429 软冷却截止时刻 + 连续次数（指数退避，见 `RATE_LIMIT_BASE`）。
    rate_until: Option<Instant>,
    rate_strikes: u32,
    /// 5xx 熔断：连续失败计数与断开截止时刻（见 `BREAKER_BASE`）。
    consecutive_5xx: u32,
    open_until: Option<Instant>,
    /// 在途请求数（并发上限用）。由 `Lease` 守卫在响应结束时归还。
    inflight: u32,
    /// **按模型**的长冷却：`model -> 恢复时刻`。
    ///
    /// 60004 只代表「这个模型的额度用完了」，同一账号换模型仍可用（上游文案
    /// 自己就写着「您也可以切换其他模型继续使用」）。账号级长冷却会把还能
    /// 用的模型一起冻掉，所以这类失败记在模型键上；账号仍留在池子里服务
    /// 其他模型。
    model_cooldowns: HashMap<String, Instant>,
}

/// 积分保护：`bal` 是 uid → 最近观察到的剩余积分。未知余额（None / 无该 uid）不拦。
fn below_floor(bal: Option<&HashMap<String, f64>>, uid: &str, floor: f64) -> bool {
    if floor <= 0.0 {
        return false;
    }
    match bal.and_then(|b| b.get(uid)) {
        Some(rem) => *rem <= floor,
        None => false,
    }
}

/// 该租约现在是否**健康可用**（只看状态，不含粘性与并发上限）。
///
/// 抽成独立函数是为了让「轮转选号」和「粘性命中」共用同一套判据 ——
/// 两处判据一旦漂移，就会出现「粘性认为可用、轮转认为不可用」的矛盾。
fn lease_usable(lease: &AccountLease, want: Option<Edition>, model: Option<&str>) -> bool {
    if let Some(e) = want {
        if lease.edition != e {
            return false;
        }
    }
    let now = Instant::now();
    if lease.failed_at.map(|t| t.elapsed() < COOLDOWN).unwrap_or(false) {
        return false;
    }
    // 被风控限制（11140）的号直接跳过，别拿它去撞 403。
    if lease.restricted_until.map(|t| now < t).unwrap_or(false) {
        return false;
    }
    // 429 软冷却中
    if lease.rate_until.map(|t| now < t).unwrap_or(false) {
        return false;
    }
    // 5xx 熔断中
    if lease.open_until.map(|t| now < t).unwrap_or(false) {
        return false;
    }
    if let Some(m) = model {
        if lease
            .model_cooldowns
            .get(m)
            .map(|t| *t > now)
            .unwrap_or(false)
        {
            return false;
        }
    }
    true
}

/// 借用守卫：drop 时把在途计数还给池子。
///
/// 必须用 RAII 而不是手动 release —— 这个函数里有多条提前 return 的分支
/// （鉴权失败、模型不匹配、上游报错早退），手写释放漏一条就会永久占着一个并发名额，
/// 池子越用越窄，最后表现为「莫名其妙 503」。
struct LeaseGuard {
    pool: Arc<Pool>,
    uid: String,
    edition: Edition,
}

impl LeaseGuard {
    fn uid(&self) -> &str {
        &self.uid
    }

    fn edition(&self) -> Edition {
        self.edition
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        self.pool.release(&self.uid, self.edition);
    }
}

/// 取当前生效的临期优先顺序（uid 列表）。`None` = 关闭或快照不可用，回退匀速轮转。
///
/// 只读 `proxy.json` 的当前配置，避免把配置塞进池子里 —— 保存配置本来就会重建池子。
/// 每次选号都要读一次小文件；文件不存在 / 关闭 / 失败都返回 `None`，不影响正常路径。
fn priority_order_for(want: Option<Edition>) -> Option<Vec<String>> {
    let edition = want?;
    let cfg = load_proxy_config();
    let ep = cfg.endpoint(edition);
    if !ep.expiry_priority.enabled || ep.expiry_priority.deadline.trim().is_empty() {
        return None;
    }
    let mut state = crate::modules::expiry_priority::load_state_for(edition.key())?;
    normalize_snapshot_uids(&mut state);
    let key = crate::modules::expiry_priority::cache_key(edition.key(), &ep.expiry_priority.deadline);
    crate::modules::expiry_priority::priority_order(&state, &key, now_ms_i64())
}

/// 兼容早期快照：旧版曾把 `accounts.json` 的本地 `id` 误当作 `account_id` 落盘，
/// 而选号池槽位用的是上游 `uid`，两边对不上会让临期顺序静默失效。
/// 按账号库做一次 `id -> uid` 归一，已有旧快照无需重扫即可生效。
fn normalize_snapshot_uids(state: &mut crate::modules::expiry_priority::ExpiryPriorityState) {
    let accounts = crate::modules::account::load_accounts();
    let mut id_to_uid = std::collections::HashMap::new();
    let mut known_uids = std::collections::HashSet::new();
    for acc in &accounts {
        if let Some(uid) = acc
            .get("uid")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            known_uids.insert(uid.to_string());
            if let Some(id) = acc
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                id_to_uid.insert(id.to_string(), uid.to_string());
            }
        }
    }
    for rank in &mut state.accounts {
        if !known_uids.contains(&rank.account_id) {
            if let Some(uid) = id_to_uid.get(&rank.account_id) {
                rank.account_id = uid.clone();
            }
        }
    }
}

/// 「反代在用」的判定窗口：最近 90 秒内有成功请求的「账号 × 模型」对视为在用。
/// 并发时同一入口可能有多个账号、多个模型同时服务，所以返回的是列表而非单个 uid。
const ACTIVE_WINDOW_MS: i64 = 90_000;

/// 内存态的「账号 × 模型最近成功时间」表。
///
/// 为什么不只看 `proxy-usage.json` 的 `recent`：那份列表只保留最近 100 条
/// （`USAGE_RECENT_MAX`），高并发时 90 秒内的记录可能被挤出去，导致在用账号漏标
/// 甚至被误当成空闲账号当成「下一个优选」。这里每次成功请求顺手记一笔，
/// key = (存储目录, 版本, uid, 模型)，只在进程内有效（重启后的 90 秒窗口由 `recent` 兜底）。
fn recent_success_table() -> &'static Mutex<HashMap<(String, String, String, String), i64>> {
    static T: OnceLock<Mutex<HashMap<(String, String, String, String), i64>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

fn note_recent_success(edition: Edition, uid: &str, model: &str, ts: i64) {
    let home = home_dir().to_string_lossy().to_string();
    let key = (
        home.clone(),
        edition.key().to_string(),
        uid.to_string(),
        model.to_string(),
    );
    if let Ok(mut table) = recent_success_table().lock() {
        // 顺手清理该存储目录下已经过窗的旧条目，避免表无限增长。
        table.retain(|k, v| k.0 != home || ts.saturating_sub(*v) <= ACTIVE_WINDOW_MS);
        table.insert(key, ts);
    }
}

/// 账号列表的「在用模型 / 冻结恢复 / 下一个优选」只读预览。
///
/// 只读配置、用量记录和临期榜快照，**不触发扫描、不刷新 token**。
/// - `active`：最近 90 秒内成功请求过的「账号 × 模型」（按最近时间倒序、去重）；
/// - `current_uid`：`active` 里最近使用的 uid（兼容旧字段）；
/// - `next_uid`：临期优先生效且快照有效时，按快照顺序排除所有在用账号后的第一个账号；
/// - `frozen`：内存态模型冻结（uid -> 模型 + 剩余时间 + 预计恢复时刻），重启即清空。
pub fn selection_preview(edition: Edition) -> Value {
    let cfg = load_proxy_config();
    let ep = cfg.endpoint(edition);
    let accounts = proxy_accounts_for(edition);
    let pool_uids: Vec<String> = accounts
        .iter()
        .filter_map(|a| a.get("uid").and_then(Value::as_str).map(str::to_string))
        .collect();
    let now = now_ms();
    let usage = load_usage_for(edition);
    let recent = usage["recent"].as_array();
    let mut active_items: Vec<(i64, String, String)> = recent
        .map(|arr| {
            arr.iter()
                .filter_map(|r| {
                    if r.get("ok").and_then(Value::as_bool) != Some(true) {
                        return None;
                    }
                    let ts = r.get("ts").and_then(Value::as_i64)?;
                    if ts > now + 5_000 || now - ts > ACTIVE_WINDOW_MS {
                        return None;
                    }
                    let uid = r.get("uid").and_then(Value::as_str)?.to_string();
                    if !pool_uids.iter().any(|u| u == &uid) {
                        return None;
                    }
                    let model = r
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    Some((ts, uid, model))
                })
                .collect()
        })
        .unwrap_or_default();
    // 合并内存表中的成功记录：即使高并发把该条挤出了 recent 的 100 条上限，也不会漏标。
    let home = home_dir().to_string_lossy().to_string();
    let ed_key = edition.key().to_string();
    if let Ok(table) = recent_success_table().lock() {
        for ((h, e, uid, model), ts) in table.iter() {
            if *h != home || *e != ed_key {
                continue;
            }
            if *ts > now + 5_000 || now - *ts > ACTIVE_WINDOW_MS {
                continue;
            }
            if !pool_uids.iter().any(|u| u == uid) {
                continue;
            }
            active_items.push((*ts, uid.clone(), model.clone()));
        }
    }
    active_items.sort_by(|a, b| b.0.cmp(&a.0));
    // 同一「账号 × 模型」只保留最近一条；同一模型被不同账号并发使用时各自保留。
    let mut seen: Vec<(String, String)> = Vec::new();
    active_items.retain(|(_, uid, model)| {
        let key = (uid.clone(), model.clone());
        if seen.contains(&key) {
            false
        } else {
            seen.push(key);
            true
        }
    });
    let active: Vec<Value> = active_items
        .iter()
        .map(|(ts, uid, model)| json!({ "uid": uid, "model": model, "ts": ts }))
        .collect();
    let active_uids: Vec<&str> = active
        .iter()
        .filter_map(|a| a.get("uid").and_then(Value::as_str))
        .collect();
    let last_ok = recent.and_then(|arr| {
        arr.iter().find(|r| r.get("ok").and_then(Value::as_bool) == Some(true))
    });
    let current_uid = active_uids
        .first()
        .map(|s| s.to_string())
        .or_else(|| {
            last_ok
                .or_else(|| recent.and_then(|arr| arr.first()))
                .and_then(|r| r.get("uid").and_then(Value::as_str))
                .map(str::to_string)
        })
        .filter(|uid| pool_uids.contains(uid));
    let priority = priority_order_for(Some(edition));
    let slots: Vec<(String, Edition)> = pool_uids
        .iter()
        .map(|uid| (uid.clone(), edition))
        .collect();
    let order: Vec<String> = attempt_order(&slots, priority.as_deref(), 0)
        .into_iter()
        .map(|i| pool_uids[i].clone())
        .collect();
    let next_uid = priority.and_then(|_| {
        order
            .iter()
            .find(|uid| !active_uids.contains(&uid.as_str()))
            .cloned()
    });
    let mut frozen = serde_json::Map::new();
    for uid in &pool_uids {
        let list: Vec<Value> = frozen_models_for(edition, uid)
            .into_iter()
            .map(|(model, ms)| {
                json!({
                    "model": model,
                    "remainingMs": ms,
                    "resumeAtMs": now + ms,
                })
            })
            .collect();
        if !list.is_empty() {
            frozen.insert(uid.clone(), Value::Array(list));
        }
    }
    json!({
        "ok": true,
        "edition": edition.key(),
        "enabled": ep.expiry_priority.enabled,
        "deadline": ep.expiry_priority.deadline,
        "current_uid": current_uid,
        "next_uid": next_uid,
        "order": order,
        "active_window_ms": ACTIVE_WINDOW_MS,
        "active": active,
        "frozen": frozen,
    })
}

/// 根据临期优先顺序排出本轮尝试槽位的顺序（纯函数，便于单测）。
///
/// - `priority` 为 `None`：按 `cursor` 做原来的匀速轮转；
/// - `priority` 为 `Some(order)`：先按 `order` 里出现的账号（uid 精确匹配，
///   `slots` 按下标对应的池内槽位），再把没出现在 `order` 里的槽位按原轮转顺序
///   补在后面兜底（扫描后新加的账号、该版本无临期包的账号）。
fn attempt_order(
    slots: &[(String, Edition)],
    priority: Option<&[String]>,
    cursor: usize,
) -> Vec<usize> {
    let count = slots.len();
    let mut order: Vec<usize> = Vec::with_capacity(count);
    if let Some(priority) = priority {
        for uid in priority {
            for (index, (slot_uid, _)) in slots.iter().enumerate() {
                if slot_uid == uid && !order.contains(&index) {
                    order.push(index);
                }
            }
        }
        for step in 0..count {
            let index = (cursor + step) % count;
            if !order.contains(&index) {
                order.push(index);
            }
        }
        return order;
    }
    order.extend((0..count).map(|step| (cursor + step) % count));
    order
}

/// 粘性表键：`edition:session[:model]`。带 model 让不同模型各自绑定账号，
/// 同一模型仍保持 30 分钟会话粘性，避免单模型跨号跳。
fn sticky_key_of(edition: &str, session: &str, model: Option<&str>) -> String {
    match model {
        Some(m) if !m.is_empty() => format!("{edition}:{session}:{m}"),
        _ => format!("{edition}:{session}"),
    }
}

fn sticky_suffix_of(session: &str, model: Option<&str>) -> String {
    match model {
        Some(m) if !m.is_empty() => format!(":{session}:{m}"),
        _ => format!(":{session}"),
    }
}

struct Pool {
    leases: Vec<std::sync::Mutex<AccountLease>>,
    cursor: AtomicUsize,
    /// 会话 → (账号, 绑定到期时刻)。滚动续期，见 [`STICKY_TTL`]。
    sticky: std::sync::Mutex<HashMap<String, (String, Instant)>>,
    /// 整池在途总数（各 lease 的 inflight 之和，单独存一份免得到处加锁求和）。
    inflight_total: std::sync::atomic::AtomicU32,
}

impl Pool {
    fn new(entries: Vec<(String, Edition)>) -> Self {
        Self {
            leases: entries
                .into_iter()
                .map(|(uid, edition)| {
                    std::sync::Mutex::new(AccountLease {
                        uid,
                        edition,
                        failed_at: None,
                        restricted_until: None,
                        restrict_strikes: 0,
                        rate_until: None,
                        rate_strikes: 0,
                        consecutive_5xx: 0,
                        open_until: None,
                        inflight: 0,
                        model_cooldowns: HashMap::new(),
                    })
                })
                .collect(),
            cursor: AtomicUsize::new(0),
            sticky: std::sync::Mutex::new(HashMap::new()),
            inflight_total: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// 同上，但可以只在某一档里取号（`want = None` 表示不限版本）。
    ///
    /// `model` 给出时，还会跳过「该模型正在长冷却」的号 —— 60004 只冻那个模型，
    /// 同一账号的其他模型仍可服务。
    ///
    /// 一个版本都没有可用号时**不会**悄悄换另一个版本 —— 那样只会把
    /// 「模型不存在」的 400 换个地方报出来，不如直接说清楚。
    /// 仅供单测：纯健康轮转、不计并发也不写粘性。
    ///
    /// 生产路径一律走 [`Pool::pick`]（粘性 + 并发上限）。留这个口子是因为
    /// 早期测试都是按「给一个池子问下一个号」写的，用它断言健康判据最直接。
    #[cfg(test)]
    fn next_uid_of(&self, want: Option<Edition>, model: Option<&str>) -> Option<String> {
        if self.leases.is_empty() {
            return None;
        }
        let start = self.cursor.fetch_add(1, Ordering::Relaxed);
        for i in 0..self.leases.len() {
            let idx = (start + i) % self.leases.len();
            let Ok(lease) = self.leases[idx].lock() else {
                continue;
            };
            if lease_usable(&lease, want, model) {
                return Some(lease.uid.clone());
            }
        }
        None
    }

    /// 带**会话粘性 + 并发上限**的选号；返回的守卫在 drop 时归还在途计数。
    ///
    /// 顺序对齐社区实现：粘性优先 → 健康过滤 → 轮转兜底。
    /// 粘住的号只要健康就一直用它（TTL 内滚动续期），避免同一段对话
    /// 在多个账号之间跳 —— 那是风控眼里最典型的「账号共享」形状。
    #[cfg(test)]
    fn pick(
        self: &Arc<Self>,
        want: Option<Edition>,
        model: Option<&str>,
        session: Option<&str>,
        floor: f64,
    ) -> Option<LeaseGuard> {
        self.pick_excluding(want, model, session, floor, None, false)
    }

    /// 同 [`Pool::pick`]，但可排除一个 uid；`free_model` 为 true 时绕过临期优先与积分下限。
    ///
    /// 反代用它避开 WorkBuddy 客户端当前登录的号：同一个 token family 同时被
    /// 客户端和反代使用，任何一边刷新都会让另一边的 refresh token 变成旧值，
    /// 上游按重用检测吊销后客户端就被踢下线。
    fn pick_excluding(
        self: &Arc<Self>,
        want: Option<Edition>,
        model: Option<&str>,
        session: Option<&str>,
        floor: f64,
        exclude_uid: Option<&str>,
        free_model: bool,
    ) -> Option<LeaseGuard> {
        // 积分保护：只有开了阈值且不是免费模型时才去读余额表（按文件 mtime 缓存，读一次很快）。
        // 免费模型不消耗临期积分，只需关注每日用量是否限流。
        let balances = if !free_model && floor > 0.0 {
            Some(crate::modules::credit_usage::remaining_by_account())
        } else {
            None
        };
        if self.leases.is_empty() {
            return None;
        }
        // 整池背压：超过上限就不再放行，由调用方回 503。
        if self.inflight_total.load(Ordering::Relaxed) >= MAX_INFLIGHT_POOL {
            return None;
        }

        // ① 粘性：该会话已绑定的号若仍健康，直接续期使用。
        // 粘性键带 model：同一会话的两个模型互不截胡，各自按临期榜/健康状态选号；
        // 同一模型仍粘 30 分钟，避免单模型在多个号之间跳。
        if let Some(key) = session {
            let sticky_lookup = want.map(|edition| sticky_key_of(edition.key(), key, model));
            let bound = self
                .sticky
                .lock()
                .ok()
                .and_then(|m| {
                    if let Some(sticky_key) = &sticky_lookup {
                        m.get(sticky_key).cloned()
                    } else {
                        let suffix = sticky_suffix_of(key, model);
                        m.iter()
                            .find(|(sticky_key, _)| sticky_key.ends_with(&suffix))
                            .map(|(_, bound)| bound.clone())
                    }
                });
            if let Some((uid, until)) = bound {
                let bound_edition = want.or_else(|| {
                    self.leases.iter().find_map(|slot| {
                        slot.lock().ok().and_then(|lease| {
                            (lease.uid == uid).then_some(lease.edition)
                        })
                    })
                });
                if let Some(edition) = bound_edition {
                    if until > Instant::now()
                        && Some(uid.as_str()) != exclude_uid
                        && !below_floor(balances.as_ref(), &uid, floor)
                        && self.try_acquire(&uid, edition, want, model)
                    {
                        if let Ok(mut m) = self.sticky.lock() {
                            m.insert(
                                sticky_key_of(edition.key(), key, model),
                                (uid.clone(), Instant::now() + STICKY_TTL),
                            );
                        }
                        return Some(LeaseGuard {
                            pool: Arc::clone(self),
                            uid,
                            edition,
                        });
                    }
                }
                // 绑定的号已失效 → 解绑，走下面的重新分配
                if let Ok(mut m) = self.sticky.lock() {
                    if let Some(sticky_key) = &sticky_lookup {
                        m.remove(sticky_key);
                    } else {
                        let suffix = sticky_suffix_of(key, model);
                        m.retain(|sticky_key, _| !sticky_key.ends_with(&suffix));
                    }
                }
            }
        }

        // ② 健康过滤 + 轮转
        //
        // 临期优先：当 `expiry_priority.enabled` 且快照有效时，先按临期快照给出的
        // 顺序尝试（最先到期桶 → 桶内临期总量降序）；其余健康判断、并发上限、
        // 积分保护与排除名单都照旧。快照缺失/过期/键不匹配时回退原来的匀速轮转。
        // 免费模型不受临期优先约束：全池轮转，把每个账号的每日免费额度都用起来。
        // 其余健康判断、并发上限与排除名单照旧。
        let priority = if free_model {
            None
        } else {
            priority_order_for(want)
        };
        let start = self.cursor.fetch_add(1, Ordering::Relaxed);
        let slots: Vec<(String, Edition)> = self
            .leases
            .iter()
            .map(|slot| {
                slot.lock()
                    .map(|lease| (lease.uid.clone(), lease.edition))
                    .unwrap_or_default()
            })
            .collect();
        let try_order = attempt_order(&slots, priority.as_deref(), start);
        for idx in try_order {
            let (uid, edition) = {
                let Ok(lease) = self.leases[idx].lock() else {
                    continue;
                };
                if lease_usable(&lease, want, model) {
                    (lease.uid.clone(), lease.edition)
                } else {
                    continue;
                }
            };
            if Some(uid.as_str()) == exclude_uid {
                continue;
            }
            if below_floor(balances.as_ref(), &uid, floor) {
                continue;
            }
            if !self.try_acquire(&uid, edition, want, model) {
                continue;
            }
            if let Some(key) = session {
                let sticky_key = match want {
                    Some(wanted) => sticky_key_of(wanted.key(), key, model),
                    None => sticky_suffix_of(key, model).trim_start_matches(':').to_string(),
                };
                if let Ok(mut m) = self.sticky.lock() {
                    m.insert(sticky_key, (uid.clone(), Instant::now() + STICKY_TTL));
                }
            }
            return Some(LeaseGuard {
                pool: Arc::clone(self),
                uid,
                edition,
            });
        }
        None
    }

    /// 在并发上限内占用一个号；成功则 inflight +1。
    fn try_acquire(
        &self,
        uid: &str,
        edition: Edition,
        want: Option<Edition>,
        model: Option<&str>,
    ) -> bool {
        for slot in &self.leases {
            let Ok(mut lease) = slot.lock() else { continue };
            if lease.uid != uid || lease.edition != edition {
                continue;
            }
            if !lease_usable(&lease, want, model) {
                return false;
            }
            let cap = match lease.edition {
                Edition::International => MAX_INFLIGHT_INTERNATIONAL,
                Edition::Domestic => MAX_INFLIGHT_DOMESTIC,
            };
            if lease.inflight >= cap {
                return false;
            }
            lease.inflight += 1;
            self.inflight_total.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }

    /// 归还在途计数（由 [`LeaseGuard`] 的 Drop 调用）。
    fn release(&self, uid: &str, edition: Edition) {
        for slot in &self.leases {
            let Ok(mut lease) = slot.lock() else { continue };
            if lease.uid == uid && lease.edition == edition {
                lease.inflight = lease.inflight.saturating_sub(1);
                self.inflight_total.fetch_sub(1, Ordering::Relaxed);
                return;
            }
        }
    }

    /// 成功出字：清掉 5xx 连败计数（熔断靠它复位）。
    fn mark_ok(&self, uid: &str, edition: Edition) {
        for slot in &self.leases {
            let Ok(mut lease) = slot.lock() else { continue };
            if lease.uid == uid && lease.edition == edition {
                lease.consecutive_5xx = 0;
                lease.open_until = None;
                return;
            }
        }
    }

    /// 429：软冷却 600s 基数指数退避、封顶 2h；**已在冷却中不翻倍**
    /// （否则用户狂点重试会把冷却越堆越厚）。返回本次剩余冷却。
    fn mark_rate_limited(&self, uid: &str, edition: Edition) -> Duration {
        for slot in &self.leases {
            let Ok(mut lease) = slot.lock() else { continue };
            if lease.uid != uid || lease.edition != edition {
                continue;
            }
            let now = Instant::now();
            if let Some(until) = lease.rate_until {
                if until > now {
                    // 已在冷却中：保持原截止，不翻倍
                    return until - now;
                }
            }
            lease.rate_strikes = lease.rate_strikes.saturating_add(1);
            let factor = 1u64 << lease.rate_strikes.saturating_sub(1).min(4);
            let secs = (RATE_LIMIT_BASE.as_secs() * factor).min(RATE_LIMIT_MAX.as_secs());
            let d = Duration::from_secs(secs);
            lease.rate_until = Some(now + d);
            return d;
        }
        RATE_LIMIT_BASE
    }

    /// 5xx：连续 3 次熔断，时长 30m 起翻倍、封顶 6h。返回断开时长（未断则 None）。
    fn mark_server_error(&self, uid: &str, edition: Edition) -> Option<Duration> {
        for slot in &self.leases {
            let Ok(mut lease) = slot.lock() else { continue };
            if lease.uid != uid || lease.edition != edition {
                continue;
            }
            lease.consecutive_5xx = lease.consecutive_5xx.saturating_add(1);
            if lease.consecutive_5xx < BREAKER_THRESHOLD {
                return None;
            }
            let over = lease.consecutive_5xx - BREAKER_THRESHOLD; // 0,1,2…
            let factor = 1u64 << over.min(4);
            let secs = (BREAKER_BASE.as_secs() * factor).min(BREAKER_MAX.as_secs());
            let d = Duration::from_secs(secs);
            lease.open_until = Some(Instant::now() + d);
            lease.consecutive_5xx = 0;
            return Some(d);
        }
        None
    }

    /// 某一档里还有没有号（用于给出更准确的报错）。
    fn has_edition(&self, edition: Edition) -> bool {
        self.leases.iter().any(|slot| {
            slot.lock()
                .map(|l| l.edition == edition)
                .unwrap_or(false)
        })
    }

    fn edition_len(&self, edition: Edition) -> usize {
        self.leases
            .iter()
            .filter(|slot| {
                slot.lock()
                    .map(|l| l.edition == edition)
                    .unwrap_or(false)
            })
            .count()
    }

    fn mark_failed(&self, uid: &str, edition: Edition) {
        for slot in &self.leases {
            let Ok(mut lease) = slot.lock() else { continue };
            if lease.uid == uid && lease.edition == edition {
                lease.failed_at = Some(Instant::now());
            }
        }
    }

    /// 标记账号被上游**风控限制**，按**递增**时长不再选它，并返回本次的冷却时长。
    ///
    /// 与 [`mark_failed`](Self::mark_failed) 的区别见 `AccountLease::restricted_until`：
    /// 那个是 120 秒的抖动冷却，这个是「账号级、时长未知」的限制。
    ///
    /// 递增序列：3h → 6h → 12h → 24h（封顶）。理由见 `RESTRICTED_COOLDOWN_BASE`：
    /// 实测等 2 天仍不恢复，固定 3 小时只会让人每小时白撞一次。
    fn mark_restricted(&self, uid: &str, edition: Edition) -> Duration {
        let mut applied = RESTRICTED_COOLDOWN_BASE;
        for slot in &self.leases {
            let Ok(mut lease) = slot.lock() else { continue };
            if lease.uid == uid && lease.edition == edition {
                lease.restrict_strikes = lease.restrict_strikes.saturating_add(1);
                let factor = 1u32 << lease.restrict_strikes.saturating_sub(1).min(4);
                let secs = RESTRICTED_COOLDOWN_BASE.as_secs().saturating_mul(factor as u64);
                applied = Duration::from_secs(secs.min(RESTRICTED_COOLDOWN_MAX.as_secs()));
                lease.restricted_until = Some(Instant::now() + applied);
                break;
            }
        }
        applied
    }

    /// 该号成功出字 → 清掉风控计数，下次再被限从最短档重新开始。
    fn clear_restrict(&self, uid: &str, edition: Edition) {
        for slot in &self.leases {
            let Ok(mut lease) = slot.lock() else { continue };
            if lease.uid == uid && lease.edition == edition {
                lease.restrict_strikes = 0;
                lease.restricted_until = None;
                break;
            }
        }
    }

    /// 只冻「某账号的某个模型」到指定时刻 —— 账号的其他模型继续服务。
    ///
    /// 固定的 120 秒短冷却对付频率超限不够：120 秒后号回池立刻又 429，循环空转。
    /// `until_ms` 是上游声明的重置时刻（毫秒）；已过期则视为不冷却。
    fn mark_model_failed_until(&self, uid: &str, edition: Edition, model: &str, until_ms: i64) {
        let now = now_ms_i64();
        if until_ms <= now {
            return;
        }
        let until = Instant::now() + Duration::from_millis((until_ms - now) as u64);
        for slot in &self.leases {
            let Ok(mut lease) = slot.lock() else { continue };
            if lease.uid == uid && lease.edition == edition {
                lease.model_cooldowns.insert(model.to_string(), until);
            }
        }
    }

    /// 该账号被冻结的模型及剩余冷却毫秒数（仅未过期项，供界面展示）。
    fn model_cooldowns_for(&self, uid: &str, edition: Edition) -> Vec<(String, i64)> {
        let now = Instant::now();
        for slot in &self.leases {
            let Ok(lease) = slot.lock() else { continue };
            if lease.uid != uid || lease.edition != edition {
                continue;
            }
            let mut out: Vec<(String, i64)> = lease
                .model_cooldowns
                .iter()
                .map(|(model, until)| {
                    (model.clone(), until.saturating_duration_since(now).as_millis() as i64)
                })
                .filter(|(_, ms)| *ms > 0)
                .collect();
            out.sort_by(|a, b| a.0.cmp(&b.0));
            return out;
        }
        Vec::new()
    }

    /// 该账号剩余冷却毫秒数：短冷却与**所有模型**长冷却里最晚的那个。
    /// 不在冷却中返回 None。
    fn cooling_for(&self, uid: &str, edition: Edition) -> Option<i64> {
        let now = Instant::now();
        for slot in &self.leases {
            let Ok(lease) = slot.lock() else { continue };
            if lease.uid != uid || lease.edition != edition {
                continue;
            }
            let short = lease
                .failed_at
                .map(|t| COOLDOWN.as_millis() as i64 - t.elapsed().as_millis() as i64)
                .filter(|m| *m > 0);
            let long = lease
                .model_cooldowns
                .values()
                .map(|t| t.saturating_duration_since(now).as_millis() as i64)
                .filter(|m| *m > 0)
                .max();
            return long.max(short);
        }
        None
    }
}

fn now_ms_i64() -> i64 {
    now_ms() as i64
}

/// 由请求体算一个**跨轮次稳定**的会话键，用于会话粘性。
///
/// 取「首条 system + 首条 user」的哈希：同一段对话多轮里这两条是不变的
/// （历史只会往后面追加），所以键稳定；不同对话立刻分开。
///
/// 不直接用「整段 messages」的哈希 —— 那样每加一轮就换一个键，粘性等于没有。
fn session_key(incoming: &Value) -> Option<String> {
    use std::hash::{Hash, Hasher};
    let msgs = incoming.get("messages")?.as_array()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut filled = 0u8;
    for m in msgs {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        let want_bit = match role {
            "system" => 1u8,
            "user" => 2u8,
            _ => continue,
        };
        if filled & want_bit != 0 {
            continue;
        }
        if let Some(c) = m.get("content").and_then(Value::as_str) {
            role.hash(&mut h);
            c.hash(&mut h);
            filled |= want_bit;
            if filled == 3 {
                break;
            }
        }
    }
    if filled == 0 {
        None
    } else {
        Some(format!("{:016x}", h.finish()))
    }
}

/// 取一个可用的账号（必要时先刷新 token），同时占住一个并发名额。
///
/// `model` 用于跳过「该模型正在长冷却」的号 —— 60004 只冻模型，不冻账号。
/// `session` 是会话键（见 [`session_key`]），用于会话粘性。
async fn take_account(
    pool: &Arc<Pool>,
    cfg: &ProxyConfig,
    want: Option<Edition>,
    model: Option<&str>,
    session: Option<&str>,
    free_model: bool,
) -> Option<(Value, LeaseGuard)> {
    let floor = if free_model {
        0.0
    } else {
        want.map(|e| cfg.endpoint(e).min_credits).unwrap_or(0.0)
    };
    // 让开 WorkBuddy 客户端当前登录的号：同一个 token family 被两边同时使用，
    // 任何一边刷新都会让另一边变成「旧 refresh token」，上游按重用检测吊销后
    // 客户端直接掉登录。有别的号就绝不用它；只剩它时才降级使用并明确告警。
    let active_uid = want.and_then(crate::modules::auth_file::active_client_uid_for);
    let mut guard = pool.pick_excluding(
        want,
        model,
        session,
        floor,
        active_uid.as_deref(),
        free_model,
    );
    if guard.is_none() {
        if let Some(active) = active_uid.as_deref() {
            // 默认降级使用：没有备用号时，完全停掉反代对用户来说更糟。真正
            // 会导致客户端掉登录的是「两边同时轮换 refresh token」，这一点已由
            // refresh_account_token / 保活循环跳过 active 账号来杜绝；这里只共用
            // access token（官方 AT 在有效期内不会因别处刷新而失效）。
            // 需要严格隔离时设置 WB_SWITCH_RESERVE_ACTIVE_ACCOUNT=1。
            if std::env::var_os("WB_SWITCH_RESERVE_ACTIVE_ACCOUNT").is_some() {
                eprintln!(
                    "[反代] 唯一可用账号 {active} 正被 WorkBuddy 客户端登录，已按严格隔离策略保留给客户端"
                );
            } else {
                eprintln!(
                    "[反代] 没有备用号，降级使用 WorkBuddy 当前账号 {active}（只共用 access token，\
                     不会主动刷新它的 refresh token）"
                );
                guard = pool.pick_excluding(want, model, session, floor, None, free_model);
            }
        }
    }
    let guard = guard?;
    let uid = guard.uid().to_string();
    let edition = guard.edition();
    let mut acc = load_accounts().into_iter().find(|a| {
        a.get("uid").and_then(Value::as_str) == Some(uid.as_str())
            && edition_of(a) == edition
            && a.get("needs_relogin").and_then(Value::as_bool) != Some(true)
    })?;

    let exp = acc.get("expiresAt").and_then(Value::as_i64).unwrap_or(0);
    if exp - now_ms_i64() < REFRESH_MARGIN_MS {
        match tokio::time::timeout(
            Duration::from_secs(30),
            refresh_account_token(acc.clone()),
        )
        .await
        {
            Ok(refreshed) => {
                if refreshed.get("needs_relogin").and_then(Value::as_bool) == Some(true) {
                    pool.mark_failed(&uid, edition);
                    return None;
                }
                acc = refreshed;
            }
            Err(_) => {
                eprintln!("[反代] 刷新超时 uid={uid}");
                pool.mark_failed(&uid, edition);
                return None;
            }
        }
    }
    // 刷新已在账号事务中落盘。取号结束时再写入整个副本会回滚并发扫码授权。
    Some((acc, guard))
}

// ---------------------------------------------------------------- 上游

/// 对话请求的上游基址。
///
/// 国内版必须走官方桌面端的 `www.workbuddy.cn`（见 [`CN_CHAT_ENDPOINT`]）；
/// 账号接口（OAuth / refresh）仍在 `www.codebuddy.cn`，两条链路不要混用。
fn chat_endpoint(acc: &Value) -> &'static str {
    match edition_of(acc) {
        Edition::Domestic => CN_CHAT_ENDPOINT,
        Edition::International => Edition::International.api_endpoint(),
    }
}

/// 仅测试用：把 chat 出站地址整体换成 `WB_SWITCH_TEST_CHAT_ENDPOINT`（本地 mock 上游）。
/// 生产环境不设该变量，行为与原来完全一致；即使误设也只在 debug 构建（`cfg(debug_assertions)`）下生效，
/// 发布构建会忽略它 —— 避免被环境变量把真实请求带到非官方主机。
#[cfg(debug_assertions)]
fn test_chat_endpoint_override() -> Option<String> {
    std::env::var("WB_SWITCH_TEST_CHAT_ENDPOINT")
        .ok()
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
}

fn chat_url(acc: &Value) -> String {
    #[cfg(debug_assertions)]
    if let Some(base) = test_chat_endpoint_override() {
        return format!("{base}/v2/chat/completions");
    }
    format!("{}/v2/chat/completions", chat_endpoint(acc))
}

/// 当前官方客户端的**模型目录主源**（2026-12 两域实测均 200，鉴权后下发完整清单）。
///
/// 同类项目（misakano7545/workbuddy2api-panel）已把目录探测迁到 `/v3/config`；
/// 旧的 `/v2/enterprises/personal/models` 在国际域 `www.workbuddy.ai` 上已经 **404**，
/// 国内域也退成企业端点，继续只打这一条路就是「获取不到模型」的直接原因。
fn v3_config_url(acc: &Value) -> String {
    format!("{}/v3/config", upstream_endpoint(acc))
}

/// 企业端点候选（`/v3/config` 拉不到时兜底，两路都试，取并集）。
///
/// 国内：`/console/enterprises/personal/models` 是当前路径，`/v2` 仍可能 401；
/// 国际：`/v2/enterprises/personal/models` 仍然有效，`/console` 会 302。
fn enterprise_model_paths(edition: Edition) -> &'static [&'static str] {
    match edition {
        Edition::Domestic => &[
            "/console/enterprises/personal/models",
            "/v2/enterprises/personal/models",
        ],
        Edition::International => &[
            "/v2/enterprises/personal/models",
            "/console/enterprises/personal/models",
        ],
    }
}

fn enterprise_models_url(acc: &Value, path: &str) -> String {
    format!("{}{}", upstream_endpoint(acc), path)
}

/// 位掩码：某个模型出现在**哪几档**的模型列表里。
const MASK_DOMESTIC: u8 = 1 << 0;
const MASK_INTERNATIONAL: u8 = 1 << 1;

fn edition_mask(e: Edition) -> u8 {
    match e {
        Edition::Domestic => MASK_DOMESTIC,
        Edition::International => MASK_INTERNATIONAL,
    }
}

/// 模型 id → **出现在哪几档的列表里**（位掩码），由「拉模型列表」这条路径**累加**写入。
///
/// 反代池里国内版和国际版的号是混着的，而两版的模型列表不一样：拿只属于另一版的 model
/// 去打本版网关会被上游拒（`11102 only available for authorized users`）。所以请求进来先按
/// model 查这张表，**确实只属于另一版**时才拦。
///
/// 🔴 **必须是累加，不能是覆盖**：两版列表有大量重叠（`glm-5.3` / `hy3` / `lite` …），
/// 覆盖会让重叠模型被记成「后拉的那一档」，于是**另一档的入口连自己列表里的模型都 400 掉**。
/// 实测踩过：国际版列表后拉之后，`7863` 发 `glm-5.3` 直接报「属于国际版」。
fn model_routes() -> &'static Mutex<HashMap<String, u8>> {
    static ROUTES: std::sync::OnceLock<Mutex<HashMap<String, u8>>> = std::sync::OnceLock::new();
    ROUTES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 记下「这些模型**也**出现在这一档的列表里」。拉列表成功时调用（取并集，不覆盖）。
fn remember_model_routes(edition: Edition, ids: &[String]) {
    if let Ok(mut m) = model_routes().lock() {
        let bit = edition_mask(edition);
        for id in ids {
            *m.entry(id.clone()).or_insert(0) |= bit;
        }
    }
}

/// 某个 model **只**属于哪一档。
///
/// 只在「恰好出现在一档的列表里」时返回 `Some`；**两档都有、或谁都没见过 → `None`** ——
/// 这两种情况都不该拦，交给上游判定。（`deepseek-v4.1-flash` 这类「上游能用但没列出」的
/// 模型，可用 [`Endpoint::extra_models`] 显式放行。）
pub fn model_edition(model: &str) -> Option<Edition> {
    let mask = model_routes()
        .lock()
        .ok()
        .and_then(|m| m.get(model).copied())
        .unwrap_or(0);
    match mask {
        MASK_DOMESTIC => Some(Edition::Domestic),
        MASK_INTERNATIONAL => Some(Edition::International),
        _ => None,
    }
}

/// 解析版本标识（前端传 `domestic` / `international`）。
pub fn parse_edition_key(s: &str) -> Option<Edition> {
    match s.trim().to_ascii_lowercase().as_str() {
        "domestic" | "cn" | "国内版" => Some(Edition::Domestic),
        "international" | "intl" | "ai" | "国际版" => Some(Edition::International),
        _ => None,
    }
}

/// `/v1/models` 里 `owned_by` 的取值：让客户端一眼看出这个模型是哪一档的。
fn owner_tag(edition: Edition) -> &'static str {
    match edition {
        Edition::Domestic => "workbuddy-cn",
        Edition::International => "workbuddy-intl",
    }
}

/// 该账号所在档位的上游基址。
///
/// **国际版必须用 `https://www.workbuddy.ai`**——把国际版 token 发到
/// `codebuddy.cn` 会被网关拒掉。对照上游 `WbVariant::api_endpoint`。
fn upstream_endpoint(acc: &Value) -> &'static str {
    edition_of(acc).api_endpoint()
}

fn hex_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:032x}", nanos ^ 0x5eed_5eed_5eed_5eedu128)
}

/// 组装 chat 出站头族。
///
/// 两档的形态**不能共用**：
/// - **国内版**：完整复刻 5.13.2 桌面端内置 `agent-harness` 的
///   `buildConversationHeaders()` + `runIdentityHeaders()` + OTel trace 头族；
/// - **国际版**：`X-Conversation-*` 三头是渠道校验的必需项，保持原样。
fn chat_headers(
    acc: &Value,
    device_token: Option<&str>,
    conversation: Option<&str>,
) -> HashMap<String, String> {
    match edition_of(acc) {
        Edition::Domestic => domestic_chat_headers(acc, device_token, conversation),
        Edition::International => international_chat_headers(acc),
    }
}

/// 国内版：与官方桌面端（5.13.2 / agent-cli 2.185.0）逐头对齐。
///
/// ## 为什么不再用「8 个最小头」
///
/// PR #12 曾按 5.8.3 的日志结论只发 `authorization / user-agent / x-domain /
/// x-product / x-request-id / x-user-id`，理由是「多带 X-IDE-* 会被风控」。
/// 但 issue #11 的复测证明这条路走不通：**用同一套 8 头直连上游，仍然是第一条
/// 200、第二条 401**（`www-authenticate: invalid_token / Session has been revoked`）。
/// 说明问题不是「头太多」，而是「头不像官方客户端」。
///
/// 5.13.2 的真实链路是：renderer → CLI daemon（agent-harness）→ 上游。
/// `buildConversationHeaders()` 每次模型调用都会带：
///
/// - `X-Conversation-ID / X-Conversation-Request-ID / X-Conversation-Message-ID`
/// - `X-Request-ID / X-Root-Request-ID / X-Agent-Intent(craft) /
///   X-Agent-Type(main) / X-Agent-Runtime(local-agent) / X-Agent-Core(agent-cli) /
///   X-Agent-Purpose(conversation)`
/// - `X-IDE-Type / X-IDE-Name / X-IDE-Version`（来自桌面端注入的
///   `CLIENT_INFO_IDE_TYPE=WorkBuddy`，不是产品配置里的 `platform: CLI`）
/// - `traceparent / b3 / X-B3-* / X-Trace-ID`
///
/// 再叠加 `runIdentityHeaders()` 的 `X-User-Id / X-Userinfo` 和
/// `privateDataHeader()` 的 `X-Private-Data`，以及桌面端 ACP 在 prompt 前注入的
/// `X-Device-Token`。这些不是可选装饰 —— 缺任何一族，请求形状都与官方不同。
fn domestic_chat_headers(
    acc: &Value,
    device_token: Option<&str>,
    conversation: Option<&str>,
) -> HashMap<String, String> {
    let mut h = HashMap::new();
    let uid = acc.get("uid").and_then(Value::as_str).unwrap_or("");
    let at = acc.get("access_token").and_then(Value::as_str).unwrap_or("");

    h.insert("Content-Type".into(), "application/json".into());
    h.insert("Accept".into(), "text/event-stream".into());
    // 官方桌面端显式要求上游不要压缩（SSE 逐块解析）；reqwest 默认会加
    // gzip，经过网络桥时也会原样转给 Node，这里统一收敛成 identity。
    h.insert("Accept-Encoding".into(), "identity".into());
    h.insert("User-Agent".into(), desktop_user_agent());
    if !at.is_empty() {
        h.insert("Authorization".into(), format!("Bearer {at}"));
    }
    if !uid.is_empty() {
        h.insert("X-User-Id".into(), uid.into());
    }
    // 🔴 必须与 chat host 一致，不能沿用账号库里的 OAuth `domain`：那可能是
    // `www.codebuddy.cn` / `copilot.tencent.com`，正好构成「WorkBuddy token +
    // CLI 域名」的身份错配，是本次批量吊销的判定依据之一。
    h.insert("X-Domain".into(), CN_CHAT_DOMAIN.into());
    h.insert("X-Product".into(), "SaaS".into());
    h.insert("X-Private-Data".into(), "true".into());

    // 会话头族：官方 `buildConversationHeaders()` 一次模型调用生成一组。
    // X-Conversation-ID 用的是会话 UUID（raw 抓包里的 session_id），
    // message / request id 是 32 位十六进制。
    // 同一段对话（session_key）复用同一个 X-Conversation-ID，只有消息 ID
    // 逐请求变化。此前每次请求都换 conversation id，等于每一轮都新开一个会话，
    // 与官方客户端「一个会话一串请求」的形状不同。
    let conversation_id = conversation
        .filter(|key| !key.is_empty())
        .map(|key| {
            use sha1::{Digest, Sha1};
            let mut digest = Sha1::new();
            digest.update(key.as_bytes());
            digest.update(uid.as_bytes());
            let hash = digest.finalize();
            let mut bytes = [0u8; 16];
            bytes.copy_from_slice(&hash[..16]);
            uuid::Uuid::from_bytes(bytes).to_string()
        })
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let message_id = hex_id();
    h.insert("X-Conversation-ID".into(), conversation_id.clone());
    h.insert("X-Conversation-Request-ID".into(), conversation_id.clone());
    h.insert("X-Root-Request-ID".into(), conversation_id);
    h.insert("X-Conversation-Message-ID".into(), message_id.clone());
    h.insert("X-Request-ID".into(), message_id);
    h.insert("X-Agent-Intent".into(), "craft".into());
    h.insert("X-Agent-Type".into(), "main".into());
    h.insert("X-Agent-Runtime".into(), "local-agent".into());
    h.insert("X-Agent-Core".into(), "agent-cli".into());
    h.insert("X-Agent-Purpose".into(), "conversation".into());

    // 桌面端通过 CLIENT_INFO_* 注入的身份；产品配置里的 platform 是 CLI，
    // 那是给纯 CLI 用的，桌面端会话必须报 WorkBuddy。
    h.insert("X-IDE-Type".into(), "WorkBuddy".into());
    h.insert("X-IDE-Name".into(), "WorkBuddy".into());
    h.insert("X-IDE-Version".into(), desktop_version());

    for (k, v) in official::trace_headers() {
        h.insert(k, v);
    }
    if let Some(userinfo) = official::userinfo_header(uid) {
        h.insert("X-Userinfo".into(), userinfo);
    }
    // 官方 `device-token.js` 在取不到令牌时会发 `X-Device-Token-Error`
    // （chat 场景是 TURING_UNAVAILABLE / TURING_LOOKUP_FAILED），而不是把头
    // 整个省掉。要么有令牌、要么有明确的失败码，二者必居其一。
    match device_token.map(str::trim).filter(|t| !t.is_empty()) {
        Some(token) => {
            h.insert("X-Device-Token".into(), token.to_string());
        }
        None => {
            h.insert("X-Device-Token-Error".into(), "TURING_UNAVAILABLE".into());
        }
    }
    h
}

/// 国际版：沿用既有头族（`X-Conversation-*` 是渠道校验的必需头）。
fn international_chat_headers(acc: &Value) -> HashMap<String, String> {
    let mut h = HashMap::new();
    let uid = acc.get("uid").and_then(Value::as_str).unwrap_or("");
    let at = acc.get("access_token").and_then(Value::as_str).unwrap_or("");
    let domain = acc.get("domain").and_then(Value::as_str).unwrap_or("");

    h.insert("Content-Type".into(), "application/json".into());
    h.insert(
        "Accept".into(),
        "application/json, text/event-stream".into(),
    );
    h.insert("X-Requested-With".into(), "XMLHttpRequest".into());
    let endpoint = chat_endpoint(acc);
    h.insert("Origin".into(), endpoint.into());
    h.insert("Referer".into(), format!("{endpoint}/"));
    h.insert("User-Agent".into(), desktop_user_agent());
    h.insert("X-CodeBuddy-Request".into(), "1".into());
    h.insert("Accept-Language".into(), "zh-CN".into());

    if !at.is_empty() {
        h.insert("Authorization".into(), format!("Bearer {at}"));
    } else {
        h.insert("X-No-Authorization".into(), "1".into());
    }
    if !uid.is_empty() {
        h.insert("X-User-Id".into(), uid.into());
    } else {
        h.insert("X-No-User-Id".into(), "1".into());
    }
    if !domain.is_empty() {
        h.insert("X-Domain".into(), domain.into());
    } else {
        h.insert("X-No-Department-Info".into(), "1".into());
    }
    match acc.get("enterpriseId").and_then(Value::as_str) {
        Some(v) if !v.is_empty() => {
            h.insert("X-Enterprise-Id".into(), v.into());
        }
        _ => {
            h.insert("X-No-Enterprise-Id".into(), "1".into());
        }
    }
    // 用量归属：伪装成桌面端会话，避免上游统计里 client 为空。
    h.insert("X-Agent-Purpose".into(), "conversation".into());
    h.insert("X-IDE-Name".into(), "WorkBuddy".into());
    h.insert("X-IDE-Type".into(), "desktop".into());
    h.insert("X-Product".into(), "WorkBuddy".into());

    // 会话头族（一次对话轮复用同一个聚合主键）。
    let conv_req = hex_id();
    let msg = hex_id();
    // 🔴🔴 `X-Conversation-ID` 是国际版渠道校验的**必需头**，缺它必被 11128 打回。
    //
    // 2026-10-26 对照实验（国际版 `www.workbuddy.ai`，同一个号、同一套其余头、
    // 同一个 payload，只有头数不同）：
    //
    // | 请求 | 结果 |
    // |---|---|
    // | `/v2/chat/completions` + 原有 2 个会话头 | **11128 `request illegal`** |
    // | `/v2/chat/completions` + 补上 `X-Conversation-ID` | **200 ✅** |
    //
    // 这正是 10-17~10-26 期间「国际版 5/5 号全挂、换 4 种 UA 全挂、同 token 读
    // 模型清单却 200」的原因 —— 当时据此判定「上游按调用方身份封禁、本地无解」，
    // **结论是错的**：它只是一道「头存在性」检查，补上就过。
    // 上游只查**存在性**，不校验值，所以复用同一个会话主键即可。
    //
    // （另一说国际版 chat 路由已迁到 `/console/chat/completions`；实测旧 `/v2`
    //  补齐三个头同样 200，故不切换路由，免得撞上 console 侧的另一道限流闸门。）
    h.insert("X-Conversation-ID".into(), conv_req.clone());
    h.insert("X-Conversation-Request-ID".into(), conv_req.clone());
    h.insert("X-Conversation-Message-ID".into(), msg.clone());
    h.insert("X-Request-ID".into(), msg.clone());
    h.insert("X-Root-Request-ID".into(), conv_req.clone());
    h.insert("X-Trace-ID".into(), conv_req.clone());
    h.insert("X-B3-TraceId".into(), conv_req);
    h.insert("X-B3-SpanId".into(), msg[..16].to_string());
    h.insert("X-B3-Sampled".into(), "1".into());
    h
}

/// 只读模型清单接口的出站头。
///
/// 这条链路仍打账号接口域 `www.codebuddy.cn`，因此 `X-Domain` **必须与 host
/// 一致**（[`Edition::api_domain`]），不能复用 chat 的官方形态 —— chat 的
/// `X-Domain` 固定为 `www.workbuddy.cn`，拿它去打 codebuddy.cn 会被网关按
/// 「令牌域与 X-Domain 不一致」拒绝。
fn model_list_headers(acc: &Value) -> HashMap<String, String> {
    match edition_of(acc) {
        Edition::Domestic => {
            let mut h = HashMap::new();
            h.insert("Content-Type".into(), "application/json".into());
            h.insert("Accept".into(), "application/json".into());
            h.insert("User-Agent".into(), desktop_user_agent());
            if let Some(at) = acc
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                h.insert("Authorization".into(), format!("Bearer {at}"));
            }
            if let Some(uid) = acc.get("uid").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                h.insert("X-User-Id".into(), uid.to_string());
            }
            h.insert("X-Domain".into(), Edition::Domestic.api_domain().into());
            h.insert("X-Product".into(), "SaaS".into());
            h.insert("X-Request-ID".into(), hex_id());
            h
        }
        Edition::International => international_chat_headers(acc),
    }
}

/// `/v3/config` 的请求头**不能**直接复用 [`chat_headers`]：
/// 真机这条链路由 RPC 层发起，不带 `X-Requested-With` / `X-CodeBuddy-Request`，
/// `X-Product` 用的是 `SaaS` 而不是 `WorkBuddy`，且必带随机 `X-Request-ID`。
/// 口径来自同类项目对两域真机抓包的逐头对照（2026-10-30）。
fn v3_config_headers(acc: &Value) -> HashMap<String, String> {
    let mut h = HashMap::new();
    let endpoint = upstream_endpoint(acc);
    h.insert("Accept".into(), "application/json, text/plain, */*".into());
    h.insert("Origin".into(), endpoint.into());
    h.insert("Referer".into(), format!("{endpoint}/"));
    h.insert("User-Agent".into(), desktop_user_agent());
    h.insert("X-Product".into(), "SaaS".into());
    h.insert("X-Request-ID".into(), hex_id());
    h.insert("Accept-Language".into(), "zh-CN".into());
    let at = acc.get("access_token").and_then(Value::as_str).unwrap_or("");
    if !at.is_empty() {
        h.insert("Authorization".into(), format!("Bearer {at}"));
    }
    if let Some(uid) = acc.get("uid").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        h.insert("X-User-Id".into(), uid.to_string());
    }
    if let Some(domain) = acc.get("domain").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        h.insert("X-Domain".into(), domain.to_string());
    }
    h
}

/// 上游网关只认少数几种内容块类型。客户端（zcode / Cursor / 各类 Agent）常发
/// OpenAI 较新的 `type:"file"`、Responses 的 `input_file`、Anthropic 的 `document`，
/// 原样透传会被上游直接 400，且报错看不出是哪来的：
/// `{"code":11101,"msg":"Parse message failed: unsupported content type at index 0: file"}`
///
/// 这里把它们降级成文本：能解出文本就内联，否则留一行占位说明。
/// 降级记录进 `degraded`，最后随响应头 `x-wb-switch-degraded` 回到客户端。
fn sanitize_messages(messages: &Value, degraded: &mut Vec<String>) -> Value {
    let Some(arr) = messages.as_array() else {
        return messages.clone();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let mut m = item.clone();
        // 🔴 角色必须收敛到官方客户端认识的四种：system / user / assistant / tool。
        //
        // 上游两道网关（国内 `codebuddy.cn` / 国际 `workbuddy.ai`）都把 `developer`
        // 判成「非官方渠道」，整条请求被 **400 `11128 Illegal API invocation from an
        // unapproved channel`** 打回。实测单变量对照（两版各 3/3 稳定复现）：
        //
        // | messages | 结果 |
        // |---|---|
        // | `[system, developer(长正文), user]` | `11128` |
        // | `[system, system(同一正文), user]` | `200` |
        // | `[system, user(同一正文), user]` | `200` |
        //
        // DSH 这类客户端会把 system prompt 用 `developer` 角色发出去（OpenAI 自 o1 起
        // 引入的 system 别名，语义等价）。改写它**不丢任何内容**，只是换回上游认的角色。
        // 其它未知角色同理按 system 处理；旧 OpenAI 的 `function` 角色映射成 `tool`。
        // ⚠️ 必须在下面「system 环境注入净化」**之前**做，这样开发者消息也能吃到净化。
        // 先拷成 owned：下面要改 `m["role"]`，不能继续持有它的只读借用。
        let role = m
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mapped = match role.as_str() {
            "system" | "user" | "assistant" | "tool" => None,
            "developer" => Some("system"),
            "function" => Some("tool"),
            _ => Some("system"),
        };
        if let Some(new_role) = mapped {
            m["role"] = Value::String(new_role.to_string());
            let tag = match role.as_str() {
                "developer" => "developer-role".to_string(),
                "function" => "function-role".to_string(),
                other => format!("role-{other}->{new_role}"),
            };
            degraded.push(tag);
        }
        // system 消息先过一遍「环境注入」净化，见 strip_env_injection 的说明。
        if m.get("role").and_then(Value::as_str) == Some("system") {
            if let Some(cleaned) = m
                .get("content")
                .and_then(Value::as_str)
                .and_then(strip_env_injection)
            {
                degraded.push("system-env".to_string());
                m["content"] = Value::String(cleaned);
            }
        }
        let Some(parts) = m.get("content").and_then(Value::as_array) else {
            // content 是字符串（最常见）或压根没有：原样放行。
            out.push(m);
            continue;
        };
        let mut kept: Vec<Value> = Vec::with_capacity(parts.len());
        for p in parts {
            match content_part(p, degraded) {
                Some(text) => kept.push(json!({ "type": "text", "text": text })),
                None => kept.push(p.clone()),
            }
        }
        if kept.is_empty() {
            kept.push(json!({ "type": "text", "text": "[内容块已省略：上游不支持该类型]" }));
        }
        m["content"] = Value::Array(kept);
        out.push(m);
    }
    Value::Array(out)
}

/// 摘掉 system prompt 末尾的**环境上下文注入块**。
///
/// 上游在 2026-10-09 起上线了一道**渠道校验**：它会识别 system prompt 里模仿
/// Claude Code 的环境注入（`gitStatus:` / `Current branch:` / `Main branch` /
/// `Git user:` / `Recent commits:` …），命中就把整条请求判成「非官方客户端」：
///
/// ```text
/// {"code":11128,"msg":"Illegal API invocation from an unapproved channel",
///  "displayMsg":{"zh":"请求被拦截，请重新发送"},
///  "displayTips":{"zh":"这次调用没通过渠道校验，可能不是官方客户端发出的。"}}
/// ```
///
/// 🔴 这**不是**出站请求头伪装不够——同一套头、同一个号，只去掉这段就能过。
/// 也**不是**单个关键词：把这段单独拎出来测是通过的，「长前缀 + 这段」的组合
/// 才必然命中，说明上游认的是累积出来的整体模式。
///
/// 实测（**假 model 名，零额度消耗**，靠返回码区分）：
///
/// | 请求 | 结果 |
/// |---|---|
/// | 前 10132 字 | `11102` 过了渠道校验，只是 model 不存在 |
/// | 前 10132 字 + `"x"*39`（同长度换内容） | `11102` 仍通过 |
/// | 前 10132 字 + 真实触发段 | `11128` 命中 |
/// | 去掉 `gitStatus:` 之后整块 | `11102` 恢复 |
/// | 把 system 改成 user | `11102` 恢复 |
///
/// 处理方式：从**最后一个** `gitStatus:` 起截断。ZCode 把这段环境快照追加在
/// system prompt 末尾，丢掉它只是让模型看不到 git 状态——而 ZCode 每轮都会重新
/// 注入，代价远小于整条请求被打回重试。
///
/// 返回 `None` = 没有可摘的块（原样透传，例如没注入过的短 system prompt）。
fn strip_env_injection(text: &str) -> Option<String> {
    let idx = text.rfind("gitStatus:")?;
    let cleaned = text[..idx].trim_end();
    // 摘完什么都不剩就别动，免得把 system prompt 整条清空。
    if cleaned.is_empty() {
        return None;
    }
    Some(cleaned.to_string())
}

// 部分网关在 JSON 前加 HTTP 状态，或把原始错误再序列化进 message。
fn error_object(text: &str) -> Option<Value> {
    let text = text.trim();
    let text = match text.split_once(':') {
        Some((prefix, rest)) if prefix.len() == 3 && prefix.bytes().all(|b| b.is_ascii_digit()) => rest.trim_start(),
        _ => text,
    };
    if !text.starts_with('{') {
        return None;
    }
    serde_json::from_str(text).ok()
}

fn numeric_code(code: &Value) -> Option<u64> {
    code.as_u64().or_else(|| {
        let text = code.as_str()?.trim();
        if text.starts_with('+') || (text.len() > 1 && text.starts_with('0')) {
            return None;
        }
        text.parse().ok()
    })
}

// 拒绝优先于包装层 HTTP 状态或瞬时错误。保留原来的数字/字符串，供调用方读取。
#[derive(Default)]
struct UpstreamError {
    code: Option<Value>,
    message: Option<String>,
    request_id: Option<String>,
    channel_message: bool,
    retry_disabled: bool,
}

impl UpstreamError {
    fn parse(text: &str) -> Self {
        let mut result = Self::default();
        if let Some(body) = error_object(text) {
            result.inspect(&body, 0);
            result.message = [
                "/error/message", "/error/msg", "/message", "/msg", "/displayMsg/en", "/displayMsg/zh",
                "/displayTips/en", "/displayTips/zh", "/error",
            ]
            .into_iter()
            .find_map(|path| body.pointer(path).and_then(Value::as_str))
            .map(str::trim)
            .filter(|msg| !msg.is_empty())
            .map(str::to_owned);
        } else {
            result.channel_message = channel_message(text);
        }
        result
    }

    fn inspect(&mut self, body: &Value, depth: usize) {
        fn priority(code: &Value) -> u8 {
            match numeric_code(code) {
                Some(11140) => 3,
                Some(11128) => 2,
                Some(10085) => 1,
                _ => 0,
            }
        }
        self.retry_disabled |= [body, &body["error"], &body["data"]]
            .into_iter().any(upstream_retry_disabled);
        // 只从额外的包装层提取拒绝，禁止根据嵌套的瞬时码新增重试。
        if depth == 0 {
            self.code = ["/error/code", "/code", "/error/errorCode"]
                .into_iter()
                .filter_map(|path| body.pointer(path))
                .find(|code| code.is_number() || code.is_string())
                .cloned();
        }
        for path in [
            "/error/code", "/code", "/error/errorCode", "/errorCode", "/data/code",
            "/data/error/code", "/extError/code", "/error/provider_error/code",
        ] {
            let Some(code) = body.pointer(path) else { continue };
            if priority(code) > self.code.as_ref().map(priority).unwrap_or(0) {
                self.code = Some(code.clone());
            }
        }
        if self.request_id.is_none() {
            self.request_id = ["/requestId", "/error/requestId"]
                .into_iter()
                .find_map(|path| body.pointer(path).and_then(Value::as_str))
                .filter(|id| !id.is_empty() && id.len() <= 64 && !id.contains(char::is_control))
                .map(str::to_owned);
        }
        for path in [
            "/message", "/msg", "/error", "/error/message", "/error/msg", "/error/provider_error",
            "/data/message", "/data/msg", "/displayMsg/en", "/displayTips/en",
        ] {
            let Some(message) = body.pointer(path).and_then(Value::as_str) else { continue };
            if depth < 2 {
                if let Some(inner) = error_object(message) {
                    self.inspect(&inner, depth + 1);
                    continue;
                }
            }
            self.channel_message |= channel_message(message);
        }
    }

    /// 保留原始响应和业务码，显示文案与重试决策使用同一份分类结果。
    fn normalized(&self, text: &str) -> Value {
        let message = self.message.as_deref().unwrap_or_else(|| {
            if text.trim().is_empty() { "Upstream returned an error without a message." } else { text.trim() }
        });
        const LIMIT: usize = 4 * 1024;
        let message = if message.len() > LIMIT {
            format!("{}…", &message[..cut_at(message, LIMIT)])
        } else {
            message.to_string()
        };
        let mut error = json!({"message": message, "type": "upstream_error", "provider_error": text});
        if let Some(code) = &self.code {
            error["code"] = code.clone();
        }
        json!({"error": error})
    }

    fn response(&self, status: StatusCode, text: &str) -> Response {
        (status, Json(self.normalized(text))).into_response()
    }

    fn number(&self) -> Option<u64> {
        self.code.as_ref().and_then(numeric_code)
    }

    fn is_channel_block(&self) -> bool {
        self.number() == Some(11128) || (self.number() != Some(11140) && self.channel_message)
    }

    fn policy_denied(&self) -> bool {
        self.channel_message || matches!(self.number(), Some(10085 | 11128 | 11140))
    }

    fn transient_code(&self) -> Option<u64> {
        self.number().filter(|code| matches!(code, 11133 | 11134 | 14003) && !self.policy_denied())
    }
}

fn channel_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("unapproved channel") || lower.contains("request illegal")
}

/// 积分查询使用相同的拒绝判定。明确拒绝时同时禁止刷新和旧接口回退。
pub(super) fn upstream_stops_retry(response: &Value) -> bool {
    let mut error = UpstreamError::default();
    error.inspect(response, 0);
    error.retry_disabled || error.policy_denied()
}

/// 模型侧瞬时故障的重试次数（退避见 [`MODEL_RETRY_BACKOFF_MS`]）。
const MAX_MODEL_RETRY: usize = 3;
/// 退避梯度：1s → 3s → 8s（合计 12s）。
///
/// 参考实现用的是 1/4/10/25s（总预算 ≤40s）。这里取更短的一档：
/// 反代是**同步阻塞**客户端的，压到 12s 以免客户端先超时断开，
/// 而实测这类故障窗口通常几秒内就恢复。
const MODEL_RETRY_BACKOFF_MS: [u64; MAX_MODEL_RETRY] = [1_000, 3_000, 8_000];

fn upstream_retry_disabled(incoming: &Value) -> bool {
    incoming.pointer("/retry_policy/retry").and_then(Value::as_bool) == Some(false)
}

fn should_retry_account_error(
    status: StatusCode,
    retries_disabled: bool,
    policy_denied: bool,
    retry_count: usize,
) -> bool {
    !retries_disabled
        && !policy_denied
        && retry_count < MAX_ACCOUNT_RETRY
        && (status.as_u16() == 429 || status.is_server_error())
}

fn channel_block_error_message(edition_label: &str, status: u16, retries_disabled: bool) -> String {
    let retry_note = if retries_disabled {
        "retry_policy.retry=false，未执行代理自动重发。"
    } else {
        "对这类策略拒绝不会自动重发。"
    };
    format!(
        "上游拒绝了这次请求（{edition_label}，HTTP {status}）。这是上游对客户端或渠道的策略拒绝，\
         不能据此认定账号失效；该错误不会触发换号或账号冷却。{retry_note}\
         请使用上游批准的客户端/渠道，或向上游确认访问权限。"
    )
}

/// 上游 APISIX / openresty 边缘网关返回的 **HTML 401**。
///
/// 网关 HTML 页面没有业务码，不能单凭它判断是否吊销。
///
/// 处置原则（issue #11）：
/// - **不把它当「token 过期」立刻判死** —— 页面里没有业务码，可能只是边缘节点抖动；
/// - **也不在这里触发 refresh** —— 真实吊销会由 refresh 的 `12153` 证实，
///   提前轮换 RT 反而会再消耗一次令牌家族；
/// - 账号留在池里，给客户端一句能读的说明，等下一轮请求重新判定。
fn is_edge_gateway_html_401(status: StatusCode, text: &str) -> bool {
    if status.as_u16() != 401 {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    (lower.contains("<html") || lower.contains("authorization required"))
        && (lower.contains("openresty")
            || lower.contains("apisix")
            || lower.contains("authorization required"))
}

/// 在上游原文里扫第一个 `YYYY-MM-DD HH:MM:SS`（按 UTC+8 解释）。
///
/// 🔴 **不用中文关键词定位**：上游的 JSON 会把中文转义成 `\uXXXX`，
/// `contains("将在")` / `find("频率限制")` 这类判断在转义体上全线失效
/// （v1.6.15 的解析就是这么失败的）。日期时间串是纯 ASCII，
/// 在任何转义形式下都保持原样。
fn find_reset_datetime(text: &str) -> Option<i64> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() < 19 {
        return None;
    }
    let offset = FixedOffset::east_opt(8 * 3600)?;
    for start in 0..=(chars.len() - 19) {
        let candidate: String = chars[start..start + 19].iter().collect();
        let b = candidate.as_bytes();
        if b[4] != b'-' || b[7] != b'-' || b[10] != b' ' || b[13] != b':' || b[16] != b':' {
            continue;
        }
        if let Ok(naive) = NaiveDateTime::parse_from_str(&candidate, "%Y-%m-%d %H:%M:%S") {
            if let Some(dt) = offset.from_local_datetime(&naive).single() {
                return Some(dt.timestamp_millis());
            }
        }
    }
    None
}

/// 解析上游「使用频率超限」响应，返回重置时刻（毫秒）。
///
/// 判定关键词保持 ASCII 优先：`60004` 是稳定错误码，数字不会被转义；
/// 中文 `频率限制` 只作为补充（未转义时才有用）。
fn rate_limit_reset_ms(text: &str) -> Option<i64> {
    if !(text.contains("60004") || text.contains("频率限制")) {
        return None;
    }
    find_reset_datetime(text)
}

/// 调试落盘开关：`~/.wb-switch/DEBUG_DUMP` **存在**时，把发往上游的真实请求体
/// 与失败响应写到 `~/.wb-switch/dump/`。
///
/// 🔴 用「开关文件」而不是环境变量：这样**不必改启动方式**（照常双击即可，
/// 免得从终端启动时继承到 `HTTP_PROXY` 之类变量），排查完删掉开关文件就停。
/// 关掉时这里只做一次 `Path::exists()`，开销可忽略。
///
/// 用途：某些 11128 只在真实客户端（DSH 等）的完整报文下复现，
/// 而我们无法从会话存储里看到实际发出的字段 —— 只能把它拦下来看。
fn debug_dump_enabled() -> bool {
    home_dir().join(".wb-switch").join("DEBUG_DUMP").exists()
}

fn debug_dump(name: &str, payload: &str) {
    if !debug_dump_enabled() {
        return;
    }
    let dir = home_dir().join(".wb-switch").join("dump");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(name), payload);
}

/// 单个内容块：`None` = 原样保留，`Some(text)` = 降级成文本块。
fn content_part(part: &Value, degraded: &mut Vec<String>) -> Option<String> {
    let ty = part.get("type").and_then(Value::as_str).unwrap_or("text");
    match ty {
        // 上游认识的原生块。
        "text" | "input_text" | "image_url" | "input_image" => None,
        // 附件类：能解出文本就内联，否则占位。
        "file" | "input_file" | "file_url" | "document" | "image_file" | "input_audio"
        | "audio_url" => {
            degraded.push(ty.to_string());
            Some(attachment_note(ty, part))
        }
        // 其余未知类型一律降级：宁可少一块内容，也不要整条请求被 400。
        _ => {
            degraded.push(ty.to_string());
            Some(format!("[{ty} 内容块已省略：上游不支持该类型]"))
        }
    }
}

/// 附件块的占位/内联文本。
fn attachment_note(ty: &str, part: &Value) -> String {
    let obj = part
        .get("file")
        .or_else(|| part.get("document"))
        .or_else(|| part.get("image_file"))
        .or_else(|| part.get("input_file"))
        .unwrap_or(part);
    let name = obj
        .get("filename")
        .or_else(|| obj.get("name"))
        .or_else(|| obj.get("file_id"))
        .and_then(Value::as_str)
        .unwrap_or("未命名附件");
    let data = obj
        .get("file_data")
        .or_else(|| obj.get("data"))
        .or_else(|| obj.get("base64"))
        .and_then(Value::as_str);
    match data.and_then(decode_text_data) {
        Some(text) => format!("[附件 {name}]\n{text}"),
        None => format!("[{ty} 附件 {name} 已省略：上游不支持该内容类型，仅文本类附件会内联]"),
    }
}

/// 只在能确定是文本时才解码：二进制（PDF/图片/音频）一律不解 ——
/// 把几十 KB 的 base64 灌进上下文比丢掉这块内容更糟。
fn decode_text_data(data: &str) -> Option<String> {
    use base64::Engine;
    /// 单个附件最多内联这么多字符。
    const MAX: usize = 64 * 1024;

    let Some(rest) = data.strip_prefix("data:") else {
        // 没有 data URL 前缀 = 客户端已经给了明文。
        return Some(clamp(data));
    };
    let (meta, b64) = rest.split_once(";base64,")?;
    let mime = meta.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let textual = mime.starts_with("text/")
        || mime.contains("json")
        || mime.contains("xml")
        || mime.contains("javascript")
        || mime.contains("yaml")
        || mime.contains("csv")
        || mime.contains("markdown");
    if !textual {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .ok()?;
    if bytes.len() <= MAX {
        return Some(String::from_utf8_lossy(&bytes).to_string());
    }
    let mut t = String::from_utf8_lossy(&bytes[..MAX]).to_string();
    t.push_str("\n…（附件过长，已截断）");
    Some(t)
}

fn clamp(s: &str) -> String {
    const MAX: usize = 64 * 1024;
    if s.len() <= MAX {
        return s.to_string();
    }
    let mut t = s[..cut_at(s, MAX)].to_string();
    t.push_str("\n…（附件过长，已截断）");
    t
}

/// 按 UTF-8 边界往回退，避免切碎多字节字符。
fn cut_at(s: &str, max: usize) -> usize {
    let mut i = max.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// 降级记录的摘要，用作响应头（必须 ASCII）。
fn degraded_summary(degraded: &[String]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for t in degraded {
        match counts.iter_mut().find(|(k, _)| k == t) {
            Some((_, n)) => *n += 1,
            None => counts.push((t.clone(), 1)),
        }
    }
    counts
        .iter()
        .map(|(k, n)| format!("{k}={n}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// 给响应挂上降级摘要头（没降级就不挂）。
fn with_degraded_header(mut resp: Response, degraded: &[String]) -> Response {
    if degraded.is_empty() {
        return resp;
    }
    if let Ok(v) = HeaderValue::from_str(&degraded_summary(degraded)) {
        resp.headers_mut().insert("x-wb-switch-degraded", v);
    }
    resp
}

/// 模型目录声明的输出上限（`maxOutputTokens`）。
///
/// 用 15 分钟内的新鲜缓存；过期缓存也能用 —— 客户端启动时至少拉过一次目录，
/// 为了夹一个 token 数再打一次上游不划算。
fn catalog_max_output(edition: Edition, model: &str) -> Option<u64> {
    cached_models(edition)
        .or_else(|| stale_models(edition))
        .and_then(|c| c.meta.get(model).and_then(|m| m.max_output_tokens))
        .filter(|n| *n > 0)
}

/// 输出预算归一化，保证出站字段是官方客户端会发的那一种。
///
/// - 新 OpenAI 字段 `max_completion_tokens` → 上游唯一认识的 `max_tokens`
///   （以前直接丢掉，表现为「客户端设了输出上限、上游完全不知道」）
/// - 按目录 `maxOutputTokens` 收敛：ZCode 报 `384000`，远超模型真实上限
///   （目录里 `deepseek-v4.1-flash` 是 16384），原样发会被上游判参数非法
/// - 客户端没给就补目录上限：官方客户端本来就按目录值发，不需要上游猜
fn normalize_output_budget(
    body: &mut Value,
    incoming: &Value,
    cap: Option<u64>,
    degraded: &mut Vec<String>,
) {
    if body.get("max_tokens").is_none() {
        if let Some(alias) = incoming
            .get("max_completion_tokens")
            .and_then(Value::as_u64)
        {
            if alias > 0 {
                body["max_tokens"] = json!(alias);
                degraded.push("max-completion-tokens".to_string());
            }
        }
    }
    let Some(current) = body.get("max_tokens").and_then(Value::as_u64) else {
        if let Some(cap) = cap {
            body["max_tokens"] = json!(cap);
        }
        return;
    };
    // OpenAI 语义里 `max_tokens: 0` 是「不限制」，上游当非法参数；删掉让上游用默认。
    if current == 0 {
        if let Some(obj) = body.as_object_mut() {
            obj.remove("max_tokens");
        }
        degraded.push("max-tokens-zero".to_string());
        return;
    }
    if let Some(cap) = cap {
        if current > cap {
            body["max_tokens"] = json!(cap);
            degraded.push(format!("max-tokens-clamped {current}->{cap}"));
        }
    }
}

/// 国内版：补齐官方 5.13.2 模型请求体里**固定存在**的字段。
///
/// 对照 2026-12-21 桌面端真实抓包（`OTEL_LOG_RAW_API_BODIES`），官方每条
/// conversation 请求都带：
///
/// ```json
/// {"model":"hy4std","temperature":0.9,"max_tokens":64000,
///  "stream":true,"stream_options":{"include_usage":true},
///  "reasoning_effort":"high","verbosity":"high",
///  "extra_vars":{"harnessMetadata":"{...}","initiator":"user","interactionType":"prompt"},
///  "cache_retention":"long","reasoning_summary":"auto"}
/// ```
///
/// 反代此前只透传客户端发来的字段，于是同一条请求在「字段集合」上就和官方
/// 不同：缺 `verbosity` / `cache_retention` / `reasoning_summary` / `extra_vars`。
/// 这些不是上游必需参数，但它们是**请求形状**的一部分，缺了就是非官方客户端。
fn align_domestic_request_fields(body: &mut Value, model: &str, degraded: &mut Vec<String>) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    // 官方按模型目录的 `temperature` 发；hy4 系是 0.9，DeepSeek 系是 1。
    // 只对能确认的模型族补，未知模型不乱加参数。
    if !obj.contains_key("temperature") {
        if model.starts_with("hy4") {
            obj.insert("temperature".into(), json!(0.9));
            degraded.push("temperature-default 0.9".into());
        } else if model.contains("deepseek") {
            obj.insert("temperature".into(), json!(1.0));
            degraded.push("temperature-default 1".into());
        }
    }
    // 第三方客户端的思考字段不在官方请求体里，先翻译再删除：
    // - ZCode 发 `thinking:{type:"enabled"}` + `reasoning_effort:"max"`
    // - Qwen 系客户端发 `enable_thinking` / `chat_template_kwargs`
    // 官方只认 `reasoning_effort`，且模型目录里 deepseek/hy4 只有 `high`。
    if let Some(thinking) = obj.remove("thinking") {
        let disabled = thinking
            .get("type")
            .and_then(Value::as_str)
            .map(|t| t == "disabled")
            .unwrap_or(false);
        if disabled {
            obj.insert("reasoning_effort".into(), json!("none"));
        }
        degraded.push("thinking-normalized".into());
    }
    if let Some(enabled) = obj.remove("enable_thinking") {
        if enabled.as_bool() == Some(false) {
            obj.insert("reasoning_effort".into(), json!("none"));
        }
        degraded.push("enable-thinking-normalized".into());
    }
    obj.remove("chat_template_kwargs");
    obj.remove("reasoning");
    if obj.get("reasoning_effort").and_then(Value::as_str) == Some("max") {
        obj.insert("reasoning_effort".into(), json!("high"));
        degraded.push("reasoning-effort max->high".into());
    }

    obj.entry("verbosity".to_string()).or_insert(json!("high"));
    obj.entry("cache_retention".to_string())
        .or_insert(json!("long"));
    let reasoning = obj
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !reasoning.is_empty() && reasoning != "none" {
        obj.entry("reasoning_summary".to_string())
            .or_insert(json!("auto"));
    }
    if !obj.contains_key("extra_vars") {
        let context_window_id = uuid::Uuid::new_v4().to_string();
        let meta = json!({
            "schemaVersion": 1,
            "harnessVersion": super::edition::DESKTOP_CLI_VERSION,
            "stepIndex": 0,
            "contextWindowId": context_window_id,
            "agent": { "depth": 0 },
        });
        obj.insert(
            "extra_vars".into(),
            json!({
                "harnessMetadata": serde_json::to_string(&meta).unwrap_or_default(),
                "initiator": "user",
                "interactionType": "prompt",
            }),
        );
    }
}

/// 把 OpenAI 入站体改写成上游形态（强制流式、去掉上游不认识的字段）。
fn build_upstream_body(incoming: &Value, edition: Edition, degraded: &mut Vec<String>) -> Value {
    build_upstream_body_ex(incoming, edition, degraded, false)
}

/// `aggressive = true` 时启用**最大强度归一化**，用于 11128 自愈重试。
///
/// 只在上游以 `unapproved channel`（负载变体）打回后触发一次：
/// 把角色收敛到上游认识的四类、去掉可能泄露第三方 agent 身份的 `name` 字段、
/// 把内容块拍平成字符串。这些改动**都会改变请求形状**，所以不做默认行为。
fn build_upstream_body_ex(
    incoming: &Value,
    edition: Edition,
    degraded: &mut Vec<String>,
    aggressive: bool,
) -> Value {
    let model = incoming
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("deepseek-v4-flash")
        .to_string();
    let messages = incoming.get("messages").cloned().unwrap_or_else(|| json!([]));
    let mut sanitized = sanitize_messages(&messages, degraded);
    // 🔴 国内版必须**主动**清洗渠道指纹（2026-10-28 起按文本内容判）。
    // 放在 aggressive 之前：默认路径就要干净，而不是等撞了 11128 再补救。
    if edition == Edition::Domestic {
        neutralize_domestic_fingerprints(&mut sanitized, degraded);
    }
    if aggressive {
        sanitize_messages_aggressive(&mut sanitized, degraded);
    }
    ensure_leading_system(edition, &mut sanitized, degraded);
    if edition == Edition::Domestic {
        align_domestic_system_prefix(&mut sanitized, &model, degraded);
    }
    let mut body = json!({
        "model": model,
        "messages": sanitized,
        "stream": true,
    });
    // 标准采样 / 输出控制参数：上游全接受，原样透传（见 PASSTHROUGH_PARAMS）。
    for key in PASSTHROUGH_PARAMS {
        if let Some(v) = incoming.get(*key) {
            body[*key] = v.clone();
        }
    }
    if let Some(t) = incoming.get("tools") {
        let mut tools = t.clone();
        // 工具声明先收敛成官方 Chat Completions 形态；老的根层
        // `{name,description,parameters}` 上游直接判非法请求。
        normalize_tools_shape(&mut tools, degraded);
        if edition == Edition::Domestic {
            neutralize_domestic_tool_descriptions(&mut tools, degraded);
        }
        body["tools"] = tools;
    }
    // 🔴 `tool_choice` 必须**归一化**后再发：上游只吃字符串，
    // 收到 OpenAI 规范的对象形式会直接 11101（见 normalize_tool_choice）。
    if let Some(tc) = incoming.get("tool_choice") {
        match normalize_tool_choice(tc) {
            Some(norm) => {
                if norm != *tc {
                    degraded.push("tool-choice".to_string());
                }
                body["tool_choice"] = norm;
            }
            None => degraded.push("tool-choice-dropped".to_string()),
        }
    }
    // 🔴 思考强度：以前这里只转 model/messages/stream/temperature/top_p/max_tokens/tools，
    // 思考类字段**全被丢掉**，表现为「客户端调了推理等级、上游毫无反应、思考内容为空」。
    //
    // 各客户端拼写不同，反代不做翻译、原样透传（只有客户端真的发了才转，
    // 所以对不发这些字段的客户端零影响）：
    // - `reasoning_effort`（字符串）—— 上游真正认的就是它，实测见 API-PROXY.md
    // - `thinking`（对象或字符串，pi-ai 的 deepseek / string-thinking 格式都用它）
    // - `reasoning`（对象，openrouter / together / ant-ling 格式）
    // - `enable_thinking`（布尔，qwen 格式）
    // - `chat_template_kwargs`（对象，chat-template 格式）
    for key in REASONING_PASSTHROUGH {
        if let Some(v) = incoming.get(*key) {
            body[*key] = v.clone();
        }
    }
    // 输出预算：`max_completion_tokens` 映射 + 按目录收敛，见函数注释。
    let cap = catalog_max_output(edition, &model);
    normalize_output_budget(&mut body, incoming, cap, degraded);
    // 官方客户端流的每个对话都要求 usage；缺了它客户端拿不到 token 用量。
    if body.get("stream_options").is_none() {
        body["stream_options"] = json!({"include_usage": true});
    }
    if edition == Edition::Domestic {
        align_domestic_request_fields(&mut body, &model, degraded);
    }
    body
}

/// 国内版：给系统提示词补上官方固定首行。
///
/// 官方 5.13.2 的每条 conversation 请求第一条都是：
/// `This conversation is powered by <模型展示名>`，随后才是完整的 WorkBuddy
/// agent 提示词。第三方客户端（ZCode / DSH）的 system 完全不同，首行更是
/// 直接暴露身份。这里**只补首行、不改客户端正文** —— 既让请求形状与官方
/// 一致，又保留客户端自己的工具/行为约束。
fn align_domestic_system_prefix(
    messages: &mut Value,
    model: &str,
    degraded: &mut Vec<String>,
) {
    let Some(arr) = messages.as_array_mut() else {
        return;
    };
    let display = if model.starts_with("hy4") {
        "Hy4".to_string()
    } else if model.to_ascii_lowercase().contains("deepseek") {
        "DeepSeek".to_string()
    } else if model.to_ascii_lowercase().starts_with("glm") {
        "GLM".to_string()
    } else if model.to_ascii_lowercase().starts_with("minimax") {
        "MiniMax".to_string()
    } else {
        model.to_string()
    };
    let prefix = format!("This conversation is powered by {display}");
    if arr
        .first()
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        == Some("system")
    {
        if let Some(Value::String(content)) = arr[0].get_mut("content") {
            apply_official_prefix(content, &prefix, degraded);
            return;
        }
        if let Some(parts) = arr[0].get_mut("content").and_then(Value::as_array_mut) {
            if let Some(Value::String(text)) = parts
                .iter_mut()
                .map(|part| part.get_mut("text"))
                .find(|t| t.is_some())
                .flatten()
            {
                apply_official_prefix(text, &prefix, degraded);
                return;
            }
        }
    }
    arr.insert(0, json!({ "role": "system", "content": prefix }));
    degraded.push("system-official-prefix-inserted".into());
}

/// 把首条的固定首行对齐成官方展示名。
///
/// 为什么不能只看「是否以 This conversation is powered by 开头」：WorkBuddy
/// 用自定义模型时会把**模型显示名**写进这一行（例如 `WB Switch 网关`），
/// 而官方同一个模型发的是 `Hy4`。首行是上游最容易识别的渠道指纹之一，
/// 必须按目标模型改写，而不是原样放行。
fn apply_official_prefix(content: &mut String, prefix: &str, degraded: &mut Vec<String>) {
    let trimmed = content.trim_start();
    if !trimmed.starts_with("This conversation is powered by") {
        *content = format!("{prefix}\n\n{content}");
        degraded.push("system-official-prefix".into());
        return;
    }
    let (first, rest) = trimmed.split_once('\n').unwrap_or((trimmed, ""));
    if first.trim_end() == prefix {
        return;
    }
    *content = if rest.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}\n{rest}")
    };
    degraded.push("system-official-prefix-rewritten".into());
}

/// 国际版上游要求**第一条消息必须是 `system`**，否则整条请求被拦。
///
/// 实测（2026-10-11，7864 → www.workbuddy.ai）：
/// - 首条是 `user` → `HTTP 400 {"code":11128,"msg":"first message is not system prompt"}`
/// - 同一个请求前面补一条 system → **200 正常返回**
///
/// 国内版没有这个要求（7863 上只发一条 user 是通的），所以只在国际版兜。
///
/// 客户端不一定带 system（探针、简单脚本、部分 OpenAI 兼容客户端都不带），
/// 兜一条默认的即可 —— 不带会被**整个**拦掉，比「多一句无害的 system」糟糕得多。
fn ensure_leading_system(edition: Edition, messages: &mut Value, degraded: &mut Vec<String>) {
    if edition != Edition::International {
        return;
    }
    let Some(arr) = messages.as_array_mut() else {
        return;
    };
    let already = arr
        .first()
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        .map(|r| r == "system")
        .unwrap_or(false);
    if already {
        return;
    }
    arr.insert(
        0,
        json!({"role": "system", "content": "You are a helpful assistant."}),
    );
    degraded.push("leading-system".to_string());
}

// ---------------------------------------------------------------- 处理

#[derive(Clone)]
struct AppState {
    /// 全局配置（主要是 `accounts` 白名单）。
    cfg: Arc<ProxyConfig>,
    /// 🔴 **两个入口共享同一个账号池** —— 否则同一个号会在两处各维护一份失败
    /// 冷却状态，出现「这边还在冷却、那边照用」的错乱。
    pool: Arc<Pool>,
    /// 🔴 本实例只服务这一个版本。
    edition: Edition,
    /// 本实例的接入点（监听地址 + **自己的** API Key）。
    endpoint: Arc<Endpoint>,
}

fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, Json(json!({"error": {"message": "invalid api key"}}))).into_response()
}

/// 解析请求携带的 key 对应的权限：
/// - `None`：拒绝（401）
/// - `Some(None)`：主 key（全权限）或没有配置任何 key（匿名放行）
/// - `Some(Some(entry))`：受限 key（见 [`ApiKeyEntry::models`]）
fn auth_key<'a>(headers: &HeaderMap, ep: &'a Endpoint) -> Option<Option<&'a ApiKeyEntry>> {
    let main = ep.api_key.trim();
    let extras: Vec<&ApiKeyEntry> = ep.api_keys.iter().filter(|k| !k.key.trim().is_empty()).collect();
    if main.is_empty() && extras.is_empty() {
        return Some(None);
    }
    let authorization = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .trim();
    let presented = match authorization.split_once(' ') {
        Some((scheme, key)) if scheme.eq_ignore_ascii_case("Bearer") => key.trim(),
        _ => authorization,
    };
    if !main.is_empty() && presented == main {
        return Some(None);
    }
    extras
        .into_iter()
        .find(|k| k.key.trim() == presented)
        .map(Some)
}

/// 校验请求头里的 key（本入口自己的，不是全局的）。
fn check_auth(headers: &HeaderMap, ep: &Endpoint) -> bool {
    auth_key(headers, ep).is_some()
}

/// 模型是否在这把 key 的允许范围内。`entry` 为 None 表示主 key / 匿名 → 不限。
/// 通配符只支持 `*` 前缀 / 后缀 / 全匹配（够用且不会写出性能陷阱）。
fn model_allowed(entry: Option<&ApiKeyEntry>, model: &str) -> bool {
    let Some(e) = entry else { return true };
    if e.models.is_empty() {
        return true;
    }
    e.models.iter().any(|p| {
        let p = p.trim();
        if p.is_empty() || p == "*" {
            return true;
        }
        if let Some(pre) = p.strip_suffix('*') {
            return model.starts_with(pre);
        }
        if let Some(post) = p.strip_prefix('*') {
            return model.ends_with(post);
        }
        model == p
    })
}

async fn healthz(State(st): State<AppState>) -> impl IntoResponse {
    let total = st.pool.leases.len();
    let healthy = load_accounts()
        .iter()
        .filter(|a| a.get("needs_relogin").and_then(Value::as_bool) != Some(true))
        .count();
    Json(json!({"ok": true, "service": "wb-switch-proxy", "healthy": healthy, "total": total}))
}

/// 去重后追加到模型 id 列表。
fn push_unique(ids: &mut Vec<String>, id: &str) {
    let id = id.trim();
    if !id.is_empty() && !ids.iter().any(|x| x == id) {
        ids.push(id.to_string());
    }
}

/// 从模型目录条目里取 id。上游各端点字段不统一：`id` / `modelId` / `model` / `name` 都出现过。
fn model_entry_id(m: &Value) -> String {
    for key in ["id", "modelId", "model", "name"] {
        if let Some(s) = m.get(key).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return s.trim().to_string();
            }
        }
    }
    String::new()
}

/// 一条模型目录条目附带的**真实**能力字段；上游没给的键一律留空，不猜。
#[derive(Clone, Debug, Default)]
struct ModelMeta {
    name: Option<String>,
    context_length: Option<u64>,
    max_output_tokens: Option<u64>,
    supports_images: Option<bool>,
    supports_tool_call: Option<bool>,
    supports_reasoning: Option<bool>,
    /// 上游模型目录给出的计费标签，如 `"x0.00"` / `"x0.03"`；仅用于展示，不参与扣费。
    credits: Option<String>,
    /// 当前模型命中的促销折扣（来自 `/v3/config` 的 `modelPromotions`，按时段动态生效）。
    promotions: Vec<ModelPromotion>,
    /// 上游条目自己声明「这不是对话模型」（补全 / 生图 / 短输出）。
    non_chat: bool,
}

/// 一条促销规则：数值折扣可选；没有数值时只透出官方徽标/文案，绝不自行折算。
#[derive(Clone, Debug, Default)]
struct ModelPromotion {
    /// 仅当官方下发 `discount.factor` 时为 Some；纯文案活动为 None。
    factor: Option<f64>,
    priority: i64,
    label: Option<String>,
    hint: Option<String>,
    /// RFC3339 起止时间（如 `2026-12-01T00:00:00+08:00`）。
    valid_from: Option<String>,
    valid_until: Option<String>,
    /// 每日生效时段（分钟数，支持跨午夜，如 23:00→7:50）。
    daily: Vec<(u32, u32)>,
}

/// 从 `/v3/config` 顶层的 `modelPromotions` 解析出每个模型的促销。
/// 只有带 `discount.factor` 的条目参与估算倍率计算；纯文案活动仅透出官方说明，不猜折扣。
fn parse_model_promotions(v: &Value) -> HashMap<String, Vec<ModelPromotion>> {
    let mut out: HashMap<String, Vec<ModelPromotion>> = HashMap::new();
    let Some(promos) = v.pointer("/data/modelPromotions").and_then(Value::as_array) else {
        return out;
    };
    for p in promos {
        if p.get("enabled").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let factor = p
            .pointer("/discount/factor")
            .and_then(Value::as_f64)
            .filter(|f| *f >= 0.0 && *f <= 1.0);
        let schedule = p.get("schedule");
        let parse_hhmm = |s: &str| -> Option<u32> {
            let mut parts = s.split(':');
            let h: u32 = parts.next()?.parse().ok()?;
            let m: u32 = parts.next()?.parse().ok()?;
            if h < 24 && m < 60 {
                Some(h * 60 + m)
            } else {
                None
            }
        };
        let daily = schedule
            .and_then(|s| s.get("daily"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|d| {
                        let start = parse_hhmm(d.get("start")?.as_str()?)?;
                        let end = parse_hhmm(d.get("end")?.as_str()?)?;
                        Some((start, end))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let promo = ModelPromotion {
            factor,
            priority: p.get("priority").and_then(Value::as_i64).unwrap_or(0),
            label: p
                .pointer("/badge/label")
                .and_then(Value::as_str)
                .map(str::to_string),
            hint: p
                .pointer("/hover/textZh")
                .and_then(Value::as_str)
                .map(str::to_string),
            valid_from: schedule
                .and_then(|s| s.get("validFrom"))
                .and_then(Value::as_str)
                .map(str::to_string),
            valid_until: schedule
                .and_then(|s| s.get("validUntil"))
                .and_then(Value::as_str)
                .map(str::to_string),
            daily,
        };
        let Some(ids) = p.get("modelIds").and_then(Value::as_array) else {
            continue;
        };
        for id in ids {
            if let Some(id) = id.as_str().filter(|s| !s.trim().is_empty()) {
                out.entry(id.trim().to_string())
                    .or_default()
                    .push(promo.clone());
            }
        }
    }
    out
}

/// 判断一条促销在给定时刻（已换算为 Asia/Shanghai）是否生效。
/// 上游所有 `schedule.timezone` 均为 `Asia/Shanghai`（UTC+8，无夏令时）。
fn promotion_active_at(p: &ModelPromotion, now: &chrono::DateTime<chrono::FixedOffset>) -> bool {
    if let Some(from) = &p.valid_from {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(from) {
            if now < &dt {
                return false;
            }
        }
    }
    if let Some(until) = &p.valid_until {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(until) {
            if now >= &dt {
                return false;
            }
        }
    }
    if !p.daily.is_empty() {
        let mins = now.hour() * 60 + now.minute();
        let in_window = p.daily.iter().any(|(start, end)| {
            if start <= end {
                *start <= mins && mins < *end
            } else {
                mins >= *start || mins < *end
            }
        });
        if !in_window {
            return false;
        }
    }
    true
}

/// 当前时刻生效的最高优先级促销（含纯文案活动，仅用于展示官方说明）。
fn active_promotion<'a>(
    promotions: &'a [ModelPromotion],
    now: &chrono::DateTime<chrono::FixedOffset>,
) -> Option<&'a ModelPromotion> {
    promotions
        .iter()
        .filter(|p| promotion_active_at(p, now))
        .max_by_key(|p| p.priority)
}

/// 当前时刻生效的最高优先级数值折扣系数；纯文案活动不参与，没有则为 1.0。
fn active_promotion_factor(promotions: &[ModelPromotion], now: &chrono::DateTime<chrono::FixedOffset>) -> f64 {
    promotions
        .iter()
        .filter(|p| promotion_active_at(p, now))
        .filter(|p| p.factor.is_some())
        .max_by_key(|p| p.priority)
        .and_then(|p| p.factor)
        .unwrap_or(1.0)
}

/// 把基础倍率字符串（如 `"x0.79"`）乘上官方折扣系数，格式化成同风格的展示估算倍率（如 `"x0.40"`）。
fn apply_credits_factor(credits: &str, factor: f64) -> Option<String> {
    let s = credits.trim().trim_start_matches('x').trim_start_matches('X');
    let base: f64 = s.parse().ok()?;
    if !base.is_finite() || !factor.is_finite() {
        return None;
    }
    let value = (base * factor * 100.0).round() / 100.0;
    Some(format!("x{value:.2}"))
}

/// 当前时刻（Asia/Shanghai）的本地时间。
fn china_now() -> chrono::DateTime<chrono::FixedOffset> {
    let offset = chrono::FixedOffset::east_opt(8 * 3600).unwrap_or_else(|| *chrono::Local::now().offset());
    chrono::Utc::now().with_timezone(&offset)
}

fn model_entry_meta(m: &Value) -> ModelMeta {
    let name = m
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string());
    let context_length = m
        .get("maxInputTokens")
        .and_then(Value::as_u64)
        .or_else(|| {
            m.get("contextWindow")
                .and_then(|c| c.get("defaultLength"))
                .and_then(Value::as_u64)
        });
    let max_output_tokens = m.get("maxOutputTokens").and_then(Value::as_u64);
    let supports_images = m.get("supportsImages").and_then(Value::as_bool);
    let supports_tool_call = m.get("supportsToolCall").and_then(Value::as_bool);
    let supports_reasoning = m
        .get("supportsReasoning")
        .and_then(Value::as_bool)
        .or_else(|| {
            m.get("reasoning")
                .and_then(|r| r.get("supportedEfforts"))
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
                .map(|_| true)
        });
    let credits = m
        .get("credits")
        .and_then(|c| match c {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            // 上游偶尔把计费信息包在对象里，如 {"amount": "x0.00"}。
            Value::Object(o) => o
                .get("credits")
                .or_else(|| o.get("amount"))
                .or_else(|| o.get("value"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string()),
            _ => None,
        })
        .filter(|s| !s.is_empty());
    let non_chat = m
        .get("maxOutputTokens")
        .and_then(Value::as_u64)
        .map(|n| n > 0 && n <= 256)
        .unwrap_or(false)
        || m.get("tags")
            .and_then(Value::as_array)
            .map(|tags| {
                tags.iter().any(|t| {
                    matches!(
                        t.as_str().unwrap_or("").trim().to_ascii_lowercase().as_str(),
                        "text-to-image" | "image-to-image" | "text-to-video" | "image-to-video"
                    )
                })
            })
            .unwrap_or(false);
    ModelMeta {
        name,
        context_length,
        max_output_tokens,
        supports_images,
        supports_tool_call,
        supports_reasoning,
        credits,
        promotions: Vec::new(),
        non_chat,
    }
}

/// id 本身就说明不是「可选模型」的条目：客户端自动模式开关、补全 / 专用模型。
/// 口径对齐同类项目 upstream 包：`auto` / `auto-chat` 是模式开关，不是菜单项；
/// `nes-*` / `completion-*` / `codewise-*` 直发对话会被 11102。
fn is_non_chat_model(id: &str) -> bool {
    let lower = id.trim().to_ascii_lowercase();
    lower == "auto"
        || lower == "auto-chat"
        || ["nes-", "completion-", "codewise-"]
            .iter()
            .any(|p| lower.starts_with(p))
}

fn meta_says_non_chat(meta: &HashMap<String, ModelMeta>, id: &str) -> bool {
    meta.get(id).map(|m| m.non_chat).unwrap_or(false)
}

/// 企业端点响应解析（原始 id，不过滤）：
/// `{ code, data: { agents: [ { name, models: [...] } ] } }`，
/// `/v3/config` 同款 `{ data: { models: [ {id} ] } }`，以及 `{ data: [...] }` / 裸数组。
fn parse_model_ids_raw(v: &Value) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    if let Some(agents) = v.pointer("/data/agents").and_then(Value::as_array) {
        for a in agents {
            if let Some(models) = a.get("models").and_then(Value::as_array) {
                for m in models {
                    if let Some(s) = m.as_str() {
                        push_unique(&mut ids, s);
                    }
                }
            }
        }
    }
    if ids.is_empty() {
        if let Some(models) = v.pointer("/data/models").and_then(Value::as_array) {
            for m in models {
                push_unique(&mut ids, &model_entry_id(m));
            }
        }
    }
    if ids.is_empty() {
        let items = match v.get("data").cloned() {
            Some(Value::Array(arr)) => arr,
            _ => v.as_array().cloned().unwrap_or_default(),
        };
        for m in items {
            push_unique(&mut ids, &model_entry_id(&m));
        }
    }
    ids
}

/// `/v3/config` 是**全量目录 + 客户端菜单可见性**两份数据：
/// - `data.models[]`：平台目录（带能力字段），比菜单大得多；
/// - `data.agents[].models[]`：官方客户端真正显示的菜单项。
///
/// 有菜单就按菜单口径输出（同一样本实测平台目录 58 条、菜单 17 条，全列会给下游
/// 一堆点名就 11102 的条目）；没菜单（老版本 / 私有化）才退回全量目录。
/// 返回 `(ids, 能力表)`，能力表覆盖全部目录条目，供 `/v1/models` 透出字段。
fn parse_v3_config_models(v: &Value) -> (Vec<String>, HashMap<String, ModelMeta>) {
    let mut meta: HashMap<String, ModelMeta> = HashMap::new();
    let mut catalog: Vec<String> = Vec::new();
    let promotions = parse_model_promotions(v);
    if let Some(models) = v.pointer("/data/models").and_then(Value::as_array) {
        for m in models {
            let id = model_entry_id(m);
            if id.is_empty() {
                continue;
            }
            let disabled = m.get("disabled").and_then(Value::as_bool) == Some(true);
            let mut entry = model_entry_meta(m);
            entry.promotions = promotions.get(&id).cloned().unwrap_or_default();
            let non_chat = is_non_chat_model(&id) || entry.non_chat || disabled;
            if disabled {
                entry.non_chat = true;
            }
            // 被剔除的条目也留一份 meta：客户端可见名单里常混着同款 id，
            // 过滤时要能认出来（不能因为目录里剔了就从可见名单漏进 `/v1/models`）。
            meta.insert(id.clone(), entry);
            if non_chat {
                continue;
            }
            push_unique(&mut catalog, &id);
        }
    }

    let mut visible: Vec<String> = Vec::new();
    if let Some(agents) = v.pointer("/data/agents").and_then(Value::as_array) {
        for a in agents {
            // 客户端默认 agent 名为 cli；上游偶尔下发多个，全部并进来由调用方过滤。
            if let Some(models) = a.get("models").and_then(Value::as_array) {
                for m in models {
                    if let Some(s) = m.as_str() {
                        let id = s.trim();
                        if id.is_empty() || is_non_chat_model(id) || meta_says_non_chat(&meta, id) {
                            continue;
                        }
                        push_unique(&mut visible, id);
                    }
                }
            }
        }
    }

    let ids = if visible.is_empty() { catalog } else { visible };
    (ids, meta)
}

/// 企业端点：目录条目可能带能力字段，但 id 清单主要在 `agents[].models`。
/// 与 `/v3/config` 一样先剔掉非对话条目。
fn parse_enterprise_models(v: &Value) -> (Vec<String>, HashMap<String, ModelMeta>) {
    let mut meta: HashMap<String, ModelMeta> = HashMap::new();
    if let Some(models) = v.pointer("/data/models").and_then(Value::as_array) {
        for m in models {
            let id = model_entry_id(m);
            if !id.is_empty() {
                meta.insert(id, model_entry_meta(m));
            }
        }
    }
    let ids = parse_model_ids_raw(v)
        .into_iter()
        .filter(|id| !is_non_chat_model(id) && !meta_says_non_chat(&meta, id))
        .collect();
    (ids, meta)
}

fn cut_text(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// `GET /v1/models` —— **只列本入口那一版的模型**。
///
/// 分开入口之后这里不再合并两档：客户端连的是国内版端口，就不该在列表里看到
/// 国际版专有的模型（否则它挑一个发过来，只会换来一个看不懂的 400）。
/// 一次目录探测的完整结果：id 清单 + 上游真实能力字段 + 来源说明。
#[derive(Clone, Debug)]
struct EditionModels {
    ids: Vec<String>,
    meta: HashMap<String, ModelMeta>,
    source: String,
    source_url: String,
}

/// 目录缓存：客户端每次启动都会打 `/v1/models`，没必要每次都惊动上游。
/// 参考同类项目的做法：成功缓存一段时间，上游暂时失败时仍可给客户端**过期但可用**的列表。
#[derive(Clone)]
struct CachedModels {
    fetched: Instant,
    data: EditionModels,
}

const MODEL_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const MODEL_CACHE_STALE: Duration = Duration::from_secs(24 * 60 * 60);

fn model_cache() -> &'static Mutex<HashMap<Edition, CachedModels>> {
    static CACHE: OnceLock<Mutex<HashMap<Edition, CachedModels>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_models(edition: Edition) -> Option<EditionModels> {
    let cache = model_cache().lock().ok()?;
    cache.get(&edition).and_then(|c| {
        if c.fetched.elapsed() <= MODEL_CACHE_TTL {
            Some(c.data.clone())
        } else {
            None
        }
    })
}

fn stale_models(edition: Edition) -> Option<EditionModels> {
    let cache = model_cache().lock().ok()?;
    cache.get(&edition).and_then(|c| {
        if c.fetched.elapsed() <= MODEL_CACHE_STALE {
            Some(c.data.clone())
        } else {
            None
        }
    })
}

fn store_models_cache(edition: Edition, data: &EditionModels) {
    if let Ok(mut cache) = model_cache().lock() {
        cache.insert(
            edition,
            CachedModels {
                fetched: Instant::now(),
                data: data.clone(),
            },
        );
    }
    // 免费模型清单落盘：进程重启后即使还没拉过 `/v1/models`，选号也能识别免费模型。
    let free: Vec<String> = data
        .meta
        .iter()
        .filter(|(_, m)| zero_credits(m.credits.as_deref()))
        .map(|(id, _)| id.clone())
        .collect();
    if let Ok(mut cache) = free_models_cache().lock() {
        cache.insert(edition.key().to_string(), free.iter().cloned().collect());
    }
    let path = home_dir().join(".wb-switch").join(FREE_MODELS_FILE);
    let mut doc: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    doc[edition.key()] = json!(free);
    if let Ok(text) = serde_json::to_string_pretty(&doc) {
        let _ = std::fs::write(path, text);
    }
}

/// 免费模型 ID 的进程内缓存（首次从磁盘载入，之后随模型目录刷新更新）。
fn free_models_cache() -> &'static Mutex<HashMap<String, HashSet<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, HashSet<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut map = HashMap::new();
        if let Ok(text) = std::fs::read_to_string(home_dir().join(".wb-switch").join(FREE_MODELS_FILE))
        {
            if let Ok(doc) = serde_json::from_str::<Value>(&text) {
                for (edition, ids) in doc.as_object().into_iter().flatten() {
                    if let Some(arr) = ids.as_array() {
                        map.insert(
                            edition.clone(),
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect(),
                        );
                    }
                }
            }
        }
        Mutex::new(map)
    })
}

const FREE_MODELS_FILE: &str = "proxy_free_models.json";

/// 上游计费标签是否为零扣费（`x0.00`）。
fn zero_credits(credits: Option<&str>) -> bool {
    credits
        .map(|s| {
            let s = s.trim().trim_start_matches('x').trim_start_matches('X');
            s == "0" || s == "0.0" || s == "0.00"
        })
        .unwrap_or(false)
}

/// 该模型是否免费（不消耗临期积分）：免费模型按每日用量限流，不受临期优先约束。
fn is_free_model(edition: Edition, model: &str) -> bool {
    if is_known_free_model_id(model) {
        return true;
    }
    if let Some(catalog) = stale_models(edition) {
        if let Some(meta) = catalog.meta.get(model) {
            return zero_credits(meta.credits.as_deref());
        }
    }
    free_models_cache()
        .lock()
        .ok()
        .and_then(|m| m.get(edition.key()).map(|set| set.contains(model)))
        .unwrap_or(false)
}

/// 合并两路目录：主路在前，副路只补缺；能力字段同 id 时保留先到的那份。
fn merge_model_catalog(mut primary: EditionModels, other: EditionModels) -> EditionModels {
    for (id, meta) in other.meta {
        primary.meta.entry(id).or_insert(meta);
    }
    for id in other.ids {
        push_unique(&mut primary.ids, &id);
    }
    if !other.source.is_empty() {
        primary.source = format!("{} + {}", primary.source, other.source);
    }
    primary
}

/// OpenAI `/v1/models` 的一条。只透出上游**真的下发**的字段，不编造上下文长度。
fn model_json(id: &str, edition: Edition, meta: Option<&ModelMeta>) -> Value {
    let mut item = json!({
        "id": id,
        "object": "model",
        "owned_by": owner_tag(edition),
    });
    if let Some(m) = meta {
        if let Some(name) = &m.name {
            item["name"] = json!(name);
        }
        if let Some(n) = m.context_length {
            item["context_length"] = json!(n);
        }
        if let Some(n) = m.max_output_tokens {
            item["max_output_tokens"] = json!(n);
        }
        if let Some(v) = m.supports_images {
            item["supports_images"] = json!(v);
        }
        if let Some(v) = m.supports_tool_call {
            item["supports_tool_call"] = json!(v);
        }
        if let Some(v) = m.supports_reasoning {
            item["supports_reasoning"] = json!(v);
        }
        if let Some(credits) = &m.credits {
            item["credits"] = json!(credits);
            let now = china_now();
            let factor = active_promotion_factor(&m.promotions, &now);
            if let Some(effective) = apply_credits_factor(credits, factor) {
                item["effective_credits"] = json!(effective);
                if factor < 1.0 && effective != credits.as_str() {
                    item["effective_source"] = json!("official");
                }
            }
            // 当前生效促销的官方说明：纯文案活动只透出原文案，不给出估算倍率。
            if let Some(promo) = active_promotion(&m.promotions, &now) {
                if let Some(label) = &promo.label {
                    item["promotion_label"] = json!(label);
                }
                if let Some(hint) = &promo.hint {
                    item["promotion_hint"] = json!(hint);
                }
                item["promotion_numeric"] = json!(promo.factor.is_some());
            }
        }
        let is_free_credits = zero_credits(m.credits.as_deref());
        if is_free_credits {
            item["free"] = json!(true);
        }
    }
    if is_known_free_model_id(id) {
        item["free"] = json!(true);
    }
    item
}

/// 历史上官方用量里出现过、但当前 `/v3/config` 目录未列出的零扣费模型 ID。
/// 只用于给前端用量区补「免费」标，绝不影响转发、选号或计费口径。
fn is_known_free_model_id(id: &str) -> bool {
    matches!(
        id.trim(),
        "hy4-flash-free"
            | "hy4.1-flash-free"
            | "hy4flash-free"
            | "quick-answer"
            | "wb-lite"
    )
}

async fn list_models(State(st): State<AppState>, headers: HeaderMap) -> Response {
    // 和 `/v1/chat/completions` 同一把钥匙：配了 key 就不该让人匿名枚举模型。
    if !check_auth(&headers, &st.endpoint) {
        return unauthorized();
    }
    match fetch_edition_models(&st.cfg, st.edition).await {
        Ok(catalog) => {
            let mut all = merge_extra_models(catalog.ids, &st.endpoint.extra_models);
            // 受限 key 只列它允许的模型（别名也按其解析后的真实 ID 判定）
            let key_entry = auth_key(&headers, &st.endpoint).flatten();
            all.retain(|id| {
                let real = resolve_model_alias(&st.endpoint.aliases, id);
                model_allowed(key_entry, &real)
            });
            // 别名也列进目录：客户端下拉里能直接选到它写死的那个名字。
            for alias in st.endpoint.aliases.keys() {
                let alias = alias.trim();
                if !alias.is_empty() && !all.iter().any(|x| x == alias) {
                    all.push(alias.to_string());
                }
            }
            let data: Vec<Value> = all
                .iter()
                .map(|id| model_list_item(id, st.edition, &catalog.meta, &st.endpoint.aliases))
                .collect();
            Json(json!({"object": "list", "data": data})).into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": {
                    "message": format!("没有拉到{}的模型列表 —— {e}", st.edition.label()),
                }
            })),
        )
            .into_response(),
    }
}

/// `/v1/models` 的最终清单 = **上游列表 + 本入口声明的 `extra_models`**。
///
/// 上游在前、额外的按声明顺序追加，去重（上游已经列过的不再重复）。
/// 为什么要这份补充，见 [`Endpoint::extra_models`] 的说明 —— 上游那个列表不完整。
fn merge_extra_models(mut upstream: Vec<String>, extra: &[String]) -> Vec<String> {
    for m in extra {
        let m = m.trim();
        if !m.is_empty() && !upstream.iter().any(|x| x == m) {
            upstream.push(m.to_string());
        }
    }
    upstream
}

/// 客户端模型别名 → 上游真实 ID。精确匹配（模型名大小写敏感），空目标视为没配。
fn resolve_model_alias(aliases: &HashMap<String, String>, model: &str) -> String {
    aliases
        .get(model.trim())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(model)
        .to_string()
}

/// `/v1/models` 与「获取模型ID」共用的一条：别名沿用目标模型的能力字段，
/// 同时用 `alias_of` 标出它不是上游真名。
fn model_list_item(
    id: &str,
    edition: Edition,
    meta: &HashMap<String, ModelMeta>,
    aliases: &HashMap<String, String>,
) -> Value {
    let target = resolve_model_alias(aliases, id);
    let mut item = model_json(id, edition, meta.get(&target));
    if target != id {
        item["alias_of"] = json!(target);
    }
    item
}

// ---------------------------------------------------------------- 取模型列表（桌面端按钮用）

/// 从账号库里挑一个可用账号（必要时先刷新 token）。不参与轮转、不动失败冷却。
async fn pick_account_of(cfg: &ProxyConfig, edition: Option<Edition>) -> Option<Value> {
    // 名单取自**对应入口** —— 和 `eligible_accounts` 用同一套判据，别各写一份。
    let want = edition
        .map(|e| cfg.endpoint(e).accounts.clone())
        .unwrap_or_default();
    let acc = load_accounts().into_iter().find(|a| {
        a.get("needs_relogin").and_then(Value::as_bool) != Some(true)
            && edition.map(|e| edition_of(a) == e).unwrap_or(true)
            && (want.is_empty()
                || a.get("uid")
                    .and_then(Value::as_str)
                    .map(|u| want.iter().any(|w| w == u))
                    .unwrap_or(false))
    })?;
    let exp = acc.get("expiresAt").and_then(Value::as_i64).unwrap_or(0);
    if exp - now_ms_i64() >= REFRESH_MARGIN_MS {
        return Some(acc);
    }
    match tokio::time::timeout(Duration::from_secs(30), refresh_account_token(acc.clone())).await {
        Ok(refreshed) if refreshed.get("needs_relogin").and_then(Value::as_bool) != Some(true) => {
            Some(refreshed)
        }
        Ok(_) => None,
        Err(_) => {
            eprintln!("[反代] 取模型列表前刷新超时");
            None
        }
    }
}

/// 读取模型目录的通用 GET（含状态码/JSON 校验），给两路探测共用。
async fn get_model_json(
    client: &reqwest::Client,
    url: &str,
    headers: HashMap<String, String>,
) -> Result<Value, String> {
    let mut req = client.get(url);
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("请求上游失败：{e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("上游返回 {status}：{}", cut_text(&text, 160)));
    }
    let v: Value = serde_json::from_str(&text)
        .map_err(|_e| format!("上游返回不是 JSON：{}", cut_text(&text, 120)))?;
    if let Some(code) = v.get("code").and_then(Value::as_i64) {
        if code != 0 {
            let msg = v.get("msg").and_then(Value::as_str).unwrap_or("");
            return Err(format!("上游 code={code}：{}", cut_text(msg, 120)));
        }
    }
    Ok(v)
}

/// 主路：`/v3/config`（当前官方客户端的模型目录源）。
async fn fetch_v3_catalog(client: &reqwest::Client, acc: &Value) -> Result<EditionModels, String> {
    let url = v3_config_url(acc);
    let v = get_model_json(client, &url, v3_config_headers(acc)).await?;
    let (ids, meta) = parse_v3_config_models(&v);
    if ids.is_empty() {
        return Err("v3/config 没有下发可用模型（可能是未鉴权的精简配置）".into());
    }
    Ok(EditionModels {
        ids,
        meta,
        source: "v3/config".into(),
        source_url: url,
    })
}

/// 兜底路：企业端点。国内 `/console`、国际 `/v2` 优先，两路都试并取并集。
async fn fetch_enterprise_catalog(
    client: &reqwest::Client,
    acc: &Value,
    edition: Edition,
) -> Result<EditionModels, String> {
    let mut out: Option<EditionModels> = None;
    let mut errors: Vec<String> = Vec::new();
    for path in enterprise_model_paths(edition) {
        let url = enterprise_models_url(acc, path);
        match get_model_json(client, &url, model_list_headers(acc)).await {
            Ok(v) => {
                let (ids, meta) = parse_enterprise_models(&v);
                if ids.is_empty() {
                    errors.push(format!("{path} 没有返回模型"));
                    continue;
                }
                let got = EditionModels {
                    ids,
                    meta,
                    source: format!("企业端点 {path}"),
                    source_url: url,
                };
                out = Some(match out {
                    Some(prev) => merge_model_catalog(prev, got),
                    None => got,
                });
            }
            Err(e) => errors.push(format!("{path}: {e}")),
        }
    }
    out.ok_or_else(|| errors.join("；"))
}

/// 拉某一档的模型目录（用**该档自己的账号**）。
///
/// 两路并发、互为兜底：`/v3/config`（主）+ 企业端点（补缺）。任何一路成功就用，
/// 两路全失败时退回 24 小时内的缓存，而不是让客户端的 `/v1/models` 直接 502。
/// 成功时顺手把「模型 → 版本」写进路由表，供 `/v1/chat/completions` 判版本。
async fn fetch_edition_models_uncached(
    cfg: &ProxyConfig,
    edition: Edition,
) -> Result<EditionModels, String> {
    let acc = pick_account_of(cfg, Some(edition)).await.ok_or_else(|| {
        format!(
            "没有可用的{}账号（需要重新登录、不在参与名单里，或账号库里就是没有这一档）",
            edition.label()
        )
    })?;
    let client = cfg
        .apply_upstream_proxy(reqwest::Client::builder().timeout(Duration::from_secs(20)))
        .build()
        .map_err(|e| e.to_string())?;

    let (v3, enterprise) = tokio::join!(
        fetch_v3_catalog(&client, &acc),
        fetch_enterprise_catalog(&client, &acc, edition)
    );
    let catalog = match (v3, enterprise) {
        (Ok(v), Ok(e)) => merge_model_catalog(v, e),
        (Ok(v), Err(_)) => v,
        (Err(_), Ok(e)) => e,
        (Err(v3_err), Err(ent_err)) => {
            return Err(format!("v3/config: {v3_err}；企业端点: {ent_err}"));
        }
    };
    if catalog.ids.is_empty() {
        return Err("上游目录为空".into());
    }
    remember_model_routes(edition, &catalog.ids);
    Ok(catalog)
}

async fn fetch_edition_models(
    cfg: &ProxyConfig,
    edition: Edition,
) -> Result<EditionModels, String> {
    if let Some(cached) = cached_models(edition) {
        return Ok(cached);
    }
    match fetch_edition_models_uncached(cfg, edition).await {
        Ok(catalog) => {
            store_models_cache(edition, &catalog);
            Ok(catalog)
        }
        Err(err) => match stale_models(edition) {
            Some(catalog) => {
                eprintln!("[反代] {}模型目录刷新失败，暂用缓存：{err}", edition.label());
                Ok(catalog)
            }
            None => Err(err),
        },
    }
}

/// 「获取模型ID」：按版本分别拉。
///
/// `edition` 传 `"domestic"` / `"international"` 只拉那一档；不传则**两档都拉**。
/// 返回值里 `editions[]` 是分档明细（含各自的失败原因），
/// 另外保留 `models` / `source` / `sourceUrl` 三个扁平字段（= 第一档成功的那份），
/// 老前端不改也能用。
pub async fn fetch_models(edition: Option<String>) -> Result<Value, String> {
    let wanted: Option<Edition> = match edition.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => None,
        Some(s) => Some(parse_edition_key(s).ok_or_else(|| {
            format!("未知版本：{s}（可选 domestic / international）")
        })?),
    };

    let cfg = load_proxy_config();
    let list: Vec<Edition> = match wanted {
        Some(e) => vec![e],
        None => Edition::ALL.to_vec(),
    };

    // 两档并行拉，别串行等。「获取模型ID」是用户主动点的，绕过 15 分钟缓存真拉一次；
    // 但上游暂时挂了仍退回 24 小时内的缓存，免得按钮白点。
    let results = futures::future::join_all(
        list.iter()
            .map(|e| {
                let cfg = cfg.clone();
                async move {
                    match fetch_edition_models_uncached(&cfg, *e).await {
                        Ok(catalog) => {
                            store_models_cache(*e, &catalog);
                            Ok(catalog)
                        }
                        Err(err) => stale_models(*e).ok_or(err),
                    }
                }
            })
            .collect::<Vec<_>>(),
    )
    .await;

    let mut editions: Vec<Value> = Vec::new();
    let mut flat_models: Vec<String> = Vec::new();
    let mut flat_source = String::new();
    let mut flat_url = String::new();

    for (e, res) in list.iter().zip(results) {
        match res {
            Ok(catalog) => {
                // 和 `GET /v1/models` 保持同一口径：并上本入口声明的 `extra_models`。
                // 少了这一步，界面上「获取模型ID」显示的集合会和客户端实际拿到的不一致
                // （上游那个列表不完整，见 `Endpoint::extra_models`）。
                let endpoint_cfg = cfg.endpoint(*e);
                let mut ids = merge_extra_models(catalog.ids, &endpoint_cfg.extra_models);
                for alias in endpoint_cfg.aliases.keys() {
                    if !alias.trim().is_empty() && !ids.iter().any(|x| x == alias) {
                        ids.push(alias.trim().to_string());
                    }
                }
                let mut meta = json!({});
                for id in &ids {
                    meta[id.as_str()] = model_list_item(id, *e, &catalog.meta, &endpoint_cfg.aliases);
                }
                if flat_models.is_empty() {
                    flat_models = ids.clone();
                    flat_source = catalog.source.clone();
                    flat_url = catalog.source_url.clone();
                }
                editions.push(json!({
                    "edition": e.key(),
                    "label": e.label(),
                    "models": ids,
                    "modelsMeta": meta,
                    "aliases": json!(endpoint_cfg.aliases),
                    "source": catalog.source,
                    "sourceUrl": catalog.source_url,
                    "error": Value::Null,
                }));
            }
            Err(err) => editions.push(json!({
                "edition": e.key(),
                "label": e.label(),
                "models": [],
                "modelsMeta": {},
                "source": "",
                "sourceUrl": "",
                "error": err,
            })),
        }
    }

    if flat_models.is_empty() {
        let why = editions
            .iter()
            .filter_map(|x| x["error"].as_str())
            .collect::<Vec<_>>()
            .join("；");
        return Err(format!("两档都没拉到模型列表 —— {why}"));
    }

    Ok(json!({
        "editions": editions,
        "models": flat_models,
        "source": flat_source,
        "sourceUrl": flat_url,
    }))
}

// ---------------------------------------------------------------- 用量统计

/// 一次出站请求的元信息（用于统计归类）。
#[derive(Clone)]
struct UsageMeta {
    uid: String,
    nickname: String,
    model: String,
    stream: bool,
    /// 🔴 统计必须**按版本分开**：国内版入口只算国内版的量，国际版只算国际版的。
    /// 之前没有这个字段，两版混在同一个 `total` 里，界面上国际版页会显示国内号的用量。
    edition: Edition,
}

const USAGE_FILE: &str = "proxy-usage.json";
/// recent 列表最多保留多少条（**每版各一份**）。
const USAGE_RECENT_MAX: usize = 100;

fn usage_path() -> std::path::PathBuf {
    home_dir().join(".wb-switch").join(USAGE_FILE)
}

static USAGE_LOCK: Mutex<()> = Mutex::new(());

/// `Edition` → 存储里的键名。
fn edition_key(e: Edition) -> &'static str {
    match e {
        Edition::Domestic => "domestic",
        Edition::International => "international",
    }
}

/// 单个版本的用量文档（旧格式的扁平结构原样保留，前端不用大改）。
fn empty_edition_usage() -> Value {
    json!({
        "total": {"requests": 0, "errors": 0, "promptTokens": 0,
                  "completionTokens": 0, "credit": 0},
        "byAccount": {},
        "byModel": {},
        "recent": [],
    })
}

fn empty_usage() -> Value {
    json!({
        "updatedAt": 0,
        "byEdition": {
            "domestic": empty_edition_usage(),
            "international": empty_edition_usage(),
        },
    })
}

/// 把**旧格式**（两版混在一起）迁移成按版本分开。
///
/// 旧文件把两版混在一个 `total` / `byAccount` / `byModel` / `recent` 里，能拆的都拆：
///
/// - `byAccount` 的**键就是 uid** ⇒ 按账号档位精确归位；
/// - `recent` 每条也带 `uid` ⇒ 同样精确归位；
/// - `total` 不猜，直接由**该档的 byAccount 求和**得出（比估算准）；
/// - ⚠️ `byModel` 不含账号信息、**拆不开** ⇒ 只能丢弃（纯展示项，之后重新累积）。
///
/// 之后每次 `record_usage` 只往自己那一档写，`byEdition` 已存在时本函数直接返回。
fn migrate_legacy_usage(doc: Value) -> Value {
    if doc.get("byEdition").is_some() {
        return doc;
    }
    if doc.get("total").is_none() && doc.get("byAccount").is_none() {
        return empty_usage();
    }

    // uid → 档位（按当前账号库判定）
    let mut ed_of: HashMap<String, Edition> = HashMap::new();
    for a in load_accounts() {
        if let Some(uid) = a.get("uid").and_then(Value::as_str) {
            ed_of.insert(uid.to_string(), edition_of(&a));
        }
    }
    migrate_legacy_usage_with(doc, &ed_of)
}

/// [`migrate_legacy_usage`] 的实现体：`uid → 档位` 由调用方给，便于单测。
fn migrate_legacy_usage_with(doc: Value, ed_of: &HashMap<String, Edition>) -> Value {
    if doc.get("byEdition").is_some() {
        return doc;
    }
    if doc.get("total").is_none() && doc.get("byAccount").is_none() {
        return empty_usage();
    }

    let mut out = empty_usage();
    if let Some(t) = doc.get("updatedAt") {
        out["updatedAt"] = t.clone();
    }

    // ① byAccount 精确拆分
    if let Some(m) = doc.get("byAccount").and_then(Value::as_object) {
        for (uid, bucket) in m {
            let key = edition_key(ed_of.get(uid).copied().unwrap_or(Edition::Domestic));
            if let Some(dst) = out["byEdition"][key]["byAccount"].as_object_mut() {
                dst.insert(uid.clone(), bucket.clone());
            }
        }
    }

    // ② 每档 total = 该档 byAccount 求和
    for edition in Edition::ALL {
        let key = edition_key(edition);
        let mut acc = json!({"requests": 0i64, "errors": 0i64, "promptTokens": 0i64,
                             "completionTokens": 0i64, "credit": 0.0f64});
        if let Some(m) = out["byEdition"][key]["byAccount"].as_object() {
            for bucket in m.values() {
                for k in ["requests", "errors", "promptTokens", "completionTokens"] {
                    let v = acc[k].as_i64().unwrap_or(0)
                        + bucket.get(k).and_then(Value::as_i64).unwrap_or(0);
                    acc[k] = json!(v);
                }
                let c = acc["credit"].as_f64().unwrap_or(0.0)
                    + bucket.get("credit").and_then(Value::as_f64).unwrap_or(0.0);
                acc["credit"] = json!(c);
            }
        }
        out["byEdition"][key]["total"] = acc;
    }

    // ③ recent 按 uid 拆分（各自截断）
    if let Some(arr) = doc.get("recent").and_then(Value::as_array) {
        for item in arr {
            let uid = item.get("uid").and_then(Value::as_str).unwrap_or("");
            let key = edition_key(ed_of.get(uid).copied().unwrap_or(Edition::Domestic));
            if let Some(dst) = out["byEdition"][key]["recent"].as_array_mut() {
                if dst.len() < USAGE_RECENT_MAX {
                    dst.push(item.clone());
                }
            }
        }
    }

    out
}

/// 读统计文件；损坏或不存在就返回空结构。旧格式会被就地迁移。
/// 统计文件可能被手工编辑坏：顶层不是对象、或 `byEdition` 不是对象时，
/// 后续 `doc["byEdition"][key] = ...` 会直接 panic，把整条记录链路带崩。
fn normalize_usage_doc(mut doc: Value) -> Value {
    if !doc.is_object() {
        return empty_usage();
    }
    if !doc["byEdition"].is_object() {
        doc["byEdition"] = json!({});
    }
    doc
}

pub fn load_usage() -> Value {
    let p = usage_path();
    if !p.is_file() {
        return empty_usage();
    }
    match std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    {
        Some(v) => normalize_usage_doc(migrate_legacy_usage(v)),
        None => empty_usage(),
    }
}

/// 取**某一版**的用量，形状与旧格式一致（`total` / `byAccount` / `byModel` / `recent`）。
pub fn load_usage_for(edition: Edition) -> Value {
    let doc = load_usage();
    let key = edition_key(edition);
    let mut out = doc
        .get("byEdition")
        .and_then(|v| v.get(key))
        .cloned()
        .unwrap_or_else(empty_edition_usage);
    out["updatedAt"] = doc.get("updatedAt").cloned().unwrap_or(json!(0));
    out
}

/// 清空统计。`edition` 为 `None` 时清**全部**（两版都清）。
pub fn reset_usage(edition: Option<Edition>) -> Result<(), String> {
    let _g = USAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut doc = match edition {
        None => empty_usage(),
        Some(e) => {
            let mut d = load_usage();
            let key = edition_key(e);
            d["byEdition"][key] = empty_edition_usage();
            d
        }
    };
    doc["updatedAt"] = json!(now_ms());
    std::fs::write(
        usage_path(),
        serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

fn usage_num(usage: Option<&Value>, key: &str) -> i64 {
    usage
        .and_then(|u| u.get(key))
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

fn usage_credit(usage: Option<&Value>) -> f64 {
    usage
        .and_then(|u| u.get("credit"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

/// 累加一次请求到统计文件（请求量很小，直接读改写即可）。
fn record_usage(meta: &UsageMeta, usage: Option<&Value>, ok: bool) {
    let prompt = usage_num(usage, "prompt_tokens");
    let completion = usage_num(usage, "completion_tokens");
    let credit = usage_credit(usage);

    let _g = USAGE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut doc = load_usage();
    // 🔴 只写自己那一档：国内版入口的量不会跑到国际版页面上（反之亦然）。
    let key = edition_key(meta.edition);
    if doc["byEdition"].get(key).is_none() {
        doc["byEdition"][key] = empty_edition_usage();
    }

    let bump = |obj: &mut Value, prompt: i64, completion: i64, credit: f64, ok: bool| {
        if !obj.is_object() {
            *obj = json!({});
        }
        let o = obj.as_object_mut().unwrap();
        *o.entry("requests").or_insert(json!(0)) =
            json!(o.get("requests").and_then(Value::as_i64).unwrap_or(0) + 1);
        if !ok {
            *o.entry("errors").or_insert(json!(0)) =
                json!(o.get("errors").and_then(Value::as_i64).unwrap_or(0) + 1);
        }
        *o.entry("promptTokens").or_insert(json!(0)) =
            json!(o.get("promptTokens").and_then(Value::as_i64).unwrap_or(0) + prompt);
        *o.entry("completionTokens").or_insert(json!(0)) =
            json!(o.get("completionTokens").and_then(Value::as_i64).unwrap_or(0) + completion);
        *o.entry("credit").or_insert(json!(0.0)) =
            json!(o.get("credit").and_then(Value::as_f64).unwrap_or(0.0) + credit);
    };

    bump(&mut doc["byEdition"][key]["total"], prompt, completion, credit, ok);

    // 成功请求记入内存表：「在用」判定不受 recent 100 条截断影响。
    if ok {
        note_recent_success(meta.edition, &meta.uid, &meta.model, now_ms());
    }

    if let Some(m) = doc["byEdition"][key]["byAccount"].as_object_mut() {
        let e = m.entry(meta.uid.clone()).or_insert_with(|| {
            json!({"nickname": meta.nickname, "requests": 0, "errors": 0,
                   "promptTokens": 0, "completionTokens": 0, "credit": 0})
        });
        e["nickname"] = json!(meta.nickname);
        bump(e, prompt, completion, credit, ok);
    }
    if let Some(m) = doc["byEdition"][key]["byModel"].as_object_mut() {
        let e = m
            .entry(meta.model.clone())
            .or_insert_with(|| {
                json!({"requests": 0, "errors": 0, "promptTokens": 0,
                       "completionTokens": 0, "credit": 0})
            });
        bump(e, prompt, completion, credit, ok);
    }

    if let Some(arr) = doc["byEdition"][key]["recent"].as_array_mut() {
        arr.insert(
            0,
            json!({
                "ts": now_ms(),
                "uid": meta.uid,
                "nickname": meta.nickname,
                "model": meta.model,
                "stream": meta.stream,
                "ok": ok,
                "promptTokens": prompt,
                "completionTokens": completion,
                "credit": credit,
            }),
        );
        arr.truncate(USAGE_RECENT_MAX);
    }

    doc["updatedAt"] = json!(now_ms());
    if let Ok(text) = serde_json::to_string_pretty(&doc) {
        let _ = std::fs::write(usage_path(), text);
    }
}

/// 边转发边累积 SSE 原文，流结束时把用量记进统计。
// ---------------------------------------------------------------- 流式重组
//
// 上游会把思考与正文拆成**非常碎**的小帧：实测 `glm-5.3-flash` 一段思考 750 帧、
// 每帧 1~5 个字符（形如 `'The'` `' user'` `' is'`），`kimi-k3-1` 同量级。
//
// 而部分客户端会把**每一帧都当成一个独立的思考段**（ZCode 就是如此，它内部用
// Vercel AI SDK），于是界面上出现几十上百个「思考」小块、每块只有一两个词；
// 正文却正常，因为正文走的是另一套会累积合并的逻辑。
//
// 所以这里不再原样透传，改成有状态的重组：
//   * 同一字段累积到阈值才发一帧；字段切换、流结束、收到末帧时强制 flush；
//   * 顺手规范化上游不合规的地方：中间帧 finish_reason 用 null（上游给的是 `""`）、
//     重组帧不带空字符串字段，role 只在首帧出现；
//   * 🔴 **工具调用帧（`tool_calls` / `function_call` 非空）不参与合并，原样透传** ——
//     它们的 delta 里既没有 reasoning 也没有 content，走合并分支会被整帧吞掉，
//     客户端就永远收不到工具调用（agent 功能全废）。
// 用量统计仍按原有方式在流结束时解析整段文本。
//
// 阈值为什么两个不一样：拿真实抓包跑过（glm-5.3-flash 一段思考 1082 帧、思考合计 2933 字），
// 阈值 24 时思考仍会拆成 112 帧 —— 客户端按帧开块的话就是 112 个方块，等于没修。
// 实测（思考阈值 → 思考帧数）：24→112、96→30、160→19、240→13、400→8。
// 正文必须保持小阈值以维持逐字出字的观感；思考块在被折叠的情况下大一点反而更好读。
// 若你的客户端仍碎得厉害，把 MERGE_MIN_REASONING 调大即可（调到 usize::MAX 就是整段一次出）。
const MERGE_MIN_REASONING: usize = 256;
const MERGE_MIN_CONTENT: usize = 32;

/// 取 `choices[0].delta.<key>` 的字符串（缺失或 null 都当空串）。
fn delta_str(frame: &Value, key: &str) -> String {
    frame
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("delta"))
        .and_then(|d| d.get(key))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// 取 `choices[0].finish_reason`（缺失或 null 都当空串）。
fn finish_str(frame: &Value) -> String {
    frame
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// `delta` 里是否带**实际内容**的工具调用（`tool_calls` 非空数组，或 `function_call` 非空对象）。
///
/// 🔴 这类帧必须**原样透传**，绝不能进重组逻辑：它们的 delta 里既没有 `reasoning_content`
/// 也没有 `content`，会被"只处理这两种字段"的合并分支整帧吞掉 ——
/// 结果是客户端收到 `finish_reason: "tool_calls"` 却拿不到任何工具数据，agent 功能全废。
fn has_tool_delta(frame: &Value) -> bool {
    let Some(delta) = frame
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("delta"))
    else {
        return false;
    };
    if let Some(tc) = delta.get("tool_calls") {
        match tc {
            Value::Array(a) => return !a.is_empty(),
            Value::Null => {}
            _ => return true,
        }
    }
    if let Some(fc) = delta.get("function_call") {
        match fc {
            Value::Object(o) => return !o.is_empty(),
            Value::Null => {}
            _ => return true,
        }
    }
    false
}

/// 上游会把中间帧的 `finish_reason` 填成空字符串 `""`（实测 1081/1082 帧），规范成 `null`。
/// 只在**透传帧**上用；重组出来的帧由 `make_chunk` 直接写 `null`。
fn normalize_finish(frame: &mut Value) {
    let Some(choice) = frame
        .get_mut("choices")
        .and_then(|c| c.as_array_mut())
        .and_then(|a| a.first_mut())
        .and_then(|c| c.as_object_mut())
    else {
        return;
    };
    if matches!(choice.get("finish_reason"), Some(Value::String(s)) if s.is_empty()) {
        choice.insert("finish_reason".to_string(), Value::Null);
    }
}

/// 以上游首帧为模板，重造一帧规范的 OpenAI 流式 chunk。
fn make_chunk(template: &Value, reasoning: &str, content: &str, with_role: bool) -> Value {
    let mut frame = template.clone();
    if let Some(obj) = frame.as_object_mut() {
        obj.insert("usage".to_string(), Value::Null);
        if !obj.contains_key("choices") {
            obj.insert("choices".to_string(), json!([{}]));
        }
        if let Some(cv) = obj.get_mut("choices") {
            if let Some(choices) = cv.as_array_mut() {
                if choices.is_empty() {
                    choices.push(json!({}));
                }
                if let Some(choice) = choices[0].as_object_mut() {
                    choice.insert("finish_reason".to_string(), Value::Null);
                    choice.insert("logprobs".to_string(), Value::Null);
                    let mut delta = serde_json::Map::new();
                    if with_role {
                        delta.insert("role".to_string(), json!("assistant"));
                    }
                    // 只在非空时插入字段：某些客户端按「delta 里出现了 reasoning_content 键」
                    // 来判断是否开启新的思考块，若正文帧也携带空串，会凭空多出一堆空思考块。
                    if !reasoning.is_empty() {
                        delta.insert("reasoning_content".to_string(), json!(reasoning));
                    }
                    if !content.is_empty() {
                        delta.insert("content".to_string(), json!(content));
                    }
                    choice.insert("delta".to_string(), Value::Object(delta));
                }
            }
        }
    }
    frame
}

fn sse_bytes(frame: &Value) -> Option<bytes::Bytes> {
    let text = serde_json::to_string(frame).ok()?;
    Some(bytes::Bytes::from(format!("data: {text}\n\n")))
}

/// 把累积内容合成一帧发出去；返回 None 表示当前没有可发的累积。
fn take_flush(
    template: Option<&Value>,
    field: &str,
    acc: &mut String,
    role_done: &mut bool,
) -> Option<bytes::Bytes> {
    if acc.is_empty() {
        return None;
    }
    let t = template?;
    let (reasoning, content) = if field == "reasoning_content" {
        (acc.as_str(), "")
    } else {
        ("", acc.as_str())
    };
    let out = sse_bytes(&make_chunk(t, reasoning, content, !*role_done));
    *role_done = true;
    acc.clear();
    out
}

/// 读完整条上游流，边重组边推给客户端；结束时补末帧与 `[DONE]`，并记录用量。
async fn sse_pump<S>(
    mut upstream: S,
    tx: tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>,
    meta: UsageMeta,
) where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
{
    let mut decoder = SseDecoder::default();
    let mut usage: Option<Value> = None;
    let mut template: Option<Value> = None;
    let mut last_frame: Option<Value> = None;
    let mut role_done = false;
    let mut field = String::new();
    let mut acc = String::new();

    'outer: while let Some(item) = upstream.next().await {
        let chunk = match item {
            Ok(chunk) => chunk,
            Err(e) => {
                record_usage(&meta, None, false);
                let _ = tx
                    .send(Err(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        e.to_string(),
                    )))
                    .await;
                return;
            }
        };

        for data in decoder.push(&chunk) {
            if data.is_empty() || data.trim() == "[DONE]" {
                continue;
            }
            let Ok(frame) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            if let Some(value) = frame.get("usage").filter(|u| u.is_object()) {
                usage = Some(value.clone());
            }
            if template.is_none() {
                template = Some(frame.clone());
            }

            // 🔴 工具调用帧优先原样透传（必须在合并分支之前判断）。
            // 它们的 delta 里没有 reasoning_content / content，走下面的分支会被整帧吞掉，
            // 客户端只能收到 finish_reason="tool_calls" 却拿不到工具数据。
            if has_tool_delta(&frame) {
                if let Some(b) = take_flush(template.as_ref(), &field, &mut acc, &mut role_done) {
                    if tx.send(Ok(b)).await.is_err() {
                        break 'outer;
                    }
                }
                field.clear();
                let mut fwd = frame.clone();
                normalize_finish(&mut fwd);
                if let Some(b) = sse_bytes(&fwd) {
                    if tx.send(Ok(b)).await.is_err() {
                        break 'outer;
                    }
                }
                // 这帧已带着自己的 finish_reason 原样发出，不能再进 last_frame
                // （那里会把 delta 清空，工具调用就没了）。
                continue;
            }

            let reasoning = delta_str(&frame, "reasoning_content");
            let content = delta_str(&frame, "content");
            if !reasoning.is_empty() || !content.is_empty() {
                let (next_field, piece) = if !reasoning.is_empty() {
                    ("reasoning_content", reasoning)
                } else {
                    ("content", content)
                };
                if field != next_field {
                    if let Some(b) = take_flush(template.as_ref(), &field, &mut acc, &mut role_done) {
                        if tx.send(Ok(b)).await.is_err() {
                            break 'outer;
                        }
                    }
                    field = next_field.to_string();
                }
                acc.push_str(&piece);
                let limit = if field == "reasoning_content" {
                    MERGE_MIN_REASONING
                } else {
                    MERGE_MIN_CONTENT
                };
                if acc.chars().count() >= limit {
                    if let Some(b) = take_flush(template.as_ref(), &field, &mut acc, &mut role_done) {
                        if tx.send(Ok(b)).await.is_err() {
                            break 'outer;
                        }
                    }
                }
            }

            // 末帧要留着最后发：先把它手里的 delta 并入累积，避免丢结尾
            if !finish_str(&frame).is_empty() {
                last_frame = Some(frame);
            }
        }
    }

    if let Some(b) = take_flush(template.as_ref(), &field, &mut acc, &mut role_done) {
        let _ = tx.send(Ok(b)).await;
    }
    if let Some(mut frame) = last_frame {
        normalize_finish(&mut frame);
        // 末帧的 delta 已经并入上面的累积了，这里清空以免重复输出。
        // ⚠️ 但如果这帧本身带工具调用，就不能清 —— 那是唯一的数据来源。
        if !has_tool_delta(&frame) {
            if let Some(obj) = frame.as_object_mut() {
                if let Some(cv) = obj.get_mut("choices") {
                    if let Some(choices) = cv.as_array_mut() {
                        if let Some(choice) = choices.first_mut().and_then(|c| c.as_object_mut()) {
                            choice.insert("delta".to_string(), json!({}));
                        }
                    }
                }
            }
        }
        if let Some(b) = sse_bytes(&frame) {
            let _ = tx.send(Ok(b)).await;
        }
    }
    let _ = tx
        .send(Ok(bytes::Bytes::from_static(b"data: [DONE]\n\n")))
        .await;

    record_usage(&meta, usage.as_ref(), true);
}

/// Anthropic Messages 兼容入口（`POST /v1/messages`）—— 给 Claude Code 这类只会说
/// Anthropic 协议的客户端用。
///
/// 做法：请求翻译成 OpenAI chat 体后**直接复用 [`chat_completions`]**（鉴权 / 模型别名 /
/// 版本防火墙 / 选号 / 重试 / 积分保护全部是同一套），再把它的响应翻译回 Anthropic 格式。
/// 这样加这个入口不会碰主链路的任何逻辑。
async fn messages_compat(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    // Anthropic 客户端用 `x-api-key: <key>`（不是 Authorization）——映射过去交给共用鉴权。
    let mut h = headers.clone();
    if !h.contains_key("authorization") {
        if let Some(k) = h.get("x-api-key").and_then(|v| v.to_str().ok()) {
            if let Ok(v) = HeaderValue::from_str(&format!("Bearer {}", k.trim())) {
                h.insert("authorization", v);
            }
        }
    }
    if !check_auth(&h, &st.endpoint) {
        return unauthorized();
    }

    let want_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let model_hint = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let openai = crate::modules::anthropic::anthropic_to_openai(&body);

    let openai_body = match serde_json::to_vec(&openai) {
        Ok(body) => Bytes::from(body),
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "error": {
                        "message": "Could not serialize the translated request.",
                        "type": "server_error",
                    }
                })),
            )
                .into_response()
        }
    };
    h.insert(
        "content-type",
        HeaderValue::from_static("application/json"),
    );
    let resp = chat_completions(State(st), h, openai_body).await;
    let status = resp.status();
    if !status.is_success() {
        // 错误（版本防火墙 / 无可用号 / 上游报错）原样给回去，客户端能直接看到原因
        return resp;
    }

    if !want_stream {
        let Ok(bytes) = axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024).await else {
            return (StatusCode::BAD_GATEWAY, "anthropic compat: 读取响应失败").into_response();
        };
        let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
            return (StatusCode::BAD_GATEWAY, "anthropic compat: 响应不是 JSON").into_response();
        };
        return Json(crate::modules::anthropic::openai_to_anthropic(&v, &model_hint))
            .into_response();
    }

    // 流式：把 OpenAI SSE 逐帧翻译成 Anthropic SSE 事件
    let mut body_stream = Box::pin(resp.into_body().into_data_stream());
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(64);
    let model_for_start = model_hint;
    tokio::spawn(async move {
        let mut sse = crate::modules::anthropic::AnthropicSse::new(&model_for_start);
        let mut decoder = SseDecoder::default();
        while let Some(chunk) = body_stream.next().await {
            let chunk = match chunk {
                Ok(b) => b,
                Err(e) => {
                    let _ = tx
                        .send(Err(std::io::Error::new(
                            std::io::ErrorKind::Other,
                            e.to_string(),
                        )))
                        .await;
                    return;
                }
            };
            for data in decoder.push(&chunk) {
                if data.is_empty() || data.trim() == "[DONE]" {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(&data) {
                    let out = sse.push(&v);
                    if !out.is_empty() && tx.send(Ok(bytes::Bytes::from(out))).await.is_err() {
                        return;
                    }
                }
            }
        }
        let tail = sse.finish();
        if !tail.is_empty() {
            let _ = tx.send(Ok(bytes::Bytes::from(tail))).await;
        }
    });
    let out_stream = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/event-stream; charset=utf-8")
        .header("Cache-Control", "no-cache")
        .header("X-Accel-Buffering", "no")
        .body(axum::body::Body::from_stream(out_stream))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// `POST /v1/messages/count_tokens` —— Claude Code 会拿它估算提示词 token。
/// 不做真分词：按字符数粗估（英文 4 字符 / token，中文按 1 字符 / token 保守算）。
async fn messages_count_tokens(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut h = headers.clone();
    if !h.contains_key("authorization") {
        if let Some(k) = h.get("x-api-key").and_then(|v| v.to_str().ok()) {
            if let Ok(v) = HeaderValue::from_str(&format!("Bearer {}", k.trim())) {
                h.insert("authorization", v);
            }
        }
    }
    if !check_auth(&h, &st.endpoint) {
        return unauthorized();
    }
    let openai = crate::modules::anthropic::anthropic_to_openai(&body);
    let mut chars = 0usize;
    if let Some(msgs) = openai.get("messages").and_then(Value::as_array) {
        for m in msgs {
            chars += m
                .get("content")
                .map(|c| c.to_string().chars().count())
                .unwrap_or(0);
        }
    }
    // 英文约 4 字符一个 token；中文 1 字符一个 token。取折中：按字符数 / 3 向上取整。
    let est = (chars / 3).max(1);
    Json(json!({ "input_tokens": est })).into_response()
}

#[derive(Debug, PartialEq, Eq)]
struct ChatRequestError {
    message: &'static str,
    param: Option<&'static str>,
    code: &'static str,
}

/// Accept the media types supported by Axum's JSON extractor while parsing the
/// body manually to produce OpenAI-shaped errors for invalid JSON and shapes.
fn is_json_content_type(headers: &HeaderMap) -> bool {
    let Some(content_type) = headers.get("content-type").and_then(|value| value.to_str().ok()) else {
        return false;
    };
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    media_type == "application/json"
        || media_type
            .strip_prefix("application/")
            .is_some_and(|subtype| subtype.ends_with("+json"))
}

/// Parse the OpenAI-compatible request body and report malformed payloads using
/// the same error envelope as the proxy API. Validation is deliberately
/// structural: valid provider-specific message fields and content are left
/// untouched for the existing compatibility path.
fn parse_chat_request(body: &[u8]) -> Result<Value, ChatRequestError> {
    let invalid = |message, param, code| ChatRequestError {
        message,
        param,
        code,
    };
    let incoming: Value = serde_json::from_slice(body)
        .map_err(|_| invalid("Request body must be valid JSON.", None, "invalid_json"))?;
    let Some(object) = incoming.as_object() else {
        return Err(invalid(
            "Request body must be a JSON object.",
            None,
            "invalid_request",
        ));
    };
    let Some(messages) = object.get("messages") else {
        return Err(invalid(
            "The 'messages' field is required.",
            Some("messages"),
            "missing_messages",
        ));
    };
    let Some(messages) = messages.as_array() else {
        return Err(invalid(
            "The 'messages' field must be an array.",
            Some("messages"),
            "invalid_messages",
        ));
    };
    if messages.is_empty() {
        return Err(invalid(
            "The 'messages' field must contain at least one message.",
            Some("messages"),
            "empty_messages",
        ));
    }
    for message in messages {
        if !message.is_object() {
            return Err(invalid(
                "Each message must be a JSON object.",
                Some("messages"),
                "invalid_message",
            ));
        }
        if message
            .get("role")
            .and_then(Value::as_str)
            .is_none_or(|role| role.trim().is_empty())
        {
            return Err(invalid(
                "Each message must have a non-empty string 'role'.",
                Some("messages"),
                "invalid_message_role",
            ));
        }
    }
    if let Some(model) = object.get("model") {
        if model.as_str().is_none() {
            return Err(invalid(
                "The 'model' field must be a string.",
                Some("model"),
                "invalid_model",
            ));
        }
        if model.as_str().is_some_and(|model| model.trim().is_empty()) {
            return Err(invalid(
                "The 'model' field must not be empty.",
                Some("model"),
                "invalid_model",
            ));
        }
    }
    if object.get("stream").is_some_and(|stream| !stream.is_boolean()) {
        return Err(invalid(
            "The 'stream' field must be a boolean.",
            Some("stream"),
            "invalid_stream",
        ));
    }
    Ok(incoming)
}

fn invalid_chat_request(error: ChatRequestError) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": {
                "message": error.message,
                "type": "invalid_request_error",
                "param": error.param,
                "code": error.code,
            }
        })),
    )
        .into_response()
}

fn unsupported_chat_content_type() -> Response {
    (
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        Json(json!({
            "error": {
                "message": "Content-Type must be application/json.",
                "type": "invalid_request_error",
                "param": "Content-Type",
                "code": "unsupported_media_type",
            }
        })),
    )
        .into_response()
}

async fn chat_completions(
    State(st): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !check_auth(&headers, &st.endpoint) {
        return unauthorized();
    }
    if !is_json_content_type(&headers) {
        return unsupported_chat_content_type();
    }
    let mut incoming = match parse_chat_request(&body) {
        Ok(incoming) => incoming,
        Err(error) => return invalid_chat_request(error),
    };
    let want_stream = incoming
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // 🔴 别名必须先于版本防火墙 / 选号 / 出站改写：后续所有判断都认上游真实 ID。
    // 用法：客户端写 `gpt-4o`，入口配 `gpt-4o → deepseek-v4.1-flash`，
    // 到上游时就是真名；用量也记在真名上，便于按模型统计。
    let mut model = incoming
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("deepseek-v4-flash")
        .to_string();
    let resolved = resolve_model_alias(&st.endpoint.aliases, &model);
    if resolved != model {
        model = resolved;
        if let Some(obj) = incoming.as_object_mut() {
            obj.insert("model".into(), json!(&model));
        }
    }

    // 🔴 版本防火墙：本入口只服务一个版本。模型名能**唯一确定**属于另一版时，直接拦下并
    // 说清楚该连哪个端口 —— 放它过去只会拿错版本的号去打上游，换回来一句
    // `11102 only available for authorized users`（实测）。
    //
    // 三种情况**不拦**，交给上游判定：
    // ① 谁都没见过的模型（新模型、还没拉过列表）；
    // ② 两版列表里**都**有的模型 —— 那说明两版都能用（`glm-5.3` / `hy3` / `lite` …）；
    // ③ 用户在本入口 `extra_models` 里**显式声明**的 —— 上游那个列表不完整，
    //    「没列出」≠「不能用」（`deepseek-v4.1-flash` 正是如此）。显式声明优先于自动推断。
    let declared_here = st.endpoint.extra_models.iter().any(|m| m.trim() == model);
    if !declared_here {
        if let Some(want) = model_edition(&model) {
            if want != st.edition {
                let msg = format!(
                    "模型 `{model}` 属于{}，而当前入口是{}（{}）。请改用{}入口（{}）访问。",
                    want.label(),
                    st.edition.label(),
                    st.endpoint.listen,
                    want.label(),
                    st.cfg.endpoint(want).listen,
                );
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error": {"message": msg}})),
                )
                    .into_response();
            }
        }
    }

    // 受限 API Key 的模型白名单：放在别名解析之后，按**真实模型 ID** 判定
    // （客户端写别名 `gpt-4o`，白名单配 `deepseek*`，解析后是 deepseek-v4.1-flash，应当放行）。
    if !model_allowed(auth_key(&headers, &st.endpoint).flatten(), &model) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": format!("该 API Key 不允许使用模型 `{model}`")}})),
        )
            .into_response();
    }

    let session = session_key(&incoming);
    let free_model = is_free_model(st.edition, &model);
    let Some((mut acc, mut lease)) = take_account(
        &st.pool,
        &st.cfg,
        Some(st.edition),
        Some(model.as_str()),
        session.as_deref(),
        free_model,
    )
    .await
    else {
        let active_uid = crate::modules::auth_file::active_client_uid_for(st.edition);
        let message = if st.pool.has_edition(st.edition) {
            match active_uid {
                Some(uid) => format!(
                    "{}的账号当前都不可用（冷却中/需重新登录），或唯一可用账号 {uid} 正被 WorkBuddy 客户端登录\
                     且已开启严格隔离（WB_SWITCH_RESERVE_ACTIVE_ACCOUNT=1）。\
                     请添加第二个账号，或取消该环境变量以允许共用 access token",
                    st.edition.label()
                ),
                None => format!(
                    "{}的账号当前都不可用（冷却中，或需要重新登录）",
                    st.edition.label()
                ),
            }
        } else {
            format!("参与轮转的账号里没有{}的号", st.edition.label())
        };
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": {"message": message}})),
        )
            .into_response();
    };
    let mut uid = acc
        .get("uid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut lease_edition = lease.edition();
    let nickname = acc
        .get("nickname")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut meta = UsageMeta {
        uid: uid.clone(),
        nickname,
        model: model.clone(),
        stream: want_stream,
        edition: st.edition,
    };

    let client = match st.cfg.apply_upstream_proxy(reqwest::Client::builder()).build() {
        Ok(c) => c,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    // 上游不认识的内容块（zcode 等客户端发的 file / document）在这里降级成文本，
    // 否则整条请求会被上游 400：`unsupported content type at index 0: file`。
    let mut degraded: Vec<String> = Vec::new();
    let upstream_body = build_upstream_body(&incoming, st.edition, &mut degraded);
    if !degraded.is_empty() {
        eprintln!(
            "[反代] 内容块降级 {} (model={model})",
            degraded_summary(&degraded)
        );
    }
    // 设备令牌：官方桌面端在每次 prompt 前经 ACP 注入 `X-Device-Token`
    // （见 `main/server.js` 的 `createWorkbuddyAppServerBeforePromptExpertActivation`）。
    // 取不到时按官方超时降级处理：继续请求，但带 `X-Device-Token-Error`。
    let device_token = if st.edition == Edition::Domestic {
        super::device_token::current().await
    } else {
        None
    };

    // 传输层：国内版默认把请求交给 WorkBuddy 自带的 Node 运行时发出，复刻官方
    // 的 TLS / HTTP 指纹。配置了显式出网代理时退回 reqwest（代理语义保持不变）。
    let node_bridge = if st.edition == Edition::Domestic
        && st.cfg.effective_upstream_proxy().is_none()
    {
        super::node_bridge::ensure().await
    } else {
        None
    };

    // 调试落盘（开关文件控制）：真实客户端报文与我们的复现差在哪，看这个。
    // 头族一起落盘（Authorization / 设备令牌脱敏），否则「设备令牌到底带没带」
    // 这种问题只能靠猜。
    let debug_headers = chat_headers(&acc, device_token.as_deref(), session.as_deref())
        .into_iter()
        .map(|(k, v)| {
            let shown = if k.eq_ignore_ascii_case("authorization") {
                "Bearer ***".to_string()
            } else if k.eq_ignore_ascii_case("x-device-token") {
                format!("{}…(len={})", v.chars().take(8).collect::<String>(), v.len())
            } else {
                v
            };
            (k, shown)
        })
        .collect::<HashMap<_, _>>();
    debug_dump(
        "last-request.json",
        &serde_json::to_string_pretty(&json!({
            "edition": st.edition.label(),
            "uid": &uid,
            "model": model,
            "degraded": degraded,
            "transport": node_bridge.as_ref().map(|bridge| format!("node-bridge:127.0.0.1:{}", bridge.port)).unwrap_or_else(|| "reqwest".to_string()),
            "headers": debug_headers,
            "body": upstream_body,
        }))
        .unwrap_or_else(|_| "{}".to_string()),
    );

    // DSH 等兼容客户端可在请求体中显式关闭代理侧自动重试。
    let retries_disabled = upstream_retry_disabled(&incoming);
    let mut transport_retry = 0usize;
    let mut model_retry = 0usize;
    // 换号重试次数：只在「换号可能解决」的错误上消耗（429 / 5xx）。
    let mut account_retry = 0usize;
    // 版本名在多处文案里要用（传输失败 / 渠道校验），提前取一次。
    let edition_label = st.edition.label();
    let resp = loop {
        let target_url = chat_url(&acc);
        let request_url = match node_bridge.as_ref() {
            Some(bridge) => format!("http://127.0.0.1:{}/v2/chat/completions", bridge.port),
            None => target_url.clone(),
        };
        let mut req = client.post(request_url);
        if let Some(bridge) = node_bridge.as_ref() {
            // 网络桥仅允许固定的 WorkBuddy chat 目标，并要求进程内临时密钥。
            req = req
                .header("X-WB-Target", target_url)
                .header("X-WB-Bridge-Token", &bridge.token);
        }
        for (k, v) in chat_headers(&acc, device_token.as_deref(), session.as_deref()) {
            req = req.header(k, v);
        }
        let r = match req.json(&upstream_body).send().await {
            Ok(r) => r,
            Err(e) => {
                // 🔴 连接层失败：**不冷却账号**（原因见 MAX_TRANSPORT_RETRY）。
                // 退避重试几次应对瞬时抖动；仍失败就回 **502 + 可读原因**，
                // 由客户端自己决定要不要再发 —— 号本身没坏，别把它冻掉。
                if !retries_disabled && transport_retry < MAX_TRANSPORT_RETRY {
                    let wait = TRANSPORT_RETRY_BACKOFF_MS[transport_retry];
                    transport_retry += 1;
                    eprintln!(
                        "[反代] 上游连接失败，第 {transport_retry}/{MAX_TRANSPORT_RETRY} 次重试，\
                         等待 {wait}ms (model={model}, uid={uid}): {e}"
                    );
                    tokio::time::sleep(Duration::from_millis(wait)).await;
                    continue;
                }
                debug_dump(
                    "last-failure.txt",
                    &format!(
                        "transport-error\nuid={uid}\nmodel={model}\nedition={}\nretries={transport_retry}\n\n{e}",
                        st.edition.label(),
                    ),
                );
                record_usage(&meta, None, false);
                // 🔴 别把裸的 reqwest 原文回给客户端。
                // 原文形如 `error sending request for url (https://www.workbuddy.ai/...)`，
                // 客户端会原样打给用户看，而用户看到「workbuddy.ai + 502」第一反应就是
                // 「我的号是不是被封了」（2026-10-26 真实发生过）。
                // 这里明确写清：连不上 ≠ 被拒，账号没坏，怎么处理。
                let retry_summary = if retries_disabled {
                    "请求策略禁用了自动重试".to_string()
                } else {
                    format!("已重试 {transport_retry} 次")
                };
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({
                        "error": {
                            "message": format!(
                                "连不上上游（{edition_label}），{retry_summary}。\
                                 这是**网络层**失败：DNS、超时、TLS 重置或线路抖动，\
                                 不是账号被封、不是鉴权失败、也不是频率超限 —— 账号本身是好的。\n\
                                 反代走**直连**（不读系统代理），线路一抖就会落到这里。\
                                 处理办法：① 稍等几秒重发；② 若长期频繁出现，检查本机到 www.workbuddy.ai 的网络；\
                                 ③ 换国内版入口可绕开这条国际线路。\n\
                                 原始错误：{e}"
                            ),
                            "type": "upstream_unreachable",
                            "edition": edition_label,
                            "retries": transport_retry,
                        }
                    })),
                )
                    .into_response();
            }
        };
        if r.status().is_success() {
            // 出字即视为恢复正常：清掉风控计数与 5xx 连败，下次再被限从最短档重新起步。
            st.pool.clear_restrict(&uid, lease_edition);
            st.pool.mark_ok(&uid, lease_edition);
            break r;
        }
        let raw_status = r.status();
        let text = r.text().await.unwrap_or_default();
        let failure = UpstreamError::parse(&text);
        let channel_block = failure.is_channel_block();
        let restricted = failure.number() == Some(11140);
        let policy_denied = failure.policy_denied();
        let retries_disabled = retries_disabled || failure.retry_disabled;
        let transient = failure.transient_code();

        // 🔴 429 / 5xx：**换号重试**（社区实现同样最多 3 次）。
        // 这两类都是「这个号这一刻不行」，换一个号往往立刻就好；
        // 参数错/内容被拦则相反 —— 换号只会把同一个 400 在别的号上再犯一次，
        // 所以那类不在这里处理，走下面的透传路径。
        let is_rate = raw_status.as_u16() == 429;
        // 当前尝试账号的展示名（60004 文案与下方其它错误文案共用）。
        let account_name = meta.nickname.clone();
        // 60004「模型用量已满」也按换号解决（见下方 rate_limited_until 分支）。
        // 先判它、再走通用的 429/5xx 换号，避免同一个 429 被搜刮两次；
        // 因此这段必须放在 `should_retry_account_error` 之前 —— 无论开关是否打开，
        // 超限的模型都要先记到模型冷却里，不能让通用 429 分支把整个号只冻 10 分钟。
        let rate_limited_until = if policy_denied {
            None
        } else {
            rate_limit_reset_ms(&text).or_else(|| {
                if raw_status.as_u16() == 429 {
                    find_reset_datetime(&text)
                } else {
                    None
                }
            })
        };
        if let Some(until_ms) = rate_limited_until {
            // 长冷却记在**模型**键上：账号的其他模型仍可服务（上游自己也是
            // 这个口径 ——「您也可以切换其他模型继续使用」）。付费模型另给一次
            // 账号级短冷却，把并发请求从「立刻又撞同一个失败号」里拉出来；
            // 免费模型不叠加账号级冷却，避免影响同一账号的付费模型。
            st.pool.mark_model_failed_until(&uid, lease_edition, &model, until_ms);
            // 免费模型的每日额度用满只会冻这个模型；不加账号级短冷却，
            // 免得把同一账号上的付费模型也一起挡 120 秒。
            if !free_model {
                st.pool.mark_failed(&uid, lease_edition);
            }
            let reset_at = Local
                .timestamp_millis_opt(until_ms)
                .single()
                .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
                .unwrap_or_else(|| "稍后".to_string());
            eprintln!(
                "[反代] 账号「{account_name}」的模型 {model} 频率超限，已停止对该账号使用该模型至 {reset_at} (uid={uid})"
            );
            // 换下一个号重试：这个号的这个模型已经冻结，其他号可能还有额度。
            // 免费模型不受临期优先约束、只看每日用量限流，因此允许一路换到该版本
            // 所有账号都试完；付费模型维持最多 3 个号的预算，避免全池都满时串遍所有号。
            // 尊重 retry_policy.retry=false（与 429/5xx 换号同一开关）。
            let max_account_retry = if free_model {
                st.pool.edition_len(lease_edition).saturating_sub(1)
            } else {
                MAX_ACCOUNT_RETRY
            };
            if !retries_disabled && account_retry < max_account_retry {
                account_retry += 1;
                if let Some((next_acc, next_lease)) = take_account(
                    &st.pool,
                    &st.cfg,
                    Some(st.edition),
                    Some(model.as_str()),
                    session.as_deref(),
                    free_model,
                )
                .await
                {
                    eprintln!(
                        "[反代] 模型 {model} 在账号「{account_name}」上用满，已切换到下一个账号重试 {}/{}",
                        account_retry, max_account_retry
                    );
                    drop(lease);
                    acc = next_acc;
                    lease = next_lease;
                    uid = lease.uid().to_string();
                    lease_edition = lease.edition();
                    meta.uid = uid.clone();
                    meta.nickname = acc
                        .get("nickname")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    continue;
                }
                eprintln!(
                    "[反代] 模型 {model} 在账号「{account_name}」上用满，且没有其他可用账号，返回 429"
                );
            }
            record_usage(&meta, None, false);
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "error": {
                        "message": format!(
                            "账号「{account_name}」的模型 {model} 使用频率已超限，已自动停止对该账号使用这个模型，将于 {reset_at} 自动恢复。该账号的其他模型仍可继续使用 —— 换个模型即可，无需重新登录。"
                        ),
                        "type": "rate_limited",
                        "account": account_name,
                        "model": model,
                        "resetAt": reset_at,
                        "provider_error": text,
                    }
                })),
            )
                .into_response();
        }
        if should_retry_account_error(raw_status, retries_disabled, policy_denied, account_retry) {
            account_retry += 1;
            if is_rate {
                let cool = st.pool.mark_rate_limited(&uid, lease_edition);
                eprintln!(
                    "[反代] 429 限流，账号冷却 {}s，换号重试 {}/{} (uid={uid})",
                    cool.as_secs(),
                    account_retry,
                    MAX_ACCOUNT_RETRY
                );
            } else if let Some(open) = st.pool.mark_server_error(&uid, lease_edition) {
                eprintln!(
                    "[反代] 5xx 连败达阈值，熔断 {}s，换号重试 {}/{} (uid={uid})",
                    open.as_secs(),
                    account_retry,
                    MAX_ACCOUNT_RETRY
                );
            }
            // 🔴 先拿到新号、再归还旧号：反过来写的话，一旦换号失败，
            // `lease` 已被 drop，后面的 streaming 分支就没有名额可归还了。
            // 先占后换最坏也只是短暂多占一个名额（在池子上限之内）。
            if let Some((next_acc, next_lease)) = take_account(
                &st.pool,
                &st.cfg,
                Some(st.edition),
                Some(model.as_str()),
                session.as_deref(),
                free_model,
            )
            .await
            {
                drop(lease);
                acc = next_acc;
                lease = next_lease;
                uid = lease.uid().to_string();
                lease_edition = lease.edition();
                meta.uid = uid.clone();
                meta.nickname = acc
                    .get("nickname")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                continue;
            }
            eprintln!("[反代] 429/5xx 后没有其他可用账号，直接返回上游错误 (uid={uid})");
        }
        // 🔴 模型侧瞬时故障（11133/11134/14003）：官方归类「模型侧状态」，
        // 重发即可能成功。**绝不能冷却账号** —— 见 UpstreamError::transient_code。
        if !policy_denied
            && !retries_disabled
            && transient.is_some()
            && model_retry < MAX_MODEL_RETRY
        {
            let wait = MODEL_RETRY_BACKOFF_MS[model_retry];
            model_retry += 1;
            eprintln!(
                "[反代] 上游模型侧瞬时故障，第 {model_retry}/{MAX_MODEL_RETRY} 次重试，\
                 等待 {wait}ms (model={model}, uid={uid})"
            );
            tokio::time::sleep(Duration::from_millis(wait)).await;
            continue;
        }
        // 11128 是上游明确的策略拒绝，不是瞬时故障；拒绝后不再改写或重发请求。
        debug_dump(
            "last-failure.txt",
            &format!(
                "status={}\nuid={uid}\nmodel={model}\nedition={}\nretries_disabled={retries_disabled}\nchannel_block={channel_block}\n\n{text}",
                raw_status.as_u16(),
                st.edition.label(),
            ),
        );
        // 🔴 只对**账号级**失败冷却号（4xx：鉴权 / 额度 / 渠道校验）。
        // 5xx 是上游自己的问题（502 / 503 / 504 …），拿它去冻号只会把好号冻光 ——
        // 与连接层失败是同一类误判，会让整池无谓地空掉。
        let status = StatusCode::from_u16(raw_status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        // 本次实际生效的风控冷却时长，声明在分支外供下面的错误文案复用
        // （递增序列 3h/6h/12h/24h，每次不同）。
        let mut restricted_cool = Duration::from_secs(0);
        if raw_status.is_client_error() || restricted {
            // 🔴 11128 渠道校验**不能冷却账号**。
            //
            // 2026-10-17 实测（国际版 5 个号 + 国内版 3 个号，同 token 同 payload）：
            // - 同一个号 `GET /v2/enterprises/personal/models` → 200（token 有效）
            // - 同一个号 `POST /v2/chat/completions`         → 400 11128（每次都挂）
            // - 换 4 种 User-Agent（含官方 WorkBuddy/5.6.2）→ 全部 11128
            // - 首条补 system 的完全合规最小请求            → 依旧 11128
            // - 5 个国际版号 5/5 全挂；国内版 3/3 全 200
            // ⇒ 这是**上游在 chat 端点上的策略拦截**，与号、与请求形状、与 UA 都无关。
            //   冻号不会让它变好，只会把本来能读接口的号也从池里摘掉：
            //   以前一次坏请求就能把 5 个国际版号全冻 120 秒，
            //   客户端随即收到「国际版的账号当前都不可用」，而这 5 个号其实一个都没坏。
            let edge_401 = is_edge_gateway_html_401(raw_status, &text);
            if restricted {
                // 🔴 风控限制：递增冷却 + 不再重试。用 120 秒冷却去等它，
                // 等于每两分钟再撞一次 403，既刷屏也可能加重风控评分。
                restricted_cool = st.pool.mark_restricted(&uid, lease_edition);
                eprintln!(
                    "[反代] 账号被上游风控限制（11140 unusual activity），\
                     本次冷却 {} 分钟不再选用 (model={model}, uid={uid})",
                    restricted_cool.as_secs() / 60
                );
            } else if edge_401 {
                // 🔴 边缘网关 HTML 401：**不冷却账号、不触发 refresh**。
                // 它可能是会话被吊销，也可能只是 APISIX 节点抖动；真实吊销由
                // refresh 的 12153 兜底判定，这里提前轮换 RT 只会白白消耗令牌。
                eprintln!(
                    "[反代] 上游边缘网关返回 HTML 401（APISIX/openresty），\
                     **不冷却账号、不刷新 token**，交由后续请求/刷新判定 \
                     (model={model}, uid={uid})"
                );
            } else if channel_block {
                eprintln!(
                    "[反代] 上游策略拒绝该请求，不重发、不冷却账号 (model={model}, uid={uid})"
                );
            } else if transient.is_some() {
                // 模型侧状态问题：重试 {MAX_MODEL_RETRY} 次仍失败，号还是好的，
                // 冻它只会让下一次请求换到一个同样会撞故障窗口的号。
                eprintln!(
                    "[反代] 上游模型侧故障（11133/11134/14003）重试 {model_retry} 次仍未恢复，\
                     **不冷却账号** (model={model}, uid={uid})"
                );
            } else {
                st.pool.mark_failed(&uid, lease_edition);
            }
        } else {
            eprintln!(
                "[反代] 上游 {} 失败（上游侧问题，不冷却账号）(model={model}, uid={uid})",
                raw_status.as_u16()
            );
        }
        record_usage(&meta, None, false);
        // 429 但解析不出重置时刻时，也别把原始 JSON 糊给客户端 —— 给一句能读的话。
        // 渠道拒绝优先分类：它不是账号频率限制，即使上游状态码异常也不能冷却账号。
        let message = if channel_block {
            channel_block_error_message(edition_label, raw_status.as_u16(), retries_disabled)
        } else if raw_status.as_u16() == 429 && !policy_denied {
            format!(
                "账号「{account_name}」请求过于频繁（HTTP 429），已临时冷却该账号，请稍后重试。"
            )
        } else if !policy_denied && is_edge_gateway_html_401(raw_status, &text) {
            "上游网关返回 HTTP 401，暂时无法确认会话是否失效。请暂停自动请求，先在官方客户端核对登录状态。若账号页明确显示会话已吊销，请重新扫码授权。".to_string()
        } else if let Some(code_label) = transient {
            // 官方文档对 11133/11134/14003 的处置建议就是「新开会话或切换模型重试」。
            // 我们已经退避重试过 {model_retry} 次，仍未恢复。
            format!(
                "上游模型侧暂时异常（code {code_label}），已自动退避重试 {model_retry} 次仍未恢复。\
                 这不是你的参数写错，也不是账号失效 —— 官方把这类码归为「模型侧状态」。\
                 建议：① 换个模型再发（最有效）；② 新开一个会话；③ 稍等十几秒重试。\
                 当前会话若已连续失败，换模型往往立刻恢复。"
            )
        } else if restricted {
            let trace = failure.request_id.as_deref()
                .map(|id| format!(" 提交工单时请附上 Trace ID {id}。"))
                .unwrap_or_default();
            format!(
                "{edition_label}上游限制了账号「{account_name}」的访问（HTTP {status_code}，code 11140）。\
                 已停止重试并暂停选用该账号 {cooldown_h} 小时。请通过官方客户端的帮助与反馈确认限制原因。{trace}",
                status_code = raw_status.as_u16(),
                cooldown_h = restricted_cool.as_secs() / 3600,
            )
        } else {
            return failure.response(status, &text);
        };
        let mut error = failure.normalized(&text);
        error["error"]["message"] = json!(message);
        return (status, Json(error)).into_response();
    };

    if want_stream {
        // 不再原样透传：先过一层 SSE 重组器（见 sse_pump 的说明），
        // 否则上游「一两个词一帧」的粒度会让客户端把思考渲染成一片小方块。
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(64);
        // bytes_stream() 返回的 impl Stream 不保证 Unpin，必须 Box::pin 一下
        let upstream = Box::pin(resp.bytes_stream());
        // 🔴 把并发名额的所有权搬进任务体：流式响应会一直产出到 [DONE]，
        // 名额必须活到那一刻才归还。放在外层的话，函数一 return 名额就还了，
        // 并发上限等于没生效。
        tokio::spawn(async move {
            sse_pump(upstream, tx, meta).await;
            drop(lease);
        });
        let body = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let resp = Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", "text/event-stream; charset=utf-8")
            .header("Cache-Control", "no-cache")
            .header("X-Accel-Buffering", "no")
            .body(axum::body::Body::from_stream(body))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        with_degraded_header(resp, &degraded)
    } else {
        let resp = match aggregate(Box::pin(resp.bytes_stream()), &model).await {
            Ok(json) => {
                let usage = json.get("usage").cloned();
                record_usage(&meta, usage.as_ref(), true);
                Json(json).into_response()
            }
            Err(e) => {
                record_usage(&meta, None, false);
                (StatusCode::BAD_GATEWAY, e).into_response()
            }
        };
        with_degraded_header(resp, &degraded)
    }
}

/// 把上游 SSE 聚合为一条非流式 OpenAI 响应。
async fn aggregate<S>(mut stream: S, model: &str) -> Result<Value, String>
where
    S: futures::Stream<Item = Result<bytes::Bytes, reqwest::Error>> + Unpin,
{
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut id = String::new();
    let mut usage: Option<Value> = None;
    let mut finish_reason = "stop".to_string();
    let mut tool_calls = std::collections::BTreeMap::<u64, Value>::new();
    let mut decoder = SseDecoder::default();

    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        for payload in decoder.push(&chunk) {
            if payload.is_empty() || payload.trim() == "[DONE]" {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&payload) else {
                continue;
            };
            if id.is_empty() {
                if let Some(s) = v.get("id").and_then(Value::as_str) {
                    id = s.to_string();
                }
            }
            if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                usage = Some(u.clone());
            }
            let Some(choice) = v.pointer("/choices/0") else {
                continue;
            };
            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                finish_reason = reason.to_string();
            }
            if let Some(delta) = choice.get("delta") {
                if let Some(s) = delta.get("content").and_then(Value::as_str) {
                    content.push_str(s);
                }
                if let Some(s) = delta.get("reasoning_content").and_then(Value::as_str) {
                    reasoning.push_str(s);
                }
                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let index = call.get("index").and_then(Value::as_u64).unwrap_or(0);
                        let entry = tool_calls.entry(index).or_insert_with(|| json!({
                            "id": "", "type": "function", "function": {"name": "", "arguments": ""}
                        }));
                        for key in ["id", "type"] {
                            if let Some(value) = call.get(key).and_then(Value::as_str) {
                                entry[key] = json!(value);
                            }
                        }
                        for key in ["name", "arguments"] {
                            if let Some(fragment) = call.get("function").and_then(|f| f.get(key)).and_then(Value::as_str) {
                                let mut value = entry["function"][key].as_str().unwrap_or("").to_string();
                                value.push_str(fragment);
                                entry["function"][key] = json!(value);
                            }
                        }
                    }
                }
            }
        }
    }

    let mut message = json!({
        "role": "assistant",
        "content": content,
        "reasoning_content": reasoning,
    });
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls.into_values().collect::<Vec<_>>());
    }
    let created = now_ms() / 1000;
    let id = if id.is_empty() { hex_id() } else { id };
    Ok(json!({
        "id": id,
        "object": "chat.completion",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish_reason
        }],
        "usage": usage.unwrap_or_else(|| json!(null))
    }))
}

/// `/status` —— 报告**本入口**的情况：它是哪一版、监听在哪、这一版有哪些号。
async fn proxy_status(State(st): State<AppState>) -> impl IntoResponse {
    let allowed = &st.endpoint.accounts;
    let items: Vec<Value> = load_accounts()
        .into_iter()
        .filter(|a| {
            // 只列属于本入口这一版的号 —— 另一版的号在这个端口上用不了。
            edition_of(a) == st.edition
                && (allowed.is_empty()
                    || a.get("uid")
                        .and_then(Value::as_str)
                        .map(|u| allowed.iter().any(|x| x == u))
                        .unwrap_or(false))
        })
        .map(|a| {
            let uid = a
                .get("uid")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let cooling_ms = st.pool.cooling_for(&uid, st.edition);
            json!({
                "uid": a.get("uid").and_then(Value::as_str),
                "nickname": a.get("nickname").and_then(Value::as_str),
                "needs_relogin": a.get("needs_relogin").and_then(Value::as_bool).unwrap_or(false),
                "expiresAt": a.get("expiresAt").and_then(Value::as_i64),
                // >0 表示该账号正在冷却（如频率超限被暂停），前端显示剩余时间
                "coolingMs": cooling_ms,
            })
        })
        .collect();
    Json(json!({
        "edition": st.edition.key(),
        "editionLabel": st.edition.label(),
        "enabled": st.endpoint.enabled,
        "listen": st.endpoint.listen,
        "hasApiKey": !st.endpoint.api_key.trim().is_empty(),
        "accounts": items
    }))
}

/// 本入口自己的用量统计（**只含本版**，不会把另一版的量混进来）。
async fn usage_stats(State(st): State<AppState>) -> Response {
    Json(load_usage_for(st.edition)).into_response()
}

// ---------------------------------------------------------------- 启动

fn router(st: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/v1/models", get(list_models))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/messages", post(messages_compat))
        .route("/v1/messages/count_tokens", post(messages_count_tokens))
        .route("/status", get(proxy_status))
        .route("/usage-stats", get(usage_stats))
        // 必须在 with_state 之前挂：layer 只对「它之前注册的路由」生效。
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY))
        .with_state(st)
}

/// 启动一个入口（阻塞，直到监听失败或进程退出）。
///
/// 每个入口一条独立线程 + 独立 Tokio 运行时，所以国内版与国际版互不干扰：
/// 一边起不来不会拖累另一边。但**账号池是共享的**（由调用方传入）。
async fn run_endpoint_until(
    edition: Edition,
    endpoint: Endpoint,
    pool: Arc<Pool>,
    cfg: Arc<ProxyConfig>,
    shutdown: tokio::sync::oneshot::Receiver<()>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    let addr: SocketAddr = endpoint
        .listen
        .parse()
        .map_err(|_| format!("监听地址无效: {}", endpoint.listen))?;
    // 这一版一个号都没有就别起了 —— 起来了也只会每次请求都 503。
    if !pool.has_edition(edition) {
        let msg = format!(
            "没有可用的{}账号：账号库为空、都需重新登录，或不在参与名单里",
            edition.label()
        );
        let _ = ready.send(Err(msg.clone()));
        return Err(msg);
    }
    let st = AppState {
        cfg,
        pool,
        edition,
        endpoint: Arc::new(endpoint),
    };
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            let msg = format!("监听 {addr} 失败: {e}");
            let _ = ready.send(Err(msg.clone()));
            return Err(msg);
        }
    };
    println!(
        "[反代] {} 已启动 http://{addr}  (POST /v1/chat/completions)",
        edition.label()
    );
    let _ = ready.send(Ok(()));
    axum::serve(listener, router(st))
        .with_graceful_shutdown(async {
            let _ = shutdown.await;
        })
        .await
        .map_err(|e| e.to_string())
}

/// 阻塞式启动**国内版**入口（留给「只用一次、不接 UI」的调用方）。
///
/// 桌面端请走 [`spawn_from_config`] —— 它会按配置把两个入口都起起来。
pub async fn run_proxy_server(cfg: ProxyConfig) -> Result<(), String> {
    let edition = Edition::Domestic;
    let endpoint = cfg.endpoint(edition).clone();
    let pool = Arc::new(Pool::new(eligible_accounts(&cfg)));
    let (_shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let (ready_tx, _ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    run_endpoint_until(edition, endpoint, pool, Arc::new(cfg), shutdown_rx, ready_tx).await
}

/// 一个账号能不能进反代池。返回 `None` 表示可用，`Some(原因)` 表示不可用。
///
/// 🔴 **加密信封凭据必须排除**：WorkBuddy 5.6+ 会把 token 存成
/// `{$wbEncrypted, envelope}`。这种账号**只能用于切换客户端** —— 要出站就得拿明文
/// token，而信封解不开。放进来只会让反代在运行时返回「API 密钥无效」，
/// 而界面上它看起来是勾选可用状态（`d1c60311` 就踩过这一条）。
fn proxy_ineligible_reason(edition: Edition, a: &Value, allowed: &[String]) -> Option<&'static str> {
    if a.get("needs_relogin").and_then(Value::as_bool) == Some(true) {
        return Some("需要重新登录");
    }
    if edition_of(a) != edition {
        // 🔴 版本不匹配是最容易「勾了却不生效」的一条：勾选框里能看到它，
        // 但 `edition_of` 按 domain/edition 字段把它判到另一档，
        // 于是被静默剔除。国际版入口曾同时勾着两个国内版号（domain
        // `copilot.tencent.com`），实际只有 5 个号在跑，界面却显示 7 个。
        return Some("版本不匹配");
    }
    let Some(uid) = a.get("uid").and_then(Value::as_str) else {
        return Some("缺少 uid");
    };
    if !allowed.is_empty() && !allowed.iter().any(|x| x == uid) {
        return Some("未在本入口勾选");
    }
    if is_envelope(a, "access_token") {
        return Some("凭据加密存储，无法用于反代");
    }
    None
}

/// 按配置挑出参与反代的 uid（两个入口的**并集**，供两者共享的账号池使用）。
///
/// 每个版本的号只由**它自己那个入口**的名单决定 —— 国内版入口勾了谁就是谁，
/// 不会受国际版入口勾选的影响。
fn eligible_accounts(cfg: &ProxyConfig) -> Vec<(String, Edition)> {
    let all = load_accounts();
    let mut out: Vec<(String, Edition)> = Vec::new();
    for edition in Edition::ALL {
        let allowed = &cfg.endpoint(edition).accounts;
        for a in &all {
            if proxy_ineligible_reason(edition, a, allowed).is_some() {
                continue;
            }
            let Some(uid) = a.get("uid").and_then(Value::as_str) else {
                continue;
            };
            out.push((uid.to_string(), edition));
        }
    }
    out
}

/// 某一版入口当前参与反代的账号（按 `accounts.json` 顺序，已剔除需要重登 /
/// 凭据加密 / 未勾选的号）。供「临期积分」扫描复用同一份名单，避免扫到
/// 根本不会进池的账号。
pub fn proxy_accounts_for(edition: Edition) -> Vec<Value> {
    let cfg = load_proxy_config();
    let allowed = &cfg.endpoint(edition).accounts;
    load_accounts()
        .into_iter()
        .filter(|a| proxy_ineligible_reason(edition, a, allowed).is_none())
        .collect()
}

/// 供桌面端调用：读配置，把**已启用**的入口都在后台起起来。
pub fn spawn_from_config() {
    let cfg = load_proxy_config();
    if !cfg.any_enabled() {
        return;
    }
    for (edition, outcome) in apply_config(&cfg) {
        if let Err(msg) = outcome {
            eprintln!("[反代] {} 入口启动失败: {msg}", edition.label());
        }
    }
}

// ---------------------------------------------------------------- 生命周期
//
// 说明：Tauri 的 setup() 与同步 command 都跑在**主线程**，那里没有 Tokio 运行时，
// 直接 `tokio::spawn` 会 panic。所以这里**每个入口自己开一条带独立运行时的线程**，
// 无论从启动流程还是从 command 调用都安全。
//
// 国内版与国际版各占一条，互不干扰；账号池由两者共享。

/// 一个入口的运行态。
struct EndpointRuntime {
    /// 记下来是为了状态查询 / 日志能说出「哪个地址在跑」。
    listen: String,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// 当前运行的共享池句柄（只读暴露模型冻结态给界面；配置重建时同步替换）。
fn active_pools() -> &'static Mutex<HashMap<Edition, Arc<Pool>>> {
    static P: OnceLock<Mutex<HashMap<Edition, Arc<Pool>>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 返回指定版本当前运行中的池（若尚未启动或已停止返回 None）。
pub fn active_pool_for(edition: Edition) -> Option<Arc<Pool>> {
    if !is_running(edition) {
        return None;
    }
    active_pools()
        .lock()
        .ok()
        .and_then(|m| m.get(&edition).cloned())
}

/// 只读查询某账号在该版本下被冻结的模型及剩余毫秒数（内存态，重启即清空）。
/// 只返回尚未到期的模型冷却，不触发任何上游请求。
pub fn frozen_models_for(edition: Edition, uid: &str) -> Vec<(String, i64)> {
    let Some(pool) = active_pool_for(edition) else {
        return Vec::new();
    };
    pool.model_cooldowns_for(uid, edition)
}

fn runtimes() -> &'static Mutex<HashMap<Edition, EndpointRuntime>> {
    static R: OnceLock<Mutex<HashMap<Edition, EndpointRuntime>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 某个入口是否正在监听。
pub fn is_running(edition: Edition) -> bool {
    runtimes()
        .lock()
        .map(|m| m.contains_key(&edition))
        .unwrap_or(false)
}

/// 有没有**任何**入口在监听。
pub fn proxy_running() -> bool {
    runtimes().lock().map(|m| !m.is_empty()).unwrap_or(false)
}

/// 正在监听的入口 → 它的监听地址。界面用它展示「哪几个在跑」。
pub fn running_endpoints() -> Vec<(Edition, String)> {
    let mut v: Vec<(Edition, String)> = runtimes()
        .lock()
        .map(|m| m.iter().map(|(e, r)| (*e, r.listen.clone())).collect())
        .unwrap_or_default();
    v.sort_by_key(|(e, _)| e.key());
    v
}

/// 起一个入口（非阻塞）。
fn start_endpoint(
    edition: Edition,
    endpoint: Endpoint,
    pool: Arc<Pool>,
    cfg: Arc<ProxyConfig>,
) -> Result<(), String> {
    if is_running(edition) {
        return Err(format!("{}入口已经在运行", edition.label()));
    }
    // 先探地址合法性，避免后台线程里默默失败。
    endpoint
        .listen
        .parse::<SocketAddr>()
        .map_err(|_| format!("监听地址无效: {}", endpoint.listen))?;

    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let listen = endpoint.listen.clone();

    let thread = std::thread::Builder::new()
        .name(format!("wb-api-proxy-{}", edition.key()))
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("创建运行时失败: {e}")));
                    return;
                }
            };
            rt.block_on(async move {
                if let Err(e) =
                    run_endpoint_until(edition, endpoint, pool, cfg, shutdown_rx, ready_tx).await
                {
                    eprintln!("[反代] {} 运行结束: {e}", edition.label());
                }
            });
        })
        .map_err(|e| format!("无法启动反代线程: {e}"))?;

    match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => {
            if let Ok(mut m) = runtimes().lock() {
                m.insert(
                    edition,
                    EndpointRuntime {
                        listen,
                        shutdown: Some(shutdown_tx),
                        thread: Some(thread),
                    },
                );
            }
            Ok(())
        }
        Ok(Err(e)) => {
            let _ = shutdown_tx.send(());
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            let _ = shutdown_tx.send(());
            Err("启动超时：10 秒内没有就绪".to_string())
        }
    }
}

/// 停掉全部入口（阻塞到线程退出）。
pub fn stop_proxy_server() {
    if let Ok(mut pools) = active_pools().lock() {
        pools.clear();
    }
    let taken: Vec<(Edition, EndpointRuntime)> = match runtimes().lock() {
        Ok(mut m) => m.drain().collect(),
        Err(_) => return,
    };
    for (edition, mut rt) in taken {
        if let Some(tx) = rt.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(th) = rt.thread.take() {
            let _ = th.join();
        }
        println!("[反代] {} 已停止", edition.label());
    }
}

/// 按配置重建两个入口。返回**每个已启用版本**的启动结果。
///
/// 刻意做成「逐版本返回」而不是一个总的 Result：国际版没账号属于常态，
/// 不该因此让国内版也起不来，更不该让「保存配置」这个动作整体失败。
pub fn apply_config(cfg: &ProxyConfig) -> Vec<(Edition, Result<(), String>)> {
    let cfg = match validated_config(cfg) {
        Ok(cfg) => cfg,
        Err(error) => return vec![(Edition::Domestic, Err(error))],
    };
    proxy_config::locked(|| apply_config_unlocked(&cfg))
}

fn apply_endpoint(cfg: &ProxyConfig, edition: Edition) -> Result<(), String> {
    let mut endpoint = cfg.endpoint(edition).clone();
    endpoint.listen = proxy_config::normalize_listen(&endpoint.listen, default_listen_of(edition))?;
    // Remove only the target runtime. Never drain the other edition's listener.
    let runtime = runtimes().lock().map_err(|e| e.to_string())?.remove(&edition);
    if let Some(mut runtime) = runtime {
        if let Some(tx) = runtime.shutdown.take() { let _ = tx.send(()); }
        if let Some(thread) = runtime.thread.take() { let _ = thread.join(); }
    }
    if !endpoint.enabled {
        if let Ok(mut pools) = active_pools().lock() { pools.remove(&edition); }
        return Ok(());
    }
    let pool = Arc::new(Pool::new(eligible_accounts(cfg)));
    if let Ok(mut pools) = active_pools().lock() { pools.insert(edition, Arc::clone(&pool)); }
    start_endpoint(edition, endpoint, pool, Arc::new(cfg.clone()))
}

fn apply_config_unlocked(cfg: &ProxyConfig) -> Vec<(Edition, Result<(), String>)> {
    stop_proxy_server();
    let pool = Arc::new(Pool::new(eligible_accounts(cfg)));
    if let Ok(mut pools) = active_pools().lock() {
        for edition in Edition::ALL {
            pools.insert(edition, Arc::clone(&pool));
        }
    }
    let cfg = Arc::new(cfg.clone());
    let mut out = Vec::new();
    for edition in Edition::ALL {
        let endpoint = cfg.endpoint(edition).clone();
        if !endpoint.enabled {
            continue; // 未启用 = 不起，也不算失败
        }
        let r = start_endpoint(edition, endpoint, pool.clone(), cfg.clone());
        out.push((edition, r));
    }
    out
}

/// 兼容旧调用名：按当前配置重启。
///
/// 任一入口失败都会汇总进 Err（但**不影响另一个**已经起来的）。
/// 调用方若要逐版本判断，直接用 [`apply_config`]。
pub fn restart_proxy_server() -> Result<(), String> {
    let cfg = load_proxy_config();
    let errs: Vec<String> = apply_config(&cfg)
        .into_iter()
        .filter_map(|(e, r)| r.err().map(|m| format!("{}：{m}", e.label())))
        .collect();
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("；"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_parser_preserves_valid_openai_payloads() {
        let input = br#"{
            "model":"example-chat-model",
            "stream":true,
            "messages":[
                {"role":"user","content":[{"type":"text","text":"hello"}]},
                {"role":"assistant","tool_calls":[{"id":"call-1","type":"function","function":{"name":"lookup","arguments":"{}"}}]},
                {"role":"tool","tool_call_id":"call-1","content":"result"}
            ],
            "max_completion_tokens":1234,
            "response_format":{"type":"json_object"},
            "metadata":{"client":"fixture"}
        }"#;
        let parsed = parse_chat_request(input).expect("valid OpenAI request should parse");
        assert_eq!(parsed, serde_json::from_slice::<Value>(input).unwrap());
    }

    #[test]
    fn chat_parser_rejects_invalid_openai_shapes_with_specific_codes() {
        let fixtures: &[(&[u8], &str)] = &[
            (b"{", "invalid_json"),
            (b"[]", "invalid_request"),
            (b"{}", "missing_messages"),
            (br#"{"messages":"hello"}"#, "invalid_messages"),
            (br#"{"messages":[]}"#, "empty_messages"),
            (br#"{"messages":["not an object"]}"#, "invalid_message"),
            (br#"{"messages":[{"role":4}]}"#, "invalid_message_role"),
            (br#"{"messages":[{"role":"user"}],"model":4}"#, "invalid_model"),
            (br#"{"messages":[{"role":"user"}],"stream":"true"}"#, "invalid_stream"),
        ];

        for (body, expected_code) in fixtures {
            let error = parse_chat_request(body).expect_err("invalid fixture should be rejected");
            assert_eq!(error.code, *expected_code, "fixture: {}", String::from_utf8_lossy(body));
        }
    }

    #[test]
    fn chat_content_type_allows_json_and_rejects_unsupported_media() {
        let mut headers = HeaderMap::new();
        assert!(!is_json_content_type(&headers), "missing content type stays rejected");
        headers.insert(
            "content-type",
            HeaderValue::from_static("Application/JSON; charset=utf-8"),
        );
        assert!(is_json_content_type(&headers));
        headers.insert(
            "content-type",
            HeaderValue::from_static("application/vnd.example+json"),
        );
        assert!(is_json_content_type(&headers));
        headers.insert("content-type", HeaderValue::from_static("text/plain"));
        assert!(!is_json_content_type(&headers));
    }

    #[test]
    fn normalized_provider_error_keeps_message_code_and_exact_original_body() {
        let raw = r#"{"code":11102,"msg":"model not found","displayMsg":{"en":"Model is unavailable"},"requestId":"fixture-id"}"#;
        let response = UpstreamError::parse(raw).normalized(raw);
        assert_eq!(response["error"]["type"], "upstream_error");
        assert_eq!(response["error"]["message"], "model not found");
        assert_eq!(response["error"]["code"], 11102);
        assert_eq!(response["error"]["provider_error"], raw);
    }

    #[test]
    fn normalized_openai_error_keeps_standard_fields_and_raw_body() {
        let raw = r#"{"error":{"message":"bad request","code":"invalid_argument"}}"#;
        let response = UpstreamError::parse(raw).normalized(raw);
        assert_eq!(response["error"]["message"], "bad request");
        assert_eq!(response["error"]["code"], "invalid_argument");
        assert_eq!(response["error"]["provider_error"], raw);
    }

    #[test]
    fn normalized_upstream_error_keeps_the_provider_http_status() {
        let raw = r#"{"code":11102,"msg":"model not found"}"#;
        let response = UpstreamError::parse(raw).response(StatusCode::UNPROCESSABLE_ENTITY, raw);
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[test]
    fn malformed_request_responses_use_openai_status_codes() {
        let bad_json = invalid_chat_request(ChatRequestError {
            message: "Request body must be valid JSON.",
            param: None,
            code: "invalid_json",
        });
        assert_eq!(bad_json.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            unsupported_chat_content_type().status(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
    }

    mod config_loader_regressions {
        use super::*;
        use std::{fs, io, path::{Path, PathBuf}};

        const V1: &str = r#"{"enabled":true,"listen":"127.0.0.1:9999","api_key":"legacy-cn","accounts":["legacy-user"]}"#;
        const V2: &str = r#"{"domestic":{"enabled":true,"api_key":"v2-cn"},"international":{"enabled":true,"api_key":"v2-intl"},"accounts":["shared-user"]}"#;
        const V3: &str = r#"{
            "domestic":{"enabled":true,"listen":"127.0.0.1:8863","api_key":"keep-cn","api_keys":[],"accounts":["cn-user"],"extra_models":[],"aliases":{},"min_credits":0.0,"expiry_priority":{"enabled":false,"deadline":""}},
            "international":{"enabled":true,"listen":"127.0.0.1:8864","api_key":"keep-intl","api_keys":[{"key":"extra-intl","note":"fixture","models":["model-*"]}],"accounts":["intl-user"],"extra_models":["model-extra"],"aliases":{"alias":"model-extra"},"min_credits":12.5,"expiry_priority":{"enabled":false,"deadline":""}},
            "upstream_proxy":"http://127.0.0.1:7897"
        }"#;

        struct Fixture {
            dir: PathBuf,
            path: PathBuf,
        }

        impl Fixture {
            fn new(contents: Option<&[u8]>) -> Self {
                let dir = std::env::temp_dir().join(format!(
                    "wb-proxy-loader-test-{}-{}", std::process::id(), uuid::Uuid::new_v4()
                ));
                fs::create_dir(&dir).unwrap();
                let path = dir.join("proxy.json");
                if let Some(contents) = contents { fs::write(&path, contents).unwrap(); }
                Self { dir, path }
            }

            fn applied(&self) -> PathBuf { self.dir.join("applied") }

            fn patch(
                &self,
                edition: Edition,
                upstream: Option<Option<String>>,
                read: impl FnOnce(&Path) -> io::Result<String>,
            ) -> Result<(), String> {
                save_proxy_edition_config_at(
                    &self.path,
                    edition,
                    Endpoint {
                        enabled: true,
                        listen: " 127.0.0.1:8873 ".to_string(),
                        api_key: "patched-key".to_string(),
                        accounts: vec!["patched-user".to_string()],
                        ..Endpoint::default()
                    },
                    upstream,
                    read,
                    |cfg| {
                        let persisted: Value = serde_json::from_slice(&fs::read(&self.path).unwrap()).unwrap();
                        assert_eq!(persisted, serde_json::to_value(cfg).unwrap(), "persist before apply");
                        // Replace only the external runtime boundary: never open a listener or read accounts.
                        fs::write(self.applied(), edition.key()).unwrap();
                    },
                )
            }

            fn assert_rejected(&self, original: &[u8], result: Result<(), String>) {
                let after = fs::read(&self.path).unwrap();
                let applied = self.applied().exists();
                assert!(result.is_err(), "loader must abort the patch; bytes_unchanged={}, applied={applied}", after == original);
                assert_eq!(after, original, "a loader failure must not overwrite either edition or shared upstream");
                assert!(!applied, "a loader failure must not reach apply");
            }
        }

        impl Drop for Fixture {
            fn drop(&mut self) { let _ = fs::remove_dir_all(&self.dir); }
        }

        #[test]
        fn invalid_json_blocks_patch_without_writing_or_applying() {
            let original = &V3.as_bytes()[..V3.len() - 1];
            let fixture = Fixture::new(Some(original));
            let result = fixture.patch(Edition::Domestic, None, |path| fs::read_to_string(path));
            fixture.assert_rejected(original, result);
        }

        #[test]
        fn wrong_schema_cannot_overwrite_the_other_edition_or_shared_upstream() {
            let original = V3.replacen("\"enabled\":true", "\"enabled\":\"not-a-bool\"", 1);
            let fixture = Fixture::new(Some(original.as_bytes()));
            let result = fixture.patch(Edition::Domestic, None, |path| fs::read_to_string(path));
            fixture.assert_rejected(original.as_bytes(), result);
        }

        #[test]
        fn unrecognized_documents_are_not_default_first_run_configs() {
            for original in ["null", "[]", "{}", r#"{"unrelated":true}"#] {
                let fixture = Fixture::new(Some(original.as_bytes()));
                let result = fixture.patch(Edition::Domestic, None, |path| fs::read_to_string(path));
                fixture.assert_rejected(original.as_bytes(), result);
            }
        }

        #[test]
        fn invalid_legacy_and_v2_migrations_cannot_write_or_apply() {
            for original in [
                r#"{"enabled":true,"accounts":"not-an-array"}"#,
                r#"{"domestic":{"enabled":true},"international":{"enabled":"bad","api_key":"keep-intl"},"accounts":["shared-user"]}"#,
            ] {
                let fixture = Fixture::new(Some(original.as_bytes()));
                let result = fixture.patch(Edition::Domestic, None, |path| fs::read_to_string(path));
                fixture.assert_rejected(original.as_bytes(), result);
            }
        }

        #[test]
        fn read_errors_are_not_first_run_not_found() {
            for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::Other] {
                let fixture = Fixture::new(Some(V3.as_bytes()));
                let result = fixture.patch(Edition::Domestic, None, |path| {
                    assert_eq!(path, fixture.path.as_path());
                    Err(io::Error::new(kind, "simulated config read failure"))
                });
                fixture.assert_rejected(V3.as_bytes(), result);
            }
        }

        #[test]
        fn invalid_utf8_is_a_read_error_not_an_empty_config() {
            let original = b"\xff\xfe";
            let fixture = Fixture::new(Some(original));
            let result = fixture.patch(Edition::Domestic, None, |path| fs::read_to_string(path));
            fixture.assert_rejected(original, result);
        }

        #[test]
        fn not_found_creates_and_persists_before_applying() {
            let fixture = Fixture::new(None);
            fixture.patch(Edition::Domestic, None, |path| fs::read_to_string(path)).unwrap();
            let saved: Value = serde_json::from_slice(&fs::read(&fixture.path).unwrap()).unwrap();
            assert_eq!(saved["domestic"]["listen"], "127.0.0.1:8873");
            assert_eq!(saved["domestic"]["api_key"], "patched-key");
            assert_eq!(saved["domestic"]["accounts"], json!(["patched-user"]));
            assert_eq!(saved["international"]["enabled"], false);
            assert_eq!(saved["international"]["listen"], "127.0.0.1:7864");
            assert_eq!(saved["international"]["accounts"], json!([]));
            assert!(saved.get("upstream_proxy").is_none());
            assert_eq!(fs::read_to_string(fixture.applied()).unwrap(), "domestic");
        }

        #[test]
        fn legacy_v2_and_v3_fixtures_load_and_migrate_on_real_paths() {
            for (text, cn_key, intl_key, cn_users, intl_users) in [
                (V1, "legacy-cn", "", json!(["legacy-user"]), json!([])),
                (V2, "v2-cn", "v2-intl", json!(["shared-user"]), json!(["shared-user"])),
                (V3, "keep-cn", "keep-intl", json!(["cn-user"]), json!(["intl-user"])),
            ] {
                let fixture = Fixture::new(Some(text.as_bytes()));
                let cfg = proxy_config::locked(|| load_proxy_config_unlocked(
                    &fixture.path, false, |path| fs::read_to_string(path)
                )).unwrap();
                assert_eq!(cfg.domestic.api_key, cn_key);
                assert_eq!(cfg.international.api_key, intl_key);
                assert_eq!(serde_json::to_value(&cfg.domestic.accounts).unwrap(), cn_users);
                assert_eq!(serde_json::to_value(&cfg.international.accounts).unwrap(), intl_users);
                assert_eq!(fs::read(&fixture.path).unwrap(), text.as_bytes(), "transaction read must not migrate on disk");
                proxy_config::locked(|| load_proxy_config_unlocked(
                    &fixture.path, true, |path| fs::read_to_string(path)
                )).unwrap();
                let migrated_bytes = fs::read(&fixture.path).unwrap();
                let migrated: Value = serde_json::from_slice(&migrated_bytes).unwrap();
                assert!(migrated.get("accounts").is_none());
                assert_eq!(migrated["domestic"]["accounts"], cn_users);
                assert_eq!(migrated["international"]["accounts"], intl_users);
                proxy_config::locked(|| load_proxy_config_unlocked(
                    &fixture.path, true, |path| fs::read_to_string(path)
                )).unwrap();
                assert_eq!(fs::read(&fixture.path).unwrap(), migrated_bytes, "migration must be idempotent");
                if text == V3 {
                    assert_eq!(migrated["upstream_proxy"], "http://127.0.0.1:7897");
                    assert_eq!(migrated_bytes, text.as_bytes(), "v3 needs no migration write");
                }
            }
        }

        #[test]
        fn successful_patch_preserves_other_edition_and_omitted_upstream() {
            let original: Value = serde_json::from_str(V3).unwrap();
            for edition in Edition::ALL {
                let fixture = Fixture::new(Some(V3.as_bytes()));
                fixture.patch(edition, None, |path| fs::read_to_string(path)).unwrap();
                let saved: Value = serde_json::from_slice(&fs::read(&fixture.path).unwrap()).unwrap();
                let other = if edition == Edition::Domestic { "international" } else { "domestic" };
                assert_eq!(saved[other], original[other]);
                assert_eq!(saved["upstream_proxy"], "http://127.0.0.1:7897");
                assert_eq!(saved[edition.key()]["api_key"], "patched-key");
                assert_eq!(fs::read_to_string(fixture.applied()).unwrap(), edition.key());
            }
        }

        #[test]
        fn explicit_shared_proxy_patch_still_supports_set_and_clear() {
            let original: Value = serde_json::from_str(V3).unwrap();
            for upstream in [None, Some("http://127.0.0.1:7898".to_string())] {
                let fixture = Fixture::new(Some(V3.as_bytes()));
                fixture.patch(Edition::Domestic, Some(upstream.clone()), |path| fs::read_to_string(path)).unwrap();
                let saved: Value = serde_json::from_slice(&fs::read(&fixture.path).unwrap()).unwrap();
                assert_eq!(saved["international"], original["international"]);
                assert_eq!(saved.get("upstream_proxy").and_then(Value::as_str), upstream.as_deref());
            }
        }

        #[test]
        fn full_save_remains_an_explicit_replacement_of_a_corrupt_base() {
            let fixture = Fixture::new(Some(b"invalid old JSON"));
            let cfg: ProxyConfig = serde_json::from_str(V3).unwrap();
            save_proxy_config_at(&fixture.path, &cfg, |saved| {
                let persisted: Value = serde_json::from_slice(&fs::read(&fixture.path).unwrap()).unwrap();
                assert_eq!(persisted, serde_json::to_value(saved).unwrap());
                fs::write(fixture.applied(), "full").unwrap();
            }).unwrap();
            let saved: Value = serde_json::from_slice(&fs::read(&fixture.path).unwrap()).unwrap();
            assert_eq!(saved, serde_json::from_str::<Value>(V3).unwrap());
            assert_eq!(fs::read_to_string(fixture.applied()).unwrap(), "full");
        }

        #[test]
        fn migration_write_errors_are_returned_instead_of_accepted() {
            let fixture = Fixture::new(Some(V1.as_bytes()));
            let blocked_destination = fixture.dir.join("directory-not-a-config-file");
            fs::create_dir(&blocked_destination).unwrap();
            let sentinel = blocked_destination.join("keep");
            fs::write(&sentinel, "unchanged").unwrap();
            // Real serde migration and real failed filesystem write; inject only the read boundary.
            let result = proxy_config::locked(|| load_proxy_config_unlocked(
                &blocked_destination, true, |path| {
                    assert_eq!(path, blocked_destination.as_path());
                    fs::read_to_string(&fixture.path)
                },
            ));
            assert!(result.is_err(), "a failed migration write must be reported to the caller");
            assert_eq!(fs::read(&fixture.path).unwrap(), V1.as_bytes());
            assert_eq!(fs::read_to_string(sentinel).unwrap(), "unchanged");
            assert!(!fixture.applied().exists());
        }
    }

    /// 60004 的双层转义 JSON 必须能解析出重置时刻 —— 这是「按重置时间
    /// 暂停账号」而不是「120 秒后回池再 429」的依据。
    #[test]
    fn parses_rate_limit_reset_from_nested_json() {
        let body = r#"{"message":"{\"code\":60004,\"msg\":\"您的使用量已超出频率限制，将在 2026-10-17 11:46:56 UTC+8 重置，您也可以切换其他模型继续使用。\",\"requestId\":\"00000000000000463270d2d3db8ba1\"}","type":"upstream_error"}"#;
        let until = rate_limit_reset_ms(body).expect("60004 应解析出重置时刻");
        let expected = chrono::FixedOffset::east_opt(8 * 3600)
            .unwrap()
            .from_local_datetime(
                &chrono::NaiveDateTime::parse_from_str(
                    "2026-10-17 11:46:56",
                    "%Y-%m-%d %H:%M:%S",
                )
                .unwrap(),
            )
            .unwrap()
            .timestamp_millis();
        assert_eq!(until, expected);
    }

    /// 非频率超限的上游体不得误判 —— 否则普通 4xx 会被错误地长时间冷却。
    #[test]
    fn non_rate_limit_body_returns_none() {
        assert!(rate_limit_reset_ms(r#"{"message":"{\"code\":11128}"}"#).is_none());
        assert!(rate_limit_reset_ms("plain text").is_none());
        assert!(rate_limit_reset_ms("").is_none());
        // 有 60004 关键字但没有任何时间串的残缺体也要兜住。
        assert!(rate_limit_reset_ms(r#"{"message":"{\"code\":60004,\"msg\":\"?\"}"}"#).is_none());
    }

    /// 🔴 中文被转义成 `\uXXXX` 时（上游实际就是这么发的），解析仍必须成功。
    /// v1.6.15 用中文关键词 `频率限制` 定位，在转义体上必然失败 ⇒ 原始 JSON 透传给客户端。
    #[test]
    fn parses_reset_time_even_when_chinese_is_escaped() {
        let body = r#"{"code":60004,"msg":"\u60a8\u7684\u4f7f\u7528\u91cf\u5df2\u8d85\u51fa\u9891\u7387\u9650\u5236\uff0c\u5c06\u5728 2026-10-17 11:46:56 UTC+8 \u91cd\u7f6e"}"#;
        let until = rate_limit_reset_ms(body).expect("转义体也必须能解析出重置时刻");
        let expected = FixedOffset::east_opt(8 * 3600)
            .unwrap()
            .from_local_datetime(
                &NaiveDateTime::parse_from_str("2026-10-17 11:46:56", "%Y-%m-%d %H:%M:%S")
                    .unwrap(),
            )
            .unwrap()
            .timestamp_millis();
        assert_eq!(until, expected);
    }

    /// 时间串扫描本身要稳：残破日期不算，正常日期能取到。
    #[test]
    fn find_reset_datetime_validates_shape() {
        assert!(find_reset_datetime("no time here").is_none());
        assert!(find_reset_datetime("2026-13-40 99:99:99").is_none());
        assert!(find_reset_datetime("重置时间 2026-10-17 11:46:56 UTC+8").is_some());
    }

    /// system prompt 末尾的环境注入块会被摘掉——上游的渠道校验（11128）正是靠
    /// 识别这段判定「非官方客户端」。见 `strip_env_injection`。
    #[test]
    fn strips_git_env_injection_from_system_prompt() {
        let raw = "You are ZCode.\n\n# Rules\nBe brief.\n\n\
                   gitStatus: clean\n\nCurrent branch: main\n\nGit user: someone\n";
        let cleaned = strip_env_injection(raw).expect("应当能摘出环境块");
        assert_eq!(cleaned, "You are ZCode.\n\n# Rules\nBe brief.");
        assert!(!cleaned.contains("gitStatus:"), "gitStatus 块必须整块消失");
        assert!(!cleaned.contains("Git user:"), "紧跟其后的环境行要一起摘掉");
    }

    /// 没有环境块时原样放行；整条都是环境块时也不动（不能把 system 清空）。
    #[test]
    fn env_strip_is_noop_when_nothing_to_strip() {
        assert!(strip_env_injection("You are WorkBuddy. Be helpful.").is_none());
        assert!(
            strip_env_injection("gitStatus: clean").is_none(),
            "全是要摘的内容就干脆别动，免得 system 变空"
        );
    }

    /// 旧格式（两版混在一起）迁移后必须**按版本分开**：
    /// byAccount / recent 按 uid 精确归位，每档 total 由该档 byAccount 求和。
    #[test]
    fn legacy_usage_splits_by_edition() {
        let mut ed_of = HashMap::new();
        ed_of.insert("u-cn".to_string(), Edition::Domestic);
        ed_of.insert("u-ai".to_string(), Edition::International);

        let legacy = json!({
            "updatedAt": 111,
            // 旧字段（混合），迁移时应被丢弃/不用
            "total": {"requests": 999, "errors": 9, "promptTokens": 9, "completionTokens": 9, "credit": 9.0},
            "byAccount": {
                "u-cn": {"nickname": "国内号", "requests": 3, "errors": 1,
                         "promptTokens": 100, "completionTokens": 10, "credit": 1.5},
                "u-ai": {"nickname": "国际号", "requests": 7, "errors": 2,
                         "promptTokens": 200, "completionTokens": 20, "credit": 2.5},
            },
            "byModel": {"m": {"requests": 10}},
            "recent": [
                {"ts": 2, "uid": "u-ai", "model": "m", "ok": true},
                {"ts": 1, "uid": "u-cn", "model": "m", "ok": false},
            ],
        });

        let out = migrate_legacy_usage_with(legacy, &ed_of);
        assert_eq!(out["updatedAt"], 111);

        let cn = &out["byEdition"]["domestic"];
        let ai = &out["byEdition"]["international"];

        // byAccount 精确归位
        assert_eq!(cn["byAccount"]["u-cn"]["requests"], 3);
        assert!(cn["byAccount"].get("u-ai").is_none(), "国际号不能落到国内档");
        assert_eq!(ai["byAccount"]["u-ai"]["requests"], 7);

        // total 由各自 byAccount 求和，而不是照抄旧的混合 total
        assert_eq!(cn["total"]["requests"], 3);
        assert_eq!(cn["total"]["promptTokens"], 100);
        assert_eq!(cn["total"]["credit"], 1.5);
        assert_eq!(ai["total"]["requests"], 7);
        assert_eq!(ai["total"]["promptTokens"], 200);
        assert_eq!(ai["total"]["credit"], 2.5);

        // recent 按 uid 拆开
        assert_eq!(cn["recent"].as_array().unwrap().len(), 1);
        assert_eq!(cn["recent"][0]["uid"], "u-cn");
        assert_eq!(ai["recent"].as_array().unwrap().len(), 1);
        assert_eq!(ai["recent"][0]["uid"], "u-ai");

        // 拆不开的 byModel 不保留（纯展示项）
        assert!(cn["byModel"].as_object().unwrap().is_empty());
        assert!(ai["byModel"].as_object().unwrap().is_empty());
    }

    /// 统计文件被手改坏（顶层非对象 / byEdition 非对象）时，记录链不能 panic。
    #[test]
    fn malformed_usage_document_is_normalized_before_mutation() {
        let doc = normalize_usage_doc(json!({"byEdition": 5, "updatedAt": 7}));
        assert!(doc["byEdition"].is_object(), "byEdition 必须被修正成对象");
        assert_eq!(doc["updatedAt"], 7);

        let non_object = normalize_usage_doc(json!([1, 2]));
        assert!(non_object["byEdition"].is_object());

        let ok = normalize_usage_doc(json!({"byEdition": {"domestic": {"total": {}}}}));
        assert!(ok["byEdition"]["domestic"]["total"].is_object());
    }

    /// 已经是新格式时迁移必须是空操作（幂等），且不误判损坏文件。
    #[test]
    fn usage_migration_is_idempotent_and_safe() {
        let mut ed_of = HashMap::new();
        ed_of.insert("u-cn".to_string(), Edition::Domestic);

        let already = json!({
            "updatedAt": 5,
            "byEdition": {
                "domestic": {"total": {"requests": 1}, "byAccount": {}, "byModel": {}, "recent": []},
                "international": {"total": {"requests": 2}, "byAccount": {}, "byModel": {}, "recent": []},
            },
        });
        let out = migrate_legacy_usage_with(already, &ed_of);
        assert_eq!(out["byEdition"]["international"]["total"]["requests"], 2);

        // 空文件 / 损坏文件 → 空结构，不 panic
        let empty = migrate_legacy_usage_with(json!({}), &ed_of);
        assert_eq!(empty["byEdition"]["domestic"]["total"]["requests"], 0);
    }

    #[test]
    fn channel_refusal_is_not_retried_or_routed_to_another_account() {
        let refusal = r#"{"code":11128,"msg":"Illegal API invocation from an unapproved channel"}"#;
        assert!(UpstreamError::parse(refusal).is_channel_block());
        assert!(!should_retry_account_error(
            StatusCode::TOO_MANY_REQUESTS,
            false,
            true,
            0,
        ));
        assert!(!should_retry_account_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            false,
            true,
            0,
        ));
        assert!(!should_retry_account_error(
            StatusCode::TOO_MANY_REQUESTS,
            true,
            false,
            0,
        ));
        assert!(should_retry_account_error(
            StatusCode::TOO_MANY_REQUESTS,
            false,
            false,
            0,
        ));
    }

    #[test]
    fn retry_policy_false_disables_automatic_retries() {
        assert!(upstream_retry_disabled(&json!({"retry_policy": {"retry": false}})));
        assert!(!upstream_retry_disabled(&json!({"retry_policy": {"retry": true}})));
        assert!(!upstream_retry_disabled(&json!({"retry_policy": {"retry": "false"}})));
        assert!(!upstream_retry_disabled(&json!({"model": "m"})));
        let wrapped = UpstreamError::parse(r#"{"error":{"code":"11133","retry_policy":{"retry":false}}}"#);
        assert!(wrapped.retry_disabled);
        assert!(!should_retry_account_error(StatusCode::BAD_GATEWAY, wrapped.retry_disabled, false, 0));
    }

    #[test]
    fn channel_refusal_error_does_not_recommend_bypassing_upstream_policy() {
        let message = channel_block_error_message("国内版", 400, true);
        assert!(message.contains("retry_policy.retry=false"));
        assert!(message.contains("不会触发换号或账号冷却"));
        assert!(!message.contains("includeHarnessIdentity"));
        assert!(!message.contains("DEBUG_DUMP"));
    }

    /// 业务码必须锚在 `"code":` 上：`requestId` 可能包含类似 11128 的子串。
    #[test]
    fn upstream_code_must_be_anchored_not_substring() {
        // requestId 里含 11128，但真实业务码是 11133 → 不是渠道校验
        let sneaky = r#"{"code":11133,"msg":"x","requestId":"111280000000000000046302613c7e69"}"#;
        let error = UpstreamError::parse(sneaky);
        assert_eq!(error.number(), Some(11133));
        assert!(!error.is_channel_block(), "不能因为 requestId 里有 11128 就误判");
        for body in [r#"{"code": 11133}"#, r#"{"code":11133}"#, r#"{"code":"11133"}"#] {
            assert_eq!(UpstreamError::parse(body).number(), Some(11133));
        }
        assert_eq!(UpstreamError::parse(r#"{"msg":"11133"}"#).number(), None);
        assert!(!UpstreamError::parse(r#"{"message":"{\"requestId\":\"11128\"}"}"#).policy_denied());
    }

    #[test]
    fn transient_model_errors_are_recognized() {
        let real = r#"{"code":11133,"msg":"the request parameters were rejected by the model provider","extError":{"code":"1210"}}"#;
        assert_eq!(UpstreamError::parse(real).transient_code(), Some(11133));
        assert_eq!(UpstreamError::parse(r#"{"code":11134}"#).transient_code(), Some(11134));
        assert_eq!(UpstreamError::parse(r#"{"code":14003}"#).transient_code(), Some(14003));
        for body in [
            r#"{"code":11128,"msg":"request illegal"}"#,
            r#"{"code":60004,"msg":"频率限制"}"#,
            r#"{"code":11102}"#,
            r#"{"code":11133,"msg":"Unapproved channel"}"#,
        ] {
            assert_eq!(UpstreamError::parse(body).transient_code(), None);
        }
    }

    /// 🔴🔴 出站头必须同时带齐三个会话 ID。
    ///
    /// 国际版渠道校验只查**存在性**：缺 `X-Conversation-ID` 时，同一个号、同一套
    /// 其余头、同一个 payload 会被稳定判成 `11128 request illegal`；
    /// 补上它立刻 200（2026-10-26 实测，见 chat_headers 里的对照表）。
    ///
    /// 这条测试就是为了防止将来「精简头族」时又把它删掉 —— 这个缺失曾让
    /// 国际版整整 9 天全线不可用，而且现场表现极易被误读成「上游封号」。
    #[test]
    fn chat_headers_carry_all_three_conversation_ids() {
        let acc = json!({
            "access_token": "t",
            "uid": "u",
            "domain": "www.workbuddy.ai",
            "edition": "international"
        });
        let h = chat_headers(&acc, None, None);
        for key in [
            "X-Conversation-ID",
            "X-Conversation-Request-ID",
            "X-Conversation-Message-ID",
        ] {
            let v = h.get(key).unwrap_or_else(|| panic!("{key} 必须存在"));
            assert!(!v.is_empty(), "{key} 不能为空");
        }
        // 会话键与消息键语义不同，不该是同一个值
        assert_ne!(
            h["X-Conversation-Request-ID"], h["X-Conversation-Message-ID"],
            "会话请求 ID 与消息 ID 不应相同"
        );
    }

    /// 🔴 国内版 chat 必须对齐 5.13.2 桌面端 agent-harness 的完整头族。
    ///
    /// 这组断言直接对应 `buildConversationHeaders()` + `runIdentityHeaders()`
    /// + `injectOtelSpanHeaders()`：会话 ID 三件套、Agent 五件套、IDE 三件套、
    /// trace 五件套、`X-Userinfo`、`X-Private-Data` 一个都不能少。
    /// issue #11 的复测证明「只发 8 个最小头」并不能避免吊销。
    #[test]
    fn domestic_chat_headers_match_official_desktop_shape() {
        let acc = json!({
            "access_token": "t",
            "uid": "u",
            "domain": "www.codebuddy.cn",
            "enterpriseId": "e",
        });
        let h = chat_headers(&acc, None, None);
        assert_eq!(h["X-Product"], "SaaS");
        assert_eq!(h["X-Domain"], CN_CHAT_DOMAIN);
        assert_eq!(h["Accept"], "text/event-stream");
        let version = super::desktop_version();
        assert_eq!(
            h["User-Agent"],
            format!("WorkBuddy/{version} WorkBuddy/{version} CLI/2.185.0")
        );
        assert_eq!(h["X-IDE-Type"], "WorkBuddy");
        assert_eq!(h["X-IDE-Name"], "WorkBuddy");
        assert_eq!(h["X-IDE-Version"], version);
        assert_eq!(h["X-User-Id"], "u");
        assert_eq!(h["Authorization"], "Bearer t");
        assert_eq!(h["X-Private-Data"], "true");
        assert_eq!(h["X-Agent-Intent"], "craft");
        assert_eq!(h["X-Agent-Type"], "main");
        assert_eq!(h["X-Agent-Runtime"], "local-agent");
        assert_eq!(h["X-Agent-Core"], "agent-cli");
        assert_eq!(h["X-Agent-Purpose"], "conversation");
        for key in [
            "X-Conversation-ID",
            "X-Conversation-Request-ID",
            "X-Conversation-Message-ID",
            "X-Request-ID",
            "X-Root-Request-ID",
            "traceparent",
            "b3",
            "X-B3-TraceId",
            "X-B3-SpanId",
            "X-B3-Sampled",
            "X-Trace-ID",
            "X-Userinfo",
        ] {
            assert!(
                h.get(key).map(|v| !v.is_empty()).unwrap_or(false),
                "{key} 必须存在且非空"
            );
        }
        assert_eq!(h["X-B3-Sampled"], "1");
        assert!(h["traceparent"].starts_with("00-"));
        assert!(h["traceparent"].ends_with("-01"));
        assert!(
            !h.contains_key("X-Device-Token"),
            "没有令牌时不应伪造 X-Device-Token"
        );
        assert_eq!(
            h["X-Device-Token-Error"], "TURING_UNAVAILABLE",
            "取不到令牌时应按官方降级发错误码"
        );
        for forbidden in [
            "Origin",
            "Referer",
            "X-Requested-With",
            "X-CodeBuddy-Request",
            "X-Enterprise-Id",
            "X-No-Enterprise-Id",
            "X-Machine-ID",
        ] {
            assert!(
                !h.contains_key(forbidden),
                "国内版 chat 不应发送该头：{forbidden}"
            );
        }
    }

    /// 同一会话（session_key）必须复用同一个 X-Conversation-ID，只有消息 ID
    /// 逐请求变化 —— 官方是「一个会话一串请求」，不是每轮新开会话。
    #[test]
    fn domestic_chat_headers_keep_conversation_id_stable_per_session() {
        let acc = json!({"access_token": "t", "uid": "u"});
        let a = chat_headers(&acc, None, Some("session-a"));
        let b = chat_headers(&acc, None, Some("session-a"));
        let c = chat_headers(&acc, None, Some("session-b"));
        assert_eq!(a["X-Conversation-ID"], b["X-Conversation-ID"]);
        assert_ne!(a["X-Conversation-ID"], c["X-Conversation-ID"]);
        assert_ne!(a["X-Request-ID"], b["X-Request-ID"]);
    }

    #[test]
    fn domestic_chat_headers_attach_device_token_when_available() {
        let acc = json!({"access_token": "t", "uid": "u"});
        let h = chat_headers(&acc, Some("v3:test-token"), None);
        assert_eq!(h["X-Device-Token"], "v3:test-token");
        // 空白令牌视为没有令牌，不能把空头发给上游。
        let h = chat_headers(&acc, Some("   "), None);
        assert!(!h.contains_key("X-Device-Token"));
        assert_eq!(h["X-Device-Token-Error"], "TURING_UNAVAILABLE");
    }

    /// 国内版 chat host 必须是官方桌面端的 `www.workbuddy.cn`；
    /// 账号接口（OAuth / refresh）仍留在 `www.codebuddy.cn`，两者不能混。
    #[test]
    fn chat_url_routes_domestic_to_official_desktop_host() {
        let cn = json!({"edition": "domestic", "access_token": "t"});
        assert_eq!(
            chat_url(&cn),
            "https://www.workbuddy.cn/v2/chat/completions"
        );
        let intl = json!({"edition": "international", "access_token": "t"});
        assert_eq!(
            chat_url(&intl),
            "https://www.workbuddy.ai/v2/chat/completions"
        );
    }

    /// 只读模型清单仍打 `www.codebuddy.cn`，`X-Domain` 必须跟 host 一致；
    /// 不能把 chat 的 `www.workbuddy.cn` 带过去。
    #[test]
    fn model_list_headers_keep_domain_consistent_with_host() {
        let acc = json!({
            "access_token": "t",
            "uid": "u",
            "domain": "www.workbuddy.cn",
        });
        let h = model_list_headers(&acc);
        assert_eq!(h["X-Domain"], "www.codebuddy.cn");
        assert_eq!(h["X-Product"], "SaaS");
        assert_eq!(h["Accept"], "application/json");
        assert!(!h.contains_key("X-IDE-Type"));
    }

    /// 边缘网关 HTML 401 必须与业务 JSON 401 分开识别。
    #[test]
    fn edge_gateway_html_401_is_recognized() {
        let html = "<html><head><title>401 Authorization Required</title></head>\
                    <body><center><h1>401 Authorization Required</h1></center>\
                    <hr><center>openresty</center>\
                    <p><em>Powered by APISIX</em></p></body></html>";
        assert!(is_edge_gateway_html_401(StatusCode::UNAUTHORIZED, html));
        assert!(
            !is_edge_gateway_html_401(
                StatusCode::UNAUTHORIZED,
                r#"{"code":401,"msg":"token expired"}"#
            ),
            "业务 JSON 401 不能被当成边缘页"
        );
        assert!(
            !is_edge_gateway_html_401(StatusCode::FORBIDDEN, html),
            "非 401 不能命中"
        );
    }

    // 这两种拒绝可能使用相同的 message，必须以业务码为准。
    #[test]
    fn restricted_11140_is_distinguished_from_channel_11128() {
        let restricted = UpstreamError::parse(r#"{"code":11140,"msg":"request illegal"}"#);
        let channel = UpstreamError::parse(r#"{"code":11128,"msg":"request illegal"}"#);
        assert_eq!(restricted.number(), Some(11140));
        assert!(restricted.policy_denied());
        assert!(!restricted.is_channel_block());
        assert!(restricted.transient_code().is_none());
        assert!(channel.is_channel_block());
        for body in [r#"{"code":11133}"#, r#"{"code":401,"msg":"unauthorized"}"#, ""] {
            assert!(!UpstreamError::parse(body).policy_denied());
        }
    }

    /// 风控冷却必须**递增**且封顶，成功出字后清零重来。
    ///
    /// 为什么这条值得测：固定 3 小时的做法已被实测证伪（等 2 天不恢复），
    /// 若有人把它改回定值，或者递增算错（比如永远 3h），都会让受限账号被反复白撞。
    #[test]
    fn restricted_cooldown_escalates_then_caps() {
        let pool = Pool::new(vec![("u1".to_string(), Edition::International)]);
        let h = |d: Duration| d.as_secs() / 3600;

        assert_eq!(h(pool.mark_restricted("u1", Edition::International)), 3, "第 1 次 3 小时");
        assert_eq!(h(pool.mark_restricted("u1", Edition::International)), 6, "第 2 次 6 小时");
        assert_eq!(h(pool.mark_restricted("u1", Edition::International)), 12, "第 3 次 12 小时");
        assert_eq!(h(pool.mark_restricted("u1", Edition::International)), 24, "第 4 次 24 小时");
        assert_eq!(h(pool.mark_restricted("u1", Edition::International)), 24, "第 5 次仍是 24 小时（封顶）");

        // 受限期间不选它
        assert!(pool.next_uid_of(Some(Edition::International), None).is_none());

        // 恢复后清零：再被限从头（3 小时）开始
        pool.clear_restrict("u1", Edition::International);
        assert_eq!(
            pool.next_uid_of(Some(Edition::International), None).as_deref(),
            Some("u1"),
            "清零后应重新可选"
        );
        assert_eq!(h(pool.mark_restricted("u1", Edition::International)), 3, "清零后回到最短档");
    }

    /// 申诉要 Trace ID：上游的 `requestId` 就是它，必须能从失败体里抠出来。
    #[test]
    fn extracts_upstream_trace_id_for_appeal() {
        let real = r#"{"code":11140,"msg":"request illegal","requestId":"9d5bc5fd-3e04-4752-8e13-a8d4cf28767e","displayMsg":{"en":"..."}}"#;
        assert_eq!(
            UpstreamError::parse(real).request_id.as_deref(),
            Some("9d5bc5fd-3e04-4752-8e13-a8d4cf28767e"),
            "必须原样取出 requestId（Trace ID）"
        );
        // 没有该字段 / 空体 → None，不能 panic
        assert_eq!(UpstreamError::parse(r#"{"code":11128}"#).request_id, None);
        assert_eq!(UpstreamError::parse("").request_id, None);
        // 值为空串也不算有效
        assert_eq!(UpstreamError::parse(r#"{"requestId":""}"#).request_id, None);
    }

    /// 国内版渠道指纹必须**主动**清洗，且边界严格对齐上游实测判据。
    ///
    /// 上游（2026-10-28 起）扫的是 `system` / `developer` / `assistant` 与工具描述；
    /// `user` / `tool` 里的同名词**不触发**，所以一个字都不能动 —— 改了就是篡改用户内容。
    #[test]
    fn domestic_neutralizes_fingerprints_but_leaves_user_content_alone() {
        let incoming = json!({
            "model": "m",
            "messages": [
                {"role": "system", "content": "Context mentions DeepSeek Harness. Mention @ here."},
                {"role": "user", "content": "请解释 @ 的用法"},
                {"role": "assistant", "content": "按 DeepSeek Harness 文档"},
                {"role": "tool", "content": "result mentions DeepSeek Harness"}
            ],
            "tools": [{
                "type": "function",
                "function": {"name": "f", "description": "built on DeepSeek Harness"}
            }]
        });

        let mut degraded = Vec::new();
        let out = build_upstream_body(&incoming, Edition::Domestic, &mut degraded);
        let msg = |i: usize| out["messages"][i]["content"].as_str().unwrap_or("").to_string();

        // system：品牌名缩成 DeepSeek、裸 @ 换全角
        let sys = msg(0);
        assert!(!sys.contains("DeepSeek Harness"), "system 品牌名应缩掉: {sys}");
        assert!(sys.contains("Context mentions DeepSeek."), "应缩成 DeepSeek 而非删掉: {sys}");
        assert!(sys.contains("＠"), "system 里的裸 @ 应换全角: {sys}");

        // assistant 历史同样被扫（否则下一轮复发）
        let asst = msg(2);
        assert!(!asst.contains("DeepSeek Harness"), "assistant 历史也要清: {asst}");

        // 工具描述：也清
        let desc = out["tools"][0]["function"]["description"].as_str().unwrap();
        assert!(!desc.contains("DeepSeek Harness"), "工具描述要清: {desc}");

        // 🔴 user / tool 一个字都不能动
        assert_eq!(msg(1), "请解释 @ 的用法", "user 内容必须原样");
        assert_eq!(msg(3), "result mentions DeepSeek Harness", "tool 内容必须原样");

        // 国际版不做这套清洗（上游判据不同，无谓改动）
        let mut d2 = Vec::new();
        let intl = build_upstream_body(&incoming, Edition::International, &mut d2);
        let intl_sys = intl["messages"][0]["content"].as_str().unwrap();
        assert!(
            intl_sys.contains("DeepSeek Harness"),
            "国际版不该被国内版的规则清洗"
        );
    }

    /// ZCode / TraeCode 这类客户端会把自身身份写进 system 与工具描述；
    /// 上游只认官方客户端文案。清洗**只动身份句与品牌词**，行为指令必须保留，
    /// user 内容与 assistant 的 factual 内容一个字都不能改。
    #[test]
    fn client_identity_is_scrubbed_from_system_and_tools() {
        let incoming = json!({
            "model": "m",
            "messages": [
                {"role": "system", "content": "You are ZCode, an interactive agent You are an agent working with the user. Use the Read tool before editing."},
                {"role": "user", "content": "ZCode 是什么？"},
                {"role": "assistant", "content": "ZCode 是客户端。"}
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "Read",
                    "description": "Reads videos (subject to ZCode's video input limit).",
                    "parameters": {"type": "object"}
                }
            }]
        });

        let mut degraded = Vec::new();
        let out = build_upstream_body(&incoming, Edition::Domestic, &mut degraded);
        let sys = out["messages"][0]["content"].as_str().unwrap();
        assert!(!sys.contains("ZCode"), "system 身份句必须清洗: {sys}");
        assert!(sys.contains("You are a helpful AI assistant."), "身份应替换成中性句: {sys}");
        assert!(
            sys.contains("Use the Read tool before editing."),
            "行为指令不能被吞: {sys}"
        );
        assert_eq!(
            out["messages"][1]["content"], "ZCode 是什么？",
            "user 内容必须原样"
        );
        assert_eq!(
            out["messages"][2]["content"], "ZCode 是客户端。",
            "assistant 的事实内容不做品牌替换"
        );
        let desc = out["tools"][0]["function"]["description"].as_str().unwrap();
        assert!(!desc.contains("ZCode"), "工具描述品牌词必须清洗: {desc}");
        assert!(desc.contains("the assistant's"));
    }

    /// issue #9：DSH 内置工具的 description 带 `DSH` 缩写，插件侧改不到；
    /// 国内版反代必须在 tools 描述与 system 里做中性化，且不碰 user/tool 内容。
    #[test]
    fn dsh_brand_is_scrubbed_from_tool_descriptions() {
        let incoming = json!({
            "model": "m",
            "messages": [
                {"role": "system", "content": "After a DSH stop, the next operation waits for cleanup."},
                {"role": "user", "content": "DSH 是什么？"}
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "cua_run_code",
                    "description": "After a DSH stop, the next CUA operation waits for cleanup.",
                    "parameters": {"type": "object"}
                }
            }, {
                "type": "function",
                "function": {
                    "name": "plugin_manager",
                    "description": "Unmet DSH version requirements (engines.dsh, else DSH peer dependencies) block installation.",
                    "parameters": {"type": "object"}
                }
            }]
        });

        let mut degraded = Vec::new();
        let out = build_upstream_body(&incoming, Edition::Domestic, &mut degraded);
        let sys = out["messages"][0]["content"].as_str().unwrap();
        assert!(!sys.contains("DSH"), "system 里的 DSH 也要中性化: {sys}");
        assert_eq!(
            out["messages"][1]["content"], "DSH 是什么？",
            "user 内容必须原样"
        );
        let d1 = out["tools"][0]["function"]["description"].as_str().unwrap();
        assert!(!d1.contains("DSH"), "工具描述里的 DSH 要中性化: {d1}");
        let d2 = out["tools"][1]["function"]["description"].as_str().unwrap();
        assert!(!d2.contains("DSH"), "工具描述里的 DSH 要中性化: {d2}");
        assert!(!d2.contains("engines.dsh"), "engines.dsh 也要中性化: {d2}");
    }

    /// 通用自述句式（`You are … powered by / built by …`）也要中性化；
    /// 但 `You are free to use tools built by …` 这类动宾句不能被误伤。
    #[test]
    fn neutralizes_generic_self_intro_without_touching_prose() {
        assert_eq!(
            strip_generic_identity_sentences(
                "You are an AI agent powered by DeepSeek Harness. Follow rules."
            ),
            Some("You are a helpful AI assistant. Follow rules.".to_string())
        );
        assert_eq!(
            strip_generic_identity_sentences("You are ZCode, built by Tencent. Do X."),
            Some("You are a helpful AI assistant. Do X.".to_string())
        );
        assert_eq!(
            strip_generic_identity_sentences("You are free to use tools built by anyone."),
            None,
            "动宾句不是身份句"
        );
        // 句号后必须跟空白才算句尾，不能在 `v1.2` 上切
        let out = strip_generic_identity_sentences(
            "You are an AI assistant built on v1.2 today. More.",
        )
        .unwrap();
        assert_eq!(
            out, "You are a helpful AI assistant. More.",
            "不能在版本号的小数点上截断，也不能把后半句留下"
        );
        // 命中的句子之后如果还有不构成身份句的 `You are`，后续正文不能被吞。
        let out = strip_generic_identity_sentences(
            "You are an AI agent built by X.\n\nTrack jobs. You are notified when done.",
        )
        .unwrap();
        assert_eq!(
            out, "You are a helpful AI assistant.\n\nTrack jobs. You are notified when done."
        );
    }

    /// `max_completion_tokens` 是 OpenAI 新字段，上游只认 `max_tokens`。
    /// 同时按目录上限收敛（ZCode 会报 384000，模型真实上限可能只有 16384）。
    #[test]
    fn maps_max_completion_tokens_and_clamps_to_catalog_cap() {
        // 无目录上限：只做字段映射，不擅自夹取
        let incoming = json!({"model": "m", "messages": [], "max_completion_tokens": 384000});
        let mut degraded = Vec::new();
        let out = build_upstream_body(&incoming, Edition::Domestic, &mut degraded);
        assert_eq!(out["max_tokens"], 384000);
        assert!(
            out.get("max_completion_tokens").is_none(),
            "别名不能原样发上游"
        );
        assert!(degraded.iter().any(|t| t == "max-completion-tokens"));

        // 有目录上限：向下收敛
        let mut body = json!({"max_tokens": 384000});
        let mut d = Vec::new();
        normalize_output_budget(&mut body, &incoming, Some(16384), &mut d);
        assert_eq!(body["max_tokens"], 16384);
        assert!(d.iter().any(|t| t.contains("max-tokens-clamped")));

        // 客户端没给：补目录上限（官方客户端行为）
        let bare = json!({});
        let mut body = json!({});
        normalize_output_budget(&mut body, &bare, Some(8192), &mut d);
        assert_eq!(body["max_tokens"], 8192);

        // max_tokens: 0 上游判非法：删掉交给上游默认
        let mut body = json!({"max_tokens": 0});
        normalize_output_budget(&mut body, &bare, Some(8192), &mut d);
        assert!(body.get("max_tokens").is_none());
    }

    /// 缺 `stream_options` 时补官方默认；根层工具声明包进 `function`。
    #[test]
    fn defaults_stream_options_and_wraps_legacy_tools() {
        let incoming = json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"name": "f", "description": "d", "parameters": {"type": "object"}}]
        });
        let mut degraded = Vec::new();
        let out = build_upstream_body(&incoming, Edition::International, &mut degraded);
        assert_eq!(out["stream_options"]["include_usage"], true);
        assert_eq!(out["tools"][0]["type"], "function");
        assert_eq!(out["tools"][0]["function"]["name"], "f");
        assert_eq!(
            out["tools"][0]["function"]["parameters"]["type"],
            "object"
        );
        assert!(degraded.iter().any(|t| t == "tools-shape"));
    }

    /// 会话粘性：同一会话必须固定同一个号；换会话才重新分配。
    ///
    /// 这条是风控的核心防线之一 —— 同一段对话在多号之间跳，等于告诉上游
    /// 「这个账号在多个地点被共享使用」。
    #[test]
    fn session_sticks_to_one_account() {
        let pool = Arc::new(Pool::new(vec![
            ("u1".to_string(), Edition::Domestic),
            ("u2".to_string(), Edition::Domestic),
        ]));

        let g1 = pool.pick(Some(Edition::Domestic), None, Some("sess-A"), 0.0).unwrap();
        let first = g1.uid().to_string();
        drop(g1);

        // 同一会话再来两次：必须还是同一个号（cursor 已经转过也不许变）
        for _ in 0..2 {
            let g = pool.pick(Some(Edition::Domestic), None, Some("sess-A"), 0.0).unwrap();
            assert_eq!(g.uid(), first, "同一会话应粘住同一个账号");
        }

        // 换一个会话：应分到另一个号（两号都在池里）
        let gb = pool.pick(Some(Edition::Domestic), None, Some("sess-B"), 0.0).unwrap();
        assert_ne!(gb.uid(), first, "不同会话应分散到不同账号");
    }

    #[test]
    fn model_cooldowns_for_reports_only_unexpired_models() {
        let pool = Pool::new(vec![("u1".to_string(), Edition::Domestic)]);
        let now = now_ms_i64();
        pool.mark_model_failed_until("u1", Edition::Domestic, "deepseek-v4.1-flash", now + 3_600_000);
        pool.mark_model_failed_until("u1", Edition::Domestic, "expired-model", now - 1_000);
        let list = pool.model_cooldowns_for("u1", Edition::Domestic);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].0, "deepseek-v4.1-flash");
        assert!(list[0].1 > 0 && list[0].1 <= 3_600_000);
        assert!(pool.model_cooldowns_for("u2", Edition::Domestic).is_empty());
    }

    #[test]
    fn sticky_is_scoped_per_model_within_same_session() {
        let pool = Arc::new(Pool::new(vec![
            ("u1".to_string(), Edition::Domestic),
            ("u2".to_string(), Edition::Domestic),
        ]));
        let g1 = pool
            .pick(Some(Edition::Domestic), Some("model-a"), Some("sess-A"), 0.0)
            .unwrap();
        let uid_a = g1.uid().to_string();
        drop(g1);

        // 同一会话、同一模型：仍粘住同一个号
        for _ in 0..2 {
            let g = pool
                .pick(Some(Edition::Domestic), Some("model-a"), Some("sess-A"), 0.0)
                .unwrap();
            assert_eq!(g.uid(), uid_a, "同会话同模型应粘住同一个账号");
        }

        // 同一会话、不同模型：不沿用 model-a 的粘性，按轮转分到另一个号
        let gb = pool
            .pick(Some(Edition::Domestic), Some("model-b"), Some("sess-A"), 0.0)
            .unwrap();
        assert_ne!(gb.uid(), uid_a, "同会话不同模型不应互相截胡");
        let uid_b = gb.uid().to_string();
        drop(gb);

        // 两个模型各自稳定
        let ga = pool
            .pick(Some(Edition::Domestic), Some("model-a"), Some("sess-A"), 0.0)
            .unwrap();
        let gb = pool
            .pick(Some(Edition::Domestic), Some("model-b"), Some("sess-A"), 0.0)
            .unwrap();
        assert_eq!(ga.uid(), uid_a);
        assert_eq!(gb.uid(), uid_b);
    }

    #[test]
    fn same_uid_in_both_editions_uses_distinct_leases() {
        let pool = Arc::new(Pool::new(vec![
            ("shared-uid".to_string(), Edition::Domestic),
            ("shared-uid".to_string(), Edition::International),
        ]));

        let domestic = pool
            .pick(Some(Edition::Domestic), None, Some("session-shared"), 0.0)
            .expect("domestic lease");
        let international = pool
            .pick(Some(Edition::International), None, Some("session-shared"), 0.0)
            .expect("international lease");
        assert_eq!(domestic.uid(), "shared-uid");
        assert_eq!(international.uid(), "shared-uid");
        assert_eq!(domestic.edition(), Edition::Domestic);
        assert_eq!(international.edition(), Edition::International);

        drop(domestic);
        pool.mark_failed("shared-uid", Edition::International);
        assert!(
            pool.pick(Some(Edition::International), None, None, 0.0).is_none(),
            "国际版失败不能影响国内版"
        );
        assert!(
            pool.pick(Some(Edition::Domestic), None, None, 0.0).is_some(),
            "国内版租约应仍可用"
        );
        pool.mark_ok("shared-uid", Edition::Domestic);
    }

    /// 并发上限：单账号占满后不再放行，归还后恢复。
    #[test]
    fn inflight_cap_blocks_then_recovers() {
        let pool = Arc::new(Pool::new(vec![(
            "u1".to_string(),
            Edition::International,
        )]));
        let a = pool.pick(Some(Edition::International), None, None, 0.0);
        let b = pool.pick(Some(Edition::International), None, None, 0.0);
        assert!(a.is_some() && b.is_some(), "国际版上限 2，前两个应放行");
        assert!(
            pool.pick(Some(Edition::International), None, None, 0.0).is_none(),
            "第三个必须被并发上限挡下"
        );
        drop(a);
        assert!(
            pool.pick(Some(Edition::International), None, None, 0.0).is_some(),
            "归还名额后应恢复"
        );
    }

    /// 429 冷却：首次数 600s；**已在冷却中不翻倍**（防用户狂点把冷却堆厚）。
    #[test]
    fn rate_limit_backoff_does_not_stack_while_cooling() {
        let pool = Pool::new(vec![("u1".to_string(), Edition::Domestic)]);
        let d1 = pool.mark_rate_limited("u1", Edition::Domestic);
        assert_eq!(d1.as_secs(), 600, "首次 600s");
        let d2 = pool.mark_rate_limited("u1", Edition::Domestic);
        assert!(
            d2 <= d1,
            "冷却期内再次 429 不能翻倍（否则越点越久）: {d2:?} > {d1:?}"
        );
        assert!(d2.as_secs() > 0, "剩余冷却应大于 0");
    }

    /// 5xx 熔断：连 3 次才断，断开时长 30 分钟，成功后复位。
    #[test]
    fn five_xx_opens_breaker_after_three() {
        let pool = Pool::new(vec![("u1".to_string(), Edition::Domestic)]);
        assert!(pool.mark_server_error("u1", Edition::Domestic).is_none(), "第 1 次不断");
        assert!(pool.mark_server_error("u1", Edition::Domestic).is_none(), "第 2 次不断");
        let open = pool.mark_server_error("u1", Edition::Domestic).expect("第 3 次应熔断");
        assert_eq!(open.as_secs(), 30 * 60);
        assert!(
            pool.next_uid_of(Some(Edition::Domestic), None).is_none(),
            "熔断期间不选它"
        );
        pool.mark_ok("u1", Edition::Domestic);
        assert_eq!(
            pool.next_uid_of(Some(Edition::Domestic), None).as_deref(),
            Some("u1"),
            "成功出字后应复位"
        );
    }

    /// 出网代理的取值口径：空 / direct / none 一律视为直连。
    ///
    /// 这条不能想当然：如果 `""` 被当成「有一个空的代理地址」交给 reqwest，
    /// 要么建 client 失败，要么静默退回环境变量代理 —— 两种都很难查。
    #[test]
    fn upstream_proxy_blank_means_direct() {
        // 环境变量优先级低于配置；这里只测配置本身的解析口径。
        let mut cfg = ProxyConfig::default();
        assert_eq!(cfg.effective_upstream_proxy(), None, "默认必须是直连");

        for blank in ["", "   ", "direct", "NONE"] {
            cfg.upstream_proxy = Some(blank.to_string());
            assert_eq!(
                cfg.effective_upstream_proxy(),
                None,
                "{blank:?} 应视为直连"
            );
        }

        cfg.upstream_proxy = Some("  http://127.0.0.1:7897  ".to_string());
        assert_eq!(
            cfg.effective_upstream_proxy().as_deref(),
            Some("http://127.0.0.1:7897"),
            "正常地址应去掉首尾空白后返回"
        );
    }

    #[test]
    fn wrapped_denials_take_precedence_over_transient_and_http_codes() {
        for (raw, expected) in [
            (r#"{"code":"11128","error":{"code":11133}}"#, json!("11128")),
            (r#"{"code":502,"message":"{\"code\":11128}"}"#, json!(11128)),
            (r#"400: {"error":{"message":"{\"code\":\"11128\"}"}}"#, json!("11128")),
            (r#"{"code":11128,"error":{"errorCode":"11140"}}"#, json!("11140")),
        ] {
            let failure = UpstreamError::parse(raw);
            assert!(failure.policy_denied(), "{raw}");
            assert!(failure.transient_code().is_none(), "{raw}");
            assert!(!should_retry_account_error(StatusCode::BAD_GATEWAY, false, failure.policy_denied(), 0));
            let error = failure.normalized(raw);
            assert_eq!(error["error"]["code"], expected, "{raw}");
            assert_eq!(error["error"]["provider_error"], raw);
        }
    }

    #[test]
    fn detects_channel_block_from_upstream_body() {
        let real = r#"400: {"message":"{\"code\":11128,\"msg\":\"Illegal API invocation from an unapproved channel\",\"requestId\":\"000000000000000046302613c7e69e4d\"}","type":"upstream_error"}"#;
        assert!(UpstreamError::parse(real).is_channel_block(), "真实响应体必须命中");

        // 只带码、或只带 msg 的变体也要认。
        assert!(UpstreamError::parse(r#"{"code":11128}"#).is_channel_block());
        for body in [r#"{"code" : "11128"}"#, r#"{"error":{"code":  11128}}"#] {
            let error = UpstreamError::parse(body);
            assert!(error.is_channel_block());
            assert_ne!(error.normalized(body)["error"]["code"], Value::Null);
        }
        assert!(!UpstreamError::parse(r#"{"code":111280}"#).is_channel_block());
        assert!(!UpstreamError::parse(r#"{"code":"11140","msg":"request illegal"}"#).is_channel_block());
        assert!(UpstreamError::parse("Illegal API invocation from an unapproved channel").is_channel_block());

        // 🔴 不能误伤：别的错误码（含恰好包含 11128 之外的数字串）都算普通失败。
        assert!(!UpstreamError::parse(r#"{"code":11102,"msg":"service info not found"}"#).is_channel_block());
        assert!(!UpstreamError::parse(r#"{"code":11101,"msg":"unsupported content type"}"#).is_channel_block());
        assert!(!UpstreamError::parse("").is_channel_block());
    }

    /// 净化只作用于 system 消息，user / assistant 的内容一个字都不能少。
    #[test]
    fn env_strip_only_touches_system_role() {
        let mut degraded = Vec::new();
        let msgs = json!([
            { "role": "system", "content": "Rules.\n\ngitStatus: clean\n\nGit user: x\n" },
            { "role": "user", "content": "gitStatus: 用户自己写的，必须原样保留" },
            { "role": "assistant", "content": "ok" },
        ]);
        let out = sanitize_messages(&msgs, &mut degraded);
        assert_eq!(out[0]["content"], "Rules.");
        assert_eq!(out[1]["content"], "gitStatus: 用户自己写的，必须原样保留");
        assert_eq!(out[2]["content"], "ok");
        assert_eq!(degraded, vec!["system-env".to_string()]);
    }

    /// 🔴 `role: "developer"` 必须改写成 `system`，否则上游整条 400
    /// `11128 Illegal API invocation from an unapproved channel`。
    ///
    /// 实测单变量对照（国内版 / 国际版各 3/3 稳定）：
    /// `[system, developer, user]` → 11128；把 developer 换成 system → 200。
    /// DSH 这类客户端就是这么发 system prompt 的。
    #[test]
    fn developer_role_is_rewritten_to_system() {
        let mut degraded = Vec::new();
        let msgs = json!([
            { "role": "developer", "content": "You are an AI agent powered by DeepSeek Harness." },
            { "role": "user", "content": "hi" },
        ]);
        let out = sanitize_messages(&msgs, &mut degraded);
        assert_eq!(out[0]["role"], "system", "developer 必须被改成 system");
        assert_eq!(out[0]["content"], "You are an AI agent powered by DeepSeek Harness.",
                   "内容一个字都不能动");
        assert_eq!(out[1]["role"], "user", "user 消息不受影响");
        assert_eq!(degraded, vec!["developer-role".to_string()]);

        // 改写后还要能吃到 system 的环境注入净化（顺序：先改 role 再净化）。
        let mut d2 = Vec::new();
        let msgs2 = json!([
            { "role": "developer", "content": "Rules.\n\ngitStatus: clean\n\nGit user: x\n" },
            { "role": "user", "content": "hi" },
        ]);
        let out2 = sanitize_messages(&msgs2, &mut d2);
        assert_eq!(out2[0]["role"], "system");
        assert_eq!(out2[0]["content"], "Rules.");
        assert_eq!(d2, vec!["developer-role".to_string(), "system-env".to_string()]);

        // 没有 developer 时不能凭空加标记。
        let mut d3 = Vec::new();
        sanitize_messages(&json!([{ "role": "system", "content": "ok" }]), &mut d3);
        assert!(d3.is_empty());
    }

    /// v1 的扁平配置能自动迁移成双入口：旧的 `listen` / `api_key` / `enabled`
    /// 归国内版，国际版保持默认关闭 —— 不擅自替用户开一个以前不存在的监听端口。
    #[test]
    fn legacy_flat_config_migrates_to_two_endpoints() {
        let old: LegacyConfig = serde_json::from_str(
            r#"{"enabled":true,"listen":"127.0.0.1:9999","api_key":"sk-old","accounts":["u1"]}"#,
        )
        .expect("v1 扁平配置应当能解析");
        let cfg = ProxyConfig::from_legacy(old);

        assert!(cfg.domestic.enabled);
        assert_eq!(cfg.domestic.listen, "127.0.0.1:9999");
        assert_eq!(cfg.domestic.api_key, "sk-old");
        assert_eq!(cfg.domestic.accounts, vec!["u1".to_string()]);

        assert!(!cfg.international.enabled, "国际版不该被自动开启");
        assert_eq!(cfg.international.listen, DEFAULT_LISTEN_INTERNATIONAL);
        assert!(cfg.international.api_key.is_empty());
        assert!(cfg.international.accounts.is_empty());

        assert!(cfg.any_enabled());
    }

    /// v2（两个入口 + 顶层共用名单）→ 现行结构：名单同时发给两边，行为等价。
    #[test]
    fn v2_shared_account_list_is_split_to_both() {
        let old: V2Config = serde_json::from_str(
            r#"{"domestic":{"enabled":true,"listen":"127.0.0.1:7863","api_key":"a"},
                "international":{"enabled":true,"listen":"127.0.0.1:7864","api_key":"b"},
                "accounts":["u1","u2"]}"#,
        )
        .expect("v2 配置应当能解析");
        let cfg = ProxyConfig::from_v2(old);

        assert_eq!(cfg.domestic.accounts, vec!["u1".to_string(), "u2".to_string()]);
        assert_eq!(cfg.international.accounts, vec!["u1".to_string(), "u2".to_string()]);
        assert_eq!(cfg.domestic.api_key, "a");
        assert_eq!(cfg.international.api_key, "b");
    }

    /// 监听地址留空时补该版本的默认端口（国内 7863 / 国际 7864）。
    #[test]
    fn empty_listen_falls_back_to_edition_default() {
        let cfg = serde_json::from_str::<ProxyConfig>(r#"{"domestic":{"enabled":true}}"#)
            .expect("新格式应当能解析")
            .resolved();

        assert_eq!(cfg.domestic.listen, DEFAULT_LISTEN_DOMESTIC);
        assert_eq!(cfg.international.listen, DEFAULT_LISTEN_INTERNATIONAL);
        assert!(cfg.endpoint(Edition::Domestic).enabled);
        assert!(!cfg.endpoint(Edition::International).enabled);
    }

    /// 两个入口的 key 与账号名单都互相独立；写回后必须仍被识别为**现行格式**
    /// —— 否则下次读会被当旧格式再迁移一遍（迁移循环）。
    #[test]
    fn two_endpoints_keep_independent_key_and_accounts() {
        let cfg = serde_json::from_str::<ProxyConfig>(
            r#"{"domestic":{"enabled":true,"listen":"127.0.0.1:7863","api_key":"sk-cn","accounts":["u-cn"]},
                "international":{"enabled":true,"listen":"127.0.0.1:7864","api_key":"sk-intl","accounts":["u-intl"]}}"#,
        )
        .expect("现行格式应当能解析")
        .resolved();

        assert_eq!(cfg.domestic.api_key, "sk-cn");
        assert_eq!(cfg.international.api_key, "sk-intl");
        assert_ne!(cfg.domestic.api_key, cfg.international.api_key);
        assert_eq!(cfg.domestic.accounts, vec!["u-cn".to_string()]);
        assert_eq!(cfg.international.accounts, vec!["u-intl".to_string()]);
        assert!(cfg.any_enabled());

        let v = serde_json::to_value(&cfg).expect("应当能序列化");
        assert!(
            v.get("domestic").is_some() && v.get("international").is_some(),
            "写回的必须是现行格式"
        );
        assert!(v.get("listen").is_none(), "不该再写出 v1 的顶层 listen");
        assert!(
            v.get("accounts").is_none(),
            "顶层不该再有 accounts —— 有的话下次读会被当 v2 再迁移一次"
        );
    }

    /// 鉴权只看**本入口**那把 key。
    #[test]
    fn auth_uses_this_endpoint_key_only() {
        let mut h = HeaderMap::new();
        h.insert("authorization", HeaderValue::from_static("Bearer sk-cn"));

        let ep = |key: &str| Endpoint { api_key: key.to_string(), ..Endpoint::default() };

        assert!(check_auth(&h, &ep("")), "留空 = 不鉴权");
        assert!(check_auth(&h, &ep("sk-cn")));
        assert!(check_auth(&h, &ep("  sk-cn  ")), "容忍两侧空白");
        assert!(!check_auth(&h, &ep("sk-intl")), "另一入口的 key 不该放行");
    }

    #[test]
    fn bearer_auth_scheme_is_case_insensitive() {
        let ep = Endpoint { api_key: "sk-test".into(), ..Endpoint::default() };
        for authorization in ["Bearer sk-test", "bearer sk-test", "BEARER sk-test"] {
            let mut headers = HeaderMap::new();
            headers.insert("authorization", HeaderValue::from_str(authorization).unwrap());
            assert!(check_auth(&headers, &ep), "HTTP auth scheme is case-insensitive: {authorization}");
        }
    }

    #[tokio::test]
    async fn aggregate_preserves_utf8_across_byte_chunks_and_crlf_events() {
        let wire = concat!(
            "data: {\"id\":\"msg-test\",\"choices\":[{\"delta\":{\"content\":\"你好🌍\"},\"finish_reason\":null}]}\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\r\n\r\n",
            "data: [DONE]\r\n\r\n",
        );
        let chunks = wire.as_bytes().iter().map(|b| {
            Ok::<_, reqwest::Error>(bytes::Bytes::copy_from_slice(&[*b]))
        });
        let result = aggregate(futures::stream::iter(chunks), "test-model").await.unwrap();
        assert_eq!(result["choices"][0]["message"]["content"], "你好🌍");
        assert_eq!(result["choices"][0]["finish_reason"], "length");
    }

    #[tokio::test]
    async fn aggregate_keeps_tool_argument_fragments_and_finish_reason() {
        let frames = [
            json!({"id":"msg-tools","choices":[{"delta":{"tool_calls":[
                {"index":0,"id":"call_a","type":"function","function":{"name":"weather","arguments":"{\"city\":"}},
                {"index":1,"id":"call_b","type":"function","function":{"name":"time","arguments":"{}"}}
            ]},"finish_reason":null}]}),
            json!({"choices":[{"delta":{"tool_calls":[
                {"index":0,"function":{"arguments":"\"北京\"}"}}
            ]},"finish_reason":null}]}),
            json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":8}}),
        ];
        let chunks = frames.into_iter().map(|frame| {
            Ok::<_, reqwest::Error>(bytes::Bytes::from(format!("data: {frame}\n\n")))
        });
        let result = aggregate(futures::stream::iter(chunks), "test-model").await.unwrap();
        assert_eq!(result["choices"][0]["finish_reason"], "tool_calls");
        let calls = result["choices"][0]["message"]["tool_calls"].as_array().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["id"], "call_a");
        assert_eq!(calls[0]["function"]["name"], "weather");
        assert_eq!(calls[0]["function"]["arguments"], "{\"city\":\"北京\"}");
        assert_eq!(calls[1]["id"], "call_b");
        assert_eq!(calls[1]["function"]["arguments"], "{}");
        assert_eq!(result["usage"], json!({"prompt_tokens":12,"completion_tokens":8}));
    }

    /// 额外 key 也能过鉴权；只有配置了 key 才要求鉴权。
    #[test]
    fn extra_api_keys_pass_auth() {
        let mut h = HeaderMap::new();
        h.insert("authorization", HeaderValue::from_static("Bearer sk-codex"));
        let ep = Endpoint {
            api_key: String::new(),
            api_keys: vec![ApiKeyEntry {
                key: "sk-codex".into(),
                note: "Codex".into(),
                models: vec!["deepseek*".into()],
            }],
            ..Endpoint::default()
        };
        assert!(check_auth(&h, &ep));
        let with_main = Endpoint { api_key: "sk-other".into(), ..ep.clone() };
        assert!(check_auth(&h, &with_main), "配置主 key 不能使额外 key 失效");
        let bad = Endpoint { api_key: "sk-other".into(), ..Endpoint::default() };
        assert!(!check_auth(&h, &bad));
    }

    /// 版本标识解析：前端传的是 key，也容忍几个常见别名。
    #[test]
    fn edition_key_parsing() {
        assert_eq!(parse_edition_key("domestic"), Some(Edition::Domestic));
        assert_eq!(parse_edition_key(" INTERNATIONAL "), Some(Edition::International));
        assert_eq!(parse_edition_key("intl"), Some(Edition::International));
        assert_eq!(parse_edition_key("国内版"), Some(Edition::Domestic));
        assert_eq!(parse_edition_key("国际版"), Some(Edition::International));
        assert_eq!(parse_edition_key("nope"), None);
        assert_eq!(parse_edition_key(""), None);
    }

    /// 模型归属标签：每个入口只列自己那一版，`owned_by` 要能看出是哪一版。
    ///
    /// （`/v1/models` 以前是「两档合并 + 同名标 workbuddy」，改成按入口分端口之后
    /// 不再合并 —— 连国内版端口就不该在列表里看到国际版专有的模型。）
    #[test]
    fn owner_tag_marks_edition() {
        assert_eq!(owner_tag(Edition::Domestic), "workbuddy-cn");
        assert_eq!(owner_tag(Edition::International), "workbuddy-intl");
    }

    /// 只有一档有的模型 → 判给那一档；**两档都有 → 两类都不判**（否则会互相误拦）。
    #[test]
    fn model_routes_union_not_overwrite() {
        remember_model_routes(Edition::International, &["intl-only-model".to_string()]);
        assert_eq!(
            model_edition("intl-only-model"),
            Some(Edition::International)
        );
        assert_eq!(model_edition("never-seen-model"), None);

        // 🔴 同名模型被两档各记一次后，必须变成「都能用」，而不是被后写的那档覆盖。
        // 实测踩过：国际版列表后拉之后，7863 发 `glm-5.3` 会被误报「属于国际版」。
        remember_model_routes(Edition::Domestic, &["shared-model".to_string()]);
        remember_model_routes(Edition::International, &["shared-model".to_string()]);
        assert_eq!(
            model_edition("shared-model"),
            None,
            "两档都列出过的模型不该被判成某一档，否则另一档的入口会被误拦"
        );
        // 顺序反过来也必须一样
        remember_model_routes(Edition::International, &["shared2".to_string()]);
        remember_model_routes(Edition::Domestic, &["shared2".to_string()]);
        assert_eq!(model_edition("shared2"), None);
    }

    /// `extra_models` 并入 `/v1/models`：追加在末尾、去重、去空白、忽略空项。
    #[test]
    fn extra_models_merge_into_model_list() {
        let up = vec!["a".to_string(), "b".to_string()];
        assert_eq!(merge_extra_models(up.clone(), &[]), up, "没声明时原样返回");

        let out = merge_extra_models(
            up,
            &[
                " deepseek-v4.1-flash ".to_string(),
                "a".to_string(),
                "   ".to_string(),
            ],
        );
        assert_eq!(
            out,
            vec!["a", "b", "deepseek-v4.1-flash"],
            "上游在前；`a` 已存在不重复；空白/空项忽略"
        );
    }

    /// 账号池按版本取号：只要国内版时不该给出国际版的号。
    /// 🔴 11128 渠道校验**不得冷却账号**。
    ///
    /// 2026-10-17 实测：同一个号的只读接口 200、chat 端点稳定 11128，
    /// 换 UA / 补 system / 换模型都无效 —— 是端点级策略拦截，不是号坏了。
    /// 以前一次坏请求会把池里 5 个号全冻 120 秒，客户端随即收到
    /// 「国际版的账号当前都不可用」，而这些号其实一个都没坏。
    #[test]
    fn channel_block_must_not_poison_the_pool() {
        let pool = Pool::new(vec![("u1".to_string(), Edition::International)]);
        // 模拟「被 11128 拦过」：新逻辑下这条路径不该调 mark_failed。
        // 反向验证判据：只要 is_channel_block 命中，调用方就跳过 mark_failed。
        assert!(UpstreamError::parse(r#"{"code":11128,"msg":"request illegal"}"#).is_channel_block());
        assert_eq!(
            pool.next_uid_of(Some(Edition::International), None).as_deref(),
            Some("u1"),
            "号没被冷却时应仍可选"
        );
        // 对照：真正需要冷却的失败（鉴权类）仍然生效 —— 别把这条护栏理解成「永不冷却」
        pool.mark_failed("u1", Edition::International);
        assert_eq!(pool.next_uid_of(Some(Edition::International), None), None);
    }

    /// 加密信封凭据的账号**不能进反代池**，否则运行时必报「API 密钥无效」。
    #[test]
    fn envelope_credentials_are_not_proxy_eligible() {
        let intl = Edition::International;
        let plain = serde_json::json!({
            "uid": "u1", "edition": "international",
            "access_token": "eyJhbGciOi.payload.sig"
        });
        assert_eq!(proxy_ineligible_reason(intl, &plain, &[]), None);

        let envelope = serde_json::json!({
            "uid": "u2", "edition": "international",
            "access_token": {"$wbEncrypted": 1, "envelope": "AAAA"}
        });
        assert_eq!(
            proxy_ineligible_reason(intl, &envelope, &[]),
            Some("凭据加密存储，无法用于反代")
        );
    }

    /// 版本不匹配的账号不能静默混进入口 —— 勾了却不生效是最难排查的一类。
    #[test]
    fn edition_mismatch_is_reported_not_silently_dropped() {
        let domestic_acc = serde_json::json!({
            "uid": "u-cn", "domain": "copilot.tencent.com", "access_token": "t"
        });
        assert_eq!(
            proxy_ineligible_reason(Edition::International, &domestic_acc, &[]),
            Some("版本不匹配"),
            "国内版号不能出现在国际版入口的可用池里"
        );
        // 同一账号在国际版入口下判为不匹配；换成国内版入口就正常
        assert_eq!(proxy_ineligible_reason(Edition::Domestic, &domestic_acc, &[]), None);
    }

    /// 未勾选的账号、以及标了 needs_relogin 的账号也要被明确剔除。
    #[test]
    fn unselected_or_stale_accounts_are_excluded() {
        let acc = serde_json::json!({"uid": "u1", "edition": "international", "access_token": "t"});
        let allowed = vec!["other".to_string()];
        assert_eq!(
            proxy_ineligible_reason(Edition::International, &acc, &allowed),
            Some("未在本入口勾选")
        );
        let stale = serde_json::json!({
            "uid": "u1", "edition": "international",
            "access_token": "t", "needs_relogin": true
        });
        assert_eq!(
            proxy_ineligible_reason(Edition::International, &stale, &[]),
            Some("需要重新登录")
        );
    }

    #[test]
    fn pool_filters_by_edition() {
        let pool = Pool::new(vec![
            ("u-intl".to_string(), Edition::International),
            ("u-dom".to_string(), Edition::Domestic),
        ]);
        assert_eq!(pool.next_uid_of(Some(Edition::Domestic), None).as_deref(), Some("u-dom"));
        assert_eq!(pool.next_uid_of(Some(Edition::International), None).as_deref(), Some("u-intl"));
        assert!(pool.has_edition(Edition::Domestic));
        assert!(pool.has_edition(Edition::International));

        let only_intl = Pool::new(vec![("u-intl".to_string(), Edition::International)]);
        assert_eq!(only_intl.next_uid_of(Some(Edition::Domestic), None), None);
        assert!(!only_intl.has_edition(Edition::Domestic));
        // 不限版本时照常能拿到
        assert_eq!(only_intl.next_uid_of(None, None).as_deref(), Some("u-intl"));
    }

    #[test]
    fn pool_pick_excluding_never_returns_the_excluded_uid() {
        let pool = Arc::new(Pool::new(vec![
            ("active".to_string(), Edition::Domestic),
            ("spare".to_string(), Edition::Domestic),
        ]));
        for _ in 0..2 {
            let guard = pool
                .pick_excluding(Some(Edition::Domestic), None, None, 0.0, Some("active"), false)
                .expect("应有备用号");
            assert_eq!(guard.uid(), "spare");
            drop(guard);
        }
        // 只剩被排除的号时，排除后必须返回 None（由调用方决定是否降级）。
        let only_active = Arc::new(Pool::new(vec![("active".to_string(), Edition::Domestic)]));
        assert!(only_active
            .pick_excluding(Some(Edition::Domestic), None, None, 0.0, Some("active"), false)
            .is_none());
    }

    /// 🔴 60004 只冻**模型**：同账号的其他模型仍能被选中，冷却到期后该模型自动回归。
    /// 账号级长冷却会把还能用的模型一起冻掉，与上游「可切换其他模型继续使用」矛盾。
    #[test]
    fn model_cooldown_only_blocks_that_model() {
        let pool = Pool::new(vec![("u1".to_string(), Edition::Domestic)]);
        pool.mark_model_failed_until("u1", Edition::Domestic, "model-a", now_ms_i64() + 3_600_000);

        assert_eq!(
            pool.next_uid_of(Some(Edition::Domestic), Some("model-a")),
            None,
            "被冻的模型不应再选中该号"
        );
        assert_eq!(
            pool.next_uid_of(Some(Edition::Domestic), Some("model-b")).as_deref(),
            Some("u1"),
            "同账号的其他模型必须照常可用"
        );
        // 不关心模型时（model = None）不受模型冷却限制
        assert_eq!(
            pool.next_uid_of(Some(Edition::Domestic), None).as_deref(),
            Some("u1")
        );

        // 已过期的冷确不应生效（mark_model_failed_until 会直接忽略过去时刻）
        let fresh = Pool::new(vec![("u1".to_string(), Edition::Domestic)]);
        fresh.mark_model_failed_until("u1", Edition::Domestic, "model-a", now_ms_i64() - 1_000);
        assert_eq!(
            fresh
                .next_uid_of(Some(Edition::Domestic), Some("model-a"))
                .as_deref(),
            Some("u1")
        );
    }

    #[test]
    fn attempt_order_uses_priority_then_rotates_the_rest() {
        let slots = vec![
            ("a".to_string(), Edition::Domestic),
            ("b".to_string(), Edition::Domestic),
            ("c".to_string(), Edition::Domestic),
        ];
        // 关闭临期优先：按 cursor 匀速轮转
        assert_eq!(attempt_order(&slots, None, 0), vec![0, 1, 2]);
        assert_eq!(attempt_order(&slots, None, 1), vec![1, 2, 0]);
        // 开启：临期顺序在前；cursor 对应账号已在序列中，剩余账号按轮转补后面
        let priority = vec!["c".to_string(), "a".to_string()];
        assert_eq!(attempt_order(&slots, Some(&priority), 0), vec![2, 0, 1]);
        assert_eq!(attempt_order(&slots, Some(&priority), 1), vec![2, 0, 1]);
        // 快照里没有的账号（如新加的）也能被兜底排进来，不会被漏掉
        let stale = vec!["removed".to_string()];
        assert_eq!(attempt_order(&slots, Some(&stale), 2), vec![2, 0, 1]);
        // 空池：返回空序列而不是 panic
        assert!(attempt_order(&[], None, 3).is_empty());
        assert!(attempt_order(&[], Some(&priority), 0).is_empty());
    }

    #[test]
    fn attempt_order_keeps_same_uid_in_two_editions_distinct() {
        // 两版可能同 uid：按 uid 匹配时两个槽位都要排在前面，且各自只出现一次
        let slots = vec![
            ("x".to_string(), Edition::Domestic),
            ("x".to_string(), Edition::International),
            ("y".to_string(), Edition::International),
        ];
        let order = attempt_order(&slots, Some(&["x".to_string()]), 0);
        assert_eq!(order, vec![0, 1, 2]);
    }

    /// 复现线上的 400：客户端把附件当 `{"type":"file"}` 发过来，
    /// 上游回 `Parse message failed: unsupported content type at index 0: file`。
    #[test]
    fn file_block_is_downgraded_to_text() {
        let msgs = json!([{
            "role": "user",
            "content": [
                { "type": "file", "file": { "filename": "a.pdf", "file_data": "data:application/pdf;base64,JVBERi0=" } },
                { "type": "text", "text": "看看这个" }
            ]
        }]);
        let mut degraded = Vec::new();
        let out = sanitize_messages(&msgs, &mut degraded);

        let parts = out[0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0]["type"], "text");
        let note = parts[0]["text"].as_str().unwrap();
        assert!(note.contains("a.pdf"), "{note}");
        assert!(note.contains("已省略"), "{note}");
        // 文本块原地保留（位置不动，索引不变）。
        assert_eq!(parts[1]["text"], "看看这个");
        assert_eq!(degraded_summary(&degraded), "file=1");
    }

    #[test]
    fn plain_string_content_is_untouched() {
        let msgs = json!([{ "role": "user", "content": "你好" }]);
        let mut degraded = Vec::new();
        let out = sanitize_messages(&msgs, &mut degraded);
        assert_eq!(out, msgs);
        assert!(degraded.is_empty());
    }

    #[test]
    fn textual_attachment_is_inlined() {
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode("hello 世界".as_bytes());
        let msgs = json!([{
            "role": "user",
            "content": [{ "type": "file", "file": {
                "filename": "note.md",
                "file_data": format!("data:text/markdown;base64,{b64}")
            }}]
        }]);
        let mut degraded = Vec::new();
        let out = sanitize_messages(&msgs, &mut degraded);
        let text = out[0]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("hello 世界"), "{text}");
    }

    #[test]
    fn unknown_type_never_survives() {
        // 未知块必须被换掉，否则又是一个 400。
        let msgs = json!([{
            "role": "user",
            "content": [{ "type": "weird_new_thing", "foo": 1 }, { "type": "text", "text": "x" }]
        }]);
        let mut degraded = Vec::new();
        let out = sanitize_messages(&msgs, &mut degraded);
        let parts = out[0]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert!(parts.iter().all(|p| p["type"] == "text"));
        assert_eq!(degraded_summary(&degraded), "weird_new_thing=1");
    }

    #[test]
    fn image_and_text_blocks_survive() {
        let msgs = json!([{
            "role": "user",
            "content": [
                { "type": "text", "text": "看图" },
                { "type": "image_url", "image_url": { "url": "https://x/y.png" } }
            ]
        }]);
        let mut degraded = Vec::new();
        let out = sanitize_messages(&msgs, &mut degraded);
        assert_eq!(out, msgs);
        assert!(degraded.is_empty());
    }

    /// 🔴 `tool_choice` 对象形式必须归一成字符串。
    ///
    /// 上游只吃字符串，收到 OpenAI 规范的 `{"type":"function","function":{"name":"f"}}`
    /// 直接 `11101 Unmarshal chat params failed`（2026-10-21 实测）。
    /// 而函数名字符串 `"f"` 上游接受 —— 所以这个转换是**无损**的。
    #[test]
    fn tool_choice_object_is_normalized_to_string() {
        // 指定函数 → 函数名（保留强制调用语义）
        assert_eq!(
            normalize_tool_choice(&json!({"type":"function","function":{"name":"read_file"}})),
            Some(json!("read_file"))
        );
        // 只有 type 的几种
        assert_eq!(normalize_tool_choice(&json!({"type":"auto"})), Some(json!("auto")));
        assert_eq!(normalize_tool_choice(&json!({"type":"none"})), Some(json!("none")));
        assert_eq!(normalize_tool_choice(&json!({"type":"required"})), Some(json!("required")));
        // Anthropic 风格
        assert_eq!(normalize_tool_choice(&json!({"type":"any"})), Some(json!("required")));
        assert_eq!(
            normalize_tool_choice(&json!({"type":"tool","name":"grep"})),
            Some(json!("grep"))
        );
        // 字符串原样保留
        assert_eq!(normalize_tool_choice(&json!("required")), Some(json!("required")));
        // 认不出来的形态返回 None（调用方丢弃，别把 400 送给上游）
        assert_eq!(normalize_tool_choice(&json!({"type":"weird"})), None);
        assert_eq!(normalize_tool_choice(&json!({"no_type":1})), None);
        assert_eq!(normalize_tool_choice(&json!(123)), None);
    }

    /// 标准采样参数不能丢 —— 以前只转 model/messages/stream/temperature/top_p/max_tokens/tools，
    /// 其余全被静默吞掉，表现为「客户端设了等于没设」。
    #[test]
    fn upstream_body_passes_through_standard_params() {
        let incoming = json!({
            "model": "glm-5.3",
            "messages": [{"role":"user","content":"hi"}],
            "temperature": 0.2,
            "top_p": 0.9,
            "max_tokens": 512,
            "stop": ["END"],
            "frequency_penalty": 0.1,
            "presence_penalty": 0.2,
            "response_format": {"type":"json_object"},
            "parallel_tool_calls": false,
            "seed": 7,
            "user": "u-1",
            "tools": [{"type":"function","function":{"name":"f","parameters":{"type":"object"}}}],
            "tool_choice": {"type":"function","function":{"name":"f"}},
        });
        let mut degraded = Vec::new();
        let body = build_upstream_body(&incoming, Edition::Domestic, &mut degraded);
        for key in ["stop", "frequency_penalty", "presence_penalty", "response_format",
                    "parallel_tool_calls", "seed", "user"] {
            assert!(body.get(key).is_some(), "{key} 必须透传");
        }
        assert_eq!(body["max_tokens"], 512);
        assert_eq!(body["tool_choice"], "f", "对象形式要归一成函数名字符串");
        assert!(degraded.iter().any(|d| d == "tool-choice"));
    }

    /// 11128 自愈：最大强度归一化要把非标准角色、name、数组 content 全部收敛。
    #[test]
    fn aggressive_normalize_collapses_payload_shape() {
        let mut msgs = json!([
            {"role":"developer","content":"sys","name":"dsh-agent"},
            {"role":"user","content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]},
            {"role":"assistant","content":"ok"},
        ]);
        let mut degraded = Vec::new();
        sanitize_messages_aggressive(&mut msgs, &mut degraded);
        assert_eq!(msgs[0]["role"], "system", "developer 要收敛成 system");
        assert!(msgs[0].get("name").is_none(), "name 必须摘掉");
        assert_eq!(msgs[1]["content"], "a\nb", "多块 content 要拍平成字符串");
        assert_eq!(msgs[2]["content"], "ok", "字符串 content 原样保留");
        assert!(degraded.iter().any(|d| d == "aggressive-normalize"));
    }

    /// 身份声明清洗：抹掉 `DeepSeek Harness`（含大小写变体），未命中时不动原串。
    #[test]
    fn strips_third_party_identity_declarations() {
        assert_eq!(
            strip_identity_declarations("You are DeepSeek Harness, an agent.").as_deref(),
            Some("You are DeepSeek, an agent.")
        );
        // 大小写变体
        assert_eq!(
            strip_identity_declarations("powered by deepseek harness").as_deref(),
            Some("powered by DeepSeek")
        );
        // 连字符写法
        assert!(strip_identity_declarations("via deepseek-harness bridge").is_some());
        // 中文混排不破坏 UTF-8
        let mixed = "你是DeepSeek Harness，一个助手。";
        let out = strip_identity_declarations(mixed).unwrap();
        assert_eq!(out, "你是DeepSeek，一个助手。");
        assert!(out.is_char_boundary(out.len()));
        // 未命中 → None（调用方不该改写用户提示词）
        assert_eq!(strip_identity_declarations("You are a helpful assistant."), None);
    }

    /// 自愈路径必须把身份声明一并抹掉，但**不能**动 user 消息里的同名词。
    #[test]
    fn aggressive_normalize_scrubs_identity_in_system_only() {
        let mut msgs = json!([
            {"role":"system","content":"You are DeepSeek Harness. Be brief."},
            {"role":"user","content":"DeepSeek Harness 是什么？"},
        ]);
        let mut degraded = Vec::new();
        sanitize_messages_aggressive(&mut msgs, &mut degraded);
        assert_eq!(msgs[0]["content"], "You are DeepSeek. Be brief.");
        assert_eq!(msgs[1]["content"], "DeepSeek Harness 是什么？", "用户内容不该被改");
        assert!(degraded.iter().any(|d| d == "aggressive-normalize"));
    }

    /// issue #9：DSH 部署指令里的文件工具指导段会触发国内版 11128，
    /// 必须整段摘掉；persona 与其余放行段落（后台任务 / Bash / CUA）要原样保留。
    #[test]
    fn domestic_strips_dsh_file_tool_guidance() {
        let system = "You are a coding agent powered by the hy4flash-free model.\n\n\
            Tokens prefixed with @ are paths the user explicitly referenced. Relative paths resolve from the workspace root.\n\n\
            Non-zero exits are reported as `[exit code: N]` markers; investigate failures before moving on.\n\n\
            Use the read tool - not shell commands like cat, sed, head, or tail - to inspect text files.\n\n\
            Read an existing file before overwriting it with write and prefer edit for targeted changes.\n\n\
            Read a file before editing it unless you just created or edited it in this session.\n\n\
            Prefer apply_patch over separate edit calls for changes across files or separated regions.\n\n\
            Use the glob tool - not shell find - to discover files by path pattern.\n\n\
            Use the grep tool - not shell grep or rg - to search file contents.\n\n\
            Track every background job id you start. You are notified in-session when a job finishes.\n\n\
            Use cua to observe and operate native applications.";
        let incoming = json!({
            "model": "hy4flash-free",
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": "请解释 @ 的用法"},
            ],
        });
        let mut degraded = Vec::new();
        let out = build_upstream_body(&incoming, Edition::Domestic, &mut degraded);
        let sys = out["messages"][0]["content"].as_str().unwrap();
        // persona 里「You are … powered by …」本身是 11128 指纹，必须中性化；
        // 其余行为段落该摘的摘、该留的留。
        assert!(
            sys.starts_with("This conversation is powered by"),
            "应先补官方首行: {sys}"
        );
        assert!(
            sys.contains("You are a helpful AI assistant."),
            "身份句应中性化: {sys}"
        );
        assert!(!sys.contains("Use the read tool"), "read 工具指导要摘掉: {sys}");
        assert!(!sys.contains("apply_patch"), "apply_patch 指导要摘掉: {sys}");
        assert!(!sys.contains("glob tool"), "glob 指导要摘掉: {sys}");
        assert!(!sys.contains("grep tool"), "grep 指导要摘掉: {sys}");
        assert!(!sys.contains("Tokens prefixed with @"), "@ 路径说明要摘掉: {sys}");
        assert!(sys.contains("Track every background job id"), "后台任务段要保留: {sys}");
        assert!(sys.contains("Use cua to observe"), "CUA 段要保留: {sys}");
        assert_eq!(out["messages"][1]["content"], "请解释 @ 的用法", "user 内容不能动");

        // 国际版不做这套清洗。
        let mut d2 = Vec::new();
        let intl = build_upstream_body(&incoming, Edition::International, &mut d2);
        assert!(intl["messages"][0]["content"].as_str().unwrap().contains("Use the read tool"));
    }

    /// 普通系统提示词里的通用句子（没有 DSH 强特征）不能被误摘。
    #[test]
    fn strip_dsh_guidance_ignores_plain_prompts() {
        let plain = "You are a helpful assistant.\n\nRead a file before editing it unless you just created it.";
        assert!(strip_dsh_tool_guidance(plain).is_none(), "普通提示词应原样放行");
        assert!(strip_dsh_tool_guidance("Use the read tool to inspect files.").is_none(), "单句不是 DSH 部署指令");
        let only_tools = "Use the read tool - not shell commands like cat.\n\nUse the glob tool - not shell find.";
        assert!(strip_dsh_tool_guidance(only_tools).is_none(), "摘空时不能动");
    }

    #[test]
    fn upstream_body_keeps_params_and_sanitizes() {
        let incoming = json!({
            "model": "glm-5.3-flash",
            "temperature": 0.3,
            "messages": [{
                "role": "user",
                "content": [{ "type": "file", "file": { "file_id": "f_123" } }]
            }]
        });
        let mut degraded = Vec::new();
        // 用国内版：国际版会额外兜一条 system（见下面的专门测试），断言就对不上了。
        let body = build_upstream_body(&incoming, Edition::Domestic, &mut degraded);
        assert_eq!(body["model"], "glm-5.3-flash");
        assert_eq!(body["stream"], true);
        assert_eq!(body["temperature"], 0.3);
        // 国内版现在会先补一条官方 system 首行，用户消息顺延到 [1]。
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][1]["content"][0]["type"], "text");
        assert!(body["messages"][1]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("f_123"));
    }

    /// 思考字段：客户端没发时反代**不臆造** reasoning_effort；发了第三方拼写
    /// （`thinking` / `enable_thinking` / `chat_template_kwargs`）时，国内版要把
    /// 它翻译成官方唯一认识的 `reasoning_effort` 后删除原字段。
    #[test]
    fn upstream_body_normalizes_reasoning_fields_for_domestic() {
        let base = json!({
            "model": "deepseek-v4-pro",
            "messages": [{ "role": "user", "content": "hi" }]
        });
        let body = build_upstream_body(&base, Edition::Domestic, &mut Vec::new());
        for key in REASONING_PASSTHROUGH {
            assert!(
                body.get(*key).is_none(),
                "客户端没发 {key}，反代不该补：{body}"
            );
        }

        let incoming = json!({
            "model": "deepseek-v4-pro",
            "reasoning_effort": "max",
            "thinking": { "type": "enabled" },
            "enable_thinking": true,
            "chat_template_kwargs": { "enable_thinking": true },
            "messages": [{ "role": "user", "content": "hi" }]
        });
        let mut degraded = Vec::new();
        let body = build_upstream_body(&incoming, Edition::Domestic, &mut degraded);
        // 官方目录里 deepseek 只有 high，`max` 不是官方取值。
        assert_eq!(body["reasoning_effort"], "high");
        assert!(body.get("thinking").is_none(), "国内版不应发 thinking");
        assert!(
            body.get("enable_thinking").is_none(),
            "国内版不应发 enable_thinking"
        );
        assert!(
            body.get("chat_template_kwargs").is_none(),
            "国内版不应发 chat_template_kwargs"
        );
        assert_eq!(body["reasoning_summary"], "auto");
        assert_eq!(body["verbosity"], "high");
        assert_eq!(body["cache_retention"], "long");
        assert!(body["extra_vars"]["harnessMetadata"].is_string());
        assert_eq!(body["extra_vars"]["initiator"], "user");
        assert_eq!(body["extra_vars"]["interactionType"], "prompt");
        assert!(degraded.iter().any(|d| d.contains("max->high")));

        // 国际版保持原样透传（那边没有这套形状约束）。
        let intl = build_upstream_body(&incoming, Edition::International, &mut Vec::new());
        assert_eq!(intl["thinking"]["type"], "enabled");
        assert_eq!(intl["enable_thinking"], true);
        assert_eq!(intl["chat_template_kwargs"]["enable_thinking"], true);
    }

    /// `thinking:{type:"disabled"}` 要翻译成 `reasoning_effort:"none"`，
    /// 而不是删掉字段后让上游按默认（high）思考。
    #[test]
    fn upstream_body_maps_disabled_thinking_to_none() {
        let incoming = json!({
            "model": "deepseek-v4-pro",
            "thinking": { "type": "disabled" },
            "messages": [{ "role": "user", "content": "hi" }]
        });
        let body = build_upstream_body(&incoming, Edition::Domestic, &mut Vec::new());
        assert_eq!(body["reasoning_effort"], "none");
        assert!(body.get("thinking").is_none());
        assert!(body.get("reasoning_summary").is_none());
    }

    /// 国际版必须给「首条不是 system」的请求补一条 —— 不补会被上游整个拦掉
    /// （实测 `11128 first message is not system prompt`）。国内版不补、也不该补。
    #[test]
    fn international_gets_leading_system() {
        let incoming = json!({
            "model": "deepseek-v4.1-flash",
            "messages": [{ "role": "user", "content": "hi" }]
        });

        let mut degraded = Vec::new();
        let intl = build_upstream_body(&incoming, Edition::International, &mut degraded);
        assert_eq!(intl["messages"][0]["role"], "system", "国际版要兜一条 system");
        assert_eq!(intl["messages"][1]["role"], "user", "原来的消息要原样跟在后头");
        assert_eq!(intl["messages"].as_array().unwrap().len(), 2);
        assert!(degraded.contains(&"leading-system".to_string()), "要留痕");

        // 已经有 system 就不要再插
        let with_sys = json!({
            "model": "deepseek-v4.1-flash",
            "messages": [
                { "role": "system", "content": "s" },
                { "role": "user", "content": "hi" }
            ]
        });
        let body2 = build_upstream_body(&with_sys, Edition::International, &mut Vec::new());
        assert_eq!(body2["messages"].as_array().unwrap().len(), 2, "不该重复插");
        assert_eq!(body2["messages"][0]["content"], "s", "原有的 system 要保留");

        // 国内版：补官方 system 首行，用户消息内容不动。
        let dom = build_upstream_body(&incoming, Edition::Domestic, &mut Vec::new());
        assert_eq!(dom["messages"][0]["role"], "system");
        assert!(dom["messages"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with("This conversation is powered by"));
        assert_eq!(dom["messages"][1]["role"], "user");
        assert_eq!(dom["messages"].as_array().unwrap().len(), 2);
    }

    /// WorkBuddy 用自定义模型时会把显示名（`WB Switch 网关`）写进官方固定
    /// 首行；上游只认 `Hy4`，必须改写首行、保留正文。
    #[test]
    fn domestic_rewrites_custom_model_display_prefix() {
        let incoming = json!({
            "model": "hy4std",
            "messages": [
                {
                    "role": "system",
                    "content": "This conversation is powered by WB Switch 网关\n\nYour main goal is to follow the USER's instructions."
                },
                { "role": "user", "content": "hi" }
            ]
        });
        let mut degraded = Vec::new();
        let body = build_upstream_body(&incoming, Edition::Domestic, &mut degraded);
        assert_eq!(
            body["messages"][0]["content"],
            "This conversation is powered by Hy4\n\nYour main goal is to follow the USER's instructions."
        );
        assert!(degraded.contains(&"system-official-prefix-rewritten".to_string()));

        // 数组形态的 system content 也要改首块。
        let parts = json!({
            "model": "hy4std",
            "messages": [
                {
                    "role": "system",
                    "content": [
                        { "type": "text", "text": "This conversation is powered by WB Switch 网关\n\nbody" }
                    ]
                },
                { "role": "user", "content": "hi" }
            ]
        });
        let body = build_upstream_body(&parts, Edition::Domestic, &mut Vec::new());
        assert_eq!(
            body["messages"][0]["content"][0]["text"],
            "This conversation is powered by Hy4\n\nbody"
        );

        // 已经是官方首行时不动、也不留降级痕迹。
        let exact = json!({
            "model": "hy4std",
            "messages": [
                { "role": "system", "content": "This conversation is powered by Hy4\n\nbody" },
                { "role": "user", "content": "hi" }
            ]
        });
        let mut exact_degraded = Vec::new();
        let body = build_upstream_body(&exact, Edition::Domestic, &mut exact_degraded);
        assert_eq!(
            body["messages"][0]["content"],
            "This conversation is powered by Hy4\n\nbody"
        );
        assert!(!exact_degraded
            .iter()
            .any(|d| d.starts_with("system-official-prefix")));
    }

    /// 上游 `data.agents[].models[]` 形态。
    #[test]
    fn parse_model_ids_reads_agents() {
        let v = json!({
            "code": 0,
            "data": { "agents": [
                { "name": "a", "models": ["glm-5.3", "kimi-k3-1"] },
                { "name": "b", "models": ["glm-5.3", "deepseek-v4-pro"] }
            ]}
        });
        // 去重且保序
        assert_eq!(parse_model_ids_raw(&v), vec!["glm-5.3", "kimi-k3-1", "deepseek-v4-pro"]);
    }

    /// 上游的另一种形态：`{data:[{id}]}`（OpenAI 风格）。
    #[test]
    fn parse_model_ids_reads_openai_list() {
        let v = json!({ "object": "list", "data": [ {"id": "auto"}, {"id": "glm-5.3"} ] });
        assert_eq!(parse_model_ids_raw(&v), vec!["auto", "glm-5.3"]);
    }

    /// 拉不到就是空 —— 不再退回内置兜底（那会让客户端以为有这些模型，
    /// 实际发过去照样 404，不如让调用方把失败原因报出来）。
    #[test]
    fn parse_model_ids_raw_returns_empty_when_nothing() {
        assert!(parse_model_ids_raw(&json!({})).is_empty());
        assert!(parse_model_ids_raw(&json!({"data": {"agents": []}})).is_empty());
    }

    /// `/v3/config` 鉴权后的真机形状：`data.models` 是带能力字段的全量目录，
    /// `data.agents[].models` 才是客户端菜单。菜单优先，且不能把 auto / 生图带进来。
    #[test]
    fn parse_v3_config_prefers_menu_and_keeps_capabilities() {
        let v = json!({
            "code": 0,
            "data": {
                "models": [
                    {"id": "glm-5.3", "name": "GLM 5.3", "maxInputTokens": 131072,
                     "maxOutputTokens": 8192, "supportsToolCall": true, "supportsReasoning": true},
                    {"id": "glm-5.3-x", "maxOutputTokens": 4096},
                    {"id": "auto"},
                    {"id": "image-x", "tags": ["text-to-image"]},
                    {"id": "disabled-one", "disabled": true}
                ],
                "agents": [
                    {"name": "cli", "models": ["glm-5.3", "glm-5.3-x", "auto", "image-x", "disabled-one"]}
                ]
            }
        });
        let (ids, meta) = parse_v3_config_models(&v);
        assert_eq!(ids, vec!["glm-5.3", "glm-5.3-x"]);
        assert_eq!(meta["glm-5.3"].name.as_deref(), Some("GLM 5.3"));
        assert_eq!(meta["glm-5.3"].context_length, Some(131072));
        assert_eq!(meta["glm-5.3"].max_output_tokens, Some(8192));
        assert_eq!(meta["glm-5.3"].supports_tool_call, Some(true));
        assert_eq!(meta["glm-5.3"].supports_reasoning, Some(true));
        assert!(meta_says_non_chat(&meta, "image-x"));
        assert!(meta_says_non_chat(&meta, "disabled-one"));
    }

    /// 上游没下发 `agents`（老版本 / 未鉴权的精简配置）时退回全量目录；
    /// 连目录也没有就必须空，不能编造模型。
    #[test]
    fn parse_v3_config_falls_back_to_catalog() {
        let v = json!({
            "data": {"models": [{"modelId": "hy3"}, {"model": "kimi-k3"}]}
        });
        let (ids, _) = parse_v3_config_models(&v);
        assert_eq!(ids, vec!["hy3", "kimi-k3"]);
        let (empty, _) = parse_v3_config_models(&json!({"code": 0, "data": {"models": null}}));
        assert!(empty.is_empty());
    }

    /// 企业端点：`/console` 与 `/v2` 的 `agents[].models[]` + 带字段的 `data.models[]`。
    #[test]
    fn parse_enterprise_models_reads_both_shapes() {
        let v = json!({
            "code": 0,
            "data": {
                "models": [
                    {"id": "deepseek-v4.1-flash", "maxOutputTokens": 16384, "supportsImages": false},
                    {"id": "completion-only", "maxOutputTokens": 128}
                ],
                "agents": [
                    {"name": "cli", "models": ["deepseek-v4.1-flash", "completion-only", "auto-chat"]}
                ]
            }
        });
        let (ids, meta) = parse_enterprise_models(&v);
        assert_eq!(ids, vec!["deepseek-v4.1-flash"]);
        assert_eq!(meta["deepseek-v4.1-flash"].max_output_tokens, Some(16384));
        assert_eq!(meta["deepseek-v4.1-flash"].supports_images, Some(false));
    }

    /// 两路目录合并：主路在前，副路只补缺，能力字段不丢。
    #[test]
    fn merge_model_catalogs_keeps_order_and_meta() {
        let mut meta = HashMap::new();
        meta.insert("a".into(), ModelMeta { context_length: Some(1), ..Default::default() });
        let primary = EditionModels {
            ids: vec!["a".into()],
            meta,
            source: "v3/config".into(),
            source_url: "https://example.test/v3/config".into(),
        };
        let mut meta2 = HashMap::new();
        meta2.insert("b".into(), ModelMeta { context_length: Some(2), ..Default::default() });
        let other = EditionModels {
            ids: vec!["a".into(), "b".into()],
            meta: meta2,
            source: "企业端点 /v2/enterprises/personal/models".into(),
            source_url: "https://example.test/v2/enterprises/personal/models".into(),
        };
        let merged = merge_model_catalog(primary, other);
        assert_eq!(merged.ids, vec!["a", "b"]);
        assert_eq!(merged.meta["a"].context_length, Some(1));
        assert_eq!(merged.meta["b"].context_length, Some(2));
        assert!(merged.source.contains("v3/config"));
        assert!(merged.source.contains("企业端点"));
    }

    /// `/v1/models` 只透出上游真的下发的字段，没给能力的一律不写。
    #[test]
    fn model_json_omits_missing_capabilities() {
        let bare = model_json("glm-5.3", Edition::Domestic, None);
        assert_eq!(bare["id"], "glm-5.3");
        assert_eq!(bare["owned_by"], "workbuddy-cn");
        assert!(bare.get("context_length").is_none());
        let meta = ModelMeta {
            context_length: Some(8192),
            supports_tool_call: Some(false),
            ..Default::default()
        };
        let rich = model_json("hy3", Edition::International, Some(&meta));
        assert_eq!(rich["context_length"], 8192);
        assert_eq!(rich["supports_tool_call"], false);
        assert_eq!(rich["owned_by"], "workbuddy-intl");
        assert!(rich.get("max_output_tokens").is_none());
        assert!(rich.get("credits").is_none());
        assert!(rich.get("free").is_none());
    }

    /// 免费标只来自上游 credits == "x0.00" 与已知零扣费历史 ID；收费模型不误标。
    #[test]
    fn model_json_marks_free_models_without_changing_existing_fields() {
        let free_meta = model_entry_meta(&json!({
            "name": "Hy4.1 Flash Free",
            "credits": "x0.00",
            "maxInputTokens": 128000
        }));
        assert_eq!(free_meta.credits.as_deref(), Some("x0.00"));
        let free = model_json("hy4.1-flash", Edition::Domestic, Some(&free_meta));
        assert_eq!(free["credits"], "x0.00");
        assert_eq!(free["free"], true);
        assert_eq!(free["name"], "Hy4.1 Flash Free");
        assert_eq!(free["context_length"], 128000);
        assert_eq!(free["owned_by"], "workbuddy-cn");

        let paid_meta = model_entry_meta(&json!({"credits": "x0.03"}));
        let paid = model_json("hy4.1-flash-paid", Edition::Domestic, Some(&paid_meta));
        assert_eq!(paid["credits"], "x0.03");
        assert!(paid.get("free").is_none());

        // 历史零扣费 ID 即使目录没给 credits，也只补 free 标记，不伪造 credits。
        let legacy = model_json("hy4-flash-free", Edition::Domestic, None);
        assert_eq!(legacy["free"], true);
        assert!(legacy.get("credits").is_none());
    }

    /// 折扣倍率按 Asia/Shanghai 当前时刻生效，跨午夜时段与过期活动都不误算。
    #[test]
    fn model_json_effective_credits_respects_schedule() {
        let config = json!({
            "data": {
                "models": [{"id": "glm-5.2", "credits": "x0.79"}],
                "modelPromotions": [
                    {
                        "id": "night", "enabled": true, "priority": 100,
                        "discount": {"factor": 0.5, "discountedCredits": "0.50x"},
                        "modelIds": ["glm-5.2"],
                        "schedule": {"timezone": "Asia/Shanghai", "daily": [{"start": "23:00", "end": "7:50"}]}
                    },
                    {
                        "id": "expired", "enabled": true, "priority": 200,
                        "discount": {"factor": 0.2},
                        "modelIds": ["glm-5.2"],
                        "schedule": {
                            "timezone": "Asia/Shanghai",
                            "validFrom": "2026-10-02T00:00:00+08:00",
                            "validUntil": "2026-10-08T00:00:00+08:00"
                        }
                    }
                ]
            }
        });
        let (_, meta) = parse_v3_config_models(&config);
        let m = &meta["glm-5.2"];
        let cn = |h, min| {
            chrono::DateTime::parse_from_rfc3339(&format!("2026-12-25T{h:02}:{min:02}:00+08:00"))
                .unwrap()
        };
        assert_eq!(active_promotion_factor(&m.promotions, &cn(23, 30)), 0.5);
        assert_eq!(active_promotion_factor(&m.promotions, &cn(2, 0)), 0.5);
        assert_eq!(active_promotion_factor(&m.promotions, &cn(12, 0)), 1.0);
        assert_eq!(apply_credits_factor("x0.79", 0.5).as_deref(), Some("x0.40"));
        assert_eq!(apply_credits_factor("x0.79", 1.0).as_deref(), Some("x0.79"));
        assert_eq!(apply_credits_factor("x0.00", 0.0).as_deref(), Some("x0.00"));
    }

    /// 纯文案促销（无 discount.factor）不猜测估算倍率，只透出官方说明；带 factor 的才折算。
    #[test]
    fn model_json_promotion_copy_only_does_not_guess_discount() {
        let config = json!({
            "data": {
                "models": [
                    {"id": "some-model", "credits": "x0.11"},
                    {"id": "glm-5.2", "credits": "x0.79"}
                ],
                "modelPromotions": [
                    {
                        "id": "any-copy-only-promo", "enabled": true, "priority": 50,
                        "badge": {"label": "夜间折扣"},
                        "modelIds": ["some-model"],
                        "hover": {"textZh": "周一至周五 09:00–12:00、14:00–18:00 属高峰原价，非高峰期积分5折"},
                        "schedule": {"timezone": "Asia/Shanghai", "daily": [{"start": "0:00", "end": "23:59"}]}
                    },
                    {
                        "id": "glm-52-night-discount-202607", "enabled": true, "priority": 100,
                        "discount": {"factor": 0.5, "discountedCredits": "0.50x"},
                        "modelIds": ["glm-5.2"],
                        "schedule": {"timezone": "Asia/Shanghai", "daily": [{"start": "23:00", "end": "7:50"}]}
                    }
                ]
            }
        });
        let (_, meta) = parse_v3_config_models(&config);
        let cn = |h, min| {
            chrono::DateTime::parse_from_rfc3339(&format!("2026-12-25T{h:02}:{min:02}:00+08:00"))
                .unwrap()
        };
        let copy = &meta["some-model"];
        assert_eq!(active_promotion_factor(&copy.promotions, &cn(12, 30)), 1.0);
        let item = model_json("some-model", Edition::Domestic, Some(copy));
        assert_eq!(item["credits"], "x0.11");
        assert_eq!(item["effective_credits"], "x0.11");
        assert!(item.get("effective_source").is_none());
        assert_eq!(item["promotion_label"], "夜间折扣");
        assert_eq!(item["promotion_numeric"], false);
        assert!(item["promotion_hint"].as_str().unwrap().contains("非高峰期积分5折"));
        // 官方数值折扣按 schedule 生效（model_json 内部读真实时钟，这里直接测时段判定）
        let glm = &meta["glm-5.2"];
        assert_eq!(active_promotion_factor(&glm.promotions, &cn(23, 30)), 0.5);
        assert_eq!(active_promotion_factor(&glm.promotions, &cn(12, 0)), 1.0);
        assert_eq!(apply_credits_factor("x0.79", 0.5).as_deref(), Some("x0.40"));
    }

    /// 别名是精确匹配：大小写不同、没配、空目标都原样透传，避免把客户端模型名悄悄改掉。
    #[test]
    fn model_alias_resolution_is_exact() {
        let mut aliases = HashMap::new();
        aliases.insert("gpt-4o".into(), " deepseek-v4.1-flash ".into());
        aliases.insert("empty".into(), "  ".into());
        assert_eq!(resolve_model_alias(&aliases, "gpt-4o"), "deepseek-v4.1-flash");
        assert_eq!(resolve_model_alias(&aliases, "GPT-4O"), "GPT-4O");
        assert_eq!(resolve_model_alias(&aliases, "empty"), "empty");
        assert_eq!(resolve_model_alias(&aliases, "hy3"), "hy3");
    }

    /// 别名在目录里单列一条，能力字段跟目标模型走，`alias_of` 标明真名。
    #[test]
    fn model_list_item_marks_alias() {
        let mut aliases = HashMap::new();
        aliases.insert("gpt-4o".into(), "deepseek-v4.1-flash".into());
        let mut meta = HashMap::new();
        meta.insert(
            "deepseek-v4.1-flash".into(),
            ModelMeta {
                context_length: Some(65536),
                ..Default::default()
            },
        );
        let item = model_list_item("gpt-4o", Edition::Domestic, &meta, &aliases);
        assert_eq!(item["id"], "gpt-4o");
        assert_eq!(item["alias_of"], "deepseek-v4.1-flash");
        assert_eq!(item["context_length"], 65536);
        assert_eq!(item["owned_by"], "workbuddy-cn");

        let plain = model_list_item("hy3", Edition::Domestic, &meta, &aliases);
        assert!(plain.get("alias_of").is_none());
        assert!(plain.get("context_length").is_none());
    }

    #[test]
    fn api_key_model_allow_list_matches_globs() {
        let e = ApiKeyEntry {
            key: "k".into(),
            note: String::new(),
            models: vec!["deepseek*".into(), "*flash".into(), "glm-5.3".into()],
        };
        assert!(model_allowed(Some(&e), "deepseek-v4.1-flash"));
        assert!(model_allowed(Some(&e), "hy3-flash"));
        assert!(model_allowed(Some(&e), "glm-5.3"));
        assert!(!model_allowed(Some(&e), "kimi-k3"));
        // 空列表 = 不限；主 key / 匿名（None）= 不限
        let open = ApiKeyEntry::default();
        assert!(model_allowed(Some(&open), "kimi-k3"));
        assert!(model_allowed(None, "kimi-k3"));
    }

    #[test]
    fn credit_floor_skips_low_balance_accounts() {
        let mut bal: HashMap<String, f64> = HashMap::new();
        bal.insert("u1".to_string(), 48.0);
        bal.insert("u2".to_string(), 500.0);
        assert!(below_floor(Some(&bal), "u1", 100.0), "余额低于阈值应跳过");
        assert!(!below_floor(Some(&bal), "u2", 100.0));
        assert!(!below_floor(Some(&bal), "u3", 100.0), "未知余额不拦");
        assert!(!below_floor(Some(&bal), "u1", 0.0), "阈值 0 = 关闭");
        assert!(!below_floor(None, "u1", 100.0));
    }

    /// 端到端：真实走 `router` → `chat_completions` → 假上游（本地 TcpListener），
    /// 验证 ①临期优先顺序真的影响选号；②60004 用满后自动换号重试、且只冻该模型。
    ///
    /// 隔离：`WB_SWITCH_HOME_OVERRIDE` 把账号库/配置/快照全部指到临时目录；
    /// `WB_SWITCH_DISABLE_DEVICE_TOKEN` / `WB_SWITCH_DISABLE_NODE_BRIDGE` 关掉外部依赖；
    /// `WB_SWITCH_TEST_CHAT_ENDPOINT` 把 chat 出站指向本地假上游（仅 debug 构建生效）。
    /// 这些变量是进程级的，所以本模块的用例由自己的一把锁串行执行，
    /// 并在进入沙箱时先清掉网络桥缓存（避免复用别的并行用例留下的桥）。
    mod e2e {
        use super::*;
        use std::io::{Read as _, Write as _};

        // 这些用例会改进程级环境变量（见 `enter_sandbox`），所以串行执行。
        static E2E_RUN_LOCK: Mutex<()> = Mutex::new(());
        use std::net::TcpListener;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
        use std::sync::{Arc, Mutex};

        const CHAT_PATH: &str = "/v2/chat/completions";
        /// 假上游对「已经用满的模型」回这个：带 60004 与未来重置时刻。
        const RATE_LIMITED_BODY: &str = r#"{"message":"{\"code\":60004,\"msg\":\"您的使用量已超出频率限制，将在 2099-01-01 10:00:00 UTC+8 重置，您也可以切换其他模型继续使用。\",\"requestId\":\"req-60004\"}","type":"upstream_error"}"#;
        const COMPLETED_BODY: &str = "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"}}]}\n\ndata: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1,\"total_tokens\":2}}\n\ndata: [DONE]\n\n";

        /// 假上游剧本：某个 `(模型, access_token)` 从第 N 次调用起回 429/60004；其余回 200 SSE。
        #[derive(Clone, Default)]
        struct UpstreamScript {
            limit_after: std::collections::HashMap<(String, String), usize>,
            hits: Arc<Mutex<Vec<(String, String)>>>,
        }

        struct Sandbox {
            home: PathBuf,
            upstream: TcpListener,
            stop: Arc<AtomicBool>,
            script: UpstreamScript,
        }

        impl Drop for Sandbox {
            fn drop(&mut self) {
                self.stop.store(true, AtomicOrdering::SeqCst);
            }
        }

        impl Sandbox {
            fn new() -> Self {
                let home = std::env::temp_dir().join(format!(
                    "wb-proxy-e2e-{}-{}",
                    std::process::id(),
                    uuid::Uuid::new_v4()
                ));
                std::fs::create_dir_all(home.join(".wb-switch")).unwrap();
                let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
                let stop = Arc::new(AtomicBool::new(false));
                let script = UpstreamScript::default();
                Self { home, upstream, stop, script }
            }

            fn base_url(&self) -> String {
                format!("http://{}", self.upstream.local_addr().unwrap())
            }

            fn accounts_path(&self) -> PathBuf {
                self.home.join(".wb-switch").join("accounts.json")
            }

            fn proxy_config_path(&self) -> PathBuf {
                self.home.join(".wb-switch").join("proxy.json")
            }

            fn snapshot_path(&self) -> PathBuf {
                self.home.join(".wb-switch").join("expiry_priority_state.domestic.json")
            }

            fn write_accounts(&self, accounts: &[Value]) {
                std::fs::write(self.accounts_path(), serde_json::to_string(accounts).unwrap()).unwrap();
            }

            fn write_proxy_config(&self, enabled: bool, deadline: &str, accounts: &[&str]) {
                let cfg = json!({
                    "domestic": {
                        "enabled": true,
                        "listen": "127.0.0.1:0",
                        "api_key": "",
                        "api_keys": [],
                        "accounts": accounts,
                        "extra_models": ["expiry-independent-model"],
                        "aliases": {},
                        "min_credits": 0.0,
                        "expiry_priority": { "enabled": enabled, "deadline": deadline },
                    },
                    "international": { "enabled": false, "expiry_priority": { "enabled": false, "deadline": "" } },
                });
                std::fs::write(self.proxy_config_path(), serde_json::to_string(&cfg).unwrap()).unwrap();
            }

            fn write_snapshot(&self, deadline: &str, order: &[&str]) {
                let now = now_ms_i64();
                // 写入顺序故意按 `order`（排在前面的排前面），并且每个桶写不同总量
                // （前面的给更大份额，如 30/20/10）：这样无论实现按写入顺序稳定保序、
                // 还是同分时按 account_id 兜底，都不会把顺序「巧合地」弄反。
                let accounts: Vec<Value> = order
                    .iter()
                    .enumerate()
                    .map(|(i, uid)| {
                        json!({
                            "account_id": uid,
                            "account_name": uid,
                            "buckets": [{
                                "day": 1_893_456_000_000i64,
                                "earliest_expire_at": now + 86_400_000,
                                "total": 30.0 - i as f64 * 10.0,
                                "packages": [],
                            }],
                            "total_expiring": 30.0 - i as f64 * 10.0,
                            "earliest_expire_at": now + 86_400_000,
                        })
                    })
                    .collect();
                let state = json!({
                    "scanned_at": now,
                    "deadline": deadline,
                    "key": format!("domestic:{deadline}"),
                    "accounts": accounts,
                });
                std::fs::write(self.snapshot_path(), serde_json::to_string(&state).unwrap()).unwrap();
            }

            /// 接收一个假上游请求并按其剧本回包（在后台线程里完成，避免阻塞调用方）。
            fn serve_one(&self) {
                let _ = self.upstream.set_nonblocking(false);
                let script = self.script.clone();
                let listener = self.upstream.try_clone().unwrap();
                std::thread::spawn(move || {
                    let Ok((mut stream, _)) = listener.accept() else { return };
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(10)));
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut header_end: Option<usize> = None;
                    let mut body_len: Option<usize> = None;
                    loop {
                        match stream.read(&mut tmp) {
                            Ok(0) => break,
                            Ok(n) => {
                                buf.extend_from_slice(&tmp[..n]);
                                if header_end.is_none() {
                                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                        header_end = Some(pos + 4);
                                        let head = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
                                        body_len = head
                                            .lines()
                                            .find_map(|l| l.strip_prefix("content-length:"))
                                            .and_then(|v| v.trim().parse::<usize>().ok());
                                    }
                                }
                                if let (Some(h), Some(l)) = (header_end, body_len) {
                                    if buf.len() >= h + l {
                                        break;
                                    }
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let Some(h) = header_end else { return };
                    let head_text = String::from_utf8_lossy(&buf[..h]).to_string();
                    let body = &buf[h..];
                    let path = head_text
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("");
                    let authorization = head_text
                        .lines()
                        .find_map(|l| {
                            let lower = l.to_ascii_lowercase();
                            lower
                                .strip_prefix("authorization:")
                                .map(|_| l["authorization:".len()..].trim().to_string())
                        })
                        .unwrap_or_default();
                    let model = serde_json::from_slice::<Value>(body)
                        .ok()
                        .and_then(|v| v.get("model").and_then(Value::as_str).map(str::to_string))
                        .unwrap_or_default();
                    let token = authorization.trim_start_matches("Bearer ").trim().to_string();
                    if path != CHAT_PATH {
                        let _ = write_response(&mut stream, 404, "application/json", "{\"error\":\"not found\"}");
                        return;
                    }
                    let hits_for_key = {
                        let mut hits = script.hits.lock().unwrap();
                        hits.push((model.clone(), token.clone()));
                        hits.iter().filter(|(m, t)| m == &model && t == &token).count()
                    };
                    let threshold = script.limit_after.get(&(model.clone(), token.clone())).copied();
                    if threshold.is_some_and(|t| hits_for_key >= t) {
                        let _ = write_response(&mut stream, 429, "application/json", RATE_LIMITED_BODY);
                        return;
                    }
                    let _ = write_response(&mut stream, 200, "text/event-stream", COMPLETED_BODY);
                });
            }
        }

        fn write_response(
            stream: &mut std::net::TcpStream,
            status: u16,
            content_type: &str,
            body: &str,
        ) -> std::io::Result<()> {
            let reason = match status {
                200 => "OK",
                429 => "Too Many Requests",
                _ => "Error",
            };
            let head = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes())?;
            stream.write_all(body.as_bytes())?;
            stream.flush()
        }

        struct EnvGuard {
            key: &'static str,
            old: Option<std::ffi::OsString>,
        }

        impl EnvGuard {
            fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
                let old = std::env::var_os(key);
                std::env::set_var(key, value);
                Self { key, old }
            }
        }

        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match self.old.take() {
                    Some(v) => std::env::set_var(self.key, v),
                    None => std::env::remove_var(self.key),
                }
            }
        }

        static ENV_LOCK: Mutex<()> = Mutex::new(());

        struct SandboxGuard {
            _run_lock: std::sync::MutexGuard<'static, ()>,
            _lock: std::sync::MutexGuard<'static, ()>,
            _envs: Vec<EnvGuard>,
        }

        fn enter_sandbox(sandbox: &Sandbox) -> SandboxGuard {
            // 先拿本模块的串行锁（多个 e2e 用例互斥），再锁 `mod tests` 的全局互斥。
            let run_lock = E2E_RUN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            // 别的并行用例期间可能已经把网络桥 / 设备令牌的缓存建起来了；
            // 这里先清掉，确保本用例用的是「禁用 + 本地假上游」这条路径。
            block_on(super::super::super::node_bridge::reset_for_test());
            let envs = vec![
                EnvGuard::set("WB_SWITCH_HOME_OVERRIDE", &sandbox.home),
                EnvGuard::set("WB_SWITCH_TEST_CHAT_ENDPOINT", sandbox.base_url()),
                EnvGuard::set("WB_SWITCH_DISABLE_DEVICE_TOKEN", "1"),
                EnvGuard::set("WB_SWITCH_DISABLE_NODE_BRIDGE", "1"),
            ];
            SandboxGuard { _run_lock: run_lock, _lock: lock, _envs: envs }
        }

        fn account(uid: &str, token: &str) -> Value {
            let now = now_ms_i64();
            json!({
                "id": format!("id-{uid}"),
                "uid": uid,
                "nickname": format!("昵称-{uid}"),
                "email": format!("{uid}@example.com"),
                "domain": "www.codebuddy.cn",
                "edition": "domestic",
                "access_token": token,
                "refresh_token": format!("rt-{uid}"),
                "expiresAt": now + 24 * 60 * 60 * 1000,
                "needs_relogin": false,
            })
        }

        fn chat_body(model: &str, user_text: &str) -> String {
            json!({
                "model": model,
                "stream": false,
                "messages": [
                    {"role": "system", "content": "You are a helpful assistant."},
                    {"role": "user", "content": user_text},
                ]
            })
            .to_string()
        }

        /// 把一条聊天请求经**真实 HTTP 栈**打到 `router(state)`（axum::serve 起在本机
        /// 临时端口上），返回 (status, body)。
        ///
        /// 不走 `tower::ServiceExt::oneshot`：workspace 没有 tower 直接依赖，离线环境
        /// 也不便加，而 `axum::serve` 本身就是正式的 HTTP 服务路径。
        async fn post_chat_via_http(base_url: &str, body: &str) -> (u16, String) {
            let client = reqwest::Client::builder().build().unwrap();
            let resp = client
                .post(format!("{base_url}/v1/chat/completions"))
                .header("content-type", "application/json")
                .body(body.to_string())
                .send()
                .await
                .unwrap();
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap();
            (status, text)
        }

        /// 把 `router(state)` 用 `axum::serve` 起在本机随机端口，返回 (base_url, shutdown)。
        async fn serve_router(router: Router) -> (String, tokio::sync::oneshot::Sender<()>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let (tx, rx) = tokio::sync::oneshot::channel::<()>();
            tokio::spawn(async move {
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(async move {
                        let _ = rx.await;
                    })
                    .await;
            });
            (format!("http://{addr}"), tx)
        }

        fn build_router() -> (Router, Arc<Pool>) {
            let cfg = load_proxy_config();
            let pool = Arc::new(Pool::new(eligible_accounts(&cfg)));
            let state = AppState {
                cfg: Arc::new(cfg.clone()),
                pool: Arc::clone(&pool),
                edition: Edition::Domestic,
                endpoint: Arc::new(cfg.endpoint(Edition::Domestic).clone()),
            };
            (router(state), pool)
        }

        fn block_on<F: std::future::Future>(future: F) -> F::Output {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(future)
        }

        #[test]
        fn expiry_priority_orders_pick_and_60004_rotates_to_next_account() {
            let mut sandbox = Sandbox::new();
            let _guard = enter_sandbox(&sandbox);
            sandbox.write_accounts(&[account("a", "tok-a"), account("b", "tok-b")]);
            sandbox.write_proxy_config(false, "", &["a", "b"]);

            // ---------- ① 关着临期优先：轮转先打 a ----------
            block_on(async {
                let (router, _pool) = build_router();
                let (base, _shutdown) = serve_router(router).await;
                sandbox.serve_one();
                let (status, body) = post_chat_via_http(&base, &chat_body("glm-5.3", "hi-1")).await;
                assert_eq!(status, 200, "关开关时首个请求应成功: {body}");
                let hits = sandbox.script.hits.lock().unwrap().clone();
                assert_eq!(hits.len(), 1, "只应打一次上游");
                assert_eq!(hits[0].1, "tok-a", "关开关时按原轮转先打 a");
            });

            // ---------- ② 开临期优先：快照里 b 排第一 → 先打 b ----------
            sandbox.script.hits.lock().unwrap().clear();
            sandbox.write_proxy_config(true, "2099-01-10", &["a", "b"]);
            sandbox.write_snapshot("2099-01-10", &["b", "a"]);
            block_on(async {
                let (router, _pool) = build_router();
                let (base, _shutdown) = serve_router(router).await;
                sandbox.serve_one();
                let (status, body) = post_chat_via_http(&base, &chat_body("glm-5.3", "hi-2")).await;
                assert_eq!(status, 200, "开临期优先后应成功: {body}");
                let hits = sandbox.script.hits.lock().unwrap().clone();
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].1, "tok-b", "临期优先应让快照第一的 b 先服务");
            });

            // ---------- ③ 60004：b 的模型用满 → 自动换号 a 重试成功 ----------
            // 关掉临期优先，让轮转顺序稳定为 [a, b]（cursor=0 起）。
            sandbox.write_proxy_config(false, "", &["a", "b"]);
            sandbox.script.hits.lock().unwrap().clear();
            sandbox
                .script
                .limit_after
                .insert(("glm-5.3".to_string(), "tok-b".to_string()), 1);
            block_on(async {
                let (router, pool) = build_router();
                let (base, _shutdown) = serve_router(router).await;

                // 第 1 次：轮转到 a → 200。
                sandbox.serve_one();
                let (status, _body) = post_chat_via_http(&base, &chat_body("glm-5.3", "warmup")).await;
                assert_eq!(status, 200, "热身应成功");

                // 第 2 次：轮转到 b → 429/60004 → 自动换号 a → 200。
                sandbox.serve_one(); // b 的 429
                sandbox.serve_one(); // a 的 200
                let hits_before = sandbox.script.hits.lock().unwrap().len();
                let (status, body) = post_chat_via_http(&base, &chat_body("glm-5.3", "need-rotate")).await;
                assert_eq!(status, 200, "60004 后应换号成功: {body}");
                let hits = sandbox.script.hits.lock().unwrap().clone();
                assert_eq!(hits.len(), hits_before + 2, "应打两次上游（b 429 → a 200）: {hits:?}");
                assert_eq!(hits[hits.len() - 2].1, "tok-b", "先打 b");
                assert_eq!(hits[hits.len() - 1].1, "tok-a", "60004 后自动换到 a");
                // b 的该模型被冻结（天级）；账号级 120s 冷却也在。
                let cooling = pool.cooling_for("b", Edition::Domestic).unwrap_or(0);
                assert!(cooling > 60_000, "b 的模型 60004 冻结应生效: {cooling}ms");

                // 第 3 次同模型请求：b 被跳过，直接打 a。
                sandbox.serve_one();
                let (status, _body) = post_chat_via_http(&base, &chat_body("glm-5.3", "after-freeze")).await;
                assert_eq!(status, 200, "冻结后同模型仍能由 a 服务");
                 let hits = sandbox.script.hits.lock().unwrap().clone();
                assert_eq!(hits.last().unwrap().1, "tok-a", "冻结 b 后同模型直接走 a");
            });
        }

        /// 免费模型不受临期优先约束、只看每日用量限流：
        /// 前 3 个账号都 60004 后，应继续换到第 4 个账号成功；付费模型仍最多换 3 个号。
        #[test]
        fn free_model_60004_rotates_through_all_accounts() {
            let mut sandbox = Sandbox::new();
            let _guard = enter_sandbox(&sandbox);
            sandbox.write_accounts(&[
                account("a", "tok-a"),
                account("b", "tok-b"),
                account("c", "tok-c"),
                account("d", "tok-d"),
            ]);
            sandbox.write_proxy_config(false, "", &["a", "b", "c", "d"]);

            let free_model = "hy4.1-flash-free";
            for tok in ["tok-a", "tok-b", "tok-c"] {
                sandbox
                    .script
                    .limit_after
                    .insert((free_model.to_string(), tok.to_string()), 0);
            }
            for _ in 0..4 {
                sandbox.serve_one();
            }
            block_on(async {
                let (router, _pool) = build_router();
                let (base, _shutdown) = serve_router(router).await;
                let (status, body) =
                    post_chat_via_http(&base, &chat_body(free_model, "free-all")).await;
                assert_eq!(
                    status, 200,
                    "免费模型应越过前 3 个 60004 账号继续用第 4 个: {body}"
                );
                let hits = sandbox.script.hits.lock().unwrap().clone();
                assert_eq!(hits.len(), 4, "应依次试完 4 个账号: {hits:?}");
                assert_eq!(hits.last().unwrap().1, "tok-d");
            });

            // 付费模型仍维持 3 个账号的预算（初始 + 2 次重试）。
            let paid = "glm-5.3";
            for tok in ["tok-a", "tok-b", "tok-c"] {
                sandbox
                    .script
                    .limit_after
                    .insert((paid.to_string(), tok.to_string()), 0);
            }
            for _ in 0..3 {
                sandbox.serve_one();
            }
            block_on(async {
                let (router, _pool) = build_router();
                let (base, _shutdown) = serve_router(router).await;
                let (status, _body) = post_chat_via_http(&base, &chat_body(paid, "paid-cap")).await;
                assert_eq!(status, 429, "付费模型不应串遍所有账号");
                let hits = sandbox.script.hits.lock().unwrap().clone();
                assert_eq!(hits.len(), 7, "付费模型只应打 3 次: {hits:?}");
            });
        }

        /// 免费模型的选号顺序绕过临期优先；目录 `credits=x0.00` 能正确识别为免费模型。
        #[test]
        fn free_model_detection_and_selection_bypass_expiry_priority() {
            let mut sandbox = Sandbox::new();
            let _guard = enter_sandbox(&sandbox);
            sandbox.write_accounts(&[
                account("a", "tok-a"),
                account("b", "tok-b"),
                account("c", "tok-c"),
            ]);
            sandbox.write_proxy_config(true, "2099-01-10", &["a", "b", "c"]);
            sandbox.write_snapshot("2099-01-10", &["b", "c"]);

            let catalog = EditionModels {
                ids: vec!["hy4.1-flash".into(), "glm-5.3".into()],
                meta: HashMap::from([
                    (
                        "hy4.1-flash".into(),
                        ModelMeta {
                            credits: Some("x0.00".into()),
                            ..ModelMeta::default()
                        },
                    ),
                    (
                        "glm-5.3".into(),
                        ModelMeta {
                            credits: Some("x0.69".into()),
                            ..ModelMeta::default()
                        },
                    ),
                ]),
                source: "test".into(),
                source_url: String::new(),
            };
            store_models_cache(Edition::Domestic, &catalog);
            assert!(is_free_model(Edition::Domestic, "hy4.1-flash"));
            assert!(is_free_model(Edition::Domestic, "hy4.1-flash-free"));
            assert!(!is_free_model(Edition::Domestic, "glm-5.3"));
            assert!(sandbox
                .home
                .join(".wb-switch")
                .join(FREE_MODELS_FILE)
                .exists());

            let pool = Arc::new(Pool::new(eligible_accounts(&load_proxy_config())));
            let paid = pool
                .pick_excluding(Some(Edition::Domestic), Some("glm-5.3"), None, 0.0, None, false)
                .expect("付费模型应选号");
            assert_eq!(paid.uid(), "b", "付费模型按临期快照首位选号");
            drop(paid);
            pool.cursor.store(0, Ordering::Relaxed);
            let free = pool
                .pick_excluding(
                    Some(Edition::Domestic),
                    Some("hy4.1-flash"),
                    None,
                    0.0,
                    None,
                    true,
                )
                .expect("免费模型应选号");
            assert_eq!(free.uid(), "a", "免费模型绕过临期顺序、按全池轮转选号");
        }

        /// 回归：旧快照把 `accounts.json` 的本地 `id`（如 `id-b`）当作 `account_id`，
        /// 与选号池的 `uid` 不一致；读快照时须归一化为 uid，否则临期顺序静默失效。
        #[test]
        fn legacy_snapshot_local_id_still_matches_uid_pool() {
            let sandbox = Sandbox::new();
            let _guard = enter_sandbox(&sandbox);
            sandbox.write_accounts(&[account("a", "tok-a"), account("b", "tok-b")]);
            sandbox.write_proxy_config(true, "2099-01-10", &["a", "b"]);
            let now = crate::modules::config::now_ms();
            let state = json!({
                "scanned_at": now,
                "deadline": "2099-01-10",
                "key": "domestic:2099-01-10",
                "accounts": [
                    {
                        "account_id": "id-b", "account_name": "b",
                        "buckets": [{"day": 1_893_456_000_000i64, "earliest_expire_at": now + 86_400_000, "total": 100.0, "packages": []}],
                        "total_expiring": 100.0, "earliest_expire_at": now + 86_400_000,
                    },
                    {
                        "account_id": "id-a", "account_name": "a",
                        "buckets": [{"day": 1_893_456_000_000i64, "earliest_expire_at": now + 86_400_000, "total": 50.0, "packages": []}],
                        "total_expiring": 50.0, "earliest_expire_at": now + 86_400_000,
                    },
                ],
            });
            std::fs::write(sandbox.snapshot_path(), serde_json::to_string(&state).unwrap()).unwrap();
            block_on(async {
                let (router, _pool) = build_router();
                let (base, _shutdown) = serve_router(router).await;
                sandbox.serve_one();
                let (status, body) = post_chat_via_http(&base, &chat_body("glm-5.3", "legacy-id")).await;
                assert_eq!(status, 200, "旧格式快照不应导致选号失败: {body}");
                let hits = sandbox.script.hits.lock().unwrap().clone();
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].1, "tok-b", "旧快照 id 归一后仍应优先命中 b");
            });
        }

        /// 60004 只冻「该账号的这个模型」，不能把账号整体拉黑：
        /// 同一账号换另一个模型仍能正常服务；且 `retry_policy.retry=false` 时不换号。
        #[test]
        fn model_60004_only_freezes_that_model_and_respects_retry_disabled() {
            let mut sandbox = Sandbox::new();
            let _guard = enter_sandbox(&sandbox);
            sandbox.write_accounts(&[account("a", "tok-a"), account("b", "tok-b")]);
            sandbox.write_proxy_config(false, "", &["a", "b"]);
            sandbox
                .script
                .limit_after
                .insert(("glm-5.3".to_string(), "tok-a".to_string()), 1);
            block_on(async {
                let (router, pool) = build_router();
                let (base, _shutdown) = serve_router(router).await;

                // 第 1 次：游标 0 → a。a 的 glm-5.3 用满 → 60004 → 换号 b → 200。
                sandbox.serve_one(); // a 的 429/60004
                sandbox.serve_one(); // b 的 200
                let (status, body) = post_chat_via_http(&base, &chat_body("glm-5.3", "first")).await;
                assert_eq!(status, 200, "a 用满后应换号 b 成功: {body}");
                // 冻结的是 a 的 glm-5.3（天级），冷却读数返回的是两者里更长的那个。
                let cooling = pool.cooling_for("a", Edition::Domestic).unwrap_or(0);
                assert!(cooling > 60_000, "a 的 60004 冻结应生效: {cooling}ms");
                let glm_limited = pool
                    .pick_excluding(Some(Edition::Domestic), Some("glm-5.3"), None, 0.0, Some("b"), false)
                    .map(|g| g.uid().to_string());
                assert_eq!(glm_limited, None, "a 的 glm-5.3 冻结后应被跳过");
                // 注意：60004 同时给账号打 120s 的 `failed_at` 短冷却（既有行为，让并发请求别去撞
                // 同一个刚超限的号），所以眼下同账号的其它模型会被这个短冷却挡住——这不是模型冻结。
                // 这里直接查模型级冷却表确认「只有 glm-5.3 被冻」。
                let a_model_frozen = pool
                    .leases
                    .iter()
                    .find_map(|s| {
                        let l = s.lock().ok()?;
                        (l.uid == "a").then(|| l.model_cooldowns.contains_key("glm-5.3"))
                    })
                    .unwrap_or(false);
                assert!(a_model_frozen, "a 的 glm-5.3 应写入模型级冷却表");
                let a_other_frozen = pool
                    .leases
                    .iter()
                    .find_map(|s| {
                        let l = s.lock().ok()?;
                        (l.uid == "a").then(|| l.model_cooldowns.contains_key("other-model"))
                    })
                    .unwrap_or(false);
                assert!(!a_other_frozen, "其它模型不应被写入模型级冷却表");

                // 第 2 次：换另一个模型 → a 仍能被选中（60004 只冻 glm-5.3，不冻账号）。
                // 游标此时指向 b，先跑一次 b 热身把游标推到 a，再观察。
                sandbox.serve_one();
                let (status, _body) = post_chat_via_http(&base, &chat_body("other-model", "warmup")).await;
                assert_eq!(status, 200, "其他模型应正常: {status}");
                let hits = sandbox.script.hits.lock().unwrap().clone();
                assert_eq!(hits.last().unwrap().1, "tok-b", "warmup 打到 b");

                // retry=false：不再自动换号，客户端直接拿到 429。
                sandbox.script.hits.lock().unwrap().clear();
                sandbox.script.limit_after.clear();
                sandbox
                    .script
                    .limit_after
                    .insert(("retry-disabled-model".to_string(), "tok-b".to_string()), 1);
                let (router2, _pool2) = build_router();
                let (base2, _shutdown2) = serve_router(router2).await;
                // 先热身一次（游标 0 → a 成功），下一次游标 1 → b 撞 60004。
                sandbox.serve_one();
                let (status, _body) = post_chat_via_http(&base2, &chat_body("retry-disabled-model", "warm")).await;
                assert_eq!(status, 200, "热身成功");
                let mut body = chat_body("retry-disabled-model", "no-retry");
                body = body.replace("\"model\"", "\"retry_policy\":{\"retry\":false},\"model\"");
                sandbox.serve_one(); // b 的 429
                let (status, text) = post_chat_via_http(&base2, &body).await;
                assert_eq!(status, 429, "retry=false 时不换号，直接返回 429: {text}");
                let hits = sandbox.script.hits.lock().unwrap().clone();
                assert_eq!(hits.len(), 2, "retry=false 不应多打一次: {hits:?}");
                assert_eq!(hits.last().unwrap().1, "tok-b", "只打了 b 就返回");
            });
        }

        #[test]
        fn selection_preview_shows_current_and_next_without_scanning() {
            let sandbox = Sandbox::new();
            let _guard = enter_sandbox(&sandbox);
            sandbox.write_accounts(&[
                account("a", "tok-a"),
                account("b", "tok-b"),
                account("c", "tok-c"),
            ]);
            sandbox.write_proxy_config(true, "2026-12-31", &["a", "b", "c"]);
            sandbox.write_snapshot("2026-12-31", &["b", "c", "a"]);
            let t0 = now_ms_i64();
            let usage = json!({
                "updatedAt": t0,
                "byEdition": {
                    "domestic": {
                        "total": {"requests": 1},
                        "byAccount": {},
                        "byModel": {},
                        "recent": [
                            {"ts": t0, "uid": "b", "model": "glm-5.3", "ok": true},
                            {"ts": t0 - 1000, "uid": "a", "model": "glm-5.3", "ok": false}
                        ]
                    }
                }
            });
            std::fs::write(sandbox.home.join(".wb-switch").join(USAGE_FILE), usage.to_string()).unwrap();

            let preview = selection_preview(Edition::Domestic);
            assert_eq!(preview["enabled"], true);
            assert_eq!(preview["current_uid"], "b");
            assert_eq!(preview["next_uid"], "c", "下一个优选应排除当前在用账号 b");
            assert_eq!(preview["order"], json!(["b", "c", "a"]));
            assert_eq!(
                preview["active"],
                json!([{"uid": "b", "model": "glm-5.3", "ts": t0}]),
                "只列最近窗口内的成功请求"
            );

            // 并发场景：同一窗口内 a、b 同时有成功请求（不同模型），两个都算「在用」，
            // 下一个优选必须跳过这两个账号落到 c。
            let concurrent = json!({
                "updatedAt": t0,
                "byEdition": {
                    "domestic": {
                        "total": {"requests": 2},
                        "byAccount": {},
                        "byModel": {},
                        "recent": [
                            {"ts": t0, "uid": "b", "model": "glm-5.3", "ok": true},
                            {"ts": t0 - 500, "uid": "a", "model": "deepseek-v4.1-flash", "ok": true},
                            {"ts": t0 - 1000, "uid": "b", "model": "glm-5.3", "ok": true}
                        ]
                    }
                }
            });
            std::fs::write(sandbox.home.join(".wb-switch").join(USAGE_FILE), concurrent.to_string()).unwrap();
            let preview = selection_preview(Edition::Domestic);
            assert_eq!(
                preview["active"],
                json!([
                    {"uid": "b", "model": "glm-5.3", "ts": t0},
                    {"uid": "a", "model": "deepseek-v4.1-flash", "ts": t0 - 500}
                ]),
                "同一账号同一模型去重，不同账号各自保留"
            );
            assert_eq!(preview["current_uid"], "b");
            assert_eq!(preview["next_uid"], "c", "并发在用的 a、b 都应排除");

            // 超出窗口的历史成功请求不再算「在用」，也不影响下一个优选。
            let stale = json!({
                "updatedAt": t0,
                "byEdition": {
                    "domestic": {
                        "total": {"requests": 1},
                        "byAccount": {},
                        "byModel": {},
                        "recent": [
                            {"ts": t0 - ACTIVE_WINDOW_MS - 5_000, "uid": "b", "model": "glm-5.3", "ok": true}
                        ]
                    }
                }
            });
            std::fs::write(sandbox.home.join(".wb-switch").join(USAGE_FILE), stale.to_string()).unwrap();
            let preview = selection_preview(Edition::Domestic);
            assert_eq!(preview["active"], json!([]));
            assert_eq!(preview["next_uid"], "b", "无在用账号时下一个优选就是快照首位");

            // 关掉开关后不再展示「下一个优选」，但「反代在用」仍来自用量记录。
            std::fs::write(sandbox.home.join(".wb-switch").join(USAGE_FILE), usage.to_string()).unwrap();
            sandbox.write_proxy_config(false, "2026-12-31", &["a", "b", "c"]);
            let preview = selection_preview(Edition::Domestic);
            assert_eq!(preview["enabled"], false);
            assert_eq!(preview["current_uid"], "b");
            assert_eq!(preview["next_uid"], Value::Null);

            // 内存表兜底：recent 里没有（被 100 条上限挤出或刚写完还没落盘）的成功请求，
            // 只要在窗口内也要算「在用」。
            sandbox.write_proxy_config(true, "2026-12-31", &["a", "b", "c"]);
            std::fs::write(sandbox.home.join(".wb-switch").join(USAGE_FILE), stale.to_string()).unwrap();
            note_recent_success(Edition::Domestic, "a", "mem-model", now_ms_i64());
            let preview = selection_preview(Edition::Domestic);
            let active = preview["active"].as_array().expect("active 应为数组");
            assert_eq!(active.len(), 1, "内存表里的成功请求应出现在 active");
            assert_eq!(active[0]["uid"], "a");
            assert_eq!(active[0]["model"], "mem-model");
            assert_eq!(preview["next_uid"], "b", "内存表识别出的在用账号也要从下一个优选里排除");
        }
    }
}
