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
    let bound_desktop = account::desktop_credentials_for_switch(selected);
    let snapshot_bound = bound_desktop.is_some();
    let current = bound_desktop.unwrap_or_else(|| selected.clone());
    let credentials_changed = account::secret_value(&current, "access_token").as_ref()
        != Some(&access_token)
        || account::secret_value(&current, "refresh_token").as_ref() != refresh_token.as_ref();
    // 快照仍绑定当前 API 对时，刚关闭的客户端文件就是这个账号最新一代桌面凭据：
    // 时间戳相等（客户端没有刷新、只换了加密表示）也必须回存，否则切回来会写入
    // 上一代的旧信封，客户端随即要求重新登录。
    if !credentials_changed
        || !(snapshot_bound || official_client_credentials_are_newer(&current, official))
    {
        return None;
    }

    // 原生快照只供切号；不得覆盖 API 明文、伪造刷新时间或清除吊销状态。
    let mut snapshot = json!({
        "uid": uid,
        "edition": edition_of(selected).key(),
        "access_token": access_token,
        "api_access_token": account::secret_value(selected, "access_token"),
        "api_refresh_token": account::secret_value(selected, "refresh_token"),
    });
    if let Some(refresh_token) = refresh_token {
        snapshot["refresh_token"] = refresh_token;
    }
    for key in ["token_type", "domain", "expiresAt", "refreshExpiresAt", "refreshedAt", "auth_raw"] {
        if let Some(value) = official.get(key) {
            snapshot[key] = value.clone();
        }
    }
    let mut reconciled = selected.clone();
    reconciled["desktop_credentials"] = snapshot;
    Some(reconciled)
}

fn reconcile_stopped_client_credentials(
    selected: &Value,
    official: &Value,
    saved: &[Value],
) -> Option<Value> {
    if edition_of(selected) != edition_of(official) {
        return None;
    }
    let uid = account::get_str(official, "uid")?;
    let stored = if account::get_str(selected, "uid").as_deref() == Some(uid.as_str()) {
        selected
    } else {
        saved.iter().find(|stored| {
            edition_of(stored) == edition_of(official)
                && account::get_str(stored, "uid").as_deref() == Some(uid.as_str())
        })?
    };
    reconcile_client_credentials(stored, official)
}

fn preserve_stopped_client_with<Save>(
    selected: &Value,
    official: &Value,
    saved: &[Value],
    save: Save,
) -> Result<Value, String>
where
    Save: FnOnce(&Value) -> Result<Value, String>,
{
    let Some(reconciled) = reconcile_stopped_client_credentials(selected, official, saved) else {
        return Ok(selected.clone());
    };
    let preserved = save(&reconciled)?;
    if account::get_str(&preserved, "uid") == account::get_str(selected, "uid")
        && edition_of(&preserved) == edition_of(selected)
    {
        Ok(preserved)
    } else {
        Ok(selected.clone())
    }
}

fn acquire_outgoing_credential_guard(
    edition: Edition,
    selected_uid: Option<&str>,
    outgoing_uid: Option<&str>,
) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, String> {
    let Some(uid) = outgoing_uid.map(str::trim).filter(|uid| !uid.is_empty()) else {
        return Ok(None);
    };
    if selected_uid == Some(uid) {
        return Ok(None);
    }
    crate::modules::refresh::credential_lock(edition, uid)
        .try_lock_owned()
        .map(Some)
        .map_err(|_| "当前客户端账号正在刷新凭据，请稍后重试切换（本次未关闭客户端）".to_string())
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

fn prepare_switch_account_with<Load>(
    account_id: &str,
    edition: Edition,
    load: Load,
) -> Result<(Value, tokio::sync::OwnedMutexGuard<()>), String>
where
    Load: Fn(&str) -> Option<Value>,
{
    let selected = load(account_id).ok_or_else(|| format!("账号不存在: {account_id}"))?;
    if edition_of(&selected) != edition {
        return Err(format!(
            "该账号属于「{}」，不能切到「{}」客户端",
            edition_of(&selected).label(),
            edition.label()
        ));
    }
    validate_switch_access(&selected)?;
    let uid = account::get_str(&selected, "uid")
        .ok_or_else(|| "该账号缺少 UID，无法安全切换".to_string())?;
    // 刷新已发出时不能取消；在停止客户端前返回，让它完成轮换和落盘。
    let guard = crate::modules::refresh::credential_lock(edition, &uid)
        .try_lock_owned()
        .map_err(|_| "该账号正在刷新凭据，请稍后重试切换（本次未关闭客户端）".to_string())?;
    // 第一次读取到加锁之间也可能完成过刷新，写客户端只能使用锁内的最新记录。
    let acc = load(account_id).ok_or_else(|| format!("账号不存在: {account_id}"))?;
    if edition_of(&acc) != edition || account::get_str(&acc, "uid").as_deref() != Some(uid.as_str()) {
        return Err("账号身份已变化，请重新选择账号后切换".to_string());
    }
    validate_switch_access(&acc)?;
    Ok((acc, guard))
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
    let (mut acc, _credential_guard) =
        prepare_switch_account_with(account_id, edition, account::find_account)?;
    let outgoing_uid = auth_file::active_client_uid_for(edition);
    let _outgoing_guard = acquire_outgoing_credential_guard(
        edition,
        account::get_str(&acc, "uid").as_deref(),
        outgoing_uid.as_deref(),
    )?;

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
        acc = preserve_stopped_client_with(
            &acc,
            &official,
            &account::load_accounts(),
            account::persist_client_credentials,
        )?;
    }
    acc = account::desktop_credentials_for_switch(&acc).unwrap_or(acc);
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
    use super::{account, acquire_switch_guard, reconcile_client_credentials, validate_switch_access};
    use serde_json::json;

    #[test]
    fn switch_refuses_in_flight_refresh_before_selecting_native_credentials() {
        let selected = json!({
            "id": "switch-refresh-busy", "uid": "switch-refresh-busy-user",
            "edition": "domestic", "access_token": "old-access", "refresh_token": "old-refresh",
        });
        let lock = crate::modules::refresh::credential_lock(
            crate::modules::edition::Edition::Domestic,
            "switch-refresh-busy-user",
        );
        let refreshing = lock.try_lock_owned().unwrap();
        let prepared = super::prepare_switch_account_with(
            "switch-refresh-busy",
            crate::modules::edition::Edition::Domestic,
            |_| Some(selected.clone()),
        );
        assert!(prepared.is_err(), "switching must not snapshot a token being rotated");
        drop(refreshing);
    }

    #[tokio::test]
    async fn switch_waits_for_refresh_result_without_cancelling_rotation() {
        let initial = json!({
            "id": "switch-after-refresh", "uid": "switch-after-refresh-user",
            "edition": "international", "access_token": "old-access", "refresh_token": "old-refresh",
        });
        let store = std::cell::RefCell::new(initial.clone());
        let (complete, response) = tokio::sync::oneshot::channel();
        let response = std::cell::RefCell::new(Some(response));
        let refresh = crate::modules::refresh::refresh_account_token_with(
            initial,
            || vec![store.borrow().clone()],
            |account| *store.borrow_mut() = account.clone(),
            |_, _| {
                let response = response.borrow_mut().take().unwrap();
                async move { response.await.unwrap() }
            },
            |_, _| {},
        );
        tokio::pin!(refresh);
        assert!(futures::poll!(refresh.as_mut()).is_pending());
        assert!(super::prepare_switch_account_with(
            "switch-after-refresh", super::Edition::International,
            |_| Some(store.borrow().clone()),
        ).is_err());
        complete.send(json!({"code": 0, "data": {
            "accessToken": "new-access", "refreshToken": "new-refresh", "expiresIn": 3600,
        }})).unwrap();
        refresh.await;
        let (selected, _lease) = super::prepare_switch_account_with(
            "switch-after-refresh", super::Edition::International,
            |_| Some(store.borrow().clone()),
        ).unwrap();
        assert_eq!(selected["access_token"], "new-access");
        assert_eq!(selected["refresh_token"], "new-refresh");
    }

    #[test]
    fn switch_reloads_credentials_under_lease_and_keeps_editions_separate() {
        let reads = std::cell::Cell::new(0);
        let (selected, lease) = super::prepare_switch_account_with(
            "switch-reload",
            super::Edition::International,
            |_| {
                let generation = reads.get();
                reads.set(generation + 1);
                Some(json!({
                    "id": "switch-reload", "uid": "switch-reload-user", "edition": "international",
                    "access_token": format!("access-{generation}"),
                    "refresh_token": format!("refresh-{generation}"),
                }))
            },
        ).unwrap();
        assert_eq!(selected["access_token"], "access-1");
        assert_eq!(selected["refresh_token"], "refresh-1");
        let lock = crate::modules::refresh::credential_lock(
            super::Edition::International, "switch-reload-user",
        );
        assert!(lock.clone().try_lock_owned().is_err());
        assert!(crate::modules::refresh::credential_lock(
            super::Edition::Domestic, "switch-reload-user",
        ).try_lock_owned().is_ok());
        drop(lease);
        assert!(lock.try_lock_owned().is_ok());
    }

    #[test]
    fn switch_rejects_identity_change_during_reload_and_releases_lease() {
        let reads = std::cell::Cell::new(0);
        let prepared = super::prepare_switch_account_with(
            "switch-identity", super::Edition::Domestic, |_| {
                let generation = reads.get();
                reads.set(generation + 1);
                Some(json!({
                    "id": "switch-identity", "uid": format!("switch-identity-{generation}"),
                    "edition": "domestic", "access_token": "access",
                }))
            },
        );
        assert!(prepared.is_err());
        assert!(crate::modules::refresh::credential_lock(
            super::Edition::Domestic, "switch-identity-0",
        ).try_lock_owned().is_ok());
    }

    #[test]
    fn switch_refuses_outgoing_refresh_before_closing_native_client() {
        let uid = "switch-outgoing-refresh-user";
        let refreshing = crate::modules::refresh::credential_lock(
            super::Edition::Domestic,
            uid,
        )
        .try_lock_owned()
        .unwrap();
        let guard = super::acquire_outgoing_credential_guard(
            super::Edition::Domestic,
            Some("switch-target-user"),
            Some(uid),
        );
        assert!(guard.is_err(), "switch must not race an outgoing account refresh");
        drop(refreshing);
        assert!(super::acquire_outgoing_credential_guard(
            super::Edition::Domestic,
            Some(uid),
            Some(uid),
        )
        .is_ok(), "the selected account lease already protects the same UID");
    }

    #[test]
    fn desktop_reconciliation_keeps_api_pair_and_revocation_state_unchanged() {
        let stored = json!({
            "id": "plain", "uid": "plain-user", "edition": "domestic",
            "access_token": "api-access", "refresh_token": "api-refresh",
            "expiresAt": 1000, "refreshExpiresAt": 2000, "refreshedAt": 900,
            "needs_relogin": true, "needs_relogin_reason": "explicit revocation",
            "session_revoked": true,
        });
        let envelope = json!({"$wbEncrypted": 1, "envelope": "synthetic-desktop"});
        let official = json!({
            "uid": "plain-user", "edition": "domestic", "access_token": envelope,
            "refresh_token": envelope, "expiresAt": 3000,
        });
        let updated = reconcile_client_credentials(&stored, &official).unwrap();
        for key in ["access_token", "refresh_token", "expiresAt", "refreshExpiresAt", "refreshedAt",
            "needs_relogin", "needs_relogin_reason", "session_revoked"] {
            assert_eq!(updated[key], stored[key], "desktop capture must preserve {key}");
        }
        assert_eq!(updated["desktop_credentials"]["access_token"], envelope);
        assert_eq!(updated["desktop_credentials"]["api_access_token"], "api-access");
        assert_eq!(updated["desktop_credentials"]["api_refresh_token"], "api-refresh");
        assert_eq!(account::build_auth_headers(&updated)["Authorization"], "Bearer api-access");
        assert_eq!(account::account_meta(&updated)["credentialsEncrypted"], false);
        let desktop = account::desktop_credentials_for_switch(&updated).unwrap();
        let written = crate::modules::auth_file::build_auth_obj(&desktop);
        assert_eq!(written["accessToken"], envelope);
        assert_eq!(written["refreshToken"], envelope);
        assert_eq!(updated["access_token"], "api-access");
    }

    #[test]
    fn switching_away_preserves_only_known_outgoing_identity_without_opening_envelopes() {
        let target = json!({
            "id": "outgoing-b", "uid": "outgoing-b-user", "edition": "domestic",
            "access_token": "b-access", "refresh_token": "b-refresh", "expiresAt": 1000,
        });
        let outgoing = json!({
            "id": "outgoing-a", "uid": "outgoing-a-user", "edition": "domestic",
            "access_token": "a-old-access", "refresh_token": "a-old-refresh", "expiresAt": 1000,
            "nickname": "Local nickname",
        });
        let envelope = json!({"$wbEncrypted": 1, "envelope": "synthetic-outgoing"});
        let official = json!({
            "uid": "outgoing-a-user", "edition": "domestic",
            "access_token": envelope, "refresh_token": envelope, "expiresAt": 2000,
            "auth_raw": {"auth": {"lastRefreshTime": 1500}},
        });
        let saved = vec![target.clone(), outgoing.clone()];
        let mut persisted = None;
        let selected = super::preserve_stopped_client_with(
            &target,
            &official,
            &saved,
            |credentials| {
                persisted = Some(credentials.clone());
                Ok(credentials.clone())
            },
        )
        .unwrap();
        assert_eq!(selected, target, "switch still writes the selected target to the client");
        let preserved = persisted.expect("outgoing A's newer native credentials are saved");
        assert_eq!(preserved["id"], outgoing["id"]);
        assert_eq!(preserved["nickname"], outgoing["nickname"]);
        assert_eq!(preserved["access_token"], "a-old-access");
        assert_eq!(preserved["refresh_token"], "a-old-refresh");
        assert_eq!(preserved["desktop_credentials"]["access_token"], envelope);
        assert_eq!(preserved["desktop_credentials"]["refresh_token"], envelope);
        assert!(super::reconcile_stopped_client_credentials(
            &target,
            &official,
            &[target.clone()],
        )
        .is_none(), "unknown native accounts must not be silently imported");
        let mut foreign = outgoing.clone();
        foreign["edition"] = json!("international");
        assert!(super::reconcile_stopped_client_credentials(
            &target,
            &official,
            &[foreign],
        )
        .is_none(), "matching UID in another edition is not the same account");
        let mut older = official;
        older["expiresAt"] = json!(900);
        assert!(super::reconcile_stopped_client_credentials(&target, &older, &saved).is_none());
    }

    #[test]
    fn switch_rejects_missing_access_credential_before_any_client_stop() {
        let error = validate_switch_access(&json!({ "uid": "u1", "edition": "domestic" }))
            .expect_err("the selected account has no access token");
        assert!(error.contains("没有可用凭据"));
    }

    /// 快照仍绑定 API 对时，客户端文件就是最新一代；时间戳相等也必须回存，
    /// 否则切回来写的是上一代旧信封，客户端会要求重新登录。
    #[test]
    fn bound_snapshot_capture_accepts_equal_timestamps() {
        let old = json!({"$wbEncrypted":1,"envelope":"generation-1"});
        let new = json!({"$wbEncrypted":1,"envelope":"generation-2"});
        let stored = json!({
            "id":"tie-capture", "uid":"tie-capture-user", "edition":"domestic",
            "access_token":"api-a", "refresh_token":"api-r",
            "refreshedAt": 1000, "expiresAt": 2000,
            "desktop_credentials": {
                "uid":"tie-capture-user", "edition":"domestic",
                "access_token": old, "refresh_token": old,
                "refreshedAt": 1000, "expiresAt": 2000,
                "api_access_token":"api-a", "api_refresh_token":"api-r"
            }
        });
        let official = json!({
            "uid":"tie-capture-user", "edition":"domestic",
            "access_token": new, "refresh_token": new,
            "refreshedAt": 1000, "expiresAt": 2000,
        });
        let reconciled = reconcile_client_credentials(&stored, &official)
            .expect("绑定的快照必须捕获客户端当前一代，即使时间戳相同");
        assert_eq!(reconciled["desktop_credentials"]["access_token"], new);
        assert_eq!(reconciled["access_token"], "api-a");
        assert_eq!(reconciled["refresh_token"], "api-r");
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
        assert_eq!(reconciled["access_token"], "stale-access");
        assert_eq!(reconciled["refresh_token"], "stale-refresh");
        assert_eq!(reconciled["needs_relogin"], true);
        let desktop = account::desktop_credentials_for_switch(&reconciled).unwrap();
        assert_eq!(desktop["access_token"], official["access_token"], "envelope must be copied verbatim for desktop only");
        assert_eq!(desktop["refresh_token"], "synthetic-rotated-refresh");
        assert_eq!(desktop["auth_raw"], official["auth_raw"]);
        assert_eq!(desktop["needs_relogin"], true);

        let another_uid = json!({ "uid": "u2", "edition": "domestic", "access_token": "a", "refresh_token": "r" });
        assert!(reconcile_client_credentials(&selected, &another_uid).is_none());
        let another_edition = json!({ "uid": "u1", "edition": "international", "access_token": "a", "refresh_token": "r" });
        assert!(reconcile_client_credentials(&selected, &another_edition).is_none());
        let missing_refresh = json!({
            "uid": "u1", "edition": "domestic", "access_token": "latest-access",
            "expiresAt": 5000, "refreshExpiresAt": 9000,
        });
        let reconciled = reconcile_client_credentials(&selected, &missing_refresh).unwrap();
        assert_eq!(reconciled["access_token"], "stale-access");
        assert_eq!(reconciled["refresh_token"], "stale-refresh");
        let desktop = account::desktop_credentials_for_switch(&reconciled).unwrap();
        assert_eq!(desktop["access_token"], "latest-access");
        assert!(desktop.get("refresh_token").is_none(), "do not carry an API refresh token absent from the desktop snapshot");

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
