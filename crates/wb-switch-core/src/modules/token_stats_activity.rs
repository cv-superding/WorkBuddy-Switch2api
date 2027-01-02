//! Sanitized local activity; no conversation text, tool arguments or credentials leave here.
use super::{
    activity_roots, files, ide_index_files, ide_request_timestamp, ide_request_usage, usage, Totals,
};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const SETTLE_MS: i64 = 8_000;
const RECENT_MS: i64 = 300_000;
pub const SOURCES: [&str; 4] = [
    "workbuddy",
    "workbuddy-ai",
    "codebuddy-cli",
    "codebuddy-ide",
];

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEvent {
    pub id: String,
    pub source: String,
    pub kind: String,
    pub at: i64,
    pub tokens: Option<u64>,
    pub scope: String,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyUsage {
    pub total: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub records: u64,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStatus {
    pub source: String,
    pub available: bool,
    pub active: usize,
    pub today_tokens: Option<u64>,
    pub today_usage: Option<DailyUsage>,
    pub usage_status: String,
    pub usage_errors: u64,
    pub last_usage_at: Option<i64>,
}

impl SourceStatus {
    fn update_usage(&mut self, report: Option<&Value>, day: &str) {
        self.today_usage = None;
        self.today_tokens = None;
        self.last_usage_at = report.and_then(|v| v.get("latestUsageAt")).and_then(Value::as_i64);
        self.usage_errors = report.and_then(|v| v.get("parseErrors")).and_then(Value::as_u64).unwrap_or(0);
        let daily = report.and_then(|v| v.get("daily")).and_then(Value::as_array)
            .and_then(|a| a.iter().find(|v| text(v, "key") == day));
        self.usage_status = if let Some(daily) = daily {
            let count = |key| daily.get(key).and_then(Value::as_u64).unwrap_or(0);
            self.today_usage = Some(DailyUsage {
                total: count("total"), input: count("input"), output: count("output"),
                cache_read: count("cacheRead"), cache_write: count("cacheWrite"), records: count("records"),
            });
            "ready"
        } else if self.usage_errors > 0 {
            "error"
        } else if report.and_then(|v| v.get("undatedRecords")).and_then(Value::as_u64).unwrap_or(0) > 0 {
            "undated"
        } else if self.last_usage_at.is_some() {
            self.today_usage = Some(DailyUsage::default());
            "idle"
        } else {
            "missing"
        }.into();
        self.today_tokens = self.today_usage.as_ref().map(|v| v.total);
    }
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub checked_at: i64,
    pub usage_updated_at: i64,
    pub usage_date: String,
    pub sources: Vec<SourceStatus>,
    pub recent: Vec<AgentEvent>,
    pub scan_errors: usize,
}

#[derive(Default)]
struct Projection {
    events: Vec<AgentEvent>,
    active: bool,
    at: i64,
    errors: usize,
    active_ids: HashSet<String>,
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn at(v: &Value) -> i64 {
    super::timestamp(v)
        .or_else(|| {
            chrono::DateTime::parse_from_rfc3339(v.get("timestamp")?.as_str()?)
                .ok()
                .map(|v| v.timestamp_millis())
        })
        .unwrap_or(0)
}

fn token_total(totals: &Totals) -> Option<u64> {
    (totals.records > 0).then(|| {
        totals
            .usage
            .input
            .saturating_add(totals.usage.output)
            .saturating_add(totals.usage.write)
    })
}

fn event(source: &str, turn: &str, kind: &str, at: i64, totals: &Totals) -> AgentEvent {
    AgentEvent {
        id: format!("{source}:{turn}"),
        source: source.into(),
        kind: kind.into(),
        at,
        tokens: token_total(totals),
        scope: "turn".into(),
    }
}

fn jsonl(path: &Path, source: &str) -> Option<Projection> {
    let file = std::fs::File::open(path).ok()?;
    let session = path.file_stem()?.to_str()?;
    let mut result = Projection::default();
    let mut totals = Totals::default();
    let mut turn = format!("{session}:0");
    let mut candidate = None;
    let mut explicit = false;
    for (index, line) in BufReader::new(file).split(b'\n').enumerate() {
        let line = line.ok()?;
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&line) else {
            result.errors += 1;
            candidate = None;
            continue;
        };
        let kind = text(&v, "type");
        let role = v
            .get("role")
            .and_then(Value::as_str)
            .or_else(|| v.pointer("/message/role").and_then(Value::as_str))
            .unwrap_or("");
        let time = at(&v);
        if (kind == "message" && role == "user") || kind == "user" {
            let tool_result = v
                .pointer("/message/content")
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(|b| text(b, "type") == "tool_result"));
            if !tool_result
                && v.pointer("/providerData/startsNewUserRequest")
                    .and_then(Value::as_bool)
                    != Some(false)
            {
                totals = Totals::default();
                turn = format!("{session}:{}:{index}", text(&v, "id"));
                explicit = false;
            }
            result.active = true;
            result.at = time;
            candidate = None;
        }
        if let Some(u) = usage(&v) {
            totals.add(u);
        }
        if matches!(kind, "function_call" | "function_call_result" | "reasoning") {
            result.active = true;
            result.at = time;
            candidate = None;
        }
        if kind == "acp-terminal-state" || (kind == "result" && !text(&v, "subtype").is_empty()) {
            explicit = true;
            candidate = None;
            result.active = false;
            let end = if kind == "result" {
                text(&v, "subtype")
            } else {
                text(&v, "stopReason")
            };
            let state = match end {
                "end_turn" | "success" => "complete",
                "cancelled" | "aborted" => "cancelled",
                _ => "error",
            };
            result
                .events
                .push(event(source, &turn, state, time, &totals));
        } else if (kind == "message" && role == "assistant") || kind == "assistant" {
            result.at = time;
            let stop = v
                .pointer("/message/stop_reason")
                .and_then(Value::as_str)
                .unwrap_or("");
            if stop == "end_turn" {
                explicit = true;
                result.active = false;
                result
                    .events
                    .push(event(source, &turn, "complete", time, &totals));
            } else if text(&v, "status") == "incomplete" {
                candidate = None;
                result.active = false;
                result
                    .events
                    .push(event(source, &turn, "error", time, &totals));
            } else if text(&v, "status") == "completed" {
                // A completed reply in old logs is not proof that the whole task finished.
                candidate = Some(event(source, &turn, "reply", time, &totals));
            }
        }
    }
    if !explicit {
        if let Some(candidate) = candidate {
            result.events.push(candidate);
        }
    }
    if result.events.len() > 32 {
        result.events.drain(..result.events.len() - 32);
    }
    Some(result)
}

fn ide(path: &Path) -> Option<Projection> {
    let v: Value = serde_json::from_reader(BufReader::new(std::fs::File::open(path).ok()?)).ok()?;
    let requests = v.get("requests")?.as_array()?;
    let mut result = Projection::default();
    for request in requests {
        let time = ide_request_timestamp(request).unwrap_or(0);
        let mut totals = Totals::default();
        if let Some(u) = ide_request_usage(request) {
            totals.add(u);
        }
        let fingerprint = if !text(request, "id").is_empty() {
            format!("{}:{time}", text(request, "id"))
        } else {
            format!(
                "{}:{time}",
                path.parent()
                    .and_then(Path::file_name)
                    .unwrap_or_default()
                    .to_string_lossy()
            )
        };
        let state = text(request, "state");
        if matches!(
            state,
            "complete" | "completed" | "error" | "failed" | "cancelled"
        ) {
            let kind = match state {
                "error" | "failed" => "error",
                "cancelled" => "cancelled",
                _ => "reply",
            };
            let mut e = event("codebuddy-ide", &fingerprint, kind, time, &totals);
            e.scope = "request".into();
            result.events.push(e);
        } else {
            result.active = true;
            result
                .active_ids
                .insert(format!("codebuddy-ide:{fingerprint}"));
        }
        result.at = time;
    }
    if result.events.len() > 32 {
        result.events.drain(..result.events.len() - 32);
    }
    Some(result)
}

struct Cached {
    stamp: (u64, SystemTime),
    changed_at: i64,
    source: String,
    projection: Projection,
}

pub struct AgentMonitor {
    started_at: i64,
    initialized: bool,
    entries: HashMap<PathBuf, Cached>,
    seen: HashMap<String, i64>,
    snapshot: Snapshot,
    stats_at: i64,
}

impl AgentMonitor {
    pub fn new(now: i64) -> Self {
        Self {
            started_at: now,
            initialized: false,
            entries: HashMap::new(),
            seen: HashMap::new(),
            snapshot: Snapshot::default(),
            stats_at: 0,
        }
    }

    pub fn poll(&mut self, now: i64) -> (Snapshot, Vec<AgentEvent>) {
        let (home, extension, _) = activity_roots();
        let roots = [
            home.join(".workbuddy/projects"),
            home.join(".workbuddy-ai/projects"),
            home.join(".codebuddy/projects"),
            extension,
        ];
        let mut paths = Vec::new();
        for (index, root) in roots.iter().enumerate() {
            let mut source_paths = Vec::new();
            if index == 3 {
                ide_index_files(root, &mut source_paths);
            } else {
                files(root, &mut source_paths);
            }
            paths.extend(source_paths.into_iter().map(|p| (p, SOURCES[index])));
        }
        self.scan(paths, now);
        if self.snapshot.sources.is_empty() {
            self.snapshot.sources = SOURCES
                .iter()
                .map(|s| SourceStatus {
                    source: (*s).into(),
                    ..Default::default()
                })
                .collect();
        }
        // Reuse cached report accounting, including IDE deduplication across account copies.
        let day = chrono::DateTime::from_timestamp_millis(now)
            .map(|v| v.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
            .unwrap_or_default();
        if self.stats_at == 0 || now - self.stats_at >= 30_000 || self.snapshot.usage_date != day {
            let stats = super::get_statistics(Some(7));
            for source in &mut self.snapshot.sources {
                let report = stats
                    .get("sources")
                    .and_then(Value::as_array)
                    .and_then(|a| a.iter().find(|v| text(v, "source") == source.source));
                source.update_usage(report, &day);
            }
            self.stats_at = now;
            self.snapshot.usage_updated_at = chrono::Utc::now().timestamp_millis();
            self.snapshot.usage_date = day;
        }
        let fresh = self.collect(now);
        for (index, source) in self.snapshot.sources.iter_mut().enumerate() {
            source.available = roots[index].is_dir();
            source.active = self
                .entries
                .values()
                .filter(|v| {
                    v.source == source.source
                        && v.projection.active
                        && now - v.projection.at < RECENT_MS
                })
                .count();
        }
        self.snapshot.checked_at = now;
        self.snapshot.scan_errors = self.entries.values().map(|v| v.projection.errors).sum();
        (self.snapshot.clone(), fresh)
    }

    fn scan(&mut self, paths: Vec<(PathBuf, &str)>, now: i64) {
        let present: HashSet<_> = paths.iter().map(|(p, _)| p.clone()).collect();
        self.entries.retain(|p, _| present.contains(p));
        for (path, source) in paths {
            let Ok(metadata) = path.metadata() else {
                continue;
            };
            let Ok(modified) = metadata.modified() else {
                continue;
            };
            let stamp = (metadata.len(), modified);
            if modified
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .is_some_and(|t| now - t.as_millis() as i64 > 86_400_000)
            {
                self.entries.remove(&path);
                continue;
            }
            if self.entries.get(&path).is_some_and(|c| c.stamp == stamp) {
                continue;
            }
            let projection = if source == "codebuddy-ide" {
                ide(&path)
            } else {
                jsonl(&path, source)
            };
            let Some(mut projection) = projection else {
                if let Some(cached) = self.entries.get_mut(&path) {
                    cached.projection.errors = 1;
                } else {
                    self.entries.insert(
                        path,
                        Cached {
                            stamp: (u64::MAX, modified),
                            changed_at: now,
                            source: source.into(),
                            projection: Projection {
                                errors: 1,
                                ..Default::default()
                            },
                        },
                    );
                }
                continue;
            };
            // IDE only records startedAt. A running request can finish much later.
            if let Some(previous) = self.entries.get(&path) {
                for event in &mut projection.events {
                    if previous.projection.active_ids.contains(&event.id) {
                        event.at = now;
                    }
                }
            }
            let stable = path
                .metadata()
                .ok()
                .is_some_and(|m| m.len() == stamp.0 && m.modified().ok() == Some(stamp.1));
            self.entries.insert(
                path,
                Cached {
                    stamp: if stable { stamp } else { (u64::MAX, modified) },
                    changed_at: now,
                    source: source.into(),
                    projection,
                },
            );
        }
    }

    fn collect(&mut self, now: i64) -> Vec<AgentEvent> {
        self.seen.retain(|_, at| *at >= now - 86_400_000);
        let mut fresh = Vec::new();
        for cached in self.entries.values_mut() {
            for e in &cached.projection.events {
                if e.kind == "reply"
                    && e.scope == "turn"
                    && now - cached.changed_at < SETTLE_MS
                    && self.initialized
                {
                    continue;
                }
                if e.kind == "reply" && e.at == cached.projection.at {
                    cached.projection.active = false;
                }
                if self
                    .seen
                    .insert(format!("{}:{}", e.id, e.kind), now)
                    .is_none()
                    && self.initialized
                    && e.at >= self.started_at
                    && now - e.at <= RECENT_MS
                {
                    fresh.push(e.clone());
                }
            }
        }
        self.initialized = true;
        fresh.sort_by_key(|e| e.at);
        self.snapshot.recent.extend(fresh.iter().cloned());
        self.snapshot
            .recent
            .sort_by_key(|e| std::cmp::Reverse(e.at));
        self.snapshot.recent.truncate(20);
        fresh
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture(lines: &[Value]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "pet-agent-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(
            &path,
            lines
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();
        path
    }
    #[test]
    fn usage_breakdown_preserves_cached_input_without_adding_it_twice() {
        let report = json!({"latestUsageAt":123, "daily":[{"key":"2027-01-02","total":115,"input":90,"output":20,"cacheRead":60,"cacheWrite":5,"records":2}]});
        let mut source = SourceStatus::default();
        source.update_usage(Some(&report), "2027-01-02");
        let usage = source.today_usage.as_ref().unwrap();
        assert_eq!(source.today_tokens, Some(115));
        assert_eq!(usage.input + usage.output + usage.cache_write, usage.total);
        assert_eq!(usage.cache_read, 60);
        assert_eq!(usage.records, 2);
        assert_eq!(source.usage_status, "ready");
    }

    #[test]
    fn historical_usage_is_zero_today_but_missing_or_unreadable_data_is_unknown() {
        let mut source = SourceStatus::default();
        for (report, status, total) in [
            (json!({"latestUsageAt":123,"daily":[]}), "idle", Some(0)),
            (json!({"daily":[],"filesScanned":1}), "missing", None),
            (json!({"latestUsageAt":123,"parseErrors":1,"daily":[]}), "error", None),
            (json!({"latestUsageAt":123,"undatedRecords":1,"daily":[]}), "undated", None),
        ] {
            source.update_usage(Some(&report), "2027-01-02");
            assert_eq!(source.usage_status, status);
            assert_eq!(source.today_tokens, total);
        }
        source.update_usage(None, "2027-01-02");
        assert_eq!(source.today_tokens, None);
        assert_eq!(source.last_usage_at, None);
        assert_eq!(source.usage_errors, 0);
    }

    #[test]
    fn usage_rollover_discards_yesterdays_totals_and_marks_partial_records() {
        let mut source = SourceStatus::default();
        let report = json!({"latestUsageAt":123,"daily":[{"key":"2027-01-02","total":42}],"parseErrors":1});
        source.update_usage(Some(&report), "2027-01-02");
        assert_eq!(source.today_tokens, Some(42));
        assert_eq!(source.usage_errors, 1);
        source.update_usage(Some(&json!({"latestUsageAt":123,"daily":[{"key":"2027-01-02","total":42}]})), "2027-01-03");
        assert_eq!(source.today_tokens, Some(0));
        assert_eq!(source.today_usage.as_ref().unwrap().input, 0);
    }

    #[test]
    fn terminal_sums_whole_turn_and_never_adds_cache_reads_twice() {
        let path = fixture(&[
            json!({"type":"message","role":"user","id":"u","timestamp":100}),
            json!({"type":"function_call","timestamp":200,"message":{"usage":{"input_tokens":30,"output_tokens":5,"cache_read_input_tokens":10,"cache_creation_input_tokens":2}}}),
            json!({"type":"message","role":"assistant","status":"completed","timestamp":300,"message":{"usage":{"input_tokens":20,"output_tokens":3}}}),
            json!({"type":"acp-terminal-state","stopReason":"end_turn","timestamp":301}),
        ]);
        let p = jsonl(&path, "workbuddy").unwrap();
        assert!(!p.active);
        assert_eq!(p.events.len(), 1);
        assert_eq!(p.events[0].kind, "complete");
        assert_eq!(p.events[0].tokens, Some(60));
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn tools_cancel_errors_and_partial_lines_are_not_success() {
        let path = fixture(&[
            json!({"type":"message","role":"assistant","status":"completed","timestamp":100}),
            json!({"type":"function_call","timestamp":101}),
        ]);
        assert!(jsonl(&path, "codebuddy-cli").unwrap().events.is_empty());
        std::fs::write(&path, "{\"type\":\"acp-terminal-state\",\"stopReason\":\"cancelled\",\"timestamp\":102}\n{\"type\":").unwrap();
        let p = jsonl(&path, "workbuddy").unwrap();
        assert_eq!(p.events[0].kind, "cancelled");
        assert_eq!(p.events[0].tokens, None);
        assert_eq!(p.errors, 1);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn baseline_is_silent_parallel_completions_are_once_and_new_turns_work() {
        let mut m = AgentMonitor::new(100);
        let projection = |turn: &str| Projection {
            events: vec![event(
                "workbuddy",
                turn,
                "complete",
                110,
                &Totals::default(),
            )],
            ..Default::default()
        };
        m.entries.insert(
            "a".into(),
            Cached {
                stamp: (0, SystemTime::now()),
                changed_at: 110,
                source: "workbuddy".into(),
                projection: projection("a"),
            },
        );
        assert!(m.collect(110).is_empty());
        m.entries.get_mut(Path::new("a")).unwrap().projection = projection("b");
        m.entries.insert(
            "b".into(),
            Cached {
                stamp: (0, SystemTime::now()),
                changed_at: 110,
                source: "workbuddy".into(),
                projection: projection("c"),
            },
        );
        assert_eq!(m.collect(120).len(), 2);
        assert!(m.collect(130).is_empty());
    }
    #[test]
    fn legacy_replies_wait_and_ide_copies_deduplicate() {
        let path = fixture(&[
            json!({"type":"message","role":"assistant","status":"completed","timestamp":120}),
        ]);
        let mut m = AgentMonitor::new(100);
        m.initialized = true;
        m.entries.insert(
            path.clone(),
            Cached {
                stamp: (0, SystemTime::now()),
                changed_at: 120,
                source: "workbuddy-ai".into(),
                projection: jsonl(&path, "workbuddy-ai").unwrap(),
            },
        );
        assert!(m.collect(121).is_empty());
        assert_eq!(m.collect(9000)[0].kind, "reply");
        std::fs::write(&path,json!({"requests":[{"state":"complete","startedAt":9500,"usage":{"inputTokens":20,"outputTokens":2}}]}).to_string()).unwrap();
        let a = ide(&path).unwrap();
        let b = ide(&path).unwrap();
        m.entries.clear();
        for (n, p) in [("a", a), ("b", b)] {
            m.entries.insert(
                n.into(),
                Cached {
                    stamp: (0, SystemTime::now()),
                    changed_at: 9500,
                    source: "codebuddy-ide".into(),
                    projection: p,
                },
            );
        }
        let fresh = m.collect(18000);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].scope, "request");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn tool_results_preserve_usage_and_the_next_user_turn_resets_it() {
        let path = fixture(&[
            json!({"type":"user","id":"first","timestamp":100}),
            json!({"type":"assistant","timestamp":110,"message":{"usage":{"input_tokens":20,"output_tokens":2}}}),
            json!({"type":"user","timestamp":120,"message":{"content":[{"type":"tool_result"}]}}),
            json!({"type":"message","role":"assistant","status":"completed","timestamp":130,"message":{"usage":{"input_tokens":30,"output_tokens":3}}}),
            json!({"type":"acp-terminal-state","stopReason":"end_turn","timestamp":140}),
            json!({"type":"user","id":"second","timestamp":150}),
            json!({"type":"message","role":"assistant","status":"completed","timestamp":160,"message":{"usage":{"input_tokens":10,"output_tokens":1}}}),
        ]);
        let p = jsonl(&path, "codebuddy-cli").unwrap();
        assert_eq!(p.events.len(), 2);
        assert_eq!(
            (p.events[0].kind.as_str(), p.events[0].tokens),
            ("complete", Some(55))
        );
        assert_eq!(
            (p.events[1].kind.as_str(), p.events[1].tokens),
            ("reply", Some(11))
        );
        assert_ne!(p.events[0].id, p.events[1].id);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn ide_running_request_finishes_at_observation_and_stays_deduplicated() {
        let path = fixture(&[]);
        let mut m = AgentMonitor::new(1_000_000);
        std::fs::write(
            &path,
            json!({"requests":[{"id":"slow","state":"running","startedAt":100}]}).to_string(),
        )
        .unwrap();
        m.scan(vec![(path.clone(), "codebuddy-ide")], 1_000_000);
        assert!(m.collect(1_000_000).is_empty());
        std::fs::write(&path,json!({"requests":[{"id":"slow","state":"complete","startedAt":100,"usage":{"inputTokens":20,"outputTokens":3}}]}).to_string()).unwrap();
        m.scan(vec![(path.clone(), "codebuddy-ide")], 1_010_000);
        let fresh = m.collect(1_010_000);
        assert_eq!(fresh.len(), 1);
        assert_eq!((fresh[0].at, fresh[0].tokens), (1_010_000, Some(23)));
        assert_eq!(fresh[0].kind, "reply");
        assert!(m.collect(1_020_000).is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn malformed_ide_index_is_reported_and_recovers() {
        let path = fixture(&[]);
        let mut m = AgentMonitor::new(100);
        std::fs::write(&path, "{").unwrap();
        m.scan(vec![(path.clone(), "codebuddy-ide")], 100);
        assert_eq!(m.entries[&path].projection.errors, 1);
        std::fs::write(&path, "{\"requests\":[]}").unwrap();
        m.scan(vec![(path.clone(), "codebuddy-ide")], 200);
        assert_eq!(m.entries[&path].projection.errors, 0);
        std::fs::remove_file(path).unwrap();
    }
}
