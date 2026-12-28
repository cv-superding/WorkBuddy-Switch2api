//! 账号存储：读取/写入 `~/.wb-switch/accounts.json`，与 Python 版共享数据目录。
//!
//! 对照 server.py `load_accounts` / `save_accounts` / `find_account` /
//! `account_display_name` / `account_meta`。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use crate::modules::config::{accounts_file, atomic_write};

static ACCOUNTS_LOCK: Mutex<()> = Mutex::new(());

/// 本地展示字段长度上限（备注名称 / 自填手机号）。
const NOTE_MAX_CHARS: usize = 32;
const PHONE_NOTE_MAX_CHARS: usize = 32;

fn read_account_rows(path: &Path) -> Result<Vec<Value>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("读取账号库失败：{error}")),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Array(accounts)) => Ok(accounts),
        Ok(_) => Err("账号库应为 JSON 数组".to_string()),
        Err(error) => Err(format!("账号库 JSON 解析失败：{error}")),
    }
}

// 展示可跳过非对象条目，但不能把过滤后的列表用于事务写回。
fn load_accounts_from_path(path: &Path) -> Vec<Value> {
    let mut accounts = read_account_rows(path).unwrap_or_default();
    accounts.retain(Value::is_object);
    accounts
}

fn save_accounts_to_path(path: &Path, accounts: &[Value]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let content = serde_json::to_string_pretty(accounts).unwrap_or_default();
    atomic_write(path, &content)
}

fn update_accounts_at_path<T>(path: &Path, update: impl FnOnce(&mut Vec<Value>) -> Result<T, String>) -> Result<T, String> {
    let _guard = ACCOUNTS_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let mut accounts = read_account_rows(path)?;
    if let Some(index) = accounts.iter().position(|row| !row.is_object()) {
        return Err(format!("账号库第 {} 项不是账号对象，已取消更新", index + 1));
    }
    let result = update(&mut accounts)?;
    save_accounts_to_path(path, &accounts).map_err(|error| error.to_string())?;
    Ok(result)
}

/// 账号库的读、合并、写回必须作为一次事务，调用闭包内不得再次调用此函数。
pub fn update_accounts<T>(update: impl FnOnce(&mut Vec<Value>) -> Result<T, String>) -> Result<T, String> {
    update_accounts_at_path(&accounts_file(), update)
}

fn find_account_in(accounts: &[Value], account_id: &str) -> Option<Value> {
    if account_id.trim().is_empty() {
        return None;
    }
    // 本地 id 是卡片操作的主键。旧版 uid 只在唯一命中时回退，不能跨版本猜账号。
    for key in ["id", "uid"] {
        let mut matches = accounts.iter().filter(|row| {
            row.get(key).and_then(Value::as_str) == Some(account_id)
        });
        if let Some(found) = matches.next() {
            return matches.next().is_none().then(|| found.clone());
        }
    }
    None
}

// 修改或删除必须使用唯一的本地 id，不按 uid 回退。
fn local_account_index(accounts: &[Value], id: &str) -> Result<usize, String> {
    if id.trim().is_empty() {
        return Err("缺少账号 ID".to_string());
    }
    let mut found = accounts.iter().enumerate().filter(|(_, account)| {
        account.get("id").and_then(Value::as_str) == Some(id)
    });
    let (index, _) = found.next().ok_or("账号不存在")?;
    if found.next().is_some() {
        return Err("账号 ID 重复，已取消操作，请核对账号库".to_string());
    }
    Ok(index)
}

fn delete_account_from_path(path: &Path, account_id: &str) -> Result<(), String> {
    update_accounts_at_path(path, |accounts| {
        let index = local_account_index(accounts, account_id)?;
        accounts.remove(index);
        Ok(())
    })
}

fn set_group_in(accounts: &mut [Value], id: &str, group: &str) -> Result<Value, String> {
    let group = group.trim();
    if !matches!(group, "" | "desktop" | "proxy") {
        return Err("未知账号分组".to_string());
    }
    let index = local_account_index(accounts, id)?;
    let target = accounts[index].as_object_mut().ok_or("账号记录无效")?;
    if group.is_empty() {
        target.remove("group");
    } else {
        target.insert("group".to_string(), json!(group));
    }
    Ok(json!({"ok": true, "id": id, "group": group}))
}

pub fn set_account_group(id: &str, group: &str) -> Result<Value, String> {
    update_accounts(|accounts| set_group_in(accounts, id, group))
}

/// 读取账号库；文件缺失或损坏返回空列表。
pub fn load_accounts() -> Vec<Value> {
    load_accounts_from_path(&accounts_file())
}

/// 仅供界面展示。首次使用没有账号库时返回空列表，读取或解析失败必须通知界面。
pub fn load_account_metas() -> Result<Vec<Value>, String> {
    account_metas_from_path(&accounts_file())
}

fn account_metas_from_path(path: &Path) -> Result<Vec<Value>, String> {
    let rows = read_account_rows(path)?;
    let metas: Vec<_> = rows.iter().filter(|row| row.is_object()).map(account_meta).collect();
    if !rows.is_empty() && metas.is_empty() {
        return Err("账号库中没有有效的账号对象".to_string());
    }
    Ok(metas)
}

/// 写回账号库（原子写），保持原 JSON 数组结构。
pub fn save_accounts(accounts: &[Value]) -> std::io::Result<()> {
    let _guard = ACCOUNTS_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    save_accounts_to_path(&accounts_file(), accounts)
}

/// 按 id 或 uid 查找账号。
pub fn find_account(account_id: &str) -> Option<Value> {
    find_account_in(&load_accounts(), account_id)
}

/// 账号展示名（email → nickname → uid → unknown）。
/// 从官方 profile_raw 读取脱敏手机号（如 177****6762）。
fn profile_phone_number(acc: &Value) -> Option<String> {
    acc.get("profile_raw")
        .and_then(|p| p.get("phoneNumber"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 账号展示名：固定为「备注（名称） + 手机号」（自填完整号优先，官方脱敏号兜底）。
///
/// 旧版 `displayField` 三选一已废弃：字段保留在账号库仅用于兼容旧数据，不参与展示计算。
/// 回退链 note → email → nickname → uid，保证到期查询、签到、切换等所有位置一致。
pub fn account_display_name(acc: &Value) -> String {
    let name = get_str(acc, "note")
        .or_else(|| get_str(acc, "email"))
        .or_else(|| get_str(acc, "nickname"))
        .or_else(|| get_str(acc, "uid"))
        .unwrap_or_else(|| "unknown".to_string());
    let phone = get_str(acc, "phoneNote").or_else(|| profile_phone_number(acc));
    match phone {
        Some(phone) if phone != name => format!("{name} {}", mask_phone_for_display(&phone)),
        _ => name,
    }
}

fn mask_phone_for_display(phone: &str) -> String {
    // 官方下发的号码通常已经打过码；再次脱敏会把中间的 * 和数字混在一起改坏。
    if phone.contains('*') {
        return phone.to_string();
    }
    let digit_count = phone.chars().filter(char::is_ascii_digit).count();
    if digit_count < 7 {
        return phone.to_string();
    }
    // 7–10 位沿用「前 3 后 4」时遮罩为空，会把号码原样展示出去。
    let (head, tail) = if digit_count >= 11 { (3, 4) } else { (2, 2) };
    let mask_end = digit_count - tail;
    let mut digit_index = 0;
    phone
        .chars()
        .map(|ch| {
            if !ch.is_ascii_digit() {
                return ch;
            }
            let masked = (head..mask_end).contains(&digit_index);
            digit_index += 1;
            if masked { '*' } else { ch }
        })
        .collect()
}

/// 把任意 JSON 值收敛成「字符串或 null」。
///
/// 不只是类型洁癖：前端把这些元数据字段**直接当 React 子节点渲染**，
/// 一旦有对象漏过去就是 React #31（`Objects are not valid as a React child`），
/// 整页白屏、连错误信息都看不到。
///
/// 2026-09-23 的 WorkBuddy 更新把 token 改成信封加密，鉴权文件里出现了
/// `{ $wbEncrypted, envelope }` 这种对象；只要它顺着某个字段走到前端就必然白屏。
/// 因此这里一律取字符串，非字符串（对象/数组/数字/布尔）统统降级为 null ——
/// 宁可少一个字段，也不能让对象出到前端。
fn str_or_null(v: Option<&Value>) -> Value {
    match v {
        Some(Value::String(s)) if !s.trim().is_empty() => Value::String(s.clone()),
        _ => Value::Null,
    }
}

/// 判断字段是否为 WorkBuddy 5.6 的加密信封对象（`{ $wbEncrypted, envelope }`）。
///
/// 采集、导出预览、导入判定共用同一实现，不要在调用方各写一份。
pub fn is_envelope(v: &Value, key: &str) -> bool {
    matches!(v.get(key), Some(Value::Object(map)) if map.contains_key("$wbEncrypted"))
}

/// 展示字段（uid / nickname / email …）的统一取值：**折叠成字符串或 null**。
///
/// 前端会把这些字段直接当 React 子节点渲染，对象漏过去就是 React #31 整页白屏
/// （issue #100），所以预览接口必须走这里，不要直接 `item.get(...)`。
pub fn display_value(v: &Value, key: &str) -> Value {
    str_or_null(v.get(key))
}

/// 凭据字段（access_token / refresh_token）的取值口径：
/// 非空明文串或 `$wbEncrypted` 加密信封都算「有凭据」，空串 / 普通对象不算。
///
/// 导入判定与采集保持一致：加密信封可以入库（切换账号只需要原样写回），
/// 但需要明文 token 的功能（刷新、签到、积分查询）用不了。
pub fn secret_value(v: &Value, key: &str) -> Option<Value> {
    if is_envelope(v, key) {
        return v.get(key).cloned();
    }
    get_str(v, key).map(Value::String)
}

/// 把任意 JSON 值收敛成「数字或 null」（兼容数字型字符串）。
fn num_or_null(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Number(n)) => Value::Number(n.clone()),
        Some(Value::String(s)) => match s.trim().parse::<f64>() {
            Ok(f) if f.is_finite() => json!(f),
            _ => Value::Null,
        },
        _ => Value::Null,
    }
}

/// API 的刷新凭据被拒绝，但已绑定的桌面快照仍可用于切换。
pub(crate) const API_INVALID_GRANT: &str = "api_invalid_grant";

pub(crate) fn refresh_blocked(acc: &Value) -> bool {
    acc["needs_relogin"] == true
        || acc["session_revoked"] == true
        || acc["refresh_failure"] == API_INVALID_GRANT
}

/// 账号的展示元数据（不泄露 token）。对照 server.py `account_meta`。
///
/// ⚠️ 所有字段都必须经过 `str_or_null` / `num_or_null` 收敛，**不要**直接
/// `acc.get(...)` 透传：原始值可能是对象，前端渲染为 React 子节点时会抛
/// React #31 导致整窗白屏（见 `str_or_null` 的说明）。
pub fn account_meta(acc: &Value) -> Value {
    json!({
        "id": str_or_null(acc.get("id")),
        "uid": str_or_null(acc.get("uid")),
        "email": str_or_null(acc.get("email")),
        "nickname": str_or_null(acc.get("nickname")),
        "phoneNumber": profile_phone_number(acc).map(Value::String).unwrap_or(Value::Null),
        // 本地展示字段：备注名称 / 用户自填完整手机号 / 显示选择。
        "phoneNote": str_or_null(acc.get("phoneNote")),
        "note": str_or_null(acc.get("note")),
        "displayField": str_or_null(acc.get("displayField")),
        "enterpriseName": str_or_null(acc.get("enterpriseName")),
        "expiresAt": num_or_null(acc.get("expiresAt")),
        "refreshExpiresAt": num_or_null(acc.get("refreshExpiresAt")),
        "refreshedAt": num_or_null(acc.get("refreshedAt")),
        "createdAt": num_or_null(acc.get("createdAt")),
        // 上次「被设为当前账号」的时间（仅记录经由本工具发起的切换，
        // 在客户端里手动换号不会更新）。卡片悬浮提示用它。
        "lastSwitchedAt": num_or_null(acc.get("lastSwitchedAt")),
        "needsRelogin": acc.get("needs_relogin").and_then(|v| v.as_bool()) == Some(true),
        "needsReloginReason": str_or_null(acc.get("needs_relogin_reason")),
        // 上游已明确吊销会话（12153 `refresh token revoked` / externalRevocation）——
        // 与「本地自然过期」区分开，前端据此给出不同的徽标与处理建议。
        "sessionRevoked": acc.get("session_revoked").and_then(|v| v.as_bool()) == Some(true),
        "apiRefreshRejected": acc["refresh_failure"] == API_INVALID_GRANT,
        // 凭据为加密信封（只能切换客户端）。前端据此显示中性徽标，
        // 不与「需重新登录」混用 —— 前者是能力边界，后者才是故障。
        "credentialsEncrypted": (is_envelope(acc, "access_token") || is_envelope(acc, "refresh_token"))
            && get_str(acc, "access_token").is_none() && get_str(acc, "refresh_token").is_none(),
        // 账号分组："desktop"=桌面端 / "proxy"=反代API / 缺失=未分组
        "group": str_or_null(acc.get("group")),
        // 统一为 canonical key；旧记录缺少 edition 时由 variant/domain 兜底识别。
        "edition": crate::modules::edition::edition_of(acc).key(),
    })
}

/// 取非空字符串字段；空/缺失返回 None。
pub fn get_str(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 账号库不变量：**每条记录都必须带 id**（空串视为缺失）。
///
/// 为什么会缺：导入 / 采集来的 JSON 可能没有 id；刷新回写按 id 匹配，
/// 未命中就追加，于是无 id 记录每轮刷新都复制一份，后台签到/旅行/保活
/// 反复全量刷新会把它放大成指数增长（上游 issue #111）。
/// 这里统一补 id，写入路径不再产生无 id 记录。
pub(crate) fn ensure_account_id(account: &mut Value) -> String {
    if let Some(id) = get_str(account, "id") {
        return id;
    }
    let id = uuid::Uuid::new_v4().to_string();
    account["id"] = Value::String(id.clone());
    id
}

/// 返回可用于 UID 缺失场景的真实邮箱。历史展示占位值不参与身份匹配。
fn identity_email(account: &Value) -> Option<String> {
    let email = get_str(account, "email")?;
    if !email.contains('@')
        || email.eq_ignore_ascii_case("unknown")
        || email == "手动添加"
        || get_str(account, "nickname").as_deref() == Some(email.as_str())
        || get_str(account, "uid").as_deref() == Some(email.as_str())
    {
        return None;
    }
    Some(email.to_ascii_lowercase())
}

/// 按稳定身份将采集结果合并到账号列表，并返回最终持久化的账号。
///
/// 非空 UID 始终优先；仅当新账号没有 UID 时，才使用真实邮箱兜底。
/// 命中已有身份时保留本地 id，避免调用方持有的账号引用失效。
///
/// **档位参与身份判定**：国内版与国际版是两套独立登录态（不同域名、不同认证文件），
/// 同一个 uid 在两个档位下必须存成两条记录，否则切换会互相覆盖。
pub fn upsert_collected_account(accounts: &mut Vec<Value>, mut collected: Value) -> Value {
    use crate::modules::edition::edition_of;

    sync_credentials_encrypted(&mut collected);
    let collected_edition = edition_of(&collected);
    let collected_uid = get_str(&collected, "uid");
    let collected_email = identity_email(&collected);
    let matches_identity = |existing: &Value| {
        if edition_of(existing) != collected_edition {
            return false;
        }
        if let Some(uid) = collected_uid.as_deref() {
            return get_str(existing, "uid").as_deref() == Some(uid);
        }
        collected_email
            .as_deref()
            .is_some_and(|email| identity_email(existing).as_deref() == Some(email))
    };

    let matching_indexes: Vec<usize> = accounts
        .iter()
        .enumerate()
        .filter_map(|(index, existing)| matches_identity(existing).then_some(index))
        .collect();

    if let Some(&first_index) = matching_indexes.first() {
        let existing = &accounts[first_index];
        // 客户端可能把同一账号改存为密文；不能因此丢掉库里独立保存的明文凭据。
        if collected_uid.is_some() {
            if let Some(saved) = matching_indexes.iter().map(|&i| &accounts[i])
                .filter(|a| get_str(a, "access_token").is_some() || get_str(a, "refresh_token").is_some())
                .max_by_key(|a| (
                    get_str(a, "refresh_token").is_some(),
                    get_str(a, "access_token").is_some(),
                    a.get("refreshedAt").and_then(Value::as_i64).unwrap_or(0),
                ))
            {
                retain_plaintext_credentials(&mut collected, saved);
            }
        }
        for key in ["email", "nickname", "enterpriseName"] {
            if get_str(&collected, key).is_none() {
                if let Some(value) = get_str(existing, key) {
                    collected[key] = json!(value);
                }
            }
        }
        for key in ["group", "lastSwitchedAt"] {
            if let Some(value) = existing.get(key) {
                collected[key] = value.clone();
            }
        }
        // 本地展示字段（备注 / 自填手机号 / 显示选择）不从官方采集数据来：
        // 命中已有账号时保留原值，避免扫码/导入覆盖掉用户备注。
        for key in ["phoneNote", "note", "displayField"] {
            if let Some(value) = existing.get(key) {
                collected[key] = value.clone();
            }
        }
        if let Some(existing_id) = existing.get("id").cloned() {
            collected["id"] = existing_id;
        }
        if get_str(&collected, "uid").is_none() {
            if let Some(existing_uid) = existing.get("uid").cloned() {
                collected["uid"] = existing_uid;
            }
        }
        if let Some(created_at) = existing.get("createdAt").cloned() {
            collected["createdAt"] = created_at;
        }
        // 去重时，拒绝记录可能与用于补齐明文的那一行不同。
        for &index in &matching_indexes {
            retain_refresh_refusal(&mut collected, &accounts[index]);
        }
        retain_bound_desktop_credentials(&mut collected, existing);
        // 命中身份后补齐 id：老库里缺 id 的记录在这一步被收敛，
        // 之后每轮刷新都按 id 命中，不再新增副本。
        ensure_account_id(&mut collected);

        for index in matching_indexes.into_iter().rev() {
            accounts.remove(index);
        }
        accounts.insert(first_index.min(accounts.len()), collected.clone());
    } else {
        // 新账号同样必须带 id，否则下次刷新会再追加一条。
        ensure_account_id(&mut collected);
        accounts.push(collected.clone());
    }

    sync_credentials_encrypted(&mut collected);
    collected
}

/// 只给同 UID、同档位的记录补齐明文；凭据有效期必须跟随实际保留的 token。
pub(crate) fn retain_plaintext_credentials(account: &mut Value, saved: &Value) {
    use crate::modules::edition::edition_of;
    if get_str(account, "uid").is_none()
        || get_str(account, "uid") != get_str(saved, "uid")
        || edition_of(account) != edition_of(saved)
    {
        return;
    }
    for (token, expiry) in [("access_token", "expiresAt"), ("refresh_token", "refreshExpiresAt")] {
        if get_str(account, token).is_none() {
            if let Some(plain) = get_str(saved, token) {
                account[token] = json!(plain);
                account[expiry] = saved.get(expiry).cloned().unwrap_or(Value::Null);
                if token == "access_token" {
                    account["refreshedAt"] = saved.get("refreshedAt").cloned().unwrap_or(Value::Null);
                }
            }
        }
    }
    retain_refresh_refusal(account, saved);
    sync_credentials_encrypted(account);
}

// 只在已匹配的记录之间保留同一代 RT 的拒绝。明确吊销优先于普通拒绝。
fn retain_refresh_refusal(account: &mut Value, saved: &Value) {
    if !refresh_blocked(saved)
        || (refresh_blocked(account) && saved["session_revoked"] != true)
        || secret_value(saved, "refresh_token").is_none()
        || secret_value(account, "refresh_token") != secret_value(saved, "refresh_token")
    {
        return;
    }
    for key in ["needs_relogin", "needs_relogin_reason", "session_revoked", "refresh_failure"] {
        if let Some(value) = saved.get(key) {
            account[key] = value.clone();
        }
    }
}

/// 此标记表示只有密文、无法直接查询或刷新，不把仍有明文 RT 的记录标成“仅可切换”。
pub(crate) fn sync_credentials_encrypted(account: &mut Value) {
    let encrypted = (is_envelope(account, "access_token") || is_envelope(account, "refresh_token"))
        && get_str(account, "access_token").is_none()
        && get_str(account, "refresh_token").is_none();
    account["credentials_encrypted"] = json!(encrypted);
}

/// 使用统一身份规则保存采集到的账号。
pub fn save_collected_account(collected: Value) -> std::io::Result<Value> {
    update_accounts(|accounts| Ok(upsert_collected_account(accounts, collected)))
        .map_err(std::io::Error::other)
}

/// 按 id 覆盖写入账号库；id 缺失或未命中时按 uid 回退覆盖，仍未命中才追加。
///
/// 以前只按 id 匹配、未命中即追加：导入进来缺 id 的记录会在每次刷新回写时
/// 多出一条副本（上游 issue #111）。现在三条路径都保证结果带 id，
/// 并且按 uid 命中时保留本地 id，避免调用方手里的引用漂移。
pub fn upsert_account(updated: &Value) -> std::io::Result<()> {
    update_accounts(|accounts| { upsert_account_in(accounts, updated); Ok(()) })
        .map_err(std::io::Error::other)
}

/// 后台操作完成时，在同一次账号库事务中核对原记录并只修改相关字段。
/// 账号已删除、重新授权或被明确拒绝时，旧请求不得恢复旧凭据。
pub(crate) fn update_current_account(
    before: &Value,
    update: impl FnOnce(&mut Value),
) -> Result<(), String> {
    update_accounts(|accounts| {
        let current = current_account_mut(accounts, before)?;
        update(current);
        Ok(())
    })
    .map_err(|_| "账号已变更或账号库写入失败，请重新加载账号列表并检查存储权限。".to_string())
}

/// 旧版无 ID 的记录只允许按同版本唯一 UID 定位。有 ID 时不能回退到另一个同 UID 账号。
pub(crate) fn refresh_row_index(accounts: &[Value], before: &Value) -> Result<usize, String> {
    use crate::modules::edition::edition_of;
    let id = get_str(before, "id");
    let uid = get_str(before, "uid");
    if id.is_none() && uid.is_none() {
        return Err("缺少账号身份".to_string());
    }
    let mut matches = accounts.iter().enumerate().filter(|(_, row)| {
        edition_of(row) == edition_of(before) && get_str(row, "uid") == uid
            && (id.is_none() || get_str(row, "id") == id)
    });
    let (index, _) = matches.next().ok_or("账号不存在或账号库读取失败，请重新加载账号列表。")?;
    if matches.next().is_some() {
        return Err("账号记录重复，请核对账号库。".to_string());
    }
    Ok(index)
}

pub(crate) fn same_api_credentials(a: &Value, b: &Value) -> bool {
    ["access_token", "refresh_token"].iter().all(|key| secret_value(a, key) == secret_value(b, key))
}

fn current_account_mut<'a>(accounts: &'a mut [Value], before: &Value) -> Result<&'a mut Value, String> {
    let index = refresh_row_index(accounts, before)?;
    let row = &mut accounts[index];
    if refresh_blocked(row) || !same_api_credentials(row, before) {
        return Err("账号状态已变化".to_string());
    }
    Ok(row)
}

pub(crate) fn save_refresh(before: &Value, after: &Value) -> Result<(), String> {
    update_current_account(before, |current| apply_refresh(current, after))
}

fn apply_refresh(current: &mut Value, after: &Value) {
    let row = current.as_object_mut().expect("account transaction validates rows");
    for key in [
        "access_token", "refresh_token", "expiresAt", "refreshExpiresAt", "refreshedAt",
        "needs_relogin", "needs_relogin_reason", "session_revoked", "refresh_failure",
    ] {
        if let Some(value) = after.get(key) {
            row.insert(key.to_string(), value.clone());
        } else {
            row.remove(key);
        }
    }
    if current.get("desktop_credentials").is_some_and(|s| !desktop_snapshot_matches(current, s)) {
        current.as_object_mut().unwrap().remove("desktop_credentials");
    }
    ensure_account_id(current);
    sync_credentials_encrypted(current);
}

/// Save an opaque desktop snapshot without replacing the independently authorized API pair.
/// The binding is checked against the current store inside the account transaction.
pub(crate) fn persist_client_credentials(updated: &Value) -> Result<Value, String> {
    update_accounts(|accounts| {
        let index = replace_client_credentials_in(accounts, updated)?;
        Ok(accounts[index].clone())
    })
}

fn replace_client_credentials_in(accounts: &mut [Value], updated: &Value) -> Result<usize, String> {
    let uid = get_str(updated, "uid")
        .filter(|uid| !uid.trim().is_empty())
        .ok_or_else(|| "客户端认证记录缺少 UID，无法同步凭据".to_string())?;
    let edition = crate::modules::edition::edition_of(updated);
    let id = get_str(updated, "id");
    let matches_identity = |saved: &Value| {
        get_str(saved, "uid").as_deref() == Some(uid.as_str())
            && crate::modules::edition::edition_of(saved) == edition
    };
    let by_id = id.as_deref().and_then(|id| {
        accounts.iter().position(|saved| {
            get_str(saved, "id").as_deref() == Some(id) && matches_identity(saved)
        })
    });
    let index = by_id
        .or_else(|| accounts.iter().position(matches_identity))
        .ok_or_else(|| "账号库中找不到对应版本和 UID 的账号，无法同步客户端凭据".to_string())?;

    let snapshot = updated.get("desktop_credentials")
        .filter(|snapshot| desktop_snapshot_matches(&accounts[index], snapshot))
        .ok_or_else(|| "客户端凭据快照身份或 API 凭据绑定已改变，请重新采集".to_string())?;
    accounts[index]["desktop_credentials"] = snapshot.clone();
    Ok(index)
}

const DESKTOP_CREDENTIAL_FIELDS: &[&str] = &[
    "access_token", "refresh_token", "token_type", "domain", "expiresAt",
    "refreshExpiresAt", "refreshedAt", "auth_raw",
];

fn desktop_snapshot_matches(account: &Value, snapshot: &Value) -> bool {
    use crate::modules::edition::edition_of;
    snapshot.is_object()
        && get_str(account, "uid").is_some()
        && get_str(snapshot, "uid") == get_str(account, "uid")
        && get_str(snapshot, "edition").as_deref() == Some(edition_of(account).key())
        && edition_of(snapshot) == edition_of(account)
        && snapshot.get("api_access_token") == Some(&secret_value(account, "access_token").unwrap_or(Value::Null))
        && snapshot.get("api_refresh_token") == Some(&secret_value(account, "refresh_token").unwrap_or(Value::Null))
        && secret_value(snapshot, "access_token").is_some()
}

/// Project only a still-bound desktop generation; absent metadata must not fall back to API data.
pub(crate) fn desktop_credentials_for_switch(account: &Value) -> Option<Value> {
    let snapshot = account.get("desktop_credentials")?;
    if !desktop_snapshot_matches(account, snapshot) {
        return None;
    }
    let mut desktop = account.clone();
    let object = desktop.as_object_mut()?;
    for &field in DESKTOP_CREDENTIAL_FIELDS {
        match snapshot.get(field) {
            Some(value) => { object.insert(field.to_string(), value.clone()); }
            None => { object.remove(field); }
        }
    }
    Some(desktop)
}

fn retain_bound_desktop_credentials(account: &mut Value, saved: &Value) {
    // Only the dedicated snapshot transaction may replace a currently bound snapshot.
    // In-flight background account clones can contain an older snapshot or none at all.
    if let Some(snapshot) = saved.get("desktop_credentials")
        .filter(|snapshot| desktop_snapshot_matches(account, snapshot))
    {
        account["desktop_credentials"] = snapshot.clone();
        return;
    }
    // The API pair changed (refresh/re-authorization) and the store has no snapshot for the new
    // generation. Never persist an incoming clone's snapshot from the superseded generation: it
    // would become usable again if that old API pair were ever restored (e.g. importing a backup).
    let incoming_is_bound = account
        .get("desktop_credentials")
        .is_some_and(|snapshot| desktop_snapshot_matches(account, snapshot));
    if !incoming_is_bound {
        if let Some(object) = account.as_object_mut() {
            object.remove("desktop_credentials");
        }
    }
}

/// 内存实现，便于单测。
pub(crate) fn upsert_account_in(accounts: &mut Vec<Value>, updated: &Value) {
    let id = get_str(updated, "id");
    let id_index = id.as_deref().and_then(|id| {
        accounts
            .iter()
            .position(|a| get_str(a, "id").as_deref() == Some(id)
                && crate::modules::edition::edition_of(a) == crate::modules::edition::edition_of(updated)
                && (get_str(a, "uid").is_none() || get_str(updated, "uid").is_none()
                    || get_str(a, "uid") == get_str(updated, "uid")))
    });
    let uid_index = if id_index.is_none() {
        get_str(updated, "uid").as_deref().and_then(|uid| {
            accounts
                .iter()
                .position(|a| get_str(a, "uid").as_deref() == Some(uid)
                    && crate::modules::edition::edition_of(a) == crate::modules::edition::edition_of(updated))
        })
    } else {
        None
    };

    match id_index.or(uid_index) {
        Some(index) => {
            // 后台旧请求晚于重新授权落盘时，不能用上一代的拒绝覆盖新 RT；
            // 反过来，旧副本也不能冲掉新 RT 的拒绝。重新授权走 upsert_collected_account。
            let saved = &accounts[index];
            if (refresh_blocked(updated) || refresh_blocked(saved))
                && secret_value(updated, "refresh_token") != secret_value(saved, "refresh_token")
            {
                return;
            }
            let mut next = updated.clone();
            retain_plaintext_credentials(&mut next, saved);
            if get_str(&next, "uid").is_none() || get_str(saved, "uid").is_none() {
                retain_refresh_refusal(&mut next, saved);
            }
            retain_bound_desktop_credentials(&mut next, &accounts[index]);
            // 后台请求持有旧副本。保留本地最新编辑、分组清空操作和切换时间。
            if let Some(obj) = next.as_object_mut() {
                for key in ["phoneNote", "note", "displayField", "group", "lastSwitchedAt"] {
                    if let Some(v) = accounts[index].get(key) {
                        obj.insert(key.to_string(), v.clone());
                    } else {
                        obj.remove(key);
                    }
                }
            }
            sync_credentials_encrypted(&mut next);
            // 按 uid 命中时以本地 id 为准（即使刷新对象带了另一个 id）。
            if uid_index.is_some() {
                if let Some(local_id) = get_str(&accounts[index], "id") {
                    next["id"] = Value::String(local_id);
                }
            }
            ensure_account_id(&mut next);
            accounts[index] = next;
        }
        None => {
            let mut next = updated.clone();
            ensure_account_id(&mut next);
            accounts.push(next);
        }
    }
}

/// 构造与官方对齐的请求头。对照 server.py `build_auth_headers`。
pub fn build_auth_headers(account: &Value) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    headers.insert(
        "Authorization".to_string(),
        format!(
            "Bearer {}",
            get_str(account, "access_token").unwrap_or_default()
        ),
    );
    headers.insert("Accept".to_string(), "application/json".to_string());
    headers.insert("Content-Type".to_string(), "application/json".to_string());
    if let Some(uid) = get_str(account, "uid") {
        headers.insert("X-User-Id".to_string(), uid);
    }
    if let Some(eid) =
        get_str(account, "enterpriseId").or_else(|| get_str(account, "enterprise_id"))
    {
        headers.insert("X-Enterprise-Id".to_string(), eid.clone());
        headers.insert("X-Tenant-Id".to_string(), eid);
    }
    if let Some(domain) = get_str(account, "domain") {
        headers.insert("X-Domain".to_string(), domain);
    }
    headers
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn account_meta_coerces_non_scalar_fields_to_null() {
        // 回归：2026-09-23 WorkBuddy 更新后 token 变为信封加密，账号库里可能混入
        // `{ $wbEncrypted, envelope }` 这类对象。若原样透传到前端被当 React 子节点
        // 渲染，就是 React #31（Objects are not valid as a React child）→ 整窗白屏。
        let envelope = json!({ "$wbEncrypted": true, "envelope": "BASE64..." });
        let acc = json!({
            "id": "a1",
            "uid": "u1",
            "email": envelope.clone(),
            "nickname": envelope.clone(),
            "enterpriseName": envelope.clone(),
            "needs_relogin_reason": envelope.clone(),
            "group": envelope.clone(),
            "edition": envelope.clone(),
            "expiresAt": envelope.clone(),
            "refreshExpiresAt": json!([1, 2, 3]),
            "refreshedAt": "1758700000000",
            "createdAt": 42,
        });
        let meta = account_meta(&acc);
        for key in [
            "email",
            "nickname",
            "enterpriseName",
            "needsReloginReason",
            "group",
            "expiresAt",
            "refreshExpiresAt",
        ] {
            assert_eq!(meta[key], Value::Null, "{key} 必须被收敛成 null，不能透传对象");
        }
        // 数字型字符串按数字出来，正常数字原样保留
        assert_eq!(meta["refreshedAt"], json!(1758700000000.0));
        assert_eq!(meta["createdAt"], json!(42));
        assert_eq!(meta["id"], "a1");
        assert_eq!(meta["edition"], "domestic");
    }

    #[test]
    fn account_meta_canonicalizes_legacy_editions() {
        assert_eq!(account_meta(&json!({"variant":"ai"}))["edition"], "international");
        assert_eq!(
            account_meta(&json!({"domain":"www.workbuddy.ai"}))["edition"],
            "international"
        );
        assert_eq!(account_meta(&json!({"domain":"www.codebuddy.cn"}))["edition"], "domestic");
    }

    #[test]
    fn account_meta_old_behavior_would_leak_object() {
        // 反向验证：确认「直接透传」的确会产出对象 —— 证明上面的收敛不是恒真断言。
        let envelope = json!({ "$wbEncrypted": true, "envelope": "BASE64..." });
        let acc = json!({ "id": "a1", "nickname": envelope.clone() });
        assert!(acc.get("nickname").unwrap().is_object(), "旧行为：对象原样透传，正是白屏根因");
        assert_eq!(account_meta(&acc)["nickname"], Value::Null, "新行为：已收敛");
    }

    #[test]
    fn account_meta_strips_tokens() {
        let acc = json!({
            "id": "a1",
            "uid": "u1",
            "email": "x@y.z",
            "nickname": "小明",
            "enterpriseName": "某公司",
            "access_token": "SECRET_ACCESS",
            "refresh_token": "SECRET_REFRESH",
            "expiresAt": 123456,
            "needs_relogin": true,
            "needs_relogin_reason": "刷新失败",
        });
        let meta = account_meta(&acc);
        assert_eq!(meta["id"], "a1");
        assert_eq!(meta["needsRelogin"], true);
        assert_eq!(meta["needsReloginReason"], "刷新失败");
        assert!(meta.get("access_token").is_none(), "不得泄露 token");
        assert!(meta.get("refresh_token").is_none(), "不得泄露 token");
    }

    #[test]
    fn account_display_name_priority() {
        assert_eq!(
            account_display_name(&json!({"email": "a@b.c", "nickname": "n"})),
            "a@b.c"
        );
        assert_eq!(
            account_display_name(&json!({"nickname": "n", "uid": "u"})),
            "n"
        );
        assert_eq!(account_display_name(&json!({"uid": "u"})), "u");
        assert_eq!(account_display_name(&json!({})), "unknown");
    }

    /// 账号库不变量：追加 / uid 回退覆盖都要带 id，且不得重复追加（上游 issue #111）。
    #[test]
    fn upsert_keeps_single_record_and_always_has_id() {
        let mut accounts = vec![json!({
            "id": "local-1",
            "uid": "u1",
            "nickname": "旧名",
            "access_token": "t1",
            "createdAt": 1,
        })];

        // ① 刷新对象没带 id，但 uid 命中 → 原地覆盖，保留本地 id，不新增记录
        upsert_account_in(&mut accounts, &json!({ "uid": "u1", "nickname": "新名", "access_token": "t2" }));
        assert_eq!(accounts.len(), 1, "uid 命中不该追加新记录");
        assert_eq!(get_str(&accounts[0], "id").as_deref(), Some("local-1"), "本地 id 应保留");
        assert_eq!(get_str(&accounts[0], "nickname").as_deref(), Some("新名"));

        // ② 全新 uid → 追加，且必须自带 id
        upsert_account_in(&mut accounts, &json!({ "uid": "u2", "nickname": "二号" }));
        assert_eq!(accounts.len(), 2);
        assert!(get_str(&accounts[1], "id").is_some(), "追加的记录必须带 id");

        // ③ 再刷新一次同一个新账号 → 仍然只有两条（按 id 命中）
        let second_id = get_str(&accounts[1], "id").unwrap();
        upsert_account_in(&mut accounts, &json!({ "id": second_id, "uid": "u2", "nickname": "二号改" }));
        assert_eq!(accounts.len(), 2, "重复刷新不该复制记录");
    }

    #[test]
    fn desktop_snapshot_persistence_preserves_api_credentials_and_revocation() {
        let root = json!({
            "id":"snapshot-cn", "uid":"snapshot-u", "edition":"domestic",
            "access_token":"api-a", "refresh_token":"api-r", "token_type":"Bearer",
            "expiresAt":1234, "refreshExpiresAt":5678, "refreshedAt":100,
            "auth_raw":{"api":"original"}, "credentials_encrypted":false,
            "needs_relogin":true, "needs_relogin_reason":"revoked",
            "session_revoked":true, "refresh_failure":"revoked"
        });
        let other = json!({"uid":"snapshot-u", "edition":"international", "access_token":"other"});
        let mut accounts = vec![root.clone(), other.clone()];
        let snapshot = json!({
            "uid":"snapshot-u", "edition":"domestic",
            "access_token":{"$wbEncrypted":1,"envelope":"synthetic-a"},
            "refresh_token":{"$wbEncrypted":1,"envelope":"synthetic-r"},
            "expiresAt":9999, "auth_raw":{"desktop":"opaque"},
            "api_access_token":"api-a", "api_refresh_token":"api-r"
        });
        let mut updated = root.clone();
        updated["desktop_credentials"] = snapshot.clone();
        assert_eq!(replace_client_credentials_in(&mut accounts, &updated).unwrap(), 0);
        let mut expected = root;
        expected["desktop_credentials"] = snapshot;
        assert_eq!(accounts[0], expected, "only the opaque snapshot may change");
        assert_eq!(accounts[1], other);
        assert!(account_meta(&accounts[0]).get("desktop_credentials").is_none());
    }

    #[test]
    fn desktop_snapshot_persistence_rejects_stale_api_binding_without_mutation() {
        let root = json!({"uid":"snapshot-u", "edition":"international", "access_token":"new-a", "refresh_token":"new-r"});
        let mut accounts = vec![root.clone()];
        let updated = json!({"uid":"snapshot-u", "edition":"international", "desktop_credentials":{
            "uid":"snapshot-u", "edition":"international", "access_token":"desktop-a",
            "api_access_token":"old-a", "api_refresh_token":"old-r"
        }});
        assert!(replace_client_credentials_in(&mut accounts, &updated).is_err());
        assert_eq!(accounts, vec![root]);
    }

    #[test]
    fn desktop_snapshot_projection_is_whole_generation_and_invalidates_on_new_api_pair() {
        let mut account = json!({
            "uid":"projection-u", "edition":"international", "access_token":"api-a", "refresh_token":"api-r",
            "expiresAt":500, "refreshExpiresAt":600, "refreshedAt":100,
            "token_type":"Bearer", "domain":"www.workbuddy.ai", "auth_raw":{"api":true},
            "needs_relogin":true, "session_revoked":true,
            "desktop_credentials":{
                "uid":"projection-u", "edition":"international", "access_token":{"$wbEncrypted":1},
                "api_access_token":"api-a", "api_refresh_token":"api-r", "expiresAt":900
            }
        });
        let desktop = desktop_credentials_for_switch(&account).unwrap();
        assert!(is_envelope(&desktop, "access_token"));
        assert_eq!(desktop["expiresAt"], 900);
        for field in ["refresh_token", "refreshExpiresAt", "refreshedAt", "token_type", "domain", "auth_raw"] {
            assert!(desktop.get(field).is_none(), "must not fill {field} from the API generation");
        }
        assert_eq!(desktop["needs_relogin"], true);
        assert_eq!(desktop["session_revoked"], true);
        for field in ["uid", "edition", "api_access_token", "api_refresh_token", "access_token"] {
            let mut invalid = account.clone();
            invalid["desktop_credentials"].as_object_mut().unwrap().remove(field);
            assert!(desktop_credentials_for_switch(&invalid).is_none(), "missing {field}");
        }
        account["access_token"] = json!("oauth-a");
        assert!(desktop_credentials_for_switch(&account).is_none());
        account["access_token"] = json!("api-a");
        account["refresh_token"] = json!("oauth-r");
        assert!(desktop_credentials_for_switch(&account).is_none());
    }

    #[test]
    fn desktop_snapshot_survives_same_pair_collection_and_background_upsert() {
        let root = json!({
            "id":"merge-u", "uid":"merge-u", "edition":"international",
            "access_token":"api-a", "refresh_token":"api-r",
            "desktop_credentials":{
                "uid":"merge-u", "edition":"international", "access_token":{"$wbEncrypted":1},
                "api_access_token":"api-a", "api_refresh_token":"api-r"
            }
        });
        let mut accounts = vec![root.clone()];
        let mut update = root.clone();
        update.as_object_mut().unwrap().remove("desktop_credentials");
        upsert_account_in(&mut accounts, &update);
        assert_eq!(accounts[0]["desktop_credentials"], root["desktop_credentials"]);
        let collected = upsert_collected_account(&mut accounts, update.clone());
        assert_eq!(collected["desktop_credentials"], root["desktop_credentials"]);
        let mut stale_update = update.clone();
        stale_update["desktop_credentials"] = root["desktop_credentials"].clone();
        stale_update["desktop_credentials"]["access_token"] = json!("outdated-desktop-a");
        upsert_account_in(&mut accounts, &stale_update);
        assert_eq!(accounts[0]["desktop_credentials"], root["desktop_credentials"], "background saves cannot roll back a newer snapshot");
        let collected = upsert_collected_account(&mut accounts, stale_update);
        assert_eq!(collected["desktop_credentials"], root["desktop_credentials"]);
        update["access_token"] = json!("oauth-a");
        update["refresh_token"] = json!("oauth-r");
        let authorized = upsert_collected_account(&mut accounts, update);
        assert!(desktop_credentials_for_switch(&authorized).is_none());
    }

    #[test]
    fn background_api_rotation_drops_superseded_desktop_snapshot() {
        let mut accounts = vec![json!({
            "id":"rotate-u", "uid":"rotate-u", "edition":"international",
            "access_token":"api-a1", "refresh_token":"api-r1",
            "desktop_credentials":{
                "uid":"rotate-u", "edition":"international",
                "access_token":{"$wbEncrypted":1, "envelope":"generation-1"},
                "api_access_token":"api-a1", "api_refresh_token":"api-r1"
            }
        })];
        let mut refreshed = accounts[0].clone();
        refreshed["access_token"] = json!("api-a2");
        refreshed["refresh_token"] = json!("api-r2");
        refreshed["expiresAt"] = json!(2000);
        upsert_account_in(&mut accounts, &refreshed);
        assert_eq!(accounts[0]["access_token"], "api-a2");
        assert_eq!(accounts[0]["refresh_token"], "api-r2");
        assert!(
            accounts[0].get("desktop_credentials").is_none(),
            "a snapshot bound to the previous API pair must not survive a background refresh"
        );
    }

    #[test]
    fn bound_incoming_snapshot_is_kept_when_store_has_none() {
        let mut accounts = vec![json!({
            "id":"incoming-u", "uid":"incoming-u", "edition":"international",
            "access_token":"api-a", "refresh_token":"api-r"
        })];
        let mut incoming = accounts[0].clone();
        incoming["desktop_credentials"] = json!({
            "uid":"incoming-u", "edition":"international",
            "access_token":{"$wbEncrypted":1, "envelope":"generation-1"},
            "api_access_token":"api-a", "api_refresh_token":"api-r"
        });
        upsert_account_in(&mut accounts, &incoming);
        assert_eq!(
            accounts[0]["desktop_credentials"],
            incoming["desktop_credentials"],
            "a still-bound snapshot from collection/import must be preserved"
        );
        assert!(desktop_credentials_for_switch(&accounts[0]).is_some());
    }

    #[test]
    fn superseded_incoming_snapshot_is_dropped_when_store_has_none() {
        let mut accounts = vec![json!({
            "id":"superseded-u", "uid":"superseded-u", "edition":"international",
            "access_token":"api-a2", "refresh_token":"api-r2"
        })];
        let mut incoming = accounts[0].clone();
        incoming["desktop_credentials"] = json!({
            "uid":"superseded-u", "edition":"international",
            "access_token":{"$wbEncrypted":1, "envelope":"generation-1"},
            "api_access_token":"api-a1", "api_refresh_token":"api-r1"
        });
        upsert_account_in(&mut accounts, &incoming);
        assert!(
            accounts[0].get("desktop_credentials").is_none(),
            "an unbound snapshot must not be persisted just because it arrived in a background clone"
        );
    }

    #[test]
    fn client_credential_reconciliation_preserves_envelopes_and_edition_identity() {
        let envelope = json!({ "$wbEncrypted": 1, "envelope": "synthetic-client-envelope" });
        let mut accounts = vec![
            json!({
                "id": "domestic-u1", "uid": "u1", "edition": "domestic", "group": "work",
                "access_token": "stale-access", "refresh_token": "stale-refresh",
                "needs_relogin": true, "needs_relogin_reason": "stale credentials",
            }),
            json!({
                "id": "international-u1", "uid": "u1", "edition": "international",
                "access_token": "other-edition-access", "refresh_token": "other-edition-refresh",
            }),
        ];
        let current = json!({
            "uid": "u1", "edition": "domestic",
            "access_token": envelope,
            "refresh_token": { "$wbEncrypted": 1, "envelope": "synthetic-refresh-envelope" },
            "token_type": "Bearer", "domain": "www.codebuddy.cn",
            "expiresAt": 5000, "refreshExpiresAt": 9000, "refreshedAt": 4000,
            "auth_raw": { "auth": {
                "accessToken": { "$wbEncrypted": 1, "envelope": "synthetic-client-envelope" },
                "refreshToken": { "$wbEncrypted": 1, "envelope": "synthetic-refresh-envelope" }
            } },
        });

        let mut snapshot = current;
        snapshot["api_access_token"] = json!("stale-access");
        snapshot["api_refresh_token"] = json!("stale-refresh");
        let mut updated = accounts[0].clone();
        updated["desktop_credentials"] = snapshot.clone();
        let index = replace_client_credentials_in(&mut accounts, &updated).unwrap();
        assert_eq!(index, 0);
        assert_eq!(accounts[0]["id"], "domestic-u1");
        assert_eq!(accounts[0]["group"], "work");
        assert_eq!(accounts[0]["access_token"], "stale-access");
        assert_eq!(accounts[0]["refresh_token"], "stale-refresh");
        assert_eq!(accounts[0]["needs_relogin"], true);
        assert_eq!(accounts[0]["desktop_credentials"], snapshot);
        assert_eq!(accounts[1]["access_token"], "other-edition-access");

        let unknown_identity = json!({
            "uid": "u2", "edition": "international", "access_token": "synthetic-a", "refresh_token": "synthetic-r"
        });
        assert!(replace_client_credentials_in(&mut accounts, &unknown_identity).is_err());
    }

    /// 无 id 的历史记录被采集覆盖时也要收敛出 id（否则每轮刷新都加一条副本）。
    #[test]
    fn collected_account_without_id_gets_one() {
        let mut accounts: Vec<Value> = Vec::new();
        let first = upsert_collected_account(&mut accounts, json!({ "uid": "u9", "nickname": "a" }));
        assert!(get_str(&first, "id").is_some());
        let second = upsert_collected_account(&mut accounts, json!({ "uid": "u9", "nickname": "b" }));
        assert_eq!(accounts.len(), 1, "同身份采集不该新增记录");
        assert_eq!(get_str(&second, "id"), get_str(&first, "id"), "id 应稳定");
    }

    #[test]
    fn get_str_trims_and_filters_empty() {
        assert_eq!(get_str(&json!({"k": "  v  "}), "k"), Some("v".to_string()));
        assert_eq!(get_str(&json!({"k": "  "}), "k"), None);
        assert_eq!(get_str(&json!({"k": 123}), "k"), None);
    }

    fn account(id: &str, uid: Option<&str>, nickname: &str, email: Option<&str>) -> Value {
        json!({
            "id": id,
            "uid": uid,
            "nickname": nickname,
            "email": email,
            "access_token": format!("token-{id}"),
            "createdAt": 1,
        })
    }

    #[test]
    fn same_nickname_with_different_uids_is_retained() {
        let mut accounts = vec![account("old", Some("uid-1"), "同名", Some("同名"))];
        let saved =
            upsert_collected_account(&mut accounts, account("new", Some("uid-2"), "同名", None));

        assert_eq!(accounts.len(), 2);
        assert_eq!(saved["id"], "new");
    }

    #[test]
    fn same_uid_refresh_preserves_local_id_and_removes_duplicates() {
        let mut accounts = vec![
            account("stable", Some("uid-1"), "旧名称", Some("old@example.com")),
            account("duplicate", Some("uid-1"), "重复记录", None),
        ];
        let saved = upsert_collected_account(
            &mut accounts,
            account("generated", Some("uid-1"), "新名称", None),
        );

        assert_eq!(accounts.len(), 1);
        assert_eq!(saved["id"], "stable");
        assert_eq!(saved["nickname"], "新名称");
        assert_eq!(saved["access_token"], "token-generated");
    }

    #[test]
    fn different_uids_with_same_real_email_are_retained() {
        let mut accounts = vec![account(
            "old",
            Some("uid-1"),
            "账号一",
            Some("shared@example.com"),
        )];
        upsert_collected_account(
            &mut accounts,
            account("new", Some("uid-2"), "账号二", Some("shared@example.com")),
        );

        assert_eq!(accounts.len(), 2);
    }

    #[test]
    fn real_email_is_fallback_only_when_collected_uid_is_missing() {
        let mut accounts = vec![account("stable", None, "旧名称", Some("user@example.com"))];
        let saved = upsert_collected_account(
            &mut accounts,
            account("generated", None, "新名称", Some("USER@example.com")),
        );

        assert_eq!(accounts.len(), 1);
        assert_eq!(saved["id"], "stable");
        assert_eq!(saved["nickname"], "新名称");
    }

    #[test]
    fn legacy_synthetic_email_does_not_merge_accounts() {
        let mut accounts = vec![account("old", None, "同名", Some("同名"))];
        upsert_collected_account(&mut accounts, account("new", None, "同名", Some("同名")));

        assert_eq!(accounts.len(), 2);
    }

    #[test]
    fn lookup_prefers_local_ids_and_rejects_ambiguous_legacy_uids() {
        let rows = vec![
            json!({"id":"first", "uid":"target", "edition":"international"}),
            json!({"id":"target", "uid":"shared", "edition":"domestic"}),
            json!({"id":"other", "uid":"shared", "edition":"international"}),
        ];
        assert_eq!(find_account_in(&rows, "target").unwrap()["id"], "target");
        assert!(find_account_in(&rows, "shared").is_none());
        assert_eq!(find_account_in(&rows[..1], "target").unwrap()["id"], "first");
        assert!(find_account_in(&[json!({"uid":""})], "").is_none());
    }

    #[test]
    fn background_saves_preserve_edited_or_cleared_group_and_switch_time() {
        let stale = json!({"id":"a", "uid":"u", "group":"desktop", "lastSwitchedAt":10});
        let mut rows = vec![json!({"id":"a", "uid":"u", "group":"proxy", "lastSwitchedAt":20})];
        upsert_account_in(&mut rows, &stale);
        assert_eq!(rows[0]["group"], "proxy");
        assert_eq!(rows[0]["lastSwitchedAt"], 20);
        rows[0].as_object_mut().unwrap().remove("group");
        upsert_account_in(&mut rows, &stale);
        assert!(rows[0].get("group").is_none());
    }

    #[test]
    fn group_changes_require_a_unique_local_id_and_known_group() {
        let mut rows = vec![json!({"id":"first", "uid":"target"}), json!({"id":"target", "uid":"u"})];
        for group in ["desktop", "proxy", ""] {
            let result = set_group_in(&mut rows, "target", group).unwrap();
            assert_eq!(result, json!({"ok":true, "id":"target", "group":group}));
            assert_eq!(get_str(&rows[1], "group").as_deref(), (!group.is_empty()).then_some(group));
            assert!(rows[0].get("group").is_none());
        }
        assert!(set_group_in(&mut rows, "target", "unknown").is_err());
        assert!(set_group_in(&mut rows, "u", "desktop").is_err());
        rows.push(json!({"id":"target", "uid":"other"}));
        let original = rows.clone();
        assert!(set_group_in(&mut rows, "target", "proxy").is_err());
        assert!(update_account_display_in(&mut rows, "target", &json!({"note":"a"})).is_err());
        let path = std::env::temp_dir().join(format!("wb-duplicate-{}.json", uuid::Uuid::new_v4()));
        save_accounts_to_path(&path, &rows).unwrap();
        assert!(delete_account_from_path(&path, "target").is_err());
        assert_eq!(load_accounts_from_path(&path), original);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn display_read_distinguishes_missing_or_empty_store_from_failure() {
        let root = std::env::temp_dir().join(format!("wb-display-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("accounts.json");
        assert!(account_metas_from_path(&path).unwrap().is_empty());
        assert!(!path.exists());
        assert!(account_metas_from_path(&root).is_err());
        std::fs::write(&path, "[]").unwrap();
        assert!(account_metas_from_path(&path).unwrap().is_empty());
        for invalid in ["[", "{}", "[null]"] {
            std::fs::write(&path, invalid).unwrap();
            assert!(account_metas_from_path(&path).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), invalid);
        }
        std::fs::write(&path, r#"[null,{"id":"demo","access_token":"fixture"}]"#).unwrap();
        let metas = account_metas_from_path(&path).unwrap();
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0]["id"], "demo");
        assert!(metas[0].get("access_token").is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn malformed_non_object_accounts_are_dropped_on_load() {
        let root =
            std::env::temp_dir().join(format!("wb-accounts-shape-{}", uuid::Uuid::new_v4()));
        let path = root.join("accounts.json");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&path, r#"[42, "x", {"id":"ok","uid":"u"}, null]"#).unwrap();
        let loaded = load_accounts_from_path(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0]["id"], "ok");
        std::fs::remove_dir_all(root).unwrap();
    }

    fn assert_update_rejects_store(original: &[u8]) {
        let path = std::env::temp_dir().join(format!("wb-accounts-invalid-{}.json", uuid::Uuid::new_v4()));
        std::fs::write(&path, original).unwrap();
        let mut called = false;
        let result = update_accounts_at_path(&path, |_| {
            called = true;
            Ok(())
        });
        let after = std::fs::read(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(after, original, "更新失败时必须保留账号库原始字节");
        assert!(result.is_err());
        assert!(!called, "不能将不完整的账号库交给更新闭包");
    }

    #[test]
    fn update_rejects_truncated_json() {
        assert_update_rejects_store(br#"[{"id":"recoverable"}"#);
    }

    #[test]
    fn update_rejects_non_array_store() {
        assert_update_rejects_store(br#"{"id":"recoverable"}"#);
    }

    #[test]
    fn update_rejects_invalid_utf8_read_error() {
        assert_update_rejects_store(b"[\xff]");
    }

    #[test]
    fn update_rejects_non_object_rows_without_dropping_them() {
        assert_update_rejects_store(br#"[{"id":"ok"},null,{"id":"also-ok"}]"#);
    }

    #[test]
    fn update_creates_missing_store() {
        let root = std::env::temp_dir().join(format!("wb-accounts-new-{}", uuid::Uuid::new_v4()));
        let path = root.join("accounts.json");
        update_accounts_at_path(&path, |accounts| {
            accounts.push(json!({"id":"first"}));
            Ok(())
        }).unwrap();
        let saved = load_accounts_from_path(&path);
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(saved, vec![json!({"id":"first"})]);
    }

    #[test]
    fn persisted_same_name_accounts_can_be_found_and_deleted_independently() {
        let test_dir = std::env::temp_dir().join(format!(
            "wb-switch-same-name-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let path = test_dir.join("accounts.json");
        let mut accounts = vec![];
        upsert_collected_account(
            &mut accounts,
            account("account-1", Some("uid-1"), "同名用户", None),
        );
        upsert_collected_account(
            &mut accounts,
            account("account-2", Some("uid-2"), "同名用户", None),
        );
        save_accounts_to_path(&path, &accounts).expect("same-name accounts should persist");

        let persisted = load_accounts_from_path(&path);
        assert_eq!(
            find_account_in(&persisted, "account-1").unwrap()["uid"],
            "uid-1"
        );
        assert_eq!(
            find_account_in(&persisted, "account-2").unwrap()["uid"],
            "uid-2"
        );

        delete_account_from_path(&path, "account-1").expect("first account should delete");
        let after_first_delete = load_accounts_from_path(&path);
        assert!(find_account_in(&after_first_delete, "account-1").is_none());
        assert_eq!(
            find_account_in(&after_first_delete, "account-2").unwrap()["uid"],
            "uid-2"
        );

        delete_account_from_path(&path, "account-2").expect("second account should delete");
        assert!(load_accounts_from_path(&path).is_empty());
        std::fs::remove_dir_all(&test_dir).expect("temporary account store should clean up");
    }

    #[test]
    fn collection_transaction_reads_the_token_rotated_by_a_concurrent_refresh() {
        use std::sync::mpsc;
        use std::time::Duration;
        let root = std::env::temp_dir().join(format!("wb-credential-race-{}", uuid::Uuid::new_v4()));
        let path = root.join("accounts.json");
        save_accounts_to_path(&path, &[json!({"id":"a","uid":"u","access_token":"at0","refresh_token":"rt0"})]).unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let refresh_path = path.clone();
        let refresh = std::thread::spawn(move || update_accounts_at_path(&refresh_path, |accounts| {
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            accounts[0]["access_token"] = json!("at1");
            accounts[0]["refresh_token"] = json!("rt1");
            Ok(())
        }).unwrap());
        entered_rx.recv().unwrap();
        let (collect_tx, collect_rx) = mpsc::channel();
        let collect_path = path.clone();
        let collect = std::thread::spawn(move || update_accounts_at_path(&collect_path, |accounts| {
            collect_tx.send(()).unwrap();
            Ok(upsert_collected_account(accounts, json!({"uid":"u","access_token":{"$wbEncrypted":1},"refresh_token":{"$wbEncrypted":1}})))
        }).unwrap());
        let collection_ran_early = collect_rx.recv_timeout(Duration::from_millis(50)).is_ok();
        release_tx.send(()).unwrap();
        refresh.join().unwrap();
        let saved = collect.join().unwrap();
        assert!(!collection_ran_early, "采集必须等正在提交的刷新事务完成");
        assert_eq!(saved["refresh_token"], "rt1");
        assert_eq!(load_accounts_from_path(&path)[0]["access_token"], "at1");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn display_metadata_update_waits_for_refresh_and_preserves_rotated_credentials() {
        use std::sync::mpsc;
        use std::time::Duration;
        let root = std::env::temp_dir().join(format!("wb-display-race-{}", uuid::Uuid::new_v4()));
        let path = root.join("accounts.json");
        save_accounts_to_path(&path, &[json!({
            "id": "account", "uid": "uid", "access_token": "old-access", "refresh_token": "old-refresh",
        })]).unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let refresh_path = path.clone();
        let refresh = std::thread::spawn(move || update_accounts_at_path(&refresh_path, |accounts| {
            accounts[0]["access_token"] = json!("new-access");
            accounts[0]["refresh_token"] = json!("new-refresh");
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        }).unwrap());
        entered_rx.recv().unwrap();
        let (display_tx, display_rx) = mpsc::channel();
        let display_path = path.clone();
        let display = std::thread::spawn(move || {
            let result = update_account_display_at_path(
                &display_path,
                "account",
                &json!({"note": "Work account"}),
            );
            display_tx.send(result).unwrap();
        });
        assert!(display_rx.recv_timeout(Duration::from_millis(50)).is_err());
        release_tx.send(()).unwrap();
        refresh.join().unwrap();
        display.join().unwrap();
        display_rx.recv().unwrap().unwrap();
        let saved = load_accounts_from_path(&path);
        assert_eq!(saved[0]["access_token"], "new-access");
        assert_eq!(saved[0]["refresh_token"], "new-refresh");
        assert_eq!(saved[0]["note"], "Work account");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn retained_rejected_refresh_token_keeps_its_relogin_state() {
        let mut accounts = vec![json!({
            "id":"a","uid":"u","access_token":"old-a","refresh_token":"revoked-r",
            "needs_relogin":true,"needs_relogin_reason":"刷新失败(code=12153)",
            "session_revoked":true,"refresh_failure":"revoked",
        })];
        let saved = upsert_collected_account(&mut accounts, json!({
            "uid":"u","access_token":{"$wbEncrypted":1},"refresh_token":{"$wbEncrypted":1},
        }));
        assert_eq!(saved["refresh_token"], "revoked-r");
        assert_eq!(saved["needs_relogin"], true);
        assert_eq!(saved["needs_relogin_reason"], "刷新失败(code=12153)");
        assert_eq!(account_meta(&saved)["sessionRevoked"], true);
        assert_eq!(saved["refresh_failure"], "revoked");
    }

    #[test]
    fn only_a_different_refresh_token_clears_a_known_refusal_on_collection() {
        for failure in ["revoked", "api_invalid_grant"] {
            let mut accounts = vec![json!({
                "id":"a", "uid":"u", "access_token":"old-a", "refresh_token":"old-r",
                "needs_relogin":failure == "revoked", "session_revoked":failure == "revoked",
                "refresh_failure":failure,
            })];
            let incoming = json!({"uid":"u", "access_token":"a", "refresh_token":"old-r"});
            let same = upsert_collected_account(&mut accounts, incoming.clone());
            assert_eq!(same["refresh_failure"], failure);
            assert_eq!(account_meta(&same)["apiRefreshRejected"], failure == "api_invalid_grant");
            upsert_account_in(&mut accounts, &incoming);
            assert_eq!(accounts[0]["refresh_failure"], failure);

            let new = upsert_collected_account(&mut accounts, json!({
                "uid":"u", "access_token":"new-a", "refresh_token":"new-r",
            }));
            assert!(new.get("refresh_failure").is_none());
            for key in ["sessionRevoked", "needsRelogin", "apiRefreshRejected"] {
                assert_eq!(account_meta(&new)[key], false);
            }
        }
    }

    #[test]
    fn background_refresh_rechecks_identity_and_both_credentials_inside_transaction() {
        let old = json!({"id":"local", "uid":"same", "access_token":"a", "refresh_token":"r"});
        for change in [
            json!({"id":"replacement"}), json!({"uid":"other"}), json!({"edition":"international"}),
            json!({"access_token":"new"}), json!({"refresh_token":"new"}),
            json!({"session_revoked":true}), json!({"refresh_failure":API_INVALID_GRANT}),
        ] {
            let mut current = old.clone();
            current.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            assert!(current_account_mut(&mut [current], &old).is_err());
        }
        assert!(current_account_mut(&mut [], &old).is_err());
        assert!(current_account_mut(&mut [old.clone(), old.clone()], &old).is_err());
    }

    #[test]
    fn refresh_updates_only_auth_fields_and_invalidates_a_superseded_snapshot() {
        let old = json!({"id":"local", "uid":"u", "access_token":"a", "refresh_token":"r"});
        let mut current = old.clone();
        current["note"] = json!("edited");
        current["enterpriseId"] = json!("company");
        current["desktop_credentials"] = json!({
            "uid":"u", "edition":"domestic", "access_token":"desktop",
            "api_access_token":"a", "api_refresh_token":"r",
        });
        let mut rows = vec![current];
        let mut next = old.clone();
        next["refresh_failure"] = json!(API_INVALID_GRANT);
        let row = current_account_mut(&mut rows, &old).unwrap();
        apply_refresh(row, &next);
        assert!(desktop_credentials_for_switch(row).is_some());
        assert!(refresh_blocked(row));
        next["access_token"] = json!("rotated");
        next.as_object_mut().unwrap().remove("refresh_failure");
        apply_refresh(row, &next);
        assert!(row.get("desktop_credentials").is_none());
        assert_eq!(row["note"], "edited");
        assert_eq!(row["enterpriseId"], "company");
    }

    #[test]
    fn stale_background_refusal_cannot_replace_new_authorization() {
        let updated = json!({
            "id":"local", "uid":"u", "access_token":"new-a", "refresh_token":"new-r",
        });
        let rejected = json!({
            "id":"local", "uid":"u", "access_token":"old-a", "refresh_token":"old-r",
            "refresh_failure":"api_invalid_grant",
        });
        let mut rows = vec![updated.clone()];
        upsert_account_in(&mut rows, &rejected);
        assert_eq!(rows[0], updated);
        let mut rows = vec![rejected.clone()];
        upsert_account_in(&mut rows, &updated);
        assert_eq!(rows[0], rejected);
    }

    #[test]
    fn recollection_does_not_lose_refusal_on_an_opaque_or_duplicate_record() {
        for token in [json!({"$wbEncrypted":1,"envelope":"test"}), json!("rt")] {
            let mut rows = vec![
                json!({"id":"a", "uid":"u", "refresh_token":token, "session_revoked":true}),
                json!({"id":"b", "uid":"u", "refresh_token":token, "refreshedAt":42}),
            ];
            let saved = upsert_collected_account(&mut rows, json!({"uid":"u", "refresh_token":token}));
            assert_eq!(rows.len(), 1);
            assert_eq!(saved["session_revoked"], true);
            assert!(refresh_blocked(&rows[0]));
        }
    }

    #[test]
    fn known_revocation_survives_a_weaker_verdict_and_uidless_background_save() {
        for uid in [json!("u"), Value::Null] {
            let mut rows = vec![json!({
                "id":"local", "uid":uid, "refresh_token":"same-r", "session_revoked":true,
                "needs_relogin":true, "needs_relogin_reason":"revoked", "refresh_failure":"revoked",
            })];
            for failure in [json!("api_invalid_grant"), Value::Null] {
                let stale = json!({
                    "id":"local", "uid":uid, "refresh_token":"same-r", "refresh_failure":failure,
                });
                upsert_account_in(&mut rows, &stale);
                assert_eq!(rows[0]["session_revoked"], true);
                assert_eq!(rows[0]["refresh_failure"], "revoked");
            }
        }
    }

    #[test]
    fn background_upserts_keep_plaintext_and_separate_client_editions() {
        let mut accounts = vec![
            json!({"id":"shared-local-id","uid":"shared-uid","access_token":"cn-a","refresh_token":"cn-r"}),
            json!({"id":"ai-id","uid":"shared-uid","edition":"international","access_token":"ai-a","refresh_token":"ai-r","expiresAt":100}),
        ];
        upsert_account_in(&mut accounts, &json!({
            "id":"shared-local-id", "uid":"shared-uid", "edition":"international",
            "access_token":{"$wbEncrypted":1}, "refresh_token":{"$wbEncrypted":1}, "expiresAt":999,
        }));
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0]["access_token"], "cn-a");
        assert_eq!(accounts[1]["id"], "ai-id");
        assert_eq!(accounts[1]["access_token"], "ai-a");
        assert_eq!(accounts[1]["refresh_token"], "ai-r");
        assert_eq!(accounts[1]["expiresAt"], 100);
    }

    #[test]
    fn encrypted_recollection_keeps_library_plaintext_and_its_expirations() {
        let envelope = json!({"$wbEncrypted":1,"envelope":"opaque-test-value"});
        let mut accounts = vec![json!({
            "id":"local-a", "uid":"user-a", "edition":"international",
            "email":"saved@example.com", "nickname":"Saved name", "group":"proxy",
            "access_token":"saved-access", "refresh_token":"saved-refresh",
            "expiresAt":100, "refreshExpiresAt":200, "refreshedAt":50,
            "lastSwitchedAt":40, "createdAt":10, "credentials_encrypted":false,
        })];
        let incoming = json!({
            "id":"new-local-id", "uid":"user-a", "edition":"international",
            "email":null, "nickname":envelope, "group":"desktop",
            "access_token":envelope, "refresh_token":envelope,
            "expiresAt":900, "refreshExpiresAt":999, "refreshedAt":800,
            "credentials_encrypted":true, "createdAt":800,
        });
        let saved = upsert_collected_account(&mut accounts, incoming.clone());
        assert_eq!(saved["id"], "local-a");
        assert_eq!(saved["access_token"], "saved-access");
        assert_eq!(saved["refresh_token"], "saved-refresh");
        assert_eq!(saved["expiresAt"], 100);
        assert_eq!(saved["refreshExpiresAt"], 200);
        assert_eq!(saved["refreshedAt"], 50);
        assert_eq!(saved["email"], "saved@example.com");
        assert_eq!(saved["nickname"], "Saved name");
        assert_eq!(saved["group"], "proxy");
        assert_eq!(saved["lastSwitchedAt"], 40);
        assert_eq!(saved["credentials_encrypted"], false);
        upsert_collected_account(&mut accounts, incoming);
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0]["refresh_token"], "saved-refresh");
    }

    #[test]
    fn fresh_oauth_plaintext_replaces_client_envelope_for_the_same_identity() {
        let envelope = json!({"$wbEncrypted":1,"envelope":"opaque-test-value"});
        let mut accounts = vec![json!({
            "id":"saved-id", "uid":"u", "access_token":envelope, "refresh_token":envelope,
            "credentials_encrypted":true,
        })];

        let saved = upsert_collected_account(&mut accounts, json!({
            "uid":"u", "access_token":"oauth-access", "refresh_token":"oauth-refresh",
            "expiresAt":123, "refreshExpiresAt":456,
        }));

        assert_eq!(saved["id"], "saved-id");
        assert_eq!(saved["access_token"], "oauth-access");
        assert_eq!(saved["refresh_token"], "oauth-refresh");
        assert_eq!(saved["credentials_encrypted"], false);
        assert_eq!(account_meta(&saved)["credentialsEncrypted"], false);
    }

    #[test]
    fn encrypted_duplicate_cannot_hide_a_plaintext_copy_of_the_same_identity() {
        let envelope = json!({"$wbEncrypted":1,"envelope":"opaque-test-value"});
        let mut accounts = vec![
            json!({"id":"first","uid":"u","access_token":envelope,"refresh_token":envelope}),
            json!({"id":"second","uid":"u","access_token":"plain-a","refresh_token":"plain-r","expiresAt":123}),
        ];
        let saved = upsert_collected_account(&mut accounts, json!({"uid":"u","access_token":envelope,"refresh_token":envelope,"credentials_encrypted":true}));
        assert_eq!(accounts.len(), 1);
        assert_eq!(saved["id"], "first");
        assert_eq!(saved["access_token"], "plain-a");
        assert_eq!(saved["refresh_token"], "plain-r");
        assert_eq!(saved["expiresAt"], 123);
        assert_eq!(saved["credentials_encrypted"], false);
    }

    #[test]
    fn encrypted_recollection_never_borrows_from_another_uid_or_edition() {
        let envelope = json!({"$wbEncrypted":1,"envelope":"opaque-test-value"});
        let mut accounts = vec![json!({"id":"cn","uid":"u","access_token":"cn-a","refresh_token":"cn-r","email":"same@example.com"})];
        for incoming in [
            json!({"uid":"u","edition":"international","access_token":envelope,"refresh_token":envelope,"credentials_encrypted":true}),
            json!({"uid":"other","email":"same@example.com","access_token":envelope,"refresh_token":envelope,"credentials_encrypted":true}),
        ] {
            let saved = upsert_collected_account(&mut accounts, incoming);
            assert!(is_envelope(&saved, "access_token"));
            assert!(is_envelope(&saved, "refresh_token"));
            assert_eq!(saved["credentials_encrypted"], true);
        }
        assert_eq!(accounts.len(), 3);
        assert_eq!(accounts[0]["refresh_token"], "cn-r");
    }

    #[test]
    fn fresh_plaintext_replaces_encrypted_credentials_and_clears_the_stale_badge() {
        let envelope = json!({"$wbEncrypted":1,"envelope":"opaque-test-value"});
        let mut accounts = vec![json!({"id":"a","uid":"u","access_token":envelope,"refresh_token":envelope,"credentials_encrypted":true})];
        let saved = upsert_collected_account(&mut accounts, json!({"uid":"u","access_token":"new-a","refresh_token":"new-r","expiresAt":777}));
        assert_eq!(saved["access_token"], "new-a");
        assert_eq!(saved["refresh_token"], "new-r");
        assert_eq!(saved["expiresAt"], 777);
        assert_eq!(account_meta(&saved)["credentialsEncrypted"], false);
    }

    #[test]
    fn mark_switched_records_timestamp_for_matching_id() {
        let mut accounts = vec![
            json!({"id": "a1", "uid": "u1", "nickname": "一号"}),
            json!({"id": "a2", "uid": "u2", "nickname": "二号"}),
        ];

        assert!(mark_switched_in(&mut accounts, "a2", 1_700_000_000_000));

        assert_eq!(accounts[1]["lastSwitchedAt"], json!(1_700_000_000_000i64));
        assert!(
            accounts[0].get("lastSwitchedAt").is_none(),
            "只应更新命中的那一条，不得波及别的账号"
        );
    }

    #[test]
    fn mark_switched_ignores_unknown_id() {
        let mut accounts = vec![json!({"id": "a1", "uid": "u1"})];

        assert!(!mark_switched_in(&mut accounts, "not-there", 1));
        assert!(accounts[0].get("lastSwitchedAt").is_none());
    }

    /// 卡片悬浮提示直接渲染这个字段：必须是数字或 null。
    /// 缺字段时不能漏成对象（那种值到前端就是 React #31 白屏）。
    #[test]
    fn account_meta_exposes_last_switched_at() {
        let meta = account_meta(&json!({
            "id": "a1",
            "uid": "u1",
            "lastSwitchedAt": 1_700_000_000_000i64
        }));
        assert_eq!(meta["lastSwitchedAt"], json!(1_700_000_000_000i64));

        let empty = account_meta(&json!({"id": "a2", "uid": "u2"}));
        assert!(empty["lastSwitchedAt"].is_null());
    }
    // -----------------------------------------------------------------------
    // 本地展示字段：备注 / 自填手机号 / 显示字段选择
    // -----------------------------------------------------------------------

    /// displayField = note / phone 时优先取对应字段，取不到回退原兜底链。
    #[test]
    fn display_name_ignores_legacy_display_field() {
        let mut acc = account("a-1", Some("uid-1"), "小明", None);
        acc["note"] = json!("工作号");
        acc["profile_raw"] = json!({"phoneNumber": "13800138000"});
        let expected = "工作号 138****8000";
        assert_eq!(account_display_name(&acc), expected);

        // 旧版 displayField 残留任意值都不影响展示（固定「备注 + 手机号」）。
        for field in ["note", "phone", "nickname", "email"] {
            acc["displayField"] = json!(field);
            assert_eq!(account_display_name(&acc), expected, "displayField={field} 不应改变展示");
        }

        acc["note"] = Value::Null;
        assert_eq!(account_display_name(&acc), "小明 138****8000", "备注为空应回退昵称");
        acc["profile_raw"] = Value::Null;
        assert_eq!(account_display_name(&acc), "小明", "无手机号只显示昵称");
    }

    /// 备注/手机号同时存在时，所有展示名统一为「名称 + 手机号」。
    #[test]
    fn display_name_appends_phone_to_note() {
        let mut acc = account("a-1", Some("uid-1"), "小明", None);
        acc["note"] = json!("春龙");
        acc["phoneNote"] = json!("18127085326");
        assert_eq!(account_display_name(&acc), "春龙 181****5326");

        // 旧 displayField=phone 残留不影响：仍固定「备注 + 脱敏手机号」。
        acc["displayField"] = json!("phone");
        assert_eq!(account_display_name(&acc), "春龙 181****5326");

        // 没有自填号时用官方脱敏号兜底。
        acc["phoneNote"] = Value::Null;
        acc["profile_raw"] = json!({"phoneNumber": "181****5326"});
        assert_eq!(account_display_name(&acc), "春龙 181****5326");
    }

    /// 7–10 位号码也必须遮住中间：沿用「前 3 后 4」时遮罩为空，会把号码原样展示出去。
    #[test]
    fn display_name_masks_short_phone_numbers() {
        let mut acc = account("a-short", Some("uid-short"), "小明", None);
        acc["note"] = json!("Short");
        for (phone, expected) in [
            ("1234567", "Short 12***67"),
            ("12345678", "Short 12****78"),
            ("1234567890", "Short 12******90"),
            ("12345", "Short 12345"),
        ] {
            acc["phoneNote"] = json!(phone);
            assert_eq!(account_display_name(&acc), expected, "phone={phone}");
        }
    }

    /// account_meta 下发手机号（实时读 profile_raw）、备注与显示字段。
    #[test]
    fn account_meta_exposes_phone_note_and_display_field() {
        let mut acc = account("a-1", Some("uid-1"), "小明", None);
        acc["profile_raw"] = json!({"phoneNumber": "13800138000"});
        acc["note"] = json!("工作号");
        acc["displayField"] = json!("phone");
        let meta = account_meta(&acc);
        assert_eq!(meta["phoneNumber"], "13800138000");
        assert_eq!(meta["note"], "工作号");
        assert_eq!(meta["displayField"], "phone");

        // profile_raw 缺失或异常形态：手机号折叠为 null，不泄露对象。
        let bare = account("a-2", Some("uid-2"), "小红", None);
        let meta = account_meta(&bare);
        assert!(meta["phoneNumber"].is_null());
        assert!(meta["note"].is_null());
        assert!(meta["displayField"].is_null());
    }

    /// 更新接口：设置 / 清空备注、切换显示字段、只更新传入项。
    #[test]
    fn update_account_display_sets_note_and_field() {
        let mut accounts = vec![account("a-1", Some("uid-1"), "小明", None)];

        let updated = update_account_display_in(
            &mut accounts,
            "a-1",
            &json!({"note": "  工作号  ", "displayField": "note"}),
        )
        .expect("valid patch should apply");
        assert_eq!(updated["note"], "工作号", "备注应 trim");
        assert_eq!(updated["displayField"], "note");

        // 只改显示字段：备注保持。
        update_account_display_in(&mut accounts, "a-1", &json!({"displayField": "nickname"}))
            .expect("field-only patch should apply");
        assert_eq!(accounts[0]["note"], "工作号");
        assert_eq!(accounts[0]["displayField"], "nickname");

        // 显式 null 与纯空白都等价于清空。
        update_account_display_in(&mut accounts, "a-1", &json!({"note": null}))
            .expect("null note should clear");
        assert!(accounts[0]["note"].is_null());
        update_account_display_in(&mut accounts, "a-1", &json!({"note": "   "}))
            .expect("blank note should clear");
        assert!(accounts[0]["note"].is_null());
    }

    /// 自填手机号：trim、清空、下发 meta，并作为 phone 显示字段的优先值。
    #[test]
    fn update_account_display_phone_note() {
        let mut accounts = vec![account("a-1", Some("uid-1"), "小明", None)];

        let updated = update_account_display_in(
            &mut accounts,
            "a-1",
            &json!({"phoneNote": " 138 0013 8000 ", "displayField": "phone"}),
        )
        .expect("valid phone note should apply");
        assert_eq!(updated["phoneNote"], "138 0013 8000");
        assert_eq!(account_meta(&updated)["phoneNote"], "138 0013 8000");
        // 固定「名称 + 手机号」：无备注时名称回退昵称，不再因 displayField=phone 只显示号码。
        assert_eq!(account_display_name(&updated), "小明 138 **** 8000");

        update_account_display_in(&mut accounts, "a-1", &json!({"phoneNote": null}))
            .expect("null phone note should clear");
        assert!(accounts[0]["phoneNote"].is_null());
        assert!(account_meta(&accounts[0])["phoneNote"].is_null());

        let long = "1".repeat(PHONE_NOTE_MAX_CHARS + 1);
        assert!(
            update_account_display_in(&mut accounts, "a-1", &json!({"phoneNote": long})).is_err(),
            "超长手机号应拒绝"
        );
    }

    /// 更新接口的校验：非法字段 / 未知 id / 超长备注都不写入。
    #[test]
    fn update_account_display_rejects_invalid_patch() {
        let mut accounts = vec![account("a-1", Some("uid-1"), "小明", None)];

        assert!(
            update_account_display_in(&mut accounts, "a-1", &json!({"displayField": "email"}))
                .is_err(),
            "非白名单显示字段应拒绝"
        );
        assert!(
            update_account_display_in(&mut accounts, "a-1", &json!({"note": 42})).is_err(),
            "非字符串备注应拒绝"
        );
        assert!(
            update_account_display_in(&mut accounts, "missing", &json!({"note": "x"})).is_err(),
            "未知账号应报错"
        );
        let long = "字".repeat(NOTE_MAX_CHARS + 1);
        assert!(
            update_account_display_in(&mut accounts, "a-1", &json!({"note": long})).is_err(),
            "超长备注应拒绝"
        );
        // 任一失败都不应留下部分更新。
        assert!(accounts[0].get("note").is_none());
        assert!(accounts[0].get("displayField").is_none());
    }

    /// 采集合并（扫码重登）保留本地备注与显示选择。
    #[test]
    fn collected_upsert_preserves_local_display_fields() {
        let mut existing = account("a-1", Some("uid-1"), "小明", None);
        existing["note"] = json!("工作号");
        existing["displayField"] = json!("note");
        let mut accounts = vec![existing];

        let collected = account("a-1", Some("uid-1"), "小明（官方更新）", None);
        let saved = upsert_collected_account(&mut accounts, collected);
        assert_eq!(saved["note"], "工作号");
        assert_eq!(saved["displayField"], "note");
        assert_eq!(saved["nickname"], "小明（官方更新）");
    }

    /// token 刷新路径（upsert_account_in）保留本地展示字段。
    #[test]
    fn refresh_upsert_preserves_local_display_fields() {
        let mut existing = account("a-1", Some("uid-1"), "小明", None);
        existing["note"] = json!("工作号");
        existing["displayField"] = json!("phone");
        let mut accounts = vec![existing];

        let refreshed = account("a-1", Some("uid-1"), "小明", None);
        upsert_account_in(&mut accounts, &refreshed);
        assert_eq!(accounts[0]["note"], "工作号");
        assert_eq!(accounts[0]["displayField"], "phone");

        // 后台刷新用的是旧副本：它带的旧备注不能覆盖用户刚改的新备注。
        let mut stale = account("a-1", Some("uid-1"), "小明", None);
        stale["note"] = json!("旧备注");
        upsert_account_in(&mut accounts, &stale);
        assert_eq!(accounts[0]["note"], "工作号");
    }

}

/// 删除账号（按 id）。
pub fn delete_account(account_id: &str) -> Result<(), String> {
    delete_account_from_path(&accounts_file(), account_id)
}

/// 记录账号「上次被设为当前账号」的时间（毫秒时间戳）。
///
/// 只在切换流程里调用。返回 `Ok(false)` 表示账号库里没有这个 id（此时不写盘）。
///
/// ⚠️ 调用方**不应**把这里的失败当成切换失败向上传播：认证文件才是决定登录身份的
/// 东西，时间戳只是展示用的附属信息，写不进去顶多悬浮提示显示「暂无记录」。
pub fn mark_switched(account_id: &str, at: i64) -> std::io::Result<bool> {
    update_accounts(|accounts| Ok(mark_switched_in(accounts, account_id, at)))
        .map_err(std::io::Error::other)
}

/// 内存实现，便于单测。命中返回 true 并写入时间戳，未命中返回 false。
pub(crate) fn mark_switched_in(accounts: &mut [Value], account_id: &str, at: i64) -> bool {
    match accounts
        .iter_mut()
        .find(|a| get_str(a, "id").as_deref() == Some(account_id))
    {
        Some(acc) => {
            acc["lastSwitchedAt"] = json!(at);
            true
        }
        None => false,
    }
}

/// 更新账号本地展示字段（备注 / 自填手机号 / 显示选择），落盘并返回 account_meta。
pub fn update_account_display(account_id: &str, patch: &Value) -> Result<Value, String> {
    update_account_display_at_path(&accounts_file(), account_id, patch)
}

fn update_account_display_at_path(
    path: &Path,
    account_id: &str,
    patch: &Value,
) -> Result<Value, String> {
    update_accounts_at_path(path, |accounts| {
        let updated = update_account_display_in(accounts, account_id, patch)?;
        Ok(account_meta(&updated))
    })
}

/// 更新账号展示字段的内存实现（不落盘，便于单测）。
/// 校验失败时不修改任何记录；成功时返回更新后的完整记录。
pub fn update_account_display_in(
    accounts: &mut [Value],
    account_id: &str,
    patch: &Value,
) -> Result<Value, String> {
    let index = local_account_index(accounts, account_id)?;
    if !patch.is_object() {
        return Err("账号展示字段格式无效".to_string());
    }

    let note_update = match patch.get("note") {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Some(Value::Null)
            } else if trimmed.chars().count() > NOTE_MAX_CHARS {
                return Err(format!("备注不能超过 {NOTE_MAX_CHARS} 个字符"));
            } else {
                Some(Value::String(trimmed.to_string()))
            }
        }
        Some(_) => return Err("备注格式无效".to_string()),
    };
    let phone_note_update = match patch.get("phoneNote") {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Some(Value::Null)
            } else if trimmed.chars().count() > PHONE_NOTE_MAX_CHARS {
                return Err(format!("手机号不能超过 {PHONE_NOTE_MAX_CHARS} 个字符"));
            } else {
                Some(Value::String(trimmed.to_string()))
            }
        }
        Some(_) => return Err("手机号格式无效".to_string()),
    };
    let field_update = match patch.get("displayField") {
        None => None,
        Some(value) => {
            let field = value.as_str().unwrap_or("");
            if !matches!(field, "nickname" | "phone" | "note") {
                return Err("显示字段无效".to_string());
            }
            Some(Value::String(field.to_string()))
        }
    };

    let obj = accounts[index]
        .as_object_mut()
        .ok_or_else(|| "账号记录损坏".to_string())?;
    if let Some(note) = note_update {
        obj.insert("note".to_string(), note);
    }
    if let Some(phone_note) = phone_note_update {
        obj.insert("phoneNote".to_string(), phone_note);
    }
    if let Some(field) = field_update {
        obj.insert("displayField".to_string(), field);
    }

    Ok(accounts[index].clone())
}

/// 导入本机当前账号（从认证文件读取）。
pub fn import_local() -> Result<Value, String> {
    import_local_for(crate::modules::edition::Edition::Domestic)
}

/// 从指定版本客户端的认证文件导入当前账号。
pub fn import_local_for(edition: crate::modules::edition::Edition) -> Result<Value, String> {
    let acc = crate::modules::auth_file::import_from_auth_file_for_import(edition)?;
    let saved = save_collected_account(acc).map_err(|e| e.to_string())?;
    Ok(account_meta(&saved))
}

// 手动添加账号（token 方式）已随 UI 入口「手动添加」一并下线；
// `identity_email` 中的 "手动添加" 占位过滤保留，用于兼容历史手动添加的旧账号。
