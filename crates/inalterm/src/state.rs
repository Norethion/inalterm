//! What inalterm remembers between runs (`%APPDATA%\inalterm\state.toml`): the window's place, the sidebar, the
//! split layout with each terminal's shell and folder. Read once
//! at start; a missing or damaged file means the defaults and never stops the program.

use serde::{Deserialize, Serialize};

pub const MIN_WIDTH: f32 = 480.;
pub const MIN_HEIGHT: f32 = 320.;
pub const DEFAULT_WIDTH: f32 = 1180.;
pub const DEFAULT_HEIGHT: f32 = 760.;
pub const DEFAULT_SIDEBAR: f32 = 260.;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    #[serde(flatten)]
    pub rect: Rect,
    #[serde(default)]
    pub maximized: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWorkspace {
    pub window: Option<SavedWindow>,
    pub layout: inal_panes::SerializedLayout,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub window: Option<SavedWindow>,
    pub sidebar_open: bool,
    pub sidebar_width: f32,
    /// The splits and tabs of the last window closed.
    pub layout: Option<inal_panes::SerializedLayout>,
    /// All open windows at the time state was saved (empty falls back to `layout` + `window`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<SavedWorkspace>,
}

impl Default for State {
    fn default() -> Self {
        Self { window: None, sidebar_open: true, sidebar_width: DEFAULT_SIDEBAR, layout: None, windows: Vec::new() }
    }
}

impl State {
    pub fn parse(text: &str) -> State {
        toml::from_str(text).unwrap_or_default()
    }

    pub fn load() -> State {
        std::fs::read_to_string(inal_ui::paths::state_file()).map(|t| State::parse(&t)).unwrap_or_default()
    }

    /// All saved windows to restore, falling back to the legacy single `layout` + `window` fields when `windows` is
    /// empty.
    pub fn saved_windows(&self) -> Vec<SavedWorkspace> {
        if !self.windows.is_empty() {
            return self.windows.clone();
        }
        match &self.layout {
            Some(layout) => vec![SavedWorkspace { window: self.window, layout: layout.clone() }],
            None => Vec::new(),
        }
    }

    /// Saves on a thread of its own.
    pub fn save(&self) {
        let text = toml::to_string_pretty(self).unwrap_or_default();
        std::thread::spawn(move || {
            if let Err(e) = inal_ui::paths::write_atomic(&inal_ui::paths::state_file(), text.as_bytes()) {
                log::warn!("saving state.toml: {e}");
            }
        });
    }

    /// Writes `state.toml` synchronously on the calling thread (used on quit / last-window close so exiting never
    /// drops a pending background write).
    pub fn save_sync(&self) {
        let text = toml::to_string_pretty(self).unwrap_or_default();
        if let Err(e) = inal_ui::paths::write_atomic(&inal_ui::paths::state_file(), text.as_bytes()) {
            log::warn!("saving state.toml: {e}");
        }
    }
}

/// The saved rectangle, kept only when its title bar still lands on a screen (a monitor unplugged since the last run
/// must not leave the window out of reach).
pub fn fit(saved: &SavedWindow, screens: &[Rect]) -> Option<Rect> {
    const GRAB: f32 = 120.;
    let r = saved.rect;
    if ![r.x, r.y, r.w, r.h].iter().all(|v| v.is_finite()) || r.w > 16_384. || r.h > 16_384. {
        return None;
    }
    let r = Rect { w: r.w.max(MIN_WIDTH), h: r.h.max(MIN_HEIGHT), ..r };
    let grabbable = screens.iter().any(|s| {
        let w = (r.x + r.w).min(s.x + s.w) - r.x.max(s.x);
        let h = (r.y + 40.).min(s.y + s.h) - r.y.max(s.y);
        w >= GRAB && h >= 20.
    });
    grabbable.then_some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_file_is_defaults() {
        assert_eq!(State::parse("window = 3 = 4"), State::default());
    }

    #[test]
    fn round_trip() {
        let s = State {
            window: Some(SavedWindow { rect: Rect { x: 10., y: 20., w: 800., h: 600. }, maximized: true }),
            sidebar_open: false,
            sidebar_width: 300.,
            layout: None,
            windows: Vec::new(),
        };
        assert_eq!(State::parse(&toml::to_string_pretty(&s).unwrap()), s);
    }

    #[test]
    fn layout_round_trip() {
        use inal_panes::{Axis, SerializedLayout, SerializedNode};
        let pane = |k: &str| SerializedNode::Pane { active: 0, items: vec![k.to_string()] };
        let s = State {
            layout: Some(SerializedLayout {
                active: 1,
                root: SerializedNode::Split {
                    axis: Axis::Horizontal,
                    weights: vec![0.5, 0.5],
                    children: vec![pane(r"terminal|pwsh|C:\a b"), pane("settings")],
                },
            }),
            ..State::default()
        };
        assert_eq!(State::parse(&toml::to_string_pretty(&s).unwrap()), s);
        assert_eq!(s.saved_windows().len(), 1);
    }

    #[test]
    fn multi_window_round_trip_and_fallback() {
        use inal_panes::{SerializedLayout, SerializedNode};
        let layout_a = SerializedLayout {
            active: 0,
            root: SerializedNode::Pane { active: 0, items: vec!["terminal|zsh|/tmp".into()] },
        };
        let layout_b = SerializedLayout {
            active: 0,
            root: SerializedNode::Pane { active: 1, items: vec!["terminal|zsh|/".into(), "settings".into()] },
        };
        let s = State {
            window: Some(SavedWindow { rect: Rect { x: 0., y: 0., w: 800., h: 600. }, maximized: false }),
            layout: Some(layout_a.clone()),
            windows: vec![
                SavedWorkspace {
                    window: Some(SavedWindow { rect: Rect { x: 0., y: 0., w: 800., h: 600. }, maximized: false }),
                    layout: layout_a.clone(),
                },
                SavedWorkspace {
                    window: Some(SavedWindow { rect: Rect { x: 100., y: 50., w: 900., h: 700. }, maximized: true }),
                    layout: layout_b.clone(),
                },
            ],
            ..State::default()
        };
        let parsed = State::parse(&toml::to_string_pretty(&s).unwrap());
        assert_eq!(parsed, s);
        assert_eq!(parsed.saved_windows().len(), 2);
        assert_eq!(parsed.saved_windows()[1].layout, layout_b);

        let legacy = State { layout: Some(layout_a.clone()), ..State::default() };
        assert_eq!(legacy.saved_windows(), vec![SavedWorkspace { window: None, layout: layout_a }]);
    }

    #[test]
    fn off_screen_window_is_dropped() {
        let screen = [Rect { x: 0., y: 0., w: 1920., h: 1080. }];
        let on = SavedWindow { rect: Rect { x: 100., y: 100., w: 800., h: 600. }, maximized: false };
        let off = SavedWindow { rect: Rect { x: 5000., y: 100., w: 800., h: 600. }, maximized: false };
        assert!(fit(&on, &screen).is_some());
        assert!(fit(&off, &screen).is_none());
    }
}
