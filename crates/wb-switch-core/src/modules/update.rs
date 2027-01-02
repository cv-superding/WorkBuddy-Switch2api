//! 自动更新：检查公开 GitHub Releases 版本 + 更新源配置。
//!
//! 对照 server.py `load_github_config` / `save_github_config` /
//! `compare_versions` / `update_check`。下载安装走 tauri-plugin-updater（整包更新）。
//!
//! 版本号检查优先使用非 API 端点，避免 60 次/小时/IP 限流。
//! 1. 主端点：release 资产的 updater manifest（下载不计 API 配额）；
//! 2. 兜底端点：`/releases/latest` 的 302 `Location` 头解析 tag；
//! 3. 成功结果缓存 30 分钟，手动检查绕过缓存。
//! manifest 与发布页重定向并发检查，下载域名不可达时不会阻塞兜底。
//! manifest 缺少说明时，独立限时请求公开 Release API 补取正文。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use crate::modules::config::{
    atomic_write, http_request_raw, http_request_with_proxy, now_secs, store_dir,
};

/// 应用当前版本（来自 Cargo.toml package.version）。
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_OWNER: &str = "cv-superding";
pub const GITHUB_REPO: &str = "WorkBuddy-Switch2api";

const CACHE_TTL_SECS: i64 = 30 * 60;
const UPDATE_CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const UPDATE_SOURCE_TIMEOUT: Duration = Duration::from_secs(8);
const RELEASE_NOTES_TIMEOUT: Duration = Duration::from_secs(3);

/// 进程级内存缓存，只缓存 ok=true 的结果；失败不写缓存。
#[derive(Clone, Debug, PartialEq, Eq)]
struct CheckCacheKey {
    owner: String,
    repo: String,
    proxy: Option<String>,
}

impl CheckCacheKey {
    fn new(owner: &str, repo: &str, proxy: Option<&str>) -> Self {
        Self {
            owner: owner.to_string(),
            repo: repo.to_string(),
            proxy: proxy.map(str::to_string),
        }
    }
}

struct CachedCheck {
    key: CheckCacheKey,
    checked_at: i64,
    value: Value,
}

static CACHE: Mutex<Option<CachedCheck>> = Mutex::new(None);

fn cached_check(
    cache: Option<&CachedCheck>,
    key: &CheckCacheKey,
    force: bool,
    now: i64,
) -> Option<Value> {
    let entry = cache?;
    if force || entry.key != *key || !(0..CACHE_TTL_SECS).contains(&(now - entry.checked_at)) {
        return None;
    }
    Some(entry.value.clone())
}

fn cache_success(cache: &mut Option<CachedCheck>, key: CheckCacheKey, value: &Value, now: i64) {
    if value.get("ok").and_then(Value::as_bool) == Some(true) {
        *cache = Some(CachedCheck {
            key,
            checked_at: now,
            value: value.clone(),
        });
    }
}

pub fn github_config_file() -> PathBuf {
    store_dir().join("github_config.json")
}

/// 读取更新源配置（兼容旧配置文件，但永不返回 token）。
pub fn load_github_config() -> Value {
    let f = github_config_file();
    let cfg = std::fs::read_to_string(&f)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    let (normalized, should_normalize) = normalize_github_config(&cfg);
    if should_normalize {
        let _ = atomic_write(
            &f,
            &serde_json::to_string_pretty(&normalized).unwrap_or_default(),
        );
    }
    normalized
}

fn normalize_github_config(cfg: &Value) -> (Value, bool) {
    let mut owner = GITHUB_OWNER.to_string();
    let mut repo = GITHUB_REPO.to_string();
    let mut proxy = String::new();
    let mut should_normalize = cfg.get("token").is_some();
    if let Some(value) = cfg.get("owner").and_then(Value::as_str) {
        if !value.trim().is_empty() {
            owner = value.trim().to_string();
            should_normalize |= owner != value;
        }
    }
    if let Some(value) = cfg.get("repo").and_then(Value::as_str) {
        if !value.trim().is_empty() {
            repo = value.trim().to_string();
            should_normalize |= repo != value;
        }
    }
    if let Some(value) = cfg.get("proxy").and_then(Value::as_str) {
        proxy = value.trim().to_string();
        should_normalize |= proxy != value;
    }
    // 旧版本截图/配置曾使用 changexbc/wb-switch；迁移到实际公开仓库。
    if owner.eq_ignore_ascii_case("changexbc")
        && (repo.eq_ignore_ascii_case("wb-switch") || repo.eq_ignore_ascii_case(GITHUB_REPO))
    {
        owner = GITHUB_OWNER.to_string();
        repo = GITHUB_REPO.to_string();
        should_normalize = true;
    }
    let normalized = json!({"owner": owner, "repo": repo, "proxy": proxy});
    (normalized, should_normalize)
}

/// 保存更新源配置；公开仓库不需要也不保存 GitHub token。
pub fn save_github_config(cfg: &Value) -> std::io::Result<()> {
    let owner = cfg
        .get("owner")
        .and_then(|v| v.as_str())
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(GITHUB_OWNER);
    let repo = cfg
        .get("repo")
        .and_then(|v| v.as_str())
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(GITHUB_REPO);
    let proxy = cfg
        .get("proxy")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let clean = json!({"owner": owner, "repo": repo, "proxy": proxy});
    std::fs::create_dir_all(store_dir())?;
    atomic_write(
        &github_config_file(),
        &serde_json::to_string_pretty(&clean).unwrap_or_default(),
    )
}

fn version_tuple(v: &str) -> Vec<i64> {
    v.trim_start_matches('v')
        .split('.')
        .filter_map(|x| x.parse::<i64>().ok())
        .collect()
}

/// 版本比较：a > b 返回 1，a < b 返回 -1，相等返回 0。
pub fn compare_versions(a: &str, b: &str) -> i64 {
    let ta = version_tuple(a);
    let tb = version_tuple(b);
    for i in 0..ta.len().max(tb.len()) {
        let x = ta.get(i).copied().unwrap_or(0);
        let y = tb.get(i).copied().unwrap_or(0);
        if x != y {
            return if x > y { 1 } else { -1 };
        }
    }
    0
}

/// updater manifest 候选 URL（按优先级）。
///
/// 1. 合并后的 `latest.json`（含各平台）；
/// 2. 当前系统的 `latest-<os>-<arch>.json`；
/// 3. 兼容旧 Windows 安装包：它们仍请求 `latest-macos-<arch>.json`。
pub fn updater_manifest_urls(owner: &str, repo: &str, os: &str, arch: &str) -> Vec<String> {
    let os_slug = match os {
        "macos" | "darwin" => "macos",
        other => other,
    };
    let mut urls = vec![format!(
        "https://github.com/{owner}/{repo}/releases/latest/download/latest.json"
    )];
    urls.push(format!(
        "https://github.com/{owner}/{repo}/releases/latest/download/latest-{os_slug}-{arch}.json"
    ));
    if os_slug != "macos" {
        urls.push(format!(
            "https://github.com/{owner}/{repo}/releases/latest/download/latest-macos-{arch}.json"
        ));
    }
    urls.dedup();
    urls
}

fn effective_update_proxy<'a>(
    requested: Option<&'a str>,
    configured: Option<&'a str>,
) -> Option<&'a str> {
    let selected = requested.or(configured)?;
    let trimmed = selected.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

async fn with_update_timeout<F, T>(
    timeout: Duration,
    future: F,
) -> Result<T, tokio::time::error::Elapsed>
where
    F: std::future::Future<Output = T>,
{
    tokio::time::timeout(timeout, future).await
}

/// 主端点：拉取 updater manifest。成功返回解析后的 JSON（含 version / pub_date），
/// 失败返回可读错误信息。
async fn fetch_manifest_version(
    owner: &str,
    repo: &str,
    proxy: Option<&str>,
) -> Result<Value, String> {
    let mut headers = HashMap::new();
    headers.insert("Accept".to_string(), "application/json".to_string());
    headers.insert("User-Agent".to_string(), "wb-switch".to_string());
    let mut last_err = "更新清单解析失败".to_string();
    for url in updater_manifest_urls(owner, repo, std::env::consts::OS, std::env::consts::ARCH) {
        let resp = match with_update_timeout(
            UPDATE_SOURCE_TIMEOUT,
            http_request_with_proxy(&url, "GET", None, Some(&headers), proxy),
        )
        .await
        {
            Ok(resp) => resp,
            Err(_) => {
                last_err = "更新清单请求超时".to_string();
                continue;
            }
        };
        let version = resp.get("version").and_then(|v| v.as_str()).unwrap_or("");
        if !version.trim().is_empty() {
            return Ok(resp);
        }
        last_err = resp
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("更新清单解析失败")
            .to_string();
    }
    Err(last_err)
}

/// 兜底端点：请求 `/releases/latest`，读 302 `Location` 头（形如
/// `.../releases/tag/v0.1.13`）解析 tag。不跟随重定向，避免拉到 HTML 页面。
/// 成功返回 tag，失败返回可读错误 + code（状态码或 -1）。
async fn fetch_latest_tag(
    owner: &str,
    repo: &str,
    proxy: Option<&str>,
) -> Result<String, (String, i64)> {
    let url = format!("https://github.com/{owner}/{repo}/releases/latest");
    let mut headers = HashMap::new();
    headers.insert("Accept".to_string(), "text/html".to_string());
    headers.insert("User-Agent".to_string(), "wb-switch".to_string());
    let (status, resp_headers, body) =
        http_request_raw(&url, "GET", None, Some(&headers), proxy, false).await;

    if status == 0 {
        let msg = if body.trim().is_empty() {
            "网络请求失败".to_string()
        } else {
            body
        };
        return Err((msg, -1));
    }
    if status == 404 {
        // 无正式 release 或仓库不存在。
        return Err(("未找到可用的发布版本".to_string(), 404));
    }
    let location = resp_headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("location"))
        .map(|(_, v)| v.clone());
    let location = match location {
        Some(location) => location,
        None => {
            return Err((
                format!("无法获取发布页跳转地址（HTTP {status}）"),
                status as i64,
            ))
        }
    };
    let tag = location.rsplit('/').next().unwrap_or("").trim().to_string();
    if tag.is_empty() || !location.contains("/releases/tag/") {
        return Err(("无法解析发布版本标签".to_string(), -1));
    }
    Ok(tag)
}

async fn fetch_manifest_info(
    owner: &str,
    repo: &str,
    proxy: Option<&str>,
    release_url: &str,
    current: &str,
) -> Result<Value, (String, i64)> {
    // 主端点：updater manifest（release 资产下载，不计 GitHub API 配额）。
    let manifest = fetch_manifest_version(owner, repo, proxy)
        .await
        .map_err(|error| (error, -1))?;
    let version = manifest
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let latest = version.strip_prefix('v').unwrap_or(version).to_string();
    let tag = format!("v{latest}");
    let release_name = manifest
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(&tag)
        .to_string();
    let published_at = manifest
        .get("pub_date")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    Ok(json!({
        "ok": true,
        "current": current,
        "latest": latest,
        "latestTag": tag,
        "hasUpdate": compare_versions(&latest, current) > 0,
        "releaseName": release_name,
        "notes": manifest.get("notes").and_then(Value::as_str).unwrap_or(""),
        "releaseUrl": release_url,
        "publishedAt": published_at,
        "checkedAt": now_secs(),
    }))
}

async fn fetch_tag_info(
    owner: &str,
    repo: &str,
    proxy: Option<&str>,
    release_url: &str,
    current: &str,
) -> Result<Value, (String, i64)> {
    // 发布页与下载域名独立访问，不必等所有 manifest 下载失败。
    let tag = fetch_latest_tag(owner, repo, proxy).await?;
    let latest = tag.strip_prefix('v').unwrap_or(&tag).to_string();
    Ok(json!({
        "ok": true,
        "current": current,
        "latest": latest,
        "latestTag": tag,
        "hasUpdate": compare_versions(&latest, current) > 0,
        "releaseName": tag,
        "notes": "",
        "releaseUrl": release_url,
        "checkedAt": now_secs(),
    }))
}

async fn fetch_update_info(
    owner: &str,
    repo: &str,
    proxy: Option<&str>,
    release_url: &str,
    current: &str,
) -> Result<Value, (String, i64)> {
    first_success(
        fetch_manifest_info(owner, repo, proxy, release_url, current),
        fetch_tag_info(owner, repo, proxy, release_url, current),
    )
    .await
}

// A failed or stalled source must not hide a successful alternate source.
// Dropping the unfinished future cancels its outstanding network request.
async fn first_success<T>(
    primary: impl std::future::Future<Output = Result<T, (String, i64)>>,
    fallback: impl std::future::Future<Output = Result<T, (String, i64)>>,
) -> Result<T, (String, i64)> {
    tokio::pin!(primary, fallback);
    tokio::select! {
        result = &mut primary => match result {
            Ok(value) => Ok(value),
            Err((primary_error, _)) => fallback.await
                .map_err(|(error, code)| (format!("{primary_error}; {error}"), code)),
        },
        result = &mut fallback => match result {
            Ok(value) => Ok(value),
            Err((fallback_error, code)) => primary.await
                .map_err(|(error, _)| (format!("{error}; {fallback_error}"), code)),
        },
    }
}

fn needs_release_notes(result: &Value) -> bool {
    result.get("ok").and_then(Value::as_bool) == Some(true)
        && result
            .get("notes")
            .and_then(Value::as_str)
            .map_or(true, |notes| notes.trim().is_empty())
}

fn apply_release_notes(result: &mut Value, release: &Value) {
    if !needs_release_notes(result) || release.get("http_status").is_some() {
        return;
    }
    if let Some(notes) = release
        .get("body")
        .and_then(Value::as_str)
        .filter(|notes| !notes.trim().is_empty())
    {
        result["notes"] = json!(notes);
    }
}

fn release_notes_api_url(owner: &str, repo: &str, tag: &str) -> reqwest::Url {
    let mut url = reqwest::Url::parse("https://api.github.com/").expect("valid GitHub API URL");
    url.path_segments_mut()
        .expect("GitHub API URL supports path segments")
        .extend(["repos", owner, repo, "releases", "tags", tag]);
    url
}

async fn supplement_release_notes(
    result: &mut Value,
    owner: &str,
    repo: &str,
    proxy: Option<&str>,
) {
    if !needs_release_notes(result) {
        return;
    }
    let Some(tag) = result.get("latestTag").and_then(Value::as_str) else {
        return;
    };
    let url = release_notes_api_url(owner, repo, tag);
    let headers = HashMap::from([
        (
            "Accept".to_string(),
            "application/vnd.github+json".to_string(),
        ),
        ("User-Agent".to_string(), "wb-switch".to_string()),
    ]);
    // 独立超时，API 限流、断网或解析失败都保留已获取的有效版本信息。
    if let Ok(release) = with_update_timeout(
        RELEASE_NOTES_TIMEOUT,
        http_request_with_proxy(url.as_str(), "GET", None, Some(&headers), proxy),
    )
    .await
    {
        apply_release_notes(result, &release);
    }
}

/// 查询最新 Release，与本地版本对比。对照 server.py `update_check`。
///
/// `force=true` 绕过缓存；未缓存的检查（manifest 候选与 302 兜底合计）最多等待 20 秒，
/// 缺少说明时额外最多等待 3 秒补取正文，补取失败不影响版本检查结果。
pub async fn update_check(proxy: Option<&str>, force: bool) -> Value {
    let cfg = load_github_config();
    let owner = cfg
        .get("owner")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let repo = cfg
        .get("repo")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let configured_proxy = cfg.get("proxy").and_then(Value::as_str);
    let proxy = effective_update_proxy(proxy, configured_proxy);
    let key = CheckCacheKey::new(&owner, &repo, proxy);
    if let Ok(cache) = CACHE.lock() {
        if let Some(cached) = cached_check(cache.as_ref(), &key, force, now_secs()) {
            return cached;
        }
    }
    let release_url = format!("https://github.com/{owner}/{repo}/releases/latest");
    let current = APP_VERSION.to_string();

    let result = with_update_timeout(
        UPDATE_CHECK_TIMEOUT,
        fetch_update_info(&owner, &repo, proxy, &release_url, &current),
    )
    .await;
    let mut value = match result {
        Ok(Ok(value)) => value,
        Ok(Err((msg, code))) => json!({
            "ok": false,
            "error": msg,
            "message": format!("{msg}（code={code}）"),
            "releaseUrl": release_url,
        }),
        Err(_) => {
            let message = format!(
                "GitHub 更新检查超过 {} 秒仍未完成；请检查网络连接和更新代理设置后重试。",
                UPDATE_CHECK_TIMEOUT.as_secs()
            );
            json!({
                "ok": false,
                "error": message,
                "message": message,
                "releaseUrl": release_url,
            })
        }
    };

    supplement_release_notes(&mut value, &owner, &repo, proxy).await;
    if let Ok(mut cache) = CACHE.lock() {
        cache_success(&mut cache, key, &value, now_secs());
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_owner_with_both_legacy_repo_names() {
        for repo in ["wb-switch", GITHUB_REPO] {
            let (cfg, changed) = normalize_github_config(&json!({
                "owner": "changexbc",
                "repo": repo,
                "proxy": " http://proxy.test:7897 ",
                "token": "legacy-token",
            }));
            assert!(changed);
            assert_eq!(cfg["owner"], GITHUB_OWNER);
            assert_eq!(cfg["repo"], GITHUB_REPO);
            assert_eq!(cfg["proxy"], "http://proxy.test:7897");
            assert!(cfg.get("token").is_none());
        }
    }

    #[test]
    fn config_migration_preserves_custom_repositories() {
        for (owner, repo) in [
            ("changexbc", "custom-updates"),
            ("custom-owner", "wb-switch"),
            ("custom-owner", GITHUB_REPO),
            (GITHUB_OWNER, GITHUB_REPO),
        ] {
            let (cfg, changed) = normalize_github_config(&json!({
                "owner": owner,
                "repo": repo,
                "proxy": "",
            }));
            assert!(!changed);
            assert_eq!(cfg["owner"], owner);
            assert_eq!(cfg["repo"], repo);
        }
    }

    #[test]
    fn update_cache_is_scoped_to_source_and_effective_proxy() {
        let key = CheckCacheKey::new(
            GITHUB_OWNER,
            GITHUB_REPO,
            effective_update_proxy(None, Some(" http://proxy.test:7897 ")),
        );
        let value = json!({"ok": true, "latest": "1.9.8"});
        let mut cache = None;
        cache_success(&mut cache, key.clone(), &value, 100);
        let same_proxy = CheckCacheKey::new(
            GITHUB_OWNER,
            GITHUB_REPO,
            effective_update_proxy(Some("http://proxy.test:7897"), None),
        );
        assert_eq!(
            cached_check(cache.as_ref(), &same_proxy, false, 101),
            Some(value)
        );
        for changed in [
            CheckCacheKey::new("custom-owner", GITHUB_REPO, key.proxy.as_deref()),
            CheckCacheKey::new(GITHUB_OWNER, "custom-updates", key.proxy.as_deref()),
            CheckCacheKey::new(
                GITHUB_OWNER,
                GITHUB_REPO,
                effective_update_proxy(None, Some("http://new-proxy.test:8080")),
            ),
            CheckCacheKey::new(
                GITHUB_OWNER,
                GITHUB_REPO,
                effective_update_proxy(Some(""), key.proxy.as_deref()),
            ),
        ] {
            assert_eq!(cached_check(cache.as_ref(), &changed, false, 101), None);
        }
    }

    #[test]
    fn update_cache_honors_force_expiry_and_does_not_cache_failures() {
        let key = CheckCacheKey::new(GITHUB_OWNER, GITHUB_REPO, None);
        let mut cache = None;
        let failure = json!({"ok": false, "error": "offline"});
        cache_success(&mut cache, key.clone(), &failure, 100);
        assert!(cache.is_none());
        let value = json!({"ok": true, "latest": "1.9.8"});
        cache_success(&mut cache, key.clone(), &value, 100);
        assert!(cached_check(cache.as_ref(), &key, false, 100 + CACHE_TTL_SECS - 1).is_some());
        assert!(cached_check(cache.as_ref(), &key, false, 100 + CACHE_TTL_SECS).is_none());
        assert!(cached_check(cache.as_ref(), &key, true, 101).is_none());
        cache_success(&mut cache, key.clone(), &failure, 101);
        assert_eq!(cached_check(cache.as_ref(), &key, false, 102), Some(value));
    }

    #[test]
    fn release_notes_fill_missing_text_and_preserve_manifest_markdown() {
        let mut value = json!({"ok": true, "notes": " \n", "latest": "1.9.8"});
        let notes = "## 更新内容\n\n- 支持查看版本说明。\n";
        apply_release_notes(&mut value, &json!({"body": notes}));
        assert_eq!(value["notes"], notes);
        apply_release_notes(&mut value, &json!({"body": "different release text"}));
        assert_eq!(value["notes"], notes);
        assert_eq!(value["latest"], "1.9.8");
    }

    #[test]
    fn release_notes_api_failures_keep_valid_version_checks() {
        let original = json!({
            "ok": true, "notes": "", "latest": "1.9.8", "hasUpdate": true,
        });
        for response in [
            json!({"http_status": 429, "body": "rate limited"}),
            json!({"code": -1, "message": "offline"}),
            json!({"body": null}),
            json!({"body": " \n"}),
        ] {
            let mut value = original.clone();
            apply_release_notes(&mut value, &response);
            assert_eq!(value, original);
        }
        let mut failed_check = json!({"ok": false});
        apply_release_notes(&mut failed_check, &json!({"body": "release notes"}));
        assert_eq!(failed_check, json!({"ok": false}));
    }

    #[test]
    fn release_notes_api_url_encodes_tag_as_one_segment() {
        assert_eq!(
            release_notes_api_url("owner", "repo", "v1.9.8/test").as_str(),
            "https://api.github.com/repos/owner/repo/releases/tags/v1.9.8%2Ftest"
        );
    }

    #[test]
    fn updater_manifest_urls_macos_skips_duplicate_fallback() {
        let urls =
            updater_manifest_urls("cv-superding", "WorkBuddy-Switch2api", "macos", "aarch64");
        assert_eq!(
            urls,
            vec![
                "https://github.com/cv-superding/WorkBuddy-Switch2api/releases/latest/download/latest.json",
                "https://github.com/cv-superding/WorkBuddy-Switch2api/releases/latest/download/latest-macos-aarch64.json",
            ]
        );
    }

    #[test]
    fn updater_manifest_urls_windows_keeps_macos_compat() {
        let urls =
            updater_manifest_urls("cv-superding", "WorkBuddy-Switch2api", "windows", "x86_64");
        assert_eq!(
            urls,
            vec![
                "https://github.com/cv-superding/WorkBuddy-Switch2api/releases/latest/download/latest.json",
                "https://github.com/cv-superding/WorkBuddy-Switch2api/releases/latest/download/latest-windows-x86_64.json",
                "https://github.com/cv-superding/WorkBuddy-Switch2api/releases/latest/download/latest-macos-x86_64.json",
            ]
        );
    }

    #[test]
    fn explicit_blank_update_proxy_disables_saved_proxy() {
        assert_eq!(
            effective_update_proxy(None, Some(" http://proxy.test:7897 ")),
            Some("http://proxy.test:7897")
        );
        assert_eq!(
            effective_update_proxy(Some(""), Some("http://proxy.test:7897")),
            None
        );
        assert_eq!(
            effective_update_proxy(
                Some(" http://new-proxy.test:8080 "),
                Some("http://proxy.test:7897")
            ),
            Some("http://new-proxy.test:8080")
        );
        assert_eq!(effective_update_proxy(None, None), None);
    }

    #[tokio::test]
    async fn stalled_manifest_does_not_block_release_redirect() {
        let result = with_update_timeout(
            Duration::from_millis(100),
            first_success(
                std::future::pending::<Result<&str, (String, i64)>>(),
                async { Ok("1.9.9") },
            ),
        )
        .await;
        assert_eq!(result, Ok(Ok("1.9.9")));
    }

    #[tokio::test]
    async fn stalled_redirect_does_not_block_manifest() {
        let result = with_update_timeout(
            Duration::from_millis(100),
            first_success(async { Ok("1.9.9") }, std::future::pending()),
        )
        .await;
        assert_eq!(result, Ok(Ok("1.9.9")));
    }

    #[tokio::test]
    async fn failed_source_still_waits_for_successful_alternative() {
        let result = first_success(
            async { Err(("asset unreachable".to_string(), -1)) },
            async {
                tokio::task::yield_now().await;
                Ok("1.9.9")
            },
        )
        .await;
        assert_eq!(result, Ok("1.9.9"));

        let result = first_success(
            async {
                tokio::task::yield_now().await;
                Ok("1.9.9")
            },
            async { Err(("redirect unreachable".to_string(), -1)) },
        )
        .await;
        assert_eq!(result, Ok("1.9.9"));
    }

    #[tokio::test]
    async fn all_sources_failed_preserves_both_errors_and_fallback_status() {
        let result = first_success::<()>(
            async { Err(("asset unreachable".to_string(), -1)) },
            async { Err(("release unavailable".to_string(), 503)) },
        )
        .await;
        assert_eq!(
            result,
            Err(("asset unreachable; release unavailable".to_string(), 503))
        );
    }

    #[tokio::test]
    async fn update_check_timeout_returns_without_waiting_for_network() {
        let result =
            with_update_timeout(Duration::from_millis(5), std::future::pending::<()>()).await;
        assert!(result.is_err());
    }

    #[test]
    fn compare_versions_orders_semver() {
        assert_eq!(compare_versions("0.1.18", "0.1.18"), 0);
        assert_eq!(compare_versions("0.1.19", "0.1.18"), 1);
        assert_eq!(compare_versions("v0.1.17", "0.1.18"), -1);
    }
}
