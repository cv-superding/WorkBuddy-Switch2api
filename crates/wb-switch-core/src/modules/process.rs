//! 进程控制：检测、关闭、启动 WorkBuddy。
//!
//! 对照 server.py `is_workbuddy_running` / `_wait_process_gone` /
//! `close_workbuddy` / `launch_workbuddy`。

// Windows 映像名/路径辅助在非 Windows 上只供单测使用。
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

#[cfg(any(target_os = "windows", test))]
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::modules::edition::Edition;

// macOS 的 app 路径解析收敛在本模块内（`macos_workbuddy_app_path_*`），不再回引 auth_file。
#[cfg(not(target_os = "macos"))]
use crate::modules::auth_file;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use crate::modules::config;

/// 创建子进程命令。Windows 上加 CREATE_NO_WINDOW，避免每次执行 tasklist/powershell
/// 等控制台命令时闪出 cmd 黑窗口（GUI 应用卡顿/跳动的主因）。
pub(crate) fn cmd_builder(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// 运行命令并等待退出，超时则 kill 并返回 None（对应 Python `subprocess.run(timeout=...)`）。
///
/// 注意：stdout/stderr 必须与等待并发读取——先等退出再读会在输出超过
/// 64KB 管道缓冲时死锁（`ps -axo` 全量输出在进程多的机器上很容易超过），
/// 子进程写满阻塞永不退出，最终被超时 kill 并返回 None。
pub(crate) fn run_cmd_timeout(program: &str, args: &[&str], timeout_secs: u64) -> Option<Output> {
    let mut child = cmd_builder(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let mut stderr = child.stderr.take()?;

    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut status = None;
    while status.is_none() {
        match child.try_wait() {
            Ok(Some(s)) => status = Some(s),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    // 管道随进程退出关闭，读线程随即结束。
                    return None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return None,
        }
    }
    let out = out_reader.join().unwrap_or_default();
    let err = err_reader.join().unwrap_or_default();
    Some(Output {
        status: status.unwrap(),
        stdout: out,
        stderr: err,
    })
}

fn image_stem(name: &str) -> &str {
    let name = name.trim();
    // 用字节比较而不是 `name[name.len() - 4..]`：进程名/路径可能是 lossy 解码后的
    // 非 ASCII 文本（含 U+FFFD 等多字节字符），按字节切片会落在字符内部直接 panic。
    // 末 4 字节若等于 ASCII ".exe"，则 `len - 4` 必然是字符边界，可安全回切。
    let bytes = name.as_bytes();
    if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe") {
        name[..name.len() - 4].trim()
    } else {
        name
    }
}

/// Windows 路径可能含 `\`；在非 Windows 上 `Path::file_name` 不会按 `\` 切分。
fn image_name_from_path_str(s: &str) -> &str {
    s.rsplit(['\\', '/']).next().unwrap_or(s).trim()
}

/// 本工具自身的映像名（忽略 .exe、大小写）。
pub(crate) fn is_self_image_name(name: &str) -> bool {
    let stem = image_stem(image_name_from_path_str(name));
    stem.eq_ignore_ascii_case("workbuddy-switch") || stem.eq_ignore_ascii_case("wb-switch")
}

/// 识别 WorkBuddy / CodeBuddy 客户端映像名。
///
/// 不再只认写死的四个名字（5.13.1 改名 `WorkBuddy-app.exe` 时我们漏过一次）：
/// 以 `workbuddy` / `codebuddy` 开头（允许 `-app`、`-cn` 之类后缀）都算客户端，
/// 但排除已知的辅助进程（更新服务、分享目标、卸载/修复、crashpad、switch 自身、带空格的杂名）。
/// 禁止子串命中 workbuddy-switch；也拒绝 MyWorkBuddy 之类前缀不在开头的名字。
fn is_workbuddy_image_name(name: &str) -> bool {
    let stem = image_stem(image_name_from_path_str(name)).to_ascii_lowercase();
    if stem.is_empty() {
        return false;
    }
    const FAMILY_PREFIX: [&str; 2] = ["workbuddy", "codebuddy"];
    const HELPER_PARTS: [&str; 10] = [
        "updateservice",
        "sharetarget",
        "uninstall",
        "repair",
        "crashpad",
        "switch",
        "helper",
        "installer",
        "setup",
        // resources/workbuddy-editor-sdk-supervisor.exe：编辑器 SDK 守护，不是主客户端
        "supervisor",
    ];
    FAMILY_PREFIX.iter().any(|p| stem.starts_with(*p))
        && !HELPER_PARTS.iter().any(|bad| stem.contains(*bad))
        && !stem.contains(' ')
}

pub(crate) fn is_crashpad_helper_name(name: &str) -> bool {
    image_name_from_path_str(name)
        .to_ascii_lowercase()
        .contains("crashpad_handler")
}

/// 解析卸载项 DisplayIcon：去掉引号和可选的 `,0` 图标索引。
pub(crate) fn parse_windows_display_icon(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let path = if let Some(rest) = s.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            rest[..end].trim()
        } else {
            rest.trim().trim_matches('"').trim()
        }
    } else {
        s.trim_matches('"').trim()
    };
    let path = if let Some((p, idx)) = path.rsplit_once(',') {
        if idx.trim().parse::<i32>().is_ok() {
            p.trim().trim_matches('"').trim()
        } else {
            path
        }
    } else {
        path
    };
    if path.is_empty() {
        None
    } else {
        Some(path.to_string())
    }
}

fn windows_path(parts: &[&str]) -> PathBuf {
    PathBuf::from(parts.join("\\"))
}

/// 环境变量默认目录 + 盘符扫描候选（不访问文件系统，便于非 Windows 单测）。
fn windows_fallback_exe_candidates(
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
    let mut push_win_dir = |parts: &[&str]| {
        for name in [
            "WorkBuddy.exe",
            "WorkBuddy-app.exe",
            "WorkBuddyAI.exe",
            "WorkBuddyAI-app.exe",
            "CodeBuddy.exe",
            "CodeBuddy-app.exe",
        ] {
            let mut candidate = parts.to_vec();
            candidate.push(name);
            push(windows_path(&candidate));
        }
    };

    if let Some(local) = local_appdata.map(str::trim).filter(|s| !s.is_empty()) {
        push_win_dir(&[local, "Programs", "WorkBuddy"]);
        push_win_dir(&[local, "Programs", "WorkBuddyAI"]);
        push_win_dir(&[local, "Programs", "CodeBuddy"]);
    }
    if let Some(pf) = program_files.map(str::trim).filter(|s| !s.is_empty()) {
        push_win_dir(&[pf, "WorkBuddy"]);
        push_win_dir(&[pf, "WorkBuddyAI"]);
        push_win_dir(&[pf, "CodeBuddy"]);
    }
    if let Some(pf86) = program_files_x86.map(str::trim).filter(|s| !s.is_empty()) {
        push_win_dir(&[pf86, "WorkBuddy"]);
        push_win_dir(&[pf86, "WorkBuddyAI"]);
        push_win_dir(&[pf86, "CodeBuddy"]);
    }

    let user = username.map(str::trim).filter(|s| !s.is_empty());
    for drive in drives {
        let letter = drive.to_ascii_uppercase();
        if !letter.is_ascii_alphabetic() {
            continue;
        }
        let root = format!("{letter}:");
        if let Some(user) = user {
            push_win_dir(&[
                &root,
                "Users",
                user,
                "AppData",
                "Local",
                "Programs",
                "WorkBuddy",
            ]);
            push_win_dir(&[
                &root,
                "Users",
                user,
                "AppData",
                "Local",
                "Programs",
                "WorkBuddyAI",
            ]);
            push_win_dir(&[
                &root,
                "Users",
                user,
                "AppData",
                "Local",
                "Programs",
                "CodeBuddy",
            ]);
        }
        push_win_dir(&[&root, "Program Files", "WorkBuddy"]);
        push_win_dir(&[&root, "Program Files", "WorkBuddyAI"]);
        push_win_dir(&[&root, "Program Files", "CodeBuddy"]);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowsProcessRow {
    pub(crate) pid: u32,
    pub(crate) name: String,
    pub(crate) exe_path: Option<PathBuf>,
}

fn parse_simple_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for c in line.chars() {
        match c {
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

pub(crate) fn parse_tasklist_csv(stdout: &str) -> Vec<WindowsProcessRow> {
    stdout
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with("INFO:") {
                return None;
            }
            let cols = parse_simple_csv_line(line);
            let name = cols.first()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let pid = cols.get(1)?.trim().parse::<u32>().ok()?;
            Some(WindowsProcessRow {
                pid,
                name,
                exe_path: None,
            })
        })
        .collect()
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn parse_windows_running_pid_snapshot(
    stdout: &str,
    command_succeeded: bool,
) -> Option<HashSet<u32>> {
    if !command_succeeded {
        return None;
    }

    let data_lines = stdout.lines().filter(|line| !line.trim().is_empty()).count();
    let rows = parse_tasklist_csv(stdout);
    // An unfiltered tasklist snapshot should always contain OS process rows, even
    // after all captured PIDs exit. Empty, informational, or malformed output is
    // not proof that those PIDs exited.
    if rows.is_empty() || rows.len() != data_lines {
        return None;
    }
    Some(rows.into_iter().map(|row| row.pid).collect())
}

pub(crate) fn parse_windows_process_rows(stdout: &str) -> Vec<WindowsProcessRow> {
    stdout
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            let mut parts = line.splitn(3, '|');
            let pid = parts.next()?.trim().parse::<u32>().ok()?;
            let name = parts.next().unwrap_or("").trim().to_string();
            let path_s = parts.next().unwrap_or("").trim();
            let exe_path = if path_s.is_empty() {
                None
            } else {
                Some(PathBuf::from(path_s))
            };
            Some(WindowsProcessRow {
                pid,
                name,
                exe_path,
            })
        })
        .collect()
}

fn keep_windows_workbuddy_row(row: &WindowsProcessRow) -> bool {
    let path_s = row
        .exe_path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file_name = image_name_from_path_str(&path_s);
    if is_self_image_name(&row.name) || is_self_image_name(file_name) {
        return false;
    }
    if is_crashpad_helper_name(&row.name) || is_crashpad_helper_name(file_name) {
        return false;
    }
    is_workbuddy_image_name(&row.name) || is_workbuddy_image_name(file_name)
}

fn filter_windows_workbuddy_rows(rows: &[WindowsProcessRow]) -> Vec<WindowsProcessRow> {
    let mut out = Vec::new();
    for row in rows {
        if !keep_windows_workbuddy_row(row) {
            continue;
        }
        if out.iter().any(|r: &WindowsProcessRow| r.pid == row.pid) {
            continue;
        }
        out.push(row.clone());
    }
    out
}

fn filter_windows_workbuddy_rows_for_edition(
    rows: &[WindowsProcessRow],
    edition: Edition,
) -> Vec<WindowsProcessRow> {
    filter_windows_workbuddy_rows(rows)
        .into_iter()
        .filter(|row| {
            let path_name = row
                .exe_path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default();
            is_edition_workbuddy_exe_name(&row.name, edition)
                || is_edition_workbuddy_exe_name(&path_name, edition)
        })
        .collect()
}

#[cfg(any(target_os = "windows", test))]
const WINDOWS_TASKKILL_PID_BATCH_SIZE: usize = 64;

#[cfg(any(target_os = "windows", test))]
fn windows_taskkill_pid_batches(pids: &[u32]) -> Vec<Vec<u32>> {
    pids.chunks(WINDOWS_TASKKILL_PID_BATCH_SIZE)
        .map(|batch| batch.to_vec())
        .collect()
}

#[cfg(any(target_os = "windows", test))]
fn windows_taskkill_pid_args(pids: &[u32], force: bool) -> Vec<String> {
    let mut args = Vec::with_capacity(pids.len() * 2 + 2);
    for pid in pids {
        args.push("/PID".to_string());
        args.push(pid.to_string());
    }
    args.push("/T".to_string());
    if force {
        args.push("/F".to_string());
    }
    args
}

#[cfg(any(target_os = "windows", test))]
fn windows_remaining_timeout_secs(deadline: Instant, now: Instant, cap_secs: u64) -> u64 {
    if now >= deadline {
        0
    } else {
        deadline.duration_since(now).as_secs().min(cap_secs)
    }
}

fn parse_windows_registry_path_lines(stdout: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let Some(parsed) = parse_windows_display_icon(line) else {
            continue;
        };
        let name = image_name_from_path_str(&parsed);
        if is_self_image_name(name) {
            continue;
        }
        if !name.is_empty() && !is_workbuddy_image_name(name) {
            continue;
        }
        let pb = PathBuf::from(parsed);
        if !out.iter().any(|e| e == &pb) {
            out.push(pb);
        }
    }
    out
}

/// A hidden directory under `versions/` is an updater staging area, not an install.
#[cfg(any(target_os = "windows", test))]
fn is_staging_version_path(path: &Path) -> bool {
    let components: Vec<_> = path.components().collect();
    components.windows(2).any(|pair| {
        pair[0]
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("versions")
            && pair[1].as_os_str().to_string_lossy().starts_with('.')
    })
}

/// 路径最后一段必须是 WorkBuddy/CodeBuddy 映像名（忽略 .exe）。
fn is_workbuddy_exe_file_name(path: &Path) -> bool {
    let owned = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| image_name_from_path_str(&path.to_string_lossy()).to_string());
    is_workbuddy_image_name(&owned)
}

/// Whether an executable path belongs to the requested WorkBuddy edition.
/// The shared discovery cache can contain either edition, so launchers must filter it.
fn is_edition_workbuddy_exe_name(name: &str, edition: Edition) -> bool {
    let stem = image_stem(image_name_from_path_str(name)).to_ascii_lowercase();
    match edition {
        Edition::Domestic => matches!(stem.as_str(), "workbuddy" | "workbuddy-app"),
        Edition::International => matches!(stem.as_str(), "workbuddyai" | "workbuddyai-app"),
    }
}

fn is_edition_workbuddy_exe_path(path: &Path, edition: Edition) -> bool {
    is_edition_workbuddy_exe_name(&path.to_string_lossy(), edition)
}

#[cfg(target_os = "windows")]
fn is_existing_workbuddy_exe(path: &Path) -> bool {
    path.is_file() && is_workbuddy_exe_file_name(path) && !is_staging_version_path(path)
}

/// 记住已存在的 exe；缓存已是同一路径则不重复写。
#[cfg(target_os = "windows")]
fn persist_workbuddy_exe(path: &Path) {
    if !is_existing_workbuddy_exe(path) {
        return;
    }
    if config::load_workbuddy_exe_cache().as_deref() == Some(path) {
        return;
    }
    let _ = config::save_workbuddy_exe_cache(path);
}

/// Windows：执行 PowerShell 并取 stdout。
#[cfg(target_os = "windows")]
pub(crate) fn ps_output(script: &str, timeout_secs: u64) -> Option<String> {
    // Windows PowerShell 5.1 重定向 stdout 时默认用系统 OEM 代码页（简中为 GBK），
    // 中文进程名/路径会被 from_utf8_lossy 解成 U+FFFD。先切换子进程输出编码为 UTF-8。
    let wrapped = format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; {script}"
    );
    let out = run_cmd_timeout(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", &wrapped],
        timeout_secs,
    )?;
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_tasklist_image_rows(image: &str) -> Vec<WindowsProcessRow> {
    let filter = format!("IMAGENAME eq {image}");
    let Some(out) = run_cmd_timeout("tasklist", &["/FI", &filter, "/FO", "CSV", "/NH"], 5) else {
        return Vec::new();
    };
    parse_tasklist_csv(&String::from_utf8_lossy(&out.stdout))
}

/// 精确映像名收集 WorkBuddy/CodeBuddy PID，排除本工具、自身 PID 与 crashpad。
#[cfg(target_os = "windows")]
fn windows_workbuddy_process_rows(timeout_secs: u64) -> Option<Vec<WindowsProcessRow>> {
    let self_pid = std::process::id();
    // 全量枚举后在 Rust 里按「家族前缀」过滤 —— 以后客户端再改名也不用改代码。
    // tasklist 全量输出一次 (~0.3s) 比四次 /FI 过滤还快。
    if timeout_secs == 0 {
        return None;
    }
    let out = run_cmd_timeout("tasklist", &["/FO", "CSV", "/NH"], timeout_secs.min(5))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    // A failed or malformed discovery snapshot must not be treated as "no process".
    parse_windows_running_pid_snapshot(&stdout, out.status.success())?;
    let rows = parse_tasklist_csv(&stdout);
    Some(
        filter_windows_workbuddy_rows(&rows)
            .into_iter()
            .filter(|r| r.pid != self_pid)
            .collect(),
    )
}

#[cfg(target_os = "windows")]
fn windows_running_pid_snapshot(timeout_secs: u64) -> Option<HashSet<u32>> {
    let out = run_cmd_timeout("tasklist", &["/FO", "CSV", "/NH"], timeout_secs)?;
    parse_windows_running_pid_snapshot(&String::from_utf8_lossy(&out.stdout), out.status.success())
}

#[cfg(any(target_os = "windows", test))]
fn remaining_windows_pids(pids: &[u32], running: &HashSet<u32>) -> Vec<u32> {
    pids.iter()
        .copied()
        .filter(|pid| running.contains(pid))
        .collect()
}

#[cfg(target_os = "windows")]
pub(crate) fn wait_windows_pids_gone(pids: &[u32], timeout: Duration) -> Vec<u32> {
    if pids.is_empty() {
        return Vec::new();
    }
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return pids.to_vec();
        }
        // `tasklist /FI "PID eq …"` once per PID made a renderer-heavy WorkBuddy
        // shutdown scale as N × tasklist startup latency and could exceed the caller's
        // timeout by minutes. Take one process snapshot per poll and test all PIDs in
        // memory; failed, non-success, empty, or malformed snapshots conservatively
        // keep the captured PIDs alive.
        let snapshot_secs = windows_remaining_timeout_secs(deadline, now, 5);
        if snapshot_secs == 0 {
            return pids.to_vec();
        }
        let alive = match windows_running_pid_snapshot(snapshot_secs) {
            Some(running) => remaining_windows_pids(pids, &running),
            None => pids.to_vec(),
        };
        let now = Instant::now();
        if alive.is_empty() || now >= deadline {
            return alive;
        }
        let remaining = deadline.duration_since(now);
        std::thread::sleep(remaining.min(Duration::from_millis(500)));
    }
}

#[cfg(target_os = "windows")]
fn run_windows_taskkill_batches(pids: &[u32], force: bool, deadline: Instant) {
    for batch in windows_taskkill_pid_batches(pids) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        // `run_cmd_timeout` accepts whole seconds. Stop rather than starting a
        // one-second command when less than one second remains, so batches cannot
        // multiply the caller's shutdown deadline.
        let timeout_secs = windows_remaining_timeout_secs(deadline, now, 10);
        if timeout_secs == 0 {
            break;
        }
        let owned = windows_taskkill_pid_args(&batch, force);
        let args: Vec<&str> = owned.iter().map(String::as_str).collect();
        let _ = run_cmd_timeout("taskkill", &args, timeout_secs);
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn existing_windows_drives() -> Vec<char> {
    ('A'..='Z')
        .filter(|c| Path::new(&format!(r"{c}:\")).exists())
        .collect()
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_running_workbuddy_exes() -> Vec<PathBuf> {
    let script = "Get-Process -ErrorAction SilentlyContinue | \
         ForEach-Object { $p = ''; try { $p = $_.Path } catch {}; '{0}|{1}|{2}' -f $_.Id, $_.ProcessName, $p }";
    let Some(stdout) = ps_output(script, 5) else { return Vec::new() };
    filter_windows_workbuddy_rows(&parse_windows_process_rows(&stdout))
        .into_iter()
        .filter_map(|row| row.exe_path)
        .filter(|path| is_existing_workbuddy_exe(path))
        .collect()
}

#[cfg(target_os = "windows")]
fn windows_running_workbuddy_exe_for(edition: Edition) -> Option<PathBuf> {
    let script = "Get-Process -ErrorAction SilentlyContinue | \
         ForEach-Object { $p = ''; try { $p = $_.Path } catch {}; '{0}|{1}|{2}' -f $_.Id, $_.ProcessName, $p }";
    let stdout = ps_output(script, 5)?;
    for row in filter_windows_workbuddy_rows(&parse_windows_process_rows(&stdout)) {
        if let Some(path) = row.exe_path {
            if is_existing_workbuddy_exe(&path) && is_edition_workbuddy_exe_path(&path, edition) {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_registry_exe_candidates() -> Vec<PathBuf> {
    let script = r#"
$ErrorActionPreference = 'SilentlyContinue'
$out = @()
$appNames = @('WorkBuddy.exe','WorkBuddy-app.exe','WorkBuddyAI.exe','WorkBuddyAI-app.exe','CodeBuddy.exe','CodeBuddy-app.exe')
$appHives = @(
  'HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths',
  'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths',
  'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\App Paths'
)
foreach ($hive in $appHives) {
  foreach ($n in $appNames) {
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
    if ($dnl -notmatch 'WorkBuddy|CodeBuddy') { return }
    $icon = $_.GetValue('DisplayIcon')
    if ($icon) { $out += [string]$icon }
    $loc = $_.GetValue('InstallLocation')
    if ($loc) {
      $out += [string](Join-Path $loc 'WorkBuddy.exe')
      $out += [string](Join-Path $loc 'CodeBuddy.exe')
    }
  }
}
$out | ForEach-Object { $_ }
"#;
    let Some(stdout) = ps_output(script, 8) else {
        return Vec::new();
    };
    parse_windows_registry_path_lines(&stdout)
}

/// 5.13.1 起安装目录是 `versions/<ver>/WorkBuddy-app.exe`（根目录只剩启动器）。
/// 按版本号从大到小扫各安装根，补出可执行文件候选。
#[cfg(target_os = "windows")]
fn windows_versioned_exe_candidates() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let base = PathBuf::from(local);
        roots.push(base.join("Programs").join("WorkBuddy"));
        roots.push(base.join("Programs").join("CodeBuddy"));
        roots.push(base.join("Programs").join("WorkBuddyAI"));
    }
    if let Ok(pf) = std::env::var("PROGRAMFILES") {
        let base = PathBuf::from(pf);
        roots.push(base.join("WorkBuddy"));
        roots.push(base.join("CodeBuddy"));
        roots.push(base.join("WorkBuddyAI"));
    }
    for drive in existing_windows_drives() {
        for name in ["WorkBuddy", "WorkBuddyAI", "CodeBuddy"] {
            roots.push(PathBuf::from(format!("{drive}:\\AdobeAll\\{name}")));
        }
    }
    windows_versioned_exe_candidates_in(&roots)
}

#[cfg(any(target_os = "windows", test))]
fn windows_versioned_exe_candidates_in(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for root in roots {
        let Ok(rd) = std::fs::read_dir(root.join("versions")) else {
            continue;
        };
        let mut vers: Vec<(Vec<u64>, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || !e.path().is_dir() {
                    return None;
                }
                let key = name
                    .split(|c: char| !c.is_ascii_digit())
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse::<u64>().ok())
                    .collect::<Vec<u64>>();
                (!key.is_empty()).then(|| (key, e.path()))
            })
            .collect();
        vers.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        for (_, dir) in vers.into_iter().rev() {
            for name in [
                "WorkBuddy-app.exe",
                "WorkBuddyAI-app.exe",
                "CodeBuddy-app.exe",
                "WorkBuddy.exe",
                "WorkBuddyAI.exe",
                "CodeBuddy.exe",
            ] {
                let p = dir.join(name);
                if p.is_file() && !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    out
}

/// Windows：动态查找 WorkBuddy 可执行文件路径。
///
/// 顺序：运行中进程 Path → 上次成功路径缓存 → 注册表 App Paths / Uninstall
/// （含 WOW6432Node、DisplayIcon）→ LOCALAPPDATA/Program Files 与各盘符常见目录。
/// 命中且文件存在则写入缓存；缓存指向丢失文件则丢弃。
#[cfg(target_os = "windows")]
pub fn windows_workbuddy_exe_path() -> Option<PathBuf> {
    if let Some(p) = windows_running_workbuddy_exes().into_iter().next() {
        persist_workbuddy_exe(&p);
        return Some(p);
    }

    if let Some(cached) = config::load_workbuddy_exe_cache() {
        if is_existing_workbuddy_exe(&cached) {
            return Some(cached);
        }
        config::clear_workbuddy_exe_cache();
    }

    for p in windows_registry_exe_candidates() {
        if is_existing_workbuddy_exe(&p) {
            persist_workbuddy_exe(&p);
            return Some(p);
        }
    }

    // 5.13.1+ 版本化布局：`<安装根>/versions/<ver>/WorkBuddy-app.exe`。
    // 注册表/缓存可能指向根目录的启动器或旧路径，这里直接扫各版本目录。
    for p in windows_versioned_exe_candidates() {
        if is_existing_workbuddy_exe(&p) {
            persist_workbuddy_exe(&p);
            return Some(p);
        }
    }

    let local = std::env::var("LOCALAPPDATA").ok();
    let pf = std::env::var("PROGRAMFILES").ok();
    let pf86 = std::env::var("PROGRAMFILES(X86)").ok();
    let user = std::env::var("USERNAME").ok();
    let drives = existing_windows_drives();
    let candidates = windows_fallback_exe_candidates(
        local.as_deref(),
        pf.as_deref(),
        pf86.as_deref(),
        user.as_deref(),
        &drives,
    );
    for p in candidates {
        if is_existing_workbuddy_exe(&p) {
            persist_workbuddy_exe(&p);
            return Some(p);
        }
    }
    None
}

/// Windows：按版本查找可执行文件，不复用另一版本的路径缓存。
#[cfg(target_os = "windows")]
pub fn windows_workbuddy_exe_path_for(edition: Edition) -> Option<PathBuf> {
    if let Some(path) = windows_running_workbuddy_exe_for(edition) {
        persist_workbuddy_exe(&path);
        return Some(path);
    }

    if let Some(cached) = config::load_workbuddy_exe_cache() {
        if is_existing_workbuddy_exe(&cached) && is_edition_workbuddy_exe_path(&cached, edition) {
            return Some(cached);
        }
    }

    for path in windows_registry_exe_candidates()
        .into_iter()
        .chain(windows_versioned_exe_candidates())
    {
        if is_existing_workbuddy_exe(&path) && is_edition_workbuddy_exe_path(&path, edition) {
            persist_workbuddy_exe(&path);
            return Some(path);
        }
    }

    let local = std::env::var("LOCALAPPDATA").ok();
    let pf = std::env::var("PROGRAMFILES").ok();
    let pf86 = std::env::var("PROGRAMFILES(X86)").ok();
    let user = std::env::var("USERNAME").ok();
    let drives = existing_windows_drives();
    for path in windows_fallback_exe_candidates(
        local.as_deref(),
        pf.as_deref(),
        pf86.as_deref(),
        user.as_deref(),
        &drives,
    ) {
        if is_existing_workbuddy_exe(&path) && is_edition_workbuddy_exe_path(&path, edition) {
            persist_workbuddy_exe(&path);
            return Some(path);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// macOS：进程枚举 / 关闭 / 启动 / app 路径动态探测
//
// 本地不变量（对齐 Windows 进程契约的自我约束，注释只描述本地规则）：
// - 一律用 `ps -axo pid=,args=` 全量输出，在 Rust 内做**大小写敏感**子串匹配；
//   不直接裸用 pgrep/pkill 字符串（pgrep -f 是大小写不敏感子串匹配，会把命令行
//   里恰好引用路径的无关进程一并命中，实测不可靠）。
// - 排除自身 pid 与 args 含 wb-switch / workbuddy-switch 的 PID（自排除）。
// - 「主进程（GUI）」= argv 含 `<app>/Contents/MacOS/`，仅用于 footer「运行中」
//   语义与启动成功校验；「包内任意进程」= argv 含 `<app>`（含 Contents/MacOS 与
//   Contents/Resources 下的守护子进程），用于 close 的最终清杀与 launch 前的保险
//   清杀（释放目标应用持有的 single-instance launcher 位）。
// - 包内清杀只按 PID 枚举后 `kill -9 <pid>...` 批量，不按名称子串匹配。
// ---------------------------------------------------------------------------

/// 优雅退出用的目标 bundle id（实测正确 id；曾用/错误 id 不是它）。
#[cfg(target_os = "macos")]
const MACOS_QUIT_BUNDLE_ID: &str = "com.tencent.workbuddy.mac";

/// 主进程层字面量回退（路径探测失败时使用）。
#[cfg(target_os = "macos")]
const MACOS_MAIN_LITERAL_SUFFIXES: [&str; 2] = [
    "WorkBuddy.app/Contents/MacOS",
    "CodeBuddy.app/Contents/MacOS",
];

/// 包内层字面量回退（含全小写变体，防用户把 .app 目录改名为小写）。
#[cfg(target_os = "macos")]
const MACOS_BUNDLE_LITERAL_NAMES: [&str; 4] = [
    "WorkBuddy.app",
    "CodeBuddy.app",
    "workbuddy.app",
    "codebuddy.app",
];

/// 解析单行 `ps -axo pid=,args=` 输出为 (pid, args)。
/// ps 输出 pid 列无表头、可能带前导空格，args 保留原始大小写。
#[cfg(target_os = "macos")]
pub(crate) fn parse_ps_row(line: &str) -> Option<(u32, String)> {
    let line = line.trim_start();
    if line.is_empty() {
        return None;
    }
    let split = line.find(|c: char| c.is_whitespace())?;
    let (pid_s, rest) = line.split_at(split);
    let pid = pid_s.trim().parse::<u32>().ok()?;
    let args = rest.trim();
    if args.is_empty() {
        return None;
    }
    Some((pid, args.to_string()))
}

/// args 是否命中任一大小写敏感子串模式。
#[cfg(target_os = "macos")]
fn ps_row_matches_any(args: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|p| args.contains(p.as_str()))
}

/// 从 `ps -axo pid=,args=` 全量输出中收集命中模式的 (pid, args)。
/// 过滤：排除自身 pid；排除 args 含 wb-switch / workbuddy-switch 的 PID。
/// 结果按 pid 去重。残留误杀面仅剩「用户进程的 args 主动引用目标 .app 路径」
/// 这一刻意场景（对齐 Windows 契约记录的残余风险）。
#[cfg(target_os = "macos")]
pub(crate) fn filter_ps_rows(stdout: &str, patterns: &[String], self_pid: u32) -> Vec<(u32, String)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for line in stdout.lines() {
        let Some((pid, args)) = parse_ps_row(line) else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        if args.contains("wb-switch") || args.contains("workbuddy-switch") {
            continue;
        }
        if !ps_row_matches_any(&args, patterns) {
            continue;
        }
        if seen.insert(pid) {
            out.push((pid, args));
        }
    }
    out
}

/// 主进程层匹配模式：解析到 app 路径时用 `<app>/Contents/MacOS`；
/// 探测失败回退字面量（含 CodeBuddy 变体）。纯函数。
#[cfg(target_os = "macos")]
fn macos_main_patterns(resolved_app: Option<&Path>) -> Vec<String> {
    match resolved_app {
        Some(app) => vec![format!("{}/Contents/MacOS", app.display())],
        None => MACOS_MAIN_LITERAL_SUFFIXES
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

/// 包内层匹配模式：解析到 app 路径时用其完整路径；探测失败回退字面量
/// （WorkBuddy/CodeBuddy 及全小写变体）。纯函数。
#[cfg(target_os = "macos")]
fn macos_bundle_patterns(resolved_app: Option<&Path>) -> Vec<String> {
    match resolved_app {
        Some(app) => vec![app.display().to_string()],
        None => MACOS_BUNDLE_LITERAL_NAMES
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

#[cfg(target_os = "macos")]
fn ps_all_rows() -> String {
    match run_cmd_timeout("ps", &["-axo", "pid=,args="], 5) {
        Some(out) => String::from_utf8_lossy(&out.stdout).into_owned(),
        None => String::new(),
    }
}

/// 按模式枚举命中进程（含自排除），去重后返回 (pid, args)。
#[cfg(target_os = "macos")]
pub(crate) fn macos_rows_by_patterns(patterns: &[String]) -> Vec<(u32, String)> {
    filter_ps_rows(&ps_all_rows(), patterns, std::process::id())
}

/// 按模式枚举命中 PID（含自排除）。
#[cfg(target_os = "macos")]
pub(crate) fn macos_pids_by_patterns(patterns: &[String]) -> Vec<u32> {
    macos_rows_by_patterns(patterns)
        .into_iter()
        .map(|(pid, _)| pid)
        .collect()
}

/// 从主进程 argv 提取 `.app` bundle 路径。
/// argv 形如 `<dir>/<Name>.app/Contents/MacOS/<binary>`，取首个 `.app/Contents/MacOS`
/// 出现位置、截到 `.app` 结尾。shell 调用层保持薄，不做复杂解析。
#[cfg(target_os = "macos")]
pub(crate) fn extract_app_bundle_from_args(args: &str) -> Option<PathBuf> {
    let idx = args.find(".app/Contents/MacOS")?;
    let path = &args[..idx + 4]; // 含 `.app`
    if path.is_empty() {
        None
    } else {
        Some(PathBuf::from(path))
    }
}

/// macOS app bundle 谓词：目录存在且含 Contents/Info.plist。
#[cfg(target_os = "macos")]
pub(crate) fn is_app_bundle(path: &Path) -> bool {
    path.is_dir() && path.join("Contents").join("Info.plist").is_file()
}

/// 常见安装位置候选：/Applications、~/Applications × WorkBuddy/CodeBuddy。
/// 纯函数（不访问文件系统），供探测与单测复用。
#[cfg(target_os = "macos")]
fn app_bundle_candidates(home: &Path) -> Vec<PathBuf> {
    let home_apps = home.join("Applications");
    let bases = [Path::new("/Applications"), home_apps.as_path()];
    let mut out = Vec::new();
    for base in bases {
        for name in ["WorkBuddy.app", "CodeBuddy.app"] {
            let p = base.join(name);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// 命中即写缓存；已是同一路径则不重复写（mac 判 app bundle 目录）。
#[cfg(target_os = "macos")]
fn persist_macos_app_cache(path: &Path) {
    if !is_app_bundle(path) {
        return;
    }
    if config::load_workbuddy_exe_cache().as_deref() == Some(path) {
        return;
    }
    let _ = config::save_workbuddy_exe_cache(path);
}

/// 运行中主进程路径探测：扫主进程层字面量命中行，提取 `.app` 并校验为 bundle。
#[cfg(target_os = "macos")]
fn macos_running_app_path() -> Option<PathBuf> {
    let patterns = macos_main_patterns(None);
    for (_pid, args) in macos_rows_by_patterns(&patterns) {
        if let Some(p) = extract_app_bundle_from_args(&args) {
            if is_app_bundle(&p) {
                return Some(p);
            }
        }
    }
    None
}

/// mdfind 按 bundle id 探测应用路径（Spotlight 不可用/未命中则静默跳过）。
#[cfg(target_os = "macos")]
fn macos_mdfind_app_path() -> Option<PathBuf> {
    let query = format!("kMDItemCFBundleIdentifier == '{}'c", MACOS_QUIT_BUNDLE_ID);
    let out = run_cmd_timeout("mdfind", &[query.as_str()], 5)?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(PathBuf::from)
}

/// macOS app 路径动态探测（对齐 Windows 契约风格）。
///
/// 顺序：运行中主进程 → 缓存（mac 判 app bundle 目录）→ 常见位置
/// （/Applications、~/Applications × WorkBuddy/CodeBuddy）→ mdfind bundle id。
/// 命中即写缓存；缓存指向已不存在的 bundle 则丢弃并继续。
/// 全部失败返回 None，由调用方决定默认路径 / 字面量回退。
#[cfg(target_os = "macos")]
fn macos_workbuddy_app_path_resolved() -> Option<PathBuf> {
    if let Some(p) = macos_running_app_path() {
        persist_macos_app_cache(&p);
        return Some(p);
    }
    if let Some(cached) = config::load_workbuddy_exe_cache() {
        if is_app_bundle(&cached) {
            return Some(cached);
        }
        config::clear_workbuddy_exe_cache();
    }
    let home = config::home_dir();
    for p in app_bundle_candidates(&home) {
        if is_app_bundle(&p) {
            persist_macos_app_cache(&p);
            return Some(p);
        }
    }
    if let Some(p) = macos_mdfind_app_path() {
        if is_app_bundle(&p) {
            persist_macos_app_cache(&p);
            return Some(p);
        }
    }
    None
}

/// macOS：解析 WorkBuddy app 路径；全部失败回退默认 `/Applications/WorkBuddy.app`
/// （供启动失败文案与包模式回退使用，与改造前的默认值等价）。
#[cfg(target_os = "macos")]
pub fn macos_workbuddy_app_path() -> PathBuf {
    macos_workbuddy_app_path_resolved()
        .unwrap_or_else(|| PathBuf::from("/Applications/WorkBuddy.app"))
}

/// `kill -9` 按 PID 批量强杀；不按字符串匹配。失败仅打日志。
#[cfg(target_os = "macos")]
pub(crate) fn kill_macos_pids(pids: &[u32]) {
    if pids.is_empty() {
        return;
    }
    let owned: Vec<String> = std::iter::once("-9".to_string())
        .chain(pids.iter().map(|pid| pid.to_string()))
        .collect();
    let args: Vec<&str> = owned.iter().map(|s| s.as_str()).collect();
    match run_cmd_timeout("kill", &args, 10) {
        Some(out) if !out.status.success() => {
            eprintln!(
                "[process] kill -9 failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        None => eprintln!("[process] kill -9 timed out"),
        _ => {}
    }
}

/// 轮询等待「按模式命中」的进程集合为空；超时返回仍存活的 pid。
#[cfg(target_os = "macos")]
pub(crate) fn wait_macos_patterns_empty(patterns: &[String], timeout: Duration) -> Vec<u32> {
    if patterns.is_empty() {
        return Vec::new();
    }
    let deadline = Instant::now() + timeout;
    loop {
        let alive = macos_pids_by_patterns(patterns);
        if alive.is_empty() || Instant::now() >= deadline {
            return alive;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// 轮询等待「主进程层」消失；超时返回是否已消失。语义同 `wait_process_gone`，
/// 但使用显式主进程模式，避免每轮重新解析 app 路径。
#[cfg(target_os = "macos")]
pub(crate) fn wait_macos_main_gone(main_patterns: &[String], timeout: Duration) -> bool {
    wait_macos_patterns_empty(main_patterns, timeout).is_empty()
}

/// 关闭 WorkBuddy（macOS）：
/// 1) 用正确 bundle id 发 osascript 优雅退出（失败不阻塞）；
/// 2) 给主进程一段优雅窗口（≤8s）消失；
/// 3) 清杀「包内任意进程」残留（含 Contents/Resources 下守护子进程），释放
///    single-instance launcher 位；
/// 4) 轮询包内集合为空；仍残留则报错（含手动 kill 提示）。
///
/// 注意：**不**以「主进程不在」做早退 —— 仅守护子进程存活的场景必须执行清杀。
#[cfg(target_os = "macos")]
fn close_workbuddy_macos(timeout_secs: i64) -> Result<(), String> {
    let started = Instant::now();
    let timeout = Duration::from_secs(timeout_secs.max(1) as u64);
    let resolved = macos_workbuddy_app_path_resolved();
    let main_patterns = macos_main_patterns(resolved.as_deref());
    let bundle_patterns = macos_bundle_patterns(resolved.as_deref());
    let remaining = || timeout.saturating_sub(started.elapsed()).max(Duration::from_millis(100));

    // 1) 优雅退出
    let quit_script = format!("quit app id \"{MACOS_QUIT_BUNDLE_ID}\"");
    let quit = run_cmd_timeout("osascript", &["-e", quit_script.as_str()], 10);
    match quit {
        Some(out) if !out.status.success() => {
            eprintln!(
                "[close] osascript quit failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        None => eprintln!("[close] osascript quit timed out"),
        _ => {}
    }

    // 2) 优雅窗口等待主进程消失
    let graceful = Duration::from_secs(8).min(remaining());
    let main_graceful = wait_macos_main_gone(&main_patterns, graceful);
    if !main_graceful {
        eprintln!("[close] graceful quit not effective, forcing bundle kill…");
    }

    // 3) 清杀包内残留（主进程 + 守护子进程）
    let bundle_pids = macos_pids_by_patterns(&bundle_patterns);
    if !bundle_pids.is_empty() {
        eprintln!("[close] killing {} bundle process(es)…", bundle_pids.len());
        kill_macos_pids(&bundle_pids);
    }

    // 4) 等包内集合为空（剩余预算）
    let leftover = wait_macos_patterns_empty(&bundle_patterns, remaining());
    if leftover.is_empty() {
        return Ok(());
    }
    let pids: Vec<String> = leftover.iter().map(|pid| pid.to_string()).collect();
    Err(format!(
        "WorkBuddy 进程无法完全关闭（残留进程: {}）。请手动执行: kill -9 {}",
        pids.join(", "),
        pids.join(" ")
    ))
}

/// 启动存活校验：500ms 轮询，总上限 ~30s。
/// - 主进程从未出现 → 超时 Err；
/// - 出现后持续存活 ≥10s → Ok；
/// - 出现过但随后消失（目标应用单例锁秒退特征 ~2s）→ 立即 Err。
///
/// progress 可选：出现/确认阶段推送心跳，避免"正在启动…"长时间静默被误判卡死。
#[cfg(target_os = "macos")]
fn validate_macos_startup(app: &Path, progress: Option<&dyn Fn(&str)>) -> Result<(), String> {
    let say = |msg: &str| {
        if let Some(p) = progress {
            p(msg);
        }
    };
    let main_patterns = macos_main_patterns(Some(app));
    let deadline = Instant::now() + Duration::from_secs(30);
    let sustain = Duration::from_secs(10);
    let beat_every = Duration::from_secs(2);
    let mut seen_at: Option<Instant> = None;
    let mut last_beat: Option<Instant> = None;
    while Instant::now() < deadline {
        let now = Instant::now();
        let alive = !macos_pids_by_patterns(&main_patterns).is_empty();
        if alive {
            match seen_at {
                None => {
                    seen_at = Some(now);
                    say("WorkBuddy 窗口已出现，正在确认稳定运行…");
                }
                Some(start) => {
                    if now.duration_since(start) >= sustain {
                        say("WorkBuddy 已确认运行。");
                        return Ok(());
                    }
                    // 心跳：出现后每 ~2s 推一次（首拍从 ~2s 起，不推 0s），
                    // 进度平滑又不至于每 500ms 刷屏
                    let since_seen = now.duration_since(start);
                    let due = since_seen >= beat_every
                        && last_beat
                            .map(|b| now.duration_since(b) >= beat_every)
                            .unwrap_or(true);
                    if due {
                        last_beat = Some(now);
                        say(&format!(
                            "已稳定运行 {}s / 10s…",
                            since_seen.as_secs()
                        ));
                    }
                }
            }
        } else if seen_at.is_some() {
            return Err(
                "WorkBuddy 启动后立即退出，疑似残留单例锁。请手动打开一次 WorkBuddy 后再试。"
                    .to_string(),
            );
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(format!(
        "WorkBuddy 启动超时，未能确认运行（路径: {}）。请手动打开排查。",
        app.display()
    ))
}

/// 启动 WorkBuddy（macOS）：路径存在性检查 → 保险清杀包内残留 → open -n -a
/// → 轮询确认主进程出现且持续存活（覆盖单例锁导致秒退的场景）。
///
/// progress 可选：清杀/启动/存活确认阶段推送心跳（见 `validate_macos_startup`）。
#[cfg(target_os = "macos")]
fn launch_workbuddy_macos(progress: Option<&dyn Fn(&str)>) -> Result<(), String> {
    let say = |msg: &str| {
        if let Some(p) = progress {
            p(msg);
        }
    };
    let app = macos_workbuddy_app_path();
    if !is_app_bundle(&app) {
        return Err(format!(
            "未找到 WorkBuddy 应用（尝试路径: {}）。请先手动打开一次 WorkBuddy 后重试。",
            app.display()
        ));
    }

    // 保险清杀：包内残留（如持锁守护）非空则 kill -9 全部并等到空（5s）。
    let bundle_patterns = macos_bundle_patterns(Some(&app));
    let bundle_pids = macos_pids_by_patterns(&bundle_patterns);
    if !bundle_pids.is_empty() {
        say("正在清理残留进程…");
        kill_macos_pids(&bundle_pids);
        let _ = wait_macos_patterns_empty(&bundle_patterns, Duration::from_secs(5));
    }

    // open -n -a <app>：同步执行并检查退出码
    say("正在启动 WorkBuddy…");
    let app_lossy = app.to_string_lossy();
    let open = run_cmd_timeout("open", &["-n", "-a", app_lossy.as_ref()], 10);
    match open {
        Some(out) if out.status.success() => {}
        Some(out) => {
            let reason = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let reason = if reason.is_empty() {
                format!("open 退出码 {}", out.status.code().unwrap_or(-1))
            } else {
                reason
            };
            return Err(format!("启动 WorkBuddy 失败: {reason}（路径: {}）", app.display()));
        }
        None => {
            return Err(format!(
                "启动 WorkBuddy 失败: open 超时（路径: {}）",
                app.display()
            ));
        }
    }

    validate_macos_startup(&app, progress)
}

/// WorkBuddy 是否在运行。
pub fn is_workbuddy_running() -> bool {
    #[cfg(target_os = "macos")]
    {
        // footer 语义 = GUI 主进程在运行：仅包内守护子进程存活不算运行中。
        // 使用解析出的主进程模式，解析失败回退字面量。
        let resolved = macos_workbuddy_app_path_resolved();
        let patterns = macos_main_patterns(resolved.as_deref());
        !macos_pids_by_patterns(&patterns).is_empty()
    }
    #[cfg(target_os = "windows")]
    {
        windows_workbuddy_process_rows(5)
            .map(|rows| !rows.is_empty())
            .unwrap_or(true)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        match cmd_builder("pgrep").args(["-f", "workbuddy"]).output() {
            Ok(out) => out.status.success() && !out.stdout.is_empty(),
            Err(_) => false,
        }
    }
}

/// 轮询等待 WorkBuddy 进程全部退出，返回是否已退出。对照 `_wait_process_gone`。
pub fn wait_process_gone(timeout_secs: f64) -> bool {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout_secs);
    while Instant::now() < deadline {
        if !is_workbuddy_running() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    !is_workbuddy_running()
}

/// 关闭 WorkBuddy：优雅退出 → 超时后强杀 → 确认进程消失。对照 `close_workbuddy`。
/// Windows 按客户端档位筛选进程；其他平台保留现有关闭策略。
pub fn close_workbuddy(edition: Edition, timeout_secs: i64) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        close_workbuddy_windows(edition, timeout_secs)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = edition;
        close_workbuddy_macos(timeout_secs)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = edition;
        if !is_workbuddy_running() {
            return Ok(());
        }
        let _ = run_cmd_timeout("pkill", &["-15", "-f", "workbuddy"], 10);
        if wait_process_gone((timeout_secs.min(5)) as f64) {
            return Ok(());
        }
        let _ = run_cmd_timeout("pkill", &["-9", "-f", "workbuddy"], 10);
        if wait_process_gone(timeout_secs as f64) {
            return Ok(());
        }
        return Err("WorkBuddy 进程无法关闭，请手动结束 workbuddy 进程".to_string());
    }
}

/// 按已捕获的 PID 关闭进程树；每次 taskkill 使用有界的多个 `/PID` 参数，
/// 不按映像名扩大关闭范围。
#[cfg(target_os = "windows")]
fn close_workbuddy_windows(edition: Edition, timeout_secs: i64) -> Result<(), String> {
    let started = Instant::now();
    let timeout = Duration::from_secs(timeout_secs.max(1) as u64);
    let deadline = started + timeout;
    let discovery_timeout = windows_remaining_timeout_secs(deadline, Instant::now(), 5);
    let rows = if discovery_timeout == 0 {
        None
    } else {
        windows_workbuddy_process_rows(discovery_timeout)
    };
    let Some(rows) = rows else {
        return Err("无法确认 WorkBuddy 进程状态，请手动结束 WorkBuddy/CodeBuddy 进程".to_string());
    };
    if rows.is_empty() {
        return Ok(());
    }
    // 🔴 只关目标档位：windows_workbuddy_process_rows 用家族前缀（workbuddy/codebuddy）
    // 抓 PID，会把 WorkBuddyAI 一起抓进来，切国内版时误杀国际版。这里按 edition 再过滤一层。
    let rows = filter_windows_workbuddy_rows_for_edition(&rows, edition);
    if rows.is_empty() {
        return Ok(());
    }
    let pids: Vec<u32> = rows.iter().map(|r| r.pid).collect();
    let graceful_deadline = started + Duration::from_secs(8).min(timeout);

    run_windows_taskkill_batches(&pids, false, graceful_deadline);
    let now = Instant::now();
    let grace_remaining = if now >= graceful_deadline {
        Duration::from_secs(0)
    } else {
        graceful_deadline.duration_since(now)
    };
    let remaining = wait_windows_pids_gone(&pids, grace_remaining);
    if remaining.is_empty() {
        return Ok(());
    }

    run_windows_taskkill_batches(&remaining, true, deadline);
    let now = Instant::now();
    let rest = if now >= deadline {
        Duration::from_secs(0)
    } else {
        deadline.duration_since(now)
    };
    let leftover = wait_windows_pids_gone(&remaining, rest);
    if leftover.is_empty() {
        return Ok(());
    }
    Err("WorkBuddy 进程无法关闭，请手动结束 WorkBuddy/CodeBuddy 进程".to_string())
}

/// 启动 WorkBuddy。失败返回可读错误。对照 `launch_workbuddy`。
///
/// progress 可选：macOS 启动与存活确认阶段推送心跳（避免界面长时间静默）；
/// Windows/Linux 分支忽略该参数。
pub fn launch_workbuddy(progress: Option<&dyn Fn(&str)>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        launch_workbuddy_macos(progress)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = progress;
        let app = auth_file::workbuddy_app_path_for(Edition::Domestic);
        #[cfg(target_os = "windows")]
        {
            let exe = if app
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            {
                app.clone()
            } else {
                // 启动器仍是 WorkBuddy.exe；5.13.1 若把它去掉，退到主程序 WorkBuddy-app.exe
                let launcher = app.join("WorkBuddy.exe");
                if launcher.exists() {
                    launcher
                } else {
                    app.join("WorkBuddy-app.exe")
                }
            };
            if !exe.exists() {
                return Err(format!(
                    "未找到 WorkBuddy 程序（尝试路径: {}）。请在 Windows 上打开 WorkBuddy 后重试。",
                    exe.display()
                ));
            }
            persist_workbuddy_exe(&exe);
            cmd_builder(&exe)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("启动 WorkBuddy 失败: {e}（路径: {}）", exe.display()))?;
            Ok(())
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = cmd_builder(&app)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct VersionedInstallFixture(PathBuf);

    impl VersionedInstallFixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("wb-launch-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&root).unwrap();
            Self(root)
        }

        fn executable(&self, version: &str, name: &str) -> PathBuf {
            let dir = self.0.join("versions").join(version);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(name);
            std::fs::write(&path, b"synthetic fixture; never execute").unwrap();
            path
        }
    }

    impl Drop for VersionedInstallFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn taskkill_batches_preserve_captured_pids_and_use_multiple_pid_args() {
        let pids: Vec<u32> = (1000..=1129).collect();
        let batches = windows_taskkill_pid_batches(&pids);
        assert_eq!(batches.len(), 3);
        assert!(batches
            .iter()
            .all(|batch| batch.len() <= WINDOWS_TASKKILL_PID_BATCH_SIZE));
        assert_eq!(batches.iter().flatten().copied().collect::<Vec<_>>(), pids);
        assert_eq!(
            windows_taskkill_pid_args(&[1000, 1001], false),
            vec!["/PID", "1000", "/PID", "1001", "/T"]
        );
        assert_eq!(
            windows_taskkill_pid_args(&[1000, 1001], true),
            vec!["/PID", "1000", "/PID", "1001", "/T", "/F"]
        );
    }

    #[test]
    fn shutdown_batch_timeout_is_capped_by_remaining_deadline() {
        let start = Instant::now();
        let deadline = start + Duration::from_secs(20);
        assert_eq!(windows_remaining_timeout_secs(deadline, start, 10), 10);
        assert_eq!(
            windows_remaining_timeout_secs(deadline, start + Duration::from_secs(15), 10),
            5
        );
        assert_eq!(
            windows_remaining_timeout_secs(deadline, start + Duration::from_secs(20), 10),
            0
        );
        assert_eq!(
            windows_remaining_timeout_secs(deadline, start + Duration::from_secs(21), 10),
            0
        );
    }

    #[test]
    fn tasklist_snapshot_requires_success_and_complete_output() {
        let csv = "\"WorkBuddy.exe\",\"1234\",\"Console\",\"1\",\"50,123 K\"\n";
        assert_eq!(
            parse_windows_running_pid_snapshot(csv, true),
            Some([1234].into_iter().collect())
        );
        assert!(parse_windows_running_pid_snapshot(csv, false).is_none());
        assert!(parse_windows_running_pid_snapshot("", true).is_none());
        assert!(parse_windows_running_pid_snapshot(
            "INFO: No tasks are running which match the specified criteria.\n",
            true
        )
        .is_none());
        assert!(parse_windows_running_pid_snapshot("\"WorkBuddy.exe\",broken\n", true).is_none());
    }

    #[test]
    fn wait_process_filter_checks_many_pids_from_one_snapshot() {
        let pids: Vec<u32> = (1..=1200).collect();
        let running: HashSet<u32> = [2, 11, 503, 1200].into_iter().collect();
        assert_eq!(remaining_windows_pids(&pids, &running), vec![2, 11, 503, 1200]);
    }

    #[test]
    fn versioned_launcher_never_selects_staging_or_hidden_installs() {
        let fixture = VersionedInstallFixture::new();
        let stable = fixture.executable("5.13.1", "WorkBuddy-app.exe");
        fixture.executable(".5.14.0.staging", "WorkBuddy-app.exe");
        fixture.executable(".99.0.0", "WorkBuddy.exe");
        assert_eq!(
            windows_versioned_exe_candidates_in(&[fixture.0.clone()]),
            vec![stable]
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn versioned_launcher_rejects_existing_staging_exes_from_cached_or_registry_paths() {
        let fixture = VersionedInstallFixture::new();
        let stable = fixture.executable("5.13.1", "WorkBuddy-app.exe");
        let staging = fixture.executable(".5.14.0.staging", "WorkBuddy-app.exe");
        assert!(is_existing_workbuddy_exe(&stable));
        assert!(!is_existing_workbuddy_exe(&staging));
    }

    #[test]
    fn versioned_launcher_preserves_numeric_order_and_existing_files_only() {
        let fixture = VersionedInstallFixture::new();
        let older = fixture.executable("5.9.9", "WorkBuddy-app.exe");
        let newer = fixture.executable("5.13.1", "WorkBuddy-app.exe");
        std::fs::create_dir_all(fixture.0.join("versions/5.99.0")).unwrap();
        assert_eq!(
            windows_versioned_exe_candidates_in(&[fixture.0.clone()]),
            vec![newer, older]
        );
        assert!(windows_versioned_exe_candidates_in(&[fixture.0.join("missing")]).is_empty());
    }

    #[test]
    fn close_filter_targets_only_the_requested_edition_process_rows() {
        use super::{filter_windows_workbuddy_rows_for_edition, WindowsProcessRow};
        use crate::modules::edition::Edition;
        use std::path::PathBuf;

        let rows = vec![
            WindowsProcessRow {
                pid: 101,
                name: "WorkBuddy.exe".into(),
                exe_path: None,
            },
            WindowsProcessRow {
                pid: 102,
                name: "WorkBuddy-app.exe".into(),
                exe_path: None,
            },
            WindowsProcessRow {
                pid: 201,
                name: "WorkBuddyAI.exe".into(),
                exe_path: None,
            },
            WindowsProcessRow {
                pid: 202,
                name: "launcher.exe".into(),
                exe_path: Some(PathBuf::from(r"C:\Apps\WorkBuddyAI-app.exe")),
            },
            WindowsProcessRow {
                pid: 301,
                name: "CodeBuddy.exe".into(),
                exe_path: None,
            },
            WindowsProcessRow {
                pid: 302,
                name: "WorkBuddyUpdateService.exe".into(),
                exe_path: None,
            },
            WindowsProcessRow {
                pid: 303,
                name: "workbuddy-switch.exe".into(),
                exe_path: None,
            },
        ];
        let domestic = filter_windows_workbuddy_rows_for_edition(&rows, Edition::Domestic);
        let international = filter_windows_workbuddy_rows_for_edition(&rows, Edition::International);
        assert_eq!(domestic.iter().map(|row| row.pid).collect::<Vec<_>>(), vec![101, 102]);
        assert_eq!(
            international.iter().map(|row| row.pid).collect::<Vec<_>>(),
            vec![201, 202],
        );
    }

    #[test]
    fn close_filter_excludes_international_when_closing_domestic() {
        // 国内版关闭时的 PID 过滤：只保留 WorkBuddy/WorkBuddy-app，不误杀 WorkBuddyAI。
        let domestic = ["WorkBuddy.exe", "WorkBuddy-app.exe"];
        let international = ["WorkBuddyAI.exe", "WorkBuddyAI-app.exe"];
        for name in domestic {
            assert!(is_edition_workbuddy_exe_name(name, Edition::Domestic), "{name} 应命中国内版");
            assert!(!is_edition_workbuddy_exe_name(name, Edition::International), "{name} 不应命中国际版");
        }
        for name in international {
            assert!(is_edition_workbuddy_exe_name(name, Edition::International), "{name} 应命中国际版");
            assert!(!is_edition_workbuddy_exe_name(name, Edition::Domestic), "{name} 不应命中国内版");
        }
        // 家族前缀过滤会同时命中两者 —— 这正是误杀的根因，单测锁定它不能用于关闭路径。
        assert!(is_workbuddy_image_name("WorkBuddyAI.exe"));
        assert!(is_workbuddy_image_name("WorkBuddy.exe"));
    }

    #[test]
    fn edition_executable_filter_keeps_domestic_and_international_paths_separate() {
        let domestic = Path::new(r"C:\WorkBuddy\versions\5.13.1\WorkBuddy-app.exe");
        let international = Path::new(r"D:\WorkBuddyAI\versions\5.13.1\WorkBuddyAI-app.exe");
        assert!(is_edition_workbuddy_exe_path(domestic, Edition::Domestic));
        assert!(!is_edition_workbuddy_exe_path(domestic, Edition::International));
        assert!(is_edition_workbuddy_exe_path(international, Edition::International));
        assert!(!is_edition_workbuddy_exe_path(international, Edition::Domestic));
    }

    #[test]
    fn versioned_install_candidates_are_filtered_by_edition_before_launch() {
        let domestic_root = VersionedInstallFixture::new();
        let international_root = VersionedInstallFixture::new();
        let domestic = domestic_root.executable("5.13.1", "WorkBuddy-app.exe");
        let international = international_root.executable("5.13.1", "WorkBuddyAI-app.exe");
        let candidates = windows_versioned_exe_candidates_in(&[
            domestic_root.0.clone(),
            international_root.0.clone(),
        ]);

        assert_eq!(
            candidates
                .iter()
                .filter(|path| is_edition_workbuddy_exe_path(path, Edition::Domestic))
                .cloned()
                .collect::<Vec<_>>(),
            vec![domestic]
        );
        assert_eq!(
            candidates
                .iter()
                .filter(|path| is_edition_workbuddy_exe_path(path, Edition::International))
                .cloned()
                .collect::<Vec<_>>(),
            vec![international]
        );
    }

    #[test]
    fn self_image_names_are_detected() {
        assert!(is_self_image_name("workbuddy-switch"));
        assert!(is_self_image_name("workbuddy-switch.exe"));
        assert!(is_self_image_name("WB-SWITCH.EXE"));
        assert!(is_self_image_name("wb-switch"));
        assert!(is_self_image_name(r"C:\apps\workbuddy-switch.exe"));
        assert!(!is_self_image_name("WorkBuddy.exe"));
        assert!(!is_self_image_name("WorkBuddy"));
        assert!(!is_self_image_name("CodeBuddy.exe"));
    }

    #[test]
    fn workbuddy_image_name_is_exact_not_substring() {
        assert!(is_workbuddy_image_name("WorkBuddy.exe"));
        assert!(is_workbuddy_image_name("workbuddy"));
        assert!(is_workbuddy_image_name("CodeBuddy.exe"));
        assert!(is_workbuddy_image_name("CODEBUDDY"));
        assert!(!is_workbuddy_image_name("workbuddy-switch.exe"));
        assert!(!is_workbuddy_image_name("wb-switch"));
        assert!(!is_workbuddy_image_name("WorkBuddy Helper.exe"));
        assert!(!is_workbuddy_image_name("MyWorkBuddy.exe"));
        // 5.13.1 起桌面主进程改名，旧白名单会让「关客户端」整步落空
        assert!(is_workbuddy_image_name("WorkBuddy-app.exe"));
        // 家族前缀匹配不能把辅助进程当成客户端：更新服务 / 分享目标 / 编辑器 SDK 守护
        assert!(!is_workbuddy_image_name("WorkBuddyUpdateService.exe"));
        assert!(!is_workbuddy_image_name("WorkBuddyShareTarget.exe"));
        assert!(!is_workbuddy_image_name("workbuddy-editor-sdk-supervisor.exe"));
        assert!(is_workbuddy_image_name("WorkBuddyAI.exe"));
        assert!(is_workbuddy_image_name("CodeBuddy-app.exe"));
        // 同目录的更新服务不能被当成客户端杀
        assert!(!is_workbuddy_image_name("WorkBuddyUpdateService.exe"));
        assert!(is_workbuddy_exe_file_name(Path::new("WorkBuddy.exe")));
        assert!(is_workbuddy_exe_file_name(Path::new(
            r"D:\Users\Zhou\AppData\Local\Programs\WorkBuddy\WorkBuddy.exe"
        )));
        assert!(!is_workbuddy_exe_file_name(Path::new(
            "workbuddy-switch.exe"
        )));
        assert!(!is_workbuddy_exe_file_name(Path::new("Uninstall.exe")));
    }

    #[test]
    fn u033e_at_reported_byte_offset_does_not_panic_in_image_stem() {
        // Issue #10: bytes 12..14 are U+033E; the old len-4 slice started at byte 13.
        let reported = "WorkBuddy-AI\u{033e}exe";
        assert_eq!(reported.len(), 17);
        assert_eq!(&reported.as_bytes()[12..14], "\u{033e}".as_bytes());
        assert_eq!(image_stem(reported), reported);
    }

    #[test]
    fn u_fffd_at_reported_byte_offset_does_not_panic_in_image_stem() {
        // Second Issue #10 report: U+FFFD spans bytes 24..27; the old len-4 slice started at byte 26.
        let reported = format!("{}\u{fffd}exe", "x".repeat(24));
        assert_eq!(reported.len(), 30);
        assert_eq!(&reported.as_bytes()[24..27], "\u{fffd}".as_bytes());
        assert_eq!(image_stem(&reported), reported);
    }

    #[test]
    fn non_ascii_lossy_names_do_not_panic_in_image_stem() {
        // 回归：GBK 进程名 "CTM工具" 经 from_utf8_lossy 变成 "CTM����"（15 字节），
        // 旧实现 &name[len - 4..] 恰好切在 U+FFFD 内部（字节 9..12）直接 panic。
        let lossy = String::from_utf8_lossy(b"CTM\xb9\xa4\xbe\xdf");
        assert_eq!(lossy.len(), 15);
        assert_eq!(image_stem(&lossy), lossy.as_ref());
        assert!(!is_self_image_name(&lossy));
        assert!(!is_workbuddy_image_name(&lossy));

        let with_ext = String::from_utf8_lossy(b"CTM\xb9\xa4\xbe\xdf.EXE");
        assert_eq!(image_stem(&with_ext), lossy.as_ref());
        assert_eq!(image_stem("  WorkBuddy-app.EXE  "), "WorkBuddy-app");
        assert_eq!(image_stem("exe"), "exe");
    }

    #[test]
    fn parse_display_icon_strips_quotes_and_index() {
        assert_eq!(
            parse_windows_display_icon(
                r#""D:\Users\Zhou\AppData\Local\Programs\WorkBuddy\WorkBuddy.exe,0""#
            ),
            Some(r"D:\Users\Zhou\AppData\Local\Programs\WorkBuddy\WorkBuddy.exe".to_string())
        );
        assert_eq!(
            parse_windows_display_icon(
                r#""D:\Users\Zhou\AppData\Local\Programs\WorkBuddy\WorkBuddy.exe",0"#
            ),
            Some(r"D:\Users\Zhou\AppData\Local\Programs\WorkBuddy\WorkBuddy.exe".to_string())
        );
        assert_eq!(
            parse_windows_display_icon(r"C:\Program Files\WorkBuddy\WorkBuddy.exe"),
            Some(r"C:\Program Files\WorkBuddy\WorkBuddy.exe".to_string())
        );
        assert_eq!(parse_windows_display_icon("  "), None);
    }

    #[test]
    fn fallback_candidates_include_d_drive_for_zhou() {
        let cands = windows_fallback_exe_candidates(
            Some(r"C:\Users\Zhou\AppData\Local"),
            Some(r"C:\Program Files"),
            Some(r"C:\Program Files (x86)"),
            Some("Zhou"),
            &['C', 'D'],
        );
        let want = r"D:\Users\Zhou\AppData\Local\Programs\WorkBuddy\WorkBuddy.exe";
        assert!(
            cands.iter().any(|p| p.to_string_lossy() == want),
            "missing {want} in {cands:?}"
        );
        let d_pf = r"D:\Program Files\WorkBuddy\WorkBuddy.exe";
        assert!(
            cands.iter().any(|p| p.to_string_lossy() == d_pf),
            "missing {d_pf} in {cands:?}"
        );
        let local_default = r"C:\Users\Zhou\AppData\Local\Programs\WorkBuddy\WorkBuddy.exe";
        assert!(
            cands.iter().any(|p| p.to_string_lossy() == local_default),
            "missing {local_default} in {cands:?}"
        );
    }

    #[test]
    fn process_rows_drop_self_and_crashpad() {
        let stdout = "\
1001|workbuddy-switch|C:\\apps\\workbuddy-switch.exe
1002|wb-switch|
1003|WorkBuddy|D:\\Users\\Zhou\\AppData\\Local\\Programs\\WorkBuddy\\WorkBuddy.exe
1004|crashpad_handler|C:\\x\\crashpad_handler.exe
1005|CodeBuddy|
1006|WorkBuddy Helper|
";
        let kept = filter_windows_workbuddy_rows(&parse_windows_process_rows(stdout));
        let pids: Vec<u32> = kept.iter().map(|r| r.pid).collect();
        assert_eq!(pids, vec![1003, 1005]);
    }

    #[test]
    fn only_switcher_process_is_not_workbuddy_running() {
        let stdout = "4400|workbuddy-switch.exe|C:\\Users\\Zhou\\AppData\\Local\\Programs\\wb-switch\\workbuddy-switch.exe\n";
        let kept = filter_windows_workbuddy_rows(&parse_windows_process_rows(stdout));
        assert!(kept.is_empty());

        let csv = "\
\"workbuddy-switch.exe\",\"4400\",\"Console\",\"1\",\"10,000 K\"
\"wb-switch.exe\",\"4401\",\"Console\",\"1\",\"8,000 K\"
";
        let kept = filter_windows_workbuddy_rows(&parse_tasklist_csv(csv));
        assert!(kept.is_empty());
    }

    #[test]
    fn tasklist_csv_keeps_exact_workbuddy_image() {
        let csv = "\
\"WorkBuddy.exe\",\"1234\",\"Console\",\"1\",\"50,123 K\"
\"workbuddy-switch.exe\",\"4400\",\"Console\",\"1\",\"10,000 K\"
INFO: No tasks are running which match the specified criteria.
";
        let kept = filter_windows_workbuddy_rows(&parse_tasklist_csv(csv));
        assert_eq!(kept.iter().map(|r| r.pid).collect::<Vec<_>>(), vec![1234]);
    }

    #[test]
    fn registry_lines_parse_display_icon_and_skip_self() {
        let stdout = r#"
"D:\Users\Zhou\AppData\Local\Programs\WorkBuddy\WorkBuddy.exe,0"
C:\Users\Zhou\AppData\Local\Programs\workbuddy-switch\workbuddy-switch.exe
D:\Program Files\WorkBuddy\Uninstall.exe
D:\Users\Zhou\AppData\Local\Programs\WorkBuddy\WorkBuddy.exe
"#;
        let paths = parse_windows_registry_path_lines(stdout);
        let s: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            s,
            vec![r"D:\Users\Zhou\AppData\Local\Programs\WorkBuddy\WorkBuddy.exe".to_string(),]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_parse_ps_row_extracts_pid_and_args() {
        assert_eq!(
            parse_ps_row("  1234 /Applications/WorkBuddy.app/Contents/MacOS/WorkBuddy --foo"),
            Some((
                1234,
                "/Applications/WorkBuddy.app/Contents/MacOS/WorkBuddy --foo".to_string()
            ))
        );
        assert_eq!(
            parse_ps_row("4321  /usr/bin/swiftc"),
            Some((4321, "/usr/bin/swiftc".to_string()))
        );
        assert_eq!(parse_ps_row(""), None);
        assert_eq!(parse_ps_row("   "), None);
        assert_eq!(parse_ps_row("1235"), None); // 无 args
        assert_eq!(parse_ps_row("not-a-pid /x"), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_pattern_fallback_selection() {
        // 主进程层：解析到路径 → 只用该路径的 Contents/MacOS；失败 → 字面量变体
        assert_eq!(
            macos_main_patterns(None),
            vec![
                "WorkBuddy.app/Contents/MacOS".to_string(),
                "CodeBuddy.app/Contents/MacOS".to_string()
            ]
        );
        assert_eq!(
            macos_main_patterns(Some(Path::new("/Applications/WorkBuddy.app"))),
            vec!["/Applications/WorkBuddy.app/Contents/MacOS".to_string()]
        );

        // 包内层：解析到路径 → 只用完整路径；失败 → 字面量 + 全小写变体
        assert_eq!(
            macos_bundle_patterns(None),
            vec![
                "WorkBuddy.app".to_string(),
                "CodeBuddy.app".to_string(),
                "workbuddy.app".to_string(),
                "codebuddy.app".to_string()
            ]
        );
        assert_eq!(
            macos_bundle_patterns(Some(Path::new("/Applications/CodeBuddy.app"))),
            vec!["/Applications/CodeBuddy.app".to_string()]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_ps_filter_matches_case_sensitively_and_excludes_self() {
        let self_pid = std::process::id();
        // 5002 用小写目录：pgrep -f 大小写不敏感会命中，这里必须不命中。
        // 5003 全大写引用：旧的 pgrep -f 不敏感匹配的典型反例，这里必须不命中。
        // 5005 args 含 wb-switch：非自身 pid 也按自排除规则剔除。
        let stdout = format!(
            "{self_pid} /Applications/workbuddy-switch.app/Contents/MacOS/wb-switch\n\
             5001 /Applications/WorkBuddy.app/Contents/MacOS/WorkBuddy --foo\n\
             5002 /Applications/workbuddy.app/Contents/MacOS/WorkBuddy\n\
             5003 /bin/zsh -c 'echo WORKBUDDY.APP/CONTENTS/MACOS mention'\n\
             5004 /Applications/CodeBuddy.app/Contents/MacOS/CodeBuddy\n\
             5005 /opt/tool/wb-switch/helper run\n"
        );
        let patterns = macos_main_patterns(None);
        let kept = filter_ps_rows(&stdout, &patterns, self_pid);
        let pids: Vec<u32> = kept.iter().map(|(pid, _)| *pid).collect();
        assert_eq!(pids, vec![5001, 5004]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_bundle_filter_keeps_bundle_daemons_and_drops_self() {
        let self_pid = std::process::id();
        // 包内任意进程：主进程 + Contents/Resources 下守护 + 引用 bundle 的自家进程。
        // 5012 用小写目录名（对应字面量全小写变体）。5014 是无关 .app，不误杀。
        let stdout = format!(
            "{self_pid} /Applications/workbuddy-switch.app/Contents/MacOS/workbuddy-switch\n\
             5011 /Applications/WorkBuddy.app/Contents/Resources/app.asar.unpacked/cli/vendor/sandbox/5.5.5/sandbox-center --config x\n\
             5012 /Applications/workbuddy.app/Contents/Resources/.../sandbox-center\n\
             5013 node ~/.workbuddy/binaries/cliguard-daemon --app_bundle /Applications/WorkBuddy.app\n\
             5014 /Applications/SomeOther.app/Contents/MacOS/SomeOther\n"
        );
        let patterns = macos_bundle_patterns(None);
        let kept = filter_ps_rows(&stdout, &patterns, self_pid);
        let pids: Vec<u32> = kept.iter().map(|(pid, _)| *pid).collect();
        assert_eq!(pids, vec![5011, 5012, 5013]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_extract_app_bundle_from_args() {
        assert_eq!(
            extract_app_bundle_from_args("/Applications/WorkBuddy.app/Contents/MacOS/WorkBuddy --foo"),
            Some(PathBuf::from("/Applications/WorkBuddy.app"))
        );
        assert_eq!(
            extract_app_bundle_from_args("/Applications/CodeBuddy.app/Contents/MacOS/CodeBuddy"),
            Some(PathBuf::from("/Applications/CodeBuddy.app"))
        );
        assert_eq!(extract_app_bundle_from_args("/usr/bin/ssh host"), None);
        assert_eq!(extract_app_bundle_from_args(""), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_app_bundle_candidates_order() {
        let cands = app_bundle_candidates(Path::new("/Users/tester"));
        let s: Vec<String> = cands.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(
            s,
            vec![
                "/Applications/WorkBuddy.app".to_string(),
                "/Applications/CodeBuddy.app".to_string(),
                "/Users/tester/Applications/WorkBuddy.app".to_string(),
                "/Users/tester/Applications/CodeBuddy.app".to_string(),
            ]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_is_app_bundle_requires_dir_with_info_plist() {
        let dir = std::env::temp_dir().join(format!(
            "wb-switch-app-bundle-test-{}",
            uuid::Uuid::new_v4()
        ));
        let app = dir.join("WorkBuddy.app");
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        std::fs::write(app.join("Contents").join("Info.plist"), "<plist/>").unwrap();
        assert!(is_app_bundle(&app));

        let contents = app.join("Contents");
        assert!(!is_app_bundle(&contents)); // Contents 不是 bundle 根

        let plain = dir.join("plain-dir");
        std::fs::create_dir_all(&plain).unwrap();
        assert!(!is_app_bundle(&plain)); // 无 Info.plist

        assert!(!is_app_bundle(&dir.join("missing.app"))); // 不存在
        std::fs::remove_dir_all(dir).unwrap();
    }
}
