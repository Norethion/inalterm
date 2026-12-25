//! Restarting inalterm without ending what runs in it (an update, or "Restart inalterm" in the palette).
//!
//! Every terminal lets go of its session in the session host (`inal_term::host`), which keeps it a while; every window
//! writes where it is and what it shows to `handoff.toml`; then inalterm restarts (through Velopack when an update is
//! applied). The next start finds the file, opens the same windows and takes the sessions over: a program that was
//! running, Claude Code included, never noticed.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{AnyWindowHandle, App, Global, WeakEntity};
use serde::{Deserialize, Serialize};

use crate::app::Workspace;
use crate::state::SavedWindow;

/// How long a detached session waits for the next start (an update unpacks in that time).
pub const KEEP_SECS: u32 = 180;
/// A file older than this is from a restart that never happened.
const STALE: Duration = Duration::from_secs(KEEP_SECS as u64);

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Handoff {
    /// Unix seconds when it was written.
    pub at: u64,
    pub windows: Vec<HandoffWindow>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HandoffWindow {
    pub window: Option<SavedWindow>,
    pub layout: inal_panes::SerializedLayout,
    /// The drop-down window (it comes back hidden).
    #[serde(default)]
    pub quake: bool,
}

/// The open windows' workspaces, for a restart to reach every one.
#[derive(Default)]
pub struct Workspaces(pub Vec<(AnyWindowHandle, WeakEntity<Workspace>)>);

impl Global for Workspaces {}

/// Set once the app begins quitting or restarting so individual window close hooks do not overwrite the full saved
/// session with a partial list.
#[derive(Default)]
struct Quitting(bool);

impl Global for Quitting {}

pub fn mark_quitting(cx: &mut App) {
    cx.default_global::<Quitting>().0 = true;
}

pub fn is_quitting(cx: &App) -> bool {
    cx.try_global::<Quitting>().is_some_and(|q| q.0)
}

pub fn register(window: AnyWindowHandle, ws: WeakEntity<Workspace>, cx: &mut App) {
    let list = &mut cx.default_global::<Workspaces>().0;
    list.retain(|(_, w)| w.upgrade().is_some());
    list.push((window, ws));
}

pub fn unregister(window: AnyWindowHandle, cx: &mut App) {
    if cx.has_global::<Workspaces>() {
        cx.global_mut::<Workspaces>().0.retain(|(h, ws)| *h != window && ws.upgrade().is_some());
    }
}

pub fn other_live_windows(exclude: AnyWindowHandle, cx: &App) -> usize {
    cx.try_global::<Workspaces>().map_or(0, |w| {
        w.0.iter()
            .filter(|(h, ws)| *h != exclude && ws.upgrade().is_some_and(|ws| !ws.read(cx).is_quake()))
            .count()
    })
}

/// Captures every live non-quake window's layout and position into `state.toml` (synchronously on quit).
pub fn save_all_windows(sync: bool, cx: &mut App) {
    let list = {
        let entries = &mut cx.default_global::<Workspaces>().0;
        entries.retain(|(_, w)| w.upgrade().is_some());
        entries.clone()
    };
    let mut windows = Vec::new();
    let mut sidebar: Option<(bool, f32)> = None;
    for (handle, ws) in list {
        let Some(ws) = ws.upgrade() else { continue };
        if ws.read(cx).is_quake() {
            continue;
        }
        let captured = handle
            .update(cx, |_, window, cx| {
                let ws_ref = ws.read(cx);
                (ws_ref.capture_window_state(window, cx), ws_ref.sidebar_prefs())
            })
            .unwrap_or_else(|_| {
                let ws_ref = ws.read(cx);
                (ws_ref.capture_cached_window_state(cx), ws_ref.sidebar_prefs())
            });
        if sidebar.is_none() {
            sidebar = Some(captured.1);
        }
        windows.push(captured.0);
    }
    if windows.is_empty() {
        return;
    }
    let (sidebar_open, sidebar_width) = sidebar.unwrap_or((false, crate::state::DEFAULT_SIDEBAR));
    let state = crate::state::State {
        window: windows[0].window,
        sidebar_open,
        sidebar_width,
        layout: Some(windows[0].layout.clone()),
        windows,
    };
    if sync {
        state.save_sync();
    } else {
        state.save();
    }
}

fn path() -> std::path::PathBuf {
    inal_ui::paths::data_dir().join("handoff.toml")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The windows a restart left for this start, once (the file goes as it is read).
pub fn take() -> Option<Handoff> {
    let p = path();
    let text = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    let h: Handoff = toml::from_str(&text).ok()?;
    (now().saturating_sub(h.at) <= STALE.as_secs() && !h.windows.is_empty()).then_some(h)
}

/// Restarts inalterm, keeping every running program. With `update`, the downloaded update is applied on the way.
pub fn restart(update: bool, cx: &mut App) {
    mark_quitting(cx);
    let list = cx.default_global::<Workspaces>().0.clone();
    let mut windows = Vec::new();
    for (handle, ws) in list {
        let Some(ws) = ws.upgrade() else { continue };
        if let Err(e) = handle.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| windows.push(ws.hand_off(window, cx)));
        }) {
            log::warn!("handing a window over: {e}");
        }
    }
    let text = toml::to_string_pretty(&Handoff { at: now(), windows }).unwrap_or_default();
    if let Err(e) = inal_ui::paths::write_atomic(&path(), text.as_bytes()) {
        log::warn!("handoff.toml: {e}");
    }
    let relaunched = if update {
        crate::update::apply_when_closed().inspect_err(|e| log::warn!("applying the update: {e}")).is_ok()
    } else {
        false
    };
    if !relaunched && let Err(e) = start_again() {
        log::warn!("starting inalterm again: {e}");
    }
    cx.quit();
}

/// Starts inalterm again, on its own (not a child of this process, which is about to end): a newer add-on copy next to
/// this one when rustyfiles installed one, else this exe.
fn start_again() -> std::io::Result<()> {
    let exe = match crate::update::newer_sibling() {
        Some((_, exe)) => exe,
        None => std::env::current_exe()?,
    };
    let mut cmd = std::process::Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        if cmd.creation_flags(DETACHED_PROCESS | CREATE_BREAKAWAY_FROM_JOB).spawn().is_ok() {
            return Ok(());
        }
        cmd.creation_flags(DETACHED_PROCESS);
    }
    cmd.spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_staleness() {
        let h = Handoff { at: now(), windows: vec![] };
        let text = toml::to_string_pretty(&h).unwrap();
        let back: Handoff = toml::from_str(&text).unwrap();
        assert_eq!(back.at, h.at);
        assert!(now().saturating_sub(back.at) <= STALE.as_secs());
    }
}
