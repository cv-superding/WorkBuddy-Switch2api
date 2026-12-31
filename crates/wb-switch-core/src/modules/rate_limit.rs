//! 模型限额提示解析。
//!
//! 从 FinalStop hook 捕获的客户端 429 事件中解析“模型 + 恢复时间”，供账号卡片展示。
//! 只有事件明确携带账号 UID 和版本时才能归属到账号；旧日志和旧缓存缺少身份字段时
//! 保留为“未确认”，绝不会按当前登录账号猜测。

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use chrono::{FixedOffset, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::config;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitEntry {
    pub model: String,
    /// 兼容旧缓存中的 `reset_at`，新缓存使用 `resetAt`。
    #[serde(alias = "reset_at")]
    pub reset_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    /// 由同时存在的 UID 与合法版本推导，不从缓存里的布尔值单独信任。
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    last_event_at: i64,
    #[serde(default)]
    events: Vec<RateLimitEntry>,
}

fn state_path() -> PathBuf {
    config::home_dir()
        .join(".wb-switch")
        .join("rate_limit_state.json")
}

fn events_path() -> PathBuf {
    config::home_dir()
        .join(".wb-switch")
        .join("hook-events.jsonl")
}

fn scan_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Serialize the read/scan/write cycle across processes as well as in-process threads.
/// If a platform does not support advisory file locks, the process mutex still protects
/// concurrent callers and the scan continues without discarding any records.
fn acquire_scan_file_lock(state_file: &Path) -> Option<std::fs::File> {
    let lock_file = state_file.with_extension("lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(lock_file)
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => return Some(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return None,
        }
    }
}

fn parse_reset(text: &str) -> Option<i64> {
    let seg = text.trim_start();
    // 先按字节检查 19 个 ASCII 位置再切片，避免非 ASCII 恢复时间落在多字节字符中间导致 panic。
    let head = seg.as_bytes().get(..19)?;
    if head[4] != b'-'
        || head[7] != b'-'
        || head[10] != b' '
        || head[13] != b':'
        || head[16] != b':'
    {
        return None;
    }
    if !head
        .iter()
        .all(|c| c.is_ascii_digit() || *c == b'-' || *c == b' ' || *c == b':')
    {
        return None;
    }
    let seg = std::str::from_utf8(head).ok()?;
    let naive = NaiveDateTime::parse_from_str(seg, "%Y-%m-%d %H:%M:%S").ok()?;
    let tz = FixedOffset::east_opt(8 * 3600)?;
    tz.from_local_datetime(&naive)
        .single()
        .map(|dt| dt.timestamp_millis())
}

fn explicit_string(value: &Value, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        let text = value.get(*name)?.as_str()?.trim();
        (!text.is_empty()).then(|| text.to_string())
    })
}

impl RateLimitEntry {
    /// 身份必须来自事件本身。旧记录中的 `confirmed=true` 也不能替代 UID 和版本。
    fn normalize(&mut self) -> bool {
        let before = self.clone();
        self.model = self.model.trim().to_string();
        self.uid = self
            .uid
            .take()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self.edition = self
            .edition
            .take()
            .map(|value| value.trim().to_string())
            .filter(|value| matches!(value.as_str(), "domestic" | "international"));
        self.confirmed = self.uid.is_some() && self.edition.is_some();
        *self != before
    }

    fn same_source(&self, other: &Self) -> bool {
        self.model == other.model
            && self.confirmed == other.confirmed
            && self.uid == other.uid
            && self.edition == other.edition
    }
}

fn parse_line(line: &str) -> Option<RateLimitEntry> {
    let value: Value = serde_json::from_str(line).ok()?;
    let message = value.get("last_assistant_message")?.as_str()?;
    if !message.starts_with("429 ") || !message.contains("超出频率限制") {
        return None;
    }
    let rest = message.split_once("将在")?.1;
    let clock = rest.split_once("重置")?.0.trim();
    let reset_at = parse_reset(clock)?;
    let model = value.get("model")?.as_str()?.trim();
    if model.is_empty() {
        return None;
    }

    // 只接受事件顶层明确写出的身份。当前账号、账号列表和模型名称都不作为归属依据。
    let uid = explicit_string(&value, &["uid", "accountUid", "account_uid"]);
    let edition = explicit_string(&value, &["edition", "clientEdition", "client_edition"]);
    let mut entry = RateLimitEntry {
        model: model.to_string(),
        reset_at,
        uid,
        edition,
        confirmed: false,
    };
    entry.normalize();
    Some(entry)
}

fn normalize_state(state: &mut State) -> bool {
    let mut dirty = false;
    for event in &mut state.events {
        dirty |= event.normalize();
    }
    dirty
}

fn upsert(events: &mut Vec<RateLimitEntry>, entry: RateLimitEntry) {
    events.retain(|existing| !existing.same_source(&entry));
    events.push(entry);
}

fn load_state(path: &Path) -> (State, bool) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return (State::default(), false);
    };
    match serde_json::from_str::<State>(&text) {
        Ok(mut state) => {
            let dirty = normalize_state(&mut state);
            (state, dirty)
        }
        Err(_) => (State::default(), true),
    }
}

fn scan_events(path: &Path, state: &mut State) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    let mut dirty = false;
    if meta.len() < state.offset {
        state.offset = 0;
        state.events.clear();
        dirty = true;
    }
    if meta.len() <= state.offset {
        return dirty;
    }

    let Ok(file) = std::fs::File::open(path) else {
        return dirty;
    };
    let mut reader = std::io::BufReader::new(file);
    if std::io::Seek::seek(&mut reader, std::io::SeekFrom::Start(state.offset)).is_err() {
        return dirty;
    }

    let mut position = state.offset;
    loop {
        let mut bytes = Vec::new();
        let Ok(read) = std::io::BufRead::read_until(&mut reader, b'\n', &mut bytes) else {
            break;
        };
        if read == 0 {
            break;
        }
        // JSONL 写入可能只完成了半行。没有换行时不推进 offset，等下一次轮询读到完整行。
        if !bytes.ends_with(b"\n") {
            break;
        }
        let Some(next) = position.checked_add(read as u64) else {
            break;
        };
        position = next;
        dirty = true;
        let line = String::from_utf8_lossy(&bytes);
        if let Some(entry) = parse_line(line.trim_end()) {
            state.last_event_at = entry.reset_at;
            upsert(&mut state.events, entry);
        }
    }
    state.offset = position;
    dirty
}

fn active_limits_at(state_file: &Path, events_file: &Path, now: i64) -> Vec<RateLimitEntry> {
    let _guard = scan_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let _file_guard = acquire_scan_file_lock(state_file);
    let (mut state, mut dirty) = load_state(state_file);
    dirty |= scan_events(events_file, &mut state);

    let before = state.events.len();
    state.events.retain(|entry| entry.reset_at > now);
    dirty |= state.events.len() != before;
    if dirty {
        if let Ok(text) = serde_json::to_string_pretty(&state) {
            let _ = config::atomic_write(state_file, &text);
        }
    }

    state.events.sort_by(|left, right| {
        left.reset_at
            .cmp(&right.reset_at)
            .then_with(|| left.model.cmp(&right.model))
            .then_with(|| left.edition.cmp(&right.edition))
            .then_with(|| left.uid.cmp(&right.uid))
    });
    state.events
}

/// 增量扫描 hook-events.jsonl，返回恢复窗口内的提示。
///
/// 确认归属的条目按 `uid + edition + model` 独立保留，不会因切换账号而丢失或串号。
/// 缺少明确身份的旧事件保留为未确认条目，界面不得把它显示在某一个账号上。
pub fn active_limits() -> Vec<RateLimitEntry> {
    active_limits_at(
        &state_path(),
        &events_path(),
        chrono::Utc::now().timestamp_millis(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        sync::{
            atomic::{AtomicU64, Ordering},
            Arc, Barrier,
        },
        thread,
    };

    const RESET_AT_MS: i64 = 1_798_252_200_000;
    const BEFORE_RESET: i64 = 1_798_000_000_000;
    static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "wb-switch-rate-limit-{name}-{}-{sequence}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create isolated temp directory");
            Self(path)
        }

        fn state(&self) -> PathBuf {
            self.0.join("rate_limit_state.json")
        }

        fn events(&self) -> PathBuf {
            self.0.join("hook-events.jsonl")
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn event(model: &str, identity: &str) -> String {
        format!(
            r#"{{{}"model":"{model}","last_assistant_message":"429 模型 {model} 超出频率限制，将在 2026-12-26 10:30:00 重置，请稍后重试"}}"#,
            identity
        )
    }

    #[test]
    fn parses_429_event_with_china_reset_time() {
        let line = event("hy4-pro", "");
        let entry = parse_line(&line).expect("should parse the reset time");
        assert_eq!(entry.model, "hy4-pro");
        assert_eq!(entry.reset_at, RESET_AT_MS);
        assert!(!entry.confirmed);
        assert_eq!(entry.uid, None);
        assert_eq!(entry.edition, None);
    }

    #[test]
    fn ignores_unrelated_or_malformed_events_without_panicking() {
        for line in [
            r#"{"model":"hy4-pro","last_assistant_message":"401 登录已失效"}"#,
            r#"{"model":"hy4-pro","last_assistant_message":"429 模型 hy4-pro 超出频率限制，将在 未知时刻 重置"}"#,
            r#"{"model":"hy4-pro","last_assistant_message":"429 模型 hy4-pro 超出频率限制，将在 二〇二六年十二月二十六日 重置"}"#,
            r#"{"last_assistant_message":"429 模型 hy4-pro 超出频率限制，将在 2026-12-26 10:30:00 重置"}"#,
            "not json",
        ] {
            assert!(parse_line(line).is_none(), "line: {line}");
        }
    }

    #[test]
    fn requires_explicit_identity_and_keeps_domestic_and_international_separate() {
        let attributed = event(
            "hy4-pro",
            r#""uid":"same-uid","account_uid":"ignored","edition":"domestic","clientEdition":"international","#,
        );
        let entry = parse_line(&attributed).expect("attributed event");
        assert!(entry.confirmed);
        assert_eq!(entry.uid.as_deref(), Some("same-uid"));
        assert_eq!(entry.edition.as_deref(), Some("domestic"));

        let temp = TempDir::new("editions");
        let lines = [
            event("hy4-pro", r#""uid":"same-uid","edition":"domestic","#),
            event("hy4-pro", r#""uid":"same-uid","edition":"international","#),
            event("hy4-pro", r#""uid":"other-uid","edition":"domestic","#),
            event("hy4-pro", ""),
        ];
        fs::write(temp.events(), lines.join("\n") + "\n").unwrap();
        let active = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(active.len(), 4);
        assert_eq!(active.iter().filter(|entry| entry.confirmed).count(), 3);
        assert!(active.iter().any(|entry| {
            entry.uid.as_deref() == Some("same-uid")
                && entry.edition.as_deref() == Some("international")
        }));
        assert!(active.iter().any(|entry| !entry.confirmed));

        // 第二次轮询不会因已读 offset 丢掉任何归属条目。
        let again = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(again, active);
    }

    #[test]
    fn legacy_cached_record_stays_unconfirmed_and_cannot_claim_an_account() {
        let temp = TempDir::new("legacy-cache");
        let legacy = serde_json::json!({
            "offset": 0,
            "events": [{
                "model": "legacy-model",
                "reset_at": RESET_AT_MS,
                "confirmed": true
            }]
        });
        fs::write(temp.state(), serde_json::to_string(&legacy).unwrap()).unwrap();

        let active = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(active.len(), 1);
        assert!(!active[0].confirmed);
        assert_eq!(active[0].uid, None);
        assert_eq!(active[0].edition, None);
    }

    #[test]
    fn serialized_entries_use_the_frontend_contract() {
        let entry = RateLimitEntry {
            model: "model".to_string(),
            reset_at: RESET_AT_MS,
            uid: Some("uid".to_string()),
            edition: Some("international".to_string()),
            confirmed: true,
        };
        let json = serde_json::to_value(entry).unwrap();
        assert_eq!(json["resetAt"], RESET_AT_MS);
        assert_eq!(json["uid"], "uid");
        assert_eq!(json["edition"], "international");
        assert_eq!(json["confirmed"], true);
        assert!(json.get("reset_at").is_none());
    }

    #[test]
    fn partial_jsonl_line_does_not_advance_offset_until_complete() {
        let temp = TempDir::new("partial");
        let first = event("first-model", r#""uid":"u1","edition":"domestic","#) + "\n";
        let second = event("second-model", r#""uid":"u2","edition":"domestic","#);
        let split = second
            .char_indices()
            .map(|(index, _)| index)
            .min_by_key(|index| index.abs_diff(second.len() / 2))
            .unwrap();
        fs::write(temp.events(), format!("{first}{}", &second[..split])).unwrap();

        let active = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(active.len(), 1);
        let cached: State =
            serde_json::from_str(&fs::read_to_string(temp.state()).unwrap()).unwrap();
        assert_eq!(cached.offset, first.len() as u64);

        use std::io::Write;
        fs::OpenOptions::new()
            .append(true)
            .open(temp.events())
            .unwrap()
            .write_all(format!("{}\n", &second[split..]).as_bytes())
            .unwrap();
        let completed = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(completed.len(), 2);
    }

    #[test]
    fn expired_entries_are_removed_but_live_entries_survive_switches() {
        let temp = TempDir::new("expiry");
        let lines = [
            event("kept", r#""uid":"first","edition":"domestic","#),
            event("also-kept", r#""uid":"second","edition":"domestic","#),
        ];
        fs::write(temp.events(), lines.join("\n") + "\n").unwrap();
        let live = active_limits_at(&temp.state(), &temp.events(), BEFORE_RESET);
        assert_eq!(live.len(), 2);
        let expired = active_limits_at(&temp.state(), &temp.events(), RESET_AT_MS + 1);
        assert!(expired.is_empty());
    }

    #[test]
    fn concurrent_polls_share_one_consistent_state() {
        let temp = TempDir::new("concurrent");
        let lines: Vec<String> = (0..12)
            .map(|index| {
                event(
                    &format!("model-{index}"),
                    &format!(r#""uid":"user-{index}","edition":"domestic","#),
                )
            })
            .collect();
        fs::write(temp.events(), lines.join("\n") + "\n").unwrap();
        let barrier = Arc::new(Barrier::new(8));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let state = temp.state();
                let events = temp.events();
                thread::spawn(move || {
                    barrier.wait();
                    active_limits_at(&state, &events, BEFORE_RESET)
                })
            })
            .collect();
        for handle in handles {
            let result = handle.join().expect("poll thread");
            assert_eq!(result.len(), 12);
        }
        let cached: State =
            serde_json::from_str(&fs::read_to_string(temp.state()).unwrap()).unwrap();
        assert_eq!(cached.events.len(), 12);
    }
}
