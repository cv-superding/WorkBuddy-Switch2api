//! HTTP API 层：把 wb-switch-core 暴露为本地 REST 接口，供 webui（浏览器）调用。
//!
//! 路由设计对应 Python 版 server.py 与桌面端 commands.rs。
//!
//! 安全姿态：
//! - **默认**只绑 `127.0.0.1`、不校验口令 —— token 不出本机，与以前一致；
//! - 一旦把监听地址改成非回环（Docker / 反代），**入口会强制要求设置访问口令**
//!   （见 `main.rs` 的 `resolve_bind`），中间件 [`auth_guard`] 校验 `/api/*`。
//!   这两道是配套的：只改地址不设口令，等于把账号库挂到网上。

use std::sync::Mutex;
#[cfg(target_os = "windows")]
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{RawQuery, Request};
use axum::http::{header, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde_json::{json, Value};

/// 访问口令。`None` = 不校验（本机默认行为，与以前完全一致）。
///
/// Docker / 反向代理场景下必须设：本服务能读写账号库、能切号、能签到，
/// 裸奔在网络上等于把账号交出去。
static ACCESS_TOKEN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// 由入口（`main.rs`）在 `router()` 之前调用，设置访问口令。
pub fn set_access_token(token: Option<String>) {
    let _ = ACCESS_TOKEN.set(token);
}

fn access_token() -> Option<&'static str> {
    ACCESS_TOKEN
        .get()
        .and_then(|t| t.as_deref())
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// 极简 query 解析：只按 `&` / `=` 切，不做百分号转义。
///
/// 口令要求只用 `[A-Za-z0-9._~-]`（URL 里不需要转义的字符），
/// 所以这里不引 `serde_urlencoded` 也够用。
fn query_pairs(q: &str) -> Vec<(&str, &str)> {
    q.split('&')
        .filter(|s| !s.is_empty())
        .map(|kv| kv.split_once('=').unwrap_or((kv, "")))
        .collect()
}

/// 访问口令中间件。
///
/// 🔴 **只校验 `/api/*`**，静态资源（HTML / JS / CSS）一律放行：
/// 它们不含任何用户数据，而且「打开页面时用 `?token=…` 引导一次口令」这条路径
/// 本身就要求 index.html 能匿名取到。真正的数据接口一个都不放过。
///
/// 口令来源二选一：`Authorization: Bearer <token>` 或 `?token=<token>`。
/// 前者是页面加载后前端自己带的，后者只用于第一次引导。
async fn auth_guard(req: Request, next: Next) -> Response {
    let Some(want) = access_token() else {
        return next.run(req).await;
    };
    if !req.uri().path().starts_with("/api/") {
        return next.run(req).await;
    }
    let by_header = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        == Some(want);
    let by_query = req
        .uri()
        .query()
        .map(query_pairs)
        .unwrap_or_default()
        .iter()
        .any(|(k, v)| *k == "token" && *v == want);
    if by_header || by_query {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "message": "未授权：请带上访问口令（首次访问用 ?token=…，之后前端会自动带 Bearer）"
            })),
        )
            .into_response()
    }
}

use wb_switch_core::modules::{
    account, auth_file, checkin, codebuddy_cli, codebuddy_cn_ide, config, credit_usage, credits,
    edition::{self, Edition},
    export_import, oauth, process, proxy, refresh, rotate, session, switch, token_stats, travel,
    update, update_guard, expiry_priority,
};

/// WorkBuddy 运行状态缓存：Windows 上检测要跑 tasklist（慢），缓存几秒避免
/// 前端切 tab 频繁触发命令行导致卡顿/闪窗。
#[cfg(target_os = "windows")]
static RUNNING_CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);

fn cached_workbuddy_running() -> bool {
    #[cfg(target_os = "windows")]
    {
        let mut cache = RUNNING_CACHE.lock().unwrap();
        if let Some((t, v)) = cache.as_ref() {
            if t.elapsed() < Duration::from_secs(3) {
                return *v;
            }
        }
        let v = process::is_workbuddy_running();
        *cache = Some((Instant::now(), v));
        v
    }
    #[cfg(not(target_os = "windows"))]
    {
        process::is_workbuddy_running()
    }
}

#[derive(RustEmbed)]
#[folder = "../../dist/"]
struct Assets;

/// 切换进度缓存：webui 通过 GET /api/switch/progress 轮询。
static SWITCH_PROGRESS: Mutex<Option<String>> = Mutex::new(None);
static SWITCH_RUNNING: Mutex<bool> = Mutex::new(false);

pub fn router() -> Router {
    Router::new()
        .route("/api/status", get(api_status))
        .route("/api/free-quota", get(api_free_quota))
        .route("/api/accounts", get(api_accounts))
        .route("/api/codebuddy-cli/status", get(api_codebuddy_cli_status))
        .route(
            "/api/codebuddy-cli/install-helper",
            post(api_codebuddy_cli_install_helper),
        )
        .route("/api/codebuddy-cli/switch", post(api_codebuddy_cli_switch))
        .route(
            "/api/codebuddy-cn-ide/status",
            get(api_codebuddy_cn_ide_status),
        )
        .route(
            "/api/codebuddy-cn-ide/switch",
            post(api_codebuddy_cn_ide_switch),
        )
        .route(
            "/api/codebuddy-cn-ide/detect",
            post(api_codebuddy_cn_ide_detect),
        )
        .route("/api/delete", post(api_delete))
        .route("/api/set-account-group", post(api_set_account_group))
        .route(
            "/api/update-account-display",
            post(api_update_account_display),
        )
        .route("/api/oauth/start", post(api_oauth_start))
        .route("/api/oauth/status", post(api_oauth_status))
        .route("/api/import-local", post(api_import_local))
        .route("/api/export-accounts", post(api_export_accounts))
        .route(
            "/api/export-accounts-to-path",
            post(api_export_accounts_to_path),
        )
        .route("/api/import/preview", post(api_preview_import))
        .route("/api/import", post(api_import))
        .route("/api/switch", post(api_switch))
        .route("/api/switch/progress", get(api_switch_progress))
        .route("/api/sessions", get(api_sessions))
        .route("/api/sessions/copy", post(api_copy_sessions))
        .route("/api/checkin/status", get(api_checkin_status))
        .route("/api/credits", post(api_credits))
        .route("/api/credits/stats", get(api_credit_statistics))
        .route("/api/token-stats", get(api_token_statistics))
        .route("/api/checkin", post(api_checkin))
        .route("/api/checkin/all", post(api_checkin_all))
        .route(
            "/api/checkin/config",
            get(api_checkin_config).post(api_save_checkin_config),
        )
        .route("/api/checkin/logs", get(api_checkin_logs))
        .route("/api/travel/status", get(api_travel_status))
        .route(
            "/api/travel/config",
            get(api_travel_config).post(api_save_travel_config),
        )
        .route(
            "/api/rotate/config",
            get(api_rotate_config).post(api_save_rotate_config),
        )
        .route("/api/rotate/status", get(api_rotate_status))
        .route("/api/rotate/run", post(api_rotate_run))
        .route("/api/rotate/logs", get(api_rotate_logs))
        .route("/api/refresh-token", post(api_refresh_token))
        .route("/api/update/check", get(api_update_check))
        .route(
            "/api/update/config",
            get(api_update_config).post(api_save_update_config),
        )
        .route("/api/update-guard/status", get(api_update_guard_status))
        .route("/api/update-guard/set", post(api_update_guard_set))
        .route(
            "/api/update-guard/clear-cache",
            post(api_update_guard_clear_cache),
        )
        .route(
            "/api/update-guard/set-frozen",
            post(api_update_guard_set_frozen),
        )
        // API 反代（容器 / CLI 形态靠这几个才配得起来）
        .route(
            "/api/proxy/config",
            get(api_proxy_config).post(api_proxy_save),
        )
        .route("/api/proxy/status", get(api_proxy_status))
        .route("/api/proxy/config/edition", post(api_proxy_save_edition))
        .route("/api/proxy/usage", get(api_proxy_usage))
        .route("/api/proxy/usage/reset", post(api_proxy_usage_reset))
        .route("/api/proxy/models", get(api_proxy_models))
        .route("/api/proxy/restart", post(api_proxy_restart))
        .route("/api/proxy/expiry-priority/scan", post(api_proxy_expiry_priority_scan))
        .route("/api/proxy/expiry-priority/preview", get(api_proxy_expiry_priority_preview))
        .route("/api/proxy/expiry-priority/snapshot", get(api_proxy_expiry_priority_snapshot))
        .fallback(static_handler)
        // 🔴 必须在所有路由**之后**挂：layer 只对它之前注册的项生效。
        // 没设口令时这层是空操作，本机行为与以前一模一样。
        .layer(axum::middleware::from_fn(auth_guard))
}

fn json_ok(v: Value) -> Response {
    Json(v).into_response()
}

fn json_err(e: String, code: StatusCode) -> Response {
    (code, Json(json!({ "ok": false, "error": e }))).into_response()
}

// ---------------------------------------------------------------------------
// 状态 / 账号
// ---------------------------------------------------------------------------

async fn api_free_quota(RawQuery(query): RawQuery) -> Response {
    let force = query_param(query.as_deref(), "refresh")
        .or_else(|| query_param(query.as_deref(), "force"))
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    json_ok(wb_switch_core::modules::rate_limit::free_quota_report(force).await)
}

async fn api_status() -> Response {
    // 桌面通道（commands.rs）同款：两个版本各读各的鉴权文件；
    // 展示字段口径走 core 的共享实现，别在这条路上重写一遍。
    json_ok(json!({
        "running": cached_workbuddy_running(),
        "authFile": auth_file::auth_file_path().to_string_lossy(),
        "current": auth_file::current_account_summary_for(Edition::Domestic),
        "currentInternational": auth_file::current_account_summary_for(Edition::International),
        "appPath": auth_file::workbuddy_app_path().to_string_lossy(),
        "version": update::APP_VERSION,
        "rateLimits": wb_switch_core::modules::rate_limit::active_limits()
            .await
            .into_iter()
            .map(|e| {
                json!({
                    "model": e.model,
                    "resetAt": e.reset_at,
                    "uid": e.uid,
                    "edition": e.edition,
                    "confirmed": e.confirmed,
                })
            })
            .collect::<Vec<_>>(),
    }))
}

async fn api_accounts() -> Response {
    let metas = match account::load_account_metas() {
        Ok(metas) => metas,
        Err(error) => return json_err(error, StatusCode::INTERNAL_SERVER_ERROR),
    };
    json_ok(json!({
        "accounts": metas,
        "current": auth_file::read_auth_file()
            .and_then(|a| a.get("account").and_then(|x| x.get("uid")).and_then(|x| x.as_str()).map(String::from)),
    }))
}

async fn api_codebuddy_cli_status() -> Response {
    json_ok(codebuddy_cli::status())
}

async fn api_codebuddy_cli_install_helper() -> Response {
    match codebuddy_cli::install_helper() {
        Ok(result) => json_ok(result),
        Err(error) => json_err(error, StatusCode::BAD_REQUEST),
    }
}

async fn api_codebuddy_cli_switch(Json(body): Json<Value>) -> Response {
    let id = body.get("accountId").and_then(|v| v.as_str()).unwrap_or("");
    match codebuddy_cli::set_active_account(id) {
        Ok(result) => json_ok(result),
        Err(error) => json_err(error, StatusCode::BAD_REQUEST),
    }
}

async fn api_codebuddy_cn_ide_status() -> Response {
    json_ok(codebuddy_cn_ide::status())
}

async fn api_codebuddy_cn_ide_switch(Json(body): Json<Value>) -> Response {
    let account_id = body
        .get("accountId")
        .or_else(|| body.get("account_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let restart = body
        .get("restart")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    match codebuddy_cn_ide::switch_account(account_id, restart) {
        Ok(v) => json_ok(v),
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

async fn api_codebuddy_cn_ide_detect() -> Response {
    match codebuddy_cn_ide::detect_current_account() {
        Ok(v) => json_ok(v),
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

/// 账号库发生可用性变化后重建反代池。
///
/// 反代入口只在启动时快照账号；空池时入口会拒绝监听，之后登录/导入/删除账号
/// 若不重建，重登成功也不会自动恢复监听。重建失败只记日志，不影响账号操作。
fn rebuild_proxy_pool_after_account_change() {
    if let Err(error) = proxy::restart_proxy_server() {
        eprintln!("[反代] 账号变更后重建失败: {error}");
    }
}

async fn api_delete(Json(body): Json<Value>) -> Response {
    let id = body.get("accountId").and_then(|v| v.as_str()).unwrap_or("");
    match account::delete_account(id) {
        Ok(()) => {
            rebuild_proxy_pool_after_account_change();
            json_ok(json!({ "ok": true }))
        }
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

async fn api_set_account_group(Json(body): Json<Value>) -> Response {
    let (Some(id), Some(group)) = (
        body.get("accountId").and_then(Value::as_str),
        body.get("group").and_then(Value::as_str),
    ) else {
        return json_err("缺少账号 ID 或分组".to_string(), StatusCode::BAD_REQUEST);
    };
    match account::set_account_group(id, group) {
        Ok(result) => json_ok(result),
        Err(error) => json_err(error, StatusCode::BAD_REQUEST),
    }
}

/// POST /api/update-account-display —— 更新账号本地展示字段（备注 / 自填手机号 / 显示选择）。
///
/// body：`{ accountId, patch }`，patch 可含 `note`（字符串或 null）、`phoneNote`（字符串或 null）与 `displayField`。
async fn api_update_account_display(Json(body): Json<Value>) -> Response {
    let id = body.get("accountId").and_then(|v| v.as_str()).unwrap_or("");
    let patch = body.get("patch").cloned().unwrap_or_else(|| json!({}));
    match account::update_account_display(id, &patch) {
        Ok(meta) => json_ok(json!({ "ok": true, "account": meta })),
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

// Pure request seams let contract tests run without touching local accounts or the network.
fn request_edition(body: &Value, required: bool) -> Result<edition::Edition, String> {
    if !body.is_object() {
        return Err("请求必须是 JSON 对象".to_string());
    }
    match body.get("edition") {
        None if !required => Ok(edition::Edition::Domestic),
        Some(Value::String(value)) if value == "domestic" => Ok(edition::Edition::Domestic),
        Some(Value::String(value)) if value == "international" => {
            Ok(edition::Edition::International)
        }
        _ => Err("版本必须是 domestic 或 international".to_string()),
    }
}

fn import_local_request(
    body: &Value,
    import: impl FnOnce(edition::Edition) -> Result<Value, String>,
) -> Result<Value, String> {
    import(request_edition(body, false)?)
}

fn settings_config(body: &Value, github: bool) -> Result<Value, String> {
    let outer = body.as_object().ok_or("配置必须是 JSON 对象")?;
    let submitted = if let Some(config) = outer.get("config") {
        if outer.len() != 1 {
            return Err("config 包装不能混用平铺字段".to_string());
        }
        config
    } else {
        body
    };
    let fields = submitted.as_object().ok_or("config 必须是 JSON 对象")?;
    for (name, value) in fields {
        let valid = if github {
            match name.as_str() {
                "owner" | "repo" => value.as_str().is_some_and(|s| !s.trim().is_empty()),
                "proxy" => value.is_string(),
                _ => false,
            }
        } else {
            match name.as_str() {
                "enabled" => value.is_boolean(),
                "check_interval_minutes" | "cooldown_minutes" => {
                    value.as_i64().is_some_and(|n| n > 0)
                }
                "min_gap_hours" | "min_urgency_hours" | "active_guard_minutes" => {
                    value.as_i64().is_some_and(|n| n >= 0)
                }
                "min_remaining_credits" => {
                    value.as_f64().is_some_and(|n| n.is_finite() && n >= 0.0)
                }
                _ => false,
            }
        };
        if !valid {
            return Err(format!("配置字段无效: {name}"));
        }
    }
    Ok(submitted.clone())
}

fn update_force(query: Option<&str>) -> bool {
    query.is_some_and(|query| {
        query_pairs(query)
            .iter()
            .any(|(key, value)| *key == "force" && matches!(*value, "1" | "true"))
    })
}

fn update_proxy(query: Option<&str>) -> Result<Option<String>, String> {
    // Use Axum's form-query decoding so URLSearchParams-encoded URLs (and +) round-trip.
    let uri: Uri = format!("/?{}", query.unwrap_or(""))
        .parse()
        .map_err(|e| format!("更新参数无效: {e}"))?;
    let axum::extract::Query(params) =
        axum::extract::Query::<std::collections::HashMap<String, String>>::try_from_uri(&uri)
            .map_err(|e| format!("更新参数无效: {e}"))?;
    Ok(params
        .get("proxy")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty()))
}

fn proxy_edition_request(
    body: &Value,
) -> Result<(edition::Edition, proxy::Endpoint, Option<Option<String>>), String> {
    let target = request_edition(body, true)?;
    let endpoint = serde_json::from_value(body.get("endpoint").cloned().unwrap_or(Value::Null))
        .map_err(|e| format!("配置无效: {e}"))?;
    // Inspect the Value directly: serde Option<Option<_>> would merge null and missing.
    let upstream = body
        .get("upstream_proxy")
        .map(|value| {
            if value.is_null() {
                Ok(None)
            } else {
                value
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| Some(s.to_string()))
                    .ok_or_else(|| "upstream_proxy 必须是非空字符串或 null".to_string())
            }
        })
        .transpose()?;
    Ok((target, endpoint, upstream))
}

fn proxy_save_response(
    result: Result<Vec<(edition::Edition, Result<(), String>)>, String>,
    running: impl FnOnce() -> bool,
) -> Response {
    let outcomes = match result {
        Ok(outcomes) => outcomes,
        Err(error) => return json_err(error, StatusCode::BAD_REQUEST),
    };
    let endpoints: Vec<Value> = outcomes
        .iter()
        .map(|(edition, outcome)| {
            json!({
                "edition": edition.key(),
                "label": edition.label(),
                "ok": outcome.is_ok(),
                "error": outcome.as_ref().err(),
            })
        })
        .collect();
    json_ok(json!({"ok": true, "running": running(), "endpoints": endpoints}))
}

async fn api_import_local(Json(body): Json<Value>) -> Response {
    match import_local_request(&body, account::import_local_for) {
        Ok(acc) => {
            rebuild_proxy_pool_after_account_change();
            json_ok(json!({ "ok": true, "account": acc }))
        }
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

// ---------------------------------------------------------------------------
// 导出 / 导入账号
// ---------------------------------------------------------------------------

async fn api_export_accounts(Json(body): Json<Value>) -> Response {
    let ids: Vec<String> = body
        .get("accountIds")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    match export_import::export_accounts(&ids) {
        Ok(records) => json_ok(json!({ "ok": true, "accounts": records })),
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

async fn api_export_accounts_to_path(Json(body): Json<Value>) -> Response {
    let ids: Vec<String> = body
        .get("accountIds")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let path = body
        .get("path")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    match export_import::export_accounts_to_path(&ids, &path) {
        Ok(path) => json_ok(json!({ "ok": true, "path": path })),
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

async fn api_preview_import(Json(body): Json<Value>) -> Response {
    let text = body
        .get("fileText")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    match export_import::preview_accounts(&text) {
        Ok(v) => json_ok(v),
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

async fn api_import(Json(body): Json<Value>) -> Response {
    let text = body
        .get("fileText")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let indexes: Vec<usize> = body
        .get("indexes")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_u64().map(|n| n as usize))
                .collect()
        })
        .unwrap_or_default();
    match export_import::import_accounts(&text, &indexes) {
        Ok(result) => {
            rebuild_proxy_pool_after_account_change();
            json_ok(json!({
                "ok": true,
                "imported": result.imported,
                "skipped": result.skipped,
                "overwritten": result.overwritten,
                "encrypted": result.encrypted,
            }))
        }
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

// ---------------------------------------------------------------------------
// OAuth 登录
// ---------------------------------------------------------------------------

async fn api_oauth_start(Json(body): Json<Value>) -> Response {
    // 缺省国内版；传 international 走国际版域名与 platform=workbuddy-ai
    let edition = body
        .get("edition")
        .and_then(|v| v.as_str())
        .map(wb_switch_core::modules::edition::parse_lenient)
        .unwrap_or_default();
    match oauth::oauth_start_for(edition).await {
        Ok(v) => json_ok(v),
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

async fn api_oauth_status(Json(body): Json<Value>) -> Response {
    let login_id = body
        .get("loginId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let result = oauth::oauth_poll(&login_id).await;
    // 只有「登录成功并已入库」才重建；超时 / 失败不碰现有监听。
    if result.get("done").and_then(Value::as_bool) == Some(true)
        && result.get("result").is_some()
    {
        let _ = tokio::task::spawn_blocking(rebuild_proxy_pool_after_account_change).await;
    }
    json_ok(result)
}

// ---------------------------------------------------------------------------
// 切换
// ---------------------------------------------------------------------------

async fn api_switch(Json(body): Json<Value>) -> Response {
    let target = match request_edition(&body, false) {
        Ok(target) => target,
        Err(error) => return json_err(error, StatusCode::BAD_REQUEST),
    };
    let account_id = body
        .get("accountId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if account_id.trim().is_empty() {
        return json_err("缺少 accountId".to_string(), StatusCode::BAD_REQUEST);
    }
    let restart = body
        .get("restart")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let share_sessions = body
        .get("shareSessions")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let copy_ids: Vec<String> = body
        .get("copySessionIds")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    {
        let mut running = SWITCH_RUNNING.lock().unwrap();
        if *running {
            return json_err("已有切换任务进行中".to_string(), StatusCode::CONFLICT);
        }
        *running = true;
        *SWITCH_PROGRESS.lock().unwrap() = Some("开始切换账号…".to_string());
    }

    let progress: switch::ProgressFn = Box::new(|msg| {
        *SWITCH_PROGRESS.lock().unwrap() = Some(msg.to_string());
    });

    let result = tokio::task::spawn_blocking(move || {
        switch::switch_account_in_edition(
            Some(&progress),
            &account_id,
            restart,
            share_sessions,
            &copy_ids,
            target,
        )
    })
    .await;

    *SWITCH_RUNNING.lock().unwrap() = false;

    match result {
        Ok(Ok(v)) => json_ok(v),
        Ok(Err(e)) => json_err(e, StatusCode::BAD_REQUEST),
        Err(e) => json_err(e.to_string(), StatusCode::INTERNAL_SERVER_ERROR),
    }
}

async fn api_switch_progress() -> Response {
    let p = SWITCH_PROGRESS.lock().unwrap().clone();
    let running = *SWITCH_RUNNING.lock().unwrap();
    json_ok(json!({ "running": running, "progress": p }))
}

// ---------------------------------------------------------------------------
// 会话
// ---------------------------------------------------------------------------

async fn api_sessions(RawQuery(query): RawQuery) -> Response {
    // ?edition=international 走国际版会话库；缺省国内版
    let edition = query
        .as_deref()
        .and_then(|q| {
            q.split('&')
                .filter_map(|kv| kv.split_once('='))
                .find(|(k, _)| *k == "edition")
                .map(|(_, v)| v.to_string())
        })
        .map(|v| wb_switch_core::modules::edition::parse_lenient(&v))
        .unwrap_or_default();
    match session::current_user_uid_for(edition) {
        Some(uid) => json_ok(json!({
            "sessions": session::list_sessions_for_user_for(edition, &uid),
            "current": uid,
            "edition": edition.key(),
        })),
        None => json_ok(json!({ "sessions": [], "current": null, "edition": edition.key() })),
    }
}

async fn api_copy_sessions(Json(body): Json<Value>) -> Response {
    let target_account_id = body
        .get("targetAccountId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let session_ids: Vec<String> = body
        .get("sessionIds")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let Some(target) = account::find_account(&target_account_id) else {
        return json_err("目标账号不存在".to_string(), StatusCode::BAD_REQUEST);
    };
    // 档位取自目标账号自身，保证读写该档位的会话库
    let edition = wb_switch_core::modules::edition::edition_of(&target);
    let source_uid = session::current_user_uid_for(edition);
    let result = session::copy_sessions_for_switch_for(edition, &target, &session_ids);
    json_ok(json!({
        "sourceUid": source_uid,
        "targetUid": target.get("uid"),
        "edition": edition.key(),
        "copied": result,
    }))
}

// ---------------------------------------------------------------------------
// 签到 / 保活
// ---------------------------------------------------------------------------

async fn api_checkin_status() -> Response {
    let list = account::load_accounts();
    let mut items = Vec::new();
    for acc in &list {
        let status = checkin::get_checkin_status(acc).await;
        items.push(checkin_status_item(acc, status));
    }
    json_ok(json!({ "accounts": items }))
}

fn checkin_status_item(account: &Value, mut status: Value) -> Value {
    status["accountId"] = account.get("id").cloned().unwrap_or(Value::Null);
    status["email"] = json!(account::account_display_name(account));
    status
}

async fn api_credits(Json(body): Json<Value>) -> Response {
    let id = body.get("accountId").and_then(|v| v.as_str()).unwrap_or("");
    let Some(acc) = account::find_account(id) else {
        return json_err("账号不存在".to_string(), StatusCode::BAD_REQUEST);
    };
    json_ok(credits::get_credit_expiry(&acc).await)
}

fn query_flag_enabled(query: Option<&str>, name: &str) -> bool {
    query.unwrap_or("").split('&').any(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, "true"));
        key == name && matches!(value, "" | "1" | "true" | "yes")
    })
}

async fn api_credit_statistics(RawQuery(query): RawQuery) -> Response {
    json_ok(credit_usage::get_statistics(query_flag_enabled(query.as_deref(), "refresh")).await)
}

async fn api_token_statistics(RawQuery(query): RawQuery) -> Response {
    let days = query.as_deref().and_then(|value| {
        value
            .split('&')
            .find_map(|part| part.strip_prefix("days=")?.parse::<i64>().ok())
    });
    match tokio::task::spawn_blocking(move || token_stats::get_statistics(days)).await {
        Ok(statistics) => json_ok(statistics),
        Err(error) => json_err(
            format!("扫描 Token 统计失败: {error}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

async fn api_checkin(Json(body): Json<Value>) -> Response {
    let id = body.get("accountId").and_then(|v| v.as_str()).unwrap_or("");
    let Some(acc) = account::find_account(id) else {
        return json_err("账号不存在".to_string(), StatusCode::BAD_REQUEST);
    };
    json_ok(checkin::checkin_account(&acc).await)
}

async fn api_checkin_all() -> Response {
    json_ok(checkin::run_checkin_all().await)
}

async fn api_checkin_config() -> Response {
    json_ok(config::load_checkin_config())
}

async fn api_save_checkin_config(Json(body): Json<Value>) -> Response {
    let submitted = body.get("config").unwrap_or(&body);
    match config::save_checkin_config(submitted) {
        Ok(()) => json_ok(config::load_checkin_config()),
        Err(e) => json_err(e.to_string(), StatusCode::BAD_REQUEST),
    }
}

async fn api_checkin_logs() -> Response {
    json_ok(json!({ "logs": config::load_checkin_logs() }))
}

async fn api_travel_status() -> Response {
    travel::reconcile_due_travel(None).await;
    let items = account::load_accounts()
        .iter()
        .map(|acc| {
            let id = acc.get("id").and_then(Value::as_str).unwrap_or("");
            let mut value = travel::travel_display(id);
            value["accountId"] = acc.get("id").cloned().unwrap_or(Value::Null);
            value["email"] = json!(account::account_display_name(acc));
            value
        })
        .collect::<Vec<_>>();
    json_ok(json!({ "accounts": items }))
}

async fn api_travel_config() -> Response {
    json_ok(config::load_travel_config())
}

async fn api_save_travel_config(Json(body): Json<Value>) -> Response {
    let submitted = body.get("config").unwrap_or(&body);
    match config::save_travel_config(submitted) {
        Ok(()) => {
            let saved = config::load_travel_config();
            if saved.get("enabled").and_then(Value::as_bool) == Some(true) {
                tokio::spawn(async {
                    let _ = travel::run_travel_cycle().await;
                    let _ = travel::run_travel_claim_cycle().await;
                });
            }
            json_ok(saved)
        }
        Err(e) => json_err(e.to_string(), StatusCode::BAD_REQUEST),
    }
}

async fn api_refresh_token(Json(body): Json<Value>) -> Response {
    let id = body.get("accountId").and_then(|v| v.as_str()).unwrap_or("");
    let Some(acc) = account::find_account(id) else {
        return json_err("账号不存在".to_string(), StatusCode::BAD_REQUEST);
    };
    // 与桌面端一致：只向页面返回展示信息，不返回账号库原始记录或本机快照。
    match refresh::refresh_account_meta(acc).await {
        Ok(meta) => json_ok(meta),
        Err(error) => json_err(error, StatusCode::INTERNAL_SERVER_ERROR),
    }
}

// ---------------------------------------------------------------------------
// API 反代
//
// 🔴 这段是「容器 / CLI 形态能不能用」的关键。以前 webui **完全没有**反代相关路由，
// 于是浏览器里打开反代页只能看到「webui 模式暂不支持该操作」——
// 本机 webui 影响不大（可以用桌面端），但**容器部署没有桌面端**，
// 缺了这条就等于「常驻反代」这个核心用途根本配不起来。
//
// 返回值形状刻意对齐 `src-tauri/src/commands.rs` 里的同名命令，前端 ROUTES 直接复用。
// ---------------------------------------------------------------------------

/// 反代总状态（与桌面端 `get_proxy_status` 同形状）。
fn proxy_status_value() -> Value {
    let cfg = proxy::load_proxy_config();
    let endpoints: Vec<Value> = Edition::ALL
        .iter()
        .map(|&e| {
            let ep = cfg.endpoint(e);
            json!({
                "edition": e.key(),
                "label": e.label(),
                "enabled": ep.enabled,
                "listen": ep.listen,
                "hasApiKey": !ep.api_key.trim().is_empty(),
                // 该入口自己的账号数（0 = 该版本的全部账号都参与）
                "accountCount": ep.accounts.len(),
                "running": proxy::is_running(e),
            })
        })
        .collect();
    json!({ "running": proxy::proxy_running(), "endpoints": endpoints })
}

async fn api_proxy_config() -> Response {
    match serde_json::to_value(proxy::load_proxy_config()) {
        Ok(v) => json_ok(v),
        Err(e) => json_err(e.to_string(), StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// 保存配置并立即生效。与桌面端一致：**逐版本**返回启动结果 ——
/// 某一版起不来（最常见是那一版没号）不该让整个保存失败，也不该连累另一版。
async fn api_proxy_save(Json(body): Json<Value>) -> Response {
    // 前端传的是 `{ config: {...} }`；也容忍直接把配置平铺在 body 里。
    let raw = body.get("config").cloned().unwrap_or(body);
    let cfg: proxy::ProxyConfig = match serde_json::from_value(raw) {
        Ok(c) => c,
        Err(e) => return json_err(format!("配置格式不正确：{e}"), StatusCode::BAD_REQUEST),
    };
    proxy_save_response(
        proxy::save_and_apply_proxy_config(&cfg),
        proxy::proxy_running,
    )
}

async fn api_proxy_save_edition(Json(body): Json<Value>) -> Response {
    let (target, endpoint, upstream) = match proxy_edition_request(&body) {
        Ok(request) => request,
        Err(error) => return json_err(error, StatusCode::BAD_REQUEST),
    };
    let result = match upstream {
        None => proxy::save_proxy_edition_config(target, endpoint),
        Some(upstream) => {
            proxy::save_proxy_edition_config_with_upstream(target, endpoint, Some(upstream))
        }
    };
    proxy_save_response(result, proxy::proxy_running)
}

async fn api_proxy_status() -> Response {
    json_ok(proxy_status_value())
}

/// 从原始 query 里取一个参数值（不做百分号转义 —— 这里的取值都是 edition 这种短标识）。
fn query_param(query: Option<&str>, name: &str) -> Option<String> {
    query.unwrap_or("").split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == name).then(|| v.to_string())
    })
}

/// 取某一版的用量。不传 `edition` 时按国内版（与桌面端 `get_proxy_usage` 同口径）。
async fn api_proxy_usage(RawQuery(query): RawQuery) -> Response {
    let edition = query_param(query.as_deref(), "edition")
        .as_deref()
        .and_then(proxy::parse_edition_key)
        .unwrap_or(Edition::Domestic);
    json_ok(proxy::load_usage_with_budgets(edition))
}

/// 清空用量。传了 `edition` 只清那一版；不传则两版都清。
async fn api_proxy_usage_reset(Json(body): Json<Value>) -> Response {
    let raw = body
        .get("edition")
        .and_then(Value::as_str)
        .map(str::to_string);
    let target = match raw.as_deref() {
        Some(v) if !v.trim().is_empty() => match proxy::parse_edition_key(v) {
            Some(e) => Some(e),
            None => return json_err(format!("未知版本：{v}"), StatusCode::BAD_REQUEST),
        },
        _ => None,
    };
    match proxy::reset_usage(target) {
        Ok(()) => json_ok(json!({ "ok": true })),
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

/// 拉可用模型列表（要打上游，可能慢）。
async fn api_proxy_models(RawQuery(query): RawQuery) -> Response {
    let edition = query_param(query.as_deref(), "edition");
    match proxy::fetch_models(edition).await {
        Ok(v) => json_ok(v),
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

/// 按当前配置把两个入口都重启一遍。
async fn api_proxy_restart() -> Response {
    match proxy::restart_proxy_server() {
        Ok(()) => json_ok(json!({ "ok": true, "running": proxy::proxy_running() })),
        Err(e) => json_err(e, StatusCode::BAD_REQUEST),
    }
}

/// 临期积分扫描：对指定版本入口当前参与反代的账号执行一次「到期查询」，
/// 按「到期日（Asia/Shanghai 自然日）升序 → 桶内临期总量降序」排出临期榜并落盘快照。
///
/// 传入已保存的名单和阈值，避免其他窗口更改设置后按错误的范围查询。
/// 返回：`{ "ok": bool, "scannedAt": ms, "deadline": "...", "key": "...", "accounts": [...] }`
/// —— 复用与「到期查询」完全相同的 `get_credit_expiry` 链路，不新增刷新路径。
async fn api_proxy_expiry_priority_scan(Json(body): Json<Value>) -> Response {
    let edition = match request_edition(&body, true) {
        Ok(edition) => edition,
        Err(error) => return json_err(error, StatusCode::BAD_REQUEST),
    };
    let deadline = body
        .get("deadline")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if expiry_priority::deadline_end_ms(&deadline).is_none() {
        return json_err("截止日格式应为 YYYY-MM-DD".to_string(), StatusCode::BAD_REQUEST);
    }
    let Ok(accounts) = serde_json::from_value::<Vec<String>>(body["accounts"].clone()) else {
        return json_err("请提供已保存的账号名单".to_string(), StatusCode::BAD_REQUEST);
    };
    let Some(threshold) = body["lowCreditThreshold"].as_f64() else {
        return json_err("请提供已保存的积分阈值".to_string(), StatusCode::BAD_REQUEST);
    };
    match expiry_priority::scan_for_edition(edition, &deadline, &accounts, threshold).await {
        Ok(result) => json_ok(json!(result)),
        Err(error) => json_err(error, StatusCode::CONFLICT),
    }
}

/// 只读预览：反代页参与轮转账号池显示「反代在用」与「下一个优选」两个标，不触发扫描或刷新。
async fn api_proxy_expiry_priority_preview(RawQuery(query): RawQuery) -> Response {
    let key = query_param(query.as_deref(), "edition").unwrap_or_default();
    let edition = match expiry_priority::require_edition(&key) {
        Ok(edition) => edition,
        Err(error) => return json_err(error, StatusCode::BAD_REQUEST),
    };
    json_ok(proxy::selection_preview(edition))
}

/// 只读读取已落盘的临期优先快照（弹窗打开时展示上次扫描结果），不触发扫描或刷新。
async fn api_proxy_expiry_priority_snapshot(RawQuery(query): RawQuery) -> Response {
    let key = query_param(query.as_deref(), "edition").unwrap_or_default();
    let edition = match expiry_priority::require_edition(&key) {
        Ok(edition) => edition,
        Err(error) => return json_err(error, StatusCode::BAD_REQUEST),
    };
    let deadline = query_param(query.as_deref(), "deadline").unwrap_or_default();
    let snapshot = expiry_priority::load_snapshot(edition, deadline.trim());
    json_ok(serde_json::to_value(snapshot).unwrap_or(Value::Null))
}

// ---------------------------------------------------------------------------
// 自动轮换（CodeBuddy CLI）
// ---------------------------------------------------------------------------

async fn api_rotate_config() -> Response {
    json_ok(config::load_auto_rotate_config())
}

async fn api_save_rotate_config(Json(body): Json<Value>) -> Response {
    let submitted = match settings_config(&body, false) {
        Ok(config) => config,
        Err(error) => return json_err(error, StatusCode::BAD_REQUEST),
    };
    match config::save_auto_rotate_config(&submitted) {
        Ok(()) => json_ok(json!({ "ok": true, "config": config::load_auto_rotate_config() })),
        Err(e) => json_err(e.to_string(), StatusCode::BAD_REQUEST),
    }
}

async fn api_rotate_status() -> Response {
    json_ok(rotate::rotate_status())
}

async fn api_rotate_run() -> Response {
    json_ok(rotate::run_rotate_cycle().await)
}

async fn api_rotate_logs() -> Response {
    json_ok(json!({ "logs": rotate::rotate_logs() }))
}

// ---------------------------------------------------------------------------
// 更新
// ---------------------------------------------------------------------------

async fn api_update_check(RawQuery(query): RawQuery) -> Response {
    let proxy = match update_proxy(query.as_deref()) {
        Ok(proxy) => proxy,
        Err(error) => return json_err(error, StatusCode::BAD_REQUEST),
    };
    json_ok(update::update_check(proxy.as_deref(), update_force(query.as_deref())).await)
}

async fn api_update_config() -> Response {
    json_ok(update::load_github_config())
}

async fn api_save_update_config(Json(body): Json<Value>) -> Response {
    let submitted = match settings_config(&body, true) {
        Ok(config) => config,
        Err(error) => return json_err(error, StatusCode::BAD_REQUEST),
    };
    match update::save_github_config(&submitted) {
        Ok(()) => json_ok(json!({ "ok": true, "config": update::load_github_config() })),
        Err(e) => json_err(e.to_string(), StatusCode::BAD_REQUEST),
    }
}

// ---------------------------------------------------------------------------
// 更新防护
//
// WorkBuddy 的更新缓存按用户共用、不分产品，A 版下载的包会被 B 版套用并把对方
// 程序目录覆盖掉。这里把更新源指到黑洞 + 隔离已下载的包。
// 要读写注册表、扫安装目录，一律 spawn_blocking。
// ---------------------------------------------------------------------------

async fn api_update_guard_status() -> Response {
    match tokio::task::spawn_blocking(update_guard::status).await {
        Ok(s) => {
            json_ok(serde_json::to_value(s).unwrap_or_else(|e| json!({ "error": e.to_string() })))
        }
        Err(e) => json_err(
            format!("读取更新防护状态异常：{e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

async fn api_update_guard_set(Json(body): Json<Value>) -> Response {
    let Some(disabled) = body.get("disabled").and_then(Value::as_bool) else {
        return json_err("disabled 必须是布尔值".to_string(), StatusCode::BAD_REQUEST);
    };
    let edition = match body.get("edition") {
        None | Some(Value::Null) => None,
        Some(_) => match request_edition(&body, true) {
            Ok(edition) => Some(edition),
            Err(e) => return json_err(e, StatusCode::BAD_REQUEST),
        },
    };
    let clear = body
        .get("clearCache")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    match tokio::task::spawn_blocking(move || update_guard::set_scope(disabled, clear, edition)).await {
        Ok(Ok(v)) => json_ok(v),
        Ok(Err(e)) => json_err(e, StatusCode::BAD_REQUEST),
        Err(e) => json_err(
            format!("设置更新防护异常：{e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

async fn api_update_guard_clear_cache() -> Response {
    match tokio::task::spawn_blocking(update_guard::clear_cache).await {
        Ok(Ok(v)) => json_ok(v),
        Ok(Err(e)) => json_err(e, StatusCode::BAD_REQUEST),
        Err(e) => json_err(
            format!("清理更新缓存异常：{e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

async fn api_update_guard_set_frozen(Json(body): Json<Value>) -> Response {
    let freeze = body.get("freeze").and_then(|v| v.as_bool()).unwrap_or(true);
    match tokio::task::spawn_blocking(move || update_guard::set_cache_frozen(freeze)).await {
        Ok(Ok(v)) => json_ok(v),
        Ok(Err(e)) => json_err(e, StatusCode::BAD_REQUEST),
        Err(e) => json_err(
            format!("冻结暂存目录异常：{e}"),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    }
}

// ---------------------------------------------------------------------------
// 静态前端
// ---------------------------------------------------------------------------

fn content_type(path: &str) -> &'static str {
    if path.ends_with(".js") || path.ends_with(".mjs") {
        "text/javascript"
    } else if path.ends_with(".css") {
        "text/css"
    } else if path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".json") {
        "application/json"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else if path.ends_with(".png") {
        "image/png"
    } else if path.ends_with(".ico") {
        "image/x-icon"
    } else if path.ends_with(".woff2") {
        "font/woff2"
    } else {
        "application/octet-stream"
    }
}

async fn static_handler(uri: Uri) -> Response {
    let mut path = uri.path().trim_start_matches('/').to_string();
    if path.is_empty() || path == "index.html" {
        path = "index.html".to_string();
    }
    // 前端路由回退到 index.html
    let data = Assets::get(&path).or_else(|| Assets::get("index.html"));
    match data {
        Some(f) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, content_type(&path))
            .body(Body::from(f.data.into_owned()))
            .unwrap(),
        None => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .body(Body::from("not found"))
            .unwrap(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn web_contract_import_uses_the_requested_edition() {
        let imported = import_local_request(&json!({"edition": "international"}), |target| {
            Ok(json!({"edition": target.key()}))
        })
        .unwrap();
        assert_eq!(imported["edition"], "international");
        assert_eq!(
            request_edition(&json!({}), false).unwrap(),
            edition::Edition::Domestic
        );
        for invalid in [
            json!({"edition": "typo"}),
            json!({"edition": null}),
            json!({"edition": 7}),
        ] {
            let result =
                import_local_request(&invalid, |_| panic!("invalid requests must not import"));
            assert!(result.is_err());
        }
    }

    #[tokio::test]
    async fn expiry_reads_require_a_known_edition() {
        for query in [None, Some("edition=".to_string()), Some("edition=typo".to_string())] {
            let preview = api_proxy_expiry_priority_preview(RawQuery(query.clone())).await;
            let snapshot = api_proxy_expiry_priority_snapshot(RawQuery(query)).await;
            assert_eq!(preview.status(), StatusCode::BAD_REQUEST);
            assert_eq!(snapshot.status(), StatusCode::BAD_REQUEST);
        }
    }

    #[test]
    fn web_contract_switch_and_proxy_reject_unknown_editions() {
        assert_eq!(
            request_edition(&json!({"edition": "international"}), false).unwrap(),
            edition::Edition::International
        );
        for invalid in [
            json!({}),
            json!({"edition": "DOMESTIC"}),
            json!({"edition": ""}),
            json!({"edition": false}),
        ] {
            assert!(request_edition(&invalid, true).is_err());
        }
    }

    #[test]
    fn web_contract_settings_accept_flat_and_wrapped_configs() {
        let rotate =
            json!({"enabled": true, "check_interval_minutes": 5, "min_remaining_credits": 2.5});
        let github = json!({"owner": "example", "repo": "demo", "proxy": ""});
        for (config, github_kind) in [(rotate, false), (github, true)] {
            assert_eq!(settings_config(&config, github_kind).unwrap(), config);
            assert_eq!(
                settings_config(&json!({"config": config}), github_kind).unwrap(),
                config
            );
        }
    }

    #[test]
    fn web_contract_settings_reject_malformed_fields_before_saving() {
        for invalid in [
            json!(null),
            json!([]),
            json!({"config": "bad"}),
            json!({"config": {}, "enabled": true}),
            json!({"enabled": "yes"}),
            json!({"unknown": 1}),
            json!({"check_interval_minutes": -1}),
            json!({"cooldown_minutes": 2.5}),
        ] {
            assert!(
                settings_config(&invalid, false).is_err(),
                "accepted {invalid}"
            );
        }
        for invalid in [
            json!({"owner": 1}),
            json!({"repo": " "}),
            json!({"proxy": false}),
            json!({"secret": "ignored"}),
        ] {
            assert!(
                settings_config(&invalid, true).is_err(),
                "accepted {invalid}"
            );
        }
    }

    #[test]
    fn web_contract_manual_update_force_does_not_use_the_cached_path() {
        assert_eq!(update_proxy(None).unwrap(), None);
        assert_eq!(update_proxy(Some("proxy=%20%20")).unwrap(), None);
        assert_eq!(
            update_proxy(Some(
                "proxy=http%3A%2F%2Fuser%3Apass%2Bword%40127.0.0.1%3A7890&force=1"
            ))
            .unwrap(),
            Some("http://user:pass+word@127.0.0.1:7890".to_string())
        );
        assert!(update_force(Some("force=1")));
        assert!(update_force(Some("unused=1&force=true")));
        for query in [
            None,
            Some("force=0"),
            Some("force=false"),
            Some("force=anything"),
        ] {
            assert!(!update_force(query));
        }
    }

    #[test]
    fn web_contract_proxy_edition_preserves_missing_null_and_string_upstream_patch() {
        for (patch, expected) in [
            (None, None),
            (Some(Value::Null), Some(None)),
            (
                Some(json!("http://127.0.0.1:7890")),
                Some(Some("http://127.0.0.1:7890".to_string())),
            ),
        ] {
            let mut body = json!({"edition": "international", "endpoint": {"enabled": true, "listen": "127.0.0.1:18000"}});
            if let Some(patch) = patch {
                body["upstream_proxy"] = patch;
            }
            let (target, endpoint, upstream) = proxy_edition_request(&body).unwrap();
            assert_eq!(target, edition::Edition::International);
            assert!(endpoint.enabled);
            assert_eq!(endpoint.listen, "127.0.0.1:18000");
            assert_eq!(upstream, expected);
        }
        for invalid in [
            json!({"edition": "unknown", "endpoint": {}}),
            json!({"edition": "domestic"}),
            json!({"edition": "domestic", "endpoint": {"enabled": "yes"}}),
            json!({"edition": "domestic", "endpoint": {}, "upstream_proxy": " "}),
            json!({"edition": "domestic", "endpoint": {}, "upstream_proxy": false}),
        ] {
            assert!(
                proxy_edition_request(&invalid).is_err(),
                "accepted {invalid}"
            );
        }
    }

    #[tokio::test]
    async fn web_contract_proxy_save_reports_only_applied_editions_and_failures_are_not_success() {
        let response =
            proxy_save_response(Ok(vec![(edition::Edition::International, Ok(()))]), || true);
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(body["running"], true);
        let endpoints = body["endpoints"]
            .as_array()
            .expect("return endpoint outcomes");
        assert_eq!(endpoints.len(), 1);
        assert_eq!(endpoints[0]["edition"], "international");
        assert_eq!(endpoints[0]["ok"], true);

        let failed = proxy_save_response(
            Err("synthetic validation/persistence failure".into()),
            || panic!("do not inspect live state on a rejected save"),
        );
        assert!(!failed.status().is_success());
        let apply_failed = proxy_save_response(
            Ok(vec![(
                edition::Edition::Domestic,
                Err("synthetic apply failure".into()),
            )]),
            || false,
        );
        let bytes = axum::body::to_bytes(apply_failed.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["endpoints"][0]["ok"], false);
        assert_eq!(body["endpoints"][0]["error"], "synthetic apply failure");
    }

    #[test]
    fn web_checkin_status_keeps_account_identity() {
        let item = checkin_status_item(
            &json!({"id": "account-1", "email": "user@example.com"}),
            json!({"ok": true, "todayCheckedIn": true}),
        );

        assert_eq!(item["accountId"], "account-1");
        assert_eq!(item["email"], "user@example.com");
        assert_eq!(item["todayCheckedIn"], true);
    }

    #[test]
    fn web_checkin_status_preserves_failure_state() {
        let item = checkin_status_item(
            &json!({"id": "account-2"}),
            json!({"ok": false, "todayCheckedIn": false, "error": "status failed"}),
        );

        assert_eq!(item["accountId"], "account-2");
        assert_eq!(item["ok"], false);
        assert_eq!(item["error"], "status failed");
    }
}
