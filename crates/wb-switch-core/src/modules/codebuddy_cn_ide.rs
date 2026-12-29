//! CodeBuddy CN IDE（桌面客户端）账号切换。
//!
//! 复用 WorkBuddy 账号库中的 CN token（www.codebuddy.cn），写入
//! `~/Library/Application Support/CodeBuddy CN/.../state.vscdb` 的 Safe Storage
//! secret，并可选重启 CodeBuddy CN。与 CodeBuddy CLI（`~/.codebuddy`）完全独立。

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::modules::account::{self, get_str, is_envelope};
#[cfg(target_os = "macos")]
use crate::modules::config::home_dir;
use crate::modules::config::{
    atomic_write, clear_codebuddy_cn_app_cache, load_codebuddy_cn_app_cache, now_ms,
    save_codebuddy_cn_app_cache, store_dir,
};
use crate::modules::edition::{edition_of, Edition};
// 复用 process 模块带并发管道读取的正确实现；本地轮询版会在子进程输出
// 超过 64KB（如 `ps -axo pid=,args=`）时因管道写满而死锁到超时。
use crate::modules::process;
use crate::modules::process::run_cmd_timeout as run_cmd;
use crate::modules::vscode_cn_inject::{
    codebuddy_cn_data_dir, codebuddy_cn_state_db_path, inject_codebuddy_cn_secret,
    read_codebuddy_cn_secret,
};

const STATE_FILE: &str = "codebuddy_cn_ide.json";
#[cfg(target_os = "macos")]
const MACOS_BUNDLE_ID: &str = "com.tencent.codebuddycn";
/// macOS bundle 名称。5.1.0 起官方把 App 改名为 `WorkBuddy Code CN.app`，
/// bundle id 仍是 `com.tencent.codebuddycn`；旧名称保留兜底。
#[cfg(target_os = "macos")]
const MACOS_APP_NAMES: [&str; 2] = ["WorkBuddy Code CN.app", "CodeBuddy CN.app"];

/// Windows 安装名与进程名已变更，用户数据仍使用原来的 CodeBuddy CN 目录。
const WINDOWS_CN_APP_NAMES: [&str; 2] = ["WorkBuddy Code CN", "CodeBuddy CN"];
const WINDOWS_CN_EXE_NAMES: [&str; 3] = [
    "WorkBuddy Code CN.exe",
    "CodeBuddy CN.exe",
    "CodeBuddy.exe",
];

fn state_path() -> PathBuf {
    store_dir().join(STATE_FILE)
}

fn load_state() -> Value {
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({}))
}

fn save_state(state: &Value) -> Result<(), String> {
    let path = state_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let content = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    atomic_write(&path, &content).map_err(|e| e.to_string())
}

fn set_active_account_id(account_id: &str) -> Result<(), String> {
    let mut state = load_state();
    if let Some(obj) = state.as_object_mut() {
        obj.insert("activeAccountId".to_string(), json!(account_id));
        obj.insert("updatedAt".to_string(), json!(now_ms()));
    }
    save_state(&state)
}

fn active_account_id_from_state() -> Option<String> {
    load_state()
        .get("activeAccountId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 构造注入到 CN IDE 的会话 JSON（与 CN 客户端登录态写入结构一致）。
pub fn build_session_json(acc: &Value) -> String {
    let uid = get_str(acc, "uid").unwrap_or_default();
    let nickname = get_str(acc, "nickname").unwrap_or_default();
    let enterprise_id = get_str(acc, "enterpriseId")
        .or_else(|| get_str(acc, "enterprise_id"))
        .unwrap_or_default();
    let enterprise_name = get_str(acc, "enterpriseName")
        .or_else(|| get_str(acc, "enterprise_name"))
        .unwrap_or_default();
    let domain = get_str(acc, "domain").unwrap_or_default();
    let refresh_token = get_str(acc, "refresh_token").unwrap_or_default();
    let access_token = get_str(acc, "access_token").unwrap_or_default();
    let token_type = get_str(acc, "token_type").unwrap_or_else(|| "Bearer".to_string());
    let expires_at = acc.get("expiresAt").and_then(|v| v.as_i64()).unwrap_or(0);

    json!({
        "id": "Tencent-Cloud.genie-ide-cn",
        "token": access_token,
        "refreshToken": refresh_token,
        "expiresAt": expires_at,
        "domain": domain,
        "accessToken": format!("{uid}+{access_token}"),
        "converted": true,
        "account": {
            "id": uid,
            "uid": uid,
            "label": nickname,
            "nickname": nickname,
            "enterpriseId": enterprise_id,
            "enterpriseName": enterprise_name,
            "pluginEnabled": true,
            "lastLogin": true,
        },
        "auth": {
            "accessToken": access_token,
            "refreshToken": refresh_token,
            "tokenType": token_type,
            "domain": domain,
            "expiresAt": expires_at,
            "expiresIn": expires_at,
            "refreshExpiresIn": 0,
            "refreshExpiresAt": 0,
            "lastRefreshTime": now_ms(),
        }
    })
    .to_string()
}

fn parse_token_from_secret(secret: &str) -> Option<(Option<String>, String)> {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        let token = value
            .get("token")
            .or_else(|| value.get("access_token"))
            .or_else(|| value.get("accessToken"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                value
                    .get("auth")
                    .and_then(|a| a.get("accessToken").or_else(|| a.get("access_token")))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })?;
        let uid = value
            .get("uid")
            .or_else(|| value.pointer("/account/uid"))
            .or_else(|| value.pointer("/account/id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        // accessToken 可能是 `uid+token`
        if let Some((prefix, suffix)) = token.split_once('+') {
            let suffix = suffix.trim();
            if !suffix.is_empty() {
                let uid = uid.or_else(|| {
                    let p = prefix.trim();
                    if p.is_empty() {
                        None
                    } else {
                        Some(p.to_string())
                    }
                });
                return Some((uid, suffix.to_string()));
            }
        }
        return Some((uid, token));
    }
    if let Some((prefix, suffix)) = trimmed.split_once('+') {
        let suffix = suffix.trim();
        if !suffix.is_empty() {
            let uid = {
                let p = prefix.trim();
                if p.is_empty() {
                    None
                } else {
                    Some(p.to_string())
                }
            };
            return Some((uid, suffix.to_string()));
        }
    }
    Some((None, trimmed.to_string()))
}

fn match_account_for_token(uid: Option<&str>, token: &str) -> Option<Value> {
    match_account_for_token_in(&account::load_accounts(), uid, token)
}

fn match_account_for_token_in(accounts: &[Value], uid: Option<&str>, token: &str) -> Option<Value> {
    let mut domestic_accounts = accounts
        .iter()
        .filter(|account| edition_of(account) == Edition::Domestic);
    if let Some(uid) = uid.filter(|uid| !uid.is_empty()) {
        if let Some(account) = domestic_accounts.clone().find(|account| {
            get_str(account, "uid").as_deref() == Some(uid)
                && get_str(account, "access_token").as_deref() == Some(token)
        }) {
            return Some(account.clone());
        }
        if let Some(account) = domestic_accounts
            .clone()
            .find(|account| get_str(account, "uid").as_deref() == Some(uid))
        {
            return Some(account.clone());
        }
    }
    domestic_accounts
        .find(|account| get_str(account, "access_token").as_deref() == Some(token))
        .cloned()
}

fn validate_cn_ide_account_edition(account: &Value) -> Result<(), String> {
    if edition_of(account) != Edition::Domestic {
        return Err("CodeBuddy CN IDE 仅支持国内版账号".to_string());
    }
    Ok(())
}

fn windows_image_stem(name: &str) -> &str {
    let file = name.rsplit(['\\', '/']).next().unwrap_or(name).trim();
    // 与 process::image_stem 相同：按字节比较，避免非 ASCII 文本在 `len - 4` 处切进字符内部 panic。
    let bytes = file.as_bytes();
    if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe") {
        file[..file.len() - 4].trim()
    } else {
        file
    }
}

/// 精确匹配新旧国内版映像名（忽略 .exe / 路径 / 大小写）。
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn is_codebuddy_cn_image_name(name: &str) -> bool {
    let stem = windows_image_stem(name);
    WINDOWS_CN_APP_NAMES
        .iter()
        .any(|app| stem.eq_ignore_ascii_case(app))
}

fn is_plain_codebuddy_image_name(name: &str) -> bool {
    windows_image_stem(name).eq_ignore_ascii_case("CodeBuddy")
}

/// 只有独立的国内版安装目录分量才能为通用文件名提供版本依据。
fn path_contains_codebuddy_cn_dir(path: &str) -> bool {
    path.split(['\\', '/']).any(|part| {
        WINDOWS_CN_APP_NAMES
            .iter()
            .any(|app| part.eq_ignore_ascii_case(app))
    })
}

/// 两代国内版主程序，或位于国内版安装目录下的通用 CodeBuddy.exe。
/// 国际版 `%LOCALAPPDATA%\Programs\CodeBuddy\CodeBuddy.exe` 不算。
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn is_codebuddy_cn_windows_exe(path: &str) -> bool {
    if is_codebuddy_cn_image_name(path) {
        return true;
    }
    is_plain_codebuddy_image_name(path) && path_contains_codebuddy_cn_dir(path)
}

fn persist_cn_app_cache(path: &Path) {
    if load_codebuddy_cn_app_cache().as_deref() == Some(path) {
        return;
    }
    let _ = save_codebuddy_cn_app_cache(path);
}

#[cfg(target_os = "macos")]
fn macos_cn_app_candidates(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for name in MACOS_APP_NAMES {
        out.push(PathBuf::from("/Applications").join(name));
        out.push(home.join("Applications").join(name));
    }
    out
}

#[cfg(target_os = "macos")]
fn macos_cn_main_patterns(resolved_app: Option<&Path>) -> Vec<String> {
    match resolved_app {
        Some(app) => vec![format!("{}/Contents/MacOS", app.display())],
        None => MACOS_APP_NAMES
            .iter()
            .map(|name| format!("{name}/Contents/MacOS"))
            .collect(),
    }
}

#[cfg(target_os = "macos")]
fn macos_cn_bundle_patterns(resolved_app: Option<&Path>) -> Vec<String> {
    match resolved_app {
        Some(app) => vec![app.display().to_string()],
        None => MACOS_APP_NAMES
            .iter()
            .map(|name| name.to_string())
            .collect(),
    }
}

#[cfg(target_os = "macos")]
fn macos_cn_running_app_path() -> Option<PathBuf> {
    let patterns = macos_cn_main_patterns(None);
    for (_pid, args) in process::macos_rows_by_patterns(&patterns) {
        if let Some(p) = process::extract_app_bundle_from_args(&args) {
            if process::is_app_bundle(&p) {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn macos_cn_mdfind_app_path() -> Option<PathBuf> {
    let query = format!("kMDItemCFBundleIdentifier == '{MACOS_BUNDLE_ID}'c");
    let out = run_cmd("mdfind", &[query.as_str()], 5)?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn macos_cn_app_path_resolved() -> Option<PathBuf> {
    if let Some(p) = macos_cn_running_app_path() {
        persist_cn_app_cache(&p);
        return Some(p);
    }
    if let Some(cached) = load_codebuddy_cn_app_cache() {
        if process::is_app_bundle(&cached) {
            return Some(cached);
        }
        clear_codebuddy_cn_app_cache();
    }
    for p in macos_cn_app_candidates(&home_dir()) {
        if process::is_app_bundle(&p) {
            persist_cn_app_cache(&p);
            return Some(p);
        }
    }
    if let Some(p) = macos_cn_mdfind_app_path() {
        if process::is_app_bundle(&p) {
            persist_cn_app_cache(&p);
            return Some(p);
        }
    }
    None
}

#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn windows_cn_fallback_exe_candidates(
    local_appdata: Option<&str>,
    program_files: Option<&str>,
    program_files_x86: Option<&str>,
    username: Option<&str>,
    drives: &[char],
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |p: PathBuf| {
        if !out.iter().any(|e| e == &p) {
            out.push(p);
        }
    };
    let mut push_install = |base: PathBuf| {
        for folder in WINDOWS_CN_APP_NAMES {
            for exe in WINDOWS_CN_EXE_NAMES {
                push(base.join(folder).join(exe));
            }
        }
    };
    if let Some(local) = local_appdata.map(str::trim).filter(|s| !s.is_empty()) {
        push_install(PathBuf::from(local).join("Programs"));
    }
    if let Some(pf) = program_files.map(str::trim).filter(|s| !s.is_empty()) {
        push_install(PathBuf::from(pf));
    }
    if let Some(pf86) = program_files_x86.map(str::trim).filter(|s| !s.is_empty()) {
        push_install(PathBuf::from(pf86));
    }
    let user = username.map(str::trim).filter(|s| !s.is_empty());
    for drive in drives {
        let letter = drive.to_ascii_uppercase();
        if !letter.is_ascii_alphabetic() {
            continue;
        }
        let root = format!("{letter}:\\");
        if let Some(user) = user {
            push_install(
                PathBuf::from(&root)
                    .join("Users")
                    .join(user)
                    .join("AppData")
                    .join("Local")
                    .join("Programs"),
            );
        }
        push_install(PathBuf::from(&root).join("Program Files"));
    }
    out
}

#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn keep_windows_cn_row(row: &process::WindowsProcessRow) -> bool {
    let path_s = row
        .exe_path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file_name = path_s.rsplit(['\\', '/']).next().unwrap_or("").trim();
    if process::is_self_image_name(&row.name) || process::is_self_image_name(file_name) {
        return false;
    }
    if process::is_crashpad_helper_name(&row.name) || process::is_crashpad_helper_name(file_name) {
        return false;
    }
    is_codebuddy_cn_windows_exe(&row.name)
        || is_codebuddy_cn_windows_exe(file_name)
        || (!path_s.is_empty() && is_codebuddy_cn_windows_exe(&path_s))
}

#[cfg(any(test, target_os = "windows"))]
fn is_existing_cn_exe(path: &Path) -> bool {
    path.is_file() && is_codebuddy_cn_windows_exe(&path.to_string_lossy())
}

/// 注册表和 CIM 的枚举顺序不固定。首选新名称，旧版本按发现顺序兜底。
#[cfg(any(test, target_os = "windows"))]
fn preferred_windows_cn_exe(paths: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let mut fallback = None;
    for path in paths {
        let name = path.to_string_lossy();
        if windows_image_stem(&name).eq_ignore_ascii_case(WINDOWS_CN_APP_NAMES[0]) {
            return Some(path);
        }
        if fallback.is_none() && is_codebuddy_cn_windows_exe(&name) {
            fallback = Some(path);
        }
    }
    fallback
}

#[cfg(any(test, target_os = "windows"))]
fn windows_cn_launch_target(
    previous: Option<PathBuf>,
    discover: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    // 同一次重启优先使用刚关闭的客户端，文件已移走时再查找其他安装。
    previous.filter(|path| is_existing_cn_exe(path)).or_else(discover)
}

#[cfg(target_os = "windows")]
fn windows_cn_cim_process_script() -> String {
    "Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | \
         Where-Object { @('__EXES__') -contains $_.Name } | \
         ForEach-Object { '{0}|{1}|{2}' -f $_.ProcessId, $_.Name, $_.ExecutablePath }"
        .replace("__EXES__", &WINDOWS_CN_EXE_NAMES.join("', '"))
}

#[cfg(target_os = "windows")]
fn windows_cn_process_rows() -> Result<Vec<process::WindowsProcessRow>, String> {
    let cim = process::ps_output(&windows_cn_cim_process_script(), 5);
    let tasklist = run_cmd("tasklist", &["/FO", "CSV", "/NH"], 5).ok_or_else(|| {
        "无法读取 Windows 进程列表，无法确认 CodeBuddy CN 已关闭，请稍后重试".to_string()
    })?;
    windows_cn_rows_from_snapshots(
        cim.as_deref(),
        &String::from_utf8_lossy(&tasklist.stdout),
        tasklist.status.success(),
        std::process::id(),
    )
}

#[cfg(any(test, target_os = "windows"))]
fn windows_cn_rows_from_snapshots(
    cim_stdout: Option<&str>,
    tasklist_stdout: &str,
    tasklist_succeeded: bool,
    self_pid: u32,
) -> Result<Vec<process::WindowsProcessRow>, String> {
    let running =
        process::parse_windows_running_pid_snapshot(tasklist_stdout, tasklist_succeeded).ok_or_else(
            || "无法读取完整的 Windows 进程列表，无法确认 CodeBuddy CN 已关闭，请稍后重试".to_string(),
        )?;
    let tasklist = process::parse_tasklist_csv(tasklist_stdout);
    let cim_rows = cim_stdout
        .map(process::parse_windows_process_rows)
        .unwrap_or_default();
    // The generic executable name belongs to both editions. A missing CIM path
    // cannot prove that an existing CodeBuddy.exe is the international client.
    if tasklist.iter().any(|row| {
        row.pid != self_pid
            && is_plain_codebuddy_image_name(&row.name)
            && !cim_rows.iter().any(|cim| {
                cim.pid == row.pid
                    && cim.exe_path.as_ref().is_some_and(|path| {
                        is_plain_codebuddy_image_name(&path.to_string_lossy())
                            || is_codebuddy_cn_image_name(&path.to_string_lossy())
                    })
            })
    }) {
        return Err("无法读取 CodeBuddy.exe 的程序路径，无法区分国内版和国际版，请手动关闭客户端后重试".to_string());
    }
    let mut rows = Vec::new();
    for row in cim_rows.into_iter().chain(tasklist) {
        if row.pid != self_pid
            && running.contains(&row.pid)
            && keep_windows_cn_row(&row)
            && !rows
                .iter()
                .any(|previous: &process::WindowsProcessRow| previous.pid == row.pid)
        {
            rows.push(row);
        }
    }
    Ok(rows)
}

#[cfg(target_os = "windows")]
fn windows_cn_running_exe() -> Option<PathBuf> {
    let stdout = process::ps_output(&windows_cn_cim_process_script(), 5)?;
    let paths = process::parse_windows_process_rows(&stdout)
        .into_iter()
        .filter(keep_windows_cn_row)
        .filter_map(|row| row.exe_path)
        .filter(|p| p.is_file());
    preferred_windows_cn_exe(paths)
}

#[cfg(target_os = "windows")]
fn windows_cn_registry_script() -> String {
    r#"
$ErrorActionPreference = 'SilentlyContinue'
$out = @()
$names = @('__EXES__')
$appHives = @(
  'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths',
  'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths',
  'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths'
)
foreach ($hive in $appHives) {
  foreach ($n in $names) {
    $key = Join-Path $hive $n
    $props = Get-ItemProperty -LiteralPath $key
    if ($props) {
      $def = $props.'(default)'
      if ($def) { $out += [string]$def }
      if ($props.Path) { $out += [string](Join-Path $props.Path $n) }
    }
  }
}
$unHives = @(
  'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall',
  'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall',
  'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall'
)
foreach ($hive in $unHives) {
  Get-ChildItem -LiteralPath $hive | ForEach-Object {
    $dn = $_.GetValue('DisplayName')
    if (-not $dn) { return }
    $dnl = [string]$dn
    if ($dnl -match 'workbuddy-switch|wb-switch') { return }
    if ($dnl -notmatch '^(?:__APPS__)(?:\s|\(|$)') { return }
    $icon = $_.GetValue('DisplayIcon')
    if ($icon) { $out += [string]$icon }
    $loc = $_.GetValue('InstallLocation')
    if ($loc) {
      foreach ($n in $names) { $out += [string](Join-Path $loc $n) }
    }
  }
}
$out | ForEach-Object { $_ }
"#
    .replace("__EXES__", &WINDOWS_CN_EXE_NAMES.join("', '"))
    .replace("__APPS__", &WINDOWS_CN_APP_NAMES.join("|"))
}

#[cfg(target_os = "windows")]
fn windows_cn_registry_exe_candidates() -> Vec<PathBuf> {
    let Some(stdout) = process::ps_output(&windows_cn_registry_script(), 8) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in stdout.lines() {
        let Some(parsed) = process::parse_windows_display_icon(line) else {
            continue;
        };
        if process::is_self_image_name(&parsed) {
            continue;
        }
        if !is_codebuddy_cn_windows_exe(&parsed) {
            continue;
        }
        let pb = PathBuf::from(parsed);
        if !out.iter().any(|e| e == &pb) {
            out.push(pb);
        }
    }
    out
}

#[cfg(target_os = "windows")]
fn windows_cn_default_exe_candidates() -> Vec<PathBuf> {
    let local = std::env::var("LOCALAPPDATA").ok();
    let pf = std::env::var("PROGRAMFILES").ok();
    let pf86 = std::env::var("PROGRAMFILES(X86)").ok();
    let user = std::env::var("USERNAME").ok();
    let drives = process::existing_windows_drives();
    windows_cn_fallback_exe_candidates(
        local.as_deref(),
        pf.as_deref(),
        pf86.as_deref(),
        user.as_deref(),
        &drives,
    )
}

#[cfg(target_os = "windows")]
fn windows_cn_exe_path_resolved() -> Option<PathBuf> {
    // 优先使用实际运行的客户端。命中新版缓存时，跳过注册表和磁盘查找。
    let resolved = windows_cn_running_exe().or_else(|| {
        let paths = load_codebuddy_cn_app_cache()
            .into_iter()
            .chain(std::iter::once_with(windows_cn_registry_exe_candidates).flatten())
            .chain(std::iter::once_with(windows_cn_default_exe_candidates).flatten())
            .filter(|p| p.is_file());
        preferred_windows_cn_exe(paths)
    });
    if let Some(path) = &resolved {
        persist_cn_app_cache(path);
    } else {
        clear_codebuddy_cn_app_cache();
    }
    resolved
}

#[cfg_attr(
    not(any(test, not(any(target_os = "macos", target_os = "windows")))),
    allow(dead_code)
)]
fn linux_cmdline_is_codebuddy_cn(cmdline: &str) -> bool {
    let lower = cmdline.to_ascii_lowercase();
    if lower.contains("wb-switch") || lower.contains("workbuddy-switch") {
        return false;
    }
    if lower.contains("crashpad") || lower.contains("--type=") {
        return false;
    }
    cmdline.contains("CodeBuddy CN")
        || lower.contains("codebuddy-cn")
        || lower.contains("codebuddycn")
}

#[cfg_attr(
    not(any(test, not(any(target_os = "macos", target_os = "windows")))),
    allow(dead_code)
)]
fn linux_exe_is_codebuddy_cn(exe: &Path) -> bool {
    let name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .trim();
    name.eq_ignore_ascii_case("codebuddy-cn")
        || name.eq_ignore_ascii_case("codebuddycn")
        || windows_image_stem(name).eq_ignore_ascii_case("CodeBuddy CN")
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn linux_codebuddy_cn_pids() -> Vec<u32> {
    let self_pid = std::process::id();
    let mut pids = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let pid: u32 = match entry.file_name().to_string_lossy().parse() {
            Ok(p) => p,
            Err(_) => continue,
        };
        if pid == self_pid {
            continue;
        }
        if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
            if linux_exe_is_codebuddy_cn(&exe) {
                pids.push(pid);
                continue;
            }
        }
        let cmdline = match std::fs::read(format!("/proc/{pid}/cmdline")) {
            Ok(bytes) if !bytes.is_empty() => String::from_utf8_lossy(&bytes).replace('\0', " "),
            _ => continue,
        };
        if linux_cmdline_is_codebuddy_cn(&cmdline) {
            pids.push(pid);
        }
    }
    pids
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn wait_linux_pids_gone(pids: &[u32], timeout: Duration) -> Vec<u32> {
    if pids.is_empty() {
        return Vec::new();
    }
    let deadline = Instant::now() + timeout;
    loop {
        let alive: Vec<u32> = pids
            .iter()
            .copied()
            .filter(|pid| Path::new(&format!("/proc/{pid}")).exists())
            .collect();
        if alive.is_empty() || Instant::now() >= deadline {
            return alive;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn kill_linux_pids(pids: &[u32], signal: &str) {
    if pids.is_empty() {
        return;
    }
    let owned: Vec<String> = std::iter::once(signal.to_string())
        .chain(pids.iter().map(|pid| pid.to_string()))
        .collect();
    let args: Vec<&str> = owned.iter().map(|s| s.as_str()).collect();
    let _ = run_cmd("kill", &args, 10);
}

/// 解析 CodeBuddy CN 应用路径（macOS: .app bundle；Windows: exe）。
pub fn codebuddy_cn_app_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        macos_cn_app_path_resolved()
    }
    #[cfg(target_os = "windows")]
    {
        windows_cn_exe_path_resolved()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        if let Some(cached) = load_codebuddy_cn_app_cache() {
            if cached.is_file() && linux_exe_is_codebuddy_cn(&cached) {
                return Some(cached);
            }
            clear_codebuddy_cn_app_cache();
        }
        let candidates = [
            "/usr/bin/codebuddy-cn",
            "/usr/local/bin/codebuddy-cn",
            "/opt/codebuddy-cn/codebuddy-cn",
        ];
        for p in candidates {
            let path = PathBuf::from(p);
            if path.is_file() {
                persist_cn_app_cache(&path);
                return Some(path);
            }
        }
        None
    }
}

/// CodeBuddy CN 是否在运行（footer 语义 = GUI 主进程）。
pub fn is_codebuddy_cn_running() -> bool {
    #[cfg(target_os = "macos")]
    {
        let resolved = macos_cn_app_path_resolved();
        let patterns = macos_cn_main_patterns(resolved.as_deref());
        !process::macos_pids_by_patterns(&patterns).is_empty()
    }
    #[cfg(target_os = "windows")]
    {
        windows_cn_process_rows().is_ok_and(|rows| !rows.is_empty())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        !linux_codebuddy_cn_pids().is_empty()
    }
}

#[cfg(target_os = "macos")]
fn close_codebuddy_cn_macos(timeout_secs: i64) -> Result<(), String> {
    let started = Instant::now();
    let timeout = Duration::from_secs(timeout_secs.max(1) as u64);
    let resolved = macos_cn_app_path_resolved();
    let main_patterns = macos_cn_main_patterns(resolved.as_deref());
    let bundle_patterns = macos_cn_bundle_patterns(resolved.as_deref());
    let remaining = || timeout.saturating_sub(started.elapsed()).max(Duration::from_millis(100));

    let quit_script = format!("quit app id \"{MACOS_BUNDLE_ID}\"");
    let quit = run_cmd("osascript", &["-e", quit_script.as_str()], 10);
    match quit {
        Some(out) if !out.status.success() => {
            eprintln!(
                "[codebuddy-cn-ide] osascript quit failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        None => eprintln!("[codebuddy-cn-ide] osascript quit timed out"),
        _ => {}
    }

    let graceful = Duration::from_secs(8).min(remaining());
    let _ = process::wait_macos_main_gone(&main_patterns, graceful);

    let bundle_pids = process::macos_pids_by_patterns(&bundle_patterns);
    if !bundle_pids.is_empty() {
        eprintln!(
            "[codebuddy-cn-ide] killing {} bundle process(es)…",
            bundle_pids.len()
        );
        process::kill_macos_pids(&bundle_pids);
    }

    let leftover = process::wait_macos_patterns_empty(&bundle_patterns, remaining());
    if leftover.is_empty() {
        return Ok(());
    }
    let pids: Vec<String> = leftover.iter().map(|pid| pid.to_string()).collect();
    Err(format!(
        "CodeBuddy CN 进程无法完全关闭（残留进程: {}）。请手动执行: kill -9 {}",
        pids.join(", "),
        pids.join(" ")
    ))
}

#[cfg(target_os = "windows")]
fn close_codebuddy_cn_windows(timeout_secs: i64) -> Result<Option<PathBuf>, String> {
    let rows = windows_cn_process_rows()?;
    if rows.is_empty() {
        return Ok(None);
    }
    let pids: Vec<u32> = rows.iter().map(|r| r.pid).collect();
    let previous = preferred_windows_cn_exe(
        rows.into_iter().filter_map(|row| row.exe_path).filter(|p| p.is_file()),
    );
    for pid in &pids {
        let pid_s = pid.to_string();
        let _ = run_cmd("taskkill", &["/PID", &pid_s, "/T"], 10);
    }

    let started = Instant::now();
    let timeout = Duration::from_secs(timeout_secs.max(1) as u64);
    let graceful_budget = Duration::from_secs(8).min(timeout);
    let remaining = process::wait_windows_pids_gone(&pids, graceful_budget);
    if remaining.is_empty() {
        return Ok(previous);
    }

    for pid in &remaining {
        let pid_s = pid.to_string();
        let _ = run_cmd("taskkill", &["/PID", &pid_s, "/T", "/F"], 10);
    }
    let rest = timeout
        .saturating_sub(started.elapsed())
        .max(Duration::from_secs(1));
    let leftover = process::wait_windows_pids_gone(&remaining, rest);
    if leftover.is_empty() {
        return Ok(previous);
    }
    Err("CodeBuddy CN 进程无法关闭，请手动结束 CodeBuddy CN 进程".to_string())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn close_codebuddy_cn_linux(timeout_secs: i64) -> Result<(), String> {
    let pids = linux_codebuddy_cn_pids();
    if pids.is_empty() {
        return Ok(());
    }
    kill_linux_pids(&pids, "-15");
    let timeout = Duration::from_secs(timeout_secs.max(1) as u64);
    let graceful = Duration::from_secs(8).min(timeout);
    let remaining = wait_linux_pids_gone(&pids, graceful);
    if remaining.is_empty() {
        return Ok(());
    }
    kill_linux_pids(&remaining, "-9");
    let rest = timeout.saturating_sub(graceful).max(Duration::from_secs(1));
    let leftover = wait_linux_pids_gone(&remaining, rest);
    if leftover.is_empty() {
        return Ok(());
    }
    Err(format!(
        "CodeBuddy CN 进程无法关闭（残留进程: {}）。请手动执行: kill -9 {}",
        leftover.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", "),
        leftover.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(" ")
    ))
}

pub fn close_codebuddy_cn(timeout_secs: i64) -> Result<(), String> {
    close_codebuddy_cn_for_restart(timeout_secs).map(|_| ())
}

fn close_codebuddy_cn_for_restart(timeout_secs: i64) -> Result<Option<PathBuf>, String> {
    #[cfg(target_os = "macos")]
    {
        close_codebuddy_cn_macos(timeout_secs).map(|_| None)
    }
    #[cfg(target_os = "windows")]
    {
        close_codebuddy_cn_windows(timeout_secs)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        close_codebuddy_cn_linux(timeout_secs).map(|_| None)
    }
}

#[cfg(target_os = "macos")]
fn validate_macos_cn_startup(app: &Path) -> Result<(), String> {
    let main_patterns = macos_cn_main_patterns(Some(app));
    let deadline = Instant::now() + Duration::from_secs(30);
    let sustain = Duration::from_secs(10);
    let mut seen_at: Option<Instant> = None;
    while Instant::now() < deadline {
        let now = Instant::now();
        let alive = !process::macos_pids_by_patterns(&main_patterns).is_empty();
        if alive {
            match seen_at {
                None => seen_at = Some(now),
                Some(start) => {
                    if now.duration_since(start) >= sustain {
                        return Ok(());
                    }
                }
            }
        } else if seen_at.is_some() {
            return Err(format!(
                "CodeBuddy CN 启动后立即退出（疑似残留单例锁）。请先手动打开一次 CodeBuddy CN（路径: {}）",
                app.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(format!(
        "启动 CodeBuddy CN 超时，未能确认运行（路径: {}）。请先手动打开一次 CodeBuddy CN。",
        app.display()
    ))
}

#[cfg(target_os = "macos")]
fn launch_codebuddy_cn_macos() -> Result<(), String> {
    let app = macos_cn_app_path_resolved().ok_or_else(|| {
        "未找到 CodeBuddy CN 应用（尝试路径: /Applications/WorkBuddy Code CN.app、/Applications/CodeBuddy CN.app）。请先手动打开一次客户端后重试。".to_string()
    })?;
    if !process::is_app_bundle(&app) {
        return Err(format!(
            "未找到 CodeBuddy CN 应用（尝试路径: {}）。请先手动打开一次 CodeBuddy CN 后重试。",
            app.display()
        ));
    }

    let bundle_patterns = macos_cn_bundle_patterns(Some(&app));
    let bundle_pids = process::macos_pids_by_patterns(&bundle_patterns);
    if !bundle_pids.is_empty() {
        process::kill_macos_pids(&bundle_pids);
        let _ = process::wait_macos_patterns_empty(&bundle_patterns, Duration::from_secs(5));
    }

    let app_lossy = app.to_string_lossy();
    let open = run_cmd(
        "open",
        &["-n", "-a", app_lossy.as_ref(), "--args", "--new-window"],
        10,
    );
    match open {
        Some(out) if out.status.success() => {}
        Some(out) => {
            let reason = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let reason = if reason.is_empty() {
                format!("open 退出码 {}", out.status.code().unwrap_or(-1))
            } else {
                reason
            };
            return Err(format!(
                "启动 CodeBuddy CN 失败: {reason}（路径: {}）",
                app.display()
            ));
        }
        None => {
            return Err(format!(
                "启动 CodeBuddy CN 失败: open 超时（路径: {}）",
                app.display()
            ));
        }
    }

    validate_macos_cn_startup(&app)
}

pub fn launch_codebuddy_cn() -> Result<(), String> {
    launch_codebuddy_cn_from(None)
}

fn launch_codebuddy_cn_from(_previous: Option<PathBuf>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        launch_codebuddy_cn_macos()
    }
    #[cfg(target_os = "windows")]
    {
        let exe = windows_cn_launch_target(_previous, windows_cn_exe_path_resolved).ok_or_else(|| {
            "未找到 WorkBuddy Code CN 或 CodeBuddy CN。请检查 %LOCALAPPDATA%\\Programs 下的安装目录，或先手动打开客户端后重试。".to_string()
        })?;
        if !is_existing_cn_exe(&exe) {
            return Err(format!(
                "未找到 WorkBuddy Code CN 或 CodeBuddy CN 程序（尝试路径: {}）。请先手动打开客户端后重试。",
                exe.display()
            ));
        }
        persist_cn_app_cache(&exe);
        process::cmd_builder(&exe)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("启动 CodeBuddy CN 失败: {e}（路径: {}）", exe.display()))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let exe = codebuddy_cn_app_path().ok_or_else(|| {
            "未找到 CodeBuddy CN 可执行文件（尝试路径: /usr/bin/codebuddy-cn）。请先手动打开一次。".to_string()
        })?;
        process::cmd_builder(&exe)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("启动 CodeBuddy CN 失败: {e}（路径: {}）", exe.display()))?;
        Ok(())
    }
}

/// 状态：是否安装、是否运行、当前账号（仅来自本地状态文件 + 账号库，不读取钥匙串）。
pub fn status() -> Value {
    let data_dir = codebuddy_cn_data_dir();
    let db_path = codebuddy_cn_state_db_path();
    let app_path = codebuddy_cn_app_path();
    let installed = app_path.is_some()
        || data_dir.as_ref().map(|p| p.exists()).unwrap_or(false);
    let db_exists = db_path.as_ref().map(|p| p.exists()).unwrap_or(false);
    let running = is_codebuddy_cn_running();

    let mut active_account_id = active_account_id_from_state();
    let mut active_account_name: Option<String> = None;

    if let Some(id) = active_account_id.clone() {
        if let Some(acc) = account::find_account(&id) {
            active_account_name = Some(account::account_display_name(&acc));
        } else {
            // 状态文件有记录但账号库已无此账号：视为未检测到，不回退读取钥匙串
            active_account_id = None;
        }
    }

    json!({
        "installed": installed,
        "running": running,
        "dataDir": data_dir.map(|p| p.to_string_lossy().to_string()),
        "dbPath": db_path.map(|p| p.to_string_lossy().to_string()),
        "dbExists": db_exists,
        "appPath": app_path.map(|p| p.to_string_lossy().to_string()),
        "activeAccountId": active_account_id,
        "activeAccountName": active_account_name,
        "detectedFrom": "state",
        "statePath": state_path().to_string_lossy(),
    })
}

/// 账号在本机凭据锁里的身份：优先 uid，缺 uid 时退回 id（与后台刷新同一规则）。
fn credential_identity(acc: &Value) -> String {
    get_str(acc, "uid")
        .filter(|uid| !uid.is_empty())
        .or_else(|| get_str(acc, "id"))
        .unwrap_or_default()
}

/// 拿到该账号的凭据锁，或立刻失败。IDE 切号会改掉 IDE 手里的 RT，
/// 必须和后台刷新互斥，否则刷新轮换后 IDE 仍用旧 RT，触发上游重用检测。
fn try_credential_guard(
    identity: &str,
) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, String> {
    if identity.is_empty() {
        return Ok(None);
    }
    crate::modules::refresh::credential_lock(Edition::Domestic, identity)
        .try_lock_owned()
        .map(Some)
        .map_err(|_| {
            "该账号正在刷新凭据，请稍后重试切换（本次未修改 IDE 登录态）".to_string()
        })
}

/// IDE 里当前持久化的会话属于哪个账号（uid）。
fn persisted_session_identity() -> String {
    let Ok(Some(secret)) = read_codebuddy_cn_secret(None) else {
        return String::new();
    };
    let Ok(parsed) = serde_json::from_str::<Value>(&secret) else {
        return String::new();
    };
    parsed
        .get("account")
        .and_then(|account| account.get("uid"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|uid| !uid.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// 切换 CodeBuddy CN IDE 账号：关进程 → 注入 secret → 启动。
pub fn switch_account(account_id: &str, restart: bool) -> Result<Value, String> {
    let acc =
        account::find_account(account_id).ok_or_else(|| format!("账号不存在: {account_id}"))?;
    validate_cn_ide_account_edition(&acc)?;
    // 🔴 加密信封凭据取不到明文。绝不能拿空串往 vscdb 里写 —— 那会把 IDE
    // 已有的登录态弄坏。下面的 `get_str` 虽然也会拦住它，但会误报成
    // 「缺少 access_token」，这里提前给出准确原因。
    if is_envelope(&acc, "access_token") {
        return Err(
            "该账号凭据为加密存储，无法注入 CodeBuddy CN；请重新登录后再试".to_string(),
        );
    }
    let token = get_str(&acc, "access_token")
        .ok_or_else(|| "账号缺少 access_token，无法注入 CodeBuddy CN".to_string())?;
    if token.is_empty() {
        return Err("账号 access_token 为空".to_string());
    }
    // refresh token 是信封时 `build_session_json` 只能写空串：注入出去的是一个
    // 无法刷新的残缺登录态，不如明确拒绝。
    if is_envelope(&acc, "refresh_token") {
        return Err(
            "该账号 refresh token 为加密存储，无法注入 CodeBuddy CN；请重新登录后再试".to_string(),
        );
    }

    // 与后台刷新互斥：刷新轮换 RT 后 IDE 还握着旧值，会被上游判成重用。
    let identity = credential_identity(&acc);
    let _target_guard = try_credential_guard(&identity)?;
    let outgoing_identity = persisted_session_identity();
    let _outgoing_guard = if outgoing_identity.is_empty() || outgoing_identity == identity {
        None
    } else {
        try_credential_guard(&outgoing_identity)?
    };

    let data_dir = codebuddy_cn_data_dir()
        .ok_or_else(|| "无法定位 CodeBuddy CN 数据目录".to_string())?;
    if !data_dir.exists() {
        return Err(format!(
            "未找到 CodeBuddy CN 用户数据目录（{}）。请先手动打开 CodeBuddy CN 并登录一次。",
            data_dir.display()
        ));
    }

    let previous_exe = if restart {
        eprintln!("[codebuddy-cn-ide] closing CodeBuddy CN…");
        close_codebuddy_cn_for_restart(20)?
    } else {
        None
    };

    let session = build_session_json(&acc);
    eprintln!("[codebuddy-cn-ide] injecting secret…");
    let db_path = inject_codebuddy_cn_secret(&session, Some(&data_dir)).map_err(|err| {
        if err.contains("Safe Storage") || err.contains("Keychain") {
            format!(
                "注入登录状态失败：{err}\n\n请先手动打开 CodeBuddy CN 并登录一次，确保 Keychain 中存在「CodeBuddy CN Safe Storage」条目后再试。"
            )
        } else {
            err
        }
    })?;

    set_active_account_id(account_id)?;

    if restart {
        eprintln!("[codebuddy-cn-ide] launching CodeBuddy CN…");
        launch_codebuddy_cn_from(previous_exe)?;
    }

    Ok(json!({
        "ok": true,
        "account": account::account_display_name(&acc),
        "accountId": account_id,
        "dbPath": db_path.to_string_lossy(),
        "restarted": restart,
        "message": if restart {
            format!("已切换 CodeBuddy IDE 到 {} 并重启", account::account_display_name(&acc))
        } else {
            format!("已写入 CodeBuddy IDE 凭证（{}）；请手动重启 CodeBuddy CN 生效", account::account_display_name(&acc))
        },
    }))
}

/// 从本机 CN IDE 读取当前 token；若能匹配账号库则返回匹配信息（不新建账号）。
pub fn detect_current_account() -> Result<Value, String> {
    let secret = read_codebuddy_cn_secret(None)?;
    let Some(secret) = secret else {
        return Ok(json!({
            "ok": true,
            "found": false,
            "message": "本机 CodeBuddy CN 未找到登录 secret",
        }));
    };
    let Some((uid, token)) = parse_token_from_secret(&secret) else {
        return Err("本地 CodeBuddy CN 登录信息解析失败".to_string());
    };
    if let Some(acc) = match_account_for_token(uid.as_deref(), &token) {
        let id = get_str(&acc, "id").unwrap_or_default();
        let _ = set_active_account_id(&id);
        return Ok(json!({
            "ok": true,
            "found": true,
            "matched": true,
            "accountId": id,
            "account": account::account_meta(&acc),
            "uid": uid,
        }));
    }
    Ok(json!({
        "ok": true,
        "found": true,
        "matched": false,
        "uid": uid,
        "message": "本机已登录 CodeBuddy CN，但账号库中无匹配账号；可先用「从本机导入」或扫码登录同步账号后再切换。",
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_json_includes_uid_plus_token() {
        let acc = json!({
            "uid": "u-42",
            "nickname": "测试",
            "access_token": "tok-abc",
            "refresh_token": "rt-1",
            "domain": "www.codebuddy.cn",
            "expiresAt": 1234567890_i64,
        });
        let s = build_session_json(&acc);
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["accessToken"], "u-42+tok-abc");
        assert_eq!(v["token"], "tok-abc");
        assert_eq!(v["auth"]["accessToken"], "tok-abc");
        assert_eq!(v["account"]["uid"], "u-42");
        assert_eq!(v["id"], "Tencent-Cloud.genie-ide-cn");
    }

    #[test]
    fn parse_token_from_uid_plus_form() {
        let (uid, token) = parse_token_from_secret("uid-1+ACCESS").unwrap();
        assert_eq!(uid.as_deref(), Some("uid-1"));
        assert_eq!(token, "ACCESS");
    }

    #[test]
    fn parse_token_from_session_json() {
        let secret = r#"{"token":"T1","accessToken":"u9+T1","account":{"uid":"u9"}}"#;
        let (uid, token) = parse_token_from_secret(secret).unwrap();
        assert_eq!(uid.as_deref(), Some("u9"));
        assert_eq!(token, "T1");
    }

    #[test]
    fn secret_key_helper_reexported_path() {
        let key = crate::modules::vscode_cn_inject::secret_storage_item_key();
        assert!(key.contains("planning-genie.new.accessTokencn"));
        assert!(key.starts_with("secret://"));
    }

    #[test]
    fn cn_image_name_is_exact_not_international_codebuddy() {
        assert!(is_codebuddy_cn_image_name("WorkBuddy Code CN.exe"));
        assert!(is_codebuddy_cn_image_name("workbuddy code cn.EXE"));
        assert!(!is_codebuddy_cn_image_name("WorkBuddy Code.exe"));
        assert!(!is_codebuddy_cn_image_name("WorkBuddy Code CN Helper.exe"));
        assert!(is_codebuddy_cn_windows_exe(r"D:\Programs\WorkBuddy Code CN\CodeBuddy.exe"));
        assert!(!is_codebuddy_cn_windows_exe(r"D:\Programs\WorkBuddy Code CN Beta\CodeBuddy.exe"));
        assert!(is_codebuddy_cn_image_name("CodeBuddy CN.exe"));
        assert!(is_codebuddy_cn_image_name("codebuddy cn"));
        assert!(is_codebuddy_cn_image_name(
            r"D:\Users\Zhou\AppData\Local\Programs\CodeBuddy CN\CodeBuddy CN.exe"
        ));
        assert!(!is_codebuddy_cn_image_name("CodeBuddy.exe"));
        assert!(!is_codebuddy_cn_image_name("CodeBuddy"));
        assert!(!is_codebuddy_cn_image_name("WorkBuddy.exe"));
        assert!(!is_codebuddy_cn_image_name("workbuddy-switch.exe"));
        assert!(!is_codebuddy_cn_image_name("wb-switch"));
        assert!(is_codebuddy_cn_windows_exe(
            r"C:\Users\Zhou\AppData\Local\Programs\CodeBuddy CN\CodeBuddy.exe"
        ));
        assert!(!is_codebuddy_cn_windows_exe(
            r"C:\Users\Zhou\AppData\Local\Programs\CodeBuddy\CodeBuddy.exe"
        ));
    }

    #[test]
    fn windows_cn_rows_drop_self_international_and_crashpad() {
        let stdout = "\
1001|workbuddy-switch|C:\\apps\\workbuddy-switch.exe
1002|CodeBuddy|D:\\Programs\\CodeBuddy\\CodeBuddy.exe
1003|CodeBuddy CN|D:\\Users\\Zhou\\AppData\\Local\\Programs\\CodeBuddy CN\\CodeBuddy CN.exe
1004|crashpad_handler|C:\\x\\crashpad_handler.exe
1005|wb-switch|
1006|CodeBuddy|C:\\Users\\Zhou\\AppData\\Local\\Programs\\CodeBuddy CN\\CodeBuddy.exe
1007|WorkBuddy Code CN.exe|
1008|WorkBuddy Code|D:\\Programs\\WorkBuddy Code\\WorkBuddy Code.exe
1009|CodeBuddy|D:\\Programs\\WorkBuddy Code CN\\CodeBuddy.exe
1010|WorkBuddy Code CN Helper.exe|D:\\Programs\\WorkBuddy Code CN\\WorkBuddy Code CN Helper.exe
";
        let kept: Vec<u32> = process::parse_windows_process_rows(stdout)
            .into_iter()
            .filter(keep_windows_cn_row)
            .map(|row| row.pid)
            .collect();
        assert_eq!(kept, vec![1003, 1006, 1007, 1009]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_cn_query_filters_cim_names_before_parsing() {
        let mock = r#"
function Get-CimInstance {
    [pscustomobject]@{ ProcessId=101; Name='WorkBuddy Code CN.exe' }
    [pscustomobject]@{ ProcessId=102; Name='CodeBuddy CN.exe' }
    [pscustomobject]@{ ProcessId=103; Name='CodeBuddy.exe'; ExecutablePath='C:\WorkBuddy Code CN\CodeBuddy.exe' }
    [pscustomobject]@{ ProcessId=104; Name='WorkBuddy Code.exe' }
    [pscustomobject]@{ ProcessId=105; Name='WorkBuddy Code CN Helper.exe' }
}
"#;
        let query = format!("{mock}\n{}", windows_cn_cim_process_script());
        let output = process::ps_output(&query, 10).expect("run CIM query with mock processes");
        let rows = process::parse_windows_process_rows(&output);
        assert_eq!(rows.iter().map(|row| row.pid).collect::<Vec<_>>(), [101, 102, 103]);
        assert!(rows.iter().all(keep_windows_cn_row));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_cn_registry_finds_user_installs_and_app_paths() {
        let mock = r#"
function Get-ItemProperty($LiteralPath) {
    if ($LiteralPath -like 'HKCU:*\App Paths\WorkBuddy Code CN.exe') {
        [pscustomobject]@{ '(default)'='C:\Portable\WorkBuddy Code CN.exe' }
    }
}
function Get-ChildItem($LiteralPath) {
    if ($LiteralPath -notlike 'HKCU:*') { return }
    foreach ($name in @('CodeBuddy CN', 'WorkBuddy Code', 'WorkBuddy Code CN')) {
        $entry = [pscustomobject]@{ DisplayName="$name (User)"; InstallLocation="C:\Programs\$name" }
        $entry | Add-Member -MemberType ScriptMethod -Name GetValue -Value { param($key) $this.$key } -PassThru
    }
}
"#;
        let query = format!("{mock}\n{}", windows_cn_registry_script());
        let output = process::ps_output(&query, 10).expect("run registry query with mock keys");
        let paths: Vec<_> = output.lines().collect();
        assert!(paths.contains(&r"C:\Portable\WorkBuddy Code CN.exe"));
        assert!(paths.contains(&r"C:\Programs\WorkBuddy Code CN\WorkBuddy Code CN.exe"));
        assert!(paths.contains(&r"C:\Programs\CodeBuddy CN\CodeBuddy CN.exe"));
        assert!(!output.contains(r"C:\Programs\WorkBuddy Code\"));
    }

    #[test]
    fn windows_cn_process_snapshot_does_not_treat_query_failure_as_closed() {
        for (stdout, succeeded) in [
            ("", false),
            ("", true),
            ("ERROR: Access denied.", false),
            ("INFO: No tasks match the specified criteria.", true),
            ("\"System\",\"4\",\"Services\",\"0\",\"100 K\"\nmalformed", true),
        ] {
            assert!(
                windows_cn_rows_from_snapshots(None, stdout, succeeded, 99).is_err(),
                "failed snapshot was accepted: {stdout:?}, success={succeeded}"
            );
        }
    }

    #[test]
    fn windows_cn_process_snapshot_accepts_complete_snapshot_without_target() {
        let stdout = r#""System","4","Services","0","100 K""#;
        assert!(windows_cn_rows_from_snapshots(None, stdout, true, 99)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn windows_cn_process_snapshot_keeps_cim_paths_and_tasklist_fallback() {
        let cim = concat!(
            "11|WorkBuddy Code CN.exe|D:\\Custom\\WorkBuddy Code CN.exe\n",
            "12|CodeBuddy.exe|D:\\Programs\\CodeBuddy\\CodeBuddy.exe\n",
            "13|CodeBuddy.exe|D:\\CodeBuddy CN\\CodeBuddy.exe\n",
            "14|CodeBuddy CN.exe|D:\\Old\\CodeBuddy CN.exe\n",
        );
        let tasklist = concat!(
            "\"WorkBuddy Code CN.exe\",\"11\",\"Console\",\"1\",\"100 K\"\n",
            "\"CodeBuddy.exe\",\"12\",\"Console\",\"1\",\"100 K\"\n",
            "\"CodeBuddy.exe\",\"13\",\"Console\",\"1\",\"100 K\"\n",
            "\"CodeBuddy CN.exe\",\"15\",\"Console\",\"1\",\"100 K\"\n",
        );
        let rows = windows_cn_rows_from_snapshots(Some(cim), tasklist, true, 99).unwrap();
        assert_eq!(
            rows.iter().map(|row| row.pid).collect::<Vec<_>>(),
            vec![11, 13, 15]
        );
        assert_eq!(
            rows[0].exe_path,
            Some(PathBuf::from(r"D:\Custom\WorkBuddy Code CN.exe"))
        );
        assert!(rows[2].exe_path.is_none());
        let named_only = concat!(
            "\"WorkBuddy Code CN.exe\",\"11\",\"Console\",\"1\",\"100 K\"\n",
            "\"CodeBuddy CN.exe\",\"15\",\"Console\",\"1\",\"100 K\"\n",
        );
        let rows = windows_cn_rows_from_snapshots(None, named_only, true, 99).unwrap();
        assert_eq!(rows.iter().map(|row| row.pid).collect::<Vec<_>>(), vec![11, 15]);
    }

    #[test]
    fn windows_cn_process_snapshot_requires_path_for_generic_codebuddy() {
        let tasklist = r#""CodeBuddy.exe","12","Console","1","100 K""#;
        assert!(windows_cn_rows_from_snapshots(None, tasklist, true, 99).is_err());
        assert!(
            windows_cn_rows_from_snapshots(Some("12|CodeBuddy.exe|"), tasklist, true, 99).is_err()
        );
        let international = r"12|CodeBuddy.exe|D:\Programs\CodeBuddy\CodeBuddy.exe";
        assert!(
            windows_cn_rows_from_snapshots(Some(international), tasklist, true, 99)
                .unwrap()
                .is_empty()
        );
        let domestic = r"12|CodeBuddy.exe|D:\Programs\CodeBuddy CN\CodeBuddy.exe";
        let rows = windows_cn_rows_from_snapshots(Some(domestic), tasklist, true, 99).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pid, 12);
    }

    #[test]
    fn windows_cn_restart_reuses_running_install_until_removed() {
        let root = std::env::temp_dir().join(format!("wb-cn-restart-{}", uuid::Uuid::new_v4()));
        let old = root.join("custom dir").join("CodeBuddy CN.exe");
        let new = root.join("Programs").join("WorkBuddy Code CN.exe");
        for path in [&old, &new] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, []).unwrap();
        }
        let discover = || {
            preferred_windows_cn_exe([old.clone(), new.clone()].into_iter().filter(|p| p.is_file()))
        };
        let running = preferred_windows_cn_exe([old.clone()]);
        let restart = windows_cn_launch_target(running.clone(), discover);
        let cold_start = windows_cn_launch_target(None, discover);
        std::fs::remove_file(&old).unwrap();
        let after_removal = windows_cn_launch_target(running, discover);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(restart, Some(old));
        assert_eq!(cold_start.as_ref(), Some(&new));
        assert_eq!(after_removal, Some(new));
    }

    #[test]
    fn windows_cn_prefers_renamed_exe_in_either_order() {
        let old = PathBuf::from(r"D:\Programs\CodeBuddy CN\CodeBuddy CN.exe");
        let new = PathBuf::from(r"C:\Programs\WorkBuddy Code CN\WorkBuddy Code CN.exe");
        let other = PathBuf::from(r"C:\Programs\CodeBuddy\CodeBuddy.exe");
        for paths in [[old.clone(), new.clone()], [new.clone(), old.clone()]] {
            assert_eq!(preferred_windows_cn_exe(paths).as_ref(), Some(&new));
        }
        assert_eq!(preferred_windows_cn_exe([other.clone(), old.clone()]), Some(old));
        assert_eq!(preferred_windows_cn_exe([other]), None);
    }

    #[test]
    fn windows_cn_fallback_candidates_include_local_and_program_files() {
        let cands = windows_cn_fallback_exe_candidates(
            Some(r"C:\Users\Zhou\AppData\Local"),
            Some(r"C:\Program Files"),
            Some(r"C:\Program Files (x86)"),
            Some("Zhou"),
            &['C'],
        );
        assert_eq!(
            cands[0],
            Path::new(r"C:\Users\Zhou\AppData\Local")
                .join("Programs")
                .join("WorkBuddy Code CN")
                .join("WorkBuddy Code CN.exe")
        );
        assert!(cands.contains(&Path::new(r"C:\Program Files")
            .join("WorkBuddy Code CN")
            .join("WorkBuddy Code CN.exe")));
        let s: Vec<String> = cands.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert!(s.iter().any(|p| p.contains("Programs") && p.contains("CodeBuddy CN.exe")));
        assert!(s.iter().any(|p| p.contains("CodeBuddy CN") && p.contains("CodeBuddy.exe")));
        assert!(s.iter().any(|p| p.contains("Program Files") && p.contains("CodeBuddy CN.exe")));
        assert!(!s.iter().any(|p| {
            p.contains("CodeBuddy.exe") && !path_contains_codebuddy_cn_dir(p)
        }));
    }

    #[test]
    fn linux_cmdline_matcher_accepts_cn_not_switcher() {
        assert!(linux_cmdline_is_codebuddy_cn("/opt/codebuddy-cn/codebuddy-cn --foo"));
        assert!(linux_cmdline_is_codebuddy_cn("/usr/bin/CodeBuddy CN"));
        assert!(linux_exe_is_codebuddy_cn(Path::new("/usr/bin/codebuddy-cn")));
        assert!(!linux_cmdline_is_codebuddy_cn("/usr/bin/workbuddy-switch"));
        assert!(!linux_cmdline_is_codebuddy_cn(
            "/opt/codebuddy-cn/codebuddy-cn --type=gpu-process"
        ));
        assert!(!linux_exe_is_codebuddy_cn(Path::new("/usr/bin/codebuddy")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_cn_pattern_fallback_does_not_match_international_codebuddy() {
        assert_eq!(
            macos_cn_main_patterns(None),
            vec![
                "WorkBuddy Code CN.app/Contents/MacOS".to_string(),
                "CodeBuddy CN.app/Contents/MacOS".to_string(),
            ]
        );
        assert_eq!(
            macos_cn_bundle_patterns(None),
            vec![
                "WorkBuddy Code CN.app".to_string(),
                "CodeBuddy CN.app".to_string(),
            ]
        );
        assert_eq!(
            macos_cn_main_patterns(Some(Path::new("/Applications/WorkBuddy Code CN.app"))),
            vec!["/Applications/WorkBuddy Code CN.app/Contents/MacOS".to_string()]
        );
        let cands = macos_cn_app_candidates(Path::new("/Users/tester"));
        let s: Vec<String> = cands.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(
            s,
            vec![
                "/Applications/WorkBuddy Code CN.app".to_string(),
                "/Users/tester/Applications/WorkBuddy Code CN.app".to_string(),
                "/Applications/CodeBuddy CN.app".to_string(),
                "/Users/tester/Applications/CodeBuddy CN.app".to_string(),
            ]
        );
        assert!(!s.iter().any(|p| p.ends_with("CodeBuddy.app")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_cn_ps_filter_excludes_self_and_international() {
        let self_pid = std::process::id();
        let stdout = format!(
            "{self_pid} /Applications/workbuddy-switch.app/Contents/MacOS/wb-switch\n\
             6001 /Applications/CodeBuddy CN.app/Contents/MacOS/CodeBuddy CN --foo\n\
             6002 /Applications/CodeBuddy.app/Contents/MacOS/CodeBuddy\n\
             6003 /bin/zsh -c 'echo CodeBuddy CN.app mention via wb-switch'\n\
             6004 /Applications/CodeBuddy CN.app/Contents/Resources/helper\n"
        );
        let main_kept = process::filter_ps_rows(&stdout, &macos_cn_main_patterns(None), self_pid);
        let main_pids: Vec<u32> = main_kept.iter().map(|(pid, _)| *pid).collect();
        assert_eq!(main_pids, vec![6001]);

        let bundle_kept = process::filter_ps_rows(&stdout, &macos_cn_bundle_patterns(None), self_pid);
        let bundle_pids: Vec<u32> = bundle_kept.iter().map(|(pid, _)| *pid).collect();
        assert_eq!(bundle_pids, vec![6001, 6004]);
    }

    #[test]
    fn cn_ide_account_validation_rejects_international_accounts() {
        let international = json!({
            "id": "intl-account",
            "uid": "same-uid",
            "edition": "international",
            "domain": "www.workbuddy.ai",
            "access_token": "synthetic-international-access",
        });
        assert_eq!(
            validate_cn_ide_account_edition(&international).unwrap_err(),
            "CodeBuddy CN IDE 仅支持国内版账号"
        );
    }

    #[test]
    fn cn_ide_detection_prefers_domestic_token_for_duplicate_uid() {
        let accounts = vec![
            json!({
                "id": "international-account",
                "uid": "same-uid",
                "edition": "international",
                "access_token": "international-access",
            }),
            json!({
                "id": "domestic-account",
                "uid": "same-uid",
                "edition": "domestic",
                "access_token": "domestic-access",
            }),
        ];

        let matched = match_account_for_token_in(&accounts, Some("same-uid"), "domestic-access")
            .expect("the domestic account matching the native token should be selected");
        assert_eq!(get_str(&matched, "id").as_deref(), Some("domestic-account"));
    }
}
