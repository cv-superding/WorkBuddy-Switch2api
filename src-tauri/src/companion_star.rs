use serde::{Deserialize, Serialize};
use std::{
    process::Stdio,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::Manager;
use tauri_plugin_opener::OpenerExt;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::{process::Command, time::timeout};
use wb_switch_core::modules::update::{GITHUB_OWNER, GITHUB_REPO};

pub(crate) const STAR_TTL: Duration = Duration::from_secs(15 * 24 * 60 * 60);
static STAR_CHECK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Deserialize, Serialize)]
struct StarVerification {
    repository: String,
    verified_at: u64,
}

fn cache_path() -> std::path::PathBuf {
    wb_switch_core::modules::config::store_dir().join("github-star-verification.json")
}

fn valid_verification(cache: &StarVerification, now: SystemTime) -> Option<SystemTime> {
    if cache.repository != format!("{GITHUB_OWNER}/{GITHUB_REPO}") {
        return None;
    }
    let verified = UNIX_EPOCH.checked_add(Duration::from_secs(cache.verified_at))?;
    now.duration_since(verified)
        .ok()
        .filter(|age| *age < STAR_TTL)
        .map(|_| verified)
}

pub(crate) fn verified_at() -> Option<SystemTime> {
    let cache: StarVerification =
        serde_json::from_slice(&std::fs::read(cache_path()).ok()?).ok()?;
    valid_verification(&cache, SystemTime::now())
}

pub(crate) fn expires_at() -> Option<SystemTime> {
    verified_at()?.checked_add(STAR_TTL)
}

#[tauri::command]
pub fn companion_star_expires_at(window: tauri::WebviewWindow) -> Option<u64> {
    if window.label() != "main" {
        return None;
    }
    let millis = expires_at()?.duration_since(UNIX_EPOCH).ok()?.as_millis();
    u64::try_from(millis).ok()
}

fn remember_star(status: StarStatus) {
    if status == StarStatus::Starred {
        if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
            let cache = StarVerification {
                repository: format!("{GITHUB_OWNER}/{GITHUB_REPO}"),
                verified_at: now.as_secs(),
            };
            if let Ok(text) = serde_json::to_string(&cache) {
                let _ = wb_switch_core::modules::config::atomic_write(&cache_path(), &text);
            }
        }
    } else if matches!(status, StarStatus::Unstarred | StarStatus::LoginRequired) {
        let _ = std::fs::remove_file(cache_path());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StarStatus {
    Starred,
    Unstarred,
    MissingCli,
    LoginRequired,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GithubLoginPhase {
    Starting,
    Authorizing,
    Complete,
    Failed,
    MissingCli,
    Expired,
    Cancelled,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubBrowserLogin {
    id: String,
    phase: GithubLoginPhase,
    user_code: Option<String>,
    browser_opened: bool,
}

impl GithubBrowserLogin {
    fn pending(&self) -> bool {
        matches!(
            self.phase,
            GithubLoginPhase::Starting | GithubLoginPhase::Authorizing
        )
    }
}

struct LoginSession {
    snapshot: GithubBrowserLogin,
    task: tokio::task::AbortHandle,
}
static LOGIN: OnceLock<Mutex<Option<LoginSession>>> = OnceLock::new();
static LOGIN_SEQUENCE: AtomicU64 = AtomicU64::new(0);
fn login_state() -> &'static Mutex<Option<LoginSession>> {
    LOGIN.get_or_init(|| Mutex::new(None))
}

fn update_login(id: &str, update: impl FnOnce(&mut GithubBrowserLogin)) {
    if let Ok(mut state) = login_state().lock() {
        if let Some(session) = state
            .as_mut()
            .filter(|s| s.snapshot.id == id && s.snapshot.pending())
        {
            update(&mut session.snapshot);
        }
    }
}

// Only expose the short, public device code. Never forward CLI output or access tokens.
fn device_code(line: &str) -> Option<String> {
    if !line.contains("code:") {
        return None;
    }
    line.split_ascii_whitespace()
        .find(|word| {
            let bytes = word.as_bytes();
            bytes.len() == 9
                && bytes[4] == b'-'
                && bytes
                    .iter()
                    .enumerate()
                    .all(|(i, c)| i == 4 || c.is_ascii_uppercase() || c.is_ascii_digit())
        })
        .map(str::to_owned)
}

async fn browser_login(window: tauri::WebviewWindow, id: &str) -> GithubLoginPhase {
    let mut cmd = Command::new(github_cli());
    cmd.args([
        "auth",
        "login",
        "--hostname",
        "github.com",
        "--git-protocol",
        "https",
        "--web",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .kill_on_drop(true)
    .env("GH_NO_UPDATE_NOTIFIER", "1")
    .env("NO_COLOR", "1")
    .env_remove("GH_TOKEN")
    .env_remove("GITHUB_TOKEN")
    .env_remove("GH_PROMPT_DISABLED")
    .env_remove("GH_BROWSER")
    .env_remove("BROWSER");
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
        if let Some(proxy) = windows_proxy() {
            cmd.env("HTTPS_PROXY", proxy);
        }
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return GithubLoginPhase::MissingCli
        }
        Err(_) => return GithubLoginPhase::Failed,
    };
    let Some(stderr) = child.stderr.take() else {
        return GithubLoginPhase::Failed;
    };
    let mut lines = BufReader::new(stderr.take(64 * 1024)).lines();
    let mut opened = false;
    while let Ok(Some(line)) = lines.next_line().await {
        if !opened {
            if let Some(code) = device_code(&line) {
                opened = true;
                let browser_opened = window
                    .app_handle()
                    .opener()
                    .open_url("https://github.com/login/device", None::<&str>)
                    .is_ok();
                update_login(id, |state| {
                    state.phase = GithubLoginPhase::Authorizing;
                    state.user_code = Some(code);
                    state.browser_opened = browser_opened;
                });
            }
        }
    }
    drop(lines);
    match child.wait().await {
        Ok(status) if status.success() => GithubLoginPhase::Complete,
        _ => GithubLoginPhase::Failed,
    }
}

fn allow_login(window: &tauri::WebviewWindow) -> Result<(), String> {
    if !cfg!(desktop) || crate::is_screenshot_demo() || window.label() != "main" {
        return Err("GitHub browser login is only available in the main desktop window".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn start_companion_github_login(
    window: tauri::WebviewWindow,
) -> Result<GithubBrowserLogin, String> {
    allow_login(&window)?;
    let mut state = login_state()
        .lock()
        .map_err(|_| "GitHub login is unavailable".to_string())?;
    if let Some(session) = state.as_ref().filter(|s| s.snapshot.pending()) {
        return Ok(session.snapshot.clone());
    }
    let snapshot = GithubBrowserLogin {
        id: LOGIN_SEQUENCE.fetch_add(1, Ordering::Relaxed).to_string(),
        phase: GithubLoginPhase::Starting,
        user_code: None,
        browser_opened: false,
    };
    let id = snapshot.id.clone();
    let task = tokio::spawn(async move {
        let phase = timeout(Duration::from_secs(600), browser_login(window, &id))
            .await
            .unwrap_or(GithubLoginPhase::Expired);
        update_login(&id, |state| {
            state.phase = phase;
            state.user_code = None;
        });
    });
    *state = Some(LoginSession {
        snapshot: snapshot.clone(),
        task: task.abort_handle(),
    });
    Ok(snapshot)
}

#[tauri::command]
pub async fn get_companion_github_login(
    window: tauri::WebviewWindow,
    id: String,
) -> Result<GithubBrowserLogin, String> {
    allow_login(&window)?;
    let state = login_state()
        .lock()
        .map_err(|_| "GitHub login is unavailable".to_string())?;
    state
        .as_ref()
        .filter(|s| s.snapshot.id == id)
        .map(|s| s.snapshot.clone())
        .ok_or_else(|| "GitHub login session expired".into())
}

#[tauri::command]
pub async fn cancel_companion_github_login(
    window: tauri::WebviewWindow,
    id: String,
) -> Result<(), String> {
    allow_login(&window)?;
    if let Ok(mut state) = login_state().lock() {
        if let Some(session) = state
            .as_mut()
            .filter(|s| s.snapshot.id == id && s.snapshot.pending())
        {
            session.task.abort();
            session.snapshot.phase = GithubLoginPhase::Cancelled;
            session.snapshot.user_code = None;
        }
    }
    Ok(())
}

fn parse_star(output: &[u8]) -> StarStatus {
    let Ok(response) = serde_json::from_slice::<serde_json::Value>(output) else {
        return StarStatus::Unavailable;
    };
    if response.get("errors").is_some() {
        return StarStatus::Unavailable;
    }
    match response["data"]["repository"]["viewerHasStarred"].as_bool() {
        Some(true) => StarStatus::Starred,
        Some(false) => StarStatus::Unstarred,
        None => StarStatus::Unavailable,
    }
}

// GUI applications on macOS often inherit a PATH without Homebrew.
pub(crate) fn github_cli() -> &'static str {
    #[cfg(target_os = "macos")]
    for path in ["/opt/homebrew/bin/gh", "/usr/local/bin/gh"] {
        if std::path::Path::new(path).is_file() {
            return path;
        }
    }
    "gh"
}

// gh reads proxy environment variables, but a Windows GUI launch often supplies none.
#[cfg(windows)]
fn windows_proxy() -> Option<String> {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    if std::env::var_os("HTTPS_PROXY").is_some() {
        return None;
    }
    let settings = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings")
        .ok()?;
    if settings.get_value::<u32, _>("ProxyEnable").ok()? != 1 {
        return None;
    }
    let value: String = settings.get_value("ProxyServer").ok()?;
    let server = if value.contains('=') {
        value
            .split(';')
            .find_map(|part| part.trim().strip_prefix("https="))?
    } else {
        value.trim()
    };
    if server.is_empty() {
        None
    } else if server.contains("://") {
        Some(server.to_owned())
    } else {
        Some(format!("http://{server}"))
    }
}

/// Query the active github.com account without exposing CLI credentials or raw output to the webview.
#[tauri::command]
pub async fn check_companion_star(window: tauri::WebviewWindow, force: Option<bool>) -> StarStatus {
    if !cfg!(desktop) || crate::is_screenshot_demo() || window.label() != "main" {
        return StarStatus::Unavailable;
    }
    #[cfg(desktop)]
    let check = crate::desktop_pet::begin_check().await;
    let status = crate::free_tokens::star_status(force.unwrap_or(false)).await;
    #[cfg(desktop)]
    if !crate::desktop_pet::finish_check(window, check, status == StarStatus::Starred).await {
        return StarStatus::Unavailable;
    }
    status
}

pub(crate) async fn query_star() -> StarStatus {
    check_star(false).await
}

pub(crate) async fn has_access() -> bool {
    verified_at().is_some()
        && crate::free_tokens::star_status(false).await == StarStatus::Starred
}

pub(crate) async fn check_star(force: bool) -> StarStatus {
    let _guard = STAR_CHECK.lock().await;
    if !force && verified_at().is_some() {
        return StarStatus::Starred;
    }
    let status = query_github_star().await;
    remember_star(status);
    status
}

async fn query_github_star() -> StarStatus {
    let query = format!(
        r#"query=query {{ repository(owner:"{GITHUB_OWNER}", name:"{GITHUB_REPO}") {{ viewerHasStarred }} }}"#
    );
    let mut cmd = Command::new(github_cli());
    cmd.args(["api", "graphql", "--hostname", "github.com", "-f", &query])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN");
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Some(proxy) = windows_proxy() {
            cmd.env("HTTPS_PROXY", proxy);
        }
    }

    match timeout(Duration::from_secs(15), cmd.output()).await {
        Ok(Ok(result)) if result.status.success() => parse_star(&result.stdout),
        Ok(Ok(result)) if result.status.code() == Some(4) => StarStatus::LoginRequired,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => StarStatus::MissingCli,
        _ => StarStatus::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_verification_is_valid_for_exactly_fifteen_days() {
        let cache = StarVerification {
            repository: format!("{GITHUB_OWNER}/{GITHUB_REPO}"),
            verified_at: 1_800_000_000,
        };
        let at = UNIX_EPOCH + Duration::from_secs(cache.verified_at);
        assert_eq!(valid_verification(&cache, at), Some(at));
        assert_eq!(
            valid_verification(&cache, at + STAR_TTL - Duration::from_secs(1)),
            Some(at)
        );
        assert_eq!(valid_verification(&cache, at + STAR_TTL), None);
        assert_eq!(
            valid_verification(&cache, at - Duration::from_secs(1)),
            None
        );
        let other = StarVerification {
            repository: "another/project".into(),
            ..cache
        };
        assert_eq!(valid_verification(&other, at), None);
    }

    #[test]
    fn only_extracts_the_public_github_device_code() {
        assert_eq!(
            device_code("! First copy your one-time code: ABCD-1234"),
            Some("ABCD-1234".into())
        );
        for line in [
            "ABCD-1234",
            "token: ghp_private",
            "code: ABCD-12345",
            "code: abcd-1234",
            "code: ABCD-1234-secret",
        ] {
            assert_eq!(device_code(line), None);
        }
    }

    #[test]
    fn only_an_explicit_boolean_from_github_is_authoritative() {
        for (value, expected) in [(true, StarStatus::Starred), (false, StarStatus::Unstarred)] {
            let json = serde_json::json!({"data":{"repository":{"viewerHasStarred":value}}});
            assert_eq!(parse_star(json.to_string().as_bytes()), expected);
        }
        for raw in [
            "",
            r#"{"data":{"repository":null}}"#,
            r#"{"data":{"repository":{"viewerHasStarred":"true"}}}"#,
            r#"{"errors":[{}],"data":{"repository":{"viewerHasStarred":true}}}"#,
        ] {
            assert_eq!(parse_star(raw.as_bytes()), StarStatus::Unavailable);
        }
    }
}
