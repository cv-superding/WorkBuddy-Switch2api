use crate::companion_star::{query_star, StarStatus};
use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use wb_switch_core::modules::free_tokens::{self, Catalog, Settings, TestResult};

static STAR_LEASE: OnceLock<Mutex<Option<(Instant, StarStatus)>>> = OnceLock::new();

pub(crate) async fn star_status(force: bool) -> StarStatus {
    let mut lease = STAR_LEASE.get_or_init(|| Mutex::new(None)).lock().await;
    if !force {
        if let Some((checked_at, status)) = *lease {
            if checked_at.elapsed() < Duration::from_secs(60)
                && (status != StarStatus::Starred || crate::companion_star::verified_at().is_some())
            {
                return status;
            }
        }
    }
    let status = if crate::is_screenshot_demo() {
        StarStatus::Unavailable
    } else if force {
        crate::companion_star::check_star(true).await
    } else {
        query_star().await
    };
    *lease = Some((Instant::now(), status));
    status
}

pub(crate) fn access_checker(force: bool) -> free_tokens::AccessFuture {
    Box::pin(async move { star_status(force).await == StarStatus::Starred })
}

#[tauri::command]
pub async fn check_infinite_tokens_star(
    window: tauri::WebviewWindow,
    force: Option<bool>,
) -> Result<StarStatus, String> {
    allow(&window)?;
    let status = star_status(force.unwrap_or(false)).await;
    if status != StarStatus::Starred {
        free_tokens::stop().await?;
    }
    Ok(status)
}

fn allow(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" || crate::is_screenshot_demo() {
        return Err("请在桌面主窗口中配置无限 Token".into());
    }
    Ok(())
}
#[tauri::command]
pub async fn get_free_tokens_settings(window: tauri::WebviewWindow) -> Result<Settings, String> {
    allow(&window)?;
    free_tokens::settings().await
}
#[tauri::command]
pub async fn save_free_tokens_settings(
    window: tauri::WebviewWindow,
    settings: Settings,
) -> Result<Settings, String> {
    allow(&window)?;
    free_tokens::save(settings).await
}
#[tauri::command]
pub async fn get_free_tokens_models(window: tauri::WebviewWindow) -> Result<Vec<Catalog>, String> {
    allow(&window)?;
    free_tokens::browse_models().await
}
#[tauri::command]
pub async fn test_free_tokens_model(
    window: tauri::WebviewWindow,
    model: String,
) -> Result<TestResult, String> {
    allow(&window)?;
    free_tokens::test_model(model).await
}
#[tauri::command]
pub async fn start_free_tokens(window: tauri::WebviewWindow) -> Result<Settings, String> {
    allow(&window)?;
    free_tokens::start().await
}
#[tauri::command]
pub async fn stop_free_tokens(window: tauri::WebviewWindow) -> Result<Settings, String> {
    allow(&window)?;
    free_tokens::stop().await
}
