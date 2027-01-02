//! Reuse the usage projection of unchanged session files across scans and launches.
//! Never persist message bodies, arguments, or provider payloads. Source file
//! locations are stored as opaque keys rather than absolute paths.

use super::{
    ide_request_fingerprint, ide_request_timestamp, ide_request_usage, model, non_empty_text,
    record_project, timestamp, usage, Usage,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

#[derive(Deserialize, Serialize)]
pub(super) struct Record {
    pub usage: Usage,
    pub timestamp: Option<i64>,
    pub model: String,
    pub project: String,
}

#[derive(Deserialize, Serialize)]
pub(super) struct IdeRecord {
    pub usage: Usage,
    pub timestamp: Option<i64>,
    pub fingerprint: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Projection {
    pub records: Vec<Record>,
    pub title: Option<String>,
    pub summary: Option<String>,
    pub parse_errors: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ide_records: Option<Vec<IdeRecord>>,
}

#[derive(PartialEq, Eq, Deserialize, Serialize)]
struct Stamp {
    length: u64,
    modified_seconds: u64,
    modified_nanos: u32,
}

impl Stamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = path.metadata().ok()?;
        let modified = metadata
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some(Self {
            length: metadata.len(),
            modified_seconds: modified.as_secs(),
            modified_nanos: modified.subsec_nanos(),
        })
    }
}

#[derive(Deserialize, Serialize)]
struct Entry {
    stamp: Stamp,
    projection: Projection,
}

#[derive(Deserialize, Serialize)]
struct Saved {
    version: u32,
    entries: HashMap<String, Entry>,
}

#[derive(Serialize)]
struct SavedRef<'a> {
    version: u32,
    entries: &'a HashMap<String, Entry>,
}

#[derive(Default)]
pub(super) struct ScanCache {
    path: Option<PathBuf>,
    entries: HashMap<String, Entry>,
    seen: HashSet<String>,
    dirty: bool,
    #[cfg(test)]
    pub reads: usize,
}

pub(super) fn shared() -> &'static Mutex<ScanCache> {
    static CACHE: OnceLock<Mutex<ScanCache>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

impl ScanCache {
    pub fn begin(&mut self, path: PathBuf) {
        if self.path.as_ref() != Some(&path) {
            self.entries = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Saved>(&text).ok())
                .filter(|saved| saved.version == 1)
                .map(|saved| saved.entries)
                .unwrap_or_default();
            self.path = Some(path);
            self.dirty = false;
        }
        self.seen.clear();
    }

    pub fn finish(&mut self) {
        let previous = self.entries.len();
        self.entries.retain(|key, _| self.seen.contains(key));
        self.dirty |= previous != self.entries.len();
        if !self.dirty {
            return;
        }
        let Some(path) = &self.path else { return };
        let saved = SavedRef {
            version: 1,
            entries: &self.entries,
        };
        if let (Some(parent), Ok(text)) = (path.parent(), serde_json::to_string(&saved)) {
            if std::fs::create_dir_all(parent).is_ok()
                && crate::modules::config::atomic_write(path, &text).is_ok()
            {
                self.dirty = false;
            }
        }
    }

    pub fn read(&mut self, path: &Path) -> Option<&Projection> {
        self.read_kind(path, false)
    }

    pub fn read_ide(&mut self, path: &Path) -> Option<&Projection> {
        self.read_kind(path, true)
    }

    fn read_kind(&mut self, path: &Path, ide: bool) -> Option<&Projection> {
        let stamp = Stamp::read(path)?;
        // A stable opaque key lets restarts reuse projections without persisting
        // the user's home directory or encoded absolute project paths.
        let key = uuid::Uuid::new_v5(
            &uuid::Uuid::NAMESPACE_OID,
            path.as_os_str().as_encoded_bytes(),
        )
        .to_string();
        self.seen.insert(key.clone());
        let unchanged = self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.stamp == stamp);
        if !unchanged {
            let file = std::fs::File::open(path).ok()?;
            #[cfg(test)]
            {
                self.reads += 1;
            }
            let mut projection = Projection::default();
            if ide {
                let value = serde_json::from_reader::<_, serde_json::Value>(file);
                match value {
                    Ok(value) => {
                        let records = value
                            .get("requests")
                            .and_then(serde_json::Value::as_array)
                            .map(|requests| {
                                requests
                                    .iter()
                                    .filter_map(|request| {
                                        let usage = ide_request_usage(request)?;
                                        let timestamp = ide_request_timestamp(request);
                                        Some(IdeRecord {
                                            usage,
                                            timestamp,
                                            fingerprint: ide_request_fingerprint(
                                                request, &usage, timestamp,
                                            ),
                                        })
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        projection.ide_records = Some(records);
                    }
                    Err(_) => projection.parse_errors = 1,
                }
            } else {
                for line in BufReader::new(file).lines() {
                    let Ok(line) = line else {
                        projection.parse_errors = projection.parse_errors.saturating_add(1);
                        continue;
                    };
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                        projection.parse_errors = projection.parse_errors.saturating_add(1);
                        continue;
                    };
                    if let Some(title) = non_empty_text(value.get("aiTitle")) {
                        projection.title = Some(title);
                    }
                    if let Some(summary) = non_empty_text(value.get("summary")) {
                        projection.summary = Some(summary);
                    }
                    if let Some(usage) = usage(&value) {
                        projection.records.push(Record {
                            usage,
                            timestamp: timestamp(&value),
                            model: model(&value),
                            project: record_project(&value, ""),
                        });
                    }
                }
            }
            // A writer may have appended a turn while it was being read. The
            // next scan must reread it rather than reuse a partial projection.
            let stable = Stamp::read(path).as_ref() == Some(&stamp);
            self.entries
                .insert(key.clone(), Entry { stamp, projection });
            self.dirty = true;
            if !stable {
                // Guarantee a miss next time while keeping this scan's usage.
                self.entries.get_mut(&key)?.stamp.modified_nanos = u32::MAX;
            }
        }
        self.entries.get(&key).map(|entry| &entry.projection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ide_requests_are_projected_once_without_copying_request_bodies() {
        let root = std::env::temp_dir().join(format!(
            "wb-ide-cache-{}-{}",
            std::process::id(),
            crate::modules::config::now_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("index.json");
        let cache_file = root.join("cache.json");
        std::fs::write(
            &path,
            serde_json::json!({ "requests": [{
            "id": "a", "startedAt": 123, "prompt": "PRIVATE-IDE-PROMPT",
            "usage": { "inputTokens": 20, "outputTokens": 2 }
        }] })
            .to_string(),
        )
        .unwrap();
        let mut cache = ScanCache::default();
        cache.begin(cache_file.clone());
        let projected = cache.read_ide(&path).unwrap().ide_records.as_ref().unwrap();
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].timestamp, Some(123));
        assert_eq!(projected[0].usage.output, 2);
        assert!(projected[0].fingerprint.is_some());
        cache.read_ide(&path).unwrap();
        assert_eq!(
            cache.reads, 1,
            "duplicate grouping and aggregation must share one parse"
        );
        cache.finish();
        let saved = std::fs::read_to_string(cache_file).unwrap();
        assert!(!saved.contains("PRIVATE-IDE-PROMPT"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unchanged_files_survive_restart_and_changed_files_are_reparsed() {
        let root = std::env::temp_dir().join(format!(
            "wb-token-cache-{}-{}",
            std::process::id(),
            crate::modules::config::now_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let session = root.join("session.jsonl");
        let cache_file = root.join("cache.json");
        let value = serde_json::json!({
            "timestamp": 123, "cwd": "/private/account/project",
            "message": { "content": "PRIVATE-PROMPT", "usage": { "input_tokens": 20 } },
            "providerData": { "token": "PRIVATE-TOKEN" }
        });
        std::fs::write(&session, format!("{value}\ninvalid\n")).unwrap();
        let mut first = ScanCache::default();
        first.begin(cache_file.clone());
        let projection = first.read(&session).unwrap();
        assert_eq!(projection.records[0].usage.input, 20);
        assert_eq!(projection.parse_errors, 1);
        first.finish();
        assert_eq!(first.reads, 1);

        let saved = std::fs::read_to_string(&cache_file).unwrap();
        assert!(!saved.contains("PRIVATE-PROMPT"));
        assert!(!saved.contains("PRIVATE-TOKEN"));
        assert!(!saved.contains("/private/account"));
        assert!(!saved.contains(&session.to_string_lossy().to_string()));

        let mut restarted = ScanCache::default();
        restarted.begin(cache_file.clone());
        assert_eq!(
            restarted.read(&session).unwrap().records[0].timestamp,
            Some(123)
        );
        assert_eq!(
            restarted.reads, 0,
            "an unchanged session must not be opened again"
        );
        std::fs::write(&session, format!("{value}\n{value}\n")).unwrap();
        assert_eq!(restarted.read(&session).unwrap().records.len(), 2);
        assert_eq!(restarted.reads, 1);
        restarted.finish();

        restarted.begin(cache_file.clone());
        restarted.finish();
        assert!(
            restarted.entries.is_empty(),
            "deleted sessions must be pruned"
        );
        std::fs::write(&cache_file, "broken cache").unwrap();
        let mut recovered = ScanCache::default();
        recovered.begin(cache_file);
        assert_eq!(recovered.read(&session).unwrap().records.len(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }
}
