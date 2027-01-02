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
const TTL: Duration = crate::companion_star::STAR_TTL;

#[derive(Default)]
struct Lease {
    generation: u64,
    revision: u64,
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
        self.revision += 1;
        self.verified = starred.then(SystemTime::now);
        self.enabled &= starred;
        true
    }
    fn revoke(&mut self, revision: u64) -> bool {
        if self.revision != revision {
            return false;
        }
        self.revision += 1;
        self.enabled = false;
        self.verified = None;
        true
    }
}

static STATE: Mutex<Lease> = Mutex::const_new(Lease {
    generation: 0,
    revision: 0,
    verified: None,
    enabled: false,
});

pub async fn begin_check() -> u64 {
    let mut state = STATE.lock().await;
    state.generation += 1;
    state.revision += 1;
    state.generation
}

fn destroy<R: Runtime>(app: &AppHandle<R>) {
    if let Some(pet) = app.get_webview_window(PET) {
        let _ = pet.hide();
        let _ = pet.destroy();
    }
}

pub(crate) async fn require_access(app: &AppHandle) -> Result<(), ()> {
    let revision = STATE.lock().await.revision;
    if crate::companion_star::has_access().await {
        return Ok(());
    }
    let mut state = STATE.lock().await;
    // A newer check owns the lease. An old failed access check must not clear it.
    if state.revoke(revision) {
        destroy(app);
    }
    Err(())
}

pub async fn finish_check(window: WebviewWindow, generation: u64, starred: bool) -> bool {
    let mut state = STATE.lock().await;
    if !state.finish(generation, starred) {
        return false;
    }
    if starred {
        state.verified = crate::companion_star::verified_at();
    }
    if !starred {
        destroy(window.app_handle());
    } else {
        let app = window.app_handle().clone();
        let verified = state.verified;
        tauri::async_runtime::spawn(async move {
            let remaining = verified
                .and_then(|at| at.elapsed().ok())
                .and_then(|age| TTL.checked_sub(age))
                .unwrap_or_default();
            tokio::time::sleep(remaining).await;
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
    #[serde(default)]
    panel: bool,
}

// Physical work areas can start at negative coordinates and exclude the taskbar.
#[cfg(test)]
fn place(area: [i32; 4], size: i32, saved: Option<[i32; 2]>) -> PhysicalPosition<i32> {
    place_rect(area, [size, size], saved)
}

fn place_rect(area: [i32; 4], dimensions: [i32; 2], saved: Option<[i32; 2]>) -> PhysicalPosition<i32> {
    let [x, y, width, height] = area;
    let right = x + (width - dimensions[0]).max(0);
    let bottom = y + (height - dimensions[1]).max(0);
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
    let (width, height) = if options.panel { (320.0, size + 224.0) } else { (size, size) };
    pet.set_always_on_top(options.pinned)?;
    pet.set_size(LogicalSize::new(width, height))?;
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
        pet.set_position(place_rect(
            area,
            [(width * monitor.scale_factor()).ceil() as i32, (height * monitor.scale_factor()).ceil() as i32],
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
    if options.is_some() {
        require_access(window.app_handle()).await?;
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
    require_access(app).await?;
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
    fn an_old_failed_access_check_cannot_revoke_a_new_verification() {
        let mut state = Lease::default();
        let revision = state.revision;
        assert!(state.finish(state.generation, true));
        state.enabled = true;
        assert!(!state.revoke(revision));
        assert!(state.valid());
        assert!(state.enabled);
    }
    #[test]
    fn revocation_closes_the_pet_without_cancelling_a_pending_reverification() {
        let mut state = Lease {
            generation: 2,
            verified: Some(SystemTime::now() - TTL),
            enabled: true,
            ..Default::default()
        };
        assert!(state.revoke(state.revision));
        assert!(!state.valid());
        assert!(!state.enabled);
        assert!(state.finish(2, true));
        assert!(state.valid());
        assert!(!state.enabled);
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

    #[test]
    fn expanded_panel_fits_negative_monitor_coordinates_and_small_work_areas() {
        assert_eq!(place_rect([-1920, 0, 1920, 1080], [320, 344], Some([-10, 1000])), PhysicalPosition::new(-320, 736));
        assert_eq!(place_rect([100, 100, 200, 200], [320, 344], None), PhysicalPosition::new(100, 100));
    }
}
