//! On-demand read-only checks. Never open an account file or database.
use serde::Serialize;
use std::{fs, io::ErrorKind, path::Path, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};
use wb_switch_core::modules::{config, edition::Edition};

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Probe {
    Found,
    Missing,
    Empty,
    Inaccessible,
    Unknown,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Environment {
    os: &'static str,
    os_version: Option<String>,
    version: &'static str,
    store: Probe,
    domestic_db: Probe,
    international_db: Probe,
    github_cli: Probe,
}

fn storage_probe(path: &Path, directory: bool) -> Probe {
    match fs::metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Probe::Missing,
        Err(_) => Probe::Inaccessible,
        Ok(meta) if directory && meta.is_dir() && fs::read_dir(path).is_ok() => Probe::Found,
        Ok(meta) if !directory && meta.is_file() => {
            if meta.len() > 0 {
                Probe::Found
            } else {
                Probe::Empty
            }
        }
        _ => Probe::Inaccessible,
    }
}

#[cfg(windows)]
fn os_version() -> Option<String> {
    use winreg::{enums::HKEY_LOCAL_MACHINE, RegKey};
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .ok()?;
    let build: String = key.get_value("CurrentBuildNumber").ok()?;
    Some(build.parse::<u32>().ok()?.to_string())
}

#[cfg(not(windows))]
fn os_version() -> Option<String> {
    #[cfg(target_os = "macos")]
    let release = {
        let output = std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8(output.stdout).ok()?
    };
    #[cfg(not(target_os = "macos"))]
    let release = fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    // Kernel suffixes can include machine-specific build names.
    let version = release.trim().split('-').next()?;
    version
        .split('.')
        .all(|part| part.parse::<u32>().is_ok())
        .then(|| version.to_owned())
}

async fn github_cli() -> Probe {
    let mut cmd = Command::new(crate::companion_star::github_cli());
    cmd.arg("--version")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    match timeout(Duration::from_secs(3), cmd.status()).await {
        Ok(Ok(status)) if status.success() => Probe::Found,
        Ok(Err(error)) if error.kind() == ErrorKind::NotFound => Probe::Missing,
        _ => Probe::Unknown,
    }
}

#[tauri::command]
pub async fn get_environment_diagnostics(window: tauri::WebviewWindow) -> Option<Environment> {
    if !cfg!(desktop) || window.label() != "main" || crate::is_screenshot_demo() {
        return None;
    }
    let native = tauri::async_runtime::spawn_blocking(|| Environment {
        os: std::env::consts::OS,
        os_version: os_version(),
        version: env!("CARGO_PKG_VERSION"),
        store: storage_probe(&config::store_dir(), true),
        domestic_db: storage_probe(&Edition::Domestic.db_path(), false),
        international_db: storage_probe(&Edition::International.db_path(), false),
        github_cli: Probe::Unknown,
    });
    let cli = github_cli().await;
    let mut result = native.await.ok()?;
    result.github_cli = cli;
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_checks_never_create_missing_files_or_change_existing_files() {
        let dir = std::env::temp_dir().join(format!("diagnostics-{}", uuid::Uuid::new_v4()));
        assert_eq!(storage_probe(&dir, true), Probe::Missing);
        fs::create_dir(&dir).unwrap();
        assert_eq!(storage_probe(&dir, true), Probe::Found);
        assert_eq!(storage_probe(&dir, false), Probe::Inaccessible);
        let file = dir.join("mock.db");
        assert_eq!(storage_probe(&file, false), Probe::Missing);
        assert!(!file.exists());
        fs::write(&file, []).unwrap();
        assert_eq!(storage_probe(&file, false), Probe::Empty);
        fs::write(&file, b"fixture").unwrap();
        assert_eq!(storage_probe(&file, false), Probe::Found);
        assert_eq!(storage_probe(&file, true), Probe::Inaccessible);
        assert_eq!(fs::read(&file).unwrap(), b"fixture");
        fs::remove_file(file).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
