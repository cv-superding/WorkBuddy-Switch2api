use serde::Serialize;
use std::{process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};
use wb_switch_core::modules::update::{GITHUB_OWNER, GITHUB_REPO};

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StarStatus {
    Starred,
    Unstarred,
    MissingCli,
    LoginRequired,
    Unavailable,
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
pub async fn check_companion_star(window: tauri::WebviewWindow) -> StarStatus {
    if !cfg!(desktop) || crate::is_screenshot_demo() || window.label() != "main" {
        return StarStatus::Unavailable;
    }
    #[cfg(desktop)]
    let check = crate::desktop_pet::begin_check().await;
    let status = query_star().await;
    #[cfg(desktop)]
    if !crate::desktop_pet::finish_check(window, check, status == StarStatus::Starred).await {
        return StarStatus::Unavailable;
    }
    status
}

async fn query_star() -> StarStatus {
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
