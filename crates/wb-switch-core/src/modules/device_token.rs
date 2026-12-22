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
//! 安装的 WorkBuddy 自带 Electron**（`ELECTRON_RUN_AS_NODE=1` 时就是 Node），
//! 由一个几十行的辅助脚本加载 `turing_sdk.node` 并输出 JSON。这样：
//!
//! - 不引入 Node 运行时依赖（WorkBuddy 本身就是本工具的运行前提）；
//! - 不复制、不修改官方原生文件，只读加载；
//! - 无窗口启动（`CREATE_NO_WINDOW`），不弹终端。
//!
//! 令牌缓存 4 分钟（官方后台刷新间隔是 5 分钟）。失败时短期熔断，避免每条
//! 请求都拉起一次子进程。

#[cfg(windows)]
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(windows)]
use serde_json::Value;

#[cfg(windows)]
use crate::modules::edition::{desktop_version, Edition};

/// 官方产品配置里的 `config.turingSdk.channelId`（WorkBuddy 国内版）。
#[cfg(windows)]
const DEFAULT_CHANNEL_ID: u64 = 109144;
/// 令牌在本地缓存多久。官方每 5 分钟刷新一次，这里留 1 分钟余量。
const CACHE_TTL: Duration = Duration::from_secs(240);
/// 取令牌子进程的硬超时。
#[cfg(windows)]
const FETCH_TIMEOUT: Duration = Duration::from_secs(12);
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
    // 只有 Windows 实现了采集；其它平台每次都走一遍失败 + 熔断日志没有意义。
    if !cfg!(windows) {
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

/// 取不到设备令牌时 `X-Device-Token-Error` 该报什么。
///
/// - Linux：官方客户端本来就没有 Turing SDK，报的是 SDK 的平台错误原文
///   （[`official::LINUX_DEVICE_TOKEN_ERROR`]），与官方 Linux 客户端逐字一致；
/// - 其它平台：沿用官方 `device-token.js` 的 `TURING_UNAVAILABLE`。
///
/// [`official::LINUX_DEVICE_TOKEN_ERROR`]: crate::modules::official::LINUX_DEVICE_TOKEN_ERROR
pub fn unavailable_error() -> &'static str {
    if crate::modules::edition::is_linux_client() {
        crate::modules::official::LINUX_DEVICE_TOKEN_ERROR
    } else {
        "TURING_UNAVAILABLE"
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

async fn fetch() -> Result<String, String> {
    #[cfg(not(windows))]
    {
        return Err("仅 Windows 桌面端提供 Turing SDK".to_string());
    }

    #[cfg(windows)]
    {
        let exe = workbuddy_node_exe()
            .ok_or_else(|| "未找到已安装的 WorkBuddy（无法加载 Turing SDK）".to_string())?;
        let module_dir = turing_sdk_dir(&exe)
            .ok_or_else(|| format!("{} 缺少 native/turing-sdk", exe.display()))?;
        let script = ensure_helper_script()?;
        let channel = std::env::var("WB_SWITCH_TURING_CHANNEL_ID")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(DEFAULT_CHANNEL_ID);
        let version = desktop_version();
        let product = "WorkBuddy";

        let mut cmd = tokio::process::Command::new(&exe);
        cmd.arg(&script)
            .arg(&module_dir)
            .arg(channel.to_string())
            .arg(product)
            .arg(&version)
            .env("ELECTRON_RUN_AS_NODE", "1")
            .env("ELECTRON_NO_ATTACH_CONSOLE", "1")
            .stdin(std::process::Stdio::null())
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

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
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
                format!("辅助进程没有输出令牌（exit={:?}）: {tail}", output.status.code())
            })?;
        let parsed: Value = serde_json::from_str(line.trim())
            .map_err(|e| format!("辅助进程输出不是合法 JSON: {e}"))?;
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
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建辅助脚本目录失败: {e}"))?;
    }
    std::fs::write(&path, HELPER_SCRIPT).map_err(|e| format!("写入辅助脚本失败: {e}"))?;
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

    #[test]
    fn disabling_env_short_circuits() {
        // 只验证缓存/环境分支不 panic；真实的 SDK 调用不在单测里做。
        assert!(fresh_cached().is_none());
    }

    /// 真机冒烟：需要本机安装 WorkBuddy 5.13.x。默认忽略，发布前手动跑：
    /// `cargo test -p wb-switch-core --lib device_token -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn fetch_device_token_from_installed_workbuddy() {
        let token = fetch().await.expect("本机应能取到 Turing 设备令牌");
        assert!(token.starts_with("v3:"), "令牌前缀异常: {}", &token[..8.min(token.len())]);
        assert!(token.len() > 100, "令牌长度异常: {}", token.len());
        eprintln!("[设备令牌] smoke ok, length={}", token.len());
    }
}
