//! 账号切换：备份 → 关进程 → 共享会话（可选）→ 复制会话（可选）→ 写认证 → 启动。
//!
//! 对照 server.py `switch_account`。切换过程中通过进度回调向前端推送实时进度，
//! 避免界面长时间无反馈被误认为卡死。core 不依赖 Tauri，进度回调由宿主适配
//! （桌面端转发为 `switch-progress` 事件，HTTP 端写入轮询/SSE）。
//!
//! **版本支持（2026-09-24）**：国内版走原有 `process.rs` 全链路；
//! 国际版走 `client_ctl` 的简化流程（关/开 WorkBuddyAI + 写 `-ai.info` + 写客户端快照）。
//!
//! **会话复制 / 共享两个档位都支持**。早先以为国际版没有会话库所以跳过，那是照抄上游
//! `variant.rs` 的结论，**本机实测是错的**：`~/.workbuddy-ai` 下有完整的
//! `workbuddy.db`(sessions 表) + `projects/{workspace}/{cid}.jsonl` + `edge-sync-mapping-v3.db`。
//! 现在改成按磁盘实况探测（`Edition::supports_session_sharing`），探测到才做、探测不到才跳过。

use serde_json::{json, Value};

use crate::modules::account;
use crate::modules::auth_file;
use crate::modules::client_ctl;
use crate::modules::edition::{edition_of, Edition};
use crate::modules::process::{close_workbuddy, is_workbuddy_running, launch_workbuddy};
use crate::modules::session;

/// 切换进度回调（宿主注入，如 Tauri `app.emit` 或 HTTP 进度缓存）。
pub type ProgressFn = Box<dyn Fn(&str) + Send + Sync>;

// All hosts share this flag, so unmounting a desktop dialog cannot start a second switch.
static SWITCH_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn acquire_switch_guard() -> Result<crate::modules::config::RunFlagGuard<'static>, String> {
    crate::modules::config::RunFlagGuard::try_acquire(&SWITCH_RUNNING)
        .ok_or_else(|| "已有切换任务进行中".to_string())
}

/// Compare only timestamps with evidence in both snapshots; missing/ambiguous values are not proof
/// that the client file is newer than the account store.
fn official_client_credentials_are_newer(selected: &Value, official: &Value) -> bool {
    let official_refresh_time = official
        .pointer("/auth_raw/auth/lastRefreshTime")
        .or_else(|| official.pointer("/auth_raw/lastRefreshTime"));
    for (stored, client) in [
        (selected.get("expiresAt"), official.get("expiresAt")),
        (
            selected.get("refreshExpiresAt"),
            official.get("refreshExpiresAt"),
        ),
        (selected.get("refreshedAt"), official_refresh_time),
    ] {
        if let (Some(stored), Some(client)) = (
            crate::modules::config::norm_ts(stored),
            crate::modules::config::norm_ts(client),
        ) {
            if stored != client {
                return client > stored;
            }
        }
    }
    false
}

/// Prefer credentials from the stopped official client only when they identify this exact account.
/// Secret values are copied as-is so `$wbEncrypted` envelopes are never opened or rewritten.
fn reconcile_client_credentials(selected: &Value, official: &Value) -> Option<Value> {
    let uid = account::get_str(selected, "uid").filter(|uid| !uid.trim().is_empty())?;
    if account::get_str(official, "uid").as_deref() != Some(uid.as_str())
        || edition_of(selected) != edition_of(official)
    {
        return None;
    }

    let access_token = account::secret_value(official, "access_token")?;
    let refresh_token = account::secret_value(official, "refresh_token");
    let credentials_changed = account::secret_value(selected, "access_token").as_ref()
        != Some(&access_token)
        || account::secret_value(selected, "refresh_token").as_ref() != refresh_token.as_ref();
    if !credentials_changed || !official_client_credentials_are_newer(selected, official) {
        return None;
    }

    let mut reconciled = selected.clone();
    reconciled["access_token"] = access_token;
    if let Some(refresh_token) = refresh_token {
        reconciled["refresh_token"] = refresh_token;
    } else if let Some(object) = reconciled.as_object_mut() {
        object.remove("refresh_token");
    }
    for key in [
        "token_type",
        "domain",
        "expiresAt",
        "refreshExpiresAt",
        "auth_raw",
    ] {
        match official.get(key) {
            Some(value) => reconciled[key] = value.clone(),
            None => {
                if let Some(object) = reconciled.as_object_mut() {
                    object.remove(key);
                }
            }
        }
    }
    reconciled["refreshedAt"] = json!(crate::modules::config::now_ms());
    if let Some(object) = reconciled.as_object_mut() {
        object.remove("needs_relogin");
        object.remove("needs_relogin_reason");
    }
    reconciled["session_revoked"] = json!(false);
    account::sync_credentials_encrypted(&mut reconciled);
    Some(reconciled)
}

fn validate_switch_access(acc: &Value) -> Result<(), String> {
    if account::secret_value(acc, "access_token").is_none() {
        return Err("该账号没有可用凭据（token 为空），请重新导入或重新登录".to_string());
    }
    Ok(())
}

fn validate_switch_credentials(acc: &Value) -> Result<(), String> {
    validate_switch_access(acc)?;
    if let Some(rt_exp) = acc.get("refreshExpiresAt").and_then(|v| v.as_i64()) {
        let now = crate::modules::config::now_ms();
        if rt_exp > 0 && rt_exp < now {
            let days = (now - rt_exp) as f64 / 86_400_000.0;
            return Err(format!(
                "该账号 refresh token 已过期 {days:.1} 天，切过去会显示未登录；请先在客户端重新登录该账号并重新采集"
            ));
        }
    }
    Ok(())
}

/// 切换账号（国内版）。保留旧签名，调用点无需改动。
pub fn switch_account(
    progress_fn: Option<&ProgressFn>,
    account_id: &str,
    restart: bool,
    share_sessions: bool,
    copy_session_ids: &[String],
) -> Result<Value, String> {
    switch_account_in_edition(
        progress_fn,
        account_id,
        restart,
        share_sessions,
        copy_session_ids,
        Edition::Domestic,
    )
}

/// 切换账号到指定版本的客户端。
///
/// `copy_session_ids` 非空时按路径 B 复制勾选会话；`share_sessions` 为真时按路径 C
/// 把会话归属清空。两者都**按目标档位操作该档位自己的会话库**，
/// 且只在 `restart = true` 时执行（客户端运行中不宜写库）。
pub fn switch_account_in_edition(
    progress_fn: Option<&ProgressFn>,
    account_id: &str,
    restart: bool,
    share_sessions: bool,
    copy_session_ids: &[String],
    edition: Edition,
) -> Result<Value, String> {
    let _guard = acquire_switch_guard()?;
    let progress = |message: &str| {
        eprintln!("[switch] progress: {message}");
        if let Some(p) = progress_fn {
            p(message);
        }
    };

    progress("开始切换账号…");
    let mut acc =
        account::find_account(account_id).ok_or_else(|| format!("账号不存在: {account_id}"))?;

    // 账号自带版本标记；缺省视为国内版（向后兼容老账号库）。
    let acc_edition = edition_of(&acc);
    if acc_edition != edition {
        return Err(format!(
            "该账号属于「{}」，不能切到「{}」客户端",
            acc_edition.label(),
            edition.label()
        ));
    }
    // Reject accounts without any access credential before potentially stopping a client.
    validate_switch_access(&acc)?;

    let mut copy_report: Option<Value> = None;
    let mut session_report: Option<Value> = None;

    // 会话能力按磁盘实况探测：两个档位现在都有会话库，但仍保留探测以便客户端改版后优雅降级
    let session_capable = session::supports_session_sharing_for(edition);

    if restart {
        // 客户端运行中不宜写会话库，所以只在重启场景关闭进程
        if edition == Edition::Domestic {
            progress("正在关闭 WorkBuddy…");
            close_workbuddy(edition, 20)?;
        } else {
            progress("正在关闭 WorkBuddyAI…");
            client_ctl::close(edition, 20)?;
        }
        if !copy_session_ids.is_empty() {
            if session_capable {
                progress("正在复制会话到目标账号…");
                copy_report =
                    session::copy_sessions_for_switch_for(edition, &acc, copy_session_ids);
            } else {
                progress("该版本没有可用的会话库，已跳过会话复制");
            }
        }
        if share_sessions {
            if session_capable {
                // 路径 C：把会话 user_id 置空 → 任何账号登录都能看到同一份，不产生副本；
                // 同时把「分组」归属对齐到目标账号（认证文件还没写，必须显式传入）。
                progress("正在把会话设为多账号共享…");
                session_report = Some(
                    match session::share_sessions_for_switch_for(edition, Some(&acc)) {
                        Ok(r) => r,
                        Err(e) => json!({"error": e}),
                    },
                );
            } else {
                progress("该版本没有可用的会话库，已跳过会话共享");
            }
        }
    } else if client_ctl::is_running(edition)
        || (edition == Edition::Domestic && is_workbuddy_running())
    {
        // 不重启就没法安全改认证文件：两个版本一致要求先手动退出，
        // 否则客户端退出时会用内存里的旧登录态把刚写的文件覆盖回去（看起来切了其实没切）。
        let name = if edition == Edition::Domestic {
            "WorkBuddy 正在运行，请先完全退出后再切换（或勾选重启）"
        } else {
            "WorkBuddyAI 正在运行，请先完全退出后再切换"
        };
        return Err(name.to_string());
    }

    // 备份放在**客户端关闭之后**：客户端运行时会持续写认证文件，运行中复制到的
    // 可能是半写状态，回滚不可靠。
    let backup = auth_file::backup_auth_file_for(edition);

    // Client refresh-token rotation may have advanced the official file after this switch
    // loaded the account store. Re-read only now (after this edition was stopped), match both
    // edition and UID, persist the exact secret representation, then write from that record.
    if let Some(official) = auth_file::import_from_auth_file_for(edition) {
        if let Some(reconciled) = reconcile_client_credentials(&acc, &official) {
            acc = account::persist_client_credentials(&reconciled)?;
        }
    }
    validate_switch_credentials(&acc)?;

    progress("正在写入认证文件…");
    auth_file::write_account_to_auth_file_for(edition, &acc)?;

    // 记录「上次设为当前账号」的时间。放在这一步而不是流程末尾：认证文件写完就等于
    // 切换已经生效，后面启动客户端失败也不改变「曾经设为当前」这个事实。
    // 失败只打日志 —— 时间戳是展示用的附属信息，不该拖垮切换主流程。
    match account::mark_switched(account_id, crate::modules::config::now_ms()) {
        Ok(true) => {}
        Ok(false) => eprintln!("[switch] 账号库中找不到 id={account_id}，未记录切换时间"),
        Err(e) => eprintln!("[switch] 记录切换时间失败（不影响切换）: {e}"),
    }

    // 客户端自己记的「当前账号」快照：国际版有该文件、国内版当前版本没有。
    // 失败不影响主流程（认证文件才是决定登录身份的东西）。
    let uid = account::get_str(&acc, "uid").unwrap_or_default();
    let nickname = account::account_display_name(&acc);
    match auth_file::write_account_snapshot(edition, &uid, &nickname) {
        Ok(true) => progress("已同步客户端账号快照"),
        Ok(false) => {}
        Err(e) => eprintln!("[switch] 账号快照写入失败（不影响认证文件）: {e}"),
    }

    if restart {
        progress("正在启动客户端…");
        if edition == Edition::Domestic {
            launch_workbuddy(Some(&progress))?;
        } else {
            client_ctl::launch(edition)?;
        }
    }
    progress("切换完成");

    let mut result = json!({
        "ok": true,
        "account": account::account_display_name(&acc),
        "edition": edition.key(),
        "backup": backup.map(|p| p.to_string_lossy().to_string()),
    });
    if let Some(c) = copy_report {
        result["sessionCopy"] = c;
    }
    if let Some(s) = session_report {
        result["sessionShare"] = s;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::{acquire_switch_guard, reconcile_client_credentials, validate_switch_access};
    use serde_json::json;

    #[test]
    fn switch_rejects_missing_access_credential_before_any_client_stop() {
        let error = validate_switch_access(&json!({ "uid": "u1", "edition": "domestic" }))
            .expect_err("the selected account has no access token");
        assert!(error.contains("没有可用凭据"));
    }

    #[test]
    fn switch_reconciles_only_matching_stopped_client_credentials_without_opening_envelopes() {
        let envelope = json!({ "$wbEncrypted": 1, "envelope": "synthetic-official-envelope" });
        let selected = json!({
            "id": "local-u1", "uid": "u1", "edition": "domestic",
            "access_token": "stale-access", "refresh_token": "stale-refresh",
            "expiresAt": 1000, "refreshExpiresAt": 3000, "refreshedAt": 2000,
            "needs_relogin": true, "nickname": "Saved nickname",
        });
        let official = json!({
            "uid": "u1", "edition": "domestic", "access_token": envelope,
            "refresh_token": "synthetic-rotated-refresh", "token_type": "Bearer",
            "domain": "www.codebuddy.cn", "expiresAt": 5000, "refreshExpiresAt": 9000,
            "auth_raw": { "auth": { "accessToken": { "$wbEncrypted": 1, "envelope": "synthetic-official-envelope" } } },
        });

        let reconciled = reconcile_client_credentials(&selected, &official).unwrap();
        assert_eq!(reconciled["id"], "local-u1");
        assert_eq!(reconciled["nickname"], "Saved nickname");
        assert_eq!(reconciled["access_token"], official["access_token"], "envelope must be copied verbatim");
        assert_eq!(reconciled["refresh_token"], "synthetic-rotated-refresh");
        assert_eq!(reconciled["auth_raw"], official["auth_raw"]);
        assert!(reconciled.get("needs_relogin").is_none());

        let another_uid = json!({ "uid": "u2", "edition": "domestic", "access_token": "a", "refresh_token": "r" });
        assert!(reconcile_client_credentials(&selected, &another_uid).is_none());
        let another_edition = json!({ "uid": "u1", "edition": "international", "access_token": "a", "refresh_token": "r" });
        assert!(reconcile_client_credentials(&selected, &another_edition).is_none());
        let missing_refresh = json!({
            "uid": "u1", "edition": "domestic", "access_token": "latest-access",
            "expiresAt": 5000, "refreshExpiresAt": 9000,
        });
        let reconciled = reconcile_client_credentials(&selected, &missing_refresh).unwrap();
        assert_eq!(reconciled["access_token"], "latest-access");
        assert!(reconciled.get("refresh_token").is_none(), "do not carry a stale refresh token absent from the official file");

        let older_official = json!({
            "uid": "u1", "edition": "domestic", "access_token": "older-access",
            "refresh_token": "older-refresh", "expiresAt": 900, "refreshExpiresAt": 2500,
        });
        assert!(reconcile_client_credentials(&selected, &older_official).is_none(), "older official credentials must not overwrite the account store");

        let newer_refresh_time = json!({
            "uid": "u1", "edition": "domestic", "access_token": "newer-access",
            "refresh_token": "newer-refresh", "expiresAt": 1000, "refreshExpiresAt": 3000,
            "auth_raw": { "auth": { "lastRefreshTime": 3000 } },
        });
        assert!(reconcile_client_credentials(&selected, &newer_refresh_time).is_some(), "a newer official refresh timestamp can establish freshness when expiries tie");

        let ambiguous_official = json!({
            "uid": "u1", "edition": "domestic", "access_token": "ambiguous-access",
            "refresh_token": "ambiguous-refresh",
        });
        assert!(reconcile_client_credentials(&selected, &ambiguous_official).is_none(), "without comparable freshness metadata, retain the stored credentials");
    }

    #[test]
    fn switch_guard_rejects_a_second_host_task_and_releases_after_drop() {
        let guard = acquire_switch_guard().expect("the first host acquires the switch operation");
        let concurrent = std::thread::spawn(|| acquire_switch_guard().is_err())
            .join()
            .unwrap();
        assert!(
            concurrent,
            "desktop and WebUI must share the same core operation lock"
        );
        drop(guard);
        assert!(
            acquire_switch_guard().is_ok(),
            "completion releases the lock"
        );

        let failed: Result<(), &str> = (|| {
            let _guard = acquire_switch_guard().unwrap();
            Err("synthetic failure before any client operation")
        })();
        assert!(failed.is_err());
        assert!(
            acquire_switch_guard().is_ok(),
            "an early failure releases the lock"
        );
    }
}
