//! Token 刷新与保活。
//!
//! 对照 server.py `refresh_account_token` / `ensure_fresh_token` /
//! `run_keepalive_cycle`。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use crate::modules::account::{
    account_meta, build_auth_headers, desktop_credentials_for_switch, get_str, is_envelope,
    load_accounts, refresh_blocked, refresh_row_index, retain_plaintext_credentials,
    same_api_credentials, save_refresh, secret_value, sync_credentials_encrypted, API_INVALID_GRANT,
};
use crate::modules::config::{
    http_request, load_checkin_config, norm_ts, now_ms, RunFlagGuard,
};
use crate::modules::edition::{desktop_user_agent_for, edition_of, ClientPlatform, Edition};
use crate::modules::official;

static KEEPALIVE_RUNNING: AtomicBool = AtomicBool::new(false);

/// 同一账号两次自动刷新（启动补跑 / 每日保活）的最小间隔：20 小时。
///
/// 强制保活（keepalive_days=0）可能在每次启动都刷新全部账号；客户端 / IDE 也会独立
/// 轮换 refresh token，重复提交容易被上游判成 token 重用并吊销整个会话。
const MIN_AUTO_REFRESH_INTERVAL_MS: i64 = 20 * 3600 * 1000;
const DEFAULT_REFRESH_LEAD_MS: i64 = 24 * 3600 * 1000;
const TRANSIENT_BACKOFF_BASE_MS: i64 = 60 * 1000;
const TRANSIENT_BACKOFF_MAX_MS: i64 = 30 * 60 * 1000;
const RECENT_REFRESH_TTL_MS: i64 = 60 * 1000;
const MAX_RECENT_REFRESHES: usize = 128;
const MAX_REFRESH_BACKOFFS: usize = 128;

#[derive(Clone, Debug)]
struct RefreshBackoff {
    refresh_token: String,
    failures: u32,
    retry_after_ms: i64,
}

#[derive(Clone)]
struct RecentRefresh {
    refresh_token: String,
    refreshed_at_ms: i64,
    account: Value,
    pending_before: Option<Value>,
}

static REFRESH_BACKOFFS: OnceLock<StdMutex<HashMap<String, RefreshBackoff>>> = OnceLock::new();
static RECENT_REFRESHES: OnceLock<StdMutex<HashMap<String, RecentRefresh>>> = OnceLock::new();

fn refresh_lead_ms(cfg: &Value) -> i64 {
    cfg.get("lazy_refresh_hours")
        .and_then(Value::as_i64)
        .map(|hours| hours.max(0).saturating_mul(3600 * 1000))
        .unwrap_or(DEFAULT_REFRESH_LEAD_MS)
}

fn transient_backoff_ms(failures: u32) -> i64 {
    let exponent = failures.saturating_sub(1).min(5);
    TRANSIENT_BACKOFF_BASE_MS
        .saturating_mul(1_i64 << exponent)
        .min(TRANSIENT_BACKOFF_MAX_MS)
}

fn refresh_identity(account: &Value) -> Option<String> {
    let edition = edition_of(account).key();
    get_str(account, "uid")
        .map(|uid| format!("{edition}:uid:{uid}"))
        .or_else(|| get_str(account, "id").map(|id| format!("{edition}:id:{id}")))
}

fn refresh_backoff_active(account: &Value, refresh_token: &str, now: i64) -> bool {
    let Some(identity) = refresh_identity(account) else {
        return false;
    };
    let Some(states) = REFRESH_BACKOFFS.get() else {
        return false;
    };
    let mut states = states.lock().unwrap_or_else(|error| error.into_inner());
    let Some(state) = states.get(&identity) else {
        return false;
    };
    if state.refresh_token != refresh_token {
        states.remove(&identity);
        return false;
    }
    state.retry_after_ms > now
}

fn note_transient_failure(account: &Value, refresh_token: &str, now: i64) {
    let Some(identity) = refresh_identity(account) else {
        return;
    };
    let states = REFRESH_BACKOFFS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut states = states.lock().unwrap_or_else(|error| error.into_inner());
    let failures = states
        .get(&identity)
        .filter(|state| state.refresh_token == refresh_token)
        .map(|state| state.failures.saturating_add(1))
        .unwrap_or(1);
    if states.len() >= MAX_REFRESH_BACKOFFS && !states.contains_key(&identity) {
        if let Some(oldest) = states
            .iter()
            .min_by_key(|(_, state)| state.retry_after_ms)
            .map(|(identity, _)| identity.clone())
        {
            states.remove(&oldest);
        }
    }
    states.insert(
        identity,
        RefreshBackoff {
            refresh_token: refresh_token.to_string(),
            failures,
            retry_after_ms: now.saturating_add(transient_backoff_ms(failures)),
        },
    );
}

fn clear_refresh_backoff(account: &Value) {
    let Some(identity) = refresh_identity(account) else {
        return;
    };
    let Some(states) = REFRESH_BACKOFFS.get() else {
        return;
    };
    states
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&identity);
}

fn recent_refresh(account: &Value, refresh_token: &str, now: i64) -> Option<RecentRefresh> {
    let identity = refresh_identity(account)?;
    let states = RECENT_REFRESHES.get()?;
    let mut states = states.lock().unwrap_or_else(|error| error.into_inner());
    let recent = states.get(&identity)?;
    let input_refreshed_at = account
        .get("refreshedAt")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if recent.refresh_token == refresh_token
        && recent.refreshed_at_ms >= input_refreshed_at
        && now.saturating_sub(recent.refreshed_at_ms) <= RECENT_REFRESH_TTL_MS
    {
        return Some(recent.clone());
    }
    states.remove(&identity);
    None
}

fn remember_recent_refresh(account: &Value, refresh_token: &str, refreshed_at_ms: i64, pending_before: Option<Value>) {
    let Some(identity) = refresh_identity(account) else {
        return;
    };
    let states = RECENT_REFRESHES.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut states = states.lock().unwrap_or_else(|error| error.into_inner());
    if states.len() >= MAX_RECENT_REFRESHES && !states.contains_key(&identity) {
        if let Some(oldest) = states
            .iter()
            .min_by_key(|(_, refresh)| refresh.refreshed_at_ms)
            .map(|(identity, _)| identity.clone())
        {
            states.remove(&oldest);
        }
    }
    states.insert(
        identity,
        RecentRefresh {
            refresh_token: refresh_token.to_string(),
            refreshed_at_ms,
            account: account.clone(),
            pending_before,
        },
    );
}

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
    text.contains("<html")
        && (text.contains("openresty")
            || text.contains("apisix")
            || text.contains("authorization required"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefreshAuthFailure {
    Revoked,
    InvalidGrant,
}

fn classify_refresh_auth_failure(resp: &Value) -> Option<RefreshAuthFailure> {
    // 只检查错误字段，避免把 externalRevocation: false 或日志元数据当作吊销。
    if resp["externalRevocation"] == true || resp["data"]["externalRevocation"] == true {
        return Some(RefreshAuthFailure::Revoked);
    }
    let mut failure = None;
    for path in [
        "/msg", "/message", "/error", "/error_description", "/error/message", "/error/msg",
        "/error/code", "/data/msg", "/data/message", "/data/error", "/data/error_description",
    ] {
        let Some(text) = resp.pointer(path).and_then(Value::as_str) else { continue };
        let text = text.to_ascii_lowercase();
        if text.contains("refresh token revoked") || text.contains("externalrevocation") {
            return Some(RefreshAuthFailure::Revoked);
        }
        if text.contains("invalid_grant") {
            failure = Some(RefreshAuthFailure::InvalidGrant);
        }
    }
    failure
}

/// 刷新响应是否**明确**说明 refresh token 已被上游吊销或拒绝。
///
/// 只认这些短语，不认裸 `12153`：同一个码还可能是
/// `Session doesn't have required client` 之类的别的原因，判错会把可恢复的
/// 账号标成「已吊销」。
fn explicit_revocation(resp: &Value) -> Option<&'static str> {
    match classify_refresh_auth_failure(resp) {
        Some(RefreshAuthFailure::Revoked) => {
            let text = serde_json::to_string(resp)
                .unwrap_or_default()
                .to_ascii_lowercase();
            if text.contains("refresh token revoked") {
                Some("refresh token revoked")
            } else {
                Some("externalRevocation（会话被上游作废）")
            }
        }
        Some(RefreshAuthFailure::InvalidGrant) => Some("invalid_grant（refresh token 已失效）"),
        None => None,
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
pub(crate) fn credential_lock(edition: Edition, uid: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(format!("{}:{}", edition.key(), uid.trim()))
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// 凭据是否为加密信封（`{$wbEncrypted, envelope}`）。
///
/// 只有密文而没有库内明文 RT 时，无法刷新；有明文 RT 的混合记录仍可恢复 AT。
fn has_encrypted_credentials(account: &Value) -> bool {
    is_envelope(account, "refresh_token") || is_envelope(account, "access_token")
}

/// Mark opaque-only credentials without claiming that a prior refusal has been resolved.
/// Only a successful authorization/refresh can establish a usable new API generation.
fn heal_encrypted_account(acc: &mut Value) -> bool {
    acc["credentials_encrypted"] = json!(true);
    false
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
    if get_str(account, "refresh_token").is_none() || refresh_blocked(account) {
        return false;
    }
    // 密文或缺失的 AT 不能因客户端给了未来 expiresAt 而跳过刷新。
    if get_str(account, "access_token").is_none() {
        return true;
    }
    let lead_ms = refresh_lead_ms(cfg);
    let now = now_ms();
    account
        .get("expiresAt")
        .and_then(Value::as_i64)
        .is_none_or(|expiry| expiry <= now || expiry.saturating_sub(now) < lead_ms)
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

fn is_active_codebuddy_cn_account_with(account: &Value, persisted_secret: Option<&str>) -> bool {
    if edition_of(account) != crate::modules::edition::Edition::Domestic {
        return false;
    }
    let Some(uid) = get_str(account, "uid") else {
        return false;
    };
    let Some(refresh_token) = get_str(account, "refresh_token") else {
        return false;
    };
    let Some(secret) = persisted_secret else {
        return false;
    };
    client_credential_from_secret(secret, &uid, "codebuddy-ide")
        .is_some_and(|active| active.refresh_token == refresh_token)
}

fn is_active_client_account(account: &Value) -> bool {
    let edition = edition_of(account);
    let active = crate::modules::auth_file::active_client_uid_for(edition);
    is_active_client_account_with(account, active.as_deref())
}

// 客户端接管、临时错误和退避都可能原样返回账号。只有确认更新才能报告成功。
fn refresh_updated(before: &Value, after: &Value) -> bool {
    !refresh_blocked(after)
        && get_str(after, "access_token").is_some()
        && (before["access_token"] != after["access_token"]
            || before["refresh_token"] != after["refresh_token"]
            || epoch_ms(after.get("refreshedAt")) > epoch_ms(before.get("refreshedAt")))
}

/// 桌面端和 WebUI 共用的手动刷新结果，只返回账号展示信息与本次更新标记。
pub async fn refresh_account_meta(account: Value) -> Result<Value, String> {
    let fresh = try_refresh_account_token(account.clone()).await?;
    let mut meta = account_meta(&fresh);
    meta["refreshUpdated"] = json!(refresh_updated(&account, &fresh));
    Ok(meta)
}

/// 刷新单账号 token（POST /v2/plugin/auth/token/refresh），成功则落盘并返回新账号。
///
/// 刷新失败（refresh token 失效等）时给账号标记 needs_relogin，避免无限重试。
pub async fn refresh_account_token(account: Value) -> Value {
    try_refresh_account_token(account.clone()).await.unwrap_or(account)
}

async fn try_refresh_account_token(account: Value) -> Result<Value, String> {
    if refresh_blocked(&account) {
        return Ok(account);
    }
    if is_active_client_account(&account) {
        eprintln!(
            "[refresh] 跳过 WorkBuddy 客户端当前登录的账号 uid={}（避免两边轮换同一个 refresh token）",
            get_str(&account, "uid").unwrap_or_default()
        );
        return Ok(account);
    }
    let domestic = edition_of(&account) == crate::modules::edition::Edition::Domestic;
    let persisted_cn_ide_secret = if domestic {
        crate::modules::vscode_cn_inject::read_codebuddy_cn_secret(None)
            .ok()
            .flatten()
    } else {
        None
    };
    if is_active_codebuddy_cn_account_with(&account, persisted_cn_ide_secret.as_deref()) {
        eprintln!(
            "[refresh] 跳过 CodeBuddy CN 本地会话账号 uid={}（避免轮换其 refresh token）",
            get_str(&account, "uid").unwrap_or_default()
        );
        return Ok(account);
    }
    refresh_account_token_with_reconcile(
        account,
        load_accounts,
        save_refresh,
        |url, headers| async move {
            http_request(&url, "POST", Some(json!({})), Some(&headers)).await
        },
        |account, previous_access_token| {
            if cfg!(windows) {
                let _ = crate::modules::codebuddy_cli::sync_windows_env_for_account(account, previous_access_token);
            }
        },
        |account| {
            let secret = if edition_of(account) == Edition::Domestic {
                crate::modules::vscode_cn_inject::read_codebuddy_cn_secret(None).ok().flatten()
            } else {
                None
            };
            reconcile_latest_client_credentials(account, secret.as_deref())
        },
        |account| {
            if is_active_client_account(account) {
                return true;
            }
            let secret = if edition_of(account) == Edition::Domestic {
                crate::modules::vscode_cn_inject::read_codebuddy_cn_secret(None).ok().flatten()
            } else {
                None
            };
            is_active_codebuddy_cn_account_with(account, secret.as_deref())
        },
    )
    .await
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
    map.remove("refresh_failure");
    map.insert("session_revoked".to_string(), json!(false));
    sync_credentials_encrypted(&mut updated);
    Some(updated)
}

fn reconcile_latest_client_credentials(
    account: &Value,
    codebuddy_cn_secret: Option<&str>,
) -> Option<Value> {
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
        if let Some(secret) = codebuddy_cn_secret {
            consider(client_credential_from_secret(secret, &uid, "codebuddy-ide"));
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
pub(super) async fn refresh_account_token_with<Load, Save, Request, Response, Sync>(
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
    refresh_account_token_with_reconcile(
        account, load, |_, next| { save(next); Ok(()) }, request, sync, |_| None, |_| false,
    ).await.unwrap()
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
    refresh_headers_for(ClientPlatform::current(), account, rt, device_token)
}

fn refresh_headers_for(
    platform: ClientPlatform,
    account: &Value,
    rt: &str,
    device_token: Option<&str>,
) -> HashMap<String, String> {
    if platform.is_linux_domestic(edition_of(account)) {
        return linux_refresh_headers(account, rt);
    }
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
    headers.insert("User-Agent".to_string(), desktop_user_agent_for(platform, edition_of(account)));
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

/// 桌面快照是否已经推进到比 API 明文更新的一代。
///
/// 只有拿到「桌面侧刷新时间/有效期晚于 API 明文」这类证据才判定已被客户端接管；
/// 没有证据时不阻断 API 刷新 —— 否则只要切过一次号，账号的明文 AT 就永远不再刷新，
/// 到期后签到/积分一律 401「请重新登录」。
fn desktop_generation_advanced(account: &Value) -> bool {
    let Some(desktop) = desktop_credentials_for_switch(account) else {
        return false;
    };
    // 桌面侧是明文 RT 时可直接比较：不同即说明桌面已经轮换过。
    if !is_envelope(&desktop, "refresh_token")
        && secret_value(&desktop, "refresh_token") != secret_value(account, "refresh_token")
    {
        return true;
    }
    for key in ["refreshedAt", "expiresAt", "refreshExpiresAt"] {
        if let (Some(api), Some(desktop_ts)) = (norm_ts(account.get(key)), norm_ts(desktop.get(key))) {
            if desktop_ts > api {
                return true;
            }
        }
    }
    false
}

/// 官方 Linux 客户端刷新 token 的出站主机。
///
/// 官方 Linux 5.11.8 由内置 CLI 发起刷新，打的是 `www.workbuddy.cn`（与 chat
/// 同一主机），`X-Domain` 与之一致；不是账号库里记的 `www.codebuddy.cn`。
const LINUX_REFRESH_ENDPOINT: &str = "https://www.workbuddy.cn";
const LINUX_REFRESH_DOMAIN: &str = "www.workbuddy.cn";

/// 刷新端点。国内版在 Linux 上对齐官方 Linux 客户端的主机，其余不变。
fn refresh_url(variant: Edition) -> String {
    refresh_url_for(ClientPlatform::current(), variant)
}

fn refresh_url_for(platform: ClientPlatform, variant: Edition) -> String {
    let endpoint = if platform.is_linux_domestic(variant) {
        LINUX_REFRESH_ENDPOINT
    } else {
        variant.api_endpoint()
    };
    format!("{endpoint}{}/auth/token/refresh", variant.api_prefix())
}

/// 官方 Linux 客户端（WorkBuddy 5.11.8 / CLI 2.176.0）刷新请求的头族。
///
/// 2026-12-22 真机抓包（Ubuntu 26.04，会话持续可用）逐头对齐：
///
/// ```text
/// Accept: application/json, text/plain, */*
/// Content-Type: application/json
/// X-Requested-With: XMLHttpRequest
/// X-Domain: www.workbuddy.cn
/// X-Refresh-Token / X-Auth-Refresh-Source: plugin
/// X-Client-Version / X-Client-Platform: linux / X-Client-Product: WorkBuddy
/// Authorization / X-User-Id / X-Product: SaaS
/// User-Agent: WorkBuddy/5.11.8 WorkBuddy/5.11.8 CLI/2.176.0
/// X-Request-ID: <32 hex>
/// ```
///
/// 与 Windows 形态的差别：**没有** Origin / Referer / X-CodeBuddy-Request /
/// Accept-Language / trace 头族，也**没有**任何设备令牌头（刷新由 CLI 进程发起，
/// 不经桌面端的设备令牌注入）。`Content-Type` 由 `http_request` 统一设置，
/// 这里不重复放，否则会出现两个 `Content-Type`。
fn linux_refresh_headers(account: &Value, rt: &str) -> HashMap<String, String> {
    let mut headers = build_auth_headers(account);
    headers.remove("Content-Type");
    if get_str(account, "access_token").is_none() {
        headers.remove("Authorization");
    }
    headers.insert(
        "Accept".to_string(),
        "application/json, text/plain, */*".to_string(),
    );
    headers.insert("X-Requested-With".to_string(), "XMLHttpRequest".to_string());
    headers.insert("X-Domain".to_string(), LINUX_REFRESH_DOMAIN.to_string());
    headers.insert("X-Refresh-Token".to_string(), rt.to_string());
    headers.insert("X-Auth-Refresh-Source".to_string(), "plugin".to_string());
    headers.extend(official::linux_client_identity_headers());
    headers.insert("X-Product".to_string(), "SaaS".to_string());
    headers.insert(
        "User-Agent".to_string(),
        desktop_user_agent_for(ClientPlatform::Linux, Edition::Domestic),
    );
    headers.insert("X-Request-ID".to_string(), official::hex_v7());
    headers
}

async fn refresh_account_token_with_reconcile<Load, Save, Request, Response, Sync, Reconcile, Defer>(
    mut account: Value,
    load: Load,
    save: Save,
    request: Request,
    sync: Sync,
    reconcile: Reconcile,
    defer: Defer,
) -> Result<Value, String>
where
    Load: Fn() -> Vec<Value>,
    Save: Fn(&Value, &Value) -> Result<(), String>,
    Request: Fn(String, HashMap<String, String>) -> Response,
    Response: std::future::Future<Output = Value>,
    Sync: Fn(&Value, Option<&str>),
    Reconcile: Fn(&Value) -> Option<Value>,
    Defer: Fn(&Value) -> bool,
{
    let uid = account
        .get("uid")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    // 缺 uid 的账号（导入数据可能没有）仍必须进同一把锁：退回用账号 id 作为身份，
    // 否则并发刷新会把同一个 RT 提交两次。
    let lock_identity = if !uid.is_empty() {
        uid.clone()
    } else {
        account
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };
    // 同账号刷新串行化：并发提交同一个 refresh token 会被上游判成重放，
    // 吊销整个 token 家族（详见 [`credential_lock`] 的取证）。
    let _guard = if lock_identity.is_empty() {
        None
    } else {
        Some(credential_lock(edition_of(&account), &lock_identity).lock_owned().await)
    };

    // 同一 UID 可能有多条历史记录。只处理用户选中的那一条，删除后不能改用另一条。
    let stored_account = |expected: &Value| -> Result<Value, String> {
        let mut rows = load();
        let index = refresh_row_index(&rows, expected)?;
        Ok(rows.swap_remove(index))
    };
    let disk = stored_account(&account)?;
    // 等锁期间刷新、重新授权或桌面快照更新后，直接复用最新状态，避免重复请求。
    if refresh_blocked(&disk) || desktop_generation_advanced(&disk)
        || !same_api_credentials(&disk, &account)
        || epoch_ms(disk.get("refreshedAt")) > epoch_ms(account.get("refreshedAt"))
    {
        return Ok(disk);
    }
    account = disk;
    // 等锁期间可能已切入客户端；以最新凭据重新检查归属，不轮换客户端正在使用的 RT。
    if defer(&account) {
        return Ok(account);
    }
    if let Some(reconciled) = reconcile(&account) {
        save(&account, &reconciled)?;
        return Ok(reconciled);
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
        return Ok(account);
    }

    if rt.is_empty() {
        let before = account.clone();
        account["needs_relogin"] = json!(true);
        account["needs_relogin_reason"] = json!("缺少 refresh token，无法刷新，需重新登录");
        save(&before, &account)?;
        return Ok(account);
    }

    // 写盘失败后短时间内只重试本地保存。仍用原请求的凭据核对，不能回滚扫码授权。
    if let Some(recent) = recent_refresh(&account, &rt, now_ms()) {
        if get_str(&account, "id") != get_str(&recent.account, "id") {
            return Err("存在相同授权的其他账号记录，请重新加载账号列表。".to_string());
        }
        if let Some(before) = recent.pending_before {
            save(&before, &recent.account)?;
            remember_recent_refresh(&recent.account, &rt, recent.refreshed_at_ms, None);
            if !refresh_blocked(&recent.account) {
                sync(&recent.account, previous_access_token.as_deref());
            }
        }
        return Ok(recent.account);
    }
    // Transient failures are bounded per token generation. The old access token
    // remains usable while the caller waits for the next retry window.
    if refresh_backoff_active(&account, &rt, now_ms()) {
        return Ok(account);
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
    let url = refresh_url(variant);
    let resp = request(url, headers).await;

    // 🔴🔴 `code == -1` 是 **HTTP 层的网络失败**（DNS 解析不了 / 超时 / 连接被拒），
    // 不是「refresh token 失效」。`http_request` 对网络错误一律返回 `{"code": -1, ...}`
    // （见 `config.rs` 的 `Err(e) => json!({"code": -1, ...})`）。
    //
    // 之前的写法把两者一视同仁 —— 网络抖一下就给号盖上 `needs_relogin`、**永久踢出反代池**
    // （`eligible_accounts` 会跳过这种号），于是「网络一抖 → 整池罢工」。
    // 2026-10-11 一晚踩了两次：国内版 19:18 / 20:09、国际版 21:53 / 22:05，都是这个原因。
    //
    // A network error has an unknown outcome: the upstream may have accepted the
    // rotation even though the response never reached us. Do not replay the same
    // rotating refresh token here. Keep the old access token and use bounded
    // backoff for the next caller instead.
    if resp.get("http_status").is_none()
        && resp.get("code").and_then(Value::as_i64) == Some(-1)
    {
        note_transient_failure(&account, &rt, now_ms());
        return Ok(account);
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
        note_transient_failure(&account, &rt, now_ms());
        return Ok(account);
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
        note_transient_failure(&account, &rt, now_ms());
        return Ok(account);
    }

    // 等待响应时可能已经重新扫码或删除账号，落盘时还会在同一账号库事务中复核。
    let disk = stored_account(&account)?;
    if refresh_blocked(&disk) || !same_api_credentials(&disk, &account) {
        return Ok(disk);
    }
    let before = account.clone();
    let persist = |updated: &Value| {
        save(&before, updated).inspect_err(|_| {
            remember_recent_refresh(updated, &rt, now_ms(), Some(before.clone()));
        })
    };
    let status = resp.get("http_status").and_then(Value::as_i64);
    let code = resp.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if status.is_some_and(|s| !(200..300).contains(&s)) || (code != 0 && code != 200) {
        let code = if matches!(code, -1 | 0 | 200) { status.unwrap_or(code) } else { code };
        // Only an explicit credential refusal is terminal. Other business codes
        // are unknown outcomes and must not discard a still-usable access token or
        // turn a gateway/application error into a relogin verdict.
        let Some(failure) = classify_refresh_auth_failure(&resp) else {
            eprintln!(
                "[refresh] unknown non-success response; keeping current credentials account={uid} code={code}"
            );
            note_transient_failure(&account, &rt, now_ms());
            return Ok(account);
        };
        clear_refresh_backoff(&account);
        let kind = explicit_revocation(&resp).unwrap_or("explicit credential refusal");
        // 只停用被拒绝的 API 刷新凭据，不根据 invalid_grant 推断桌面会话已吊销。
        if matches!(failure, RefreshAuthFailure::InvalidGrant)
            && desktop_credentials_for_switch(&account).is_some()
        {
            account["refresh_failure"] = json!(API_INVALID_GRANT);
            persist(&account)?;
            return Ok(account);
        }
        account["needs_relogin"] = json!(true);
        match failure {
            RefreshAuthFailure::Revoked => {
                account["session_revoked"] = json!(true);
                account["refresh_failure"] = json!("revoked");
                account["needs_relogin_reason"] = json!(format!(
                    "上游明确报告 refresh token 已吊销（{kind}，code={code}）。请重新扫码登录。"
                ));
            }
            RefreshAuthFailure::InvalidGrant => {
                account["session_revoked"] = json!(false);
                account["refresh_failure"] = json!("invalid_grant");
                account["needs_relogin_reason"] = json!(format!(
                    "上游明确返回 invalid_grant（{kind}，code={code}）。当前 refresh token 无法使用，\
                     但未据此断言整个会话已被吊销；请重新扫码登录。"
                ));
            }
        }
        persist(&account)?;
        return Ok(account);
    }

    let data = resp.get("data").cloned().unwrap_or_else(|| json!({}));
    let new_at = data
        .get("accessToken")
        .and_then(|v| v.as_str())
        .or_else(|| data.get("access_token").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let Some(new_at) = new_at else {
        eprintln!(
            "[refresh] successful response omitted accessToken; keeping current credentials account={uid}"
        );
        note_transient_failure(&account, &rt, now_ms());
        return Ok(account);
    };

    account["access_token"] = json!(new_at);
    if let Some(new_rt) = data
        .get("refreshToken")
        .and_then(|v| v.as_str())
        .or_else(|| data.get("refresh_token").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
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
            .map(|e| now_ms().saturating_add(e.saturating_mul(1000))),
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
    let refreshed_at = now_ms();
    account["refreshedAt"] = json!(refreshed_at);
    clear_refresh_backoff(&account);
    let map = account.as_object_mut().unwrap();
    map.remove("needs_relogin");
    map.remove("needs_relogin_reason");
    map.remove("refresh_failure");
    map.insert("session_revoked".to_string(), json!(false));
    sync_credentials_encrypted(&mut account);
    persist(&account)?;
    remember_recent_refresh(&account, &rt, refreshed_at, None);
    // 同步失败不阻断保活；生产入口负责 Windows CLI 配置同步。
    sync(&account, previous_access_token.as_deref());
    Ok(account)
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
    if refresh_blocked(account) || recently_refreshed(account, now) {
        return false;
    }
    let imported_at = account.get("importedAt").and_then(Value::as_i64);
    let source_refresh_at = account.get("refreshedAt").and_then(Value::as_i64);
    // Imported credentials without source refresh metadata may share a rotating token
    // family with WorkBuddy; defer background refresh until the import guard expires.
    if source_refresh_at.is_none()
        && imported_at.is_some_and(|at| {
            let elapsed = now.saturating_sub(at);
            elapsed >= 0 && elapsed < MIN_AUTO_REFRESH_INTERVAL_MS
        })
    {
        // Keepalive may proceed when normal request-time refresh would soon be needed.
        let expiring_soon = account
            .get("expiresAt")
            .and_then(Value::as_i64)
            .is_some_and(|expires_at| expires_at.saturating_sub(now) <= DEFAULT_REFRESH_LEAD_MS);
        if !expiring_soon {
            return false;
        }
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
        // 仅标记密文能力限制；本地快照不能证明旧的登录失败或吊销状态已恢复。
        if get_str(&acc, "refresh_token").is_none() && has_encrypted_credentials(&acc) {
            let healed = heal_encrypted_account(&mut acc);
            results.push(json!({
                "email": crate::modules::account::account_display_name(&acc),
                "status": "encrypted",
                "healed": healed,
            }));
            continue;
        }
        let fresh = match try_refresh_account_token(acc.clone()).await {
            Ok(fresh) => fresh,
            Err(error) => {
                results.push(json!({
                    "email": crate::modules::account::account_display_name(&acc),
                    "status": "failed", "error": error,
                }));
                continue;
            }
        };
        let failed = refresh_blocked(&fresh);
        let missing_rt = failed && get_str(&fresh, "refresh_token").is_none();
        results.push(json!({
            "email": crate::modules::account::account_display_name(&fresh),
            "status": if missing_rt { "missing_rt" } else if failed { "failed" } else if refresh_updated(&acc, &fresh) { "ok" } else { "unchanged" },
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

    #[test]
    fn active_cn_ide_account_is_excluded_only_for_the_matching_domestic_refresh_token() {
        let account = json!({
            "uid": "shared-uid",
            "edition": "domestic",
            "access_token": "account-access",
            "refresh_token": "same-family-refresh",
        });
        let secret = json!({
            "token": "native-access",
            "refreshToken": "same-family-refresh",
            "expiresAt": 1_900_000_000_000_i64,
            "account": {"uid": "shared-uid"},
        })
        .to_string();

        // With no WorkBuddy auth-file UID, the existing guard alone leaves this account eligible.
        assert!(!is_active_client_account_with(&account, None));
        assert!(is_active_codebuddy_cn_account_with(&account, Some(&secret)));
        assert!(!is_active_codebuddy_cn_account_with(
            &account,
            Some(&json!({
                "token": "native-access",
                "refreshToken": "different-family-refresh",
                "expiresAt": 1_900_000_000_000_i64,
                "account": {"uid": "shared-uid"},
            }).to_string())
        ));
        assert!(!is_active_codebuddy_cn_account_with(
            &account,
            Some(&json!({
                "token": "native-access",
                "refreshToken": "same-family-refresh",
                "expiresAt": 1_900_000_000_000_i64,
                "account": {"uid": "different-uid"},
            }).to_string())
        ));
        assert!(!is_active_codebuddy_cn_account_with(
            &json!({
                "uid": "shared-uid",
                "edition": "international",
                "refresh_token": "same-family-refresh",
            }),
            Some(&secret),
        ));
    }

    #[tokio::test]
    async fn bound_desktop_snapshot_blocks_old_api_refresh_without_side_effects() {
        for (desktop_at, desktop_rt) in [
            (json!({"$wbEncrypted":1,"envelope":"synthetic"}), json!("api-r")),
            (json!("desktop-a"), json!("rotated-desktop-r")),
            (json!("desktop-a"), json!({"$wbEncrypted":1,"envelope":"synthetic"})),
        ] {
            let stale = json!({"uid":"bound-snapshot-user", "edition":"international", "access_token":"api-a", "refresh_token":"api-r", "refreshedAt":1000});
            let mut disk = stale.clone();
            disk["desktop_credentials"] = json!({
                "uid":"bound-snapshot-user", "edition":"international",
                "access_token":desktop_at, "refresh_token":desktop_rt, "refreshedAt":2000,
                "api_access_token":"api-a", "api_refresh_token":"api-r"
            });
            let result = refresh_account_token_with_reconcile(
                stale, || vec![disk.clone()],
                |_, _| panic!("bound snapshot must not persist a refresh verdict"),
                |_: String, _: HashMap<String, String>| async { panic!("must not submit the old API RT") },
                |_: &Value, _: Option<&str>| panic!("must not sync API credentials"),
                |_: &Value| panic!("must not reconcile desktop credentials into API pair"),
                |_: &Value| false,
            ).await.unwrap();
            assert_eq!(result, disk);
            assert_eq!(get_str(&result, "access_token").as_deref(), Some("api-a"));
        }
    }

    /// 快照只是同一代的加密表示时，必须继续刷新 API 明文：
    /// 否则切过一次号的账号 AT 到期后再也刷不新，签到/积分一直 401「请重新登录」。
    #[tokio::test]
    async fn same_generation_desktop_snapshot_does_not_block_api_refresh() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let account = json!({
            "uid": "same-gen-user", "edition": "international",
            "access_token": "api-a", "refresh_token": "api-r",
            "refreshedAt": 1000, "expiresAt": 1500,
        });
        let mut disk = account.clone();
        disk["desktop_credentials"] = json!({
            "uid": "same-gen-user", "edition": "international",
            "access_token": {"$wbEncrypted":1,"envelope":"synthetic"},
            "refresh_token": {"$wbEncrypted":1,"envelope":"synthetic"},
            "refreshedAt": 1000, "expiresAt": 1500,
            "api_access_token": "api-a", "api_refresh_token": "api-r",
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_request = Arc::clone(&calls);
        let result = refresh_account_token_with_reconcile(
            account,
            || vec![disk.clone()],
            |_, _| Ok(()),
            move |_: String, _: HashMap<String, String>| {
                calls_for_request.fetch_add(1, Ordering::SeqCst);
                async {
                    json!({"code":0,"data":{"accessToken":"new-api-a","refreshToken":"new-api-r","expiresIn":3600}})
                }
            },
            |_: &Value, _: Option<&str>| {},
            |_: &Value| None,
            |_: &Value| false,
        )
        .await.unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "同一代桌面快照不能阻断 API 明文刷新"
        );
        assert_eq!(get_str(&result, "access_token").as_deref(), Some("new-api-a"));
    }

    /// 桌面仍绑定快照时，invalid_grant 不代表「账号要重新登录」：不打红标。
    #[tokio::test]
    async fn invalid_grant_with_bound_snapshot_does_not_flag_relogin() {
        let account = json!({
            "uid": "bound-invalid-grant-user", "edition": "international",
            "access_token": "api-a", "refresh_token": "api-r", "refreshedAt": 1000,
        });
        let mut disk = account.clone();
        disk["desktop_credentials"] = json!({
            "uid": "bound-invalid-grant-user", "edition": "international",
            "access_token": {"$wbEncrypted":1,"envelope":"synthetic"},
            "refresh_token": {"$wbEncrypted":1,"envelope":"synthetic"},
            "api_access_token": "api-a", "api_refresh_token": "api-r",
        });
        let saved = std::cell::RefCell::new(None);
        let result = refresh_account_token_with_reconcile(
            account.clone(),
            || vec![disk.clone()],
            |_, updated| { *saved.borrow_mut() = Some(updated.clone()); Ok(()) },
            |_: String, _: HashMap<String, String>| async {
                json!({"http_status": 400, "code": 400, "error": "invalid_grant", "error_description": "refresh token is invalid"})
            },
            |_: &Value, _: Option<&str>| {},
            |_: &Value| None,
            |_: &Value| false,
        )
        .await.unwrap();
        assert_ne!(
            result.get("needs_relogin").and_then(Value::as_bool),
            Some(true),
            "桌面接管时的 invalid_grant 不应把账号标成需重新登录"
        );
        assert_eq!(get_str(&result, "access_token").as_deref(), Some("api-a"));
        assert_eq!(result["refresh_failure"], "api_invalid_grant");
        assert_eq!(result["desktop_credentials"], disk["desktop_credentials"]);
        assert_eq!(saved.into_inner().as_ref(), Some(&result));
        assert!(!needs_refresh(&result, &json!({})));
        assert!(!should_keepalive(&result, now_ms(), 0));

        // A caller queued before the refusal must consult the saved decision under the lock.
        let waiting = refresh_account_token_with(
            account,
            || vec![result.clone()],
            |_| panic!("a rejected generation must not be rewritten"),
            |_, _| async { panic!("a rejected generation must not be submitted again") },
            |_, _| panic!("must not sync"),
        ).await;
        assert_eq!(waiting, result);
    }

    #[tokio::test]
    async fn changed_api_pair_is_not_blocked_by_old_desktop_snapshot() {
        let account = json!({
            "uid":"new-snapshot-pair-user", "edition":"international",
            "access_token":"new-api-a", "refresh_token":"new-api-r", "expiresAt":1,
            "credentials_encrypted":false,
            "desktop_credentials":{
                "uid":"new-snapshot-pair-user", "edition":"international",
                "access_token":{"$wbEncrypted":1}, "refresh_token":{"$wbEncrypted":1},
                "api_access_token":"old-api-a", "api_refresh_token":"old-api-r"
            }
        });
        let requests = std::cell::Cell::new(0);
        let result = refresh_account_token_with(
            account.clone(), || vec![account.clone()],
            |_: &Value| panic!("transient response must not save"),
            |_: String, _: HashMap<String, String>| {
                requests.set(requests.get() + 1);
                async { json!({"code":-1,"message":"offline test transport failure"}) }
            },
            |_: &Value, _: Option<&str>| panic!("transient response must not sync"),
        ).await;
        assert_eq!(requests.get(), 1);
        assert_eq!(result, account);
    }

    #[test]
    fn encrypted_healing_does_not_clear_real_credential_refusals() {
        for (revoked, failure) in [(true, "revoked"), (false, "invalid_grant")] {
            let mut account = json!({
                "access_token":{"$wbEncrypted":1}, "refresh_token":{"$wbEncrypted":1},
                "needs_relogin":true, "needs_relogin_reason":"explicit upstream credential refusal",
                "session_revoked":revoked, "refresh_failure":failure
            });
            assert!(!heal_encrypted_account(&mut account));
            assert_eq!(account["needs_relogin"], true);
            assert_eq!(account["session_revoked"], revoked);
            assert_eq!(account["refresh_failure"], failure);
            assert_eq!(account["needs_relogin_reason"], "explicit upstream credential refusal");
        }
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
        let h = refresh_headers_for(ClientPlatform::Windows, &cn, "rt", Some("v3:refresh-token"));
        let version = crate::modules::edition::desktop_version();
        let cli = crate::modules::edition::DESKTOP_CLI_VERSION;
        let expected_ua = format!("WorkBuddy/{version} WorkBuddy/{version} CLI/{cli}");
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
        let h2 = refresh_headers_for(ClientPlatform::Windows, &intl, "rt", None);
        assert_eq!(h2.get("X-Auth-Refresh-Source").map(String::as_str), Some("plugin"));
        assert_eq!(h2.get("X-Domain").map(String::as_str), Some("www.workbuddy.ai"));
        assert_eq!(h2.get("Accept-Language").map(String::as_str), Some("en-US"));
    }

    /// Linux 上国内版刷新必须与官方 Linux 客户端（5.11.8 真机抓包）逐头一致：
    /// 自报 `X-Client-Platform: linux`，打 www.workbuddy.cn，不带 Windows 才有的
    /// Origin / Referer / X-CodeBuddy-Request / trace 头和任何设备令牌头。
    #[test]
    fn linux_refresh_matches_official_linux_client() {
        let cn = json!({
            "uid": "u1",
            "edition": "domestic",
            "access_token": "at",
            "refresh_token": "rt",
            "domain": "www.codebuddy.cn",
        });
        let h = refresh_headers_for(ClientPlatform::Linux, &cn, "rt", None);
        let version = "5.11.8";
        let cli = "2.176.0";
        let mut keys: Vec<&str> = h.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "Accept",
                "Authorization",
                "User-Agent",
                "X-Auth-Refresh-Source",
                "X-Client-Platform",
                "X-Client-Product",
                "X-Client-Version",
                "X-Domain",
                "X-Product",
                "X-Refresh-Token",
                "X-Request-ID",
                "X-Requested-With",
                "X-User-Id",
            ]
        );
        assert_eq!(h["Accept"], "application/json, text/plain, */*");
        assert_eq!(h["Authorization"], "Bearer at");
        assert_eq!(h["X-Auth-Refresh-Source"], "plugin");
        assert_eq!(h["X-Client-Platform"], "linux");
        assert_eq!(h["X-Client-Product"], "WorkBuddy");
        assert_eq!(h["X-Client-Version"], version);
        assert_eq!(h["X-Domain"], "www.workbuddy.cn");
        assert_eq!(h["X-Product"], "SaaS");
        assert_eq!(h["X-Refresh-Token"], "rt");
        assert_eq!(h["X-Requested-With"], "XMLHttpRequest");
        assert_eq!(h["X-User-Id"], "u1");
        assert_eq!(h["X-Request-ID"].len(), 32);
        assert_eq!(
            h["User-Agent"],
            format!("WorkBuddy/{version} WorkBuddy/{version} CLI/{cli}")
        );

        assert_eq!(
            refresh_url_for(ClientPlatform::Linux, Edition::Domestic),
            "https://www.workbuddy.cn/v2/plugin/auth/token/refresh"
        );
        assert_eq!(
            refresh_url_for(ClientPlatform::Windows, Edition::Domestic),
            "https://www.codebuddy.cn/v2/plugin/auth/token/refresh"
        );
        // 国际版不受 Linux 形态影响。
        assert_eq!(
            refresh_url_for(ClientPlatform::Linux, Edition::International),
            "https://www.workbuddy.ai/v2/plugin/auth/token/refresh"
        );
        let intl = json!({"uid": "u2", "edition": "international", "access_token": "at"});
        let h2 = refresh_headers_for(ClientPlatform::Linux, &intl, "rt", None);
        assert!(!h2.keys().any(|k| k.starts_with("X-Client-")));
        assert_eq!(h2["X-Domain"], "www.workbuddy.ai");
        // 除每次随机的 trace / 请求 id 外，与 Windows 形态完全一致。
        let stable = |mut h: HashMap<String, String>| {
            for key in official::trace_headers().keys() {
                h.remove(key);
            }
            h.remove("X-Request-ID");
            h
        };
        let windows = refresh_headers_for(ClientPlatform::Windows, &intl, "rt", None);
        assert_eq!(stable(h2), stable(windows));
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

    #[test]
    fn refresh_request_headers_preserve_credentials_across_platforms_and_editions() {
        for platform in [ClientPlatform::Windows, ClientPlatform::MacOs, ClientPlatform::Linux] {
            for edition in [Edition::Domestic, Edition::International] {
                let mut account = json!({
                    "edition": edition.key(),
                    "uid": "fixture-user",
                    "access_token": "fixture-at",
                });
                let headers = refresh_headers_for(platform, &account, "fixture-rt", None);
                assert_eq!(headers["Authorization"], "Bearer fixture-at");
                assert_eq!(headers["X-Refresh-Token"], "fixture-rt");
                assert_eq!(headers["X-User-Id"], "fixture-user");
                assert_eq!(
                    headers.keys().any(|key| key.starts_with("X-Client-")),
                    platform.is_linux_domestic(edition),
                );
                account.as_object_mut().unwrap().remove("access_token");
                let refresh_only = refresh_headers_for(platform, &account, "fixture-rt", None);
                assert!(!refresh_only.contains_key("Authorization"));
                assert_eq!(refresh_only["X-Refresh-Token"], "fixture-rt");
            }
        }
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
            async {
                tokio::task::yield_now().await;
                json!({
                    "code": 12153,
                    "http_status": 401,
                    "message": "invalid_grant: refresh token revoked"
                })
            }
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
                account.clone(),
                || vec![account.clone()],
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
            account.clone(),
            || vec![account.clone()],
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
    async fn bare_http_401_keeps_credentials_and_backs_off() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let account = json!({
            "id": "bare-401",
            "uid": "bare-401-user",
            "access_token": "old-access",
            "refresh_token": "r"
        });
        let calls = AtomicUsize::new(0);
        let request = |_: String, _: HashMap<String, String>| {
            calls.fetch_add(1, Ordering::SeqCst);
            std::future::ready(json!({"http_status": 401, "code": 401}))
        };

        for _ in 0..2 {
            let result = refresh_account_token_with(
                account.clone(),
                || vec![account.clone()],
                |_: &Value| panic!("bare HTTP 401 must not persist a relogin flag"),
                &request,
                |_: &Value, _: Option<&str>| panic!("bare HTTP 401 is not success"),
            )
            .await;
            assert_eq!(result["access_token"], "old-access");
            assert_eq!(result["refresh_token"], "r");
            assert_ne!(result["needs_relogin"], true);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "backoff suppresses immediate retry");
        assert_eq!(classify_refresh_auth_failure(&json!({"http_status": 401})), None);
    }

    #[tokio::test]
    async fn failed_http_status_cannot_commit_a_success_shaped_payload() {
        for status in [400, 401] {
            let account = json!({
                "id": format!("http-error-{status}"), "edition":"international",
                "access_token":"old", "refresh_token":"r",
            });
            let response = json!({
                "http_status":status, "code":0, "data":{"accessToken":"not-accepted"},
            });
            let result = refresh_account_token_with(
                account.clone(), || vec![account.clone()], |_| panic!("unexpected credential write"),
                |_, _| std::future::ready(response.clone()), |_, _| panic!("unexpected sync"),
            ).await;
            assert_eq!(result["access_token"], "old");
            assert!(!refresh_blocked(&result));
            assert!(refresh_backoff_active(&result, "r", now_ms()));
        }
    }

    #[tokio::test]
    async fn uidless_account_reauthorized_while_request_is_in_flight_keeps_new_generation() {
        let old = json!({"id":"reauth-id", "edition":"international", "refresh_token":"old"});
        let new = json!({"id":"reauth-id", "edition":"international", "refresh_token":"new"});
        let store = std::cell::RefCell::new(old.clone());
        let result = refresh_account_token_with(
            old, || vec![store.borrow().clone()], |_| panic!("must not replace reauthorization"),
            |_, _| {
                *store.borrow_mut() = new.clone();
                std::future::ready(json!({"http_status":400, "error":"invalid_grant"}))
            },
            |_, _| panic!("unexpected sync"),
        ).await;
        assert_eq!(result, new);
    }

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
                "message": "Authorization required",
                "msg": "12153:refresh token failed:idsvc token: invalid_grant: refresh token revoked (http 401)"
            })
        };
        let result = refresh_account_token_with(
            account.clone(),
            || vec![account.clone()],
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
    async fn network_failure_is_not_replayed_or_marked_relogin() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let account = json!({
            "id": "network-no-replay",
            "uid": "network-no-replay-user",
            "access_token": "old-access",
            "refresh_token": "network-refresh",
        });
        let calls = AtomicUsize::new(0);
        let request = |_: String, _: HashMap<String, String>| {
            calls.fetch_add(1, Ordering::SeqCst);
            async { json!({"code": -1, "message": "connection reset"}) }
        };
        let result = refresh_account_token_with(
            account.clone(),
            || vec![account.clone()],
            |_: &Value| {},
            request,
            |_: &Value, _: Option<&str>| {},
        )
        .await;

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(result["access_token"], "old-access");
        assert_ne!(result["needs_relogin"], true);
    }

    #[test]
    fn refresh_lead_and_backoff_have_bounded_defaults() {
        assert_eq!(refresh_lead_ms(&json!({})), 24 * 3_600_000);
        assert_eq!(refresh_lead_ms(&json!({"lazy_refresh_hours": 2})), 2 * 3_600_000);
        assert_eq!(refresh_lead_ms(&json!({"lazy_refresh_hours": -1})), 0);
        assert_eq!(transient_backoff_ms(1), 60_000);
        assert_eq!(transient_backoff_ms(2), 120_000);
        assert_eq!(transient_backoff_ms(6), 30 * 60_000);
        assert_eq!(transient_backoff_ms(9), 30 * 60_000);
    }

    #[tokio::test]
    async fn transient_refresh_failure_keeps_old_access_and_enters_backoff() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        for (case, status) in [("rate-limit", 429u16), ("server", 503u16)] {
            let account = json!({
                "id": format!("transient-backoff-{case}"),
                "uid": format!("transient-backoff-user-{case}"),
                "edition": "international",
                "access_token": "old-access",
                "refresh_token": format!("transient-refresh-{case}"),
            });
            let calls = Arc::new(AtomicUsize::new(0));
            let calls_for_request = Arc::clone(&calls);
            let request = move |_: String, _: HashMap<String, String>| {
                calls_for_request.fetch_add(1, Ordering::SeqCst);
                async move {
                    json!({"code": status, "http_status": status, "message": "upstream busy"})
                }
            };

            let first = refresh_account_token_with(
                account.clone(),
                || vec![account.clone()],
                |_: &Value| {},
                &request,
                |_: &Value, _: Option<&str>| {},
            )
            .await;
            let second = refresh_account_token_with(
                account.clone(),
                || vec![account.clone()],
                |_: &Value| {},
                &request,
                |_: &Value, _: Option<&str>| {},
            )
            .await;

            assert_eq!(calls.load(Ordering::SeqCst), 1, "case={case}");
            assert_eq!(first["access_token"], "old-access", "case={case}");
            assert_eq!(second["access_token"], "old-access", "case={case}");
            assert_ne!(first["needs_relogin"], true, "case={case}");
            assert_ne!(second["needs_relogin"], true, "case={case}");
        }
    }

    /// 上游返回 200 但 token 为空串时，绝不能把库里的有效凭据覆盖成空。
    #[tokio::test]
    async fn empty_success_tokens_do_not_wipe_stored_credentials() {
        let account = json!({
            "id": "empty-token",
            "uid": "empty-token-user",
            "edition": "international",
            "access_token": "old-access",
            "refresh_token": "old-refresh",
        });
        let store = StdMutex::new(vec![account.clone()]);
        let result = refresh_account_token_with(
            account,
            || store.lock().unwrap().clone(),
            |saved: &Value| store.lock().unwrap()[0] = saved.clone(),
            |_: String, _: HashMap<String, String>| async {
                json!({"code": 0, "data": {"accessToken": "   ", "refreshToken": ""}})
            },
            |_: &Value, _: Option<&str>| {},
        )
        .await;
        assert_eq!(result["access_token"], "old-access");
        assert_eq!(result["refresh_token"], "old-refresh");
        assert_eq!(store.lock().unwrap()[0]["access_token"], "old-access");
    }

    #[tokio::test]
    async fn same_uid_does_not_select_a_different_row_or_revive_a_deleted_one() {
        let target = json!({
            "uid":"test-duplicate", "edition":"international", "id":"selected",
            "access_token":"a", "refresh_token":"r",
        });
        let mut other = target.clone();
        other["id"] = json!("other");
        other["session_revoked"] = json!(true);
        for rows in [vec![other.clone()], vec![], vec![target.clone(), target.clone()]] {
            let result = refresh_account_token_with_reconcile(
                target.clone(), || rows.clone(), |_, _| panic!("no save"),
                |_, _| async { panic!("no request") }, |_, _| panic!("no sync"),
                |_| None, |_| false,
            ).await;
            assert!(result.is_err());
        }
        let result = refresh_account_token_with_reconcile(
            target.clone(), || vec![other.clone(), target.clone()], |_, _| panic!("no save"),
            |_, _| async { panic!("no request") }, |_, _| panic!("no sync"),
            |_| None, |_| true,
        ).await.unwrap();
        assert_eq!(result, target);
    }

    #[tokio::test]
    async fn failed_save_cache_never_crosses_local_ids() {
        let original = json!({
            "uid":"test-cache-duplicate", "edition":"international", "id":"first",
            "access_token":"a", "refresh_token":"r",
        });
        let mut other = original.clone();
        other["id"] = json!("second");
        let mut updated = original.clone();
        updated["access_token"] = json!("new");
        remember_recent_refresh(&updated, "r", now_ms(), Some(original.clone()));
        let result = refresh_account_token_with_reconcile(
            other.clone(), || vec![original.clone(), other.clone()], |_, _| panic!("no save"),
            |_, _| async { panic!("no request") }, |_, _| panic!("no sync"),
            |_| None, |_| false,
        ).await;
        assert!(result.is_err());
        assert_eq!(recent_refresh(&original, "r", now_ms()).unwrap().account, updated);
    }

    #[tokio::test]
    async fn failed_save_does_not_report_success_or_sync_and_waiters_only_retry_local_save() {
        for denied in [false, true] {
            let original = json!({
                "id":format!("save-error-{denied}"), "edition":"international",
                "access_token":"test-access", "refresh_token":"test-refresh",
            });
            let calls = std::cell::Cell::new(0);
            let syncs = std::cell::Cell::new(0);
            for fail_write in [true, true, false] {
                let result = refresh_account_token_with_reconcile(
                    original.clone(), || vec![original.clone()],
                    |before, after| {
                        assert!(same_api_credentials(before, &original));
                        assert_eq!(before["id"], original["id"]);
                        assert_eq!(refresh_blocked(after), denied);
                        if fail_write { Err("write failed".to_string()) } else { Ok(()) }
                    },
                    |_, _| {
                        calls.set(calls.get() + 1);
                        std::future::ready(if denied {
                            json!({"http_status":400, "error":"invalid_grant"})
                        } else {
                            json!({"code":0,"data":{"accessToken":"new-access","refreshToken":"new-refresh"}})
                        })
                    },
                    |_, _| syncs.set(syncs.get() + 1), |_| None, |_| false,
                ).await;
                if fail_write {
                    assert_eq!(result.unwrap_err(), "write failed");
                    assert_eq!(syncs.get(), 0);
                } else {
                    let saved = result.unwrap();
                    assert_eq!(refresh_updated(&original, &saved), !denied);
                    assert_eq!(syncs.get(), if denied { 0 } else { 1 });
                }
                assert_eq!(calls.get(), 1);
            }
        }
    }

    #[tokio::test]
    async fn successful_refresh_is_single_flight_when_disk_save_lags() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let account = json!({
            "id": "single-flight-no-save",
            "uid": "single-flight-no-save-user",
            "edition": "international",
            "access_token": "old-access",
            "refresh_token": "single-flight-refresh",
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_for_request = Arc::clone(&calls);
        let request = move |_: String, _: HashMap<String, String>| {
            calls_for_request.fetch_add(1, Ordering::SeqCst);
            async {
                json!({
                    "code": 0,
                    "data": {
                        "accessToken": "new-access",
                        "refreshToken": "new-refresh",
                        "expiresIn": 3600,
                    }
                })
            }
        };
        let (first, second) = tokio::join!(
            refresh_account_token_with(
                account.clone(),
                || vec![account.clone()],
                |_: &Value| {},
                &request,
                |_: &Value, _: Option<&str>| {},
            ),
            refresh_account_token_with(
                account.clone(),
                || vec![account.clone()],
                |_: &Value| {},
                &request,
                |_: &Value, _: Option<&str>| {},
            ),
        );

        assert_eq!(calls.load(Ordering::SeqCst), 1, "one refresh request per token generation");
        assert_eq!(first["access_token"], "new-access");
        assert_eq!(second["access_token"], "new-access");
        assert_eq!(first["refresh_token"], "new-refresh");
        assert_eq!(second["refresh_token"], "new-refresh");
    }

    #[test]
    fn explicit_auth_failures_distinguish_revocation_from_invalid_grant() {
        assert_eq!(classify_refresh_auth_failure(&json!({
            "externalRevocation": false, "requestId": "invalid_grant", "code": 12153
        })), None);
        assert_eq!(classify_refresh_auth_failure(&json!({
            "externalRevocation": true, "error": "invalid_grant"
        })), Some(RefreshAuthFailure::Revoked));
        assert_eq!(classify_refresh_auth_failure(&json!({
            "error": {"message": "refresh token revoked"}
        })), Some(RefreshAuthFailure::Revoked));
        assert_eq!(
            classify_refresh_auth_failure(&json!({"msg": "refresh token revoked"})),
            Some(RefreshAuthFailure::Revoked)
        );
        assert_eq!(
            classify_refresh_auth_failure(&json!({"msg": "invalid_grant: token rejected"})),
            Some(RefreshAuthFailure::InvalidGrant)
        );
        assert_eq!(
            classify_refresh_auth_failure(&json!({"code": 12153, "msg": "Session doesn't have required client"})),
            None
        );
    }

    #[tokio::test]
    async fn manual_refresh_reports_changes_without_returning_credentials() {
        let initial = json!({
            "access_token": "test-access", "refresh_token": "test-refresh", "refreshedAt": 123,
        });
        assert!(!refresh_updated(&initial, &initial));
        let mut updated = initial.clone();
        updated["refreshedAt"] = json!(124);
        assert!(refresh_updated(&initial, &updated));
        updated["refresh_failure"] = json!(API_INVALID_GRANT);
        updated["desktop_credentials"] = json!({"access_token": "test-desktop"});
        assert!(!refresh_updated(&initial, &updated));
        let meta = refresh_account_meta(updated).await.unwrap();
        assert_eq!(meta["refreshUpdated"], false);
        assert_eq!(meta["apiRefreshRejected"], true);
        assert!(!meta.to_string().contains("test-"));
    }

    #[tokio::test]
    async fn unknown_business_failure_keeps_access_and_backs_off_without_relogin() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let responses = [
            json!({"code": 12001, "http_status": 400, "message": "application-specific failure"}),
            json!({"code": 12153, "http_status": 401, "message": "Session doesn't have required client"}),
            json!({"code": 0, "data": {}}),
        ];
        for (case, response) in responses.into_iter().enumerate() {
            let account = json!({
                "uid": format!("unknown-business-user-{case}"),
                "access_token": "old-access",
                "refresh_token": "unknown-business-refresh"
            });
            let saved = StdMutex::new(None::<Value>);
            let calls = AtomicUsize::new(0);
            let request = |_: String, _: HashMap<String, String>| {
                calls.fetch_add(1, Ordering::SeqCst);
                std::future::ready(response.clone())
            };
            for _ in 0..2 {
                let result = refresh_account_token_with(
                    account.clone(),
                    || vec![account.clone()],
                    |account: &Value| *saved.lock().unwrap() = Some(account.clone()),
                    &request,
                    |_: &Value, _: Option<&str>| panic!("unknown failure cannot trigger success sync"),
                )
                .await;
                assert_eq!(result["access_token"], "old-access", "case={case}");
                assert_ne!(result["needs_relogin"], true, "case={case}");
            }
            assert!(saved.lock().unwrap().is_none(), "case={case}");
            assert_eq!(calls.load(Ordering::SeqCst), 1, "case={case}");
        }
    }

    #[tokio::test]
    async fn rejected_plaintext_refresh_is_not_reported_as_recovered() {
        let account = json!({"id":"failed-test","uid":"failed-refresh-user","access_token":{"$wbEncrypted":1},"refresh_token":"rejected-refresh"});
        let saved = StdMutex::new(None::<Value>);
        let result = refresh_account_token_with(
            account.clone(), || vec![account.clone()],
            |account: &Value| { *saved.lock().unwrap() = Some(account.clone()); },
            |_: String, _: HashMap<String, String>| async {
                json!({
                    "code": 12153,
                    "http_status": 401,
                    "message": "invalid_grant: test refresh expired"
                })
            },
            |_: &Value, _: Option<&str>| { panic!("失败刷新不可触发成功同步") },
        ).await;
        assert_eq!(result["needs_relogin"], true);
        assert_eq!(result["session_revoked"], false);
        assert_eq!(result["refresh_failure"], "invalid_grant");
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

    /// An opaque envelope cannot establish whether even a historical relogin verdict is obsolete.
    #[test]
    fn heal_encrypted_account_preserves_historical_relogin_without_authorization() {
        let mut acc = json!({
            "id": "a1",
            "uid": "u1",
            "access_token": {"$wbEncrypted": 1, "envelope": "x"},
            "needs_relogin": true,
            "needs_relogin_reason": "缺少 refresh token，无法保活，需重新登录",
        });

        assert!(!heal_encrypted_account(&mut acc));

        assert_eq!(acc["credentials_encrypted"], json!(true));
        assert_eq!(acc["needs_relogin"], json!(true));
        assert_eq!(acc["needs_relogin_reason"], "缺少 refresh token，无法保活，需重新登录");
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
    fn imported_account_without_source_refresh_time_is_deferred_from_auto_refresh() {
        let now = 1_800_000_000_000i64;
        let imported = json!({
            "access_token": "synthetic-access",
            "refresh_token": "synthetic-refresh",
            "expiresAt": now + 30 * 86_400_000,
            "importedAt": now - 60_000,
        });
        assert!(
            !should_keepalive(&imported, now, 0),
            "an import without source refresh time must not immediately rotate a shared token family"
        );
        assert!(
            should_keepalive(
                &imported,
                now + MIN_AUTO_REFRESH_INTERVAL_MS + 1,
                0,
            ),
            "the imported credential becomes eligible after the guard interval"
        );
        let expiring_soon = json!({
            "access_token": "synthetic-access",
            "refresh_token": "synthetic-refresh",
            "expiresAt": now + DEFAULT_REFRESH_LEAD_MS - 1,
            "importedAt": now - 60_000,
        });
        assert!(
            should_keepalive(&expiring_soon, now, 0),
            "a credential close to access-token expiry must remain eligible"
        );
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
    async fn waiting_refresh_defers_account_activated_by_switch() {
        let initial = json!({
            "id": "waiting-switch", "uid": "waiting-switch-user", "edition": "international",
            "access_token": "old-access", "refresh_token": "old-refresh",
            "credentials_encrypted": false,
        });
        let active = std::cell::Cell::new(false);
        let requests = std::cell::Cell::new(0);
        let switching = credential_lock(Edition::International, "waiting-switch-user")
            .try_lock_owned().unwrap();
        let refresh = refresh_account_token_with_reconcile(
            initial.clone(),
            || vec![initial.clone()],
            |_, _| panic!("deferred refresh must not mutate the store"),
            |_, _| {
                requests.set(requests.get() + 1);
                async { json!({"error": "mock network unavailable"}) }
            },
            |_, _| {},
            |_| None,
            |_| active.get(),
        );
        tokio::pin!(refresh);
        assert!(futures::poll!(refresh.as_mut()).is_pending());
        active.set(true);
        drop(switching);
        let result = refresh.await.unwrap();
        assert_eq!(requests.get(), 0, "refresh must recheck ownership after waiting for switch");
        assert_eq!(result, initial);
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
        let save = |_: &Value, account: &Value| {
            store.lock().unwrap()[0] = account.clone();
            Ok(())
        };
        let result = refresh_account_token_with_reconcile(
            initial,
            load,
            save,
            |_: String, _: HashMap<String, String>| async {
                panic!("reconciled client generation must skip network refresh")
            },
            |_: &Value, _: Option<&str>| {},
            |_: &Value| Some(reconciled.clone()),
            |_| false,
        )
        .await.unwrap();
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
