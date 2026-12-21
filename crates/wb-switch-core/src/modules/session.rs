//! 会话列表与按需复制（路径 B：生成新 id，云端可正常同步）。
//!
//! 对照 server.py `current_user_uid` / `list_sessions_for_user` /
//! `_find_project_jsonl` / `copy_session_to_user` / `_register_edge_sync_mapping` /
//! `copy_sessions_for_switch` / `backup_workbuddy_db` / `workbuddy_db_path`。
//!
//! WorkBuddy 5.x 数据三件套（缺一不可）：
//!   1) 正文：`~/.workbuddy/projects/{workspace}/{cid}.jsonl`（JSONL 含 sessionId 字段）
//!   2) 元数据：`~/.workbuddy/workbuddy.db` sessions 表（id = conversation id = UUID）
//!   3) 云端映射：`~/.workbuddy/edge-sync-mapping.db` edge_sync_mapping
//!      （session_id=conversation_id，msg_channel=convmsg:{uid} 决定云端归属）
//!
//! ## 档位（国内版 / 国际版）
//!
//! **两个档位都有完整的三件套**，只是落在各自的数据目录，且映射库文件名带版本后缀：
//!
//! | 项 | 国内版 | 国际版 |
//! |---|---|---|
//! | 元数据 | `~/.workbuddy/workbuddy.db` | `~/.workbuddy-ai/workbuddy.db` |
//! | 正文 | `~/.workbuddy/projects/` | `~/.workbuddy-ai/projects/` |
//! | 云端映射 | `edge-sync-mapping.db` | `edge-sync-mapping-v3.db` |
//!
//! 所以路径全部按 `Edition` 取，映射库走目录探测（见 `edge_sync_db_path_for`）。

use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::modules::auth_file;
use crate::modules::config::{atomic_write, backup_dir, now_ms, now_secs, store_dir, utc_iso};
use crate::modules::edition::Edition;

static SESSION_COPY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 打开数据库并设置 busy_timeout（对照 Python `sqlite3.connect(timeout=5)`）。
fn open_db(path: &Path, read_only: bool) -> Option<Connection> {
    let conn = if read_only {
        Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?
    } else {
        Connection::open(path).ok()?
    };
    let _ = conn.busy_timeout(Duration::from_secs(5));
    Some(conn)
}

/// 会话元数据库路径（国内版；保留旧签名）。
pub fn workbuddy_db_path() -> PathBuf {
    workbuddy_db_path_for(Edition::Domestic)
}

/// 指定档位的会话元数据库路径。
pub fn workbuddy_db_path_for(edition: Edition) -> PathBuf {
    edition.db_path()
}

/// 云端映射库路径（国内版；保留旧签名）。
pub fn edge_sync_db_path() -> PathBuf {
    edge_sync_db_path_for(Edition::Domestic)
}

/// 指定档位的云端映射库路径。
///
/// ⚠️ 文件名带版本后缀且会随客户端升级变化（国内实测 `edge-sync-mapping.db`、
/// 国际 `edge-sync-mapping-v3.db`），所以**扫描数据目录探测**：在名字匹配
/// `edge-sync-mapping*.db` 且**确实含 `edge_sync_mapping` 表**的候选中，
/// 取修改时间最新的一个。探测不到就回落到该档位默认名（文件不存在时
/// 注册逻辑会静默跳过，不报错）。
///
/// 顺带修掉一个老 bug：之前硬编码 `-v2`，而实际的库叫 `edge-sync-mapping.db`，
/// 导致 `register_edge_sync_mapping` 一直返回 false（云端归属从未写成功）。
pub fn edge_sync_db_path_for(edition: Edition) -> PathBuf {
    let dir = edition.data_dir();
    let fallback = edition.edge_sync_db_path();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return fallback;
    };
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        // 只认主库，跳过 -wal / -shm
        if !name.starts_with("edge-sync-mapping") || !name.ends_with(".db") {
            continue;
        }
        if !path.is_file() || !has_edge_sync_table(&path) {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
            best = Some((mtime, path));
        }
    }
    best.map(|(_, p)| p).unwrap_or(fallback)
}

fn has_edge_sync_table(path: &Path) -> bool {
    let Some(conn) = open_db(path, true) else {
        return false;
    };
    table_exists(&conn, "edge_sync_mapping")
}

/// 当前认证账号的 uid（国内版；保留旧签名）。
pub fn current_user_uid() -> Option<String> {
    current_user_uid_for(Edition::Domestic)
}

/// 指定档位当前登录账号的 uid（认证文件 `account.uid`）。
pub fn current_user_uid_for(edition: Edition) -> Option<String> {
    let auth = auth_file::read_auth_file_for(edition)?;
    auth.get("account")
        .and_then(|a| a.get("uid"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// 该档位是否具备会话能力（按磁盘实况探测）。
pub fn supports_session_sharing_for(edition: Edition) -> bool {
    edition.supports_session_sharing()
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
        == 1
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> bool {
    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
        return false;
    };
    let Ok(iter) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return false;
    };
    let names: Vec<String> = iter.flatten().collect();
    names.iter().any(|name| name == column)
}

fn nonempty_text(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// 规范化工作目录：反斜杠转正斜杠、去尾斜杠、盘符大写。
///
/// 客户端所有路径比对都是字符串精确匹配，写法不一致会被当成两个不同目录。
fn normalize_workspace_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() >= 2 && chars[1] == ':' && chars[0].is_ascii_lowercase() {
        let mut owned = chars;
        owned[0] = owned[0].to_ascii_uppercase();
        s = owned.into_iter().collect();
    }
    s
}

/// 分组短名：普通目录取末段；一次性时间戳工作区命名为 `临时 MM-DD HH:mm`。
fn workspace_short_name(path: &str) -> String {
    let base = path.rsplit('/').next().unwrap_or(path);
    let prefix = path.strip_suffix(base).unwrap_or("");
    let shape_ok = base.len() == 19
        && base.as_bytes().iter().enumerate().all(|(i, c)| match i {
            4 | 7 | 10 | 13 | 16 => *c == b'-',
            _ => c.is_ascii_digit(),
        });
    if shape_ok && prefix.to_ascii_lowercase().ends_with("/workbuddy/") {
        return format!(
            "临时 {} {}:{}",
            &base[5..10],
            &base[11..13],
            &base[14..16]
        );
    }
    base.to_string()
}

/// 补齐 `workspace-display-names.json`：把会话里出现过、但映射表缺失的工作目录补进去。
///
/// 客户端取名顺序是 `spaces.name` → 本文件 → 完整 `cwd`。分组走「按目录聚合」后，
/// 新目录若不在本文件里，侧栏会直接显示 `C:/Users/.../xxx` 这类完整路径。
/// 随切换增量补齐，不改动已有条目。
///
/// 只处理两种确定安全的输入：文件不存在（按当前格式新建），或已是 `{workspaces:{...}}`
/// 结构（增量追加）。其余情况一律跳过不写，避免改坏旧版本或其他工具写入的格式。
fn sync_workspace_display_names(conn: &Connection, db: &Path) -> Result<Value, String> {
    let Some(dir) = db.parent() else {
        return Ok(json!({ "added": 0, "total": 0 }));
    };
    let file = dir.join("workspace-display-names.json");

    // 结构不认识时直接跳过，一个字节都不写，避免遮蔽原有映射。
    let mut root: Value = if file.exists() {
        let Ok(text) = std::fs::read_to_string(&file) else {
            return Ok(json!({ "added": 0, "total": 0, "skipped": "unreadable" }));
        };
        let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
            return Ok(json!({ "added": 0, "total": 0, "skipped": "unparsable" }));
        };
        if !parsed.get("workspaces").is_some_and(Value::is_object) {
            return Ok(json!({ "added": 0, "total": 0, "skipped": "unknown-shape" }));
        }
        parsed
    } else {
        json!({ "version": 1, "workspaces": {} })
    };

    let obj = root.as_object_mut().ok_or("display names root not object")?;
    obj.entry("version").or_insert(json!(1));
    let workspaces = obj
        .get_mut("workspaces")
        .and_then(Value::as_object_mut)
        .ok_or("display names workspaces not object")?;
    let before = workspaces.len();

    let mut stmt = conn
        .prepare(
            "SELECT DISTINCT cwd FROM sessions \
             WHERE COALESCE(deleted_at, -1) < 0 AND cwd IS NOT NULL AND cwd <> ''",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;

    let now = now_ms();
    for raw in rows.flatten() {
        let path = normalize_workspace_path(&raw);
        if path.is_empty() || workspaces.contains_key(&path) {
            continue;
        }
        workspaces.insert(
            path.clone(),
            json!({
                "id": &path,
                "path": &path,
                "displayName": workspace_short_name(&path),
                "updatedAt": now,
            }),
        );
    }

    let total = workspaces.len();
    let added = total - before;
    if added > 0 {
        let body = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
        std::fs::write(&file, body).map_err(|e| e.to_string())?;
    }
    Ok(json!({ "added": added, "total": total }))
}

/// WorkBuddy 侧栏展示名：优先 custom_title（用户改名 / 定时任务名），否则 title。
fn session_display_title(title: Option<String>, custom_title: Option<String>) -> String {
    nonempty_text(custom_title)
        .or_else(|| nonempty_text(title))
        .unwrap_or_else(|| "(无标题)".to_string())
}

/// Claw 是账号绑定的 IM 渠道工作区，复制会话行不够，目标账号也用不了。
fn is_claw_workspace(cwd: &str) -> bool {
    cwd.trim()
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .is_some_and(|name| name.eq_ignore_ascii_case("claw"))
}

/// 列出某账号未删除的会话（国内版；保留旧签名）。
pub fn list_sessions_for_user(uid: &str) -> Value {
    list_sessions_for_user_for(Edition::Domestic, uid)
}

/// 会话可见性条件 —— **必须与客户端完全一致**。
///
/// 两个客户端源码（`app.asar`）里都确认过：
/// - 国际版 SQL 原文：`AND (user_id = ? OR user_id = '')`
/// - 国内版注释原文：重建 projects 记录时 `userId` 设为空字符串，
///   「上层 getSessions 通过 `user_id IS NULL OR user_id = ''` 条件保证这些记录对当前用户可见」
///
/// 🔴 走完「共享会话」（把 `user_id` 置空）之后，如果这里只按 `user_id = ?1` 查，
/// 界面会显示"当前账号暂无会话" —— 客户端里明明看得到，我们却列不出来。
/// 用 `?1` 占位符编号，调用方按顺序绑定 uid。
const SQL_VISIBLE_TO_USER: &str = "(user_id = ?1 OR user_id = '' OR user_id IS NULL)";

/// 定位「源会话」时的匹配条件（`?1` = 会话 id，`?2` = 源 uid）。
///
/// 与 [`SQL_VISIBLE_TO_USER`] 同理：已共享的会话 `user_id` 为空，
/// 若按 `id = ?1 AND user_id = ?2` 精确匹配，会「找不到源行」而**静默不复制**。
const SQL_SOURCE_MATCH: &str = "id = ?1 AND (user_id = ?2 OR user_id = '' OR user_id IS NULL)";

/// 列出某账号未删除的会话（workbuddy.db sessions 表，db 为准）。
///
/// `title` 为 WorkBuddy 侧栏同款展示名；`isPlayground` 对应侧栏「任务」，
/// 其余按 `cwd` 最后一段归入「空间」。
///
/// 过滤条件见 [`SQL_VISIBLE_TO_USER`]：**跟随客户端的可见性规则**，
/// 而不是「只属于当前 uid」。
pub fn list_sessions_for_user_for(edition: Edition, uid: &str) -> Value {
    list_sessions_in(&workbuddy_db_path_for(edition), uid)
}

/// `list_sessions_for_user_for` 的实现（可传入 db 路径，便于单测）。
fn list_sessions_in(db: &Path, uid: &str) -> Value {
    if !db.is_file() {
        return json!([]);
    }
    let Some(conn) = open_db(db, true) else {
        return json!([]);
    };
    if !table_exists(&conn, "sessions") {
        return json!([]);
    }
    let has_custom = column_exists(&conn, "sessions", "custom_title");
    let has_playground = column_exists(&conn, "sessions", "is_playground");
    let custom_col = if has_custom { "custom_title" } else { "NULL" };
    let playground_col = if has_playground { "is_playground" } else { "0" };
    let sql = format!(
        "SELECT id, cwd, title, {custom_col}, updated_at, {playground_col} FROM sessions \
         WHERE deleted_at IS NULL AND {SQL_VISIBLE_TO_USER} ORDER BY updated_at DESC"
    );
    let mut stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(_) => return json!([]),
    };
    let rows = stmt.query_map([uid], |row| {
        Ok((
            row.get::<_, Option<String>>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<i64>>(4)?,
            row.get::<_, Option<i64>>(5)?,
        ))
    });

    let mut sessions: Vec<Value> = Vec::new();
    if let Ok(iter) = rows {
        for r in iter.flatten() {
            let (cid, cwd, title, custom_title, updated_at, is_playground) = r;
            let cid = cid.unwrap_or_default();
            let cwd = cwd.unwrap_or_default();
            if is_claw_workspace(&cwd) {
                continue;
            }
            sessions.push(json!({
                "id": cid,
                "title": session_display_title(title, custom_title),
                "cwd": cwd,
                "updatedAt": updated_at.unwrap_or(0),
                // 正文目录固定在库文件同级（数据目录）下
                "hasHistory": find_project_jsonl_in(data_dir_of(db), &cid).is_some(),
                "isPlayground": is_playground.unwrap_or(0) != 0,
            }));
        }
    }
    json!(sessions)
}

/// 会话库所在的数据目录（`workbuddy.db` 的父目录）。
fn data_dir_of(db: &Path) -> &Path {
    db.parent().unwrap_or_else(|| Path::new("."))
}

/// 在 `projects/{workspace}/{cid}.jsonl` 里定位会话正文（可传入目录，便于单测）。
fn find_project_jsonl_in(projects: &Path, cid: &str) -> Option<PathBuf> {
    if !projects.is_dir() {
        return None;
    }
    let direct = projects.join(format!("{cid}.jsonl"));
    if direct.is_file() {
        return Some(direct);
    }
    for entry in std::fs::read_dir(projects).ok()?.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let p = entry.path().join(format!("{cid}.jsonl"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn backup_workbuddy_db_in(db: &Path, backup_root: &Path) -> Option<PathBuf> {
    if !db.is_file() {
        return None;
    }
    std::fs::create_dir_all(backup_root).ok()?;
    for suffix in ["", "-wal", "-shm"] {
        let src = PathBuf::from(format!("{}{}", db.to_string_lossy(), suffix));
        if src.is_file() {
            let _ = std::fs::copy(&src, backup_root.join(format!("workbuddy.db{suffix}")));
        }
    }
    Some(backup_root.join("workbuddy.db"))
}

/// 把 source_uid 的一个会话复制为 target_uid 的新会话（国内版；保留旧签名）。
pub fn copy_session_to_user(
    cid: &str,
    source_uid: &str,
    target_uid: &str,
) -> Result<Value, String> {
    copy_session_to_user_for(Edition::Domestic, cid, source_uid, target_uid)
}

/// 把 source_uid 的一个会话复制为 target_uid 的新会话（路径 B：生成稳定的新 id）。
///
/// 复制身份绑定到源档位、源会话和账号对。同一复制重试会复用相同的 UUID，
/// 不会因为每次随机生成新 id 而不断追加会话。源账号数据完全不动。
pub fn copy_session_to_user_for(
    edition: Edition,
    cid: &str,
    source_uid: &str,
    target_uid: &str,
) -> Result<Value, String> {
    copy_session_to_user_in(
        edition,
        cid,
        source_uid,
        target_uid,
        &edition.data_dir(),
        &edge_sync_db_path_for(edition),
        &backup_dir(),
        &store_dir().join("session-copy-links.json"),
    )
}

/// Copy implementation with explicit roots so regression tests use only synthetic databases.
fn copy_session_to_user_in(
    edition: Edition,
    cid: &str,
    source_uid: &str,
    target_uid: &str,
    data_dir: &Path,
    edge_db: &Path,
    backup_root_dir: &Path,
    copy_links_path: &Path,
) -> Result<Value, String> {
    let _guard = SESSION_COPY_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let db = data_dir.join("workbuddy.db");
    let source_cwd = session_copy_source_cwd(&db, cid, source_uid)?;
    if source_cwd.as_deref().is_some_and(is_claw_workspace) {
        return Err("Claw 工作区绑定当前账号渠道，不支持复制".into());
    }
    let (root_cid, new_cid, link_created) = resolve_session_copy_identity(
        edition,
        cid,
        source_uid,
        target_uid,
        copy_links_path,
    )?;
    if new_cid == root_cid || session_id_exists(&db, &new_cid) {
        return Ok(json!({ "id": cid, "newId": new_cid, "alreadyCopied": true }));
    }
    // 1) 复制正文 jsonl：{projects}/{ws}/{cid}.jsonl → {projects}/{ws}/{new_cid}.jsonl
    let mut jsonl_copied = false;
    let mut project_dir: Option<PathBuf> = None;
    if let Some(src_jsonl) = find_project_jsonl_in(&data_dir.join("projects"), cid) {
        project_dir = src_jsonl.parent().map(|p| p.to_path_buf());
        let dst_jsonl = src_jsonl.with_file_name(format!("{new_cid}.jsonl"));
        if let Ok(text) = std::fs::read_to_string(&src_jsonl) {
            let text = text.replace(cid, &new_cid); // 替换 sessionId 等旧 id 引用
            if std::fs::write(&dst_jsonl, text).is_ok() {
                jsonl_copied = true;
            }
        }
    }

    // 2) 附属数据：工具输出外溢目录 / 产物索引 / 历史任务 / 文件改动历史。
    //
    // 这些数据全都按会话 id 命名。附件是内容寻址的全局仓库，不分账号，留在原处。
    let side = crate::modules::transfer::copy_session_side_data_at(
        data_dir,
        cid,
        &new_cid,
        project_dir.as_deref(),
    );

    // 3) 备份 db（复制前），再 INSERT 新 sessions 行
    let backup_root = backup_root_dir.join("sessions").join(utc_iso());
    backup_workbuddy_db_in(&db, &backup_root);
    let insert = match insert_session_copy(&db, &new_cid, cid, source_uid, target_uid) {
        Ok(insert) => insert,
        Err(error) => {
            if link_created {
                remove_session_copy_link(
                    copy_links_path,
                    edition,
                    &root_cid,
                    target_uid,
                    &new_cid,
                );
            }
            return Err(error);
        }
    };
    if insert == SessionCopyInsert::SourceMissing {
        if link_created {
            remove_session_copy_link(copy_links_path, edition, &root_cid, target_uid, &new_cid);
        }
        return Err("找不到源会话，未执行复制".into());
    }
    if insert == SessionCopyInsert::AlreadyExists {
        return Ok(json!({
            "id": cid,
            "newId": new_cid,
            "alreadyCopied": true,
            "jsonlCopied": jsonl_copied,
            "side": side,
            "mappingWritten": false,
            "backup": backup_root.to_string_lossy().to_string(),
        }));
    }

    // 4) 注册云端映射：新会话归属目标账号（msg_channel=convmsg:{target_uid}）
    let mapping_written = insert_edge_sync_mapping(edge_db, &new_cid, target_uid);

    Ok(json!({
        "id": cid,
        "newId": new_cid,
        "alreadyCopied": false,
        "jsonlCopied": jsonl_copied,
        // 附属数据的搬运情况（sideFiles / blobsReferenced / blobsMissing / …）
        "side": side,
        "mappingWritten": mapping_written,
        "backup": backup_root.to_string_lossy().to_string(),
    }))
}

/// Resolve copy lineage and persist a stable target id before any conversation files are written.
/// The sidecar lives under this app's own store, not in WorkBuddy's database schema.
fn resolve_session_copy_identity(
    edition: Edition,
    source_cid: &str,
    source_uid: &str,
    target_uid: &str,
    links_path: &Path,
) -> Result<(String, String, bool), String> {
    let mut links = if links_path.is_file() {
        let text = std::fs::read_to_string(links_path)
            .map_err(|error| format!("读取会话复制索引失败：{error}"))?;
        let parsed: Value = serde_json::from_str(&text)
            .map_err(|error| format!("会话复制索引格式无效：{error}"))?;
        if parsed.get("version").and_then(Value::as_u64) != Some(1)
            || !parsed.get("copies").is_some_and(Value::is_array)
        {
            return Err("会话复制索引版本或结构不支持；为保护现有数据已跳过复制".into());
        }
        parsed
    } else {
        json!({ "version": 1, "copies": [] })
    };

    let copies = links["copies"]
        .as_array_mut()
        .ok_or("会话复制索引缺少 copies 列表")?;
    let source_copy = copies.iter().find(|copy| {
        copy["edition"].as_str() == Some(edition.key())
            && copy["copyId"].as_str() == Some(source_cid)
    });
    let (root_cid, root_uid) = match source_copy {
        Some(copy) => (
            copy["rootId"]
                .as_str()
                .ok_or("会话复制索引缺少 rootId")?
                .to_string(),
            copy["rootUid"]
                .as_str()
                .ok_or("会话复制索引缺少 rootUid")?
                .to_string(),
        ),
        None => (source_cid.to_string(), source_uid.to_string()),
    };

    if target_uid == root_uid {
        return Ok((root_cid.clone(), root_cid, false));
    }

    let existing_target = copies.iter().find(|copy| {
        copy["edition"].as_str() == Some(edition.key())
            && copy["rootId"].as_str() == Some(root_cid.as_str())
            && copy["targetUid"].as_str() == Some(target_uid)
    });
    let new_cid = if let Some(copy) = existing_target {
        copy["copyId"]
            .as_str()
            .ok_or("会话复制索引缺少 copyId")?
            .to_string()
    } else {
        stable_session_copy_id(edition, &root_cid, target_uid)
    };

    let link_created = existing_target.is_none();
    if link_created {
        copies.push(json!({
            "edition": edition.key(),
            "rootId": root_cid,
            "rootUid": root_uid,
            "targetUid": target_uid,
            "copyId": new_cid,
        }));
        let parent = links_path
            .parent()
            .ok_or("会话复制索引路径没有父目录")?;
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let serialized = serde_json::to_string_pretty(&links).map_err(|error| error.to_string())?;
        atomic_write(links_path, &serialized).map_err(|error| error.to_string())?;
    }
    Ok((root_cid, new_cid, link_created))
}

fn remove_session_copy_link(
    links_path: &Path,
    edition: Edition,
    root_cid: &str,
    target_uid: &str,
    copy_cid: &str,
) {
    let Ok(text) = std::fs::read_to_string(links_path) else {
        return;
    };
    let Ok(mut links) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    let Some(copies) = links["copies"].as_array_mut() else {
        return;
    };
    copies.retain(|copy| {
        !(copy["edition"].as_str() == Some(edition.key())
            && copy["rootId"].as_str() == Some(root_cid)
            && copy["targetUid"].as_str() == Some(target_uid)
            && copy["copyId"].as_str() == Some(copy_cid))
    });
    if let Ok(serialized) = serde_json::to_string_pretty(&links) {
        let _ = atomic_write(links_path, &serialized);
    }
}

/// Versioned deterministic identity for one logical session copied to one account in one edition.
fn stable_session_copy_id(edition: Edition, root_cid: &str, target_uid: &str) -> String {
    let identity = format!(
        "workbuddy-switch/session-copy/v1\0{}\0{}\0{}",
        edition.key(),
        root_cid,
        target_uid
    );
    uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, identity.as_bytes()).to_string()
}

fn session_copy_source_cwd(
    db_path: &Path,
    cid: &str,
    source_uid: &str,
) -> Result<Option<String>, String> {
    let conn = open_db(db_path, true).ok_or("会话数据库不可读，已跳过复制")?;
    if !table_exists(&conn, "sessions") {
        return Err("会话数据库缺少 sessions 表，已跳过复制".into());
    }
    conn.query_row(
        &format!("SELECT cwd FROM sessions WHERE {SQL_SOURCE_MATCH}"),
        rusqlite::params![cid, source_uid],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| format!("读取源会话失败：{error}"))?
    .ok_or_else(|| "找不到源会话，未执行复制".to_string())
}

fn session_id_exists(db_path: &Path, session_id: &str) -> bool {
    let Some(conn) = open_db(db_path, true) else {
        return false;
    };
    if !table_exists(&conn, "sessions") {
        return false;
    }
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
        [session_id],
        |row| row.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionCopyInsert {
    Inserted,
    AlreadyExists,
    SourceMissing,
}

/// Insert one source row under its stable destination id.
///
/// The existence check is explicit and transactional: WorkBuddy database variants may not expose
/// the same unique constraint, so `INSERT OR REPLACE` alone is not a reliable idempotency key.
fn insert_session_copy(
    db_path: &Path,
    new_cid: &str,
    cid: &str,
    source_uid: &str,
    target_uid: &str,
) -> Result<SessionCopyInsert, String> {
    if !db_path.is_file() {
        return Ok(SessionCopyInsert::SourceMissing);
    }
    let Some(mut conn) = open_db(db_path, false) else {
        return Ok(SessionCopyInsert::SourceMissing);
    };
    if !table_exists(&conn, "sessions") {
        return Ok(SessionCopyInsert::SourceMissing);
    }
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let already_exists: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
            [new_cid],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if already_exists {
        return Ok(SessionCopyInsert::AlreadyExists);
    }

    let (cols, vals) = {
        let mut src_stmt = tx
            .prepare(&format!("SELECT * FROM sessions WHERE {SQL_SOURCE_MATCH}"))
            .map_err(|e| e.to_string())?;
        let cols: Vec<String> = src_stmt
            .column_names()
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut rows = src_stmt
            .query(rusqlite::params![cid, source_uid])
            .map_err(|e| e.to_string())?;
        let Some(row) = rows.next().map_err(|e| e.to_string())? else {
            return Ok(SessionCopyInsert::SourceMissing);
        };
        let mut vals: Vec<rusqlite::types::Value> = Vec::with_capacity(cols.len());
        for (i, col) in cols.iter().enumerate() {
            let v = row
                .get::<_, rusqlite::types::Value>(i)
                .unwrap_or(rusqlite::types::Value::Null);
            if col == "cwd" {
                if let rusqlite::types::Value::Text(ref path) = v {
                    if is_claw_workspace(path) {
                        return Err("Claw 工作区绑定当前账号渠道，不支持复制".into());
                    }
                }
            }
            match col.as_str() {
                "id" => vals.push(rusqlite::types::Value::Text(new_cid.to_string())),
                "user_id" => vals.push(rusqlite::types::Value::Text(target_uid.to_string())),
                "created_at" | "updated_at" => vals.push(rusqlite::types::Value::Integer(now_ms())),
                "deleted_at" => vals.push(rusqlite::types::Value::Null),
                _ => vals.push(v),
            }
        }
        (cols, vals)
    };

    let placeholders = cols.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
    let colnames = cols.join(", ");
    let sql = format!("INSERT INTO sessions ({colnames}) VALUES ({placeholders})");
    let params: Vec<&rusqlite::types::Value> = vals.iter().collect();
    tx.execute(&sql, rusqlite::params_from_iter(params))
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(SessionCopyInsert::Inserted)
}

fn insert_edge_sync_mapping(db_path: &Path, new_cid: &str, target_uid: &str) -> bool {
    if !db_path.is_file() {
        return false;
    }
    let Some(conn) = open_db(db_path, false) else {
        return false;
    };
    if !table_exists(&conn, "edge_sync_mapping") {
        return false;
    }
    let created_at = now_secs();
    let r = conn.execute(
        "INSERT OR REPLACE INTO edge_sync_mapping \
         (session_id, conversation_id, msg_channel, created_at) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![
            new_cid,
            new_cid,
            format!("convmsg:{target_uid}"),
            created_at
        ],
    );
    match r {
        Ok(_) => true,
        Err(_) => false,
    }
}

/// 把已共享会话的云端映射切到目标账号，返回实际写入的会话数量。
///
/// 读取映射表一次并在单个事务里批量更新/插入。此前每个会话都执行一条
/// `WHERE session_id = ? OR conversation_id = ?` 自动提交；对话数多时既会
/// 全表扫描，又可能触发数千次 WAL 提交，导致切号长时间卡住。
fn reassign_edge_sync_mappings(db_path: &Path, session_ids: &[String], target_uid: &str) -> i64 {
    if session_ids.is_empty() || !db_path.is_file() {
        return 0;
    }
    let Some(mut conn) = open_db(db_path, false) else {
        return 0;
    };
    if !table_exists(&conn, "edge_sync_mapping") {
        return 0;
    }

    let wanted: HashSet<&str> = session_ids.iter().map(String::as_str).collect();
    let existing: Vec<(Option<String>, Option<String>)> = {
        let Ok(mut stmt) =
            conn.prepare("SELECT session_id, conversation_id FROM edge_sync_mapping")
        else {
            return 0;
        };
        let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
            ))
        }) else {
            return 0;
        };
        rows.filter_map(Result::ok).collect()
    };

    let channel = format!("convmsg:{target_uid}");
    let now = now_secs();
    let Ok(tx) = conn.transaction() else {
        return 0;
    };
    let mut matched_inputs: HashSet<String> = HashSet::new();
    let mut update_session_ids: HashSet<String> = HashSet::new();
    let mut update_conversation_ids: HashSet<String> = HashSet::new();
    for (session_id, conversation_id) in &existing {
        if let Some(sid) = session_id.as_deref().filter(|id| wanted.contains(id)) {
            matched_inputs.insert(sid.to_string());
            update_session_ids.insert(sid.to_string());
        }
        if let Some(cid) = conversation_id
            .as_deref()
            .filter(|id| wanted.contains(id))
        {
            matched_inputs.insert(cid.to_string());
            if let Some(sid) = session_id {
                update_session_ids.insert(sid.clone());
            } else {
                update_conversation_ids.insert(cid.to_string());
            }
        }
    }

    {
        let Ok(mut update_session) = tx.prepare(
            "UPDATE edge_sync_mapping SET msg_channel = ?1 WHERE session_id = ?2",
        ) else {
            return 0;
        };
        for session_id in &update_session_ids {
            if update_session.execute(rusqlite::params![&channel, session_id]).is_err() {
                return 0;
            }
        }
        let Ok(mut update_conversation) = tx.prepare(
            "UPDATE edge_sync_mapping SET msg_channel = ?1 WHERE conversation_id = ?2",
        ) else {
            return 0;
        };
        for conversation_id in &update_conversation_ids {
            if update_conversation
                .execute(rusqlite::params![&channel, conversation_id])
                .is_err()
            {
                return 0;
            }
        }
    }

    {
        let Ok(mut insert) = tx.prepare(
            "INSERT OR REPLACE INTO edge_sync_mapping \
             (session_id, conversation_id, msg_channel, created_at) VALUES (?1, ?2, ?3, ?4)",
        ) else {
            return 0;
        };
        for session_id in session_ids {
            if matched_inputs.contains(session_id.as_str()) {
                continue;
            }
            if insert
                .execute(rusqlite::params![session_id, session_id, &channel, now])
                .is_ok()
            {
                matched_inputs.insert(session_id.clone());
            }
        }
    }

    if tx.commit().is_err() {
        return 0;
    }
    session_ids
        .iter()
        .filter(|session_id| matched_inputs.contains(session_id.as_str()))
        .count() as i64
}

/// 切换前把勾选的会话复制到目标账号（国内版；保留旧签名）。
pub fn copy_sessions_for_switch(target_acc: &Value, session_ids: &[String]) -> Option<Value> {
    copy_sessions_for_switch_for(Edition::Domestic, target_acc, session_ids)
}

/// 切换前把勾选的会话复制到目标账号（路径 B）。返回复制报告。
///
/// `edition` 决定读写哪个档位的会话库 —— 源 uid 也从**该档位的认证文件**读，
/// 否则国际版会拿国内版的 uid 去匹配，永远找不到源会话。
pub fn copy_sessions_for_switch_for(
    edition: Edition,
    target_acc: &Value,
    session_ids: &[String],
) -> Option<Value> {
    let target_uid = target_acc
        .get("uid")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if target_uid.is_empty() {
        return None;
    }
    let source_uid = current_user_uid_for(edition)?;
    if source_uid == target_uid {
        return None;
    }

    let mut report = json!({
        "sourceUid": source_uid,
        "targetUid": target_uid,
        "copied": [],
    });
    let mut errors: Vec<Value> = Vec::new();
    for cid in session_ids {
        match copy_session_to_user_for(edition, cid, &source_uid, &target_uid) {
            Ok(r) => report["copied"].as_array_mut().unwrap().push(r),
            Err(e) => errors.push(json!({"id": cid, "error": e})),
        }
    }
    if !errors.is_empty() {
        report["errors"] = json!(errors);
    }
    Some(report)
}

/// Claw 工作区判定（SQL 片段用）：Claw 绑定 IM 渠道账号，不参与共享。
const SQL_NOT_CLAW: &str = "(LOWER(cwd) NOT LIKE '%\\claw' AND LOWER(cwd) NOT LIKE '%/claw' \
                            AND LOWER(cwd) <> 'claw')";
const SQL_IS_CLAW: &str = "(LOWER(cwd) LIKE '%\\claw' OR LOWER(cwd) LIKE '%/claw' \
                           OR LOWER(cwd) = 'claw')";

/// 把所有会话改成「多账号共享」（路径 C）。
///
/// 原理：WorkBuddy 侧栏的过滤条件是
///     `user_id = 当前账号 OR user_id 为空`
/// 把 `user_id` 置空后，**任何一个账号登录都能看到同一份会话**，
/// 磁盘上仍然只有一份正文，不产生副本。
///
/// 与 `copy_sessions_for_switch`（复制成新 id，越切越多）不同，本路径**不新增任何行**，
/// 因此可以放心地在每次切换时执行。
///
/// 同时把「分组」的 `user_id` 对齐到目标账号 —— 新版客户端按账号隔离分组，
/// 不对齐会导致切号后分组整体不可见。会话本身仍保持无主，不产生副本。
///
/// Claw 工作区绑定 IM 渠道账号，跳过不动。
pub fn share_sessions_for_switch() -> Result<Value, String> {
    share_sessions_for_switch_for(Edition::Domestic, None)
}

/// 指定档位的「多账号共享」（两个档位都有独立会话库，各自处理）。
///
/// `target_acc` 是切换的目标账号。切换流程里认证文件尚未写入，
/// 此时 `current_user_uid_for` 拿到的还是**旧账号**，所以必须由调用方显式传入。
/// 传 `None` 时回退到读认证文件（用于切换完成之后再对齐的场景）。
pub fn share_sessions_for_switch_for(
    edition: Edition,
    target_acc: Option<&Value>,
) -> Result<Value, String> {
    let uid = target_acc
        .and_then(|v| v.get("uid"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| current_user_uid_for(edition))
        .ok_or_else(|| "无法确定目标账号 uid".to_string())?;
    share_sessions_in_with_mapping(
        &workbuddy_db_path_for(edition),
        &uid,
        Some(&edge_sync_db_path_for(edition)),
    )
}

/// `share_sessions_for_switch` 的实现（可传入 db 路径与目标 uid，便于单测）。
#[cfg(test)]
fn share_sessions_in(db: &Path, target_uid: &str) -> Result<Value, String> {
    share_sessions_in_with_mapping(db, target_uid, None)
}

/// 共享会话并可选地把云端映射切到目标账号。
///
/// `sessions.user_id = ''` 只影响本地侧栏可见性；`edge_sync_mapping.msg_channel`
/// 仍决定云端同步归属，因此切号时必须一起改写。测试可传入隔离的映射库。
fn share_sessions_in_with_mapping(
    db: &Path,
    target_uid: &str,
    edge_db: Option<&Path>,
) -> Result<Value, String> {
    if !db.is_file() {
        return Err(format!("找不到 {db:?}"));
    }
    let Some(conn) = open_db(db, false) else {
        return Err("无法打开 workbuddy.db".to_string());
    };
    if !table_exists(&conn, "sessions") {
        return Err("sessions 表不存在".to_string());
    }

    let alive: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE deleted_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let shared_ids: Vec<String> = {
        let sql_ids = format!(
            "SELECT id FROM sessions \
             WHERE deleted_at IS NULL AND {SQL_NOT_CLAW}"
        );
        let mut stmt = conn.prepare(&sql_ids).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.flatten().collect()
    };

    let sql_share = format!(
        "UPDATE sessions SET user_id = '' \
         WHERE deleted_at IS NULL AND user_id <> '' AND {SQL_NOT_CLAW}"
    );
    let shared = conn.execute(&sql_share, []).map_err(|e| e.to_string())?;
    let mapping_reassigned = edge_db
        .map(|path| reassign_edge_sync_mappings(path, &shared_ids, target_uid))
        .unwrap_or(0);

    // 分组（spaces）归属对齐。
    //
    // 新版客户端把分组独立成表，列表查询按账号隔离：
    //     WHERE user_id = <当前账号> AND status = 'active' AND deleted_at < 0
    // 切号后必须把 user_id 跟到目标账号，否则分组整体不可见。
    //
    // 不要清空 sessions.space_id，也不要软删分组 —— 分组详情页的条件是
    //     space_id = ? AND is_playground = 0 AND (user_id = <当前账号> OR user_id = '')
    // 无主会话仍能进分组，只有侧栏计数走严格 JOIN（user_id 相等）会得到 0。
    //
    // 旧版客户端没有 spaces 表，跳过。
    let spaces_reassigned = if table_exists(&conn, "spaces") {
        let now = now_ms();
        conn.execute(
            "UPDATE spaces SET user_id = ?1, updated_at = ?2 \
             WHERE deleted_at < 0 AND user_id <> ?1",
            rusqlite::params![target_uid, now],
        )
        .unwrap_or(0) as i64
    } else {
        0
    };

    // 新目录若不在显示名映射里，分组标题会退化成完整路径。
    let display_names = sync_workspace_display_names(&conn, db)
        .unwrap_or_else(|e| json!({ "error": e }));

    let sql_claw = format!(
        "SELECT COUNT(*) FROM sessions WHERE deleted_at IS NULL AND user_id <> '' AND {SQL_IS_CLAW}"
    );
    let skipped_claw: i64 = conn.query_row(&sql_claw, [], |r| r.get(0)).unwrap_or(0);

    Ok(json!({
        "total": alive,
        "shared": shared as i64,
        "skippedClaw": skipped_claw,
        "mappingReassigned": mapping_reassigned,
        "spacesReassigned": spaces_reassigned,
        "displayNames": display_names,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn db_paths_are_resolved_per_edition() {
        // 用 Path 比较而不是字符串后缀，避免 Windows 反斜杠导致误判
        let cn = workbuddy_db_path_for(Edition::Domestic);
        assert!(cn.starts_with(Edition::Domestic.data_dir()));
        assert_eq!(cn.file_name().and_then(|s| s.to_str()), Some("workbuddy.db"));

        let ai = workbuddy_db_path_for(Edition::International);
        assert!(ai.starts_with(Edition::International.data_dir()));
        assert_ne!(cn, ai, "两个档位的会话库不能是同一个文件");
    }

    #[test]
    fn repeated_session_copy_keeps_one_destination_per_edition() {
        // All files live under a fresh synthetic home; never use either user's WorkBuddy data.
        let root = std::env::temp_dir().join(format!(
            "wb_switch_copy_idempotency_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let source_id = "11111111-1111-4111-8111-111111111111";
        let backup_root = root.join("backups");
        let mut copied_ids = Vec::new();

        for edition in Edition::ALL {
            let data_dir = root.join(edition.data_dir_name());
            let project_dir = data_dir.join("projects/demo");
            std::fs::create_dir_all(&project_dir).unwrap();
            let db = data_dir.join("workbuddy.db");
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE sessions (
                    id TEXT PRIMARY KEY, user_id TEXT, cwd TEXT, title TEXT,
                    created_at INTEGER, updated_at INTEGER, deleted_at INTEGER);
                 INSERT INTO sessions VALUES (
                    '11111111-1111-4111-8111-111111111111', 'source-user', 'C:/demo',
                    '打招呼开启新对话', 1, 1, NULL);",
            )
            .unwrap();
            drop(conn);
            std::fs::write(
                project_dir.join(format!("{source_id}.jsonl")),
                format!("{{\"sessionId\":\"{source_id}\"}}\n"),
            )
            .unwrap();
            std::fs::create_dir_all(data_dir.join("tasks").join(source_id)).unwrap();
            std::fs::write(
                data_dir.join("tasks").join(source_id).join("output.txt"),
                "synthetic output",
            )
            .unwrap();
            let edge_db = data_dir.join(edition.edge_sync_db_name());
            let conn = Connection::open(&edge_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE edge_sync_mapping (
                    session_id TEXT PRIMARY KEY, conversation_id TEXT,
                    msg_channel TEXT, created_at INTEGER);",
            )
            .unwrap();
            drop(conn);

            let copy_links = root.join(".wb-switch/session-copy-links.json");
            let edition_backup_root = backup_root.join(edition.key());
            let first = copy_session_to_user_in(
                edition,
                source_id,
                "source-user",
                "destination-user",
                &data_dir,
                &edge_db,
                &edition_backup_root,
                &copy_links,
            )
            .unwrap();
            let second = copy_session_to_user_in(
                edition,
                source_id,
                "source-user",
                "destination-user",
                &data_dir,
                &edge_db,
                &edition_backup_root,
                &copy_links,
            )
            .unwrap();
            assert_eq!(first["newId"], second["newId"]);
            assert_eq!(second["alreadyCopied"], true);
            assert!(second.get("backup").is_none(), "an idempotent retry should not back up the DB");
            assert_eq!(first["side"]["sideFiles"], 1);
            assert!(second.get("side").is_none(), "a repeated copy should not recopy side data");
            let copied_tasks = data_dir
                .join("tasks")
                .join(first["newId"].as_str().unwrap());
            assert_eq!(std::fs::read_dir(copied_tasks).unwrap().count(), 1);
            let backup_sessions = edition_backup_root.join("sessions");
            let backup_count = std::fs::read_dir(backup_sessions)
                .map(|entries| entries.count())
                .unwrap_or(0);
            assert_eq!(backup_count, 1, "an idempotent retry must not create another backup");
            copied_ids.push(first["newId"].as_str().unwrap().to_string());

            let copied_back = copy_session_to_user_in(
                edition,
                first["newId"].as_str().unwrap(),
                "destination-user",
                "source-user",
                &data_dir,
                &edge_db,
                &backup_root,
                &copy_links,
            )
            .unwrap();
            assert_eq!(copied_back["newId"], source_id);
            assert_eq!(copied_back["alreadyCopied"], true);
            let copied_back_again = copy_session_to_user_in(
                edition,
                first["newId"].as_str().unwrap(),
                "destination-user",
                "source-user",
                &data_dir,
                &edge_db,
                &backup_root,
                &copy_links,
            )
            .unwrap();
            assert_eq!(copied_back_again["newId"], source_id);
            assert_eq!(copied_back_again["alreadyCopied"], true);

            let conn = Connection::open(db).unwrap();
            let count: i64 = conn
                .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 2, "{} accumulated repeated destination rows", edition.key());
            let destination_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sessions WHERE user_id='destination-user'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(destination_count, 1, "{} copied the session more than once", edition.key());
            let edge_conn = Connection::open(edge_db).unwrap();
            let mapping_count: i64 = edge_conn
                .query_row("SELECT COUNT(*) FROM edge_sync_mapping", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mapping_count, 1, "{} duplicated cloud sync mapping", edition.key());
        }
        assert_ne!(copied_ids[0], copied_ids[1], "editions must keep separate copy identities");

        let missing_root = root.join("missing-source");
        std::fs::create_dir_all(missing_root.join("projects/demo")).unwrap();
        let missing_db = missing_root.join("workbuddy.db");
        let conn = Connection::open(&missing_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, user_id TEXT, cwd TEXT, title TEXT,
                created_at INTEGER, updated_at INTEGER, deleted_at INTEGER);",
        )
        .unwrap();
        drop(conn);
        let missing_links = missing_root.join(".wb-switch/session-copy-links.json");
        assert!(copy_session_to_user_in(
            Edition::Domestic,
            "missing-session",
            "source-user",
            "destination-user",
            &missing_root,
            &missing_root.join("edge-sync-mapping.db"),
            &missing_root.join("backups"),
            &missing_links,
        )
        .is_err());
        assert!(!missing_links.exists(), "a missing source must not leave a copy link");

        let conn = Connection::open(&missing_db).unwrap();
        conn.execute(
            "INSERT INTO sessions VALUES (?1, 'source-user', 'C:/demo', 'source', 1, 1, NULL)",
            ["22222222-2222-4222-8222-222222222222"],
        )
        .unwrap();
        drop(conn);
        let broken_source_id = "22222222-2222-4222-8222-222222222222";
        let broken_source_jsonl = missing_root
            .join("projects/demo")
            .join(format!("{broken_source_id}.jsonl"));
        std::fs::write(&broken_source_jsonl, "original source body").unwrap();
        let retry_after_missing = copy_session_to_user_in(
            Edition::Domestic,
            broken_source_id,
            "source-user",
            "destination-user",
            &missing_root,
            &missing_root.join("edge-sync-mapping.db"),
            &missing_root.join("backups"),
            &missing_links,
        )
        .unwrap();
        assert_eq!(retry_after_missing["alreadyCopied"], false);
        assert!(missing_links.is_file(), "a missing source must not poison later copies");
        let broken_links = missing_root.join("broken-links.json");
        std::fs::write(&broken_links, "not valid JSON").unwrap();
        assert!(copy_session_to_user_in(
            Edition::Domestic,
            broken_source_id,
            "source-user",
            "destination-user",
            &missing_root,
            &missing_root.join("edge-sync-mapping.db"),
            &missing_root.join("backups"),
            &broken_links,
        )
        .is_err());
        assert_eq!(std::fs::read_to_string(&broken_links).unwrap(), "not valid JSON");
        assert_eq!(std::fs::read_to_string(broken_source_jsonl).unwrap(), "original source body");
        assert_eq!(std::fs::read_dir(missing_root.join("projects/demo")).unwrap().count(), 2);
        let unchanged_count: i64 = Connection::open(&missing_db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(unchanged_count, 2, "a corrupt index must not change the session database");

        let fail_root = root.join("failed-insert");
        let fail_data_dir = fail_root.join(".workbuddy");
        std::fs::create_dir_all(fail_data_dir.join("projects/demo")).unwrap();
        let fail_db = fail_data_dir.join("workbuddy.db");
        let conn = Connection::open(&fail_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, user_id TEXT CHECK (user_id <> 'destination-user'),
                cwd TEXT, title TEXT, created_at INTEGER, updated_at INTEGER, deleted_at INTEGER);
             INSERT INTO sessions VALUES (
                '33333333-3333-4333-8333-333333333333', 'source-user', 'C:/demo',
                'source', 1, 1, NULL);",
        )
        .unwrap();
        drop(conn);
        let fail_source = "33333333-3333-4333-8333-333333333333";
        std::fs::write(
            fail_data_dir.join("projects/demo").join(format!("{fail_source}.jsonl")),
            "synthetic body",
        )
        .unwrap();
        let fail_links = fail_root.join(".wb-switch/session-copy-links.json");
        assert!(copy_session_to_user_in(
            Edition::Domestic,
            fail_source,
            "source-user",
            "destination-user",
            &fail_data_dir,
            &fail_data_dir.join("edge-sync-mapping.db"),
            &fail_root.join("backups"),
            &fail_links,
        )
        .is_err());
        let failed_copy_count: i64 = Connection::open(fail_db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE user_id='destination-user'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(failed_copy_count, 0);
        let link_copies = std::fs::read_to_string(fail_links).unwrap();
        let link_copies: Value = serde_json::from_str(&link_copies).unwrap();
        assert_eq!(link_copies["copies"].as_array().unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn edge_sync_db_is_discovered_from_data_dir() {
        // 探测到的路径必须落在该档位数据目录里，且文件名以 edge-sync-mapping 开头
        for e in Edition::ALL {
            let p = edge_sync_db_path_for(e);
            assert!(
                p.starts_with(e.data_dir()),
                "{} 的映射库跑到了别的目录: {p:?}",
                e.label()
            );
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            assert!(name.starts_with("edge-sync-mapping"), "遇到非预期文件名 {name}");
            assert!(name.ends_with(".db") && !name.ends_with("-wal") && !name.ends_with("-shm"));
        }
    }

    #[test]
    fn shared_sessions_are_listed_for_every_account() {
        // 客户端侧栏条件是 `user_id = 我 OR user_id = '' OR user_id IS NULL`；
        // 我们的列表必须一致，否则走完「共享会话」后界面会显示"当前账号暂无会话"。
        let db = temp_db("list_shared");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, user_id TEXT, cwd TEXT, title TEXT,
                created_at INTEGER, updated_at INTEGER, deleted_at INTEGER);
             INSERT INTO sessions VALUES
                ('s-shared', '',    'C:/proj/a', '共享会话',   1, 10, NULL),
                ('s-mine',   'u-1', 'C:/proj/a', '我的会话',   1, 20, NULL),
                ('s-other',  'u-2', 'C:/proj/b', '别人的会话', 1, 30, NULL),
                ('s-null',   NULL,  'C:/proj/c', '空归属会话', 1, 35, NULL),
                ('s-gone',   '',    'C:/proj/a', '已删会话',   1, 40, 99);",
        )
        .unwrap();
        drop(conn);

        let listed = list_sessions_in(&db, "u-1");
        let titles: Vec<String> = listed
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["title"].as_str().unwrap_or("").to_string())
            .collect();
        for expect in ["共享会话", "我的会话", "空归属会话"] {
            assert!(titles.contains(&expect.to_string()), "{expect} 没被列出: {titles:?}");
        }
        assert!(!titles.contains(&"别人的会话".to_string()), "串了别人的会话: {titles:?}");
        assert!(!titles.contains(&"已删会话".to_string()), "已删会话不该列出: {titles:?}");

        let _ = std::fs::remove_file(&db);
    }

    fn temp_db(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "wb_switch_test_{}_{name}.db",
            uuid::Uuid::new_v4().simple()
        ))
    }

    #[test]
    fn share_sessions_clears_user_id_and_skips_claw() {
        let db = temp_db("share");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, user_id TEXT, cwd TEXT, title TEXT,
                created_at INTEGER, updated_at INTEGER, deleted_at INTEGER);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions VALUES ('s1','uid-a','F:\\Code\\api','t',1,1,NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions VALUES ('s2','uid-b','C:\\Users\\x\\WorkBuddy\\Claw','c',1,1,NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions VALUES ('s3','uid-a','F:\\Code\\api','deleted',1,1,999)",
            [],
        )
        .unwrap();
        drop(conn);

        let report = share_sessions_in(&db, "uid-b").unwrap();
        assert_eq!(report["shared"], 1, "只应共享未删除的非 Claw 会话: {report}");
        assert_eq!(report["skippedClaw"], 1, "Claw 应被跳过: {report}");

        let conn = Connection::open(&db).unwrap();
        let (s1, s2, s3): (String, String, String) = (
            conn.query_row("SELECT user_id FROM sessions WHERE id='s1'", [], |r| r.get(0))
                .unwrap(),
            conn.query_row("SELECT user_id FROM sessions WHERE id='s2'", [], |r| r.get(0))
                .unwrap(),
            conn.query_row("SELECT user_id FROM sessions WHERE id='s3'", [], |r| r.get(0))
                .unwrap(),
        );
        assert_eq!(s1, "", "普通会话应被置空");
        assert_eq!(s2, "uid-b", "Claw 会话归属应保持不动");
        assert_eq!(s3, "uid-a", "已删除的会话不该被动");
    }

    #[test]
    fn share_sessions_missing_db_is_err_not_panic() {
        let db = temp_db("share-missing");
        assert!(share_sessions_in(&db, "uid-b").is_err());
    }

    /// 切号后分组归属应跟到目标账号，但会话保持无主、绑定关系不得丢。
    /// 回归点：早期实现软删分组并清空 space_id，会导致侧栏分组整体消失。
    #[test]
    fn share_sessions_reassigns_space_owner_keeping_bindings() {
        let db = temp_db("share-spaces");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, user_id TEXT, cwd TEXT, title TEXT,
                created_at INTEGER, updated_at INTEGER, deleted_at INTEGER,
                space_id TEXT);
             CREATE TABLE spaces (
                id TEXT PRIMARY KEY, user_id TEXT NOT NULL, device_id TEXT NOT NULL,
                name TEXT NOT NULL, primary_folder_path TEXT, create_folder_path TEXT,
                pinned INTEGER NOT NULL DEFAULT 0, sort_order INTEGER,
                status TEXT NOT NULL DEFAULT 'active',
                transport TEXT NOT NULL DEFAULT 'local',
                conversation_origin TEXT, source_kind TEXT,
                deleted_at INTEGER NOT NULL DEFAULT -1,
                created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             INSERT INTO spaces VALUES
                ('sp1','uid-old','dev','proj',NULL,NULL,0,NULL,'active','local',NULL,'user',-1,1,1);
             INSERT INTO sessions VALUES ('s1','uid-old','C:/proj','t',1,1,NULL,'sp1');",
        )
        .unwrap();
        drop(conn);

        let report = share_sessions_in(&db, "uid-new").unwrap();
        assert_eq!(report["spacesReassigned"], 1, "分组应被改归属: {report}");

        let conn = Connection::open(&db).unwrap();
        let sess_uid: String = conn
            .query_row("SELECT user_id FROM sessions WHERE id='s1'", [], |r| r.get(0))
            .unwrap();
        let sess_space: String = conn
            .query_row("SELECT space_id FROM sessions WHERE id='s1'", [], |r| r.get(0))
            .unwrap();
        let space_uid: String = conn
            .query_row("SELECT user_id FROM spaces WHERE id='sp1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(sess_uid, "", "会话应保持无主，才能跨账号共享");
        assert_eq!(sess_space, "sp1", "分组绑定不能被清掉");
        assert_eq!(space_uid, "uid-new", "分组归属应跟到目标账号");
    }

    #[test]
    fn share_sessions_reassigns_cloud_mapping_to_target_account() {
        let db = temp_db("share-mapping");
        let edge_db = temp_db("share-edge-mapping");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY, user_id TEXT, cwd TEXT, title TEXT,
                created_at INTEGER, updated_at INTEGER, deleted_at INTEGER);
             INSERT INTO sessions VALUES
                ('s1','uid-old','C:/proj','普通会话',1,1,NULL),
                ('s2','uid-old','C:/Users/x/WorkBuddy/Claw','Claw 会话',1,1,NULL),
                ('s3','','C:/already/shared','已共享会话',1,1,NULL);",
        )
        .unwrap();
        drop(conn);

        let conn = Connection::open(&edge_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE edge_sync_mapping (
                session_id TEXT PRIMARY KEY,
                conversation_id TEXT,
                msg_channel TEXT,
                created_at INTEGER);
             INSERT INTO edge_sync_mapping VALUES
                ('s1','s1','convmsg:uid-old',1),
                ('s2','s2','convmsg:uid-old',1),
                ('s3','s3','convmsg:uid-old',1);",
        )
        .unwrap();
        drop(conn);

        let report = share_sessions_in_with_mapping(&db, "uid-new", Some(&edge_db)).unwrap();
        assert_eq!(report["shared"], 1, "只共享普通会话: {report}");
        assert_eq!(
            report["mappingReassigned"], 2,
            "普通会话（含已共享会话）的云端归属应切到目标账号: {report}"
        );

        let conn = Connection::open(&edge_db).unwrap();
        let s1: String = conn
            .query_row(
                "SELECT msg_channel FROM edge_sync_mapping WHERE session_id='s1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let s2: String = conn
            .query_row(
                "SELECT msg_channel FROM edge_sync_mapping WHERE session_id='s2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let s3: String = conn
            .query_row(
                "SELECT msg_channel FROM edge_sync_mapping WHERE session_id='s3'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(s1, "convmsg:uid-new");
        assert_eq!(s2, "convmsg:uid-old", "Claw 会话的云端归属不能被改动");
        assert_eq!(
            s3, "convmsg:uid-new",
            "已经共享的会话再次切号也要跟随目标账号"
        );

        let _ = std::fs::remove_file(db);
        let _ = std::fs::remove_file(edge_db);
    }

    #[test]
    fn reassign_edge_sync_mappings_handles_conversation_alias_and_missing_rows() {
        let edge_db = temp_db("mapping-alias");
        let conn = Connection::open(&edge_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE edge_sync_mapping (
                session_id TEXT PRIMARY KEY, conversation_id TEXT,
                msg_channel TEXT, created_at INTEGER);
             INSERT INTO edge_sync_mapping VALUES
                ('storage-id', 'public-conversation-id', 'convmsg:old', 1);",
        )
        .unwrap();
        drop(conn);

        let written = reassign_edge_sync_mappings(
            &edge_db,
            &["public-conversation-id".to_string(), "missing-id".to_string()],
            "uid-new",
        );
        assert_eq!(written, 2);

        let conn = Connection::open(&edge_db).unwrap();
        let old_row: String = conn
            .query_row(
                "SELECT msg_channel FROM edge_sync_mapping WHERE session_id='storage-id'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let inserted: String = conn
            .query_row(
                "SELECT msg_channel FROM edge_sync_mapping WHERE session_id='missing-id'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_row, "convmsg:uid-new");
        assert_eq!(inserted, "convmsg:uid-new");
        let _ = std::fs::remove_file(edge_db);
    }

    #[test]
    fn reassign_edge_sync_mappings_scales_to_large_shared_library() {
        let edge_db = temp_db("mapping-large");
        let mut conn = Connection::open(&edge_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE edge_sync_mapping (
                session_id TEXT PRIMARY KEY, conversation_id TEXT,
                msg_channel TEXT, created_at INTEGER);",
        )
        .unwrap();
        let tx = conn.transaction().unwrap();
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO edge_sync_mapping
                     (session_id, conversation_id, msg_channel, created_at)
                     VALUES (?1, ?2, 'convmsg:old', 1)",
                )
                .unwrap();
            for index in 0..1200 {
                let id = format!("bulk-{index:04}");
                insert.execute(rusqlite::params![&id, &id]).unwrap();
            }
        }
        tx.commit().unwrap();
        drop(conn);

        let ids: Vec<String> = (0..1200).map(|index| format!("bulk-{index:04}")).collect();
        assert_eq!(reassign_edge_sync_mappings(&edge_db, &ids, "uid-new"), 1200);
        let conn = Connection::open(&edge_db).unwrap();
        let updated: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM edge_sync_mapping WHERE msg_channel='convmsg:uid-new'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(updated, 1200);
        let _ = std::fs::remove_file(edge_db);
    }

    #[test]
    fn insert_session_copy_duplicates_row_with_target_uid() {
        let db = temp_db("sessions");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL,
                title TEXT,
                cwd TEXT,
                created_at INTEGER,
                updated_at INTEGER,
                deleted_at INTEGER,
                payload BLOB
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, user_id, title, cwd, created_at, updated_at, deleted_at, payload)
             VALUES ('src-1', 'uid-a', '旧标题', '/ws', 1000, 2000, NULL, x'DEADBEEF')",
            [],
        )
        .unwrap();

        insert_session_copy(&db, "new-uuid-1", "src-1", "uid-a", "uid-b").unwrap();

        let (id, user_id, title, deleted_at): (String, String, String, Option<i64>) = conn
            .query_row(
                "SELECT id, user_id, title, deleted_at FROM sessions WHERE id = 'new-uuid-1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(id, "new-uuid-1");
        assert_eq!(user_id, "uid-b");
        assert_eq!(title, "旧标题"); // 普通列原样保留
        assert_eq!(deleted_at, None); // deleted_at 置空

        // 源行保持不变
        let src_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE id = 'src-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(src_count, 1);
    }

    #[test]
    fn insert_session_copy_missing_source_is_noop() {
        let db = temp_db("noop");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, user_id TEXT, title TEXT, created_at INTEGER, updated_at INTEGER, deleted_at INTEGER);",
        )
        .unwrap();
        insert_session_copy(&db, "new-1", "missing", "uid-a", "uid-b").unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn insert_session_copy_missing_db_is_ok() {
        let db = temp_db("missing");
        // 不创建文件
        assert!(insert_session_copy(&db, "new-1", "src-1", "a", "b").is_ok());
    }

    #[test]
    fn insert_edge_sync_mapping_registers_channel() {
        let db = temp_db("edge");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE edge_sync_mapping (
                session_id TEXT,
                conversation_id TEXT,
                msg_channel TEXT,
                created_at INTEGER
            );",
        )
        .unwrap();
        assert!(insert_edge_sync_mapping(&db, "new-1", "uid-b"));
        let (sid, cid, channel): (String, String, String) = conn
            .query_row(
                "SELECT session_id, conversation_id, msg_channel FROM edge_sync_mapping",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(sid, "new-1");
        assert_eq!(cid, "new-1");
        assert_eq!(channel, "convmsg:uid-b");
    }

    #[test]
    fn insert_edge_sync_mapping_missing_table_false() {
        let db = temp_db("edge-no-table");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE other (x INTEGER);")
            .unwrap();
        assert!(!insert_edge_sync_mapping(&db, "new-1", "uid-b"));
    }

    #[test]
    fn session_display_title_prefers_custom_title() {
        assert_eq!(
            session_display_title(Some("自动标题".into()), Some("美团每日自动领券".into())),
            "美团每日自动领券"
        );
        assert_eq!(
            session_display_title(None, Some("美团每日自动领券".into())),
            "美团每日自动领券"
        );
        assert_eq!(
            session_display_title(Some("汉字详情页".into()), None),
            "汉字详情页"
        );
        assert_eq!(session_display_title(None, None), "(无标题)");
        assert_eq!(
            session_display_title(Some("  ".into()), Some("".into())),
            "(无标题)"
        );
    }

    #[test]
    fn claw_workspace_detected_by_folder_name() {
        assert!(is_claw_workspace("/Users/apple/WorkBuddy/Claw"));
        assert!(is_claw_workspace("/Users/apple/WorkBuddy/claw/"));
        assert!(is_claw_workspace(r"C:\Users\me\WorkBuddy\Claw"));
        assert!(!is_claw_workspace("/Users/apple/WorkBuddy/ClawBot"));
        assert!(!is_claw_workspace(
            "/Users/apple/Documents/AI-PROJECT/LetterTotTown"
        ));
    }
}
