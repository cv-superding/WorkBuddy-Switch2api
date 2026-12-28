//! Native verification is never restored from WebView storage.
use crate::tray::{show_main_window, MAIN_WINDOW_LABEL};
use serde::Deserialize;
use std::time::{Duration, SystemTime};
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, Runtime, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, Window, WindowEvent,
};
use tokio::sync::Mutex;

const PET: &str = "desktop-pet";
// The main renderer normally rechecks every 10 minutes. Fail closed if it is suspended.
const TTL: Duration = Duration::from_secs(12 * 60);

#[derive(Default)]
struct Lease {
    generation: u64,
    verified: Option<SystemTime>,
    enabled: bool,
}

impl Lease {
    fn valid(&self) -> bool {
        self.verified
            .is_some_and(|at| at.elapsed().is_ok_and(|age| age < TTL))
    }
    fn finish(&mut self, generation: u64, starred: bool) -> bool {
        if self.generation != generation {
            return false;
        }
        self.verified = starred.then(SystemTime::now);
        self.enabled &= starred;
        true
    }
}

static STATE: Mutex<Lease> = Mutex::const_new(Lease {
    generation: 0,
    verified: None,
    enabled: false,
});

pub async fn begin_check() -> u64 {
    let mut state = STATE.lock().await;
    state.generation += 1;
    state.generation
}

fn destroy<R: Runtime>(app: &AppHandle<R>) {
    if let Some(pet) = app.get_webview_window(PET) {
        let _ = pet.hide();
        let _ = pet.destroy();
    }
}

pub async fn finish_check(window: WebviewWindow, generation: u64, starred: bool) -> bool {
    let mut state = STATE.lock().await;
    if !state.finish(generation, starred) {
        return false;
    }
    if !starred {
        destroy(window.app_handle());
    } else {
        let app = window.app_handle().clone();
        let verified = state.verified;
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(TTL).await;
            let mut state = STATE.lock().await;
            if state.verified == verified {
                state.verified = None;
                state.enabled = false;
                destroy(&app);
            }
        });
    }
    true
}

pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    match (window.label(), event) {
        // Lightweight mode destroys the main WebView, which owns the recheck timer.
        (MAIN_WINDOW_LABEL, WindowEvent::Destroyed) => destroy(window.app_handle()),
        (PET, WindowEvent::CloseRequested { .. }) => {
            let _ = window.emit_to(MAIN_WINDOW_LABEL, "desktop-pet-closed", ());
        }
        _ => {}
    }
}

#[derive(Deserialize)]
pub struct PetOptions {
    size: u16,
    pinned: bool,
    position: Option<[i32; 2]>,
    reset: bool,
}

// Physical work areas can start at negative coordinates and exclude the taskbar.
fn place(area: [i32; 4], size: i32, saved: Option<[i32; 2]>) -> PhysicalPosition<i32> {
    let [x, y, width, height] = area;
    let right = x + (width - size).max(0);
    let bottom = y + (height - size).max(0);
    let [left, top] = saved.unwrap_or([right - 24, bottom - 24]);
    PhysicalPosition::new(left.clamp(x, right), top.clamp(y, bottom))
}

fn configure(
    main: &WebviewWindow,
    pet: &WebviewWindow,
    options: PetOptions,
    new: bool,
) -> tauri::Result<()> {
    let size = f64::from(options.size.clamp(128, 224));
    pet.set_always_on_top(options.pinned)?;
    pet.set_size(LogicalSize::new(size, size))?;
    let saved = if options.reset {
        None
    } else if new {
        options.position
    } else {
        pet.outer_position().ok().map(|p| [p.x, p.y])
    };
    let monitor =
        saved.and_then(|[x, y]| main.monitor_from_point(x as f64, y as f64).ok().flatten());
    let saved = saved.filter(|_| monitor.is_some());
    if let Some(monitor) = monitor
        .or(main.current_monitor()?)
        .or(main.primary_monitor()?)
    {
        let work = monitor.work_area();
        let area = [
            work.position.x,
            work.position.y,
            work.size.width as i32,
            work.size.height as i32,
        ];
        pet.set_position(place(
            area,
            (size * monitor.scale_factor()).ceil() as i32,
            saved,
        ))?;
    }
    Ok(())
}

#[tauri::command]
pub async fn sync_desktop_pet(
    window: WebviewWindow,
    options: Option<PetOptions>,
) -> Result<(), ()> {
    if window.label() != MAIN_WINDOW_LABEL || crate::is_screenshot_demo() {
        return Err(());
    }
    let mut state = STATE.lock().await;
    let app = window.app_handle();
    let Some(options) = options else {
        state.enabled = false;
        destroy(app);
        return Ok(());
    };
    if !state.valid() || app.get_webview_window(MAIN_WINDOW_LABEL).is_none() {
        state.enabled = false;
        destroy(app);
        return Err(());
    }
    let existing = app.get_webview_window(PET);
    let new = existing.is_none();
    let pet = match existing {
        Some(pet) => pet,
        None => WebviewWindowBuilder::new(app, PET, WebviewUrl::App("index.html".into()))
            .title("Comet")
            .decorations(false)
            .shadow(false)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .skip_taskbar(true)
            .focused(false)
            .visible(false)
            .transparent(true)
            .build()
            .map_err(|_| ())?,
    };
    if configure(&window, &pet, options, new).is_err() {
        state.enabled = false;
        destroy(app);
        return Err(());
    }
    state.enabled = true;
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PetAction {
    Ready,
    Open,
    Close,
}

#[tauri::command]
pub async fn desktop_pet_action(window: WebviewWindow, action: PetAction) -> Result<(), ()> {
    if window.label() != PET || crate::is_screenshot_demo() {
        return Err(());
    }
    let app = window.app_handle();
    if matches!(action, PetAction::Close) {
        return window.close().map_err(|_| ());
    }
    let state = STATE.lock().await;
    if !state.enabled || !state.valid() || app.get_webview_window(MAIN_WINDOW_LABEL).is_none() {
        destroy(app);
        return Err(());
    }
    match action {
        PetAction::Ready => window.show().map_err(|_| ()),
        PetAction::Open => {
            show_main_window(app);
            Ok(())
        }
        PetAction::Close => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_current_positive_check_permits_a_window() {
        let mut state = Lease::default();
        assert!(!state.valid());
        state.generation = 2;
        assert!(!state.finish(1, true));
        assert!(!state.valid());
        assert!(state.finish(2, true));
        assert!(state.valid());
        state.enabled = true;
        state.generation += 1;
        assert!(state.finish(3, false));
        assert!(!state.valid());
        assert!(!state.enabled);
        state.verified = Some(SystemTime::now() - TTL);
        assert!(!state.valid());
        state.verified = Some(SystemTime::now() + TTL);
        assert!(!state.valid());
    }
    #[test]
    fn saved_positions_stay_inside_the_chosen_work_area() {
        let area = [-1920, -20, 1920, 1000];
        assert_eq!(place(area, 180, None), PhysicalPosition::new(-204, 776));
        assert_eq!(
            place(area, 180, Some([-1, 980])),
            PhysicalPosition::new(-180, 800)
        );
        assert_eq!(
            place(area, 180, Some([-1000, -20])),
            PhysicalPosition::new(-1000, -20)
        );
        assert_eq!(
            place([0, 0, 100, 100], 180, None),
            PhysicalPosition::new(0, 0)
        );
    }
}
