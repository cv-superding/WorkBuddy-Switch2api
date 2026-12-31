//! 更新防护：关掉 WorkBuddy 自己的自动更新。
//!
//! ## 为什么需要它
//!
//! 本机同时装着国内版和国际版，而 WorkBuddy 的**更新缓存是按用户放的、不分产品**：
//!
//! ```text
//! %LOCALAPPDATA%\@genieworkbuddy-desktop-updater\installer.exe
//! ```
//!
//! 任一版本下载的安装包都躺在这个**共用**目录里，另一个版本启动时看到「版本号更高」
//! 就直接套用，**不校验包属于哪个产品** —— 于是 A 版的程序目录被 B 版覆盖。
//! 实测已发生两次：2026-10-01 国际版被国内包覆盖；2026-10-08 两个独立安装目录
//! 被合并成一个，国内版身份彻底消失（快捷方式全指向同一目录，且那份是国际版身份）。
//!
//! ## 机制（从 app.asar 里读出来的，不是猜的）
//!
//! 更新源地址的三级优先级（`AbstractUpdateService.buildUpdateFeedUrl`）：
//!
//! ```text
//! process.env.WORKBUDDY_UPDATE_URL          ← 最高优先级，本模块用的就是这个
//!   || updateBaseUrlProvider.getUpdateBaseUrl()   （读运行时租户 endpoint）
//!   || "https://copilot.tencent.com"              （硬编码兜底）
//! ```
//!
//! 拼出来的地址形如 `<base>/v2/update?platform=workbuddy-{os}-{arch}&version={ver}&...`。
//! 把环境变量指到一个**黑洞地址**，更新源就永远拉不到东西，自然不会再下载新包。
//!
//! ## 为什么只设环境变量还不够
//!
//! 已经下载到缓存里的包**不看 URL**，启动时照样会被应用。所以本模块做两件事：
//!
//! 1. 设/删用户级 `WORKBUDDY_UPDATE_URL`（拦住后续下载）
//! 2. 把缓存里已下好的 `installer.exe*` 改名隔离（拦住已下载的包被应用）
//!
//! ## 作用域说明
//!
//! 两版共用用户级更新源和暂存目录。单版防护只修改所选版本的启动静默更新设置。

use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::modules::{config, edition::Edition};

#[path = "update_guard_state.rs"]
mod guard_state;
#[path = "update_guard_installs.rs"]
mod installs;
use installs::{discover_installs, GuardPreferences};

// 启动修复、用户修改和目录选择可能来自不同的阻塞线程。
static GUARD_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
// ⚠️ 只在 Windows 上用得到。写成条件导入是必须的 —— 非 Windows 上多一个未使用的
// import，CI 的 `-D warnings` 就会直接把 mac/linux 构建打挂（v1.0.4 栽过一次）。
#[cfg(target_os = "windows")]
use crate::modules::process;

/// 控制更新源的用户级环境变量（asar 里明确写了它优先级最高）。
pub const UPDATE_URL_ENV: &str = "WORKBUDDY_UPDATE_URL";

/// 黑洞地址：连不上、也永远不会返回更新信息。
pub const BLACKHOLE: &str = "http://127.0.0.1:1";

/// 🚨 **更新包会被暂存到两个地方，两个都要管**。
///
/// 2026-10-08 实测：只盯第 1 个是不够的 —— 真正被启动安装的是第 2 个里的 NSIS 包。
/// 日志原文（`~/.workbuddy/logs/update/update-<date>.log`）：
///
/// ```text
/// [win32] Update downloaded:  ...\AppData\Local\Temp\workbuddy-update-x64\WorkBuddy-Setup-5.7.6.40409493.exe
/// [win32] Restored downloaded update from cache: version=5.7.6.40409493
/// [win32] Launching installer: ...\Temp\workbuddy-update-x64\WorkBuddy-Setup-5.7.6.40409493.exe
/// [win32] Using NSIS silent mode (/S --updated /UPDATE=1 /D=<安装目录>)
/// ```
const CACHE_DIR_NAME: &str = "@genieworkbuddy-desktop-updater";

/// `%TEMP%` 下自定义 updater 的暂存目录前缀（实测 `workbuddy-update-x64`）。
const TEMP_STAGING_PREFIX: &str = "workbuddy-update";

/// 🔴 **`product.json` 里控制「启动时静默强制更新」的开关** ——
/// 就是今晚把 5.7.6 装上去的那条路径。日志原文：
/// `[early-silent-startup-update] enabled=true source=product-base`
///
/// 它是**每份安装各自**的配置，所以这里能做到真正的「按版本」禁用，
/// 而不像环境变量那样只能全局。默认值是 `true`。
const STARTUP_UPDATE_KEY: &str = "startupForceAutoUpdate";

/// 隔离已下载包时加的后缀。
const QUARANTINE_MARK: &str = ".disabled-";

/// 产品身份文件的相对路径。
const PRODUCT_JSON_REL: &str = "resources/app.asar.unpacked/cli/product.json";

// ---------------------------------------------------------------- 数据结构

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheFile {
    /// 所在暂存目录（两个位置里的哪一个）。
    pub dir: String,
    pub name: String,
    pub bytes: u64,
    pub size_text: String,
    pub modified: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallInfo {
    pub dir: String,
    /// 从 product.json 读到的档位；读不到就是 None。
    pub edition: Option<String>,
    pub label: String,
    /// `dataFolderName`，如 `.workbuddy-ai`。
    pub data_dir_name: Option<String>,
    pub endpoint: Option<String>,
    pub is_oversea: Option<bool>,
    pub version: Option<String>,
    /// 目录里存在哪些启动器 exe。
    pub exes: Vec<String>,
    /// **最终生效值**：`settings.json` 的用户设置优先，其次 `product.json`。
    /// `false` 才是「已关掉启动静默更新」。
    pub startup_update: Option<bool>,
    /// 单独把 `settings.json`（最高优先级那层）的值带出来，便于排查「改了没生效」。
    pub user_flag: Option<bool>,
    /// 身份与「国内版」这个档位不符时的提醒（非空即值得注意）。
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardStatus {
    pub supported: bool,
    pub platform_note: Option<String>,
    /// 总开关当前是否处于「已禁用更新」。
    pub disabled: bool,
    pub env_name: String,
    pub env_value: Option<String>,
    /// 期望值（禁用时应等于它）。
    pub blackhole: String,
    /// 两个暂存目录（都列出来，别让用户以为只有一个）。
    pub cache_dirs: Vec<String>,
    pub cache_files: Vec<CacheFile>,
    pub cache_bytes: u64,
    pub cache_text: String,
    /// 暂存目录里还有「会被应用」的包（未隔离的安装包）。
    pub cache_active: bool,
    /// 暂存目录是不是已被冻结（显式 DENY 写入）。
    pub cache_frozen: bool,
    pub cache_partially_frozen: bool,
    pub cache_error: Option<String>,
    pub manual_dirs: Vec<PathBuf>,
    pub protected_editions: Vec<Edition>,
    pub preferences_error: Option<String>,
    pub installs: Vec<InstallInfo>,
    /// 还没关掉「启动静默更新」的安装目录数。
    pub installs_needing_patch: u32,
    pub running: Vec<String>,
}

// ---------------------------------------------------------------- 体积格式化

fn human(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

fn mtime_text(p: &Path) -> String {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .map(|t| {
            let dt: chrono::DateTime<chrono::Local> = t.into();
            dt.format("%Y-%m-%d %H:%M").to_string()
        })
        .unwrap_or_else(|_| "—".to_string())
}

// ---------------------------------------------------------------- 更新缓存

/// 所有会暂存更新包的位置。**两个都要**，缺一个就等于没防住。
fn staging_dirs() -> Vec<PathBuf> {
    checked_staging_dirs().unwrap_or_default()
}

fn checked_staging_dirs() -> Result<Vec<PathBuf>, String> {
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or("无法确定本机更新缓存目录，请检查 LOCALAPPDATA")?;
    // Windows 下 Electron 的 os.tmpdir() 优先读 TEMP，然后才是 TMP。
    let temp = ["TEMP", "TMP"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find(|p| p.is_absolute())
        .unwrap_or_else(|| local.join("Temp"));
    staging_dirs_in(&local, &temp)
}

fn staging_dirs_in(local: &Path, temp: &Path) -> Result<Vec<PathBuf>, String> {
    let mut dirs = vec![local.join(CACHE_DIR_NAME)];
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86" => "ia32",
        _ => "x64",
    };
    // 在首次下载之前就要建好并冻结默认目录，不能以 Temp 里是否已有同名目录为准。
    dirs.push(temp.join(format!("{TEMP_STAGING_PREFIX}-{arch}")));
    // 保留旧 Temp 的已有缓存。限定实际产品目录名，避免操作同前缀文件或备份目录。
    for base in [temp, &local.join("Temp")] {
        for suffix in ["", "-x64", "-ia32", "-x86", "-arm64"] {
            let path = base.join(format!("{TEMP_STAGING_PREFIX}{suffix}"));
            if dirs
                .iter()
                .any(|d| d.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
            {
                continue;
            }
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() && !is_link(&meta) => dirs.push(path),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("检查暂存目录 {} 失败：{e}", path.display())),
            }
        }
    }
    Ok(dirs)
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT，含目录联接
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

/// 列出所有暂存目录里的文件（含子目录：5.13.1 的 versioned 更新把包放在 `versioned-x64/` 里）。
fn read_cache() -> (Vec<CacheFile>, u64, Option<String>) {
    let mut files: Vec<CacheFile> = Vec::new();
    let mut bytes = 0u64;
    let mut errors = Vec::new();
    for dir in staging_dirs() {
        if let Err(e) = collect_cache_files(&dir, &mut files, &mut bytes) {
            errors.push(e);
        }
    }
    files.sort_by(|a, b| (a.dir.clone(), a.name.clone()).cmp(&(b.dir.clone(), b.name.clone())));
    (files, bytes, (!errors.is_empty()).then(|| errors.join("；")))
}

fn collect_cache_files(dir: &Path, files: &mut Vec<CacheFile>, bytes: &mut u64) -> Result<(), String> {
    let err = |e| format!("读取更新缓存 {} 失败：{e}", dir.display());
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(err(e)),
        Ok(meta) if !meta.is_dir() || is_link(&meta) => {
            return Err(format!("无法读取非普通暂存目录 {}", dir.display()));
        }
        _ => {}
    }
    for entry in std::fs::read_dir(dir).map_err(err)? {
        let e = entry.map_err(err)?;
        let p = e.path();
        let meta = e.metadata().map_err(err)?;
        if is_link(&meta) {
            continue;
        }
        if meta.is_file() {
            *bytes += meta.len();
            files.push(CacheFile {
                dir: dir.to_string_lossy().to_string(),
                name: e.file_name().to_string_lossy().to_string(),
                bytes: meta.len(),
                size_text: human(meta.len()),
                modified: mtime_text(&p),
            });
        } else if meta.is_dir() {
            collect_cache_files(&p, files, bytes)?;
        }
    }
    Ok(())
}

/// 缓存里的这个文件**会不会被应用**：未隔离的安装包才算。
///
/// 抽成函数是为了让 `status()`、`quarantine_cache()` 和单测共用同一条判据 ——
/// 三处各写一遍迟早会走偏。
fn is_active_package(name: &str) -> bool {
    if name.contains(QUARANTINE_MARK) {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    // 旧更新器放 `WorkBuddy-Setup-*.exe`；5.13.1 的 versioned 更新放 `WorkBuddy-Versioned-*.zip`。
    lower.ends_with(".exe") || lower.ends_with(".zip")
}

/// 把所有暂存目录里**未隔离**的包改名隔离掉（不动已经隔离过的）。
fn quarantine_cache() -> Result<(Vec<String>, u64), String> {
    quarantine_dirs(&checked_staging_dirs()?)
}

fn quarantine_dirs(dirs: &[PathBuf]) -> Result<(Vec<String>, u64), String> {
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S-%f").to_string();
    let mut moved = Vec::new();
    let mut freed = 0u64;
    let mut errors = Vec::new();
    for dir in dirs {
        let mut packages = Vec::new();
        if let Err(e) = collect_packages(dir, &mut packages) {
            errors.push(e);
            continue;
        }
        if packages.is_empty() {
            continue;
        }
        // 只临时解冻有包的那一个目录。即使改名失败也要恢复原来的状态。
        let rename = || {
            for (path, size) in packages {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let dst = path.with_file_name(format!("{name}{QUARANTINE_MARK}{stamp}"));
                if let Err(e) = std::fs::rename(&path, &dst) {
                    errors.push(format!("隔离更新包 {} 失败：{e}", path.display()));
                    continue;
                }
                freed += size;
                moved.push(format!("{}（{}）", name, human(size)));
            }
            Ok::<_, String>(())
        };
        #[cfg(windows)]
        let result = guard_acl::while_thawed(dir, rename);
        #[cfg(not(windows))]
        let result = rename();
        if let Err(e) = result {
            errors.push(e);
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("；"));
    }
    Ok((moved, freed))
}

fn collect_packages(dir: &Path, out: &mut Vec<(PathBuf, u64)>) -> Result<(), String> {
    let err = |e| format!("读取更新缓存 {} 失败：{e}", dir.display());
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(err(e)),
        Ok(meta) if !meta.is_dir() || is_link(&meta) => {
            return Err(format!("无法操作非普通暂存目录 {}", dir.display()));
        }
        _ => {}
    }
    for entry in std::fs::read_dir(dir).map_err(err)? {
        let entry = entry.map_err(err)?;
        let meta = entry.metadata().map_err(err)?;
        if is_link(&meta) {
            continue;
        }
        if meta.is_dir() {
            collect_packages(&entry.path(), out)?;
        } else if meta.is_file() && is_active_package(&entry.file_name().to_string_lossy()) {
            out.push((entry.path(), meta.len()));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- 冻结暂存目录

/// 冻结/解冻暂存目录：对**当前用户**显式 DENY 掉写入、建子目录、删除。
///
/// 🔴 **为什么这一层才是关键**（2026-10-08 从 asar 里挖出来的机制）：
/// Windows 的「已下载就绪」判定**没有状态文件** —— 它就是
/// **扫缓存目录里有没有 `WorkBuddy-Setup-<version>.exe`**：
/// ```text
/// 冷启动恢复「已下载就绪」态（Issue #99875）
/// 扫缓存目录里的 WorkBuddy-Setup-<version>.exe，取版本最高且有效（>1MB）的一份：
///   当前运行版本 >= 该版本 → 删该 exe，不恢复
///   否则 → setState('ready')，冷启动直接安装
/// ```
/// 所以**只要让那个 exe 写不进缓存目录，装包这条路就彻底死了** ——
/// 挡下载、挡装包，而且不碰任何 CDN（不像 hosts 屏蔽会连带搞坏技能市场/头像）。
///
/// 还顺带解决了「环境变量对已在运行的进程无效」这个死角。
///
/// 权限位怎么选（踩过坑）：
/// - `WD`(写数据/建文件) + `AD`(追加/建子目录)，带 `(OI)(CI)` 继承 → **挡住往里放新包**，
///   这是核心。
/// - `DE`(删除) **只加在目录本身、不继承** → 挡住「把目录整个删掉重建」。
///   🔴 **不能把 `DE` 也设成继承** —— 那会连**我们自己**给已下载包改名隔离
///   （改名 = 对源文件要 DELETE 权限）都做不了，按钮会直接失败。
/// 解冻只移除当前用户的防护规则，保留其他权限。
fn set_dirs_frozen(freeze: bool) -> Result<Vec<String>, String> {
    #[cfg(not(windows))]
    {
        let _ = freeze;
        Err("冻结暂存目录目前只支持 Windows。".to_string())
    }
    #[cfg(windows)]
    {
        guard_acl::set_dirs(&checked_staging_dirs()?, freeze)
    }
}

#[cfg(windows)]
#[path = "update_guard_acl.rs"]
mod guard_acl;

/// 分别返回全部冻结、至少一处冻结。读不到权限必须明确报错。
fn cache_freeze_state() -> Result<(bool, bool), String> {
    #[cfg(not(windows))]
    {
        Ok((false, false))
    }
    #[cfg(windows)]
    {
        guard_acl::state(&checked_staging_dirs()?)
    }
}

fn cache_is_frozen() -> bool {
    cache_freeze_state().is_ok_and(|(all, _)| all)
}

// ---------------------------------------------------------------- 改 product.json

/// 就地改 `updates.startupForceAutoUpdate`，返回改好的文本。
///
/// 🔴 **只做定点文本替换，不重新序列化整个文件** —— `product.json` 是程序的身份文件，
/// 用 serde 读进来再写出去会打乱键序、抹掉原有格式，没必要冒这个险。
///
/// 🔴 **国际版实测根本没声明这个键**（`updates` 里只有 `apiVersion` / `download` / `checkVersion`），
/// 所以「找不到就跳过」是不够的 —— 缺省行为不可控，得**显式补进去**才算关掉。
/// 反过来，要「恢复更新」时若键本来就不存在，就什么都不做（别擅自塞一个 `true`，
/// 那等于改了厂商默认行为）。
fn patch_startup_flag(text: &str, disable_update: bool) -> Option<String> {
    if let Some(out) = flip_existing_flag(text, disable_update) {
        return Some(out);
    }
    if !disable_update {
        return Some(text.to_string()); // 恢复更新 + 本来就没这个键 → 无需改动
    }
    insert_flag_into_updates(text)
}

/// 键存在时：把值改成想要的那个。
fn flip_existing_flag(text: &str, disable_update: bool) -> Option<String> {
    let key = format!("\"{STARTUP_UPDATE_KEY}\"");
    let at = text.find(&key)?;
    let after_key = &text[at + key.len()..];
    let colon = after_key.find(':')?;
    let after_colon = &after_key[colon + 1..];
    let value_at = after_colon.find(|c: char| !c.is_whitespace())?;
    let rest = &after_colon[value_at..];

    let (from, to) = if rest.starts_with("false") {
        ("false", "true")
    } else if rest.starts_with("true") {
        ("true", "false")
    } else {
        return None;
    };
    // `disable_update == true` 想看到的是 false。
    let currently_false = from == "false";
    if disable_update == currently_false {
        return Some(text.to_string()); // 已经是想要的值，原样返回
    }

    let abs = at + key.len() + colon + 1 + value_at;
    let mut out = String::with_capacity(text.len() + 1);
    out.push_str(&text[..abs]);
    out.push_str(to);
    out.push_str(&text[abs + from.len()..]);
    Some(out)
}

/// 键不存在时：插到 `"updates": {` 的第一项。JSON 键序无所谓，放最前面最省事。
fn insert_flag_into_updates(text: &str) -> Option<String> {
    let key = "\"updates\"";
    let at = text.find(key)?;
    let after = &text[at + key.len()..];
    let brace = after.find('{')?;
    let pos = at + key.len() + brace + 1;
    // 空对象 `{}` 不能插成 `{...,}`（尾逗号不是合法 JSON）—— 真遇到了就不插逗号。
    let empty = text[pos..].trim_start().starts_with('}');
    let mut out = String::with_capacity(text.len() + STARTUP_UPDATE_KEY.len() + 12);
    out.push_str(&text[..pos]);
    if empty {
        out.push_str(&format!("\"{STARTUP_UPDATE_KEY}\": false"));
    } else {
        out.push_str(&format!("\"{STARTUP_UPDATE_KEY}\": false,"));
    }
    out.push_str(&text[pos..]);
    // 插完必须仍是合法 JSON，否则宁可不改。
    serde_json::from_str::<Value>(&out).ok()?;
    Some(out)
}

// ---------------------------------------------------------------- 用户设置（最高优先级）

/// 用户设置那一层：`<数据目录>/settings.json` 顶层的 `startupForceAutoUpdate`。
///
/// 🔴🔴 **只改 `product.json` 是不够的。** asar 里写明的优先级链（自高到低）：
///
/// ```text
/// 1. settings.json 里用户手动设置的 startupForceAutoUpdate   ← 本函数写这一层
/// 2. 远程实时下发的 productFeature `StartupForceAutoUpdateDefault`（服务端能压回来）
/// 3. settings.json 里缓存的远程运营默认值 `startupForceAutoUpdateSystemDefault`
/// 4. product.json 的 updates.startupForceAutoUpdate
/// 5. 硬编码首次实装兜底 = true
/// ```
///
/// 2026-10-08 实测：`~/.workbuddy/cache/acc-product-config-v3.json`（服务端下发缓存）
/// 里躺着 `updates.startupForceAutoUpdate: true` —— 只改第 4 层会被它盖掉，
/// 所以必须把第 1 层也写掉。好在 settings.json 按**数据目录**分
/// （`~/.workbuddy` vs `~/.workbuddy-ai`），正好对上「按版本」。
fn user_settings_path(data_dir_name: &str) -> Option<PathBuf> {
    let name = data_dir_name.trim();
    if name.is_empty() {
        return None;
    }
    Some(config::home_dir().join(name).join("settings.json"))
}

/// 5.13.1 起「用户设置」层搬到了 `<数据目录>/app/app-config.json`
/// （`AppConfigService`，允许键里就有 `startupForceAutoUpdate`）；
/// 实测新版日志 `userSetting=<unset>` —— `settings.json` 里那个键它不再读。
fn app_config_path(data_dir_name: &str) -> Option<PathBuf> {
    let name = data_dir_name.trim();
    if name.is_empty() {
        return None;
    }
    Some(
        config::home_dir()
            .join(name)
            .join("app")
            .join("app-config.json"),
    )
}

/// 新版用户设置层（app-config.json 存在就以它为准；没有这个键 = 未设置）。
/// 文件不存在（旧版）才回落 settings.json。
fn read_user_flag(name: &str) -> Result<Option<bool>, String> {
    for path in [app_config_path(name), user_settings_path(name)].into_iter().flatten() {
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("无法读取 {}：{e}", path.display())),
        };
        let settings = serde_json::from_str::<serde_json::Map<String, Value>>(&text)
            .map_err(|e| format!("配置文件格式错误 {}：{e}", path.display()))?;
        return settings.get(STARTUP_UPDATE_KEY).map(|v| {
            v.as_bool().ok_or_else(|| format!("{} 中的 {STARTUP_UPDATE_KEY} 必须是布尔值", path.display()))
        }).transpose();
    }
    Ok(None)
}

/// 顶层插入/翻转 `startupForceAutoUpdate`。同样是定点文本改，不重新序列化。
fn patch_user_setting(text: &str, disable_update: bool) -> Option<String> {
    let mut settings = serde_json::from_str::<serde_json::Map<String, Value>>(text).ok()?;
    if let Some(flag) = settings.get_mut(STARTUP_UPDATE_KEY) {
        flag.as_bool()?;
        *flag = Value::Bool(!disable_update);
        let out = flip_existing_flag(text, disable_update)?;
        return (serde_json::from_str::<Value>(&out).ok()? == Value::Object(settings)).then_some(out);
    }
    if !disable_update {
        return Some(text.to_string()); // 本来就没这个键 → 恢复时什么都不做
    }
    let brace = text.find('{')?;
    let pos = brace + 1;
    let empty = text[pos..].trim_start().starts_with('}');
    let mut out = String::with_capacity(text.len() + STARTUP_UPDATE_KEY.len() + 8);
    out.push_str(&text[..pos]);
    if empty {
        out.push_str(&format!("\"{STARTUP_UPDATE_KEY}\": false"));
    } else {
        out.push_str(&format!("\n  \"{STARTUP_UPDATE_KEY}\": false,"));
    }
    out.push_str(&text[pos..]);
    serde_json::from_str::<Value>(&out).ok()?;
    Some(out)
}

/// 把一层配置文件改成想要的值，成功返回「是否真的动了」。
fn apply_flag_to_file(path: &Path, disable_update: bool, what: &str) -> Result<bool, String> {
    if !path.is_file() {
        return Err(format!("找不到 {what}：{}", path.to_string_lossy()));
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读不了 {}：{e}", path.to_string_lossy()))?;
    let patched = patch_user_setting(&text, disable_update).ok_or_else(|| {
        format!("{} 里没有 {} 这个键，也没法安全插入（可能版本变了）", path.to_string_lossy(), STARTUP_UPDATE_KEY)
    })?;
    if patched == text {
        return Ok(false);
    }
    let bak = append_suffix(path, ".bak-switch");
    if !bak.exists() {
        let _ = std::fs::write(&bak, &text);
    }
    std::fs::write(path, &patched).map_err(|e| format!("写不了 {}：{e}", path.to_string_lossy()))?;
    Ok(true)
}

fn append_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

// ---------------------------------------------------------------- 安装目录发现

/// 读一个安装目录的产品身份。
/// 安装根里 product.json 的实际位置。
///
/// 旧布局：`<root>/resources/app.asar.unpacked/cli/product.json`
/// 5.13.1+ 版本化布局：`<root>/versions/<ver>/resources/app.asar.unpacked/cli/product.json`
/// （根目录不再有 `resources/`；多个版本并存时取版本号最大的那一份）。
fn product_json_in(dir: &Path) -> Option<PathBuf> {
    let flat = dir.join(PRODUCT_JSON_REL);
    if flat.is_file() {
        return Some(flat);
    }
    let rd = std::fs::read_dir(dir.join("versions")).ok()?;
    let mut found: Vec<(Vec<u64>, String, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        // 跳过 `.5.14.0.staging` 之类的隐藏/临时目录（VersionsGC 的进行中目录，不能当正式安装读）
        if name.starts_with('.') {
            continue;
        }
        let p = e.path().join(PRODUCT_JSON_REL);
        if p.is_file() {
            found.push((version_sort_key(&name), name, p));
        }
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    found.pop().map(|(_, _, p)| p)
}

fn version_sort_key(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect()
}

fn version_dir_of(pj: &Path, root: &Path) -> Option<String> {
    let rel = pj.strip_prefix(root).ok()?;
    let mut comps = rel.components();
    if comps.next()?.as_os_str().to_str() != Some("versions") {
        return None;
    }
    Some(comps.next()?.as_os_str().to_string_lossy().to_string())
}

fn read_install(dir: &Path) -> Option<InstallInfo> {
    let pj = product_json_in(dir)?;
    let text = std::fs::read_to_string(&pj).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;

    // 先把身份字段读出来 —— 下面算「用户设置那一层」要用 dataFolderName 定位数据目录。
    let is_oversea = v.get("isOversea").and_then(|x| x.as_bool());
    let data_dir_name = v
        .get("dataFolderName")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string());

    // `updates.startupForceAutoUpdate` —— 启动静默强制更新的开关（默认 true）。
    // 这是**第 4 层**；第 1 层在数据目录的 settings.json 里（下面读）。
    let product_flag = v
        .get("updates")
        .and_then(|u| u.get(STARTUP_UPDATE_KEY))
        .and_then(|x| x.as_bool());

    // 第 1 层（最高优先级）：`<数据目录>/app/app-config.json`（5.13.1+）
    // 或 `<数据目录>/settings.json`（旧版）。
    let endpoint = v.get("endpoint").and_then(|x| x.as_str()).map(|s| s.to_string());
    let auth_id = v
        .get("authentication")
        .and_then(|a| a.get("id"))
        .and_then(|x| x.as_str())
        .unwrap_or("");

    // 身份判定：isOversea 优先，其次看 dataFolderName / authentication.id。
    let overseas = match is_oversea {
        Some(b) => b,
        None => data_dir_name
            .as_deref()
            .map(|d| d.ends_with("-ai"))
            .unwrap_or_else(|| auth_id.ends_with("-ai")),
    };
    let edition = if overseas { Edition::International } else { Edition::Domestic };

    // 只能使用该版本的已知数据目录。其他 Electron 客户端也可能有同名 product.json。
    if data_dir_name.as_deref() != Some(edition.data_dir_name()) {
        return None;
    }
    let settings = read_user_flag(edition.data_dir_name());
    let user_flag = settings.as_ref().ok().copied().flatten();
    let startup_update = settings.as_ref().ok().and_then(|flag| flag.or(product_flag));

    let version = version_dir_of(&pj, dir).or_else(|| {
        std::fs::read_to_string(dir.join("version"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    });

    let mut exes = Vec::new();
    for name in ["WorkBuddy.exe", "WorkBuddyAI.exe"] {
        if dir.join(name).is_file() {
            exes.push(name.to_string());
        }
    }

    // 🔴 这就是 10-08 那次事故的指纹：目录里两个启动器都在，但身份只有一个。
    // 用户点「WorkBuddy」（国内版）的快捷方式，实际跑起来的是国际版。
    let warning = if let Err(error) = settings {
        Some(error)
    } else if exes.len() > 1 {
        Some(format!(
            "这个目录里 {} 都在，但身份是{} —— 用另一个名字的 exe 启动也会按{}跑。",
            exes.join(" / "),
            edition.label(),
            edition.label()
        ))
    } else {
        None
    };

    Some(InstallInfo {
        dir: dir.to_string_lossy().to_string(),
        edition: Some(edition.key().to_string()),
        label: edition.label().to_string(),
        data_dir_name,
        endpoint,
        is_oversea: Some(overseas),
        version,
        exes,
        startup_update,
        user_flag,
        warning,
    })
}

/// 把一份安装的「启动静默更新」关掉（或恢复）。
///
/// **两层都要写**：`product.json`（第 4 层）+ 数据目录的 `settings.json`（第 1 层）。
/// 只写前者会被服务端下发的配置盖掉，只写后者在 settings.json 缺失时会漏。
/// 返回「是否真的动过」。
fn apply_startup_flag(
    dir: &Path,
    data_dir_name: Option<&str>,
    disable_update: bool,
) -> Result<bool, String> {
    let mut changed = false;

    // 第 4 层：product.json base
    if let Some(pj) = product_json_in(dir) {
        let text = std::fs::read_to_string(&pj)
            .map_err(|e| format!("读不了 {}：{e}", pj.to_string_lossy()))?;
        let patched = patch_startup_flag(&text, disable_update).ok_or_else(|| {
            format!(
                "{} 里没法安全改写 {}（可能版本变了）",
                pj.to_string_lossy(),
                STARTUP_UPDATE_KEY
            )
        })?;
        if patched != text {
            let bak = append_suffix(&pj, ".bak-switch");
            if !bak.exists() {
                let _ = std::fs::write(&bak, &text);
            }
            std::fs::write(&pj, &patched)
                .map_err(|e| format!("写不了 {}：{e}", pj.to_string_lossy()))?;
            changed = true;
        }
    }

    // 第 1 层：数据目录的用户设置（优先级最高）
    // 这一层没有就**跳过而不是报错** —— 用户可能还没启动过这个版本，配置文件还没生成。
    if let Some(name) = data_dir_name {
        if let Some(sp) = user_settings_path(name) {
            if sp.is_file() {
                if apply_flag_to_file(&sp, disable_update, "用户设置")? {
                    changed = true;
                }
            }
        }
        // 5.13.1+：AppConfigService 的 app-config.json。文件在就定点改；
        // 不存在（还没启动过新版）时，禁用场景补一份只含该键的 JSON 让它按需合并。
        if let Some(ap) = app_config_path(name) {
            if ap.is_file() {
                if apply_flag_to_file(&ap, disable_update, "应用配置")? {
                    changed = true;
                }
            } else if disable_update {
                if let Some(parent) = ap.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("创建应用配置目录失败 {}：{e}", parent.to_string_lossy()))?;
                    std::fs::write(&ap, "{\n  \"startupForceAutoUpdate\": false\n}\n")
                        .map_err(|e| format!("写不了应用配置 {}：{e}", ap.to_string_lossy()))?;
                    changed = true;
                } else {
                    return Err(format!("应用配置路径没有父目录：{}", ap.to_string_lossy()));
                }
            }
        }
    }

    Ok(changed)
}

/// 从客户端 exe 路径还原安装根。
///
/// 5.13.1+ 的 exe 在 `安装根/versions/<版本>/WorkBuddy-app.exe`，
/// 而旧逻辑直接把 exe 的父目录（版本目录）当成安装根，一级扫描自然找不到
/// `resources/app.asar.unpacked/cli/product.json`。平面布局则保留 exe 的直接父目录。
fn install_root_from_exe(exe: &Path) -> Option<PathBuf> {
    let fallback = exe.parent()?.to_path_buf();
    let mut cursor = Some(fallback.clone());
    while let Some(path) = cursor {
        let is_versions = path
            .file_name()
            .map(|name| name.to_string_lossy().eq_ignore_ascii_case("versions"))
            .unwrap_or(false);
        if is_versions {
            return path.parent().map(Path::to_path_buf).or(Some(fallback));
        }
        cursor = path.parent().map(Path::to_path_buf);
    }
    Some(fallback)
}

// ---------------------------------------------------------------- 环境变量（用户级）

#[cfg(windows)]
mod winenv {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            sub_key: *const u16,
            options: u32,
            sam: u32,
            result: *mut isize,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: isize,
            value: *const u16,
            reserved: *mut u32,
            ty: *mut u32,
            data: *mut u8,
            cb: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            hkey: isize,
            value: *const u16,
            reserved: u32,
            ty: u32,
            data: *const u8,
            cb: u32,
        ) -> i32;
        fn RegDeleteValueW(hkey: isize, value: *const u16) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn SendMessageTimeoutW(
            hwnd: isize,
            msg: u32,
            wparam: usize,
            lparam: isize,
            flags: u32,
            timeout: u32,
            result: *mut usize,
        ) -> isize;
    }

    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as isize;
    const KEY_READ: u32 = 0x2_0019;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_FILE_NOT_FOUND: i32 = 2;

    const HWND_BROADCAST: isize = 0xFFFF;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const SMTO_ABORTIFHUNG: u32 = 0x0002;

    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    /// 打开 `HKCU\Environment`。`write` 为真时要求写权限。
    fn open_env(write: bool) -> Result<isize, String> {
        let sub = wide("Environment");
        let sam = if write { KEY_READ | KEY_SET_VALUE } else { KEY_READ };
        let mut hkey: isize = 0;
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, sam, &mut hkey) };
        if rc != ERROR_SUCCESS {
            return Err(format!("打不开 HKCU\\Environment（错误码 {rc}）"));
        }
        Ok(hkey)
    }

    pub fn get(name: &str) -> Result<Option<String>, String> {
        let hkey = open_env(false)?;
        let value = wide(name);
        let mut ty: u32 = 0;
        let mut cb: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(hkey, value.as_ptr(), std::ptr::null_mut(), &mut ty, std::ptr::null_mut(), &mut cb)
        };
        if rc == ERROR_FILE_NOT_FOUND {
            unsafe { RegCloseKey(hkey) };
            return Ok(None);
        }
        if rc != ERROR_SUCCESS || cb == 0 {
            unsafe { RegCloseKey(hkey) };
            return Err(format!("读取 {name} 长度失败（错误码 {rc}）"));
        }
        let mut buf = vec![0u8; cb as usize];
        let rc = unsafe {
            RegQueryValueExW(hkey, value.as_ptr(), std::ptr::null_mut(), &mut ty, buf.as_mut_ptr(), &mut cb)
        };
        unsafe { RegCloseKey(hkey) };
        if rc != ERROR_SUCCESS {
            return Err(format!("读取 {name} 失败（错误码 {rc}）"));
        }
        // REG_SZ 是 UTF-16，去掉结尾的 NUL。
        let mut units: Vec<u16> = Vec::with_capacity(buf.len() / 2);
        for c in buf.chunks_exact(2) {
            units.push(u16::from_le_bytes([c[0], c[1]]));
        }
        while units.last() == Some(&0) {
            units.pop();
        }
        Ok(Some(String::from_utf16_lossy(&units)))
    }

    pub fn set(name: &str, value: &str) -> Result<(), String> {
        let hkey = open_env(true)?;
        let key = wide(name);
        let data: Vec<u16> = std::ffi::OsStr::new(value).encode_wide().chain(Some(0)).collect();
        let bytes: Vec<u8> = data.iter().flat_map(|u| u.to_le_bytes()).collect();
        let rc = unsafe {
            RegSetValueExW(hkey, key.as_ptr(), 0, REG_SZ, bytes.as_ptr(), bytes.len() as u32)
        };
        unsafe { RegCloseKey(hkey) };
        if rc != ERROR_SUCCESS {
            return Err(format!("写入 {name} 失败（错误码 {rc}）"));
        }
        Ok(())
    }

    pub fn remove(name: &str) -> Result<(), String> {
        let hkey = open_env(true)?;
        let key = wide(name);
        let rc = unsafe { RegDeleteValueW(hkey, key.as_ptr()) };
        unsafe { RegCloseKey(hkey) };
        // 本来就没有也算成功。
        if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
            return Err(format!("删除 {name} 失败（错误码 {rc}）"));
        }
        Ok(())
    }

    /// 广播 WM_SETTINGCHANGE，让资源管理器重新读环境变量 ——
    /// 否则从快捷方式启动的新进程拿到的还是旧环境。失败不影响主流程
    /// （最坏情况要注销重登一次）。
    pub fn broadcast() {
        let param = wide("Environment");
        let mut result: usize = 0;
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                param.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                3000,
                &mut result,
            );
        }
    }
}

#[cfg(not(windows))]
mod winenv {
    pub fn get(_name: &str) -> Result<Option<String>, String> {
        Ok(std::env::var(_name).ok())
    }
    pub fn set(_name: &str, _value: &str) -> Result<(), String> {
        Err("当前平台不支持修改用户级环境变量".to_string())
    }
    pub fn remove(_name: &str) -> Result<(), String> {
        Err("当前平台不支持修改用户级环境变量".to_string())
    }
    pub fn broadcast() {}
}

// ---------------------------------------------------------------- 对外接口

/// 当前在跑的客户端进程名。
///
/// 非 Windows 上不探测：这一页本身只在 Windows 上有意义（要写注册表），
/// 而 `process::windows_tasklist_image_rows` 是 Windows 专属的 ——
/// 无条件调用会让 mac/linux 构建直接编译失败（v1.0.17 首推时就是这么挂的）。
fn running_clients() -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        let mut out = Vec::new();
        for img in ["WorkBuddy.exe", "WorkBuddyAI.exe"] {
            if !process::windows_tasklist_image_rows(img).is_empty() {
                out.push(img.to_string());
            }
        }
        out
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// 只读体检。
pub fn status() -> GuardStatus {
    let _guard = GUARD_WRITE.lock().unwrap_or_else(|e| e.into_inner());
    status_unlocked()
}

fn status_unlocked() -> GuardStatus {
    let supported = cfg!(target_os = "windows");
    let platform_note = if supported {
        None
    } else {
        Some("更新防护目前只支持 Windows：需要写用户级环境变量（HKCU\\Environment）。".to_string())
    };

    let env_read = winenv::get(UPDATE_URL_ENV);
    let env_error = env_read.as_ref().err().cloned();
    let env_value = env_read.ok().flatten();
    let env_disabled = env_value
        .as_deref()
        .map(|v| v.trim() == BLACKHOLE)
        .unwrap_or(false);

    let (cache_files, cache_bytes, list_error) = read_cache();
    let cache_dirs = staging_dirs()
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    let cache_active = cache_files.iter().any(|f| is_active_package(&f.name));
    let (cache_frozen, cache_partially_frozen, cache_error) = match cache_freeze_state() {
        Ok((all, any)) => (all, any && !all, list_error),
        Err(e) => (false, false, Some(e)),
    };
    let (prefs, preferences_error) = match GuardPreferences::load(env_disabled) {
        Ok(saved) => (saved, env_error),
        Err(e) => (GuardPreferences::default(), Some(e)),
    };
    let running = running_clients();
    let installs = discover_installs(&prefs.manual_dirs);
    // 还开着「启动静默更新」的安装数。这个是**真正**决定会不会被静默升级的开关
    // （环境变量只挡得住新进程发起的检查，挡不住已下载的包在启动时被应用）。
    let installs_needing_patch = installs
        .iter()
        .filter(|i| i.startup_update != Some(false))
        .count() as u32;
    // 必须发现安装，且每层防护全部满足：更新源黑洞 + 启动静默更新全关
    // + 暂存目录已冻结 + 没有仍可被应用的活动更新包（冻结不会隔离已有包）。
    let disabled = preferences_error.is_none() && cache_error.is_none()
        && prefs.missing_manual(&installs).is_empty()
        && guard_state::fully_disabled(
        env_disabled,
        installs_needing_patch,
        cache_frozen,
        cache_active,
        !installs.is_empty(),
    );

    GuardStatus {
        supported,
        platform_note,
        disabled,
        env_name: UPDATE_URL_ENV.to_string(),
        env_value,
        blackhole: BLACKHOLE.to_string(),
        cache_dirs,
        cache_files,
        cache_bytes,
        cache_text: human(cache_bytes),
        cache_active,
        cache_frozen,
        cache_partially_frozen,
        cache_error,
        manual_dirs: prefs.manual_dirs,
        protected_editions: prefs.protected_editions,
        preferences_error,
        installs,
        installs_needing_patch,
        running,
    }
}

fn lock_mutation() -> Result<std::sync::MutexGuard<'static, ()>, String> {
    if !cfg!(windows) {
        return Err("更新防护目前只支持 Windows。".into());
    }
    GUARD_WRITE.lock().map_err(|_| "更新防护操作异常，请重启后重试。".into())
}

fn shared_blocked() -> Result<bool, String> {
    Ok(winenv::get(UPDATE_URL_ENV)?.is_some_and(|v| v.trim() == BLACKHOLE))
}

pub fn add_manual_dir(dir: &Path) -> Result<GuardStatus, String> {
    let _guard = lock_mutation()?;
    let mut prefs = GuardPreferences::load(shared_blocked()?)?;
    prefs.add(dir)?;
    prefs.save()?;
    Ok(status_unlocked())
}

pub fn remove_manual_dir(dir: &Path) -> Result<GuardStatus, String> {
    let _guard = lock_mutation()?;
    let mut prefs = GuardPreferences::load(shared_blocked()?)?;
    let at = prefs.manual_dirs.iter().position(|p| p == dir)
        .ok_or("该目录已移除，请刷新。")?;
    if let Some(info) = read_install(&prefs.manual_dirs[at]) {
        if prefs.protected_editions.iter().chain(&prefs.pending_restore).any(|e| matches_edition(&info, *e)) {
            return Err("请先恢复该版本的启动更新，再移除目录。".into());
        }
    }
    prefs.manual_dirs.remove(at);
    prefs.save()?;
    Ok(status_unlocked())
}

fn matches_edition(info: &InstallInfo, edition: Edition) -> bool {
    info.edition.as_deref() == Some(edition.key())
}

// 每次都重新读取身份和最终值。用户切换版本时，恢复先前由 Switch 控制的另一版。
fn apply_install(info: &InstallInfo, disable: bool) -> Result<bool, String> {
    let dir = Path::new(&info.dir);
    let same_install = || {
        read_install(dir).filter(|current| current.edition == info.edition && current.data_dir_name == info.data_dir_name)
            .ok_or_else(|| format!("安装目录或版本已变化，请重新扫描：{}", info.dir))
    };
    same_install()?;
    if let Some(name) = info.data_dir_name.as_deref() {
        read_user_flag(name)?;
    }
    let changed = apply_startup_flag(dir, info.data_dir_name.as_deref(), disable)?;
    let actual = same_install()?;
    if let Some(name) = actual.data_dir_name.as_deref() {
        read_user_flag(name)?;
    }
    if (actual.startup_update == Some(false)) != disable {
        return Err(format!("启动更新设置未生效：{}", info.dir));
    }
    Ok(changed)
}

fn plan_scope(prefs: &mut GuardPreferences, target: Vec<Edition>, was_shared: bool) {
    prefs.release_shared = target.len() < 2 && (prefs.release_shared || was_shared || prefs.protected_editions.len() == 2);
    prefs.pending_restore = Edition::ALL.into_iter().filter(|ed| {
        !target.contains(ed) && (prefs.protected_editions.contains(ed) || prefs.pending_restore.contains(ed))
    }).collect();
    prefs.protected_editions = target;
}

fn patch_installs(
    installs: &[InstallInfo], prefs: &GuardPreferences, errors: &mut Vec<String>,
) -> Vec<String> {
    let mut patched = Vec::new();
    for info in installs {
        let disable = prefs.protected_editions.iter().any(|&ed| matches_edition(info, ed));
        if !disable && !prefs.pending_restore.iter().any(|&ed| matches_edition(info, ed)) {
            continue;
        }
        match apply_install(info, disable) {
            Ok(true) => patched.push(info.label.clone()),
            Ok(false) => {}
            Err(e) => errors.push(e),
        }
    }
    patched
}

/// 保留总开关调用方式，单版只修改对应客户端的启动静默更新。
pub fn set_disabled(disabled: bool, clear_cache: bool) -> Result<Value, String> {
    set_scope(disabled, clear_cache, None)
}

pub fn set_scope(disabled: bool, clear_cache: bool, edition: Option<Edition>) -> Result<Value, String> {
    let _guard = lock_mutation()?;
    let env = winenv::get(UPDATE_URL_ENV)?;
    let was_shared = env.as_deref().is_some_and(|v| v.trim() == BLACKHOLE);
    let mut prefs = GuardPreferences::load(was_shared)?;
    let installs = discover_installs(&prefs.manual_dirs);
    let target = match (disabled, edition) {
        (true, Some(ed)) => {
            if !installs.iter().any(|i| matches_edition(i, ed)) {
                return Err(format!("未识别到{}，请先添加安装目录。", ed.label()));
            }
            vec![ed]
        }
        (true, None) => {
            if !was_shared && env.as_deref().is_some_and(|v| !v.trim().is_empty()) {
                return Err(format!("{UPDATE_URL_ENV} 已设为自定义更新源，请先备份并移除该值。"));
            }
            Edition::ALL.to_vec()
        }
        (false, None) => Vec::new(),
        (false, Some(_)) => return Err("恢复更新请使用总开关。".into()),
    };
    let global = target.len() == 2;
    let explicit_restore = !disabled && prefs.protected_editions.is_empty() && prefs.pending_restore.is_empty();
    plan_scope(&mut prefs, target, was_shared);
    // 兼容旧版只有部分防护（例如环境变量已被清掉）的手动恢复。
    if explicit_restore {
        prefs.pending_restore = Edition::ALL.to_vec();
        prefs.release_shared = true;
    }
    prefs.save()?;
    let mut errors = Vec::new();
    let patched = patch_installs(&installs, &prefs, &mut errors);
    let mut quarantined = Vec::new();
    let mut freed = 0;
    if global {
        match winenv::set(UPDATE_URL_ENV, BLACKHOLE) {
            Ok(()) => winenv::broadcast(),
            Err(e) => errors.push(e),
        }
        if clear_cache {
            match quarantine_cache() {
                Ok((moved, bytes)) => {
                    quarantined = moved;
                    freed = bytes;
                }
                Err(e) => errors.push(e),
            }
        }
        if let Err(e) = set_dirs_frozen(true) {
            errors.push(format!("冻结暂存目录失败：{e}"));
        }
    } else if prefs.release_shared {
        if was_shared {
            match winenv::remove(UPDATE_URL_ENV) {
                Ok(()) => winenv::broadcast(),
                Err(e) => errors.push(e),
            }
        }
        if let Err(e) = set_dirs_frozen(false) {
            errors.push(format!("解冻暂存目录失败：{e}"));
        }
    }
    let status = status_unlocked();
    if let Some(e) = &status.preferences_error {
        errors.push(e.clone());
    }
    if status.protected_editions != prefs.protected_editions {
        errors.push("防护范围已变化，请重新扫描。".into());
    }
    for path in prefs.missing_manual(&status.installs) {
        errors.push(format!("未能核对已登记的安装目录：{}", path.display()));
    }
    for info in &installs {
        if prefs.pending_restore.iter().any(|&ed| matches_edition(info, ed))
            && !status.installs.iter().any(|current| current.dir == info.dir
                && current.edition == info.edition && current.startup_update != Some(false)) {
            errors.push(format!("未能核对恢复结果：{}", info.dir));
        }
    }
    if global && !status.disabled {
        errors.push("双版防护未完全生效，请检查安装目录、更新源和暂存目录。".into());
    }
    if let Some(ed) = edition {
        let mut selected = status.installs.iter().filter(|i| matches_edition(i, ed)).peekable();
        if selected.peek().is_none() || selected.any(|i| i.startup_update != Some(false)) {
            errors.push(format!("{}启动更新设置未通过核对，请重新扫描。", ed.label()));
        }
    }
    if prefs.release_shared && (status.env_value.as_deref().map(str::trim) == Some(BLACKHOLE)
        || status.cache_frozen || status.cache_partially_frozen || status.cache_error.is_some()) {
        errors.push("共享更新源或暂存目录尚未恢复，请重试。".into());
    }
    if errors.is_empty() && (prefs.release_shared || !prefs.pending_restore.is_empty()) {
        prefs.pending_restore.clear();
        prefs.release_shared = false;
        if let Err(e) = prefs.save() {
            errors.push(e);
        }
    }
    Ok(json!({
        "ok": errors.is_empty(), "disabled": status.disabled,
        "quarantined": quarantined, "freed": freed, "freedText": human(freed),
        "patched": patched, "patchErrors": errors, "status": status,
    }))
}

/// 只隔离暂存目录里已下载的包，不动开关。
pub fn clear_cache() -> Result<Value, String> {
    let _guard = lock_mutation()?;
    let (moved, freed) = quarantine_cache()?;
    Ok(json!({
        "ok": true,
        "quarantined": moved,
        "freed": freed,
        "freedText": human(freed),
        "status": status_unlocked(),
    }))
}

pub fn set_cache_frozen(freeze: bool) -> Result<Value, String> {
    let _guard = lock_mutation()?;
    let dirs = set_dirs_frozen(freeze)?;
    let status = status_unlocked();
    Ok(json!({
        "ok": status.cache_error.is_none() && !status.cache_partially_frozen && status.cache_frozen == freeze,
        "frozen": status.cache_frozen,
        "dirs": dirs,
        "status": status,
    }))
}

/// 重装可能覆盖 product.json。单版只修复所选版本，旧版总开关沿用更新源标记。
pub fn repair_if_enabled() -> Vec<String> {
    let Ok(_guard) = lock_mutation() else { return Vec::new() };
    let Ok(shared) = shared_blocked() else { return Vec::new() };
    let Ok(mut prefs) = GuardPreferences::load(shared) else { return Vec::new() };
    let global = prefs.protected_editions.len() == 2;
    if prefs.protected_editions.is_empty() || (global && !shared) {
        return Vec::new();
    }
    // 启动只修复用户仍然选择的范围，旧版恢复动作由用户确认重试。
    prefs.pending_restore.clear();
    let mut errors = Vec::new();
    let mut done = patch_installs(&discover_installs(&prefs.manual_dirs), &prefs, &mut errors)
        .into_iter().map(|s| format!("{s}：补上了启动静默更新开关")).collect::<Vec<_>>();
    if global {
        if let Ok((moved, _)) = quarantine_cache() {
            if !moved.is_empty() {
                done.push(format!("隔离了 {} 个已下载的更新包", moved.len()));
            }
        }
        if !cache_is_frozen() && set_dirs_frozen(true).is_ok() {
            done.push("重新冻结了更新暂存目录".into());
        }
    }
    done
}

// ---------------------------------------------------------------- 测试

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_sort_key_orders_numerically() {
        assert!(version_sort_key("5.14.0") > version_sort_key("5.13.1"));
        assert!(version_sort_key("5.13.10") > version_sort_key("5.13.9"));
        assert!(version_sort_key("5.13.1").len() == 3);
    }

    #[test]
    fn install_root_from_exe_handles_versioned_and_flat_layouts() {
        let root = PathBuf::from("fixture").join("WorkBuddy");
        let versioned = root
            .join("versions")
            .join("5.13.2")
            .join("WorkBuddy-app.exe");
        assert_eq!(install_root_from_exe(&versioned), Some(root.clone()));

        let flat = root.join("WorkBuddy.exe");
        assert_eq!(install_root_from_exe(&flat), Some(root));
    }

    #[test]
    fn install_root_from_exe_does_not_treat_nested_folder_as_install_root() {
        let root = PathBuf::from("fixture").join("WorkBuddy");
        let nested = root.join("resources").join("WorkBuddy.exe");
        assert_eq!(install_root_from_exe(&nested), Some(root.join("resources")));
    }

    #[test]
    fn blackhole_is_loopback_and_unreachable_port() {
        // 必须是个「连不上」的地址：127.0.0.1:1 上不会有服务。
        assert!(BLACKHOLE.starts_with("http://127.0.0.1:"));
        assert!(BLACKHOLE.ends_with(":1"));
    }

    #[test]
    fn status_does_not_panic() {
        let s = status();
        // 关键字段都要能算出来，不依赖机器上装没装 WorkBuddy。
        assert_eq!(s.env_name, UPDATE_URL_ENV);
        assert_eq!(s.blackhole, BLACKHOLE);
        assert_eq!(s.supported, cfg!(target_os = "windows"));
        assert_eq!(s.platform_note.is_some(), !s.supported);
        // 未启用时 disabled 必须是 false（除非用户自己设过黑洞地址）。
        if s.env_value.is_none() {
            assert!(!s.disabled);
        }
    }

    /// 缓存文件的「是否会被应用」判定：隔离过的包不算 active。
    #[test]
    fn quarantine_mark_excludes_file_from_active() {
        assert!(is_active_package("installer.exe"));
        assert!(!is_active_package("installer.exe.disabled-20261008-160000"));
        assert!(!is_active_package("installer.exe.quarantine-20261001-231621"));
        assert!(!is_active_package("something.txt"));
    }

    /// 身份判定：`isOversea` 优先，缺失时回落到 dataFolderName / auth id。
    #[test]
    fn edition_detection_falls_back_to_names() {
        let pick = |is_oversea: Option<bool>, data: Option<&str>, auth: &str| {
            match is_oversea {
                Some(b) => b,
                None => data.map(|d| d.ends_with("-ai")).unwrap_or_else(|| auth.ends_with("-ai")),
            }
        };
        assert!(pick(Some(true), Some(".workbuddy"), "x")); // 显式字段优先
        assert!(!pick(Some(false), Some(".workbuddy-ai"), "x"));
        assert!(pick(None, Some(".workbuddy-ai"), ""));
        assert!(!pick(None, Some(".workbuddy"), ""));
        assert!(pick(None, None, "workbuddy-desktop-ai"));
        assert!(!pick(None, None, "workbuddy-desktop"));
    }

    #[test]
    fn human_formats_bytes() {
        assert_eq!(human(0), "0 B");
        assert_eq!(human(1024), "1.0 KB");
        assert_eq!(human(1024 * 1024), "1.0 MB");
    }

    /// 🔴 这是本功能唯一真正管住「启动静默更新」的地方，必须只动那一个布尔值
    /// —— `product.json` 是程序的身份文件，多改一个字节都可能出事。
    #[test]
    fn patch_startup_flag_is_surgical() {
        let src = "{\n  \"applicationName\": \"workbuddy\",\n  \
                   \"updates\": { \"apiVersion\": \"v2\", \"startupForceAutoUpdate\": true },\n  \
                   \"dataFolderName\": \".workbuddy\"\n}";

        let off = patch_startup_flag(src, true).expect("应当找得到这个键");
        assert!(off.contains("\"startupForceAutoUpdate\": false"),
                "应当被改成 false：{off}");
        // 除那一个词之外，其余内容必须逐字节相同
        assert_eq!(off.replace("false", "true"), src, "别的字节不许动");
        assert_eq!(off.len(), src.len() + 1, "true→false 正好长 1");

        // 已经是想要的值 → 原样返回（不算改动）
        assert_eq!(patch_startup_flag(&off, true).as_deref(), Some(off.as_str()));

        // 还原
        assert_eq!(patch_startup_flag(&off, false).as_deref(), Some(src));

        // 键不存在（版本变了）→ None，上层要如实报错，不能假装成功
        assert!(patch_startup_flag("{}", true).is_none());
        // 但 `updates` 在、只是里面没有这个键 → 补进去（见 patch_inserts_flag_when_absent）
        assert!(patch_startup_flag("{\"updates\":{}}", true).is_some());
    }

    /// 🔴 国际版实测**没有**声明这个键（`updates` 里只有 apiVersion/download/checkVersion）。
    /// 缺省值不可控，所以必须显式补进去才算关掉；反过来恢复时不能擅自塞 `true`。
    #[test]
    fn patch_inserts_flag_when_absent() {
        let src = "{\"updates\": {\"apiVersion\": \"v2\"}}";

        let off = patch_startup_flag(src, true).expect("应当能补进去");
        let v: Value = serde_json::from_str(&off).expect("补完必须仍是合法 JSON");
        assert_eq!(
            v.get("updates")
                .and_then(|u| u.get(STARTUP_UPDATE_KEY))
                .and_then(|x| x.as_bool()),
            Some(false),
            "补进去的值必须是 false：{off}"
        );

        // 恢复更新 + 本来就没这个键 → 原样返回，别擅自写一个 true
        assert_eq!(patch_startup_flag(src, false).as_deref(), Some(src));

        // 连 updates 都没有 → 放弃，由上层如实报错
        assert!(patch_startup_flag("{}", true).is_none());
        assert!(patch_startup_flag("{\"a\":1}", true).is_none());
    }

    /// 空的 `updates` 对象也不能插出尾逗号 —— 那会让整个 product.json 变成非法 JSON。
    #[test]
    fn insert_handles_empty_updates_object() {
        let out = patch_startup_flag("{\"updates\": {}}", true).expect("空对象也要能插");
        let v: Value = serde_json::from_str(&out).expect("必须仍是合法 JSON");
        assert_eq!(v["updates"][STARTUP_UPDATE_KEY].as_bool(), Some(false));
    }

    /// 用户设置那一层（`settings.json`，**最高优先级**）：顶层插入 / 翻转。
    /// 这是唯一能压住「服务端下发把开关打回 true」的位置，必须稳。
    #[test]
    fn patch_user_setting_handles_missing_and_existing() {
        let src = "{\n  \"autoLaunchDesired\": true\n}";

        let off = patch_user_setting(src, true).expect("应当能插入");
        let v: Value = serde_json::from_str(&off).expect("必须仍是合法 JSON");
        assert_eq!(v.get(STARTUP_UPDATE_KEY).and_then(|x| x.as_bool()), Some(false));
        assert_eq!(
            v.get("autoLaunchDesired").and_then(|x| x.as_bool()),
            Some(true),
            "别的键一个都不许动"
        );

        // 已有这个键 → 原值翻转
        let on = patch_user_setting(&off, false).expect("应当能翻转回来");
        let v2: Value = serde_json::from_str(&on).expect("仍须合法");
        assert_eq!(v2.get(STARTUP_UPDATE_KEY).and_then(|x| x.as_bool()), Some(true));

        // 空对象：插进去也不能有尾逗号
        let empty = patch_user_setting("{}", true).expect("空对象也要能插");
        assert_eq!(
            serde_json::from_str::<Value>(&empty).unwrap()[STARTUP_UPDATE_KEY].as_bool(),
            Some(false)
        );

        // 恢复 + 本来就没有这个键 → 原样返回，别擅自写 true
        assert_eq!(patch_user_setting(src, false).as_deref(), Some(src));

        // 不是 JSON → 放弃，交给上层报错
        assert!(patch_user_setting("not json", true).is_none());
    }

    /// 两个暂存目录都要覆盖到：只盯 `@genieworkbuddy-desktop-updater` 是不够的，
    /// 真正被启动安装的 NSIS 包在 `%TEMP%\workbuddy-update-*` 里。
    #[test]
    fn staging_dirs_cover_both_locations() {
        let dirs = staging_dirs();
        if std::env::var("LOCALAPPDATA").is_ok() {
            assert!(!dirs.is_empty(), "至少要能算出一个暂存目录");
            assert!(
                dirs.iter().any(|d| d.to_string_lossy().contains(CACHE_DIR_NAME)),
                "必须包含 electron-updater 的缓存目录"
            );
        }
    }

    /// 注册表 FFI 的往返验证：写 → 读回 → 删。
    ///
    /// 用**独立的临时变量名**（带 pid），绝不碰真实的 `WORKBUDDY_UPDATE_URL` ——
    /// 否则跑一次测试就把用户的更新源改掉了。这条能挡住「FFI 写错了但界面看着正常」
    /// 这类静默失败：环境变量写不进去，防护就是形同虚设。
    #[cfg(windows)]
    #[test]
    fn env_var_roundtrip_uses_temp_name() {
        let name = format!("WB_SWITCH_ENV_PROBE_{}", std::process::id());
        // 上次跑到一半崩了可能留残值，先清干净再断言初始态。
        let _ = winenv::remove(&name);
        assert_eq!(winenv::get(&name).unwrap(), None, "起始应当不存在");

        winenv::set(&name, BLACKHOLE).unwrap();
        assert_eq!(
            winenv::get(&name).unwrap().as_deref(),
            Some(BLACKHOLE),
            "写入后要能原样读回"
        );

        // 非 ASCII 也要能往返：值里出现中文/盘符路径是可能的。
        winenv::set(&name, "测试-值 F:\\x").unwrap();
        assert_eq!(winenv::get(&name).unwrap().as_deref(), Some("测试-值 F:\\x"));

        winenv::remove(&name).unwrap();
        assert_eq!(winenv::get(&name).unwrap(), None, "删除后应当读不到");
    }
}
