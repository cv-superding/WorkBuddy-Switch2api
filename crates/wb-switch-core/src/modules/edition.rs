//! 版本（国内版 / 国际版）定义。
//!
//! 客户端、认证文件与 API 域名差异实测确认（2026-09-24）；国际版签到路径来自社区报告：
//! https://github.com/L0NE-6/WorkBuddy-Daily/blob/main/workbuddy_intl_daily.py
//! 社区实现非官方文档，路径/字段可能变化。

//! | 项 | 国内版 | 国际版 |
//! |---|---|---|
//! | 官方认证文件 | `workbuddy-desktop.info` | `workbuddy-desktop-ai.info` |
//! | 客户端进程 | `WorkBuddy(.exe)` | `WorkBuddyAI(.exe)` |
//! | 应用数据目录 | `~/.workbuddy` | `~/.workbuddy-ai` |
//! | API 域名 | `www.codebuddy.cn` | `www.workbuddy.ai` |
//! | `auth.scope` | 无 | `openid profile offline_access email` |
//!
//! 两个认证文件同目录、结构几乎一致，只有上面几处差异。
//! **登录身份由认证文件决定**（里面有 access/refresh token）；
//! 应用数据目录下的 `storage/skeleton/account-snapshot.json` 是客户端自己记的
//! 「当前 uid」，国际版有、国内版当前版本没有 —— 切换时两个都写更稳。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 官方桌面端版本号兜底值（探测不到本机安装版本时使用）。
///
/// chat 反代、token 刷新、Turing SDK 的 `configure()` 共用同一个版本号；
/// 这个值必须与请求里 `X-IDE-Version`、UA 两段保持一致，否则又是新的判据。
pub const DESKTOP_VERSION: &str = "5.13.2";
/// 官方桌面端内置 CLI 的版本号（UA 第三段）。
pub const DESKTOP_CLI_VERSION: &str = "2.185.0";

/// 官方 Linux 桌面端的版本号兜底值。
///
/// 腾讯的 Linux 渠道（`copilot.tencent.com/v2/update?platform=workbuddy-linux-x64-deb`
/// 等）截至 2026-12 最新仍是 5.11.8，**不存在 5.13.x 的 Linux 版**。Linux 上
/// 报 5.13.2 等于自称一个不存在的客户端版本。
pub const LINUX_DESKTOP_VERSION: &str = "5.11.8";
/// 官方 Linux 5.11.8 内置 CLI 的版本号（`cli/package.json`）。
pub const LINUX_DESKTOP_CLI_VERSION: &str = "2.176.0";
/// 官方 Linux 包的默认安装目录（deb / rpm 相同）。
pub const LINUX_INSTALL_DIR: &str = "/opt/WorkBuddy";

/// 反代出站时自报的客户端平台（官方 `X-Client-Platform` 的取值）。
///
/// 官方桌面端在第一方请求上统一带 `X-Client-Version / X-Client-Platform /
/// X-Client-Product`（`client-identity.js`），平台取值只有 `windows` /
/// `macos` / `linux` 三种。Linux 版拿不到 Turing 设备令牌（官方 SDK 只编译了
/// darwin / win32），上游显然靠平台区分「本来就没有设备令牌的客户端」和
/// 「设备令牌缺失的可疑客户端」—— 所以 Linux 上必须如实自报 `linux`，并且
/// 整套请求形状对齐官方 Linux 客户端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientPlatform {
    Windows,
    MacOs,
    Linux,
}

impl ClientPlatform {
    /// 本进程所在平台。其它 Unix 一律按 Linux 处理（同样没有 Turing SDK）。
    pub fn current() -> Self {
        if cfg!(windows) {
            ClientPlatform::Windows
        } else if cfg!(target_os = "macos") {
            ClientPlatform::MacOs
        } else {
            ClientPlatform::Linux
        }
    }

    /// `X-Client-Platform` 的取值。
    pub fn header_value(self) -> &'static str {
        match self {
            ClientPlatform::Windows => "windows",
            ClientPlatform::MacOs => "macos",
            ClientPlatform::Linux => "linux",
        }
    }
}

/// 本进程是否按官方 Linux 客户端的形态出站。
pub fn is_linux_client() -> bool {
    ClientPlatform::current() == ClientPlatform::Linux
}

/// 本机正在使用的官方桌面端版本号。
///
/// 从 `versions/<ver>/WorkBuddy-app.exe` 的目录名探测；探测不到才退回
/// [`DESKTOP_VERSION`]。动态探测的意义：用户升级到 5.13.3 后，反代不会还拿
/// 5.13.2 的 UA 去打上游，形成「令牌版本与请求版本不一致」的指纹。
///
/// Linux 上读本机 `/opt/WorkBuddy` 安装的版本，读不到退回
/// [`LINUX_DESKTOP_VERSION`]。
pub fn desktop_version() -> String {
    use std::sync::OnceLock;

    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            if is_linux_client() {
                return linux_installed_versions()
                    .0
                    .unwrap_or_else(|| LINUX_DESKTOP_VERSION.to_string());
            }
            #[cfg(windows)]
            {
                if let Some(exe) =
                    crate::modules::process::windows_workbuddy_exe_path_for(Edition::Domestic)
                {
                    if let Some(ver) = exe
                        .parent()
                        .and_then(|dir| dir.file_name())
                        .and_then(|name| name.to_str())
                        .map(str::trim)
                        .filter(|ver| {
                            !ver.is_empty()
                                && ver.len() <= 32
                                && ver
                                    .chars()
                                    .all(|c| c.is_ascii_digit() || c == '.' || c == '-')
                        })
                    {
                        return ver.to_string();
                    }
                }
            }
            DESKTOP_VERSION.to_string()
        })
        .clone()
}

/// 官方桌面端三段式 UA。
///
/// 国内 chat 与 token 刷新都必须带它：上游按「UA 是否像官方桌面端」判渠道，
/// 刷新链路拿浏览器 UA 去打，会被风控连同 refresh token 一起吊销。
pub fn desktop_user_agent() -> String {
    let version = desktop_version();
    let cli = desktop_cli_version();
    format!("WorkBuddy/{version} WorkBuddy/{version} CLI/{cli}")
}

/// 官方桌面端内置 CLI 的版本号（UA 第三段、请求体 `harnessVersion`）。
///
/// Linux 上读本机安装的 `cli/package.json`，读不到退回
/// [`LINUX_DESKTOP_CLI_VERSION`]；其它平台固定为 [`DESKTOP_CLI_VERSION`]。
pub fn desktop_cli_version() -> String {
    use std::sync::OnceLock;

    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            if is_linux_client() {
                return linux_installed_versions()
                    .1
                    .unwrap_or_else(|| LINUX_DESKTOP_CLI_VERSION.to_string());
            }
            DESKTOP_CLI_VERSION.to_string()
        })
        .clone()
}

/// 官方 Linux 安装目录（`WB_SWITCH_WORKBUDDY_DIR` 可覆盖，便于非默认路径安装）。
pub fn linux_install_dir() -> PathBuf {
    std::env::var_os("WB_SWITCH_WORKBUDDY_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(LINUX_INSTALL_DIR))
}

/// 读本机官方 Linux 安装的 `(桌面端版本, CLI 版本)`。
fn linux_installed_versions() -> (Option<String>, Option<String>) {
    let resources = linux_install_dir().join("resources");
    let app = read_asar_package_version(&resources.join("app.asar"));
    let cli = std::fs::read_to_string(
        resources
            .join("app.asar.unpacked")
            .join("cli")
            .join("package.json"),
    )
    .ok()
    .and_then(|raw| package_version(&raw));
    (app, cli)
}

fn package_version(raw: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    parsed
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|v| is_plain_version(v))
        .map(str::to_string)
}

fn is_plain_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 32
        && v.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-')
}

/// 从 Electron `app.asar` 里读根 `package.json` 的 `version`。
///
/// asar 布局：`u32 4 | u32 header_size | u32 payload_size | u32 json_len | json`，
/// 文件数据从 `8 + header_size` 开始，`files[*].offset` 相对于该位置。
fn read_asar_package_version(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = std::fs::File::open(path).ok()?;
    let mut prefix = [0u8; 16];
    file.read_exact(&mut prefix).ok()?;
    let word = |i: usize| u32::from_le_bytes([prefix[i], prefix[i + 1], prefix[i + 2], prefix[i + 3]]);
    let header_size = word(4) as u64;
    let json_len = word(12) as usize;
    if json_len == 0 || json_len > 64 * 1024 * 1024 {
        return None;
    }
    let mut header = vec![0u8; json_len];
    file.read_exact(&mut header).ok()?;
    let header: serde_json::Value = serde_json::from_slice(&header).ok()?;
    let entry = header.get("files")?.get("package.json")?;
    let size = entry.get("size")?.as_u64()?;
    if size == 0 || size > 1024 * 1024 {
        return None;
    }
    let offset: u64 = match entry.get("offset")? {
        serde_json::Value::String(s) => s.parse().ok()?,
        serde_json::Value::Number(n) => n.as_u64()?,
        _ => return None,
    };
    file.seek(SeekFrom::Start(8 + header_size + offset)).ok()?;
    let mut raw = vec![0u8; size as usize];
    file.read_exact(&mut raw).ok()?;
    package_version(std::str::from_utf8(&raw).ok()?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edition {
    #[default]
    Domestic,
    International,
}

impl Edition {
    pub const ALL: [Edition; 2] = [Edition::Domestic, Edition::International];

    /// 持久化用的稳定标识（写进 `accounts.json`）。
    pub fn key(self) -> &'static str {
        match self {
            Edition::Domestic => "domestic",
            Edition::International => "international",
        }
    }

    /// 界面展示名。
    pub fn label(self) -> &'static str {
        match self {
            Edition::Domestic => "国内版",
            Edition::International => "国际版",
        }
    }

    /// 官方认证文件名。
    pub fn auth_file_name(self) -> &'static str {
        match self {
            Edition::Domestic => "workbuddy-desktop.info",
            Edition::International => "workbuddy-desktop-ai.info",
        }
    }

    /// 应用数据目录名（home 下）。
    pub fn data_dir_name(self) -> &'static str {
        match self {
            Edition::Domestic => ".workbuddy",
            Edition::International => ".workbuddy-ai",
        }
    }

    /// 客户端进程名（不含扩展名）。
    pub fn process_name(self) -> &'static str {
        match self {
            Edition::Domestic => "WorkBuddy",
            Edition::International => "WorkBuddyAI",
        }
    }

    /// API 域名（写进 auth 文件的 `auth.domain`）。
    pub fn api_domain(self) -> &'static str {
        match self {
            Edition::Domestic => "www.codebuddy.cn",
            Edition::International => "www.workbuddy.ai",
        }
    }

    /// API 基址。**国际版必须用 workbuddy.ai**——拿国内域名去刷新国际版
    /// refresh token 会被 401 掉，这是「国际版刷新失败」的根因。
    /// 对照 changexbc/workbuddy-switch 的 `WbVariant::api_endpoint`。
    pub fn api_endpoint(self) -> &'static str {
        match self {
            Edition::Domestic => "https://www.codebuddy.cn",
            Edition::International => "https://www.workbuddy.ai",
        }
    }

    /// 设备码流程接口前缀。上游实测**两档位相同**。
    pub fn api_prefix(self) -> &'static str {
        "/v2/plugin"
    }

    /// OAuth `platform` 参数。
    ///
    /// ⚠️ **两个版本不一样**：国内 `workbuddy`，国际 `workbuddy-ai`。
    /// 用错会拿到不属于该档位的登录态。对照上游 `WbVariant::oauth_platform`。
    pub fn oauth_platform(self) -> &'static str {
        match self {
            Edition::Domestic => "workbuddy",
            Edition::International => "workbuddy-ai",
        }
    }

    /// CodeBuddy 系产品的规范产品域（注入会话时用）。
    pub fn codebuddy_domain(self) -> &'static str {
        match self {
            Edition::Domestic => "www.codebuddy.cn",
            Edition::International => "www.codebuddy.ai",
        }
    }

    /// billing 类接口的路径候选。
    ///
    /// 国际版前缀与国内不同（`/billing/meter/…`），只有 **HTTP 404** 才允许回落到
    /// `/v2/billing/meter/…`；401 / 业务错误码 / 传输错误都不是路径问题。
    /// 对照上游 `WbVariant::billing_paths`。
    pub fn billing_paths(self, path: &str) -> Vec<String> {
        match self {
            Edition::Domestic => vec![path.to_string()],
            Edition::International => {
                let primary = path
                    .strip_prefix("/v2")
                    .map(|rest| format!("/billing/meter{rest}"))
                    .unwrap_or_else(|| path.to_string());
                let fallback = format!("/v2{primary}");
                if fallback == primary {
                    vec![primary]
                } else {
                    vec![primary, fallback]
                }
            }
        }
    }

    /// 是否支持每日签到路径。
    ///
    /// 国际版的社区报告实现尚未由官方文档确认。
    pub fn supports_checkin(self) -> bool {
        true
    }

    /// 是否支持成长中心（派猫猫旅行）。**仅国内版**。
    pub fn supports_travel(self) -> bool {
        matches!(self, Edition::Domestic)
    }

    /// 国际版识别用的域名后缀。
    ///
    /// 只认后缀，不认相似域名——`www.workbuddy.ai.evil.com` 的后缀是 `.evil.com`，
    /// 不会被误判成国际版。对照上游 `has_ai_domain_suffix`。
    pub const AI_DOMAIN_SUFFIX: &'static str = ".workbuddy.ai";

    /// 该档位与响应的 `domain` 是否相符（跨档位响应拦截）。空域名视为相符。
    pub fn matches_domain(self, domain: &str) -> bool {
        let d = domain.trim();
        if d.is_empty() {
            return true;
        }
        let is_ai = d.to_ascii_lowercase().ends_with(Self::AI_DOMAIN_SUFFIX);
        match self {
            Edition::International => is_ai,
            Edition::Domestic => !is_ai,
        }
    }

    /// 应用数据目录 `~/.workbuddy` 或 `~/.workbuddy-ai`。
    pub fn data_dir(self) -> PathBuf {
        super::config::home_dir().join(self.data_dir_name())
    }

    /// 客户端配置根目录：优先 `WORKBUDDY_CONFIG_DIR`，否则 `~/.workbuddy` / `~/.workbuddy-ai`。
    pub fn config_root(self) -> PathBuf {
        self.config_root_in(&super::config::home_dir())
    }

    fn config_root_in(self, home: &Path) -> PathBuf {
        if let Ok(dir) = std::env::var("WORKBUDDY_CONFIG_DIR") {
            let dir = dir.trim();
            if !dir.is_empty() {
                return PathBuf::from(dir);
            }
        }
        home.join(self.data_dir_name())
    }

    /// 官方认证文件完整路径。
    ///
    /// 🔴 **5.13.1 起客户端把认证文件迁到数据目录下的 `auth/`**（issue #8）：
    ///
    /// ```text
    /// 旧：%LOCALAPPDATA%\CodeBuddyExtension\Data\Public\auth\workbuddy-desktop.info
    /// 新：~/.workbuddy/auth/workbuddy-desktop.info   （迁移时写 .migrated 标记，result=copied）
    /// ```
    ///
    /// 迁移是「复制」，旧路径那份**还在**，但客户端只读新路径 ⇒ 继续写旧路径等于没写，
    /// 切换静默失效。所以：新路径存在（或客户端已写迁移/登出标记）就一律用它；
    /// 不存在（老客户端 / 未迁移）才回落旧路径。
    pub fn auth_file_path(self) -> PathBuf {
        self.auth_file_path_in(&super::config::home_dir())
    }

    pub(crate) fn auth_file_path_in(self, home: &Path) -> PathBuf {
        let migrated = self
            .config_root_in(home)
            .join("auth")
            .join(self.auth_file_name());
        let migrated_marker = append_suffix(&migrated, ".migrated");
        let logged_out_marker = append_suffix(&migrated, ".logged-out");
        if migrated.exists() || migrated_marker.exists() || logged_out_marker.exists() {
            return migrated;
        }
        let legacy = self.legacy_auth_file_path_in(home);
        if legacy.exists() {
            return legacy;
        }
        if self.client_supports_relocated_auth(home).unwrap_or(false) {
            return migrated;
        }
        legacy
    }

    fn client_supports_relocated_auth(self, home: &Path) -> Option<bool> {
        let root = self.config_root_in(home);
        for file in ["last-launch.json", "startup-seed-version.json"] {
            let text = std::fs::read_to_string(root.join(file)).ok()?;
            let value: serde_json::Value = serde_json::from_str(&text).ok()?;
            let version = value
                .get("version")
                .or_else(|| value.get("appVersion"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty());
            if let Some(version) = version {
                return Some(version_at_least(version, (5, 13, 0)));
            }
        }
        None
    }

    /// 5.13.1 之前的认证文件路径（迁移后客户端不再读，仅用于兼容性双写与回滚）。
    pub fn legacy_auth_file_path(self) -> PathBuf {
        self.legacy_auth_file_path_in(&super::config::home_dir())
    }

    fn legacy_auth_file_path_in(self, home: &Path) -> PathBuf {
        #[cfg(target_os = "macos")]
        let dir = home.join("Library/Application Support/CodeBuddyExtension/Data/Public/auth");
        #[cfg(target_os = "windows")]
        let dir = home.join("AppData/Local/CodeBuddyExtension/Data/Public/auth");
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let dir = home.join(".local/share/CodeBuddyExtension/Data/Public/auth");
        dir.join(self.auth_file_name())
    }

    /// 切换前备份认证文件时的文件名前缀。
    pub fn backup_prefix(self) -> &'static str {
        match self {
            Edition::Domestic => "workbuddy-desktop",
            Edition::International => "workbuddy-desktop-ai",
        }
    }

    /// 客户端自己记的「当前账号」快照。
    ///
    /// 参考 Harvey-Will/workbuddy-tools（MIT）的 `core/editions.py::account_snapshot_path`。
    /// ⚠️ 本机实测：**国际版存在、国内版当前版本没有该文件** —— 不存在时跳过即可。
    pub fn account_snapshot_path(self) -> PathBuf {
        self.data_dir()
            .join("storage")
            .join("skeleton")
            .join("account-snapshot.json")
    }

    // ---------------------------------------------------------------- 会话三件套
    //
    // 🔴 **2026-09-24 修正**：上游 `variant.rs` 用「数据根有没有 `projects/`」做能力探测，
    // 结论是国际版不支持会话复制。**本机实测这个结论是错的**：
    // `~/.workbuddy-ai` 下有完整的 `workbuddy.db`(sessions 表) + `projects/{workspace}/{cid}.jsonl`
    // + `edge-sync-mapping-v3.db`，与国内版结构一致（只是数据库文件名带版本后缀）。
    // 所以这里改成**真正按路径探测**，而不是照抄上游的结论。

    /// 会话元数据库（`workbuddy.db`，含 `sessions` 表）。
    pub fn db_path(self) -> PathBuf {
        self.data_dir().join("workbuddy.db")
    }

    /// 会话正文目录（`projects/{workspace}/{cid}.jsonl`）。
    pub fn projects_dir(self) -> PathBuf {
        self.data_dir().join("projects")
    }

    /// 历史任务目录（`tasks/{cid}/…`）。
    pub fn tasks_dir(self) -> PathBuf {
        self.data_dir().join("tasks")
    }

    /// 附件仓库（`blobs/{前两位}/{sha256}`）。**文件名就是内容的 SHA256**，
    /// 所以天然可以去重：同名即同内容。
    pub fn blobs_dir(self) -> PathBuf {
        self.data_dir().join("blobs")
    }

    /// 产物索引目录（`artifact-index/{cid}.json`）。
    pub fn artifact_index_dir(self) -> PathBuf {
        self.data_dir().join("artifact-index")
    }

    /// 文件改动历史目录（`file-history/{cid}/…`）。
    pub fn file_history_dir(self) -> PathBuf {
        self.data_dir().join("file-history")
    }

    /// 工作区文件快照目录（`workspace/sessions/{cid}/…`）—— 全部数据里最大的一块。
    pub fn workspace_sessions_dir(self) -> PathBuf {
        self.data_dir().join("workspace").join("sessions")
    }

    /// 云端映射库的**默认**文件名。
    ///
    /// ⚠️ 实测两个档位**文件名不同且带版本号**：国内 `edge-sync-mapping.db`、
    /// 国际 `edge-sync-mapping-v3.db`。版本号会随客户端升级变化，所以运行期一律走
    /// `session::resolve_edge_sync_db()` 的**目录探测**，这里只作为兜底默认值。
    pub fn edge_sync_db_name(self) -> &'static str {
        match self {
            Edition::Domestic => "edge-sync-mapping.db",
            Edition::International => "edge-sync-mapping-v3.db",
        }
    }

    /// 兜底用的云端映射库路径（探测不到时才用；文件不存在会被调用方跳过）。
    pub fn edge_sync_db_path(self) -> PathBuf {
        self.data_dir().join(self.edge_sync_db_name())
    }

    /// 能力探测：该档位是否支持会话复制 / 共享。
    ///
    /// 判据是**磁盘实况**（`workbuddy.db` 与 `projects/` 都在），不依赖客户端品牌，
    /// 版本升级后也不会误判。探测失败时调用方应跳过会话操作而不是报错。
    pub fn supports_session_sharing(self) -> bool {
        self.db_path().is_file() && self.projects_dir().is_dir()
    }

    /// 客户端安装目录的候选父目录（供扫描 exe 用）。
    pub fn install_parent_dirs(self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            out.push(PathBuf::from(local).join("Programs"));
        }
        // 本机实测两个客户端都装在 F:\AdobeAll\ 下，其它盘符也可能。
        for drive in ["C:", "D:", "E:", "F:", "G:"] {
            out.push(PathBuf::from(format!("{drive}/AdobeAll")));
            out.push(PathBuf::from(format!("{drive}/")));
        }
        out
    }
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn version_at_least(version: &str, want: (u32, u32, u32)) -> bool {
    let mut parts = version.trim().split('.');
    let (Some(major), Some(minor), Some(patch)) = (
        parts.next().and_then(|s| s.parse::<u32>().ok()),
        parts.next().and_then(|s| s.parse::<u32>().ok()),
        parts.next().and_then(|s| s.parse::<u32>().ok()),
    ) else {
        return false;
    };
    (major, minor, patch) >= want
}

/// 宽松解析：兼容上游的 `cn`/`ai`，以及 `intl`/`global`/`国内版` 等写法。
/// 未知值回落到国内版（与上游 `WbVariant::parse` 一致，保持向后兼容）。
pub fn parse_lenient(raw: &str) -> Edition {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ai" | "intl" | "global" | "international" | "workbuddyai" | "workbuddy-ai" | "国际版"
        | "国际" => Edition::International,
        _ => Edition::Domestic,
    }
}

/// 从账号记录判定档位。对照上游 `WbVariant::from_account`：
/// **显式字段优先，域名后缀兜底**。
///
/// - 先读 `variant`（上游字段名），再读本项目历史用的 `edition`
/// - 都没有时按 `domain` 是否以 `.workbuddy.ai` 结尾判定
pub fn edition_of(acc: &serde_json::Value) -> Edition {
    for key in ["variant", "edition"] {
        if let Some(raw) = acc.get(key).and_then(|v| v.as_str()) {
            if !raw.trim().is_empty() {
                return parse_lenient(raw);
            }
        }
    }
    let domain = acc.get("domain").and_then(|v| v.as_str()).unwrap_or("");
    if domain
        .trim()
        .to_ascii_lowercase()
        .ends_with(Edition::AI_DOMAIN_SUFFIX)
    {
        Edition::International
    } else {
        Edition::Domestic
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_match_measured_values() {
        assert_eq!(Edition::Domestic.auth_file_name(), "workbuddy-desktop.info");
        assert_eq!(
            Edition::International.auth_file_name(),
            "workbuddy-desktop-ai.info"
        );
    }

    #[test]
    fn data_dirs_and_processes_are_distinct() {
        assert_ne!(Edition::Domestic.data_dir_name(), Edition::International.data_dir_name());
        assert_ne!(Edition::Domestic.process_name(), Edition::International.process_name());
        assert_eq!(Edition::International.api_domain(), "www.workbuddy.ai");
    }

    #[test]
    fn parse_lenient_defaults_to_domestic() {
        assert_eq!(parse_lenient("international"), Edition::International);
        assert_eq!(parse_lenient("国际版"), Edition::International);
        assert_eq!(parse_lenient("intl"), Edition::International);
        assert_eq!(parse_lenient("domestic"), Edition::Domestic);
        assert_eq!(parse_lenient(""), Edition::Domestic);
        assert_eq!(parse_lenient("随便什么"), Edition::Domestic);
    }

    #[test]
    fn edition_of_reads_json_field() {
        assert_eq!(edition_of(&serde_json::json!({"edition": "international"})), Edition::International);
        assert_eq!(edition_of(&serde_json::json!({})), Edition::Domestic);
    }

    #[test]
    fn session_paths_are_per_edition() {
        // 两个档位的会话库/正文目录/映射库都必须落在各自的数据目录下，不能串
        let cn = Edition::Domestic;
        let ai = Edition::International;
        assert!(cn.db_path().to_string_lossy().contains(".workbuddy"));
        assert!(ai.db_path().to_string_lossy().contains(".workbuddy-ai"));
        assert_ne!(cn.db_path(), ai.db_path());
        assert_ne!(cn.projects_dir(), ai.projects_dir());
        assert_ne!(cn.edge_sync_db_name(), ai.edge_sync_db_name());
    }

    #[test]
    fn edge_sync_db_names_match_measured_values() {
        // 实测：国内 `edge-sync-mapping.db`（无版本后缀）、国际 `edge-sync-mapping-v3.db`
        assert_eq!(Edition::Domestic.edge_sync_db_name(), "edge-sync-mapping.db");
        assert_eq!(
            Edition::International.edge_sync_db_name(),
            "edge-sync-mapping-v3.db"
        );
    }

    #[test]
    fn auth_path_uses_config_override_and_migration_markers() {
        let home = std::env::temp_dir().join(format!("wb-edition-auth-{}", uuid::Uuid::new_v4()));
        let edition = Edition::Domestic;
        let legacy = edition.legacy_auth_file_path_in(&home);
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, b"{}").unwrap();
        assert_eq!(edition.auth_file_path_in(&home), legacy);

        let migrated = home.join(".workbuddy").join("auth").join(edition.auth_file_name());
        std::fs::create_dir_all(migrated.parent().unwrap()).unwrap();
        std::fs::write(append_suffix(&migrated, ".migrated"), b"").unwrap();
        assert_eq!(edition.auth_file_path_in(&home), migrated);

        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn auth_path_uses_config_dir_environment_override() {
        let home = std::env::temp_dir().join(format!("wb-edition-config-{}", uuid::Uuid::new_v4()));
        let config = std::env::temp_dir().join(format!("wb-edition-override-{}", uuid::Uuid::new_v4()));
        let edition = Edition::Domestic;
        let migrated = config.join("auth").join(edition.auth_file_name());
        std::fs::create_dir_all(migrated.parent().unwrap()).unwrap();
        std::fs::write(&migrated, b"{}").unwrap();

        std::env::set_var("WORKBUDDY_CONFIG_DIR", &config);
        assert_eq!(edition.auth_file_path_in(&home), migrated);
        std::env::remove_var("WORKBUDDY_CONFIG_DIR");
        std::fs::remove_dir_all(config).unwrap();
    }

    #[test]
    fn session_sharing_capability_is_probed_from_disk_not_hardcoded() {
        // 判据必须是「workbuddy.db 存在 && projects/ 存在」这条磁盘事实，
        // 而不是写死的常量或客户端品牌 —— 这样版本升级后不会误判。
        for e in Edition::ALL {
            assert_eq!(
                e.supports_session_sharing(),
                e.db_path().is_file() && e.projects_dir().is_dir(),
                "{} 的能力探测与磁盘实况不一致",
                e.label()
            );
        }
    }
}
