//! Token 刷新与保活。
//!
//! 对照 server.py `refresh_account_token` / `ensure_fresh_token` /
//! `run_keepalive_cycle`。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use crate::modules::account::{build_auth_headers, get_str, is_envelope, load_accounts, retain_plaintext_credentials, sync_credentials_encrypted, upsert_account};
use crate::modules::config::{
    http_request, load_checkin_config, norm_ts, now_ms, RunFlagGuard,
};
use crate::modules::edition::{desktop_user_agent, edition_of, Edition};
use crate::modules::official;

static KEEPALIVE_RUNNING: AtomicBool = AtomicBool::new(false);

/// 同一账号两次自动刷新（启动补跑 / 每日保活）的最小间隔：20 小时。
///
/// 强制保活（keepalive_days=0）可能在每次启动都刷新全部账号；客户端 / IDE 也会独立
/// 轮换 refresh token，重复提交容易被上游判成 token 重用并吊销整个会话。
const MIN_AUTO_REFRESH_INTERVAL_MS: i64 = 20 * 3600 * 1000;

/// 最近一次刷新是否仍在最小自动刷新间隔内，且 access token 还未临近过期。
fn recently_refreshed(account: &Value, now: i64) -> bool {
    let Some(refreshed_at) = account.get("refreshedAt").and_then(Value::as_i64) else {
        return false;
    };
    if refreshed_at <= 0 {
        return false;
    }
    let elapsed = now.saturating_sub(refreshed_at);
    if elapsed < 0 || elapsed >= MIN_AUTO_REFRESH_INTERVAL_MS {
        return false;
    }
    account
        .get("expiresAt")
        .and_then(Value::as_i64)
        .map(|expiry| expiry > now + 60_000)
        .unwrap_or(true)
}

/// 上游 APISIX / openresty 边缘网关的 **HTML 401**（不是业务 JSON 401）。
///
/// `http_request` 只保留了响应体，所以按页面特征识别：`<html>` +
/// `401 Authorization Required`（通常还带 `Powered by openresty` / `APISIX`）。
/// 这类 401 没有业务码，可能只是边缘节点抖动，**不能**据此把账号判死。
fn is_edge_gateway_html_401(resp: &Value) -> bool {
    if resp.get("http_status").and_then(Value::as_u64) != Some(401) {
        return false;
    }
    let text = serde_json::to_string(resp)
        .unwrap_or_default()
        .to_ascii_lowercase();
    (text.contains("<html") || text.contains("authorization required"))
        && (text.contains("openresty")
            || text.contains("apisix")
            || text.contains("authorization required"))
}

/// 刷新响应是否**明确**说明 refresh token 已被上游吊销。
///
/// 只认这些短语，不认裸 `12153`：同一个码还可能是
/// `Session doesn't have required client` 之类的别的原因，判错会把可恢复的
/// 账号标成「已吊销」。
fn explicit_revocation(resp: &Value) -> Option<&'static str> {
    let text = serde_json::to_string(resp)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if text.contains("refresh token revoked") {
        Some("12153 invalid_grant: refresh token revoked")
    } else if text.contains("externalrevocation") {
        Some("externalRevocation（会话被上游作废）")
    } else if text.contains("invalid_grant") {
        Some("invalid_grant（refresh token 已失效）")
    } else {
        None
    }
}

/// 每个账号一把刷新锁（进程内单飞）。
///
/// 🔴 事故取证：两个账号同时被判 `invalid_grant: refresh token revoked`，
/// 而库里的 refresh token 却是**刚签发的新值**（JWT 的 `iat` 与标红时间同一秒）。
/// 这是上游的**重用检测**：同一个 refresh token 被提交两次，第二次被当作重放，
/// 整个 token 家族连同刚签发的那枚一起吊销 —— 号从此永久失效，只能重新登录。
///
/// 触发条件在代码里是常态：反代取号、签到、旅行、积分、保活、手动刷新各自直接调
/// [`refresh_account_token`]，一次启动就有四条后台链路并发跑全量账号；
/// 谁的 access token 过期了，就会被同时刷两次。
fn refresh_lock(uid: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(uid.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// 凭据是否为加密信封（`{$wbEncrypted, envelope}`）。
///
/// 只有密文而没有库内明文 RT 时，无法刷新；有明文 RT 的混合记录仍可恢复 AT。
fn has_encrypted_credentials(account: &Value) -> bool {
    is_envelope(account, "refresh_token") || is_envelope(account, "access_token")
}

/// 信封账号的自愈 + 标记（内存实现，便于单测）。返回是否清除了误标。
///
/// v1.6.11 时期被误标的 `needs_relogin` 在这里清掉并落盘 —— 不清的话，
/// 升级后红标永远挂在卡片上，用户会以为修复没生效。
fn heal_encrypted_account(acc: &mut Value) -> bool {
    let was_misflagged = acc.get("needs_relogin").and_then(Value::as_bool) == Some(true);
    acc["credentials_encrypted"] = json!(true);
    if was_misflagged {
        acc["needs_relogin"] = json!(false);
        acc["needs_relogin_reason"] = Value::Null;
        acc["session_revoked"] = json!(false);
    }
    was_misflagged
}

fn restore_plaintext_from(account: &Value, accounts: &[Value]) -> Value {
    let mut restored = account.clone();
    if let Some(uid) = get_str(account, "uid") {
        if let Some(saved) = accounts.iter()
            .filter(|saved| get_str(saved, "uid").as_deref() == Some(uid.as_str())
                && edition_of(saved) == edition_of(account))
            .max_by_key(|saved| (
                get_str(saved, "refresh_token").is_some(),
                get_str(saved, "access_token").is_some(),
                saved.get("refreshedAt").and_then(Value::as_i64).unwrap_or(0),
            ))
        {
            retain_plaintext_credentials(&mut restored, saved);
        }
    }
    sync_credentials_encrypted(&mut restored);
    restored
}

pub(crate) fn restore_stored_credentials(account: &Value) -> Value {
    if get_str(account, "uid").is_none()
        || (get_str(account, "access_token").is_some() && get_str(account, "refresh_token").is_some())
    {
        return account.clone();
    }
    restore_plaintext_from(account, &load_accounts())
}

fn needs_refresh(account: &Value, cfg: &Value) -> bool {
    if get_str(account, "refresh_token").is_none()
        || account.get("needs_relogin").and_then(Value::as_bool) == Some(true)
    {
        return false;
    }
    // 密文或缺失的 AT 不能因客户端给了未来 expiresAt 而跳过刷新。
    if get_str(account, "access_token").is_none() {
        return true;
    }
    let lazy_h = cfg.get("lazy_refresh_hours").and_then(Value::as_i64).unwrap_or(24);
    let now = now_ms();
    account.get("expiresAt").and_then(Value::as_i64)
        .is_none_or(|expiry| expiry <= now || expiry.saturating_sub(now) < lazy_h.saturating_mul(3_600_000))
}

/// 这个号是否正被本机 WorkBuddy 客户端登录使用。
///
/// 桌面端与反代共享同一份 refresh token 时，**只能由一边轮换**。反代再刷一次，
/// 客户端手里的 RT 就变成旧值，上游按重用检测吊销整个 family，表现就是
/// 「切换/管理账号后客户端掉登录」。所以自动刷新必须绕开当前客户端账号。
fn is_active_client_account_with(account: &Value, active_uid: Option<&str>) -> bool {
    let Some(uid) = get_str(account, "uid") else {
        return false;
    };
    active_uid.is_some_and(|active| active == uid.as_str())
}

fn is_active_client_account(account: &Value) -> bool {
    let edition = edition_of(account);
    let active = crate::modules::auth_file::active_client_uid_for(edition);
    is_active_client_account_with(account, active.as_deref())
}

/// 刷新单账号 token（POST /v2/plugin/auth/token/refresh），成功则落盘并返回新账号。
///
/// 刷新失败（refresh token 失效等）时给账号标记 needs_relogin，避免无限重试。
pub async fn refresh_account_token(account: Value) -> Value {
    if is_active_client_account(&account) {
        eprintln!(
            "[refresh] 跳过 WorkBuddy 客户端当前登录的账号 uid={}（避免两边轮换同一个 refresh token）",
            get_str(&account, "uid").unwrap_or_default()
        );
        return account;
    }
    refresh_account_token_with_reconcile(
        account,
        load_accounts,
        |account| { let _ = upsert_account(account); },
        |url, headers| async move {
            http_request(&url, "POST", Some(json!({})), Some(&headers)).await
        },
        |account, previous_access_token| {
            if cfg!(windows) {
                let _ = crate::modules::codebuddy_cli::sync_windows_env_for_account(account, previous_access_token);
            }
        },
        reconcile_latest_client_credentials,
    ).await
}

/// 本机客户端当前登录态里属于该账号的一代明文凭据。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ClientCredential {
    source: &'static str,
    access_token: String,
    refresh_token: String,
    expires_at: i64,
}

fn epoch_ms(value: Option<&Value>) -> Option<i64> {
    let raw = match value? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64))?,
        Value::String(s) => s.trim().parse::<i64>().ok()?,
        _ => return None,
    };
    if raw <= 0 {
        return None;
    }
    Some(if raw < 10_000_000_000 { raw.saturating_mul(1000) } else { raw })
}

fn jwt_exp_ms(token: &str) -> Option<i64> {
    use base64::Engine as _;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    epoch_ms(value.get("exp"))
}

fn client_credential_from_account(candidate: &Value, source: &'static str) -> Option<ClientCredential> {
    let access_token = get_str(candidate, "access_token")?;
    let refresh_token = get_str(candidate, "refresh_token")?;
    let expires_at = epoch_ms(candidate.get("expiresAt")).or_else(|| jwt_exp_ms(&access_token))?;
    Some(ClientCredential { source, access_token, refresh_token, expires_at })
}

fn client_credential_from_secret(
    secret: &str,
    expected_uid: &str,
    source: &'static str,
) -> Option<ClientCredential> {
    let value: Value = serde_json::from_str(secret.trim()).ok()?;
    let raw_access = value
        .get("token")
        .or_else(|| value.get("access_token"))
        .or_else(|| value.get("accessToken"))
        .or_else(|| value.pointer("/auth/accessToken"))
        .or_else(|| value.pointer("/account/accessToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())?;
    let mut uid = value
        .get("uid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|uid| !uid.is_empty())
        .map(str::to_string)
        .or_else(|| {
            value
                .pointer("/account/uid")
                .or_else(|| value.pointer("/account/id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|uid| !uid.is_empty())
                .map(str::to_string)
        });
    let access_token = if let Some((prefix, suffix)) = raw_access.split_once('+') {
        let suffix = suffix.trim();
        if !suffix.is_empty() {
            if uid.is_none() {
                let prefix = prefix.trim();
                if !prefix.is_empty() {
                    uid = Some(prefix.to_string());
                }
            }
            suffix.to_string()
        } else {
            raw_access.to_string()
        }
    } else {
        raw_access.to_string()
    };
    if uid.as_deref() != Some(expected_uid.trim()) {
        return None;
    }
    let refresh_token = value
        .get("refreshToken")
        .or_else(|| value.get("refresh_token"))
        .or_else(|| value.pointer("/auth/refreshToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())?
        .to_string();
    let expires_at = epoch_ms(value.get("expiresAt"))
        .or_else(|| epoch_ms(value.pointer("/auth/expiresAt")))
        .or_else(|| jwt_exp_ms(&access_token))?;
    Some(ClientCredential { source, access_token, refresh_token, expires_at })
}

fn adopt_newer_client_credential(account: &Value, candidate: &ClientCredential) -> Option<Value> {
    let current_exp = epoch_ms(account.get("expiresAt"))
        .or_else(|| get_str(account, "access_token").and_then(|token| jwt_exp_ms(&token)))
        .unwrap_or(0);
    if candidate.expires_at <= current_exp.saturating_add(1000) {
        return None;
    }
    let same_access = get_str(account, "access_token").as_deref() == Some(candidate.access_token.as_str());
    let same_refresh = get_str(account, "refresh_token").as_deref() == Some(candidate.refresh_token.as_str());
    if same_access && same_refresh {
        return None;
    }
    let mut updated = account.clone();
    let map = updated.as_object_mut()?;
    map.insert("access_token".to_string(), json!(candidate.access_token));
    map.insert("refresh_token".to_string(), json!(candidate.refresh_token));
    map.insert("expiresAt".to_string(), json!(candidate.expires_at));
    map.insert("refreshedAt".to_string(), json!(now_ms()));
    map.remove("needs_relogin");
    map.remove("needs_relogin_reason");
    map.insert("session_revoked".to_string(), json!(false));
    sync_credentials_encrypted(&mut updated);
    Some(updated)
}

fn reconcile_latest_client_credentials(account: &Value) -> Option<Value> {
    let uid = get_str(account, "uid")?;
    let edition = edition_of(account);
    let mut best: Option<ClientCredential> = None;
    let mut consider = |candidate: Option<ClientCredential>| {
        if let Some(candidate) = candidate {
            if best.as_ref().map(|current| candidate.expires_at > current.expires_at).unwrap_or(true) {
                best = Some(candidate);
            }
        }
    };
    if let Some(current) = crate::modules::auth_file::import_from_auth_file_for(edition) {
        if get_str(&current, "uid").as_deref() == Some(uid.as_str()) {
            consider(client_credential_from_account(&current, "workbuddy-client"));
        }
    }
    if edition == crate::modules::edition::Edition::Domestic {
        if let Ok(Some(secret)) = crate::modules::vscode_cn_inject::read_codebuddy_cn_secret(None) {
            consider(client_credential_from_secret(&secret, &uid, "codebuddy-ide"));
        }
    }
    let candidate = best?;
    let updated = adopt_newer_client_credential(account, &candidate)?;
    eprintln!(
        "[refresh] 回捕本地客户端更新代次 account={} source={} expiresAt={}",
        uid, candidate.source, candidate.expires_at
    );
    Some(updated)
}

// 隔离 I/O，测试用虚构凭据验证真实刷新流程，不读取账号库或调用官方接口。
#[cfg(test)]
async fn refresh_account_token_with<Load, Save, Request, Response, Sync>(
    account: Value,
    load: Load,
    save: Save,
    request: Request,
    sync: Sync,
) -> Value
where
    Load: Fn() -> Vec<Value>,
    Save: Fn(&Value),
    Request: Fn(String, HashMap<String, String>) -> Response,
    Response: std::future::Future<Output = Value>,
    Sync: Fn(&Value, Option<&str>),
{
    refresh_account_token_with_reconcile(account, load, save, request, sync, |_| None).await
}

/// 组装刷新请求头：基础认证头 + 官方桌面端身份头。
///
/// 🔴 上游在刷新链路上同样按 UA / Origin / 刷新来源头判渠道；此前这里只带
/// Authorization + X-Refresh-Token，UA 还是共享客户端默认的 Chrome —— 刷新
/// 虽然能成功，但会话随后会被风控吊销（issue #11 后半段：12153
/// `refresh token revoked`）。
///
/// 头族口径对齐同类项目的真机抓包：WorkBuddy UA、Origin/Referer、
/// X-Requested-With、X-Auth-Refresh-Source（国内 workbuddy / 国际 plugin）、
/// X-CodeBuddy-Request、Accept-Language。
///
/// 5.13.2 起刷新链路还有两族必带项（见 `agent-harness` 的 `refreshSession()`）：
/// OTel trace 头族（`traceparent / b3 / X-B3-* / X-Trace-ID`）和桌面端注入的
/// `X-Device-Token`。官方在 `/auth/token/refresh` 上给设备令牌 3 秒预算，
/// 超时也会带 `X-Device-Token-Error` 继续刷新；反代此前一个都没有。
fn refresh_headers(
    account: &Value,
    rt: &str,
    device_token: Option<&str>,
) -> HashMap<String, String> {
    let mut headers = build_auth_headers(account);
    if get_str(account, "access_token").is_none() {
        headers.remove("Authorization");
    }
    headers.insert("X-Refresh-Token".to_string(), rt.to_string());
    let variant = edition_of(account);
    let origin = variant.api_endpoint();
    headers.insert(
        "Accept".to_string(),
        "application/json, text/plain, */*".to_string(),
    );
    headers.insert("User-Agent".to_string(), desktop_user_agent());
    headers.insert("Origin".to_string(), origin.to_string());
    headers.insert("Referer".to_string(), format!("{origin}/"));
    headers.insert("X-Requested-With".to_string(), "XMLHttpRequest".to_string());
    headers.insert(
        "X-Auth-Refresh-Source".to_string(),
        if variant == Edition::Domestic { "workbuddy" } else { "plugin" }.to_string(),
    );
    headers.insert("X-CodeBuddy-Request".to_string(), "1".to_string());
    headers.insert(
        "Accept-Language".to_string(),
        if variant == Edition::Domestic { "zh-CN" } else { "en-US" }.to_string(),
    );
    headers
        .entry("X-Domain".to_string())
        .or_insert_with(|| variant.api_domain().to_string());
    if variant == Edition::Domestic {
        match device_token.map(str::trim).filter(|t| !t.is_empty()) {
            Some(token) => {
                headers.insert("X-Device-Token".to_string(), token.to_string());
            }
            None => {
                // 官方刷新链路的降级：令牌失败也带明确错误码继续刷新。
                headers.insert(
                    "X-Device-Token-Error".to_string(),
                    "TURING_UNAVAILABLE".to_string(),
                );
            }
        }
    }
    for (k, v) in official::trace_headers() {
        headers.insert(k, v);
    }
    headers
}

async fn refresh_account_token_with_reconcile<Load, Save, Request, Response, Sync, Reconcile>(
    mut account: Value,
    load: Load,
    save: Save,
    request: Request,
    sync: Sync,
    reconcile: Reconcile,
) -> Value
where
    Load: Fn() -> Vec<Value>,
    Save: Fn(&Value),
    Request: Fn(String, HashMap<String, String>) -> Response,
    Response: std::future::Future<Output = Value>,
    Sync: Fn(&Value, Option<&str>),
    Reconcile: Fn(&Value) -> Option<Value>,
{
    let uid = account
        .get("uid")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // 同账号刷新串行化：并发提交同一个 refresh token 会被上游判成重放，
    // 吊销整个 token 家族（详见 [`refresh_lock`] 的取证）。
    let _guard = if uid.is_empty() {
        None
    } else {
        Some(refresh_lock(&format!("{}:{uid}", edition_of(&account).key())).lock_owned().await)
    };

    // 进锁后**以磁盘为准**：等锁这段时间里，别的链路可能已经把 RT 轮换掉了。
    // 拿旧 RT 再提交一次正好命中上游的重用检测 —— 所以这里直接换成磁盘上的最新值。
    if !uid.is_empty() {
        if let Some(disk) = load()
            .into_iter()
            .find(|a| a.get("uid").and_then(Value::as_str) == Some(uid.as_str())
                && edition_of(a) == edition_of(&account))
        {
            let disk_rt = disk
                .get("refresh_token")
                .and_then(Value::as_str)
                .unwrap_or("");
            let mine = account
                .get("refresh_token")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !disk_rt.is_empty() && disk_rt == mine
                && disk.get("needs_relogin").and_then(Value::as_bool) == Some(true)
            {
                return disk;
            }
            let disk_at = get_str(&disk, "access_token");
            let mine_at = get_str(&account, "access_token");
            let disk_has_fresh_at = disk_at.is_some()
                && disk
                    .get("expiresAt")
                    .and_then(Value::as_i64)
                    .is_some_and(|expiry| expiry > now_ms())
                && disk.get("needs_relogin").and_then(Value::as_bool) != Some(true);
            if !disk_rt.is_empty() && disk_rt != mine {
                // RT 已轮换：复用最新账号，或改用磁盘中的最新 RT 再尝试。
                if disk_has_fresh_at {
                    return disk;
                }
                account = disk;
            } else if !disk_rt.is_empty() && disk_rt == mine && disk_has_fresh_at {
                // 有些 refresh 响应省略 RT，或原样返回同一 RT。即使 RT 相同，
                // 首个请求已经更新 AT 或 refreshedAt 时，等待者也必须复用该结果，
                // 否则仍会把同一枚 RT 再提交一次并触发上游重用检测。
                let disk_refreshed_at = disk
                    .get("refreshedAt")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let mine_refreshed_at = account
                    .get("refreshedAt")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if disk_at != mine_at || disk_refreshed_at > mine_refreshed_at {
                    return disk;
                }
            }
        }
    }

    account = restore_plaintext_from(&account, &load());
    if account.get("needs_relogin").and_then(Value::as_bool) == Some(true) {
        return account;
    }
    if let Some(reconciled) = reconcile(&account) {
        save(&reconciled);
        return reconciled;
    }
    let previous_access_token = account
        .get("access_token")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let rt = account
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_default();
    // 🔴 加密信封凭据（`{$wbEncrypted, envelope}`，新版客户端把 token 加密存储）
    // **无法参与刷新**：switch 手上只有密文，打不了 `/auth/token/refresh`。
    //
    // 但它**不是**「缺少 refresh token」—— 若放任流程走到下面那条分支，从本机导入的
    // 加密账号会在第一次自动保活 / 签到后就被标上 `needs_relogin` 并落盘，
    // `eligible_accounts()` 随即跳过它，用户看到的是「刚导进来就坏了」。
    // 这里提前返回、只记录真实原因，不改动 `needs_relogin` 等其它状态。
    // 该类账号的可用范围仅限于「切换账号」（密文原样写回，客户端自行解密）。
    if rt.trim().is_empty() && has_encrypted_credentials(&account) {
        sync_credentials_encrypted(&mut account);
        return account;
    }

    if rt.is_empty() {
        account["needs_relogin"] = json!(true);
        account["needs_relogin_reason"] = json!("缺少 refresh token，无法刷新，需重新登录");
        save(&account);
        return account;
    }

    // 按账号所属档位选端点：国际版必须打 www.workbuddy.ai，
    // 拿国内域名去刷新国际版 refresh token 会被 401（既有的「国际版刷新失败」）。
    let variant = edition_of(&account);
    // 官方刷新前会先取 Turing 设备令牌并挂到 `X-Device-Token`；取不到时官方
    // 也会降级继续刷新，所以这里失败不阻断。
    let device_token = if variant == Edition::Domestic {
        crate::modules::device_token::current().await
    } else {
        None
    };
    let headers = refresh_headers(&account, &rt, device_token.as_deref());
    let url = format!(
        "{}{}/auth/token/refresh",
        variant.api_endpoint(),
        variant.api_prefix()
    );
    let mut resp = request(url.clone(), headers.clone()).await;

    // 🔴🔴 `code == -1` 是 **HTTP 层的网络失败**（DNS 解析不了 / 超时 / 连接被拒），
    // 不是「refresh token 失效」。`http_request` 对网络错误一律返回 `{"code": -1, ...}`
    // （见 `config.rs` 的 `Err(e) => json!({"code": -1, ...})`）。
    //
    // 之前的写法把两者一视同仁 —— 网络抖一下就给号盖上 `needs_relogin`、**永久踢出反代池**
    // （`eligible_accounts` 会跳过这种号），于是「网络一抖 → 整池罢工」。
    // 2026-10-11 一晚踩了两次：国内版 19:18 / 20:09、国际版 21:53 / 22:05，都是这个原因。
    //
    // 这里先重试一次（网络抖动多为瞬时），仍失败就**原样返回、不落盘**：
    // 旧的 access token 可能还有效，后续请求会再试；瞬时失败交给反代的失败冷却去兜，
    // 而不是给账号判死刑。
    if resp.get("http_status").is_none()
        && resp.get("code").and_then(Value::as_i64) == Some(-1)
    {
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        resp = request(url, headers).await;
        if resp.get("http_status").is_none()
            && resp.get("code").and_then(Value::as_i64) == Some(-1)
        {
            return account;
        }
    }

    // HTTP errors are not automatically credential failures. `http_request` keeps the
    // transport status separately so gateway 429/5xx responses (including HTML/text
    // bodies) leave the account eligible for a later retry instead of permanently
    // setting `needs_relogin`. Do not retry these here: an upstream may already have
    // processed the refresh token before a gateway failed to return its response.
    if resp
        .get("http_status")
        .and_then(Value::as_u64)
        .is_some_and(|status| status == 429 || (500..=599).contains(&status))
    {
        return account;
    }

    // 🔴 边缘网关 HTML 401：**不判死、不落盘**。
    //
    // issue #11 的核心诉求之一：这类 401 没有业务码，可能只是 APISIX/openresty
    // 节点抖动，直接标 `needs_relogin` 会把好号写死；真正的吊销会在网关恢复后
    // 由 `12153 / refresh token revoked` 明确证实（见下面的 `explicit_revocation`）。
    if is_edge_gateway_html_401(&resp) {
        eprintln!(
            "[refresh] 上游边缘网关返回 HTML 401（APISIX/openresty），\
             暂不标记 needs_relogin，保留账号等待重试 account={uid}"
        );
        return account;
    }

    let code = resp.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if code != 0 && code != 200 {
        // A bare HTTP status is not an explicit business/auth rejection. Keep the one
        // unambiguous HTTP auth response (401) as relogin-worthy; other status-only
        // responses (e.g. a non-JSON 403 from a gateway) should remain retryable later.
        if resp
            .get("http_status")
            .and_then(Value::as_u64)
            .is_some_and(|status| {
                (400..=499).contains(&status) && status != 401 && code == status as i64
            })
        {
            return account;
        }

        // 先排除「我们手里的 RT 已经被别的链路换掉」这种情况：上游对重复提交的 RT
        // 会回 `revoked`，但新 RT 可能已经落盘了。此时判红标等于把好号写死。
        if !uid.is_empty() {
            if let Some(disk) = load()
                .into_iter()
                .find(|a| a.get("uid").and_then(Value::as_str) == Some(uid.as_str())
                && edition_of(a) == edition_of(&account))
            {
                let disk_rt = disk
                    .get("refresh_token")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !disk_rt.is_empty() && disk_rt != rt {
                    return disk;
                }
            }
        }
        // 走到这里说明**上游真的拒绝了**（401 / refresh token 失效 / 参数不对），
        // 这种才是需要重新登录的，照旧标记。
        //
        // 其中「明确吊销」单独记 `session_revoked` 并给出可执行文案：它与本地自然
        // 过期不是一回事，重登可以立即恢复；而如果是出口/风控，重登后仍会复发。
        if let Some(kind) = explicit_revocation(&resp) {
            account["needs_relogin"] = json!(true);
            account["session_revoked"] = json!(true);
            account["needs_relogin_reason"] = json!(format!(
                "上游已吊销该会话（{kind}）。这不是本地自然过期，通常是上游风控判定\
                 「请求形态不像官方桌面端」后把整个会话连同 refresh token 一起作废。\
                 请重新扫码登录；本版本已按官方桌面端形态出站，重登后不应再复发。"
            ));
        } else {
            account["needs_relogin"] = json!(true);
            account["needs_relogin_reason"] = json!(format!(
                "刷新失败(code={code}): {}",
                resp.get("message")
                    .or_else(|| resp.get("msg"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("未知错误")
            ));
        }
        save(&account);
        return account;
    }

    let data = resp.get("data").cloned().unwrap_or_else(|| json!({}));
    let new_at = data
        .get("accessToken")
        .and_then(|v| v.as_str())
        .or_else(|| data.get("access_token").and_then(|v| v.as_str()))
        .map(|s| s.to_string());
    let Some(new_at) = new_at else {
        account["needs_relogin"] = json!(true);
        account["needs_relogin_reason"] = json!("刷新响应缺少 accessToken");
        save(&account);
        return account;
    };

    account["access_token"] = json!(new_at);
    if let Some(new_rt) = data
        .get("refreshToken")
        .and_then(|v| v.as_str())
        .or_else(|| data.get("refresh_token").and_then(|v| v.as_str()))
    {
        account["refresh_token"] = json!(new_rt);
    }
    // 官方接口只返回相对 expiresIn（秒），需换算为绝对时间戳
    let new_exp = norm_ts(data.get("expiresAt").or_else(|| data.get("expires_at")));
    let new_exp = match new_exp {
        Some(v) => Some(v),
        None => data
            .get("expiresIn")
            .and_then(|v| v.as_i64())
            .map(|e| now_ms() + e * 1000),
    };
    if let Some(v) = new_exp {
        account["expiresAt"] = json!(v);
    }
    // 本次响应的绝对/相对有效期都优先于旧客户端快照，不能把新 RT 标为已过期。
    let new_rt_exp = norm_ts(data.get("refreshExpiresAt").or_else(|| data.get("refresh_expires_at")))
        .or_else(|| data.get("refreshExpiresIn").and_then(Value::as_i64)
            .map(|seconds| now_ms().saturating_add(seconds.saturating_mul(1000))))
        .or_else(|| norm_ts(account.get("refreshExpiresAt")))
        .or_else(|| norm_ts(account.pointer("/auth_raw/auth/refreshExpiresAt")))
        .or_else(|| norm_ts(account.pointer("/auth_raw/refreshExpiresAt")));
    if let Some(v) = new_rt_exp {
        account["refreshExpiresAt"] = json!(v);
    }
    account["refreshedAt"] = json!(now_ms());
    let map = account.as_object_mut().unwrap();
    map.remove("needs_relogin");
    map.remove("needs_relogin_reason");
    map.insert("session_revoked".to_string(), json!(false));
    sync_credentials_encrypted(&mut account);
    save(&account);
    // 同步失败不阻断保活；生产入口负责 Windows CLI 配置同步。
    sync(&account, previous_access_token.as_deref());
    account
}

/// 惰性刷新：expiresAt 缺失或剩余 < lazy_refresh_hours 则刷新。返回最新账号。
pub async fn ensure_fresh_token(mut account: Value, cfg: &Value) -> Value {
    account = restore_stored_credentials(&account);
    if needs_refresh(&account, cfg) {
        account = refresh_account_token(account).await;
    }
    account
}

/// Whether the daily keepalive loop has reached a day it has not processed yet.
pub fn should_run_keepalive_on_day(last_day: &str, today: &str) -> bool {
    !today.is_empty() && today != last_day
}

fn should_keepalive(account: &Value, now: i64, keep_days: i64) -> bool {
    if recently_refreshed(account, now) {
        return false;
    }
    let exp = account.get("expiresAt").and_then(Value::as_i64);
    get_str(account, "access_token").is_none()
        || keep_days <= 0
        || match exp {
            Some(e) => now >= e || e - now < keep_days * 24 * 3600 * 1000,
            None => true,
        }
}

/// 保活检查：每天由后台循环调用一次。默认只刷新剩余不足 7 天的账号；显式设置
/// keepalive_days <= 0 时保留「强制刷新全部账号」行为。
///
/// 高频保活是为了避免官方服务端清理闲置的 refresh 会话——曾出现闲置数天后
/// 刷新返回 12153 invalid_grant（Session doesn't have required client）导致
/// 账号被迫重新登录。
pub async fn run_keepalive_cycle() -> Value {
    let Some(_guard) = RunFlagGuard::try_acquire(&KEEPALIVE_RUNNING) else {
        return json!({"skipped": "already_running"});
    };
    let cfg = load_checkin_config();
    let keep_days = cfg
        .get("keepalive_days")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let accounts = crate::modules::account::load_accounts();
    let total = accounts.len();
    let mut results: Vec<Value> = Vec::new();
    for acc in accounts {
        let mut acc = restore_stored_credentials(&acc);
        if is_active_client_account(&acc) {
            results.push(json!({
                "email": crate::modules::account::account_display_name(&acc),
                "status": "client_active",
                "reason": "WorkBuddy 客户端正在使用该账号，保活跳过刷新以免客户端掉登录",
            }));
            continue;
        }
        let now = now_ms();
        if !should_keepalive(&acc, now, keep_days) {
            continue;
        }
        // 🔴 加密信封凭据无法保活：switch 手上只有密文，打不了刷新接口。
        // 它**不是**「缺少 refresh token」—— 不在这里拦掉的话，从本机导入的
        // 信封账号会被打上 needs_relogin 并落盘，用户看到的是「刚导进来就坏了」。
        // （v1.6.11 只给 refresh_account_token 加了这道防护，保活这条独立路径漏了。）
        //
        // 自愈：v1.6.11 时期被误标的 needs_relogin 在这里清掉并落盘。
        // 不清的话，升级后红标永远挂在卡片上 —— 用户会以为修复没生效。
        // `credentials_encrypted` 同时落盘，前端据此显示中性徽标而不是红色警告。
        if get_str(&acc, "refresh_token").is_none() && has_encrypted_credentials(&acc) {
            let healed = heal_encrypted_account(&mut acc);
            let _ = upsert_account(&acc);
            results.push(json!({
                "email": crate::modules::account::account_display_name(&acc),
                "status": "encrypted",
                "healed": healed,
            }));
            continue;
        }
        if acc
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty()
        {
            acc["needs_relogin"] = json!(true);
            acc["needs_relogin_reason"] = json!("缺少 refresh token，无法保活，需重新登录");
            let _ = upsert_account(&acc);
            results.push(json!({
                "email": crate::modules::account::account_display_name(&acc),
                "status": "missing_rt",
            }));
            continue;
        }
        let fresh = refresh_account_token(acc).await;
        let failed = fresh.get("needs_relogin").and_then(|v| v.as_bool()) == Some(true);
        results.push(json!({
            "email": crate::modules::account::account_display_name(&fresh),
            "status": if failed { "failed" } else { "ok" },
            "error": if failed {
                fresh.get("needs_relogin_reason").and_then(|v| v.as_str()).map(|s| s.to_string())
            } else {
                None
            },
        }));
    }
    json!({"checked": total, "refreshed": results})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 客户端当前登录的号必须被自动刷新跳过：两边同时轮换同一个 refresh
    /// token，后刷的那边会被上游判成重放并吊销整个 family，客户端随即掉登录。
    #[test]
    fn active_client_account_is_excluded_from_refresh() {
        let acc = json!({"uid": "u1"});
        assert!(is_active_client_account_with(&acc, Some("u1")));
        assert!(!is_active_client_account_with(&acc, Some("u2")));
        assert!(!is_active_client_account_with(&acc, None));
        assert!(!is_active_client_account_with(&json!({}), Some("u1")));
    }

    /// 刷新链路必须带官方桌面端身份头，否则上游会在刷新后吊销整个会话。
    #[test]
    fn refresh_headers_carry_official_desktop_identity() {
        let cn = json!({
            "uid": "u1",
            "edition": "domestic",
            "access_token": "at",
            "refresh_token": "rt",
            "domain": "www.codebuddy.cn",
        });
        let h = refresh_headers(&cn, "rt", Some("v3:refresh-token"));
        let version = crate::modules::edition::desktop_version();
        let expected_ua = format!("WorkBuddy/{version} WorkBuddy/{version} CLI/2.185.0");
        assert_eq!(h.get("User-Agent").map(String::as_str), Some(expected_ua.as_str()));
        assert_eq!(h.get("X-Auth-Refresh-Source").map(String::as_str), Some("workbuddy"));
        assert_eq!(h.get("X-CodeBuddy-Request").map(String::as_str), Some("1"));
        assert_eq!(h.get("X-Requested-With").map(String::as_str), Some("XMLHttpRequest"));
        assert_eq!(h.get("X-Refresh-Token").map(String::as_str), Some("rt"));
        assert_eq!(h.get("X-Domain").map(String::as_str), Some("www.codebuddy.cn"));
        assert_eq!(h.get("Origin").map(String::as_str), Some("https://www.codebuddy.cn"));
        assert_eq!(h.get("Accept-Language").map(String::as_str), Some("zh-CN"));
        assert_eq!(
            h.get("X-Device-Token").map(String::as_str),
            Some("v3:refresh-token")
        );
        for key in ["traceparent", "b3", "X-B3-TraceId", "X-B3-SpanId", "X-Trace-ID"] {
            assert!(
                h.get(key).map(|v| !v.is_empty()).unwrap_or(false),
                "刷新链路缺少 trace 头 {key}"
            );
        }

        let intl = json!({
            "uid": "u2",
            "edition": "international",
            "access_token": "at",
            "refresh_token": "rt",
        });
        let h2 = refresh_headers(&intl, "rt", None);
        assert_eq!(h2.get("X-Auth-Refresh-Source").map(String::as_str), Some("plugin"));
        assert_eq!(h2.get("X-Domain").map(String::as_str), Some("www.workbuddy.ai"));
        assert_eq!(h2.get("Accept-Language").map(String::as_str), Some("en-US"));
    }

    /// 加密信封凭据要能被识别 —— 否则导入的加密账号会被当成「缺少 refresh token」
    /// 直接标 `needs_relogin` 并落盘，表现为「刚导进来就坏了」。
    #[test]
    fn detects_encrypted_credentials() {
        let envelope = json!({"$wbEncrypted": 1, "envelope": "x"});

        assert!(has_encrypted_credentials(&json!({
            "access_token": envelope, "refresh_token": envelope
        })));
        assert!(has_encrypted_credentials(&json!({
            "access_token": "plain", "refresh_token": envelope
        })));
        assert!(has_encrypted_credentials(&json!({
            "access_token": envelope, "refresh_token": "plain"
        })));
    }

    #[tokio::test]
    async fn encrypted_access_refreshes_once_and_waiters_reuse_the_rotated_token() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let initial = json!({
            "id":"local-refresh-test", "uid":"isolated-refresh-user", "edition":"international",
            "access_token":{"$wbEncrypted":1,"envelope":"test-envelope"},
            "refresh_token":"old-refresh", "expiresAt":i64::MAX,
            "credentials_encrypted":true,
            "auth_raw":{"refreshExpiresAt":1},
        });
        let store = StdMutex::new(vec![initial.clone()]);
        let calls = AtomicUsize::new(0);
        let load = || store.lock().unwrap().clone();
        let save = |account: &Value| { store.lock().unwrap()[0] = account.clone(); };
        let request = |url: String, headers: HashMap<String, String>| {
            calls.fetch_add(1, Ordering::SeqCst);
            assert!(url.starts_with("https://www.workbuddy.ai/"));
            assert_eq!(headers.get("X-Refresh-Token").map(String::as_str), Some("old-refresh"));
            assert!(!headers.contains_key("Authorization"), "密文 AT 不能变成空的 Bearer 头");
            async {
                tokio::task::yield_now().await;
                json!({"code":0,"data":{"accessToken":"new-access","refreshToken":"new-refresh","expiresIn":3600,"refreshExpiresIn":2_419_200}})
            }
        };
        let sync = |_: &Value, _: Option<&str>| {};
        let (first, second) = tokio::join!(
            refresh_account_token_with(initial.clone(), load, save, request, sync),
            refresh_account_token_with(initial, load, save, request, sync),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        for account in [first, second] {
            assert_eq!(account["access_token"], "new-access");
            assert_eq!(account["refresh_token"], "new-refresh");
            assert_eq!(account["credentials_encrypted"], false);
            assert!(account["refreshExpiresAt"].as_i64().unwrap() > now_ms() + 27 * 86_400_000);
        }
        assert_eq!(store.lock().unwrap()[0]["refresh_token"], "new-refresh");
    }

    #[tokio::test]
    async fn waiting_queries_do_not_replay_a_rejected_refresh_token() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let initial = json!({"id":"rejected-concurrent","uid":"rejected-concurrent-user","access_token":{"$wbEncrypted":1},"refresh_token":"rejected-r"});
        let store = StdMutex::new(vec![initial.clone()]);
        let calls = AtomicUsize::new(0);
        let load = || store.lock().unwrap().clone();
        let save = |account: &Value| { store.lock().unwrap()[0] = account.clone(); };
        let request = |_: String, _: HashMap<String, String>| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { tokio::task::yield_now().await; json!({"code":12153,"message":"test refresh rejected"}) }
        };
        let sync = |_: &Value, _: Option<&str>| { panic!("失败刷新不可触发成功同步") };
        let (first, second) = tokio::join!(
            refresh_account_token_with(initial.clone(), load, save, request, sync),
            refresh_account_token_with(initial, load, save, request, sync),
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(first["needs_relogin"], true);
        assert_eq!(second["needs_relogin"], true);
    }

    #[tokio::test]
    async fn transient_http_statuses_do_not_mark_accounts_for_relogin() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        for status in [429u16, 500, 502, 503] {
            let account = json!({
                "id": format!("transient-{status}"),
                "uid": format!("transient-user-{status}"),
                "access_token": "still-valid-access",
                "refresh_token": "still-valid-refresh",
            });
            let saved = StdMutex::new(None::<Value>);
            let calls = AtomicUsize::new(0);
            let response_code = if status == 502 { -1 } else { status as i64 };
            let request = |_: String, _: HashMap<String, String>| {
                calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    json!({
                        "code": response_code,
                        "http_status": status,
                        "message": "temporary gateway failure"
                    })
                }
            };
            let result = refresh_account_token_with(
                account,
                Vec::new,
                |account: &Value| *saved.lock().unwrap() = Some(account.clone()),
                request,
                |_: &Value, _: Option<&str>| {
                    panic!("transient HTTP failures cannot trigger success sync")
                },
            )
            .await;

            assert_ne!(result["needs_relogin"], true, "HTTP {status}");
            assert!(
                saved.lock().unwrap().is_none(),
                "HTTP {status} must not persist a relogin flag"
            );
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "HTTP {status} must not retry a response with an HTTP status"
            );
        }
    }

    /// 🔴 边缘网关 HTML 401 不能把账号判死（issue #11 的处置诉求）。
    ///
    /// 它没有业务码，可能只是 APISIX/openresty 节点抖动；真正的吊销会由后续
    /// `12153 refresh token revoked` 明确证实。这里验证：不落盘、不标
    /// `needs_relogin`、保留原账号等待重试。
    #[tokio::test]
    async fn edge_gateway_html_401_does_not_mark_relogin() {
        let account = json!({
            "id": "edge-401",
            "uid": "edge-user",
            "access_token": "still-valid-access",
            "refresh_token": "still-valid-refresh",
        });
        let saved = StdMutex::new(None::<Value>);
        let request = |_: String, _: HashMap<String, String>| async {
            json!({
                "code": 401,
                "http_status": 401,
                "message": "<html><head><title>401 Authorization Required</title></head>\
                            <body><center><h1>401 Authorization Required</h1></center>\
                            <hr><center>openresty</center>\
                            <p><em>Powered by APISIX</em></p></body></html>"
            })
        };
        let result = refresh_account_token_with(
            account,
            Vec::new,
            |account: &Value| *saved.lock().unwrap() = Some(account.clone()),
            request,
            |_: &Value, _: Option<&str>| panic!("边缘 401 不能触发成功同步"),
        )
        .await;

        assert_ne!(result["needs_relogin"], true);
        assert_ne!(result["session_revoked"], true);
        assert!(
            saved.lock().unwrap().is_none(),
            "边缘 401 不能落盘判死"
        );
    }

    /// 明确吊销（12153 / invalid_grant / externalRevocation）要单独标记
    /// `session_revoked` 并给出可执行文案；裸 12153（如 Session doesn't have
    /// required client）不能误判成吊销。
    #[tokio::test]
    async fn explicit_revocation_marks_session_revoked_with_clear_reason() {
        let account = json!({
            "id": "revoked",
            "uid": "revoked-user",
            "access_token": "old-access",
            "refresh_token": "revoked-refresh",
        });
        let saved = StdMutex::new(None::<Value>);
        let request = |_: String, _: HashMap<String, String>| async {
            json!({
                "code": 12153,
                "http_status": 401,
                "msg": "12153:refresh token failed:idsvc token: invalid_grant: refresh token revoked (http 401)"
            })
        };
        let result = refresh_account_token_with(
            account,
            Vec::new,
            |account: &Value| *saved.lock().unwrap() = Some(account.clone()),
            request,
            |_: &Value, _: Option<&str>| panic!("吊销不能触发成功同步"),
        )
        .await;

        assert_eq!(result["needs_relogin"], true);
        assert_eq!(result["session_revoked"], true);
        let reason = result["needs_relogin_reason"].as_str().unwrap();
        assert!(reason.contains("12153"), "{reason}");
        assert!(reason.contains("吊销"), "{reason}");
        assert!(reason.contains("重新扫码登录"), "{reason}");
        assert!(saved.lock().unwrap().is_some(), "吊销状态必须落盘");
    }

    #[test]
    fn revocation_detection_requires_revoked_phrase() {
        assert!(explicit_revocation(&json!({
            "code": 12153,
            "msg": "invalid_grant: refresh token revoked"
        }))
        .is_some());
        assert!(explicit_revocation(&json!({
            "code": 12153,
            "msg": "externalRevocation"
        }))
        .is_some());
        assert!(
            explicit_revocation(&json!({
                "code": 12153,
                "msg": "Session doesn't have required client"
            }))
            .is_none(),
            "裸 12153 不等于吊销"
        );
    }

    #[tokio::test]
    async fn waiting_refreshes_reuse_new_access_when_refresh_token_is_unchanged_or_omitted() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        for (case, response_rt) in [
            ("omitted", None),
            ("unchanged", Some("shared-refresh".to_string())),
        ] {
            let initial = json!({
                "id": format!("same-rt-{case}"),
                "uid": format!("same-rt-user-{case}"),
                "edition": "international",
                "access_token": "old-access",
                "refresh_token": "shared-refresh",
                "expiresAt": now_ms() - 1,
                "refreshedAt": now_ms() - 1_000,
            });
            let store = StdMutex::new(vec![initial.clone()]);
            let calls = Arc::new(AtomicUsize::new(0));
            let load = || store.lock().unwrap().clone();
            let save = |account: &Value| store.lock().unwrap()[0] = account.clone();
            let calls_for_request = Arc::clone(&calls);
            let request_rt = response_rt.clone();
            let request = move |_: String, headers: HashMap<String, String>| {
                calls_for_request.fetch_add(1, Ordering::SeqCst);
                assert_eq!(
                    headers.get("X-Refresh-Token").map(String::as_str),
                    Some("shared-refresh")
                );
                let returned_rt = request_rt.clone();
                async move {
                    let mut data = json!({
                        "accessToken": "new-access",
                        "expiresIn": 3_600,
                    });
                    if let Some(refresh_token) = returned_rt {
                        data["refreshToken"] = json!(refresh_token);
                    }
                    json!({"code": 0, "data": data})
                }
            };
            let sync = |_: &Value, _: Option<&str>| {};
            let (first, waiter) = tokio::join!(
                refresh_account_token_with(initial.clone(), load, save, &request, sync),
                refresh_account_token_with(initial, load, save, &request, sync),
            );

            assert_eq!(calls.load(Ordering::SeqCst), 1, "case={case}");
            for result in [first, waiter] {
                assert_eq!(result["access_token"], "new-access", "case={case}");
                assert_eq!(result["refresh_token"], "shared-refresh", "case={case}");
                assert_ne!(result["needs_relogin"], true, "case={case}");
            }
        }
    }

    #[tokio::test]
    async fn network_failures_still_retry_once_without_marking_relogin() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let account = json!({
            "id": "network-retry",
            "uid": "network-retry-user",
            "access_token": "old-access",
            "refresh_token": "network-refresh",
        });
        let calls = AtomicUsize::new(0);
        let request = |_: String, _: HashMap<String, String>| {
            let attempt = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                if attempt == 0 {
                    json!({"code": -1, "message": "connection reset"})
                } else {
                    json!({
                        "code": 0,
                        "data": {
                            "accessToken": "new-access",
                            "refreshToken": "new-refresh",
                            "expiresIn": 3600
                        }
                    })
                }
            }
        };
        let result = refresh_account_token_with(
            account,
            Vec::new,
            |_: &Value| {},
            request,
            |_: &Value, _: Option<&str>| {},
        )
        .await;

        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(result["access_token"], "new-access");
        assert_ne!(result["needs_relogin"], true);
    }

    #[tokio::test]
    async fn rejected_plaintext_refresh_is_not_reported_as_recovered() {
        let account = json!({"id":"failed-test","uid":"failed-refresh-user","access_token":{"$wbEncrypted":1},"refresh_token":"rejected-refresh"});
        let saved = StdMutex::new(None::<Value>);
        let result = refresh_account_token_with(
            account, Vec::new,
            |account: &Value| { *saved.lock().unwrap() = Some(account.clone()); },
            |_: String, _: HashMap<String, String>| async { json!({"code":12153,"message":"test refresh expired"}) },
            |_: &Value, _: Option<&str>| { panic!("失败刷新不可触发成功同步") },
        ).await;
        assert_eq!(result["needs_relogin"], true);
        assert!(is_envelope(&result, "access_token"));
        assert_eq!(result["refresh_token"], "rejected-refresh");
        assert!(result["needs_relogin_reason"].as_str().unwrap().contains("12153"));
        assert_eq!(saved.lock().unwrap().as_ref(), Some(&result));
    }

    #[test]
    fn plaintext_refresh_token_recovers_encrypted_access_even_with_a_future_expiry() {
        let account = json!({
            "uid":"test-user", "access_token":{"$wbEncrypted":1,"envelope":"opaque"},
            "refresh_token":"plain-refresh", "expiresAt":i64::MAX,
        });
        assert!(needs_refresh(&account, &json!({"lazy_refresh_hours":0})));
        assert!(needs_refresh(&json!({"refresh_token":"plain-refresh","expiresAt":i64::MAX}), &json!({})));
        assert!(!needs_refresh(&json!({"access_token":"plain-access","refresh_token":"plain-refresh","expiresAt":i64::MAX}), &json!({"lazy_refresh_hours":0})));
        assert!(!needs_refresh(&json!({"access_token":{"$wbEncrypted":1},"refresh_token":{"$wbEncrypted":1}}), &json!({})));
        assert!(!needs_refresh(&json!({"access_token":{"$wbEncrypted":1},"refresh_token":"rejected-r","needs_relogin":true}), &json!({})), "已确认失效的 RT 不得在每次积分查询时重试");
    }

    #[test]
    fn stored_plaintext_recovery_is_scoped_to_uid_and_edition() {
        let incoming = json!({"id":"current","uid":"u","edition":"international","access_token":{"$wbEncrypted":1},"refresh_token":{"$wbEncrypted":1}});
        let accounts = vec![
            json!({"id":"cn","uid":"u","access_token":"wrong-edition","refresh_token":"cn-r"}),
            json!({"id":"other","uid":"other","edition":"international","access_token":"wrong-user","refresh_token":"other-r"}),
            json!({"id":"ai","uid":"u","edition":"international","access_token":"ai-a","refresh_token":"ai-r","expiresAt":123,"refreshExpiresAt":456}),
        ];
        let restored = restore_plaintext_from(&incoming, &accounts);
        assert_eq!(restored["id"], "current");
        assert_eq!(restored["access_token"], "ai-a");
        assert_eq!(restored["refresh_token"], "ai-r");
        assert_eq!(restored["expiresAt"], 123);
        assert_eq!(restored["credentials_encrypted"], false);
        let missing = restore_plaintext_from(&incoming, &accounts[..2]);
        assert!(is_envelope(&missing, "access_token"));
        assert!(is_envelope(&missing, "refresh_token"));
    }

    /// 明文、缺失、以及非信封的普通对象都不算加密凭据
    /// （判定口径与 `account::secret_value` 保持一致）。
    #[test]
    fn plain_and_missing_credentials_are_not_encrypted() {
        assert!(!has_encrypted_credentials(&json!({
            "access_token": "a", "refresh_token": "r"
        })));
        assert!(!has_encrypted_credentials(&json!({})));
        assert!(!has_encrypted_credentials(&json!({
            "access_token": {"foo": "bar"}
        })));
    }

    /// 🔴 信封账号被 v1.6.11 误标 needs_relogin 后，自愈必须清掉红标并落
    /// `credentials_encrypted` —— 否则升级后用户看到的还是「需重新登录」，
    /// 会以为修复没生效（群友 issue 里「怎么重新登录都治不好」正是这个）。
    #[test]
    fn heal_encrypted_account_clears_misflagged_relogin() {
        let mut acc = json!({
            "id": "a1",
            "uid": "u1",
            "access_token": {"$wbEncrypted": 1, "envelope": "x"},
            "needs_relogin": true,
            "needs_relogin_reason": "缺少 refresh token，无法保活，需重新登录",
        });

        assert!(heal_encrypted_account(&mut acc));

        assert_eq!(acc["credentials_encrypted"], json!(true));
        assert_eq!(acc["needs_relogin"], json!(false));
        assert!(acc["needs_relogin_reason"].is_null());
    }

    /// 没被误标过的信封账号只落密文标记，不得凭空生出 needs_relogin。
    #[test]
    fn recently_refreshed_blocks_repeated_automatic_rotation_until_interval_or_expiry() {
        let now = 1_800_000_000_000i64;
        let fresh = json!({
            "refreshedAt": now - 3_600_000,
            "expiresAt": now + 86_400_000,
        });
        assert!(recently_refreshed(&fresh, now), "20 小时内刚刷新且 AT 未过期应跳过");

        let old = json!({
            "refreshedAt": now - MIN_AUTO_REFRESH_INTERVAL_MS,
            "expiresAt": now + 86_400_000,
        });
        assert!(!recently_refreshed(&old, now), "超过最小间隔应允许刷新");

        let expiring = json!({
            "refreshedAt": now - 3_600_000,
            "expiresAt": now + 30_000,
        });
        assert!(!recently_refreshed(&expiring, now), "AT 临近过期不能被间隔挡住");

        let no_timestamp = json!({"expiresAt": now + 86_400_000});
        assert!(!recently_refreshed(&no_timestamp, now), "缺少 refreshedAt 时按旧逻辑尝试");
    }

    #[test]
    fn keepalive_schedule_does_not_run_immediately_on_startup() {
        let startup_day = "2026-12-21";
        assert!(!should_run_keepalive_on_day(startup_day, startup_day));
        assert!(should_run_keepalive_on_day(startup_day, "2026-12-22"));
        assert!(!should_run_keepalive_on_day(startup_day, ""));
    }

    #[test]
    fn default_keepalive_skips_healthy_accounts_but_explicit_zero_still_forces_refresh() {
        let now = 1_800_000_000_000i64;
        let default_days = crate::modules::config::default_checkin_config()["keepalive_days"]
            .as_i64()
            .unwrap();
        assert_eq!(default_days, 7);

        let healthy = json!({
            "access_token": "synthetic-access", "refresh_token": "synthetic-refresh",
            "expiresAt": now + 30 * 86_400_000,
        });
        assert!(!should_keepalive(&healthy, now, default_days), "default startup check must not rotate a healthy account");

        let expiring = json!({
            "access_token": "synthetic-access", "refresh_token": "synthetic-refresh",
            "expiresAt": now + 3 * 86_400_000,
        });
        assert!(should_keepalive(&expiring, now, default_days), "accounts inside the configured window remain eligible");
        assert!(should_keepalive(&healthy, now, 0), "zero remains an explicit force-all setting");
    }

    #[test]
    fn client_credential_reconcile_accepts_only_matching_uid_and_newer_generation() {
        let secret = json!({
            "token": "uid-1+new-access",
            "refreshToken": "new-refresh",
            "expiresAt": 1_800_000_000_000i64,
            "account": {"uid": "uid-1"},
        })
        .to_string();
        let candidate = client_credential_from_secret(&secret, "uid-1", "codebuddy-ide")
            .expect("matching uid should parse");
        assert_eq!(candidate.access_token, "new-access");
        assert_eq!(candidate.refresh_token, "new-refresh");
        assert!(client_credential_from_secret(&secret, "other-uid", "codebuddy-ide").is_none());

        let stale = json!({
            "uid": "uid-1",
            "access_token": "old-access",
            "refresh_token": "old-refresh",
            "expiresAt": 1_700_000_000_000i64,
            "refreshedAt": 1_700_000_000_000i64,
        });
        let adopted = adopt_newer_client_credential(&stale, &candidate).expect("newer generation");
        assert_eq!(adopted["access_token"], "new-access");
        assert_eq!(adopted["refresh_token"], "new-refresh");
        assert_eq!(adopted["expiresAt"], json!(1_800_000_000_000i64));
        assert!(adopted.get("needs_relogin").is_none());

        let newer = json!({
            "uid": "uid-1",
            "access_token": "even-newer-access",
            "refresh_token": "even-newer-refresh",
            "expiresAt": 1_900_000_000_000i64,
        });
        assert!(
            adopt_newer_client_credential(&newer, &candidate).is_none(),
            "older client generation must not overwrite newer library credentials"
        );

        let same = json!({
            "uid": "uid-1",
            "access_token": "new-access",
            "refresh_token": "new-refresh",
            "expiresAt": 1_800_000_000_000i64,
        });
        assert!(adopt_newer_client_credential(&same, &candidate).is_none());
    }

    #[tokio::test]
    async fn reconciled_client_generation_skips_network_refresh() {
        let initial = json!({
            "id": "reconcile-test",
            "uid": "reconcile-user",
            "edition": "domestic",
            "access_token": "old-access",
            "refresh_token": "old-refresh",
            "expiresAt": 1_700_000_000_000i64,
        });
        let reconciled = json!({
            "id": "reconcile-test",
            "uid": "reconcile-user",
            "edition": "domestic",
            "access_token": "client-access",
            "refresh_token": "client-refresh",
            "expiresAt": 1_800_000_000_000i64,
            "refreshedAt": now_ms(),
        });
        let store = StdMutex::new(vec![initial.clone()]);
        let load = || store.lock().unwrap().clone();
        let save = |account: &Value| store.lock().unwrap()[0] = account.clone();
        let result = refresh_account_token_with_reconcile(
            initial,
            load,
            save,
            |_: String, _: HashMap<String, String>| async {
                panic!("reconciled client generation must skip network refresh")
            },
            |_: &Value, _: Option<&str>| {},
            |_: &Value| Some(reconciled.clone()),
        )
        .await;
        assert_eq!(result["access_token"], "client-access");
        assert_eq!(result["refresh_token"], "client-refresh");
        assert_eq!(store.lock().unwrap()[0]["access_token"], "client-access");
    }

    #[test]
    fn heal_encrypted_account_marks_clean_account_without_side_effects() {
        let mut acc = json!({
            "id": "a2",
            "uid": "u2",
            "access_token": {"$wbEncrypted": 1, "envelope": "x"},
        });

        assert!(!heal_encrypted_account(&mut acc));

        assert_eq!(acc["credentials_encrypted"], json!(true));
        assert!(acc.get("needs_relogin").is_none());
        assert!(acc.get("needs_relogin_reason").is_none());
    }
}
