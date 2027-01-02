//! Background-only, sanitized activity. Never reads or emits conversation content.
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{Emitter, Manager};
use tauri_plugin_notification::NotificationExt;
use wb_switch_core::modules::token_stats::activity::{AgentMonitor, Snapshot};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub enabled: bool,
    pub bubbles: bool,
    pub notifications: bool,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            enabled: true,
            bubbles: true,
            notifications: false,
        }
    }
}
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchState {
    prefs: Preferences,
    snapshot: Snapshot,
    error: Option<String>,
}
fn path() -> std::path::PathBuf {
    wb_switch_core::modules::config::store_dir().join("companion-watch.json")
}
fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub fn start(app: tauri::AppHandle) {
    let loaded = match std::fs::read(path()) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "任务提醒设置无法读取"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Preferences::default()),
        Err(_) => Err("任务提醒设置无法读取"),
    };
    let (prefs, error) = match loaded {
        Ok(p) => (p, None),
        Err(e) => (Preferences::default(), Some(e.into())),
    };
    app.manage(Mutex::new(WatchState {
        prefs,
        error,
        ..Default::default()
    }));
    std::thread::spawn(move || {
        let mut monitor = None;
        loop {
            if tauri::async_runtime::block_on(crate::desktop_pet::require_access(&app)).is_err() {
                // Unlocking establishes a new baseline instead of replaying locked activity.
                monitor = None;
                let state = app.state::<Mutex<WatchState>>();
                if let Ok(mut state) = state.lock() {
                    if state.snapshot.checked_at != 0 {
                        state.snapshot = Snapshot::default();
                        let _ = app.emit("agent-watch-updated", &*state);
                    }
                }
                std::thread::sleep(std::time::Duration::from_secs(4));
                continue;
            }
            let monitor = monitor.get_or_insert_with(|| AgentMonitor::new(now()));
            let (snapshot, fresh) = monitor.poll(now());
            if tauri::async_runtime::block_on(crate::desktop_pet::require_access(&app)).is_err() {
                continue;
            }
            let state = app.state::<Mutex<WatchState>>();
            let prefs = {
                let Ok(mut state) = state.lock() else {
                    return;
                };
                state.snapshot = snapshot;
                state.prefs.clone()
            };
            for event in fresh {
                if !prefs.enabled {
                    continue;
                }
                if prefs.bubbles {
                    let _ = app.emit("agent-task-finished", &event);
                }
                if prefs.notifications {
                    let source = match event.source.as_str() {
                        "workbuddy" => "WorkBuddy 国内版",
                        "workbuddy-ai" => "WorkBuddy 国际版",
                        "codebuddy-cli" => "CodeBuddy CLI",
                        _ => "CodeBuddy IDE",
                    };
                    let status = match event.kind.as_str() {
                        "complete" => "任务完成",
                        "reply" => "已回复",
                        "cancelled" => "已取消",
                        _ => "任务出错",
                    };
                    let usage = event
                        .tokens
                        .map(|v| format!(" · {v} tokens"))
                        .unwrap_or_default();
                    if app
                        .notification()
                        .builder()
                        .title("彗星喵 · Agent 提醒")
                        .body(format!("{source} · {status}{usage}"))
                        .show()
                        .is_err()
                    {
                        if let Ok(mut s) = state.lock() {
                            s.error = Some("系统通知发送失败，请检查系统通知设置".into());
                        }
                    }
                }
            }
            if let Ok(s) = state.lock() {
                let _ = app.emit("agent-watch-updated", &*s);
            }
            std::thread::sleep(std::time::Duration::from_secs(4));
        }
    });
}

#[tauri::command]
pub async fn get_agent_watch(window: tauri::WebviewWindow) -> Result<WatchState, String> {
    if crate::is_screenshot_demo() || !matches!(window.label(), "main" | "desktop-pet") {
        return Err("unavailable".into());
    }
    crate::desktop_pet::require_access(window.app_handle())
        .await
        .map_err(|_| "请先验证 GitHub Star".to_string())?;
    window
        .state::<Mutex<WatchState>>()
        .lock()
        .map(|s| s.clone())
        .map_err(|_| "unavailable".into())
}

#[tauri::command]
pub async fn save_agent_watch(
    window: tauri::WebviewWindow,
    prefs: Preferences,
) -> Result<WatchState, String> {
    if window.label() != "main" || crate::is_screenshot_demo() {
        return Err("unavailable".into());
    }
    crate::desktop_pet::require_access(window.app_handle())
        .await
        .map_err(|_| "请先验证 GitHub Star".to_string())?;
    let shared = window.state::<Mutex<WatchState>>();
    let mut s = shared.lock().map_err(|_| "unavailable")?;
    let dest = path();
    let save = || -> Result<(), Box<dyn std::error::Error>> {
        std::fs::create_dir_all(dest.parent().ok_or("invalid path")?)?;
        let temp = dest.with_extension("json.tmp");
        std::fs::write(&temp, serde_json::to_vec(&prefs)?)?;
        std::fs::rename(temp, dest)?;
        Ok(())
    };
    save().map_err(|_| "无法保存任务提醒设置".to_string())?;
    s.prefs = prefs;
    s.error = None;
    let _ = window.app_handle().emit("agent-watch-updated", &*s);
    Ok(s.clone())
}
