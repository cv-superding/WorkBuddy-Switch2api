//! 模型免费额度超限状态解析。
//!
//! 从 FinalStop hook 捕获的客户端 429 事件中解析「模型 + 恢复时间」，
//! 增量扫描 `hook-events.jsonl` 并缓存到 `rate_limit_state.json`，供账号卡片展示免费额度角标。
//! 只读本地日志，不解密凭据、不修改客户端。

use chrono::{FixedOffset, NaiveDateTime, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::config;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RateLimitEntry {
    pub model: String,
    pub reset_at: i64,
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

fn state_path() -> std::path::PathBuf {
    config::home_dir().join(".wb-switch").join("rate_limit_state.json")
}

fn events_path() -> std::path::PathBuf {
    config::home_dir().join(".wb-switch").join("hook-events.jsonl")
}

fn parse_reset(text: &str) -> Option<i64> {
    let seg = text.trim_start();
    // 先按字节检查 19 个 ASCII 位置再切片，避免非 ASCII 恢复时间落在多字节字符中间导致 panic。
    let head = seg.as_bytes().get(..19)?;
    if head[4] != b'-' || head[7] != b'-' || head[10] != b' ' || head[13] != b':' || head[16] != b':' {
        return None;
    }
    if !head.iter().all(|c| c.is_ascii_digit() || *c == b'-' || *c == b' ' || *c == b':') {
        return None;
    }
    let seg = std::str::from_utf8(head).ok()?;
    let naive = NaiveDateTime::parse_from_str(seg, "%Y-%m-%d %H:%M:%S").ok()?;
    let tz = FixedOffset::east_opt(8 * 3600)?;
    tz.from_local_datetime(&naive).single().map(|dt| dt.timestamp_millis())
}

fn parse_line(line: &str) -> Option<RateLimitEntry> {
    let v: Value = serde_json::from_str(line).ok()?;
    let msg = v.get("last_assistant_message")?.as_str()?;
    if !msg.starts_with("429 ") || !msg.contains("超出频率限制") {
        return None;
    }
    let rest = msg.split_once("将在")?.1;
    let clock = rest.split_once("重置")?.0.trim();
    let reset_at = parse_reset(clock)?;
    let model = v.get("model").and_then(|m| m.as_str()).unwrap_or("").to_string();
    if model.is_empty() {
        return None;
    }
    Some(RateLimitEntry { model, reset_at })
}

/// 增量扫描 hook-events.jsonl，返回仍在恢复窗口内的模型限流条目（按模型去重取最新）。
pub fn active_limits() -> Vec<RateLimitEntry> {
    let now = chrono::Utc::now().timestamp_millis();
    let mut state = std::fs::read_to_string(state_path())
        .ok()
        .and_then(|s| serde_json::from_str::<State>(&s).ok())
        .unwrap_or_default();
    // 状态被前端定期轮询；没有变化就不重写，避免每次轮询都落盘。
    let mut dirty = false;

    if let Ok(meta) = std::fs::metadata(events_path()) {
        let len = meta.len();
        if len < state.offset {
            state.offset = 0;
            state.events.clear();
            dirty = true;
        }
        if len > state.offset {
            if let Ok(file) = std::fs::File::open(events_path()) {
                use std::io::{BufRead, BufReader, Seek, SeekFrom};
                let mut reader = BufReader::new(file);
                if reader.seek(SeekFrom::Start(state.offset)).is_ok() {
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) => break,
                            Ok(_) => {
                                if let Some(entry) = parse_line(&line) {
                                    state.events.retain(|e| e.model != entry.model);
                                    state.events.push(entry);
                                    state.last_event_at = now;
                                    dirty = true;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let new_offset = reader.stream_position().unwrap_or(state.offset);
                    if new_offset != state.offset {
                        state.offset = new_offset;
                        dirty = true;
                    }
                }
            }
        }
    }

    let before = state.events.len();
    state.events.retain(|e| e.reset_at > now);
    if state.events.len() != before {
        dirty = true;
    }
    if dirty {
        if let Ok(text) = serde_json::to_string_pretty(&state) {
            let _ = config::atomic_write(&state_path(), &text);
        }
    }
    state.events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_429_event_with_china_reset_time() {
        let line = r#"{"model":"hy4-pro","last_assistant_message":"429 模型 hy4-pro 超出频率限制，将在 2026-12-26 10:30:00 重置，请稍后重试"}"#;
        let entry = parse_line(line).expect("should parse the reset time");
        assert_eq!(entry.model, "hy4-pro");
        assert_eq!(entry.reset_at, 1_798_252_200_000i64);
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
}
