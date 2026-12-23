//! 签到：状态查询 / 执行签到 / 自动签到调度。
//!
//! 对照 server.py `get_checkin_status` / `perform_checkin` /
//! `checkin_account` / `run_checkin_cycle` / `_checkin_request` /
//! `_is_unauthorized`。国际版的路径与 `active` 字段依据社区报告的
//! `L0NE-6/WorkBuddy-Daily` 实现；这不是官方接口文档。

use chrono::Local;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::modules::account::{account_display_name, build_auth_headers, get_str, load_accounts};
use crate::modules::config::{
    add_checkin_log, http_request, load_checkin_config, load_checkin_logs, now_ms, RunFlagGuard,
};
use crate::modules::edition::{edition_of, Edition};
use crate::modules::refresh::{
    ensure_fresh_token, refresh_account_token, restore_stored_credentials,
};

/// 该账号所在档位是否支持每日签到。
///
/// 国内版沿用现有接口；国际版路径依据社区报告的
/// `L0NE-6/WorkBuddy-Daily`，不是官方接口文档。
pub fn checkin_supported(account: &Value) -> bool {
    edition_of(account).supports_checkin()
}

/// 是否被用户勾成「不自动签到」（只按账号 `id` 匹配，不按昵称/邮箱）。
///
/// 勾选的账号不参与自动周期与批量「全部签到」；单账号手动签到不受影响。
pub fn auto_checkin_excluded(account: &Value, cfg: &Value) -> bool {
    account.get("id").and_then(Value::as_str).is_some_and(|id| {
        cfg.get("excluded_account_ids")
            .and_then(Value::as_array)
            .is_some_and(|ids| ids.iter().any(|value| value.as_str() == Some(id)))
    })
}

static CHECKIN_RUNNING: AtomicBool = AtomicBool::new(false);
static CHECKIN_ACCOUNTS_RUNNING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

/// Automatic recovery cadence shared by every host.
pub const CHECKIN_RECOVERY_INTERVAL: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckinCycleMode {
    /// Always verify every account against the server after a host starts.
    StartupVerify,
    /// Re-verify every account against the server during background recovery.
    PeriodicRecovery,
}

#[derive(Debug, Eq, PartialEq)]
enum StatusDecision {
    Already,
    Inactive,
    Submit,
    Error(String),
}

struct AccountRunGuard {
    key: String,
}

impl AccountRunGuard {
    fn try_acquire(account: &Value) -> Option<Self> {
        let key = account
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(String::from)
            .unwrap_or_else(|| account_display_name(account));
        let mut running = CHECKIN_ACCOUNTS_RUNNING
            .get_or_init(|| Mutex::new(HashSet::new()))
            .lock()
            .unwrap();
        if !running.insert(key.clone()) {
            return None;
        }
        Some(Self { key })
    }
}

impl Drop for AccountRunGuard {
    fn drop(&mut self) {
        if let Some(running) = CHECKIN_ACCOUNTS_RUNNING.get() {
            running.lock().unwrap().remove(&self.key);
        }
    }
}

/// 判断是否因 token 失效被拒（用于触发刷新重试）。
fn is_unauthorized(resp: &Value) -> bool {
    let code = resp.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if code == 401 || code == 403 {
        return true;
    }
    let msg = resp
        .get("message")
        .or_else(|| resp.get("msg"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    ["unauthorized", "401", "登录", "失效", "过期", "token"]
        .iter()
        .any(|k| msg.contains(k))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CheckinPaths {
    status: &'static str,
    perform: &'static str,
}

/// 签到路径按档位隔离。国际版路径来自社区报告，不是官方接口文档。
fn checkin_url(edition: Edition, path: &str) -> String {
    format!("{}{path}", edition.api_endpoint())
}

fn checkin_paths(edition: Edition) -> CheckinPaths {
    match edition {
        Edition::Domestic => CheckinPaths {
            status: "/v2/billing/meter/checkin-activity-status",
            perform: "/v2/billing/meter/daily-checkin",
        },
        Edition::International => CheckinPaths {
            status: "/billing/meter/checkin-activity-status",
            perform: "/v2/billing/meter/daily-checkin",
        },
    }
}

/// 将签到状态响应收敛为前端和决策逻辑使用的结构。
///
/// 国际版社区报告的 `data.active` 表示活动是否开放；缺失时按关闭处理，
/// 避免在状态不完整时误发领取请求。国内版没有该字段，保持原有行为。
fn parse_checkin_status_response(edition: Edition, resp: &Value) -> Value {
    let code = resp.get("code").and_then(Value::as_i64).unwrap_or(-1);
    if code != 0 && code != 200 {
        return json!({
            "ok": false,
            "error": resp
                .get("message")
                .or_else(|| resp.get("msg"))
                .and_then(Value::as_str)
                .unwrap_or(&format!("code={code}")),
        });
    }
    let data = resp.get("data").cloned().unwrap_or_else(|| json!({}));
    let active = match edition {
        Edition::Domestic => true,
        Edition::International => data.get("active").and_then(Value::as_bool).unwrap_or(false),
    };
    json!({
        "ok": true,
        "active": active,
        "todayCheckedIn": data
            .get("today_checked_in")
            .or_else(|| data.get("todayCheckedIn"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        "raw": data,
    })
}

/// 发签到相关请求；遇到未授权且存在明文 refresh token 时刷新一次并重试。
///
/// `build_auth_headers` supplies Bearer authorization and includes `X-User-Id` only
/// when the plaintext OAuth account record has a uid. No envelope is decrypted.
async fn checkin_request(path: &str, account: &Value) -> Value {
    let mut working = restore_stored_credentials(account);
    // 只在缺少可用 AT 时强制恢复；有明文 RT 的混合记录仍可签到。
    if get_str(&working, "access_token").is_none()
        && get_str(&working, "refresh_token").is_some()
        && working.get("needs_relogin").and_then(Value::as_bool) != Some(true)
    {
        working = refresh_account_token(working).await;
    }
    let account = &working;
    if get_str(account, "access_token").is_none() {
        return json!({
            "code": 401,
            "message": get_str(account, "needs_relogin_reason").unwrap_or_else(||
                "没有可用明文凭据：本工具不会解密客户端信封，签到需要库内明文凭据或重新授权。".to_string()),
        });
    }
    let url = checkin_url(edition_of(account), path);
    let headers = build_auth_headers(account);
    let mut resp = http_request(&url, "POST", Some(json!({})), Some(&headers)).await;
    if is_unauthorized(&resp)
        && account.get("needs_relogin").and_then(Value::as_bool) != Some(true)
        && !account
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty()
    {
        let refreshed = refresh_account_token(account.clone()).await;
        if get_str(&refreshed, "access_token").is_none() {
            return json!({"code":401,"message":get_str(&refreshed,"needs_relogin_reason")
                .unwrap_or_else(|| "明文凭据恢复失败".to_string())});
        }
        let headers = build_auth_headers(&refreshed);
        resp = http_request(&url, "POST", Some(json!({})), Some(&headers)).await;
    }
    resp
}

/// 查询签到状态：国内版失败时保留旧路径回退；国际版只请求社区报告的状态路径。
pub async fn get_checkin_status(account: &Value) -> Value {
    let edition = edition_of(account);
    let paths = checkin_paths(edition);
    let resp = checkin_request(paths.status, account).await;
    let status = parse_checkin_status_response(edition, &resp);
    if status.get("ok").and_then(Value::as_bool) == Some(true) || edition == Edition::International
    {
        return status;
    }

    let resp2 = checkin_request("/v2/billing/meter/checkin-status", account).await;
    parse_checkin_status_response(edition, &resp2)
}

/// 执行签到（POST daily-checkin）；服务端返回已签到提示按成功处理。
pub async fn perform_checkin(account: &Value) -> Value {
    let path = checkin_paths(edition_of(account)).perform;
    let resp = checkin_request(path, account).await;
    let code = resp.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    if code == 0 || code == 200 {
        return json!({"ok": true, "raw": resp.get("data").cloned().unwrap_or_else(|| json!({}))});
    }
    let msg = resp
        .get("message")
        .or_else(|| resp.get("msg"))
        .and_then(|v| v.as_str())
        .unwrap_or(&format!("code={code}"))
        .to_string();
    if msg.contains("已签到") || msg.to_lowercase().contains("repeat") {
        return json!({"ok": true, "already": true, "message": msg});
    }
    json!({"ok": false, "error": msg})
}

fn decide_from_status(status: &Value) -> StatusDecision {
    if status.get("ok").and_then(Value::as_bool) != Some(true) {
        return StatusDecision::Error(
            status
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("查询签到状态失败")
                .to_string(),
        );
    }
    if status.get("todayCheckedIn").and_then(Value::as_bool) == Some(true) {
        StatusDecision::Already
    } else if status.get("active").and_then(Value::as_bool) == Some(false) {
        StatusDecision::Inactive
    } else {
        StatusDecision::Submit
    }
}

/// 对单个账号执行完整签到流程：惰性刷新 → 查状态 → 未签到时提交 → 写提交日志。
pub async fn checkin_account(account: &Value) -> Value {
    let Some(_account_guard) = AccountRunGuard::try_acquire(account) else {
        return json!({"result": "error", "error": "该账号正在签到，请稍后再试"});
    };
    let cfg = load_checkin_config();
    let acc = ensure_fresh_token(account.clone(), &cfg).await;
    let status = get_checkin_status(&acc).await;
    match decide_from_status(&status) {
        StatusDecision::Already => {
            // 「今天已签到」同样要落日志：托盘与「今日全部签完」都按日志判断，
            // 不记的话客户端自己签过之后这里会一直显示待签到。
            add_checkin_log(&json!({
                "result": "already",
                "ts": now_ms(),
                "accountId": acc.get("id").cloned().unwrap_or(Value::Null),
                "email": account_display_name(&acc),
            }));
            return json!({"result": "already"});
        }
        StatusDecision::Inactive => return json!({"result": "inactive"}),
        StatusDecision::Error(error) => {
            return json!({"result": "error", "error": error});
        }
        StatusDecision::Submit => {}
    }

    // Only this branch submits daily-checkin, so only its outcome is eligible
    // for the sign-in log.
    let entry = json!({
        "ts": now_ms(),
        "accountId": acc.get("id").cloned().unwrap_or(Value::Null),
        "email": account_display_name(&acc),
    });
    let res = perform_checkin(&acc).await;
    let result = if res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        if res.get("already").and_then(|v| v.as_bool()) == Some(true) {
            "already"
        } else {
            "success"
        }
    } else {
        "error"
    };
    let error = if result == "error" {
        res.get("error")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    } else {
        None
    };
    let mut entry_map = json!({
        "result": result,
        "ts": entry["ts"],
        "accountId": entry["accountId"],
        "email": entry["email"],
    });
    if let Some(e) = error.clone() {
        entry_map["error"] = json!(e);
    }
    add_checkin_log(&entry_map);
    json!({"result": result, "error": error})
}

pub fn date_str(ts_ms: Option<i64>) -> String {
    let dt = Local::now();
    if let Some(ms) = ts_ms {
        let secs = ms / 1000;
        chrono::DateTime::from_timestamp(secs, 0)
            .map(|d| d.with_timezone(&Local).format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| dt.format("%Y-%m-%d").to_string())
    } else {
        dt.format("%Y-%m-%d").to_string()
    }
}

/// 执行一轮自动签到。启动与周期轮次均逐账号查询服务端状态。
///
/// 并发锁防止与手动签到/上一轮重复运行。
pub async fn run_checkin_cycle(_mode: CheckinCycleMode) -> Value {
    let Some(_guard) = RunFlagGuard::try_acquire(&CHECKIN_RUNNING) else {
        return json!({"status": "skipped", "reason": "already_running"});
    };
    let cfg = load_checkin_config();
    if cfg.get("enabled").and_then(|v| v.as_bool()) != Some(true) {
        return json!({"status": "disabled"});
    }
    let accounts = load_accounts();
    if accounts.is_empty() {
        return json!({"status": "no_accounts"});
    }
    let mut summary = json!({"status": "ok", "accounts": []});
    for acc in accounts {
        if auto_checkin_excluded(&acc, &cfg) {
            summary["accounts"].as_array_mut().unwrap().push(json!({
                "email": account_display_name(&acc),
                "result": "skipped",
                "reason": "auto_checkin_disabled",
                "error": Value::Null,
            }));
            continue;
        }
        let result = checkin_account(&acc).await;
        summary["accounts"].as_array_mut().unwrap().push(json!({
            "email": account_display_name(&acc),
            "result": result.get("result").cloned().unwrap_or(Value::Null),
            "error": result.get("error").cloned().unwrap_or(Value::Null),
        }));
    }
    summary
}

/// True when every stored account has a today's log of `success` or `already`.
///
/// Empty account list is false so the tray keeps offering 一键签到.
/// 只有有签到成功/已签到日志的账号计为完成，否则托盘保留「待签到」入口。
pub fn all_accounts_checked_in_today() -> bool {
    let cfg = load_checkin_config();
    accounts_checked_in_today_with(
        &load_accounts(),
        &load_checkin_logs(),
        &date_str(None),
        Some(&cfg),
    )
}

pub fn accounts_checked_in_today(accounts: &[Value], logs: &[Value], today: &str) -> bool {
    accounts_checked_in_today_with(accounts, logs, today, None)
}

/// 勾了「不自动签到」的账号不参与「今日是否全部已签」判定，
/// 否则托盘的一键签到会永远停在待签状态。
fn accounts_checked_in_today_with(
    accounts: &[Value],
    logs: &[Value],
    today: &str,
    cfg: Option<&Value>,
) -> bool {
    let checkable: Vec<&Value> = accounts
        .iter()
        .filter(|a| checkin_supported(a))
        .filter(|a| !cfg.is_some_and(|c| auto_checkin_excluded(a, c)))
        .collect();
    if checkable.is_empty() {
        return false;
    }
    checkable.iter().all(|account| {
        let Some(id) = account.get("id").and_then(Value::as_str) else {
            return false;
        };
        latest_today_result(logs, id, today)
            .map(|result| result == "success" || result == "already")
            .unwrap_or(false)
    })
}

fn latest_today_result<'a>(logs: &'a [Value], account_id: &str, today: &str) -> Option<&'a str> {
    logs.iter()
        .rev()
        .find(|entry| {
            entry.get("accountId").and_then(Value::as_str) == Some(account_id)
                && date_str(entry.get("ts").and_then(Value::as_i64)) == today
        })
        .and_then(|entry| entry.get("result").and_then(Value::as_str))
}

/// 对全部账号立即签到（前端一键签到）。
pub async fn run_checkin_all() -> Value {
    let Some(_guard) = RunFlagGuard::try_acquire(&CHECKIN_RUNNING) else {
        return json!({"accounts": [], "status": "skipped", "reason": "already_running"});
    };
    let cfg = load_checkin_config();
    let accounts = load_accounts();
    let mut results: Vec<Value> = Vec::new();
    for acc in accounts {
        if auto_checkin_excluded(&acc, &cfg) {
            results.push(json!({
                "accountId": acc.get("id").cloned().unwrap_or(Value::Null),
                "email": account_display_name(&acc),
                "result": "skipped",
                "reason": "auto_checkin_disabled",
                "error": Value::Null,
            }));
            continue;
        }
        let r = checkin_account(&acc).await;
        results.push(json!({
            "accountId": acc.get("id").cloned().unwrap_or(Value::Null),
            "email": account_display_name(&acc),
            "result": r.get("result").cloned().unwrap_or(Value::Null),
            "error": r.get("error").cloned().unwrap_or(Value::Null),
        }));
    }
    json!({"accounts": results})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excluded_account_ids_skip_only_matching_ids() {
        let cfg = json!({"excluded_account_ids": ["a1"]});
        assert!(auto_checkin_excluded(
            &json!({"id": "a1", "email": "x@y"}),
            &cfg
        ));
        assert!(!auto_checkin_excluded(&json!({"id": "a2"}), &cfg));
        // 只按账号 id 匹配，不按邮箱/昵称
        assert!(!auto_checkin_excluded(
            &json!({"email": "a1", "nickname": "a1"}),
            &cfg
        ));
    }

    #[tokio::test]
    async fn rejected_refresh_keeps_its_reason_without_submitting_a_checkin() {
        let account = json!({
            "access_token":{"$wbEncrypted":1,"envelope":"fake"},
            "refresh_token":"fake-rejected", "needs_relogin":true,
            "needs_relogin_reason":"测试凭据已失效，请重新授权",
        });
        let response = checkin_request("/not-a-real-request", &account).await;
        assert_eq!(response["code"], 401);
        assert_eq!(response["message"], "测试凭据已失效，请重新授权");
    }

    #[test]
    fn checkin_paths_are_isolated_by_edition() {
        assert_eq!(
            checkin_url(Edition::Domestic, checkin_paths(Edition::Domestic).status),
            "https://www.codebuddy.cn/v2/billing/meter/checkin-activity-status"
        );
        assert_eq!(
            checkin_url(
                Edition::International,
                checkin_paths(Edition::International).status
            ),
            "https://www.workbuddy.ai/billing/meter/checkin-activity-status"
        );
        assert_eq!(
            checkin_paths(Edition::Domestic),
            CheckinPaths {
                status: "/v2/billing/meter/checkin-activity-status",
                perform: "/v2/billing/meter/daily-checkin",
            }
        );
        assert_eq!(
            checkin_paths(Edition::International),
            CheckinPaths {
                status: "/billing/meter/checkin-activity-status",
                perform: "/v2/billing/meter/daily-checkin",
            }
        );
    }

    #[test]
    fn domestic_status_keeps_current_checked_in_behavior() {
        let status = parse_checkin_status_response(
            Edition::Domestic,
            &json!({"code": 0, "data": {"today_checked_in": true}}),
        );
        assert_eq!(status["ok"], true);
        assert_eq!(status["todayCheckedIn"], true);
        assert_eq!(status["active"], true);
        assert_eq!(decide_from_status(&status), StatusDecision::Already);
    }

    #[test]
    fn international_inactive_activity_is_not_claimable() {
        let status = parse_checkin_status_response(
            Edition::International,
            &json!({"code": 0, "data": {"active": false, "today_checked_in": false}}),
        );
        assert_eq!(status["ok"], true);
        assert_eq!(status["active"], false);
        assert_eq!(status["todayCheckedIn"], false);
        assert_eq!(decide_from_status(&status), StatusDecision::Inactive);
    }

    #[test]
    fn international_active_unchecked_activity_is_claimable() {
        let status = parse_checkin_status_response(
            Edition::International,
            &json!({"code": 0, "data": {"active": true, "today_checked_in": false}}),
        );
        assert_eq!(decide_from_status(&status), StatusDecision::Submit);
    }

    #[test]
    fn checked_in_status_returns_already_without_submission() {
        assert_eq!(
            decide_from_status(&json!({"ok": true, "todayCheckedIn": true})),
            StatusDecision::Already
        );
    }

    #[test]
    fn failed_status_returns_error_without_submission() {
        assert_eq!(
            decide_from_status(&json!({"ok": false, "error": "offline"})),
            StatusDecision::Error("offline".to_string())
        );
    }

    #[test]
    fn unchecked_status_is_the_only_path_to_submission() {
        assert_eq!(
            decide_from_status(&json!({"ok": true, "todayCheckedIn": false})),
            StatusDecision::Submit
        );
    }

    #[test]
    fn same_account_cannot_acquire_two_operation_guards() {
        let account = json!({"id": "checkin-guard-test-account"});
        let first = AccountRunGuard::try_acquire(&account).expect("first operation acquires guard");
        assert!(AccountRunGuard::try_acquire(&account).is_none());
        drop(first);
        assert!(AccountRunGuard::try_acquire(&account).is_some());
    }

    #[test]
    fn both_editions_support_checkin_without_changing_domestic_default() {
        assert!(checkin_supported(
            &json!({"id": "a", "edition": "domestic"})
        ));
        assert!(checkin_supported(&json!({"id": "a"})));
        assert!(checkin_supported(
            &json!({"id": "a", "domain": "www.codebuddy.cn"})
        ));
        assert!(checkin_supported(
            &json!({"id": "a", "edition": "international"})
        ));
        assert!(checkin_supported(
            &json!({"id": "a", "domain": "www.workbuddy.ai"})
        ));
    }

    #[test]
    fn both_editions_must_be_logged_checked_in_for_daily_completion() {
        let today = "2026-09-24";
        let accounts = vec![
            json!({"id": "cn", "edition": "domestic"}),
            json!({"id": "ai", "edition": "international"}),
        ];
        let domestic_only = vec![json!({
            "accountId": "cn",
            "result": "success",
            "ts": date_ts_for(today),
        })];
        assert!(!accounts_checked_in_today(&accounts, &domestic_only, today));
        let both_done = vec![
            json!({"accountId": "cn", "result": "success", "ts": date_ts_for(today)}),
            json!({"accountId": "ai", "result": "already", "ts": date_ts_for(today)}),
        ];
        assert!(accounts_checked_in_today(&accounts, &both_done, today));
    }

    /// 指定日期当天中午的毫秒时间戳，用于构造「今天」的签到日志。
    fn date_ts_for(day: &str) -> i64 {
        let date = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").expect("valid date");
        date.and_hms_opt(12, 0, 0)
            .expect("valid time")
            .and_local_timezone(Local)
            .single()
            .expect("local time")
            .timestamp_millis()
    }

    #[tokio::test]
    async fn manual_all_reports_busy_when_cycle_is_running() {
        let _cycle_guard =
            RunFlagGuard::try_acquire(&CHECKIN_RUNNING).expect("test acquires cycle guard");
        let result = run_checkin_all().await;

        assert_eq!(result["accounts"], json!([]));
        assert_eq!(result["status"], "skipped");
        assert_eq!(result["reason"], "already_running");
    }

    #[test]
    fn is_unauthorized_detects_code() {
        assert!(is_unauthorized(&json!({"code": 401})));
        assert!(is_unauthorized(&json!({"code": 403})));
        assert!(!is_unauthorized(&json!({"code": 0})));
    }

    #[test]
    fn checked_in_today_requires_every_account() {
        let accounts = vec![json!({"id": "a"}), json!({"id": "b"})];
        let logs = vec![
            json!({"accountId": "a", "result": "success", "ts": 1_700_000_000_000_i64}),
            json!({"accountId": "b", "result": "already", "ts": 1_700_000_100_000_i64}),
        ];
        let today = date_str(Some(1_700_000_000_000));
        assert!(accounts_checked_in_today(&accounts, &logs, &today));
    }

    #[test]
    fn checked_in_today_false_when_one_failed_last() {
        let accounts = vec![json!({"id": "a"})];
        let logs = vec![
            json!({"accountId": "a", "result": "success", "ts": 1_700_000_000_000_i64}),
            json!({"accountId": "a", "result": "error", "ts": 1_700_000_200_000_i64}),
        ];
        let today = date_str(Some(1_700_000_200_000));
        assert!(!accounts_checked_in_today(&accounts, &logs, &today));
    }

    #[test]
    fn checked_in_today_false_when_empty_or_missing() {
        assert!(!accounts_checked_in_today(&[], &[], "2026-08-19"));
        let accounts = vec![json!({"id": "a"})];
        assert!(!accounts_checked_in_today(&accounts, &[], "2026-08-19"));
    }
}
