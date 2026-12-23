//! 本机 Node HTTPS 网络桥（Electron-as-Node）。
//!
//! Windows / macOS 上复用已安装官方客户端的 Node 运行时，提供可选的流式
//! HTTPS 传输。运行时不同不代表请求身份、TLS 指纹或风控结果与官方客户端一致，
//! 也不能恢复已被上游吊销的凭据；issue #11 仍需真实客户端复测。
//!
//! 桥只监听 127.0.0.1，父进程通过 stdin 传入临时密钥后才开始接收请求。
//! 仅允许 `POST /v2/chat/completions` 转发到固定的 WorkBuddy 国内版 HTTPS
//! chat 端点；内部目标头和调用密钥不会发给上游。
//!
//! 未安装 WorkBuddy、设置了出网代理或 `WB_SWITCH_DISABLE_NODE_BRIDGE` 时，
//! 调用方使用 reqwest 直连。

use std::path::PathBuf;
use std::time::Duration;

#[cfg(windows)]
use crate::modules::edition::Edition;

const READY_TIMEOUT: Duration = Duration::from_secs(12);

/// Local capability returned only to the in-process proxy caller.
pub struct BridgeInfo {
    pub port: u16,
    pub token: String,
}

struct Bridge {
    port: u16,
    token: String,
    child: tokio::process::Child,
    /// 父进程退出时管道关闭，脚本据此自行退出，避免留下孤儿进程。
    _stdin: tokio::process::ChildStdin,
}

static BRIDGE: tokio::sync::Mutex<Option<Bridge>> = tokio::sync::Mutex::const_new(None);

/// 取得桥的本地端口和临时调用密钥；不可用时返回 `None`（调用方退回直连）。
pub async fn ensure() -> Option<BridgeInfo> {
    if std::env::var_os("WB_SWITCH_DISABLE_NODE_BRIDGE").is_some() {
        return None;
    }
    let mut guard = BRIDGE.lock().await;
    if let Some(bridge) = guard.as_mut() {
        match bridge.child.try_wait() {
            Ok(None) => {
                return Some(BridgeInfo {
                    port: bridge.port,
                    token: bridge.token.clone(),
                });
            }
            _ => *guard = None,
        }
    }
    match spawn().await {
        Ok(bridge) => {
            let info = BridgeInfo {
                port: bridge.port,
                token: bridge.token.clone(),
            };
            *guard = Some(bridge);
            Some(info)
        }
        Err(error) => {
            eprintln!("[网络桥] 启动官方运行时失败，退回 reqwest 直连: {error}");
            None
        }
    }
}

async fn spawn() -> Result<Bridge, String> {
    use tokio::io::AsyncWriteExt;

    let exe = workbuddy_node_exe().ok_or_else(|| "未找到已安装的 WorkBuddy".to_string())?;
    let script = ensure_script()?;
    let token = uuid::Uuid::new_v4().simple().to_string();
    let mut cmd = tokio::process::Command::new(&exe);
    cmd.arg(&script)
        .env("ELECTRON_RUN_AS_NODE", "1")
        .env("ELECTRON_NO_ATTACH_CONSOLE", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("拉起网络桥进程失败: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "网络桥没有 stdin".to_string())?;
    stdin
        .write_all(token.as_bytes())
        .await
        .map_err(|e| format!("初始化网络桥密钥失败: {e}"))?;
    stdin
        .write_all(b"\n")
        .await
        .map_err(|e| format!("初始化网络桥密钥失败: {e}"))?;
    stdin
        .flush()
        .await
        .map_err(|e| format!("初始化网络桥密钥失败: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "网络桥没有 stdout".to_string())?;
    let mut reader = tokio::io::BufReader::new(stdout);
    let mut line = String::new();
    let read = tokio::time::timeout(READY_TIMEOUT, read_line(&mut reader, &mut line)).await;
    match read {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => return Err(format!("读取网络桥端口失败: {e}")),
        Err(_) => return Err("等待网络桥就绪超时".to_string()),
    }
    let parsed: serde_json::Value =
        serde_json::from_str(line.trim()).map_err(|e| format!("网络桥端口不是 JSON: {e}"))?;
    let port = parsed
        .get("port")
        .and_then(serde_json::Value::as_u64)
        .filter(|p| *p > 0 && *p <= u16::MAX as u64)
        .ok_or_else(|| "网络桥端口非法".to_string())? as u16;
    Ok(Bridge {
        port,
        token,
        child,
        _stdin: stdin,
    })
}

async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut String,
) -> std::io::Result<usize> {
    use tokio::io::AsyncBufReadExt;
    reader.read_line(line).await
}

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

#[cfg(target_os = "macos")]
fn workbuddy_node_exe() -> Option<PathBuf> {
    // 测试 / 高级用法：显式指定一个 Electron-as-Node 运行时。
    if let Ok(value) = std::env::var("WB_SWITCH_NODE_BRIDGE_EXE") {
        let value = value.trim();
        if !value.is_empty() {
            let path = PathBuf::from(value);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    let app = crate::modules::process::macos_workbuddy_app_path();
    let exe = app.join("Contents").join("MacOS").join("Electron");
    if exe.is_file() {
        return Some(exe);
    }
    // 桌面端未安装 / 路径未识别时，WorkBuddy Code IDE 的 Electron 同样能跑
    // 桥脚本（只是 Node https 转发，不依赖 IDE 的业务代码）。
    let ide = crate::modules::codebuddy_cn_ide::codebuddy_cn_app_path()?;
    let exe = ide.join("Contents").join("MacOS").join("Electron");
    if exe.is_file() {
        Some(exe)
    } else {
        None
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn workbuddy_node_exe() -> Option<PathBuf> {
    None
}

fn script_path() -> PathBuf {
    crate::modules::config::store_dir().join("node_bridge.cjs")
}

fn ensure_script() -> Result<PathBuf, String> {
    let path = script_path();
    if let Ok(existing) = std::fs::read_to_string(&path) {
        if existing == BRIDGE_SCRIPT {
            return Ok(path);
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建网络桥脚本目录失败: {e}"))?;
    }
    std::fs::write(&path, BRIDGE_SCRIPT).map_err(|e| format!("写入网络桥脚本失败: {e}"))?;
    Ok(path)
}

/// 转发器脚本：校验本地调用密钥和固定 chat 目标后，使用 Node 原生 `https`
/// 栈流式转发。不读磁盘、不执行外部命令。
const BRIDGE_SCRIPT: &str = r#"'use strict';
const crypto = require('node:crypto');
const http = require('node:http');
const https = require('node:https');

const agent = new https.Agent({
  keepAlive: true,
  maxSockets: 64,
  minVersion: 'TLSv1.2',
});

function stripHopByHop(headers) {
  for (const key of [
    'x-wb-target',
    'x-wb-bridge-token',
    'host',
    'connection',
    'proxy-connection',
    'keep-alive',
    'upgrade',
    'transfer-encoding',
    'te',
    'trailer',
  ]) {
    delete headers[key];
  }
  return headers;
}

let bridgeToken;
const server = http.createServer((req, res) => {
  const supplied = req.headers['x-wb-bridge-token'];
  if (typeof supplied !== 'string') {
    res.writeHead(403, { 'content-type': 'text/plain' });
    res.end('forbidden');
    return;
  }
  const suppliedBytes = Buffer.from(supplied);
  const expectedBytes = Buffer.from(bridgeToken);
  if (suppliedBytes.length !== expectedBytes.length ||
      !crypto.timingSafeEqual(suppliedBytes, expectedBytes)) {
    res.writeHead(403, { 'content-type': 'text/plain' });
    res.end('forbidden');
    return;
  }
  if (req.method !== 'POST' || req.url !== '/v2/chat/completions') {
    res.writeHead(404, { 'content-type': 'text/plain' });
    res.end('not found');
    return;
  }

  const target = req.headers['x-wb-target'];
  if (typeof target !== 'string') {
    res.writeHead(400, { 'content-type': 'text/plain' });
    res.end('missing X-WB-Target');
    return;
  }
  if (target !== 'https://www.workbuddy.cn/v2/chat/completions') {
    res.writeHead(403, { 'content-type': 'text/plain' });
    res.end('target is not an allowed WorkBuddy chat endpoint');
    return;
  }

  const headers = stripHopByHop({ ...req.headers });
  const upstream = https.request(
    {
      protocol: 'https:',
      hostname: 'www.workbuddy.cn',
      port: 443,
      path: '/v2/chat/completions',
      method: 'POST',
      headers,
      agent,
    },
    (upstreamRes) => {
      const out = { ...upstreamRes.headers };
      delete out['transfer-encoding'];
      delete out['connection'];
      delete out['keep-alive'];
      res.writeHead(upstreamRes.statusCode || 502, out);
      upstreamRes.pipe(res);
    },
  );
  upstream.setTimeout(600000, () => upstream.destroy(new Error('upstream timeout')));
  upstream.on('error', (error) => {
    if (!res.headersSent) {
      res.writeHead(502, { 'content-type': 'application/json' });
    }
    try {
      res.end(JSON.stringify({ error: String((error && (error.message || error)) || error) }));
    } catch {}
  });
  req.pipe(upstream);
});

server.on('error', (error) => {
  try { process.stderr.write(String(error) + '\n'); } catch {}
  process.exit(1);
});

let bootstrap = '';
let started = false;
process.stdin.setEncoding('utf8');
process.stdin.on('data', (chunk) => {
  if (started) return;
  bootstrap += chunk;
  const newline = bootstrap.indexOf('\n');
  if (newline === -1) {
    if (bootstrap.length > 128) process.exit(1);
    return;
  }
  const token = bootstrap.slice(0, newline).trim();
  if (!/^[a-f0-9]{32}$/.test(token)) process.exit(1);
  bootstrap = '';
  started = true;
  bridgeToken = token;
  server.listen(0, '127.0.0.1', () => {
    process.stdout.write(JSON.stringify({ port: server.address().port }) + '\n');
  });
});

// 父进程（wb-switch）退出后 stdin 会关闭，桥随之退出，避免孤儿进程。
process.stdin.on('end', () => process.exit(0));
process.stdin.on('error', () => process.exit(0));
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_script_authenticates_and_restricts_targets() {
        assert!(BRIDGE_SCRIPT.contains("X-WB-Target"));
        assert!(BRIDGE_SCRIPT.contains("x-wb-bridge-token"));
        assert!(BRIDGE_SCRIPT.contains("crypto.timingSafeEqual"));
        assert!(BRIDGE_SCRIPT.contains("www.workbuddy.cn"));
        assert!(BRIDGE_SCRIPT.contains("/v2/chat/completions"));
        assert!(BRIDGE_SCRIPT.contains("https.request"));
        assert!(!BRIDGE_SCRIPT.contains("/__health"));
        assert!(!BRIDGE_SCRIPT.contains("child_process"));
    }

    /// 真机冒烟：需要本机安装 WorkBuddy。默认忽略：
    /// `cargo test -p wb-switch-core --lib node_bridge -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn bridge_forwards_https_request() {
        let bridge = ensure().await.expect("网络桥应能启动");
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()
            .expect("client");
        let resp = client
            .post(format!(
                "http://127.0.0.1:{}/v2/chat/completions",
                bridge.port
            ))
            .header(
                "X-WB-Target",
                "https://www.workbuddy.cn/v2/chat/completions",
            )
            .header("X-WB-Bridge-Token", &bridge.token)
            .json(&serde_json::json!({"model":"","messages":[],"stream":false}))
            .send()
            .await
            .expect("bridge request");
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        eprintln!("[网络桥] smoke status={status}");
        assert_ne!(body, "forbidden", "请求未通过本地密钥校验");
        assert_ne!(body, "not found", "请求未通过本地路径校验");
        assert_ne!(body, "missing X-WB-Target", "请求缺少目标地址");
        assert_ne!(body, "bad X-WB-Target", "请求目标地址格式非法");
        assert!(
            !body.contains("target is not an allowed WorkBuddy chat endpoint"),
            "请求未通过本地目标校验: {body}"
        );
    }
}
