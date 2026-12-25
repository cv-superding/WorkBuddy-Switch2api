//! 账号导出/导入：解析导入文件、按 uid 去重合并、计数。
//!
//! 纯逻辑（`parse_accounts_json` / `merge_import_records` / `select_export_records`）
//! 不依赖文件系统，便于无 UI 环境单测；`export_accounts` / `import_accounts`
//! 负责读写账号库（`~/.wb-switch/accounts.json`）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::modules::account;

/// 导入结果计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImportResult {
    /// 成功合入账号库的数量（含覆盖与新增）。
    pub imported: usize,
    /// 未导入的数量（缺 access_token / 索引越界）。
    pub skipped: usize,
    /// 其中覆盖了同 uid 本地账号的数量。
    pub overwritten: usize,
    /// 其中凭据是加密信封的数量（这类账号只能用于切换，刷新/签到/积分需要明文 token）。
    pub encrypted: usize,
}

/// 解析导出/导入文件文本：必须是 JSON 数组，且每项为 JSON 对象。
///
/// 失败时返回带位置的明确错误文案（非法 JSON / 非数组 / 元素不是对象）。
pub fn parse_accounts_json(text: &str) -> Result<Vec<Value>, String> {
    if text.trim().is_empty() {
        return Err("文件内容为空".to_string());
    }
    let parsed: Value =
        serde_json::from_str(text).map_err(|e| format!("文件不是合法的 JSON：{e}"))?;
    let array = parsed
        .as_array()
        .ok_or_else(|| "文件内容应为 JSON 数组（账号列表）".to_string())?;
    for (index, item) in array.iter().enumerate() {
        if !item.is_object() {
            return Err(format!("文件第 {} 项不是合法的账号对象", index + 1));
        }
    }
    Ok(array.clone())
}

/// 生成导入文件的脱敏预览（含文件内索引，不含 token）。
///
/// `encrypted=true` 表示该记录的凭据是加密信封：可以导入（切换账号只需要原样写回），
/// 但刷新 token / 签到 / 积分查询这些需要明文的操作不可用。
pub fn preview_accounts(text: &str) -> Result<Value, String> {
    let array = parse_accounts_json(text)?;
    let items: Vec<Value> = array
        .iter()
        .enumerate()
        .map(|(index, item)| {
            json!({
                // 展示字段一律折叠成字符串或 null：对象漏到前端会被当 React 子节点
                // 渲染（React #31 白屏，issue #100）。
                "index": index,
                "uid": account::display_value(item, "uid"),
                "nickname": account::display_value(item, "nickname"),
                "email": account::display_value(item, "email"),
                "hasToken": account::secret_value(item, "access_token").is_some(),
                // 加密信封凭据：可导入，但只能用于切换账号。
                "encrypted": account::is_envelope(item, "access_token"),
            })
        })
        .collect();
    Ok(json!({ "accounts": items, "total": array.len() }))
}

/// 单条导入记录的合并动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MergeOutcome {
    /// 追加为新账号，附带合并后是否仅有密文。
    Appended(bool),
    /// 覆盖同 UID、同版本账号，附带合并后是否仅有密文。
    Overwritten(bool),
    /// 缺少可导入凭据（缺失 / 空串 / 普通对象），跳过。
    Skipped,
}

// 没有本地 id 可沿用时，只接受未被占用的备份 id，避免按 id 操作串号。
fn ensure_unclaimed_import_id(accounts: &[Value], item: &mut Value) {
    let id = account::ensure_account_id(item);
    if accounts.iter().any(|a| account::get_str(a, "id").as_deref() == Some(id.as_str())) {
        item["id"] = json!(uuid::Uuid::new_v4().to_string());
    }
}

/// 纯函数：把一条导入记录合并进账号列表。
///
/// 按 UID 与版本去重；同身份的密文不能覆盖已有明文，无法匹配则追加。
/// 缺少 access_token 的记录跳过，不进入账号库。
fn merge_import_record(accounts: &mut Vec<Value>, item: &Value) -> MergeOutcome {
    // 桌面快照只属于导出方那台机器：导入方不能继承，否则切号会写回异机/过期的密文快照。
    // 本机同代次已有的快照在下面的覆盖分支里单独保留。
    let item = {
        let mut item = item.clone();
        if let Some(object) = item.as_object_mut() {
            object.remove("desktop_credentials");
        }
        item
    };
    // 凭据判定与采集同口径：非空明文串、或 `$wbEncrypted` 加密信封都放行；
    // 缺失 / 空串 / 普通对象跳过（加密凭据能切换账号，但刷不了 token）。
    if account::secret_value(&item, "access_token").is_none() {
        return MergeOutcome::Skipped;
    }
    if let Some(uid) = account::get_str(&item, "uid").as_deref() {
        if let Some(index) = accounts
            .iter()
            .position(|a| account::get_str(a, "uid").as_deref() == Some(uid)
                && crate::modules::edition::edition_of(a) == crate::modules::edition::edition_of(&item))
        {
            let existing = &accounts[index];
            let mut replaced = item.clone();
            account::retain_plaintext_credentials(&mut replaced, existing);
            // 相同 API 代次不能被旧备份抹掉本机已观察到的桌面轮换记录。
            if ["access_token", "refresh_token"].iter().all(|key| {
                account::secret_value(&replaced, key) == account::secret_value(existing, key)
            }) {
                if let Some(snapshot) = existing.get("desktop_credentials") {
                    replaced["desktop_credentials"] = snapshot.clone();
                }
            }
            // 本地展示字段始终以现有记录为准，不接受备份中的旧值覆盖。
            if let Some(obj) = replaced.as_object_mut() {
                for key in ["phoneNote", "note", "displayField"] {
                    match existing.get(key) {
                        Some(value) => {
                            obj.insert(key.to_string(), value.clone());
                        }
                        None => {
                            obj.remove(key);
                        }
                    }
                }
            }
            // 删除、列表和导出选择都引用本地 id，不能随备份改变。
            if account::get_str(existing, "id").is_some() {
                replaced["id"] = existing["id"].clone();
            } else {
                ensure_unclaimed_import_id(accounts, &mut replaced);
            }
            account::sync_credentials_encrypted(&mut replaced);
            let encrypted = replaced["credentials_encrypted"] == true;
            accounts[index] = replaced;
            return MergeOutcome::Overwritten(encrypted);
        }
    }
    // 追加分支也必须带 id：否则下一次刷新回写会再追加一条（issue #111）。
    let mut appended = item.clone();
    ensure_unclaimed_import_id(accounts, &mut appended);
    account::sync_credentials_encrypted(&mut appended);
    let encrypted = appended["credentials_encrypted"] == true;
    accounts.push(appended);
    MergeOutcome::Appended(encrypted)
}

/// 纯函数：解析文件文本并按选中索引把记录合并进账号列表，返回计数。
///
/// 不做文件读写，便于单测。按首次选择顺序处理，每个索引只计一次，越界视为跳过。
pub fn merge_import_records(
    accounts: &mut Vec<Value>,
    text: &str,
    indexes: &[usize],
) -> Result<ImportResult, String> {
    let array = parse_accounts_json(text)?;
    let mut result = ImportResult::default();
    let mut seen = HashSet::new();
    for &index in indexes {
        if !seen.insert(index) {
            continue;
        }
        match array.get(index) {
            None => result.skipped += 1,
            Some(item) => {
                match merge_import_record(accounts, item) {
                    MergeOutcome::Appended(encrypted) => {
                        result.imported += 1;
                        result.encrypted += usize::from(encrypted);
                    }
                    MergeOutcome::Overwritten(encrypted) => {
                        result.imported += 1;
                        result.overwritten += 1;
                        result.encrypted += usize::from(encrypted);
                    }
                    MergeOutcome::Skipped => result.skipped += 1,
                }
            }
        }
    }
    Ok(result)
}

/// 导入：读账号库 → 合并 → 写回，返回计数。
pub fn import_accounts(text: &str, indexes: &[usize]) -> Result<ImportResult, String> {
    account::update_accounts(|accounts| merge_import_records(accounts, text, indexes))
        .map_err(|e| format!("保存账号库失败：{e}"))
}

/// 纯函数：从账号列表中挑出 id 命中的完整记录（含 token）。
pub fn select_export_records(accounts: &[Value], ids: &[String]) -> Result<Vec<Value>, String> {
    let ids: Vec<&str> = ids
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if ids.is_empty() {
        return Err("请先选择要导出的账号".to_string());
    }
    let mut exported: Vec<Value> = Vec::new();
    for id in ids {
        if let Some(acc) = accounts
            .iter()
            .find(|a| a.get("id").and_then(|v| v.as_str()) == Some(id))
        {
            let mut acc = acc.clone();
            // 桌面快照是本机状态：只对当前机器上的客户端有意义，不能跟着备份走。
            if let Some(object) = acc.as_object_mut() {
                object.remove("desktop_credentials");
            }
            exported.push(acc);
        }
    }
    if exported.is_empty() {
        return Err("未找到要导出的账号".to_string());
    }
    Ok(exported)
}

/// 导出：按账号 id 列表返回完整记录（含 token）。
pub fn export_accounts(ids: &[String]) -> Result<Vec<Value>, String> {
    select_export_records(&account::load_accounts(), ids)
}

/// 导出文件名白名单：只允许 `wb-switch-accounts-YYYY-MM-DD.json` 这类由前端生成的文件名。
fn validate_export_file_name(file_name: &str) -> Result<(), String> {
    let name = file_name.trim();
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || !name.ends_with(".json")
    {
        return Err("导出文件名不合法".to_string());
    }
    Ok(())
}

/// 校验导出目标路径：必须是绝对路径且以 `.json` 结尾（保存对话框产物）。
fn validate_export_path(path: &str) -> Result<(), String> {
    let p = Path::new(path.trim());
    if !p.is_absolute() {
        return Err("导出路径必须是绝对路径".to_string());
    }
    if !p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("json"))
        .unwrap_or(false)
    {
        return Err("导出文件名必须以 .json 结尾".to_string());
    }
    Ok(())
}

/// 纯函数：把记录数组写入指定目录下的 JSON 文件，返回完整路径。
pub fn write_records_to_file(
    dir: &Path,
    records: &[Value],
    file_name: &str,
) -> Result<String, String> {
    validate_export_file_name(file_name)?;
    let content = serde_json::to_string_pretty(records).map_err(|e| e.to_string())?;
    let path = dir.join(file_name);
    crate::modules::config::atomic_write(&path, &content)
        .map_err(|e| format!("写入导出文件失败：{e}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 导出：按账号 id 列表把完整记录写入用户选择的路径（保存对话框产物），返回该路径。
pub fn export_accounts_to_path(ids: &[String], path: &str) -> Result<String, String> {
    validate_export_path(path)?;
    let records = select_export_records(&account::load_accounts(), ids)?;
    let path_buf = PathBuf::from(path.trim());
    let content = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
    crate::modules::config::atomic_write(&path_buf, &content)
        .map_err(|e| format!("写入导出文件失败：{e}"))?;
    Ok(path_buf.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(
        id: &str,
        uid: Option<&str>,
        nickname: &str,
        email: Option<&str>,
        token: bool,
    ) -> Value {
        json!({
            "id": id,
            "uid": uid,
            "nickname": nickname,
            "email": email,
            "access_token": if token { format!("token-{id}") } else { String::new() },
            "createdAt": 1,
        })
    }

    #[test]
    fn parse_rejects_empty_invalid_and_non_array() {
        assert!(parse_accounts_json("").is_err());
        assert!(parse_accounts_json("not json").is_err());
        assert!(parse_accounts_json(r#"{ "a": 1 }"#).is_err());
    }

    #[test]
    fn parse_rejects_non_object_element() {
        let err = parse_accounts_json(r#"[{ "uid": "u1" }, 42]"#).unwrap_err();
        assert!(err.contains("第 2 项"), "错误应带位置：{err}");
    }

    /// 导入缺 id 的记录时，追加进账号库的副本必须自带 id（issue #111 的入口侧）。
    #[test]
    fn importing_encrypted_snapshot_keeps_plain_credentials_of_the_same_uid_and_edition() {
        let mut accounts = vec![json!({"id":"local", "uid":"u", "access_token":"saved-a", "refresh_token":"saved-r", "expiresAt":123})];
        let text = json!([{
            "id":"backup", "uid":"u", "access_token":{"$wbEncrypted":1},
            "refresh_token":{"$wbEncrypted":1}, "expiresAt":999,
        }]).to_string();
        let result = merge_import_records(&mut accounts, &text, &[0]).unwrap();
        assert_eq!(result.overwritten, 1);
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0]["access_token"], "saved-a");
        assert_eq!(accounts[0]["refresh_token"], "saved-r");
        assert_eq!(accounts[0]["expiresAt"], 123);
        assert_eq!(result.encrypted, 0, "已恢复库内明文时不能提示只能切换账号");
    }

    #[test]
    fn importing_backup_never_overwrites_or_injects_local_display_metadata() {
        let mut accounts = vec![json!({
            "id": "local", "uid": "u", "edition": "domestic",
            "access_token": "saved-a", "refresh_token": "saved-r",
            "phoneNote": "13800138000", "note": "Local note", "displayField": "nickname",
        })];
        let text = json!([{
            "id": "backup", "uid": "u", "edition": "domestic",
            "access_token": "new-access", "phoneNote": "13900139000",
            "note": "Stale backup note", "displayField": "phone",
        }]).to_string();
        let result = merge_import_records(&mut accounts, &text, &[0]).unwrap();
        assert_eq!(result.overwritten, 1);
        assert_eq!(accounts[0]["phoneNote"], "13800138000");
        assert_eq!(accounts[0]["note"], "Local note");
        assert_eq!(accounts[0]["displayField"], "nickname");

        let mut no_local_metadata = vec![json!({
            "id": "local-2", "uid": "u2", "edition": "domestic", "access_token": "saved-a",
        })];
        let imported = json!([{
            "id": "backup-2", "uid": "u2", "edition": "domestic",
            "access_token": "imported-a", "phoneNote": "13700137000", "note": "foreign note",
        }]).to_string();
        merge_import_records(&mut no_local_metadata, &imported, &[0]).unwrap();
        assert!(no_local_metadata[0].get("phoneNote").is_none());
        assert!(no_local_metadata[0].get("note").is_none());
    }

    #[test]
    fn desktop_snapshots_stay_machine_local_across_export_and_import() {
        let account = json!({
            "id": "export-snapshot", "uid": "export-snapshot-user", "edition": "domestic",
            "access_token": "at", "refresh_token": "rt",
            "desktop_credentials": {
                "uid": "export-snapshot-user", "edition": "domestic",
                "access_token": {"$wbEncrypted": 1}, "api_access_token": "at",
                "api_refresh_token": "rt",
            },
        });
        let exported =
            select_export_records(&[account], &["export-snapshot".to_string()]).unwrap();
        assert!(
            exported[0].get("desktop_credentials").is_none(),
            "a machine-local switch snapshot must not be exported"
        );

        let mut appended: Vec<Value> = Vec::new();
        let text = json!([{
            "uid": "foreign-snapshot-user", "edition": "domestic",
            "access_token": "at2", "refresh_token": "rt2",
            "desktop_credentials": {
                "uid": "foreign-snapshot-user", "edition": "domestic",
                "access_token": {"$wbEncrypted": 1, "envelope": "foreign"},
                "api_access_token": "at2", "api_refresh_token": "rt2",
            },
        }])
        .to_string();
        merge_import_records(&mut appended, &text, &[0]).unwrap();
        assert!(
            appended[0].get("desktop_credentials").is_none(),
            "an imported account must not adopt the backup's desktop snapshot"
        );

        let mut replaced = vec![json!({
            "id": "local", "uid": "foreign-snapshot-user", "edition": "domestic",
            "access_token": "at1", "refresh_token": "rt1",
        })];
        merge_import_records(&mut replaced, &text, &[0]).unwrap();
        assert_eq!(replaced[0]["access_token"], "at2");
        assert!(
            replaced[0].get("desktop_credentials").is_none(),
            "changing the API pair must not carry the backup snapshot along"
        );
    }

    #[test]
    fn appended_import_with_colliding_id_gets_a_new_id() {
        let mut accounts = vec![json!({
            "id": "same-id", "uid": "collide-u1", "edition": "domestic", "access_token": "a1",
        })];
        let text = json!([{
            "id": "same-id", "uid": "collide-u2", "edition": "domestic", "access_token": "a2",
        }])
        .to_string();
        let result = merge_import_records(&mut accounts, &text, &[0]).unwrap();
        assert_eq!(result.imported, 1);
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0]["id"], "same-id");
        assert_ne!(accounts[1]["id"], "same-id", "追加账号必须换一个不与本机冲突的 id");
    }

    #[test]
    fn reimporting_same_api_pair_keeps_the_current_desktop_rotation_snapshot() {
        let mut accounts = vec![json!({
            "id": "local", "uid": "import-snapshot-user", "edition": "domestic",
            "access_token": "api-at", "refresh_token": "api-rt",
            "desktop_credentials": {"marker": "newer-local-desktop"},
        })];
        let text = json!([{
            "uid": "import-snapshot-user", "edition": "domestic",
            "access_token": "api-at", "refresh_token": "api-rt",
            "desktop_credentials": {"marker": "old-backup-desktop"},
        }]).to_string();
        merge_import_records(&mut accounts, &text, &[0]).unwrap();
        assert_eq!(accounts[0]["desktop_credentials"]["marker"], "newer-local-desktop");
        let new_pair = json!([{
            "uid": "import-snapshot-user", "edition": "domestic",
            "access_token": "new-api-at", "refresh_token": "new-api-rt",
        }]).to_string();
        merge_import_records(&mut accounts, &new_pair, &[0]).unwrap();
        assert!(accounts[0].get("desktop_credentials").is_none());
    }

    #[test]
    fn imported_uid_is_not_shared_between_editions() {
        let mut accounts = vec![json!({"id":"cn", "uid":"u", "access_token":"domestic-a"})];
        let text = json!([{"id":"ai", "uid":"u", "edition":"international", "access_token":{"$wbEncrypted":1}}]).to_string();
        let result = merge_import_records(&mut accounts, &text, &[0]).unwrap();
        assert_eq!(result.overwritten, 0);
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0]["access_token"], "domestic-a");
        assert!(account::is_envelope(&accounts[1], "access_token"));
    }

    #[test]
    fn imported_record_without_id_gets_one() {
        let mut accounts: Vec<Value> = Vec::new();
        let text = r#"[{ "uid": "u1", "nickname": "导入", "access_token": "t" }]"#;
        let res = merge_import_records(&mut accounts, text, &[0]).unwrap();
        assert_eq!(res.imported, 1);
        assert!(
            account::get_str(&accounts[0], "id").is_some(),
            "导入追加的记录必须带 id"
        );
    }

    /// 加密信封凭据必须放行且原样保留（issue #100）：WorkBuddy 5.6 起 token 是信封。
    #[test]
    fn merge_imports_envelope_token_as_is() {
        let mut accounts: Vec<Value> = vec![];
        let text = r#"[{
            "id": "env-1",
            "uid": "u-env",
            "nickname": {"$wbEncrypted": 1, "envelope": "nick"},
            "access_token": {"$wbEncrypted": 1, "envelope": "a"},
            "refresh_token": {"$wbEncrypted": 1, "envelope": "r"}
        }]"#;
        let result = merge_import_records(&mut accounts, text, &[0]).unwrap();
        assert_eq!(result.imported, 1, "信封凭据应计入 imported");
        assert_eq!(result.skipped, 0);
        assert_eq!(result.encrypted, 1, "应统计加密凭据数量");
        assert_eq!(
            accounts[0]["access_token"],
            json!({"$wbEncrypted": 1, "envelope": "a"}),
            "信封凭据必须原样保留"
        );
    }

    /// 空串 / 普通对象仍视为没有凭据。
    #[test]
    fn merge_still_skips_blank_and_plain_object_token() {
        let mut accounts: Vec<Value> = vec![];
        let text = r#"[
            { "id": "blank", "uid": "u-blank", "access_token": "   " },
            { "id": "object", "uid": "u-object", "access_token": { "token": "t" } }
        ]"#;
        let result = merge_import_records(&mut accounts, text, &[0, 1]).unwrap();
        assert_eq!(result.imported, 0);
        assert_eq!(result.skipped, 2);
        assert!(accounts.is_empty(), "空串 / 普通对象不得进入账号库");
    }

    /// 预览：对象字段折叠成 null（防前端 React #31 白屏），信封凭据打 encrypted 标记。
    #[test]
    fn preview_folds_object_fields_and_marks_envelope_token() {
        let text = r#"[{
            "id": "env-1",
            "uid": {"$wbEncrypted": 1, "envelope": "u"},
            "nickname": {"$wbEncrypted": 1, "envelope": "nick"},
            "email": "a@b.c",
            "access_token": {"$wbEncrypted": 1, "envelope": "a"}
        }]"#;
        let preview = preview_accounts(text).unwrap();
        let item = &preview["accounts"][0];
        assert_eq!(item["uid"], Value::Null, "对象字段必须折叠成 null");
        assert_eq!(item["nickname"], Value::Null);
        assert_eq!(item["email"], "a@b.c");
        assert_eq!(item["hasToken"], true, "信封凭据也算有 token");
        assert_eq!(item["encrypted"], true, "信封凭据要标记 encrypted");
    }

    #[test]
    fn parse_accepts_object_array() {
        let parsed = parse_accounts_json(r#"[{ "uid": "u1" }, {}]"#).unwrap();
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn merge_overwrites_same_uid_preserving_local_id() {
        let mut accounts = vec![record("local", Some("u1"), "旧名称", None, true)];
        let text = r#"[{ "id": "imported", "uid": "u1", "nickname": "新名称", "access_token": "tok-new" }]"#;
        let result = merge_import_records(&mut accounts, text, &[0]).unwrap();
        assert_eq!(result.imported, 1);
        assert_eq!(result.overwritten, 1);
        assert_eq!(result.skipped, 0);
        assert_eq!(accounts.len(), 1, "同 uid 应覆盖而不是新增");
        assert_eq!(accounts[0]["id"], "local", "覆盖不能改变本地账号引用");
        assert_eq!(accounts[0]["nickname"], "新名称");
        assert_eq!(accounts[0]["access_token"], "tok-new");
    }

    #[test]
    fn merge_keeps_local_id_when_backup_id_belongs_to_another_edition() {
        let other = json!({"id":"other", "uid":"u", "edition":"international"});
        let mut accounts = vec![other.clone(), json!({"id":"local", "uid":"u", "edition":"domestic"})];
        let text = r#"[{"id":"other", "uid":"u", "edition":"domestic", "nickname":"new", "access_token":"t"}]"#;
        let result = merge_import_records(&mut accounts, text, &[0]).unwrap();
        assert_eq!(result.overwritten, 1);
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0], other);
        assert_eq!(accounts[1]["id"], "local");
        assert_eq!(accounts[1]["nickname"], "new");
    }

    #[test]
    fn merge_repairs_missing_local_ids_without_reusing_another_accounts_id() {
        let mut accounts = vec![json!({"id":"taken", "uid":"other"}), json!({"uid":"u1"}), json!({"uid":"u2"})];
        let text = r#"[
            {"id":"taken", "uid":"u1", "access_token":"t1"},
            {"uid":"u2", "access_token":"t2"}
        ]"#;
        let result = merge_import_records(&mut accounts, text, &[0, 1]).unwrap();
        assert_eq!(result.overwritten, 2);
        let first = account::get_str(&accounts[1], "id").unwrap();
        let second = account::get_str(&accounts[2], "id").unwrap();
        assert_ne!(first, "taken");
        assert_ne!(second, "taken");
        assert_ne!(first, second);
    }

    #[test]
    fn merge_preserves_local_id_when_imported_record_has_none() {
        let mut accounts = vec![record("local-id", Some("u1"), "旧名称", None, true)];
        let text = r#"[{ "uid": "u1", "nickname": "新名称", "access_token": "tok" }]"#;
        let result = merge_import_records(&mut accounts, text, &[0]).unwrap();
        assert_eq!(result.imported, 1);
        assert_eq!(result.overwritten, 1);
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0]["id"], "local-id", "导入记录缺 id 时保留本地 id");
        assert_eq!(accounts[0]["nickname"], "新名称");
        assert_eq!(accounts[0]["access_token"], "tok");
    }

    #[test]
    fn merge_appends_when_uid_missing_or_unmatched() {
        let mut accounts = vec![record("local", Some("u1"), "甲", None, true)];
        let text = r#"[
            { "id": "n1", "nickname": "无uid", "access_token": "t1" },
            { "id": "n2", "uid": "u-other", "nickname": "uid不匹配", "access_token": "t2" }
        ]"#;
        let result = merge_import_records(&mut accounts, text, &[0, 1]).unwrap();
        assert_eq!(result.imported, 2);
        assert_eq!(result.overwritten, 0);
        assert_eq!(accounts.len(), 3);
    }

    #[test]
    fn merge_skips_missing_token() {
        let mut accounts: Vec<Value> = vec![];
        let text = r#"[{ "id": "no-token", "uid": "u9", "nickname": "缺token" }]"#;
        let result = merge_import_records(&mut accounts, text, &[0]).unwrap();
        assert_eq!(result.imported, 0);
        assert_eq!(result.skipped, 1);
        assert!(accounts.is_empty(), "缺 token 的记录不得进入账号库");
    }

    #[test]
    fn merge_counts_out_of_range_index_as_skipped() {
        let mut accounts: Vec<Value> = vec![];
        let result =
            merge_import_records(&mut accounts, r#"[{ "access_token": "t" }]"#, &[5]).unwrap();
        assert_eq!(result.imported, 0);
        assert_eq!(result.skipped, 1);
    }

    #[test]
    fn merge_processes_each_selected_index_once_in_first_seen_order() {
        let mut accounts = vec![];
        let text = r#"[
            {"id":"first", "uid":"u", "access_token":{"$wbEncrypted":1}},
            {"id":"second", "access_token":"t"},
            {"id":"missing-token"}
        ]"#;
        let result = merge_import_records(&mut accounts, text, &[1, 0, 1, 2, 0, 9, 2, 9]).unwrap();
        assert_eq!(result, ImportResult { imported: 2, skipped: 2, overwritten: 0, encrypted: 1 });
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[0]["id"], "second");
        assert_eq!(accounts[1]["id"], "first");
    }

    #[test]
    fn merge_deduplicates_within_file() {
        let mut accounts: Vec<Value> = vec![];
        let text = r#"[
            { "id": "f1", "uid": "u9", "access_token": "t1" },
            { "id": "f2", "uid": "u9", "access_token": "t2" }
        ]"#;
        let result = merge_import_records(&mut accounts, text, &[0, 1]).unwrap();
        assert_eq!(result.imported, 2);
        assert_eq!(result.overwritten, 1);
        assert_eq!(accounts.len(), 1, "文件内重复 uid 也不得产生重复账号");
        assert_eq!(accounts[0]["id"], "f1", "首次插入后 id 应稳定");
        assert_eq!(accounts[0]["access_token"], "t2", "不同索引仍按选择顺序覆盖内容");
    }

    #[test]
    fn export_requires_selection() {
        let accounts = vec![record("a1", Some("u1"), "甲", None, true)];
        assert!(select_export_records(&accounts, &[]).is_err());
        assert!(select_export_records(&accounts, &["missing".to_string()]).is_err());
    }

    #[test]
    fn export_returns_full_records_with_tokens() {
        let accounts = vec![
            record("a1", Some("u1"), "甲", Some("a@b.c"), true),
            record("a2", Some("u2"), "乙", None, true),
        ];
        let exported =
            select_export_records(&accounts, &["a1".to_string(), "missing".to_string()]).unwrap();
        assert_eq!(exported.len(), 1);
        assert_eq!(exported[0]["id"], "a1");
        assert_eq!(exported[0]["access_token"], "token-a1");
    }

    #[test]
    fn exported_records_roundtrip_import() {
        let accounts = vec![json!({
            "id": "a1",
            "uid": "u1",
            "nickname": "甲",
            "email": "a@b.c",
            "access_token": "tok-1",
            "refresh_token": "ref-1",
            "auth_raw": { "k": "v" },
            "createdAt": 1,
        })];
        let exported = select_export_records(&accounts, &["a1".to_string()]).unwrap();
        let text = serde_json::to_string(&exported).unwrap();
        let mut target: Vec<Value> = vec![];
        let result = merge_import_records(&mut target, &text, &[0]).unwrap();
        assert_eq!(result.imported, 1);
        assert_eq!(target.len(), 1);
        assert_eq!(
            target[0]["access_token"], "tok-1",
            "round-trip 保留 access_token"
        );
        assert_eq!(target[0]["refresh_token"], "ref-1");
        assert_eq!(target[0]["auth_raw"]["k"], "v");
    }

    #[test]
    fn preview_exposes_only_desensitized_fields() {
        let text = r#"[{
            "id": "a1",
            "uid": "u1",
            "nickname": "小明",
            "email": "x@y.z",
            "access_token": "SECRET"
        }]"#;
        let preview = preview_accounts(text).unwrap();
        assert_eq!(preview["total"], 1);
        assert_eq!(preview["accounts"][0]["index"], 0);
        assert_eq!(preview["accounts"][0]["uid"], "u1");
        assert_eq!(preview["accounts"][0]["nickname"], "小明");
        assert_eq!(preview["accounts"][0]["email"], "x@y.z");
        assert_eq!(preview["accounts"][0]["hasToken"], true);
        assert!(
            preview["accounts"][0].get("access_token").is_none(),
            "预览不得泄露 token"
        );
    }

    #[test]
    fn export_file_name_rejects_traversal_and_non_json() {
        assert!(validate_export_file_name("../../etc/passwd.json").is_err());
        assert!(validate_export_file_name("a/b.json").is_err());
        assert!(validate_export_file_name("a\\b.json").is_err());
        assert!(validate_export_file_name("out.txt").is_err());
        assert!(validate_export_file_name("").is_err());
        assert!(validate_export_file_name("wb-switch-accounts-2026-08-21.json").is_ok());
    }

    #[test]
    fn export_path_validation() {
        assert!(
            validate_export_path("relative/out.json").is_err(),
            "必须绝对路径"
        );
        // 绝对路径用 temp_dir 构造：写死 /tmp 在 Windows 上不是绝对路径，会误判
        let dir = std::env::temp_dir();
        let txt = dir.join("out.txt");
        let upper = dir.join("out.JSON");
        let json = dir.join("out.json");
        assert!(
            validate_export_path(&txt.to_string_lossy()).is_err(),
            "必须 .json"
        );
        assert!(
            validate_export_path(&upper.to_string_lossy()).is_ok(),
            "扩展名不区分大小写"
        );
        assert!(validate_export_path(&json.to_string_lossy()).is_ok());
    }

    #[test]
    fn export_accounts_to_file_writes_json_with_tokens() {
        let dir = std::env::temp_dir();
        let file_name = format!(
            "wb-switch-accounts-test-{}.json",
            uuid::Uuid::new_v4().simple()
        );
        let records = vec![record("a1", Some("u1"), "甲", None, true)];
        let path = write_records_to_file(&dir, &records, &file_name).unwrap();
        let written: Vec<Value> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0]["access_token"], "token-a1", "导出文件保留 token");
    }

    #[test]
    fn write_records_to_file_rejects_bad_name() {
        let dir = std::env::temp_dir();
        let records = vec![record("a1", Some("u1"), "甲", None, true)];
        assert!(write_records_to_file(&dir, &records, "../escape.json").is_err());
        assert!(write_records_to_file(&dir, &records, "no-ext").is_err());
    }
}
