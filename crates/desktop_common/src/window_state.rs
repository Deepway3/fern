//! Device-local main window bounds and maximized state persistence.
//! Kept outside synced preferences because screen layouts vary across devices.

use fern_core::Store;
use gpui::{App, Bounds, DisplayId, Pixels, Window, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

const SETTING_KEY: &str = "local_main_window";
pub const DEFAULT_WIDTH: f32 = 1280.;
pub const DEFAULT_HEIGHT: f32 = 760.;
pub const MIN_WIDTH: f32 = 900.;
pub const MIN_HEIGHT: f32 = 400.;
const MAX_DIMENSION: f32 = 4096.;
const MIN_VISIBLE_PATCH_W: f32 = 120.;
const MIN_VISIBLE_PATCH_H: f32 = 40.;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MainWindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_uuid: Option<String>,
}

impl MainWindowState {
    pub fn clamped_size(&self) -> gpui::Size<Pixels> {
        let w = if self.width.is_finite() {
            self.width.clamp(MIN_WIDTH, MAX_DIMENSION)
        } else {
            DEFAULT_WIDTH
        };
        let h = if self.height.is_finite() {
            self.height.clamp(MIN_HEIGHT, MAX_DIMENSION)
        } else {
            DEFAULT_HEIGHT
        };
        size(px(w), px(h))
    }

    pub fn candidate_bounds(&self) -> Option<Bounds<Pixels>> {
        if !self.x.is_finite() || !self.y.is_finite() {
            return None;
        }
        Some(Bounds::new(point(px(self.x), px(self.y)), self.clamped_size()))
    }
}

pub fn is_visible_on_displays(candidate: Bounds<Pixels>, displays: &[Bounds<Pixels>]) -> bool {
    displays.iter().any(|screen| {
        candidate.origin.x + px(MIN_VISIBLE_PATCH_W) > screen.origin.x
            && candidate.origin.x + px(MIN_VISIBLE_PATCH_W) <= screen.right()
            && candidate.origin.y >= screen.origin.y
            && candidate.origin.y + px(MIN_VISIBLE_PATCH_H) <= screen.bottom()
    })
}

pub fn load(store: &Store) -> Option<MainWindowState> {
    let raw = store.setting(SETTING_KEY).ok().flatten()?;
    serde_json::from_str(&raw).ok()
}

pub fn save(store: &Store, state: &MainWindowState) {
    if crate::is_dev_state() {
        return;
    }
    if let Ok(json) = serde_json::to_string(state) {
        let _ = store.set_setting(SETTING_KEY, &json);
    }
}

pub fn capture(window: &Window, cx: &App) -> MainWindowState {
    let wb = window.window_bounds();
    let bounds = wb.get_bounds();
    MainWindowState {
        x: bounds.origin.x.into(),
        y: bounds.origin.y.into(),
        width: bounds.size.width.into(),
        height: bounds.size.height.into(),
        maximized: matches!(wb, WindowBounds::Maximized(_)),
        display_uuid: window
            .display(cx)
            .and_then(|d| d.uuid().ok())
            .map(|uuid| uuid.to_string()),
    }
}

// GPUI's Windows backend validates the requested geometry against the selected
// display and otherwise replaces it with default geometry on that display.
struct DisplayPlacement {
    id: DisplayId,
    uuid: Option<String>,
    bounds: Bounds<Pixels>,
}

fn center_is_on_display(bounds: Bounds<Pixels>, screen: Bounds<Pixels>) -> bool {
    let center = bounds.center();
    center.x >= screen.origin.x
        && center.x < screen.right()
        && center.y >= screen.origin.y
        && center.y < screen.bottom()
}

fn restore_saved_placement(
    saved: &MainWindowState,
    displays: &[DisplayPlacement],
) -> Option<(WindowBounds, DisplayId)> {
    let mut bounds = saved.candidate_bounds()?;
    // Use the stable monitor identity on new saves. Older JSON contains only
    // coordinates, so locate their display by the saved window center.
    let display = match saved.display_uuid.as_deref() {
        Some(uuid) => displays.iter().find(|display| display.uuid.as_deref() == Some(uuid)),
        None => displays.iter().find(|display| {
            center_is_on_display(bounds, display.bounds)
                && is_visible_on_displays(bounds, &[display.bounds])
        }),
    }?;
    // If the same monitor changed resolution or position, keep the saved size
    // where possible and put the window back within that monitor's new bounds.
    if !center_is_on_display(bounds, display.bounds)
        || !is_visible_on_displays(bounds, &[display.bounds])
    {
        let dimensions = bounds.size.min(&display.bounds.size);
        let center = display.bounds.center();
        let offset = dimensions / 2.0;
        bounds = Bounds::new(point(center.x - offset.width, center.y - offset.height), dimensions);
    }
    let window_bounds = if saved.maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    };
    Some((window_bounds, display.id))
}

pub fn initial_window_placement(store: &Store, cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let default_placement = || {
        (
            WindowBounds::Windowed(Bounds::centered(None, size(px(DEFAULT_WIDTH), px(DEFAULT_HEIGHT)), cx)),
            cx.primary_display().map(|d| d.id()),
        )
    };
    if crate::is_dev_state() {
        return default_placement();
    }
    let Some(saved) = load(store) else {
        return default_placement();
    };
    let displays: Vec<DisplayPlacement> = cx
        .displays()
        .into_iter()
        .map(|display| DisplayPlacement {
            id: display.id(),
            uuid: display.uuid().ok().map(|uuid| uuid.to_string()),
            bounds: display.bounds(),
        })
        .collect();
    restore_saved_placement(&saved, &displays)
        .map(|(bounds, id)| (bounds, Some(id)))
        .unwrap_or_else(default_placement)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_json_roundtrip() {
        let state = MainWindowState {
            x: 120.5,
            y: 48.0,
            width: 1400.0,
            height: 820.0,
            maximized: true,
            display_uuid: Some("screen-2".into()),
        };
        let json = serde_json::to_string(&state).unwrap();
        let decoded: MainWindowState = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, state);

        // Missing `maximized` defaults to false.
        let legacy: MainWindowState =
            serde_json::from_str(r#"{"x":10,"y":20,"width":1000,"height":700}"#).unwrap();
        assert!(!legacy.maximized);
        assert_eq!(legacy.display_uuid, None);
    }

    #[test]
    fn clamped_size_handles_nan_and_bounds() {
        let bad = MainWindowState {
            x: 0.,
            y: 0.,
            width: f32::NAN,
            height: 120.,
            maximized: false,
            display_uuid: None,
        };
        assert_eq!(bad.clamped_size(), size(px(DEFAULT_WIDTH), px(MIN_HEIGHT)));

        let huge = MainWindowState {
            x: 0.,
            y: 0.,
            width: 99999.,
            height: 8000.,
            maximized: false,
            display_uuid: None,
        };
        assert_eq!(huge.clamped_size(), size(px(MAX_DIMENSION), px(MAX_DIMENSION)));

        let bad_origin = MainWindowState {
            x: f32::INFINITY,
            y: 10.,
            width: 1100.,
            height: 700.,
            maximized: false,
            display_uuid: None,
        };
        assert!(bad_origin.candidate_bounds().is_none());
    }

    #[test]
    fn visibility_check_requires_onscreen_header() {
        let displays = vec![Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)))];
        let visible = Bounds::new(point(px(100.), px(100.)), size(px(1280.), px(760.)));
        assert!(is_visible_on_displays(visible, &displays));

        let offscreen = Bounds::new(point(px(2500.), px(100.)), size(px(1280.), px(760.)));
        assert!(!is_visible_on_displays(offscreen, &displays));

        let above_top = Bounds::new(point(px(100.), px(-20.)), size(px(1280.), px(760.)));
        assert!(!is_visible_on_displays(above_top, &displays));
    }

    fn monitor(id: u64, uuid: &str, x: f32, y: f32, w: f32, h: f32) -> DisplayPlacement {
        DisplayPlacement {
            id: DisplayId::new(id),
            uuid: Some(uuid.into()),
            bounds: Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
        }
    }

    fn record(x: f32, y: f32, uuid: Option<&str>, maximized: bool) -> MainWindowState {
        MainWindowState {
            x,
            y,
            width: 1000.,
            height: 700.,
            maximized,
            display_uuid: uuid.map(str::to_owned),
        }
    }

    #[test]
    fn saved_display_is_persisted_per_profile() {
        let first = Store::open_in_memory().unwrap();
        let second = Store::open_in_memory().unwrap();
        let saved = record(2000., 100., Some("secondary"), true);
        save(&first, &saved);
        assert_eq!(load(&first), Some(saved));
        assert_eq!(load(&second), None);
        second.set_setting(SETTING_KEY, r#"{"x":2000,"y":100,"width":1000,"height":700}"#).unwrap();
        assert_eq!(load(&second).unwrap().display_uuid, None);
    }

    #[test]
    fn restores_legacy_geometry_on_secondary_right_left_and_above() {
        let displays = [
            monitor(1, "primary", 0., 0., 1920., 1080.),
            monitor(2, "right", 1920., 0., 1920., 1080.),
            monitor(3, "left", -1920., 0., 1920., 1080.),
            monitor(4, "above", 0., -1080., 1920., 1080.),
        ];
        for (x, y, id) in [(2000., 100., 2), (-1800., 100., 3), (100., -1000., 4), (100., 100., 1)] {
            let saved = record(x, y, None, false);
            let (bounds, display) = restore_saved_placement(&saved, &displays).unwrap();
            assert_eq!(display, DisplayId::new(id));
            assert!(matches!(bounds, WindowBounds::Windowed(_)));
            assert_eq!(bounds.get_bounds(), saved.candidate_bounds().unwrap());
        }
    }

    #[test]
    fn stable_identity_disambiguates_overlapping_logical_monitor_coordinates() {
        // Windows monitors with different DPI factors can have overlapping
        // logical bounds even though their physical bounds do not overlap.
        let displays = [
            monitor(1, "primary", 0., 0., 1920., 1080.),
            monitor(2, "secondary", 1280., 0., 1280., 720.),
        ];
        let saved = record(1300., 10., Some("secondary"), true);
        let (bounds, display) = restore_saved_placement(&saved, &displays).unwrap();
        assert_eq!(display, DisplayId::new(2));
        assert!(matches!(bounds, WindowBounds::Maximized(_)));
        assert_eq!(bounds.get_bounds(), saved.candidate_bounds().unwrap());
    }

    #[test]
    fn moved_display_recenters_and_preserves_maximize_state() {
        let displays = [
            monitor(1, "primary", 0., 0., 1920., 1080.),
            monitor(7, "secondary", -1280., 0., 1280., 720.),
        ];
        let saved = record(2000., 100., Some("secondary"), true);
        let (bounds, display) = restore_saved_placement(&saved, &displays).unwrap();
        assert_eq!(display, DisplayId::new(7));
        assert!(matches!(bounds, WindowBounds::Maximized(_)));
        assert!(center_is_on_display(bounds.get_bounds(), displays[1].bounds));
        assert!(is_visible_on_displays(bounds.get_bounds(), &[displays[1].bounds]));
    }

    #[test]
    fn disconnected_monitor_and_invalid_legacy_location_fall_back() {
        let displays = [monitor(1, "primary", 0., 0., 1920., 1080.)];
        assert!(restore_saved_placement(&record(2000., 100., Some("secondary"), false), &displays).is_none());
        assert!(restore_saved_placement(&record(2000., 100., None, false), &displays).is_none());
        assert!(restore_saved_placement(&record(f32::NAN, 100., Some("primary"), false), &displays).is_none());
        assert!(restore_saved_placement(&record(100., 100., None, false), &[]).is_none());
    }
}
