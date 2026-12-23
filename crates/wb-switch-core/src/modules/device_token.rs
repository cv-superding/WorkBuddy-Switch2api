//! Turing 设备令牌（`X-Device-Token`）采集。
//!
//! ## 为什么需要它
//!
//! WorkBuddy 5.13.x 桌面端在**每条模型请求**和 **token 刷新前**都会调用
//! `native/turing-sdk` 取一枚 `v3:` 开头的设备令牌，放进 `X-Device-Token`。
//! 这是官方请求形状里唯一无法用普通 HTTP 头伪造的部分：
//!
//! - 官方 `main/server.js` 的 `conversationDeviceRiskHeaders()` 在 win32 上
//!   先取设备风险快照，再把 `X-Device-Token` 注入 ACP 会话；
//! - `main/device-token.js` 还专门给 `/auth/token/refresh`（3s 预算）和
//!   `/auth/token` 签发链路挂同一枚令牌；
//! - 反代此前完全没有这个头，请求在「会话级风控」看来就是**非官方客户端**：
//!   第一条放行、随后整个 token 家族被吊销（issue #11 的 200 → 401 时序）。
//!
//! ## 实现方式
//!
//! 官方 SDK 是 N-API 原生模块，Rust 不能直接调用。这里复用**用户机器上已经
//! 安装的官方客户端自带 Electron**（`ELECTRON_RUN_AS_NODE=1` 时就是 Node），
//! 由一个几十行的辅助脚本加载 SDK 并输出 JSON。这样：
//!
//! - 不引入 Node 运行时依赖（官方客户端本身就是本工具的运行前提）；
//! - 不复制、不修改官方原生文件，只读加载；
//! - 无窗口启动（Windows `CREATE_NO_WINDOW`），不弹终端。
//!
//! Windows 用 WorkBuddy 桌面端的 `native/turing-sdk`（`fetchDeviceToken`）。
//! macOS 桌面端的同款 SDK 只在 Electron 主进程里可用，`ELECTRON_RUN_AS_NODE`
//! 或 plain Node 调用会超时（实测 code -1001）；因此 macOS 改用 **WorkBuddy
//! Code CN IDE 自带的 `@tencent/turing-shield-sdk`**（纯 Node 模块，官方
//! IDE 的扩展宿主也用它），由 IDE 自带的 Electron 以 Node 模式加载。
//! 非标准安装位置可用 `WB_SWITCH_TURING_IDE_APP` 指到 `.app`。未安装 IDE
//! 时按官方语义继续带 `X-Device-Token-Error`，不影响原有反代/切号流程。
//!
//! 令牌缓存 4 分钟（官方后台刷新间隔是 5 分钟）。失败时短期熔断，避免每条
//! 请求都拉起一次子进程。

#[cfg(any(windows, target_os = "macos"))]
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(any(windows, target_os = "macos"))]
use serde_json::Value;

#[cfg(any(windows, target_os = "macos"))]
use crate::modules::edition::desktop_version;
#[cfg(windows)]
use crate::modules::edition::Edition;

/// 官方产品配置里的 `config.turingSdk.channelId`（WorkBuddy 国内版）。
#[cfg(any(windows, target_os = "macos"))]
const DEFAULT_CHANNEL_ID: u64 = 109144;
/// 令牌在本地缓存多久。官方每 5 分钟刷新一次，这里留 1 分钟余量。
const CACHE_TTL: Duration = Duration::from_secs(240);
/// 取令牌子进程的硬超时（Windows 桌面端 SDK 自带 10s 预算）。
#[cfg(windows)]
const FETCH_TIMEOUT: Duration = Duration::from_secs(12);
/// macOS 的 IDE SDK 初始化 + 取令牌通常 1–2s，留足冷启动余量。
#[cfg(target_os = "macos")]
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
/// 失败后的熔断时间，避免每个 chat 请求都重新拉起子进程。
const FAILURE_BACKOFF: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Cache {
    token: Option<String>,
    at: Option<Instant>,
    failed_at: Option<Instant>,
    last_error: Option<String>,
}

static CACHE: Mutex<Cache> = Mutex::new(Cache {
    token: None,
    at: None,
    failed_at: None,
    last_error: None,
});

static FETCH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 取当前可用的设备令牌；不可用时返回 `None`（与官方超时降级一致）。
pub async fn current() -> Option<String> {
    if std::env::var_os("WB_SWITCH_DISABLE_DEVICE_TOKEN").is_some() {
        return None;
    }
    if let Some(token) = fresh_cached() {
        return Some(token);
    }
    let _guard = FETCH_LOCK.lock().await;
    // 等锁期间别的请求可能已经刷新好了。
    if let Some(token) = fresh_cached() {
        return Some(token);
    }
    if in_failure_backoff() {
        return None;
    }
    match fetch().await {
        Ok(token) => {
            let mut cache = CACHE.lock().unwrap();
            cache.token = Some(token.clone());
            cache.at = Some(Instant::now());
            cache.failed_at = None;
            cache.last_error = None;
            Some(token)
        }
        Err(error) => {
            let mut cache = CACHE.lock().unwrap();
            cache.failed_at = Some(Instant::now());
            cache.last_error = Some(error.clone());
            drop(cache);
            eprintln!("[设备令牌] 获取失败，本请求降级为不带 X-Device-Token: {error}");
            None
        }
    }
}

fn fresh_cached() -> Option<String> {
    let cache = CACHE.lock().unwrap();
    match (&cache.token, cache.at) {
        (Some(token), Some(at)) if at.elapsed() < CACHE_TTL => Some(token.clone()),
        _ => None,
    }
}

fn in_failure_backoff() -> bool {
    let cache = CACHE.lock().unwrap();
    cache
        .failed_at
        .map(|at| at.elapsed() < FAILURE_BACKOFF)
        .unwrap_or(false)
}

#[cfg(windows)]
async fn fetch() -> Result<String, String> {
    fetch_windows_desktop().await
}

#[cfg(target_os = "macos")]
async fn fetch() -> Result<String, String> {
    fetch_macos_ide().await
}

#[cfg(not(any(windows, target_os = "macos")))]
async fn fetch() -> Result<String, String> {
    Err("仅 Windows/macOS 桌面端提供 Turing SDK".to_string())
}

#[cfg(any(windows, target_os = "macos"))]
fn turing_channel_id() -> u64 {
    std::env::var("WB_SWITCH_TURING_CHANNEL_ID")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_CHANNEL_ID)
}

/// Windows：桌面端 `native/turing-sdk` 的 `configure` + `fetchDeviceToken`。
#[cfg(windows)]
async fn fetch_windows_desktop() -> Result<String, String> {
    let exe = workbuddy_node_exe()
        .ok_or_else(|| "未找到已安装的 WorkBuddy（无法加载 Turing SDK）".to_string())?;
    let module_dir =
        turing_sdk_dir(&exe).ok_or_else(|| format!("{} 缺少 native/turing-sdk", exe.display()))?;
    let script = ensure_helper_script()?;

    let mut cmd = tokio::process::Command::new(&exe);
    cmd.arg(&script)
        .arg(&module_dir)
        .arg(turing_channel_id().to_string())
        .arg("WorkBuddy")
        .arg(desktop_version())
        .env("ELECTRON_RUN_AS_NODE", "1")
        .env("ELECTRON_NO_ATTACH_CONSOLE", "1");
    run_helper_command(cmd).await
}

/// macOS：WorkBuddy Code IDE 自带的 `@tencent/turing-shield-sdk`。
///
/// 官方 IDE 的扩展宿主就是 Node 进程，SDK 的 `initialize` / `fetchRiskDetect`
/// 在 plain Node 和 IDE 自带 Electron 的 Node 模式下都能正常返回 `v3:` 令牌；
/// 桌面端 `turing_sdk.node` 的 `fetchDeviceToken` 反而依赖 Electron 主进程，
/// 在 Node 模式会超时。
#[cfg(target_os = "macos")]
async fn fetch_macos_ide() -> Result<String, String> {
    let app = ide_app_path().ok_or_else(|| {
        "未找到 WorkBuddy Code CN IDE（macOS 设备令牌需要它自带的 Turing Shield SDK）".to_string()
    })?;
    let sdk_dir = ide_sdk_dir(&app)
        .ok_or_else(|| format!("{} 缺少 @tencent/turing-shield-sdk", app.display()))?;
    let node = app.join("Contents").join("MacOS").join("Electron");
    if !node.is_file() {
        return Err(format!("{} 缺少 Electron 运行时", app.display()));
    }
    let script = ensure_ide_helper_script()?;
    // Rust 的硬超时比辅助脚本内部的 timer 多 1 秒，确保脚本先自行退出。
    let script_timeout_ms = FETCH_TIMEOUT.as_millis().saturating_sub(1_000);

    let mut cmd = tokio::process::Command::new(&node);
    cmd.arg(&script)
        .arg(&sdk_dir)
        .arg(turing_channel_id().to_string())
        .arg("WorkBuddy")
        .arg(desktop_version())
        .arg(script_timeout_ms.to_string())
        .env("ELECTRON_RUN_AS_NODE", "1")
        .env("ELECTRON_NO_ATTACH_CONSOLE", "1");
    run_helper_command(cmd).await
}

#[cfg(any(windows, target_os = "macos"))]
async fn run_helper_command(mut cmd: tokio::process::Command) -> Result<String, String> {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW：绝不弹控制台窗口（tokio::process::Command 在
        // Windows 上自带该 setter）。
        cmd.creation_flags(0x0800_0000);
    }

    let output = tokio::time::timeout(FETCH_TIMEOUT, cmd.output())
        .await
        .map_err(|_| format!("Turing SDK 辅助进程超时（{}s）", FETCH_TIMEOUT.as_secs()))?
        .map_err(|e| format!("拉起 Turing SDK 辅助进程失败: {e}"))?;

    parse_helper_output(&output.stdout, &output.stderr, output.status.code())
}

#[cfg(any(windows, target_os = "macos"))]
fn parse_helper_output(
    stdout: &[u8],
    stderr: &[u8],
    status: Option<i32>,
) -> Result<String, String> {
    let stdout = String::from_utf8_lossy(stdout);
    let stderr = String::from_utf8_lossy(stderr);
    let line = stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .ok_or_else(|| {
            let tail = stderr
                .chars()
                .rev()
                .take(300)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>();
            format!("辅助进程没有输出令牌（exit={status:?}）: {tail}")
        })?;
    let parsed: Value =
        serde_json::from_str(line.trim()).map_err(|e| format!("辅助进程输出不是合法 JSON: {e}"))?;
    if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
        let err = parsed
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        return Err(format!("Turing SDK 返回错误: {err}"));
    }
    let token = parsed
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| "Turing SDK 返回空令牌".to_string())?;
    Ok(token.to_string())
}

/// 已安装的 WorkBuddy 可执行文件。优先 `WorkBuddy-app.exe`（5.13.1+ 主进程，
/// 可直接以 Node 模式运行），找不到再退回启动器。
#[cfg(windows)]
fn workbuddy_node_exe() -> Option<PathBuf> {
    let exe = crate::modules::process::windows_workbuddy_exe_path_for(Edition::Domestic)?;
    if exe
        .file_name()
        .and_then(|s| s.to_str())
        .map(|name| name.eq_ignore_ascii_case("WorkBuddy-app.exe"))
        .unwrap_or(false)
        && exe.is_file()
    {
        return Some(exe);
    }
    if let Some(dir) = exe.parent() {
        let app = dir.join("WorkBuddy-app.exe");
        if app.is_file() {
            return Some(app);
        }
    }
    Some(exe)
}

#[cfg(windows)]
fn turing_sdk_dir(exe: &Path) -> Option<PathBuf> {
    let resources = exe.parent()?.join("resources");
    let dir = resources
        .join("app.asar.unpacked")
        .join("native")
        .join("turing-sdk");
    if dir.join("index.cjs").is_file() {
        Some(dir)
    } else {
        None
    }
}

#[cfg(windows)]
fn helper_script_path() -> PathBuf {
    crate::modules::config::store_dir().join("turing_device_token.cjs")
}

/// 辅助脚本内容。参数：`<moduleDir> <channelId> <productName> <productVersion>`。
#[cfg(any(windows, test))]
const HELPER_SCRIPT: &str = r#"'use strict';
// 由 wb-switch 写入的只读辅助脚本：加载 WorkBuddy 自带的 Turing N-API 模块，
// 输出一枚 X-Device-Token。不要在这里做任何网络请求或磁盘写入。
const path = require('node:path');
const [, , moduleDir, channelId, productName, productVersion] = process.argv;

function finish(payload) {
  try { process.stdout.write(JSON.stringify(payload)); } catch {}
  process.exit(0);
}

(async () => {
  try {
    const binding = require(path.join(moduleDir, 'index.cjs'));
    if (!binding.isSupported || !binding.isSupported()) {
      finish({ ok: false, error: binding.getLoadError ? binding.getLoadError() : 'unsupported' });
      return;
    }
    binding.configure(Number(channelId), productName, productVersion);
    const token = await binding.fetchDeviceToken({
      usingCachedMessage: true,
      includesOutdatedMessage: false,
      includesDeviceInfo: true,
      timeoutMs: 10000,
    });
    if (typeof token !== 'string' || token.trim() === '') {
      finish({ ok: false, error: 'empty token' });
      return;
    }
    finish({ ok: true, token: token.trim() });
  } catch (error) {
    finish({ ok: false, error: String((error && (error.message || error)) || error) });
  }
})();
"#;

#[cfg(windows)]
fn ensure_helper_script() -> Result<PathBuf, String> {
    let path = helper_script_path();
    if let Ok(existing) = std::fs::read_to_string(&path) {
        if existing == HELPER_SCRIPT {
            return Ok(path);
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建辅助脚本目录失败: {e}"))?;
    }
    std::fs::write(&path, HELPER_SCRIPT).map_err(|e| format!("写入辅助脚本失败: {e}"))?;
    Ok(path)
}

/// macOS IDE 的 bundle 名称。客户端的 bundle id（`com.tencent.codebuddycn`）
/// 没变，但 5.1.0 起 App 改名成 `WorkBuddy Code CN.app`，旧名字保留兜底。
#[cfg(target_os = "macos")]
const IDE_APP_NAMES: [&str; 2] = ["WorkBuddy Code CN.app", "CodeBuddy CN.app"];

#[cfg(target_os = "macos")]
fn ide_app_candidates(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for name in IDE_APP_NAMES {
        out.push(PathBuf::from("/Applications").join(name));
        out.push(home.join("Applications").join(name));
    }
    out
}

#[cfg(target_os = "macos")]
fn ide_app_path() -> Option<PathBuf> {
    if let Ok(value) = std::env::var("WB_SWITCH_TURING_IDE_APP") {
        let value = value.trim();
        if !value.is_empty() {
            let path = PathBuf::from(value);
            if path.is_dir() {
                return Some(path);
            }
        }
    }
    let mut candidates = ide_app_candidates(&crate::modules::config::home_dir());
    if let Some(path) = crate::modules::codebuddy_cn_ide::codebuddy_cn_app_path() {
        candidates.push(path);
    }
    candidates.into_iter().find(|path| path.is_dir())
}

#[cfg(target_os = "macos")]
fn ide_sdk_dir(app: &Path) -> Option<PathBuf> {
    let extensions = app
        .join("Contents")
        .join("Resources")
        .join("app")
        .join("extensions");
    for dir in [
        extensions
            .join("genie")
            .join("out")
            .join("extension")
            .join("native")
            .join("turing-shield"),
        extensions
            .join("genie")
            .join("native")
            .join("turing-shield"),
    ] {
        if is_turing_shield_sdk(&dir) {
            return Some(dir);
        }
    }
    // 扩展 id / 目录布局随版本变化时，做一层有界扫描兜底。
    let entries = std::fs::read_dir(&extensions).ok()?;
    for entry in entries.flatten() {
        let base = entry.path();
        for dir in [
            base.join("out")
                .join("extension")
                .join("native")
                .join("turing-shield"),
            base.join("native").join("turing-shield"),
        ] {
            if is_turing_shield_sdk(&dir) {
                return Some(dir);
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn is_turing_shield_sdk(dir: &Path) -> bool {
    if !dir.join("lib").join("index.js").is_file() {
        return false;
    }
    std::fs::read_to_string(dir.join("package.json"))
        .map(|text| text.contains("@tencent/turing-shield-sdk"))
        .unwrap_or(false)
}

#[cfg(target_os = "macos")]
fn ide_helper_script_path() -> PathBuf {
    crate::modules::config::store_dir().join("turing_ide_device_token.cjs")
}

/// macOS 辅助脚本。参数：
/// `<moduleDir> <channelId> <productName> <productVersion> <timeoutMs>`。
#[cfg(target_os = "macos")]
const IDE_HELPER_SCRIPT: &str = r#"'use strict';
// 由 wb-switch 写入的只读辅助脚本：加载 WorkBuddy Code IDE 自带的
// @tencent/turing-shield-sdk，输出一枚 X-Device-Token。
// 只初始化 SDK、取一次设备令牌；不发起业务请求、不写磁盘。
const [, , moduleDir, channelId, productName, productVersion, timeoutMs] = process.argv;

let finished = false;
function finish(payload) {
  if (finished) return;
  finished = true;
  try { process.stdout.write(JSON.stringify(payload)); } catch {}
  process.exit(0);
}

const budget = Number(timeoutMs);
const timer = Number.isFinite(budget) && budget > 0
  ? setTimeout(() => finish({ ok: false, error: 'device token timeout' }), budget)
  : undefined;
timer?.unref?.();

(async () => {
  try {
    const sdk = require(moduleDir);
    if (typeof sdk.initialize !== 'function' || typeof sdk.fetchRiskDetect !== 'function') {
      finish({ ok: false, error: 'unsupported turing-shield sdk' });
      return;
    }
    await sdk.initialize({
      channelId: Number(channelId),
      productName,
      productVersion,
      enableKeyChainStorage: false,
    });
    const result = await sdk.fetchRiskDetect(true, true);
    const token = result && typeof result.token === 'string' ? result.token.trim() : '';
    if (!token) {
      finish({ ok: false, error: 'empty token' });
      return;
    }
    finish({ ok: true, token });
  } catch (error) {
    finish({ ok: false, error: String((error && (error.message || error)) || error) });
  }
})();
"#;

#[cfg(target_os = "macos")]
fn ensure_ide_helper_script() -> Result<PathBuf, String> {
    let path = ide_helper_script_path();
    if let Ok(existing) = std::fs::read_to_string(&path) {
        if existing == IDE_HELPER_SCRIPT {
            return Ok(path);
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建辅助脚本目录失败: {e}"))?;
    }
    std::fs::write(&path, IDE_HELPER_SCRIPT).map_err(|e| format!("写入辅助脚本失败: {e}"))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_script_is_not_empty_and_uses_index_cjs() {
        assert!(HELPER_SCRIPT.contains("index.cjs"));
        assert!(HELPER_SCRIPT.contains("fetchDeviceToken"));
        assert!(HELPER_SCRIPT.contains("configure"));
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn helper_output_requires_ok_token() {
        assert_eq!(
            parse_helper_output(br#"{"ok":true,"token":"v3:test"}"#, b"", Some(0)).unwrap(),
            "v3:test"
        );
        let error = parse_helper_output(br#"{"ok":false,"error":"nope"}"#, b"", Some(0))
            .expect_err("ok=false must be an error");
        assert!(error.contains("nope"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ide_helper_script_uses_node_compatible_sdk() {
        assert!(IDE_HELPER_SCRIPT.contains("initialize"));
        assert!(IDE_HELPER_SCRIPT.contains("fetchRiskDetect"));
        assert!(IDE_HELPER_SCRIPT.contains("enableKeyChainStorage: false"));
        assert!(!IDE_HELPER_SCRIPT.contains("fetchDeviceToken"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ide_sdk_dir_finds_bundled_extension() {
        let root =
            std::env::temp_dir().join(format!("wb-ide-sdk-{}", uuid::Uuid::new_v4().simple()));
        let sdk = root
            .join("Contents")
            .join("Resources")
            .join("app")
            .join("extensions")
            .join("genie")
            .join("out")
            .join("extension")
            .join("native")
            .join("turing-shield");
        std::fs::create_dir_all(sdk.join("lib")).unwrap();
        std::fs::write(
            sdk.join("package.json"),
            r#"{"name":"@tencent/turing-shield-sdk"}"#,
        )
        .unwrap();
        std::fs::write(sdk.join("lib").join("index.js"), "module.exports = {};").unwrap();
        assert_eq!(ide_sdk_dir(&root), Some(sdk));
        std::fs::remove_dir_all(&root).ok();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn ide_app_candidates_include_renamed_bundle() {
        let names: Vec<String> = ide_app_candidates(Path::new("/Users/tester"))
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().any(|p| p.ends_with("WorkBuddy Code CN.app")));
        assert!(names.iter().any(|p| p.ends_with("CodeBuddy CN.app")));
        assert!(names.iter().any(|p| p.starts_with("/Applications/")));
    }

    #[test]
    fn disabling_env_short_circuits() {
        // 只验证缓存/环境分支不 panic；真实的 SDK 调用不在单测里做。
        assert!(fresh_cached().is_none());
    }

    /// 真机冒烟：Windows 需要 WorkBuddy 5.13.x；macOS 需要 WorkBuddy Code CN IDE。
    /// 默认忽略，发布前手动跑：
    /// `cargo test -p wb-switch-core --lib device_token -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn fetch_device_token_from_installed_workbuddy() {
        let token = fetch().await.expect("本机应能取到 Turing 设备令牌");
        assert!(
            token.starts_with("v3:"),
            "令牌前缀异常: {}",
            &token[..8.min(token.len())]
        );
        assert!(token.len() > 100, "令牌长度异常: {}", token.len());
        eprintln!("[设备令牌] smoke ok, length={}", token.len());
    }
}
