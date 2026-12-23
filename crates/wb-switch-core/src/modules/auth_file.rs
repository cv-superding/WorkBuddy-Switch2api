//! 官方认证文件 `workbuddy-desktop.info` 的路径与读写（四段 JSON）。
//!
//! 对照 server.py `auth_file_path` / `workbuddy_app_path` / `read_auth_file` /
//! `import_from_auth_file`。切换写入（build_account_obj / build_auth_obj /
//! write_account_to_auth_file）在阶段 2 随 switch.rs 落地。
//!
//! **版本支持（2026-09-24 加）**：国内版文件是同目录下的 `workbuddy-desktop.info`，
//! 国际版是 `workbuddy-desktop-ai.info`。所有 `*_for(Edition)` 函数按版本选文件名；
//! 不带 `_for` 的旧函数等价于国内版，保持调用点不变。

use serde_json::{json, Map, Value};
use std::path::PathBuf;

use crate::modules::account::{get_str, secret_value};
use crate::modules::config::{atomic_write, backup_dir, now_ms, utc_iso};
use crate::modules::edition::{edition_of, Edition};

/// 国内版认证文件路径（等价于 `auth_file_path_for(Edition::Domestic)`）。
pub fn auth_file_path() -> PathBuf {
    auth_file_path_for(Edition::Domestic)
}

/// 指定版本的官方认证文件路径。
pub fn auth_file_path_for(edition: Edition) -> PathBuf {
    edition.auth_file_path()
}

/// 保留旧调用点的国内版 WorkBuddy 应用路径。
pub fn workbuddy_app_path() -> PathBuf {
    workbuddy_app_path_for(Edition::Domestic)
}

/// 按国内版 / 国际版分别解析可执行文件路径。
pub fn workbuddy_app_path_for(edition: Edition) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let _ = edition;
        return crate::modules::process::macos_workbuddy_app_path();
    }

    #[cfg(target_os = "windows")]
    {
        // 探测缓存可能属于另一版本，启动前仍按 edition 过滤。
        if let Some(exe) = crate::modules::process::windows_workbuddy_exe_path_for(edition) {
            return exe;
        }
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        return std::path::Path::new(&local)
            .join("Programs")
            .join(edition.process_name())
            .join(format!("{}.exe", edition.process_name()));
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = edition;
        PathBuf::from("/usr/bin/workbuddy")
    }
}

/// 读取认证文件 JSON；不存在或解析失败返回 None。
pub fn read_auth_file() -> Option<Value> {
    read_auth_file_for(Edition::Domestic)
}

/// 读取指定版本的认证文件 JSON。
pub fn read_auth_file_for(edition: Edition) -> Option<Value> {
    let path = auth_file_path_for(edition);
    if !path.exists() {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    serde_json::from_str(&text).ok()
}

/// 从鉴权文件 JSON 取「当前登录账号」的展示字段（uid / nickname / email）。
///
/// 加密信封（`{$wbEncrypted, envelope}`）一律收敛成字符串或 null —— 原样透传到前端
/// 会被当 React 子节点渲染 → React #31 → 整页白屏。
fn current_summary_from_auth(auth: &Value) -> Value {
    let acct = auth.get("account").cloned().unwrap_or_else(|| json!({}));
    json!({
        "uid": crate::modules::account::display_value(&acct, "uid"),
        "nickname": crate::modules::account::display_value(&acct, "nickname"),
        "email": crate::modules::account::display_value(&acct, "email"),
    })
}

/// 指定版本「当前登录账号」的展示字段。
///
/// 🔴 **必须按版本取**：两个版本各有自己的鉴权文件（`workbuddy-desktop.info` /
/// `workbuddy-desktop-ai.info`）。早先这里只有 `read_auth_file()`（= 国内版），
/// 于是 `status.current` 永远只反映国内版账号 —— 国际版账号在界面上**永远不会**
/// 显示「已设为当前」，只能一直显示「设为当前」（2026-10-02 用户报的 bug）。
///
/// 桌面端（commands.rs）与 webui 端（api.rs）都走这里，口径只定义一份。
/// 当前 WorkBuddy 客户端正在登录的账号 uid。
///
/// 账号区（`account.uid`）始终是明文字段，凭据加密（`$wbEncrypted`）不影响读取。
/// 反代用它把「桌面端正在使用的号」从账号池里让开：同一个号的 token family
/// 被两套客户端同时轮换/请求，是切换账号后客户端掉登录的直接原因。
pub fn active_client_uid_for(edition: Edition) -> Option<String> {
    let auth = read_auth_file_for(edition)?;
    auth.get("account")
        .and_then(|a| a.get("uid"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|uid| !uid.is_empty())
        .map(str::to_string)
}

pub fn current_account_summary_for(edition: Edition) -> Option<Value> {
    let auth = read_auth_file_for(edition)?;
    if auth_explicitly_mismatches_edition(&auth, edition) {
        return None;
    }
    Some(current_summary_from_auth(&auth))
}

/// 切换前备份当前认证文件，返回备份路径。对照 server.py `backup_auth_file`。
pub fn backup_auth_file() -> Option<PathBuf> {
    backup_auth_file_for(Edition::Domestic)
}

/// 备份指定版本的认证文件。备份名带版本前缀，两个版本互不覆盖。
pub fn backup_auth_file_for(edition: Edition) -> Option<PathBuf> {
    let path = auth_file_path_for(edition);
    if !path.exists() {
        return None;
    }
    let dir = backup_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let ts = utc_iso();
    let dest = dir.join(format!("{}.{ts}.info", edition.backup_prefix()));
    std::fs::copy(&path, &dest).ok()?;
    Some(dest)
}

/// 从账号库记录构造官方 account 字段。对照 server.py `build_account_obj`。
pub fn build_account_obj(acc: &Value) -> Value {
    let mut obj: Map<String, Value> = match acc.get("profile_raw") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    obj.insert(
        "uid".to_string(),
        acc.get("uid").cloned().unwrap_or_else(|| json!("")),
    );
    obj.insert(
        "nickname".to_string(),
        acc.get("nickname").cloned().unwrap_or_else(|| json!("")),
    );
    setdefault(&mut obj, "type", json!("personal"));
    setdefault(&mut obj, "accountType", json!(""));
    setdefault(&mut obj, "idp", json!(""));
    setdefault(&mut obj, "oneidAccountId", json!(""));
    setdefault(&mut obj, "areaInfoComplete", json!(false));
    setdefault(&mut obj, "isCurrentOneIdEnterprise", json!(false));
    setdefault(&mut obj, "isCurrentOneIdPersonal", json!(false));
    setdefault(&mut obj, "isFirstLogin", json!(false));
    setdefault(&mut obj, "isCreator", json!(false));
    setdefault(&mut obj, "isAdmin", json!(false));
    setdefault(&mut obj, "uin", json!(""));
    setdefault(&mut obj, "phoneNumber", json!(""));
    setdefault(&mut obj, "lastLogin", json!(true));
    setdefault(&mut obj, "pluginEnabled", json!(true));
    setdefault(
        &mut obj,
        "deployStatus",
        json!({"statusCode": 0, "statusMsg": "", "detailMsg": ""}),
    );
    setdefault(
        &mut obj,
        "sso",
        json!({"domain": "", "domainModifiedTimes": 0}),
    );
    Value::Object(obj)
}

/// 从账号库记录构造官方 auth 字段。对照 server.py `build_auth_obj`。
pub fn build_auth_obj(acc: &Value) -> Value {
    let mut obj: Map<String, Value> = Map::new();
    let raw = acc.get("auth_raw");
    if let Some(Value::Object(m)) = raw {
        let inner = match m.get("auth") {
            Some(Value::Object(im)) => im.clone(),
            _ => m.clone(),
        };
        obj.extend(inner);
    }
    let token_type = acc
        .get("token_type")
        .and_then(|v| v.as_str())
        .unwrap_or("Bearer")
        .to_string();
    let expires_at = acc.get("expiresAt").and_then(|v| v.as_i64());
    let now = now_ms();

    // 凭据写回：明文串或 `$wbEncrypted` 加密信封都**原样写回**。
    //
    // 🔴 这里原来是 `get_str(..).unwrap_or_default()`，遇到信封拿到空串，
    // 会把上面由 `auth_raw` 铺底带进来的原始密文**覆盖掉** ⇒ 切到该账号时
    // 写出的 auth 文件 token 为空 ⇒ 客户端视为未登录，切换静默失效。
    // 只有在确实没有任何凭据时才写空串，保持「主动清空登录态」的原语义。
    obj.insert(
        "accessToken".to_string(),
        secret_value(acc, "access_token").unwrap_or_else(|| json!("")),
    );
    obj.insert(
        "refreshToken".to_string(),
        secret_value(acc, "refresh_token").unwrap_or_else(|| json!("")),
    );
    obj.insert("tokenType".to_string(), token_type.into());
    // domain 决定客户端连哪个后端（国内 www.codebuddy.cn / 国际 www.workbuddy.ai）。
    // 账号记录里缺 domain 时按版本兜底，避免写出空域名把客户端指到错误后端。
    let domain = get_str(acc, "domain")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| edition_of(acc).api_domain().to_string());
    obj.insert("domain".to_string(), domain.into());
    // 切号不是 token 刷新；只能保留来源证据，不能制造更晚的一代凭据。
    if !obj.contains_key("lastRefreshTime") {
        if let Some(refreshed_at) = acc.get("refreshedAt") {
            obj.insert("lastRefreshTime".to_string(), refreshed_at.clone());
        }
    }
    setdefault(
        &mut obj,
        "scope",
        json!("openid profile offline_access email"),
    );

    if let Some(expires_at) = expires_at {
        obj.insert("expiresAt".to_string(), json!(expires_at));
        obj.insert(
            "expiresIn".to_string(),
            json!(((expires_at - now) / 1000).max(0)),
        );
    } else {
        setdefault(&mut obj, "expiresIn", json!(0));
    }
    let refresh_exp = acc.get("refreshExpiresAt").and_then(Value::as_i64)
        .or_else(|| obj.get("refreshExpiresAt").and_then(Value::as_i64))
        .or_else(|| raw.and_then(|r| r.get("refreshExpiresAt")).and_then(Value::as_i64))
        .or(expires_at);
    if let Some(refresh_exp) = refresh_exp {
        obj.insert("refreshExpiresAt".to_string(), json!(refresh_exp));
        obj.insert("refreshExpiresIn".to_string(), json!((refresh_exp.saturating_sub(now) / 1000).max(0)));
    } else {
        setdefault(&mut obj, "refreshExpiresIn", json!(0));
    }
    setdefault(&mut obj, "notBeforePolicy", json!(0));
    // 🔴 上一个账号的 `sessionState` 不能带进新账号：它由 `auth_raw` 的 `extend` 铺底
    // 带进来，客户端拿它关联登录态/会话，跨账号残留会让新账号看起来没登进去。
    obj.insert("sessionState".to_string(), json!(""));
    Value::Object(obj)
}

/// 列表里的一条是否就是目标账号（按 uid 或 id，任一对上即算）。
///
/// `target_uid` 为空时一律返回 false —— 老账号库没有 uid 时宁可不去重，
/// 也不能把整份列表按空串清空（旧实现的 `primary != ""` 缺陷）。
fn same_account(a: &Value, target_uid: &str) -> bool {
    if target_uid.trim().is_empty() {
        return false;
    }
    ["uid", "id"].iter().any(|k| {
        a.get(*k)
            .and_then(|v| v.as_str())
            .map(|s| s == target_uid)
            .unwrap_or(false)
    })
}

/// 把账号写入官方认证文件（原子写 + 写后校验）。对照 server.py `write_account_to_auth_file`。
pub fn write_account_to_auth_file(acc: &Value) -> Result<(), String> {
    write_account_to_auth_file_for(Edition::Domestic, acc)
}

/// 把账号写入指定版本的认证文件。
///
/// 两个版本的 `auth.domain` 不同（`www.codebuddy.cn` / `www.workbuddy.ai`），
/// 由 `build_auth_obj` 按账号自身的 `edition` 决定；这里只负责选对文件。
pub fn write_account_to_auth_file_for(edition: Edition, acc: &Value) -> Result<(), String> {
    let path = auth_file_path_for(edition);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let existing = read_auth_file_for(edition).unwrap_or_else(|| json!({}));
    eprintln!(
        "[auth] write_account: existing is_object={} allAccounts_len={}",
        existing.is_object(),
        existing
            .get("allAccounts")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0)
    );
    let all_accounts = existing
        .get("allAccounts")
        .cloned()
        .or_else(|| existing.get("accounts").cloned())
        .filter(|v| v.is_array())
        .unwrap_or_else(|| json!([]));
    let account_obj = build_account_obj(acc);
    let auth_obj = build_auth_obj(acc);

    // 把目标账号并入 allAccounts（去重：按 uid 或 id），并**置首位**。
    //
    // 🔴 两条旧行为的修正：
    // 1. 以前一律 `push(account_obj)`，用 `build_account_obj` 重建 —— 账号卡会丢
    //    客户端原有的 `avatarUrl` / `isPro` / `expireTime` 等字段，界面显示成空号。
    //    现在先取出列表里那条、以它为底，只覆盖我们确知的字段。
    // 2. 以前追加到末尾。客户端恢复时更认第一条，目标排最后容易被当成非当前账号。
    let target_uid = get_str(acc, "uid").unwrap_or_default();
    let mut all: Vec<Value> = all_accounts.as_array().cloned().unwrap_or_default();
    // find 返回 `Option<&Value>`，一次 cloned() 就拿到 `Option<Value>`。
    let existing_target = all
        .iter()
        .find(|a| same_account(*a, &target_uid))
        .cloned();
    let mut merged = existing_target.unwrap_or_else(|| json!({}));
    if let Some(obj) = merged.as_object_mut() {
        for (k, v) in account_obj.as_object().into_iter().flatten() {
            obj.insert(k.clone(), v.clone());
        }
    }
    all.retain(|a| !same_account(a, &target_uid));
    all.insert(0, merged);
    eprintln!("[auth] write_account: merged allAccounts len={}", all.len());

    let session = json!({
        "account": &account_obj,
        "auth": &auth_obj,
        "accounts": &all,
        "allAccounts": &all,
    });
    let content = serde_json::to_string_pretty(&session).map_err(|e| e.to_string())?;
    if let Err(e) = atomic_write(&path, &content) {
        eprintln!("[auth] atomic_write FAILED: {e}");
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            return Err(
                "无权限写入认证文件：请打开 系统设置→隐私与安全性→App 管理，允许本 App 控制 WorkBuddy 的数据（或为其开启『完全磁盘访问』后重试）"
                    .to_string(),
            );
        }
        return Err(e.to_string());
    }

    // 写后校验：**按 JSON 值比较**，不能按字符串比。
    //
    // 🔴 旧实现用 `as_str()` / `get_str()`：加密信封（`{$wbEncrypted, envelope}`）是对象，
    // 两边都取到 `""` ⇒ `"" == ""` 永远成立，写空、写错账号都检测不出来（假绿）。
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    let written_token = written
        .get("auth")
        .and_then(|a| a.get("accessToken"))
        .cloned()
        .unwrap_or_else(|| json!(""));
    let expect_token = secret_value(acc, "access_token").unwrap_or_else(|| json!(""));
    if written_token != expect_token {
        return Err("认证文件写后校验失败，未写入目标账号".to_string());
    }

    // 兼容双写：5.13.1 迁移是「复制」，旧路径那份仍然在。客户端回退到旧版本时只读旧路径，
    // 所以能写就一起写一份。失败只记日志 —— 主路径已经写好，不影响本次切换。
    let legacy = edition.legacy_auth_file_path();
    if legacy != path && legacy.exists() {
        if let Err(e) = atomic_write(&legacy, &content) {
            eprintln!("[auth] 旧路径双写失败（不影响切换）: {e}");
        }
    }
    Ok(())
}

fn setdefault(map: &mut Map<String, Value>, key: &str, value: Value) {
    if !map.contains_key(key) {
        map.insert(key.to_string(), value);
    }
}

/// 从当前 WorkBuddy 登录态读取数据（切换/刷新路径保留密文语义）。
pub fn import_from_auth_file() -> Option<Value> {
    import_from_auth_file_for(Edition::Domestic)
}

/// 读取当前桌面认证数据供切换/刷新比较；不持久化，也不解密密文。
pub fn import_from_auth_file_for(edition: Edition) -> Option<Value> {
    let root = read_auth_file_for(edition)?;
    imported_account_from_root(root, edition, false).ok()
}

/// 显式用户请求的本机导入：只读来源文件，严格校验版本，不写回来源文件。
pub fn import_from_auth_file_for_import(edition: Edition) -> Result<Value, String> {
    let root = read_auth_file_for(edition).ok_or_else(|| {
        format!(
            "未读取到本机 {} 认证文件（该版本未登录、未安装或文件无效）",
            edition.label()
        )
    })?;
    imported_account_from_root(root, edition, true)
}

/// 更新客户端自己记的「当前账号」快照（`<数据目录>/storage/skeleton/account-snapshot.json`）。
///
/// 机制移植自 <https://github.com/Harvey-Will/workbuddy-tools>（MIT License，
/// Copyright (c) Harvey-Will）的 `core/accounts.py::switch_account`：
/// 只改 `primary.{uid,nickname,savedAt}`，写前备份、原子写。
///
/// ⚠️ 本机实测：**国际版有该文件，国内版当前版本没有**（`~/.workbuddy` 下连
/// `storage/` 目录都不存在）。文件不存在时返回 `Ok(false)` 且**不创建**，
/// 避免给国内版凭空造一个客户端不认识的文件。
///
/// 返回 `Ok(true)` 表示确实改写了。
pub fn write_account_snapshot(edition: Edition, uid: &str, nickname: &str) -> Result<bool, String> {
    let path = edition.account_snapshot_path();
    if !path.exists() {
        return Ok(false);
    }
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let mut data: Value = serde_json::from_str(&text).map_err(|e| {
        format!("account-snapshot.json 无法解析，已中止以保护原文件: {e}")
    })?;
    if !data.is_object() {
        return Err("account-snapshot.json 结构异常，已中止".to_string());
    }

    let dir = backup_dir();
    std::fs::create_dir_all(&dir).ok();
    let dest = dir.join(format!(
        "account-snapshot.{}.{}.json",
        edition.key(),
        utc_iso()
    ));
    let _ = std::fs::copy(&path, &dest);

    if !data.get("primary").map(Value::is_object).unwrap_or(false) {
        data["primary"] = json!({});
    }
    if let Some(primary) = data.get_mut("primary").and_then(|v| v.as_object_mut()) {
        primary.insert("uid".to_string(), json!(uid));
        // 不把空昵称写进客户端，否则界面会显示空白账号名。
        if !nickname.trim().is_empty() {
            primary.insert("nickname".to_string(), json!(nickname.trim()));
        }
        primary.insert("savedAt".to_string(), json!(now_ms()));
    } else {
        return Err("account-snapshot.json primary 结构异常，已中止".to_string());
    }

    let content = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    atomic_write(&path, &content).map_err(|e| e.to_string())?;
    Ok(true)
}

fn parse_edition_marker(value: &Value) -> Option<Edition> {
    match value.as_str()?.trim().to_ascii_lowercase().as_str() {
        "domestic" => Some(Edition::Domestic),
        "international" => Some(Edition::International),
        _ => None,
    }
}

fn detected_domain_edition(domain: &str) -> Option<Edition> {
    let host = domain
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split(|character| matches!(character, '/' | '?' | '#'))
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if host == "workbuddy.ai" || host.ends_with(".workbuddy.ai") {
        Some(Edition::International)
    } else if host == "codebuddy.cn" || host.ends_with(".codebuddy.cn") {
        Some(Edition::Domestic)
    } else {
        None
    }
}

/// Legacy status display tolerates missing/custom domain fields; reject only clear cross-edition data.
fn auth_explicitly_mismatches_edition(root: &Value, expected: Edition) -> bool {
    let account = root.get("account").unwrap_or(&Value::Null);
    if [root.get("edition"), account.get("edition")]
        .into_iter()
        .flatten()
        .filter_map(parse_edition_marker)
        .any(|marked| marked != expected)
    {
        return true;
    }
    let auth = root.get("auth").unwrap_or(&Value::Null);
    [root.get("domain"), auth.get("domain")]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(detected_domain_edition)
        .any(|detected| detected != expected)
}

fn validate_auth_edition(root: &Value, expected: Edition) -> Result<(), String> {
    let account = root.get("account").unwrap_or(&Value::Null);
    for marker in [root.get("edition"), account.get("edition")]
        .into_iter()
        .flatten()
    {
        let Some(marked_edition) = parse_edition_marker(marker) else {
            return Err("认证文件的版本标记无法识别；为避免混用，未导入".to_string());
        };
        if marked_edition != expected {
            return Err(format!(
                "检测到该认证文件属于{}，请从对应版本导入",
                marked_edition.label()
            ));
        }
    }

    let auth = root.get("auth").unwrap_or(&Value::Null);
    for domain in [root.get("domain"), auth.get("domain")]
        .into_iter()
        .flatten()
    {
        let Some(domain) = domain
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        let Some(detected) = detected_domain_edition(domain) else {
            return Err("认证文件域名无法验证版本；为避免混用，未导入".to_string());
        };
        if detected != expected {
            return Err(format!(
                "检测到该认证文件属于{}，请从对应版本导入",
                detected.label()
            ));
        }
    }
    Ok(())
}

fn imported_secret(
    objects: &[&Value],
    keys: &[&str],
    required: bool,
) -> Result<Option<Value>, String> {
    for object in objects {
        for key in keys {
            if let Some(value) = object.get(*key) {
                match value {
                    Value::String(secret) if !secret.trim().is_empty() => {
                        return Ok(Some(Value::String(secret.trim().to_string())));
                    }
                    Value::Object(map) if map.contains_key("$wbEncrypted") => {
                        // Existing desktop envelopes are copied opaquely for switch-only storage.
                        return Ok(Some(value.clone()));
                    }
                    Value::String(_) | Value::Null => {}
                    _ => return Err("本机认证文件中的 token 格式不受支持；未导入".to_string()),
                }
            }
        }
    }
    if required {
        Err("本机认证文件中没有 access token".to_string())
    } else {
        Ok(None)
    }
}

fn imported_account_from_root(
    root: Value,
    edition: Edition,
    strict_edition: bool,
) -> Result<Value, String> {
    if strict_edition {
        validate_auth_edition(&root, edition)?;
    } else if auth_explicitly_mismatches_edition(&root, edition) {
        return Err(format!("认证文件与所选{}不匹配", edition.label()));
    }
    let account_obj = root
        .get("account")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let auth_obj = root
        .get("auth")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));

    let uid = get_str(&root, "uid").or_else(|| get_str(&account_obj, "uid"));
    let uid = uid.or_else(|| get_str(&account_obj, "id"));
    let nickname = get_str(&root, "nickname")
        .or_else(|| get_str(&root, "name"))
        .or_else(|| get_str(&account_obj, "nickname"))
        .or_else(|| get_str(&account_obj, "label"));
    let email = get_str(&root, "email")
        .or_else(|| get_str(&account_obj, "email"))
        .or_else(|| get_str(&auth_obj, "email"));
    let access_token =
        imported_secret(&[&auth_obj, &root], &["accessToken", "access_token"], true)?;
    let refresh_token = imported_secret(
        &[&auth_obj, &root],
        &["refreshToken", "refresh_token"],
        false,
    )?;
    let token_type = get_str(&auth_obj, "tokenType")
        .or_else(|| get_str(&auth_obj, "token_type"))
        .unwrap_or_else(|| "Bearer".to_string());
    let domain = get_str(&root, "domain").or_else(|| get_str(&auth_obj, "domain"));
    let expires_at = parse_ts(root.get("expiresAt").or_else(|| auth_obj.get("expiresAt")));
    let refresh_expires_at = parse_ts(
        root.get("refreshExpiresAt")
            .or_else(|| auth_obj.get("refreshExpiresAt")),
    );
    let refreshed_at = parse_ts(
        auth_obj
            .get("lastRefreshTime")
            .or_else(|| auth_obj.get("refreshedAt"))
            .or_else(|| root.get("lastRefreshTime")),
    );

    let mut imported = json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "uid": uid,
        "nickname": nickname,
        "email": email,
        "enterpriseName": get_str(&root, "enterpriseName")
            .or_else(|| get_str(&root, "enterprise_name"))
            .or_else(|| get_str(&account_obj, "enterpriseName"))
            .or_else(|| get_str(&account_obj, "enterprise_name")),
        "enterpriseId": get_str(&root, "enterpriseId")
            .or_else(|| get_str(&root, "enterprise_id"))
            .or_else(|| get_str(&account_obj, "enterpriseId"))
            .or_else(|| get_str(&account_obj, "enterprise_id")),
        "access_token": access_token,
        "refresh_token": refresh_token,
        "token_type": token_type,
        "domain": domain,
        "expiresAt": expires_at,
        "refreshExpiresAt": refresh_expires_at,
        "auth_raw": root,
        "profile_raw": account_obj,
        "createdAt": now_ms(),
    });
    // Keep a source refresh timestamp when available. Otherwise mark the import so
    // automatic keepalive does not rotate a possibly shared token family immediately.
    if let Some(refreshed_at) = refreshed_at {
        imported["refreshedAt"] = json!(refreshed_at);
    } else {
        imported["importedAt"] = json!(now_ms());
    }
    imported["edition"] = json!(edition.key());
    crate::modules::account::sync_credentials_encrypted(&mut imported);
    Ok(imported)
}

/// 字符串时间戳转 i64（数字原样保留，不做秒/毫秒换算）。
/// 对照 server.py `import_from_auth_file` 的 str→int 逻辑。
fn parse_ts(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().map(|f| f as i64),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    /// 加密信封必须收敛成 null：原样透传到前端会被当 React 子节点渲染 → React #31。
    #[test]
    fn current_summary_converges_encrypted_envelope() {
        let auth = json!({
            "account": {
                "uid": "3753da10-1a3b-4ef1-8995-7d0cd95183ab",
                "nickname": {"$wbEncrypted": 1, "envelope": "eyJ..."},
                "email": "someone@example.com"
            }
        });
        let s = current_summary_from_auth(&auth);
        assert_eq!(s["uid"], "3753da10-1a3b-4ef1-8995-7d0cd95183ab");
        assert_eq!(s["email"], "someone@example.com");
        assert!(s["nickname"].is_null(), "加密信封必须收敛成 null");
    }

    /// 鉴权文件缺 account 字段时不能 panic，三个字段都给 null。
    #[test]
    fn current_summary_tolerates_missing_account() {
        let s = current_summary_from_auth(&json!({}));
        assert!(s["uid"].is_null() && s["nickname"].is_null() && s["email"].is_null());
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn retained_plain_tokens_and_expirations_override_encrypted_raw_snapshot() {
        let at_exp = now_ms() + 100_000;
        let rt_exp = at_exp + 28 * 86_400_000;
        let account = json!({
            "uid":"test-user", "access_token":"library-at", "refresh_token":"library-rt",
            "expiresAt":at_exp, "refreshExpiresAt":rt_exp,
            "auth_raw":{"auth":{
                "accessToken":{"$wbEncrypted":1,"envelope":"opaque"},
                "refreshToken":{"$wbEncrypted":1,"envelope":"opaque"},
                "expiresAt":at_exp + 500_000, "refreshExpiresAt":at_exp + 600_000,
            }},
        });
        let auth = build_auth_obj(&account);
        assert_eq!(auth["accessToken"], "library-at");
        assert_eq!(auth["refreshToken"], "library-rt");
        assert_eq!(auth["expiresAt"], at_exp);
        assert_eq!(auth["refreshExpiresAt"], rt_exp);
        assert!(auth["refreshExpiresIn"].as_i64().unwrap() > 27 * 86_400);
    }

    #[test]
    fn auth_file_path_is_expected_location() {
        let home = std::env::temp_dir().join(format!("wb-auth-path-{}", uuid::Uuid::new_v4()));
        let edition = Edition::Domestic;
        let migrated = home.join(".workbuddy/auth/workbuddy-desktop.info");
        let legacy = edition.auth_file_path_in(&home);
        assert!(legacy.to_string_lossy().contains("CodeBuddyExtension"));
        std::fs::create_dir_all(migrated.parent().unwrap()).unwrap();
        std::fs::write(&migrated, b"{}").unwrap();
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, b"{}").unwrap();
        assert_eq!(edition.auth_file_path_in(&home), migrated);
        std::fs::remove_file(&migrated).unwrap();
        assert_eq!(edition.auth_file_path_in(&home), legacy);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn import_from_auth_file_extracts_fields() {
        let root = json!({
            "account": {"uid": "u-1", "nickname": "小明", "email": "a@b.c"},
            "auth": {
                "accessToken": "AT-1",
                "refreshToken": "RT-1",
                "tokenType": "Bearer",
                "domain": "www.codebuddy.cn",
                "expiresAt": "1791912333558",
            },
            "domain": "www.codebuddy.cn",
        });
        // import_from_auth_file 从真实认证文件读取，此处直接测 parse_ts 与字段提取逻辑
        assert_eq!(parse_ts(root["auth"].get("expiresAt")), Some(1791912333558));
        assert_eq!(parse_ts(root["auth"].get("refreshToken")), None);
        assert_eq!(parse_ts(Some(&json!("1786728333"))), Some(1786728333));
    }

    #[test]
    fn import_without_email_does_not_synthesize_one() {
        let account = imported_account_from_root(
            json!({
                "account": {"uid": "u-1", "nickname": "同名用户"},
                "auth": {"accessToken": "test-token"}
            }),
            Edition::Domestic,
            true,
        )
        .expect("auth payload should import");

        assert_eq!(account["uid"], "u-1");
        assert_eq!(account["nickname"], "同名用户");
        assert!(account["email"].is_null());
    }

    #[test]
    fn explicit_import_accepts_verified_plaintext_for_both_editions_without_inventing_refresh_time()
    {
        for (edition, domain) in [
            (Edition::Domestic, "www.codebuddy.cn"),
            (Edition::International, "www.workbuddy.ai"),
        ] {
            let root = json!({
                "account": {"uid":"synthetic-user", "nickname":"Synthetic"},
                "auth": {"accessToken":"  synthetic-access  ", "refreshToken":"synthetic-refresh", "domain":domain},
            });
            let account = imported_account_from_root(root, edition, true).unwrap();
            assert_eq!(account["access_token"], "synthetic-access");
            assert_eq!(account["refresh_token"], "synthetic-refresh");
            assert_eq!(account["edition"], edition.key());
            assert!(
                account.get("refreshedAt").is_none(),
                "import is not a refresh"
            );
            assert!(
                account["importedAt"].as_i64().is_some(),
                "imports without source refresh times need an automatic refresh guard"
            );
        }
    }

    #[test]
    fn explicit_import_rejects_wrong_edition_unknown_domain_and_unknown_marker_without_secrets() {
        let secret = "synthetic-never-echo-this-token";
        let wrong_edition = json!({"account":{"uid":"u"},"auth":{"accessToken":secret,"domain":"www.workbuddy.ai"}});
        assert!(auth_explicitly_mismatches_edition(&wrong_edition, Edition::Domestic));
        let err = imported_account_from_root(wrong_edition, Edition::Domestic, true).unwrap_err();
        assert!(err.contains("国际版"));
        assert!(!err.contains(secret));

        let unknown_domain = json!({"auth":{"accessToken":secret,"domain":"auth.example.invalid"}});
        let err = imported_account_from_root(unknown_domain, Edition::Domestic, true).unwrap_err();
        assert!(err.contains("域名无法验证"));
        assert!(!err.contains(secret));

        let unknown_marker =
            json!({"edition":"mystery", "auth":{"accessToken":secret,"domain":"www.codebuddy.cn"}});
        let err = imported_account_from_root(unknown_marker, Edition::Domestic, true).unwrap_err();
        assert!(err.contains("版本标记无法识别"));
        assert!(!err.contains(secret));
    }

    #[test]
    fn legacy_or_custom_domain_is_displayed_but_not_strictly_imported() {
        let legacy =
            json!({"account":{"uid":"synthetic-user"},"auth":{"accessToken":"synthetic-access"}});
        assert!(!auth_explicitly_mismatches_edition(
            &legacy,
            Edition::Domestic
        ));
        assert!(imported_account_from_root(legacy.clone(), Edition::Domestic, true).is_ok());

        let custom = json!({"account":{"uid":"synthetic-user"},"auth":{"accessToken":"synthetic-access", "domain":"auth.custom.invalid"}});
        assert!(!auth_explicitly_mismatches_edition(
            &custom,
            Edition::Domestic
        ));
        assert!(imported_account_from_root(custom, Edition::Domestic, true).is_err());
    }

    #[test]
    fn only_source_refresh_metadata_is_preserved_on_local_import() {
        let imported = imported_account_from_root(json!({
            "auth": {"accessToken":"synthetic-access", "domain":"www.codebuddy.cn", "lastRefreshTime":"1700000000123"}
        }), Edition::Domestic, true).unwrap();
        assert_eq!(imported["refreshedAt"], 1700000000123_i64);
    }

    /// Internal switch/refresh reads preserve encrypted envelopes opaquely.
    #[test]
    fn read_for_switch_preserves_encrypted_envelope_credentials() {
        let account = imported_account_from_root(
            json!({
                "account": {
                    "uid": "u-env",
                    "nickname": {"$wbEncrypted": 1, "envelope": "nick-env"}
                },
                "auth": {
                    "accessToken": {"$wbEncrypted": 1, "envelope": "atok-env"},
                    "refreshToken": {"$wbEncrypted": 1, "envelope": "rtok-env"},
                    "domain": "www.workbuddy.ai"
                }
            }),
            Edition::International,
            false,
        )
        .expect("switch reads preserve envelope credentials without decrypting them");

        assert_eq!(account["uid"], "u-env");
        assert_eq!(account["domain"], "www.workbuddy.ai");
        // 信封原样保留：不能退化成空串，否则切换写回时账号等于未登录。
        assert_eq!(account["access_token"]["$wbEncrypted"], 1);
        assert_eq!(account["access_token"]["envelope"], "atok-env");
        assert_eq!(account["refresh_token"]["$wbEncrypted"], 1);
    }

    /// 🔴 写回 auth 文件时信封必须原样保留。此前用
    /// `get_str(..).unwrap_or_default()` 会把 `auth_raw` 铺底带进来的密文
    /// 覆盖成空串 ⇒ 切到该账号时客户端视为未登录，切换静默失效。
    #[test]
    fn build_auth_obj_preserves_encrypted_envelope() {
        let auth = build_auth_obj(&json!({
            "id": "a1",
            "uid": "u-env",
            "access_token": {"$wbEncrypted": 1, "envelope": "atok-env"},
            "refresh_token": {"$wbEncrypted": 1, "envelope": "rtok-env"},
        }));

        assert_eq!(auth["accessToken"]["$wbEncrypted"], 1, "信封不得被清成空串");
        assert_eq!(auth["accessToken"]["envelope"], "atok-env");
        assert_eq!(auth["refreshToken"]["$wbEncrypted"], 1);
    }

    #[test]
    fn building_desktop_auth_preserves_refresh_evidence_instead_of_switch_time() {
        let original = json!({
            "uid": "refresh-evidence-user", "access_token": "at", "refresh_token": "rt",
            "auth_raw": {"auth": {"lastRefreshTime": 1_700_000_000_123i64}},
        });
        assert_eq!(build_auth_obj(&original)["lastRefreshTime"], 1_700_000_000_123i64);
        let without_source_time = json!({
            "uid": "missing-evidence-user", "access_token": "at", "refresh_token": "rt",
        });
        assert!(build_auth_obj(&without_source_time).get("lastRefreshTime").is_none());
        let actual_refresh = json!({
            "uid": "api-evidence-user", "access_token": "at", "refresh_token": "rt",
            "refreshedAt": 1_710_000_000_456i64,
        });
        assert_eq!(build_auth_obj(&actual_refresh)["lastRefreshTime"], 1_710_000_000_456i64);
    }

    /// 明文路径不受影响；确实没有任何凭据时仍写空串（保持「主动清空登录态」语义）。
    #[test]
    fn build_auth_obj_keeps_plain_token_and_empty_fallback() {
        let plain = build_auth_obj(&json!({
            "id": "a2",
            "uid": "u-plain",
            "access_token": "PLAIN-A",
            "refresh_token": "PLAIN-R",
        }));
        assert_eq!(plain["accessToken"], "PLAIN-A");
        assert_eq!(plain["refreshToken"], "PLAIN-R");

        let empty = build_auth_obj(&json!({ "id": "a3", "uid": "u-none" }));
        assert_eq!(empty["accessToken"], "");
        assert_eq!(empty["refreshToken"], "");
    }
    /// 空 uid 不能把整份 allAccounts 清空（旧实现的 `primary != ""` 缺陷）。
    #[test]
    fn same_account_ignores_empty_target() {
        assert!(!same_account(&json!({ "uid": "" }), ""));
        assert!(!same_account(&json!({ "uid": "u1" }), " "));
        assert!(same_account(&json!({ "uid": "u1" }), "u1"));
        assert!(same_account(&json!({ "id": "u2" }), "u2"));
        assert!(!same_account(&json!({ "uid": "u3" }), "u4"));
    }

    /// 会员 / 头像这类字段不能在切换时被重建丢掉。
    #[test]
    fn merged_account_keeps_existing_profile_fields() {
        let existing = json!({
            "uid": "u1", "avatarUrl": "https://x/a.png", "isPro": true, "uid_extra": 1,
        });
        let rebuilt = build_account_obj(&json!({ "uid": "u1", "nickname": "N" }));
        let mut merged = existing.clone();
        if let Some(obj) = merged.as_object_mut() {
            for (k, v) in rebuilt.as_object().into_iter().flatten() {
                obj.insert(k.clone(), v.clone());
            }
        }
        assert_eq!(merged["avatarUrl"], "https://x/a.png");
        assert_eq!(merged["isPro"], true);
        assert_eq!(merged["nickname"], "N");
    }

    /// 上一个账号的 sessionState 不得残留到新账号。
    #[test]
    fn build_auth_obj_clears_session_state() {
        let auth = build_auth_obj(&json!({
            "id": "a4",
            "uid": "u4",
            "access_token": "A",
            "auth_raw": { "auth": { "accessToken": "OLD", "sessionState": "old-session" } },
        }));
        assert_eq!(auth["accessToken"], "A");
        assert_eq!(auth["sessionState"], "");
    }
}
