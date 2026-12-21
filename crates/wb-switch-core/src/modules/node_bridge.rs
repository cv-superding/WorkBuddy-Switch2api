//! 官方运行时网络桥（Electron-as-Node）。
//!
//! ## 为什么需要它
//!
//! 把请求头、请求体、设备令牌全部对齐之后，issue #11 的「首条 200、第二条
//! 401 / Session has been revoked」仍然可以复现。剩下的差异在**传输层**：
//!
//! - 官方 CLI daemon 是 `Electron + Node`，TLS 走 BoringSSL，ALPN / 握手扩展
//!   与 Chromium 同源；
//! - 反代是 Rust `reqwest + rustls`，TLS ClientHello 是另一套指纹；
//! - 官方走 HTTP/1.1 长连接（Node `https`），反代默认可能连 HTTP/2 都不协商。
//!
//! 上游风控完全可以在 TLS 层区分「这是不是官方客户端」，这与请求头是否齐全
//! 无关。最彻底、也最符合第一性原理的做法：**借官方自己的运行时发请求**。
//!
//! ## 形态
//!
//! 在 127.0.0.1 上起一个极小的 HTTP 转发器（Node），反代把
//! `POST http://127.0.0.1:<port>/v2/chat/completions` 交给它，真正的目标地址
//! 放在 `X-WB-Target`。转发器用 Node `https.request` 出网，响应原样流回。
//!
//! 这样 TLS 指纹、HTTP 版本、头顺序都与官方 CLI 一致；反代侧仍是普通的
//! reqwest 流式响应，不用改 SSE 解析。
//!
//! 未安装 WorkBuddy、设置了 `WB_UPSTREAM_PROXY` 或
//! `WB_SWITCH_DISABLE_NODE_BRIDGE=1` 时自动退回直连。

use std::path::PathBuf;
use std::time::Duration;

use crate::modules::edition::Edition;

const READY_TIMEOUT: Duration = Duration::from_secs(12);

struct Bridge {
    port: u16,
    child: tokio::process::Child,
    /// 父进程退出时管道关闭，脚本据此自行退出，避免留下孤儿进程。
    _stdin: tokio::process::ChildStdin,
}

static BRIDGE: tokio::sync::Mutex<Option<Bridge>> = tokio::sync::Mutex::const_new(None);

/// 取得桥的本地端口；不可用时返回 `None`（调用方退回直连）。
pub async fn ensure() -> Option<u16> {
    if std::env::var_os("WB_SWITCH_DISABLE_NODE_BRIDGE").is_some() {
        return None;
    }
    let mut guard = BRIDGE.lock().await;
    if let Some(bridge) = guard.as_mut() {
        match bridge.child.try_wait() {
            Ok(None) => return Some(bridge.port),
            _ => *guard = None,
        }
    }
    match spawn().await {
        Ok(bridge) => {
            let port = bridge.port;
            *guard = Some(bridge);
            Some(port)
        }
        Err(error) => {
            eprintln!("[网络桥] 启动官方运行时失败，退回 reqwest 直连: {error}");
            None
        }
    }
}

async fn spawn() -> Result<Bridge, String> {
    let exe = workbuddy_node_exe().ok_or_else(|| "未找到已安装的 WorkBuddy".to_string())?;
    let script = ensure_script()?;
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
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "网络桥没有 stdin".to_string())?;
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
    Ok(Bridge { port, child, _stdin: stdin })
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

#[cfg(not(windows))]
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

/// 转发器脚本：只做一件事 —— 把 `X-WB-Target` 指向的 HTTPS 请求用 Node
/// 原生 `https` 栈发出去，并把响应流式写回。不读磁盘、不执行外部命令。
const BRIDGE_SCRIPT: &str = r#"'use strict';
const http = require('node:http');
const https = require('node:https');
const { URL } = require('node:url');

const agent = new https.Agent({
  keepAlive: true,
  maxSockets: 64,
  minVersion: 'TLSv1.2',
});

function stripHopByHop(headers) {
  for (const key of [
    'x-wb-target',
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

const server = http.createServer((req, res) => {
  if (req.url === '/__health') {
    res.writeHead(200, { 'content-type': 'text/plain' });
    res.end('ok');
    return;
  }
  const target = req.headers['x-wb-target'];
  if (!target) {
    res.writeHead(400, { 'content-type': 'text/plain' });
    res.end('missing X-WB-Target');
    return;
  }
  let url;
  try {
    url = new URL(String(target));
  } catch {
    res.writeHead(400, { 'content-type': 'text/plain' });
    res.end('bad X-WB-Target');
    return;
  }
  if (url.protocol !== 'https:') {
    res.writeHead(400, { 'content-type': 'text/plain' });
    res.end('only https targets are allowed');
    return;
  }
  const headers = stripHopByHop({ ...req.headers });
  const upstream = https.request(
    {
      protocol: 'https:',
      hostname: url.hostname,
      port: url.port || 443,
      path: url.pathname + url.search,
      method: req.method,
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
      res.end(JSON.stringify({ error: String((error && error.message) || error) }));
    } catch {}
  });
  req.pipe(upstream);
});

server.on('error', (error) => {
  try { process.stderr.write(String(error) + '\n'); } catch {}
  process.exit(1);
});

server.listen(0, '127.0.0.1', () => {
  process.stdout.write(JSON.stringify({ port: server.address().port }) + '\n');
});

// 父进程（wb-switch）退出后 stdin 会关闭，桥随之退出，避免孤儿进程。
process.stdin.resume();
process.stdin.on('end', () => process.exit(0));
process.stdin.on('error', () => process.exit(0));
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_script_forwards_https_only() {
        assert!(BRIDGE_SCRIPT.contains("X-WB-Target"));
        assert!(BRIDGE_SCRIPT.contains("https.request"));
        assert!(BRIDGE_SCRIPT.contains("only https targets are allowed"));
        assert!(!BRIDGE_SCRIPT.contains("child_process"));
    }

    /// 真机冒烟：需要本机安装 WorkBuddy。默认忽略：
    /// `cargo test -p wb-switch-core --lib node_bridge -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn bridge_forwards_https_request() {
        let port = ensure().await.expect("网络桥应能启动");
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("client");
        let resp = client
            .get(format!("http://127.0.0.1:{port}/"))
            .header("X-WB-Target", "https://www.workbuddy.cn/")
            .send()
            .await
            .expect("bridge request");
        eprintln!("[网络桥] smoke status={}", resp.status());
        assert!(
            resp.status().is_success() || resp.status().is_redirection(),
            "网络桥应拿到真实上游响应，实际 {}",
            resp.status()
        );
    }
}
