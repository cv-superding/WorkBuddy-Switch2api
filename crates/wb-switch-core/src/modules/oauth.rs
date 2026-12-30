//! OAuth 扫码登录采集（复刻 cockpit 流程）。
//!
//! 对照 server.py `oauth_start` / `oauth_poll`。
//!
//! ## 档位（国内版 / 国际版）
//!
//! 两个版本的登录**走不同域名、不同 `platform` 参数**，必须按档位发起：
//!
//! | 项 | 国内版 | 国际版 |
//! |---|---|---|
//! | API 基址 | `https://www.codebuddy.cn` | `https://www.workbuddy.ai` |
//! | `platform` 查询参数 | `workbuddy` | `workbuddy-ai` |
//!
//! 用错档位的参数会拿到不属于该档位的登录态。对照上游
//! `changexbc/workbuddy-switch` 的 `WbVariant::api_endpoint` / `oauth_platform`。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use crate::modules::account;
use crate::modules::config::{http_request, norm_ts, now_ms, now_secs, OAUTH_TIMEOUT_SECONDS};
use crate::modules::edition::{desktop_user_agent_for, ClientPlatform, Edition};
use crate::modules::{device_token, official};

/// 官方桌面端登录/换 token 链路的公共头。
///
/// `agent-harness` 的 `fetchAuthState()` / `loopGetToken()` 在未授权阶段固定带
/// `X-No-Authorization` 等 5 个 `X-No-*` 头 + trace 头族；桌面端主进程还会在
/// `/auth/token` 轮询上挂 Turing `X-Device-Token`（`device-token.js` 把
/// `token-issue` 列为设备令牌场景）。反代此前的扫码登录是「裸请求」，签发的
/// 会话在第一次对话后就会被上游按非官方客户端吊销。
async fn login_headers(edition: Edition, authorized: bool) -> HashMap<String, String> {
    let device_token = if edition == Edition::Domestic {
        device_token::current().await
    } else {
        None
    };
    login_headers_for(ClientPlatform::current(), edition, authorized, device_token)
}

fn login_headers_for(
    platform: ClientPlatform,
    edition: Edition,
    authorized: bool,
    device_token: Option<String>,
) -> HashMap<String, String> {
    let linux_domestic = platform.is_linux_domestic(edition);
    let mut h = HashMap::new();
    h.insert("Accept".to_string(), "application/json".to_string());
    h.insert("User-Agent".to_string(), desktop_user_agent_for(platform, edition));
    h.insert("X-Product".to_string(), "SaaS".to_string());
    h.insert("X-Domain".to_string(), edition.api_domain().to_string());
    if edition == Edition::Domestic {
        match device_token {
            Some(token) => {
                h.insert("X-Device-Token".to_string(), token);
            }
            None => {
                let error = if linux_domestic {
                    official::LINUX_DEVICE_TOKEN_ERROR
                } else {
                    "TURING_UNAVAILABLE"
                };
                h.insert("X-Device-Token-Error".to_string(), error.to_string());
            }
        }
    }
    // 官方 Linux 客户端的第一方请求统一带这三个头。登录请求本身没有抓到包，
    // 这里按其它第一方请求的形态对齐。
    if linux_domestic {
        h.extend(official::linux_client_identity_headers());
    }
    if !authorized {
        for key in [
            "X-No-Authorization",
            "X-No-User-Id",
            "X-No-Enterprise-Id",
            "X-No-Department-Info",
            "X-No-Tenant-Id",
        ] {
            h.insert(key.to_string(), "true".to_string());
        }
    }
    for (k, v) in official::trace_headers() {
        h.insert(k, v);
    }
    h
}

#[derive(Default)]
struct OAuthInfo {
    state: String,
    /// 发起本次登录用的档位；轮询必须沿用同一档位，否则域名/platform 对不上。
    edition: Edition,
    expires_at: i64,
    done: bool,
    result: Option<Value>,
    error: Option<String>,
}

static OAUTH_STATES: OnceLock<Mutex<HashMap<String, OAuthInfo>>> = OnceLock::new();

fn oauth_states() -> &'static Mutex<HashMap<String, OAuthInfo>> {
    OAUTH_STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 发起登录（国内版）。保留旧签名，老调用点行为不变。
pub async fn oauth_start() -> Result<Value, String> {
    oauth_start_for(Edition::Domestic).await
}

/// 按档位发起登录：向官方申请 state，返回 loginId / verificationUri / expiresIn。
///
/// **国际版必须用 `platform=workbuddy-ai` + `www.workbuddy.ai`**，否则拿到的是
/// 国内版登录态。
pub async fn oauth_start_for(edition: Edition) -> Result<Value, String> {
    let login_id = format!("wb_{}", uuid::Uuid::new_v4().simple());
    let url = format!(
        "{}{}/auth/state?platform={}",
        edition.api_endpoint(),
        edition.api_prefix(),
        edition.oauth_platform()
    );
    let headers = login_headers(edition, false).await;
    let resp = http_request(&url, "POST", Some(json!({})), Some(&headers)).await;
    let data = resp.get("data").cloned().unwrap_or_else(|| json!({}));
    let state = data
        .get("state")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if state.is_empty() {
        let snippet = serde_json::to_string(&resp)
            .unwrap_or_default()
            .chars()
            .take(300)
            .collect::<String>();
        return Err(format!("auth/state 响应缺少 state: {snippet}"));
    }
    let auth_url = data
        .get("authUrl")
        .and_then(|v| v.as_str())
        .or_else(|| data.get("auth_url").and_then(|v| v.as_str()))
        .or_else(|| data.get("url").and_then(|v| v.as_str()))
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("{}/login?state={state}", edition.api_endpoint()));

    let mut map = oauth_states().lock().unwrap();
    map.insert(
        login_id.clone(),
        OAuthInfo {
            state,
            edition,
            expires_at: now_secs() + OAUTH_TIMEOUT_SECONDS,
            ..Default::default()
        },
    );
    drop(map);

    Ok(json!({
        "loginId": login_id,
        "verificationUri": auth_url,
        "expiresIn": OAUTH_TIMEOUT_SECONDS,
        "edition": edition.key(),
    }))
}

/// 轮询一次官方 token 接口。成功则拉取账号信息并入库。
pub async fn oauth_poll(login_id: &str) -> Value {
    let (state, endpoint) = {
        let mut map = oauth_states().lock().unwrap();
        let Some(info) = map.get_mut(login_id) else {
            return json!({"done": true, "error": "登录请求不存在"});
        };
        if info.done {
            return json!({"done": true, "result": info.result.clone(), "error": info.error.clone()});
        }
        if now_secs() > info.expires_at {
            info.done = true;
            info.error = Some("登录超时".to_string());
            return json!({"done": true, "error": "登录超时"});
        }
        // 轮询必须沿用发起时那个档位，否则域名对不上
        (info.state.clone(), info.edition)
    };
    let url = format!(
        "{}{}/auth/token?state={state}",
        endpoint.api_endpoint(),
        endpoint.api_prefix()
    );
    let poll_headers = login_headers(endpoint, false).await;
    let resp = http_request(&url, "GET", None, Some(&poll_headers)).await;
    let code = resp.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if code != 0 && code != 200 {
        return json!({"done": false});
    }
    let data = resp.get("data").cloned().unwrap_or_else(|| json!({}));
    let access_token = data
        .get("accessToken")
        .and_then(|v| v.as_str())
        .or_else(|| data.get("access_token").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    if access_token.is_empty() {
        return json!({"done": false});
    }

    // 拉取账号信息（同一档位域名）
    let account_url = format!(
        "{}{}/login/account?state={state}",
        endpoint.api_endpoint(),
        endpoint.api_prefix()
    );
    let mut headers = login_headers(endpoint, true).await;
    headers.insert(
        "Authorization".to_string(),
        format!("Bearer {access_token}"),
    );
    let domain = data.get("domain").and_then(|v| v.as_str()).unwrap_or("");
    if !domain.is_empty() {
        headers.insert("X-Domain".to_string(), domain.to_string());
    }
    let acc_resp = http_request(&account_url, "GET", None, Some(&headers)).await;
    let acc_data = acc_resp.get("data").cloned().unwrap_or_else(|| json!({}));

    let uid = acc_data
        .get("uid")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let nickname = acc_data
        .get("nickname")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let email = oauth_profile_email(&acc_data);

    let expires_at = norm_ts(data.get("expiresAt").or_else(|| data.get("expires_at")));
    let expires_at = match expires_at {
        Some(v) => Some(v),
        None => data
            .get("expiresIn")
            .and_then(|v| v.as_i64())
            .map(|e| now_ms() + e * 1000),
    };
    let refresh_expires_at = norm_ts(
        data.get("refreshExpiresAt")
            .or_else(|| data.get("refresh_expires_at")),
    );
    let refresh_expires_at = match refresh_expires_at {
        Some(v) => Some(v),
        None => data
            .get("refreshExpiresIn")
            .and_then(|v| v.as_i64())
            .map(|e| now_ms() + e * 1000),
    };

    let account = json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "uid": uid,
        "nickname": nickname,
        "email": email,
        "enterpriseName": acc_data.get("enterpriseName"),
        "enterpriseId": acc_data.get("enterpriseId"),
        "access_token": access_token,
        "refresh_token": data.get("refreshToken").and_then(|v| v.as_str())
            .or_else(|| data.get("refresh_token").and_then(|v| v.as_str()))
            .map(|s| s.to_string()),
        "token_type": data.get("tokenType").and_then(|v| v.as_str())
            .or_else(|| data.get("token_type").and_then(|v| v.as_str()))
            .unwrap_or("Bearer")
            .to_string(),
        "domain": domain.to_string(),
        // 标记来源档位：后续刷新/切换都据此选域名与认证文件
        "edition": endpoint.key(),
        "expiresAt": expires_at,
        "refreshExpiresAt": refresh_expires_at,
        "auth_raw": data,
        "profile_raw": acc_data,
        "createdAt": now_ms(),
        // 刚拿到的 token 不需要立刻轮换；不写这个字段的话，下一次启动的保活会
        // 马上再刷新一次，白白多一轮 refresh token 轮换（上游会判重用并吊销）。
        "refreshedAt": now_ms(),
    });

    let account = match account::save_collected_account(account) {
        Ok(saved) => saved,
        Err(error) => {
            let error = format!("保存账号失败: {error}");
            let mut map = oauth_states().lock().unwrap();
            if let Some(info) = map.get_mut(login_id) {
                info.done = true;
                info.error = Some(error.clone());
            }
            return json!({"done": true, "error": error});
        }
    };

    let result = account::account_meta(&account);
    let mut map = oauth_states().lock().unwrap();
    if let Some(info) = map.get_mut(login_id) {
        info.done = true;
        info.result = Some(result.clone());
    }
    drop(map);

    json!({"done": true, "result": result})
}

fn oauth_profile_email(profile: &Value) -> Option<String> {
    profile
        .get("email")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn static_headers(mut h: HashMap<String, String>) -> HashMap<String, String> {
        for key in official::trace_headers().keys() {
            h.remove(key);
        }
        h
    }

    #[test]
    fn linux_login_identity_applies_only_to_the_domestic_edition() {
        let cn = login_headers_for(ClientPlatform::Linux, Edition::Domestic, false, None);
        assert_eq!(cn["User-Agent"], "WorkBuddy/5.11.8 WorkBuddy/5.11.8 CLI/2.176.0");
        assert_eq!(cn["X-Client-Platform"], "linux");
        assert_eq!(cn["X-Client-Version"], "5.11.8");
        assert_eq!(cn["X-Device-Token-Error"], official::LINUX_DEVICE_TOKEN_ERROR);

        for authorized in [false, true] {
            let linux = login_headers_for(
                ClientPlatform::Linux, Edition::International, authorized, None,
            );
            assert!(!linux.keys().any(|k| k.starts_with("X-Client-")));
            assert!(!linux.contains_key("X-Device-Token-Error"));
            let windows = login_headers_for(
                ClientPlatform::Windows, Edition::International, authorized, None,
            );
            assert_eq!(static_headers(linux), static_headers(windows));
        }
    }

    #[test]
    fn oauth_profile_without_email_does_not_use_nickname_or_uid() {
        let profile = json!({"uid": "u-1", "nickname": "同名用户"});
        assert_eq!(oauth_profile_email(&profile), None);
    }

    #[test]
    fn login_authorization_headers_are_consistent_across_platforms_and_editions() {
        for platform in [ClientPlatform::Windows, ClientPlatform::MacOs, ClientPlatform::Linux] {
            for edition in [Edition::Domestic, Edition::International] {
                for authorized in [false, true] {
                    let headers = login_headers_for(platform, edition, authorized, None);
                    assert_eq!(headers["X-Domain"], edition.api_domain());
                    for key in [
                        "X-No-Authorization",
                        "X-No-User-Id",
                        "X-No-Enterprise-Id",
                        "X-No-Department-Info",
                        "X-No-Tenant-Id",
                    ] {
                        assert_eq!(
                            headers.get(key).map(String::as_str),
                            (!authorized).then_some("true"),
                        );
                    }
                    assert_eq!(
                        headers.contains_key("X-Device-Token-Error"),
                        edition == Edition::Domestic,
                    );
                    assert_eq!(
                        headers.keys().any(|key| key.starts_with("X-Client-")),
                        platform.is_linux_domestic(edition),
                    );
                }
            }
        }
    }

    #[test]
    fn oauth_profile_keeps_factual_email() {
        let profile = json!({"email": " user@example.com "});
        assert_eq!(
            oauth_profile_email(&profile).as_deref(),
            Some("user@example.com")
        );
    }
}
