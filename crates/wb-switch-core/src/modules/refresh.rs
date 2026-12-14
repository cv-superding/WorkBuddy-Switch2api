//! Token 刷新与保活。
//!
//! 对照 server.py `refresh_account_token` / `ensure_fresh_token` /
//! `run_keepalive_cycle`。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use crate::modules::account::{build_auth_headers, is_envelope, load_accounts, upsert_account};
use crate::modules::config::{
    http_request, load_checkin_config, norm_ts, now_ms, RunFlagGuard,
};
use crate::modules::edition::edition_of;

static KEEPALIVE_RUNNING: AtomicBool = AtomicBool::new(false);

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
/// 新版客户端把 token 加密存储，switch 手上只有密文 ⇒ **无法刷新、无法用于反代**，
/// 可用范围仅限「切换账号」（密文原样写回 auth 文件，由客户端自行解密）。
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
    }
    was_misflagged
}

/// 刷新单账号 token（POST /v2/plugin/auth/token/refresh），成功则落盘并返回新账号。
///
/// 刷新失败（refresh token 失效等）时给账号标记 needs_relogin，避免无限重试。
pub async fn refresh_account_token(mut account: Value) -> Value {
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
        Some(refresh_lock(&uid).lock_owned().await)
    };

    // 进锁后**以磁盘为准**：等锁这段时间里，别的链路可能已经把 RT 轮换掉了。
    // 拿旧 RT 再提交一次正好命中上游的重用检测 —— 所以这里直接换成磁盘上的最新值。
    if !uid.is_empty() {
        if let Some(disk) = load_accounts()
            .into_iter()
            .find(|a| a.get("uid").and_then(Value::as_str) == Some(uid.as_str()))
        {
            let disk_rt = disk
                .get("refresh_token")
                .and_then(Value::as_str)
                .unwrap_or("");
            let mine = account
                .get("refresh_token")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !disk_rt.is_empty() && disk_rt != mine {
                account = disk;
            }
        }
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
    if has_encrypted_credentials(&account) {
        account["credentials_encrypted"] = json!(true);
        return account;
    }

    if rt.is_empty() {
        account["needs_relogin"] = json!(true);
        account["needs_relogin_reason"] = json!("缺少 refresh token，无法刷新，需重新登录");
        let _ = upsert_account(&account);
        return account;
    }

    let mut headers = build_auth_headers(&account);
    headers.insert("X-Refresh-Token".to_string(), rt.clone());
    // 按账号所属档位选端点：国际版必须打 www.workbuddy.ai，
    // 拿国内域名去刷新国际版 refresh token 会被 401（既有的「国际版刷新失败」）。
    let variant = edition_of(&account);
    let url = format!(
        "{}{}/auth/token/refresh",
        variant.api_endpoint(),
        variant.api_prefix()
    );
    let mut resp = http_request(&url, "POST", Some(json!({})), Some(&headers)).await;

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
    if resp.get("code").and_then(Value::as_i64) == Some(-1) {
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        resp = http_request(&url, "POST", Some(json!({})), Some(&headers)).await;
        if resp.get("code").and_then(Value::as_i64) == Some(-1) {
            return account;
        }
    }

    let code = resp.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if code != 0 && code != 200 {
        // 先排除「我们手里的 RT 已经被别的链路换掉」这种情况：上游对重复提交的 RT
        // 会回 `revoked`，但新 RT 可能已经落盘了。此时判红标等于把好号写死。
        if !uid.is_empty() {
            if let Some(disk) = load_accounts()
                .into_iter()
                .find(|a| a.get("uid").and_then(Value::as_str) == Some(uid.as_str()))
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
        account["needs_relogin"] = json!(true);
        account["needs_relogin_reason"] = json!(format!(
            "刷新失败(code={code}): {}",
            resp.get("message")
                .or_else(|| resp.get("msg"))
                .and_then(|v| v.as_str())
                .unwrap_or("未知错误")
        ));
        let _ = upsert_account(&account);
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
        let _ = upsert_account(&account);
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
    let fallback_rt_exp = norm_ts(
        account
            .get("auth_raw")
            .and_then(|a| a.get("refreshExpiresAt")),
    );
    let mut new_rt_exp = norm_ts(
        data.get("refreshExpiresAt")
            .or_else(|| data.get("refresh_expires_at")),
    );
    if new_rt_exp.is_none() {
        new_rt_exp = fallback_rt_exp;
    }
    let new_rt_exp = match new_rt_exp {
        Some(v) => Some(v),
        None => data
            .get("refreshExpiresIn")
            .and_then(|v| v.as_i64())
            .map(|e| now_ms() + e * 1000),
    };
    if let Some(v) = new_rt_exp {
        account["refreshExpiresAt"] = json!(v);
    }
    account["refreshedAt"] = json!(now_ms());
    let map = account.as_object_mut().unwrap();
    map.remove("needs_relogin");
    map.remove("needs_relogin_reason");
    let _ = upsert_account(&account);
    // Windows 不执行 apiKeyHelper；当前 CLI 账号刷新后同步 settings env。
    // 同步失败不阻断 WorkBuddy 保活；状态接口会根据 settings 与账号库是否
    // 一致显示“待同步”，避免把认证配置错误混入账号数据。
    if cfg!(windows) {
        let _ = crate::modules::codebuddy_cli::sync_windows_env_for_account(
            &account,
            previous_access_token.as_deref(),
        );
    }
    account
}

/// 惰性刷新：expiresAt 缺失或剩余 < lazy_refresh_hours 则刷新。返回最新账号。
pub async fn ensure_fresh_token(mut account: Value, cfg: &Value) -> Value {
    let lazy_h = cfg
        .get("lazy_refresh_hours")
        .and_then(|v| v.as_i64())
        .unwrap_or(24);
    let exp = account.get("expiresAt").and_then(|v| v.as_i64());
    let stale = match exp {
        Some(e) => now_ms() >= e || e - now_ms() < lazy_h * 3600 * 1000,
        None => true,
    };
    // 信封凭据统一走 has_encrypted_credentials 判定：行为上等价（信封时
    // has_rt 为 false、不会触发刷新），但语义明确 —— 以后有人改这里时不会
    // 又把信封对象当成「有 refresh token」。
    let has_rt = !has_encrypted_credentials(&account)
        && !account
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty();
    if stale && has_rt {
        account = refresh_account_token(account).await;
    }
    account
}

/// 保活检查：每天由后台循环调用一次，默认（keepalive_days <= 0）无条件刷新
/// 全部带 refresh token 的账号；keepalive_days > 0 时仅刷新剩余不足该天数的账号。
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
    for mut acc in accounts {
        let exp = acc.get("expiresAt").and_then(|v| v.as_i64());
        let stale = keep_days <= 0
            || match exp {
                Some(e) => now_ms() >= e || e - now_ms() < keep_days * 24 * 3600 * 1000,
                None => true,
            };
        if !stale {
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
        if has_encrypted_credentials(&acc) {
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
