//! 官方客户端身份头的公共构件（trace 头族 / 请求 ID）。
//!
//! 口径来自 WorkBuddy 5.13.2 内置 `agent-harness` 的 `injectOtelSpanHeaders`：
//! `traceparent` / `b3` / `X-B3-*` / `X-Trace-ID` 是**每次模型调用**都会带的，
//! 不是可选装饰。反代出站请求缺这一族时，请求形状与官方桌面端不一致。
//!
//! 这里只放无状态的纯函数，chat / refresh / 登录链路共用，避免三处各写一份
//! 之后又漂移。

use base64::Engine;
use std::collections::HashMap;

/// 32 位十六进制 trace id（W3C traceparent 的 trace-id）。
pub fn trace_id() -> String {
    format!("{:032x}", uuid::Uuid::new_v4().as_u128())
}

/// 16 位十六进制 span id。
pub fn span_id() -> String {
    let bytes = uuid::Uuid::new_v4();
    let raw = bytes.as_bytes();
    let mut out = String::with_capacity(16);
    for b in raw.iter().take(8) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 官方 `injectOtelSpanHeaders` 的等价头族。
///
/// - `traceparent: 00-<32hex>-<16hex>-01`
/// - `b3: <32hex>-<16hex>-1`
/// - `X-B3-TraceId / X-B3-SpanId / X-B3-Sampled / X-Trace-ID`
pub fn trace_headers() -> HashMap<String, String> {
    let trace = trace_id();
    let span = span_id();
    let mut h = HashMap::new();
    h.insert("traceparent".into(), format!("00-{trace}-{span}-01"));
    h.insert("b3".into(), format!("{trace}-{span}-1"));
    h.insert("X-B3-TraceId".into(), trace.clone());
    h.insert("X-B3-SpanId".into(), span);
    h.insert("X-B3-Sampled".into(), "1".into());
    h.insert("X-Trace-ID".into(), trace);
    h
}

/// 官方 `runIdentityHeaders()` 里的 `X-Userinfo`。
///
/// 官方把它定义为 base64(`{"uin": <uid>}`)，有企业信息时再补 `owner_uin`。
/// 这里只写确实知道的 `uin`，不猜 `id_source` / `token_source` —— 官方代码里
/// 这两个字段只在对应来源存在时才带上，编造反而会成为新的判据。
pub fn userinfo_header(uid: &str) -> Option<String> {
    if uid.trim().is_empty() {
        return None;
    }
    let raw = serde_json::json!({ "uin": uid }).to_string();
    Some(base64::engine::general_purpose::STANDARD.encode(raw.as_bytes()))
}
