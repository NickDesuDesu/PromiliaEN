//! Window geometry for the desktop app.
//!
//! The window has a fixed logical size. Every rectangle here is expressed in
//! logical pixels at 100% scaling; [`Layout::for_scale`] multiplies them, so
//! the same code positions the controls at 100%, 125%, 150%, or any other
//! Windows display scale. Keeping this arithmetic free of Win32 calls lets the
//! layout be tested at every scale without a display.

/// Client width at 100% scaling.
pub const CLIENT_WIDTH: i32 = 560;
/// Client height at 100% scaling.
pub const CLIENT_HEIGHT: i32 = 432;

/// A control rectangle in logical or scaled pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
}

impl Rect {
    const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Right edge, exclusive.
    pub fn right(self) -> i32 {
        self.x + self.width
    }

    /// Bottom edge, exclusive.
    pub fn bottom(self) -> i32 {
        self.y + self.height
    }

    /// Whether this rectangle lies inside a `width` by `height` client area.
    pub fn is_inside(self, width: i32, height: i32) -> bool {
        self.x >= 0
            && self.y >= 0
            && self.width > 0
            && self.height > 0
            && self.right() <= width
            && self.bottom() <= height
    }

    /// Whether two rectangles share any pixels.
    pub fn overlaps(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// Positions for every control in the window.
///
/// The Step 3 action rectangles are defined here before T-020 creates the
/// controls so the layout tests can hold the whole window to one grid.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// "Step 1 — Select Game Path".
    pub game_heading: Rect,
    /// Read-only path field.
    pub game_path: Rect,
    /// Browse button beside the game path.
    pub game_browse: Rect,
    /// Validation message under the game path.
    pub game_note: Rect,
    /// "Step 2 — Select Translation CSV".
    pub catalog_heading: Rect,
    /// Read-only path field.
    pub catalog_path: Rect,
    /// Browse button beside the CSV path.
    pub catalog_browse: Rect,
    /// Validation message under the CSV path.
    pub catalog_note: Rect,
    /// "Extract CSV" (T-020).
    pub extract: Rect,
    /// "Update CSV" (T-020).
    pub update: Rect,
    /// "Step 3 — Install Translation" (T-020).
    pub install_heading: Rect,
    /// Persistent patch state for the selected installation (T-028).
    pub translation_status: Rect,
    /// Install readiness message (T-020).
    pub install_note: Rect,
    /// "Install Translation" (T-020).
    pub install: Rect,
    /// "Restore Original Files" (T-020).
    pub restore: Rect,
    /// Result of the last action.
    pub status: Rect,
    /// Read-only session log view (T-025).
    pub log_view: Rect,
    /// "Copy Logs" (T-025).
    pub copy_logs: Rect,
    /// "Open Logs Folder" (T-025).
    pub open_logs: Rect,
    /// Full-width "Launch Game" (T-021).
    pub launch: Rect,
}

impl Layout {
    /// Scale the contact sheet to a Windows display scale (1.0 is 100%).
    pub fn for_scale(scale: f64) -> Self {
        let s = |value: i32| (f64::from(value) * scale).round() as i32;
        let r = |x, y, width, height| Rect::new(s(x), s(y), s(width), s(height));
        Self {
            game_heading: r(16, 10, 528, 18),
            game_path: r(16, 30, 428, 24),
            game_browse: r(452, 30, 92, 24),
            game_note: r(16, 56, 528, 14),
            catalog_heading: r(16, 74, 528, 18),
            catalog_path: r(16, 94, 428, 24),
            catalog_browse: r(452, 94, 92, 24),
            catalog_note: r(16, 120, 528, 14),
            extract: r(16, 138, 120, 24),
            update: r(144, 138, 120, 24),
            install_heading: r(16, 166, 528, 18),
            translation_status: r(16, 186, 528, 18),
            install_note: r(16, 206, 528, 14),
            install: r(16, 222, 120, 24),
            restore: r(144, 222, 140, 24),
            status: r(16, 250, 528, 22),
            log_view: r(16, 276, 528, 78),
            copy_logs: r(16, 358, 120, 24),
            open_logs: r(144, 358, 160, 24),
            launch: r(16, 386, 528, 32),
        }
    }

    /// Scaled client size for this layout.
    pub fn client_size(scale: f64) -> (i32, i32) {
        (
            (f64::from(CLIENT_WIDTH) * scale).round() as i32,
            (f64::from(CLIENT_HEIGHT) * scale).round() as i32,
        )
    }

    /// Every control, in tab order, for layout checks.
    #[allow(dead_code)]
    pub fn interactive(self) -> [(Rect, &'static str); 11] {
        [
            (self.game_path, "game path"),
            (self.game_browse, "game browse"),
            (self.catalog_path, "catalog path"),
            (self.catalog_browse, "catalog browse"),
            (self.extract, "extract"),
            (self.update, "update"),
            (self.install, "install"),
            (self.restore, "restore"),
            (self.log_view, "log view"),
            (self.copy_logs, "copy logs"),
            (self.open_logs, "open logs"),
        ]
    }

    /// Every positioned rectangle, for overlap and bounds checks.
    #[allow(dead_code)]
    pub fn all(self) -> [(&'static str, Rect); 20] {
        [
            ("game heading", self.game_heading),
            ("game path", self.game_path),
            ("game browse", self.game_browse),
            ("game note", self.game_note),
            ("catalog heading", self.catalog_heading),
            ("catalog path", self.catalog_path),
            ("catalog browse", self.catalog_browse),
            ("catalog note", self.catalog_note),
            ("extract", self.extract),
            ("update", self.update),
            ("install heading", self.install_heading),
            ("translation status", self.translation_status),
            ("install note", self.install_note),
            ("install", self.install),
            ("restore", self.restore),
            ("status", self.status),
            ("log view", self.log_view),
            ("copy logs", self.copy_logs),
            ("open logs", self.open_logs),
            ("launch", self.launch),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALES: [f64; 4] = [1.0, 1.25, 1.5, 2.0];

    #[test]
    fn every_control_stays_inside_the_client_area() {
        for scale in SCALES {
            let layout = Layout::for_scale(scale);
            let (width, height) = Layout::client_size(scale);
            for (name, rect) in layout.all() {
                assert!(
                    rect.is_inside(width, height),
                    "{name} is outside the {width}x{height} client at {scale}: {rect:?}"
                );
            }
        }
    }

    #[test]
    fn controls_do_not_overlap_at_common_scales() {
        for scale in SCALES {
            let layout = Layout::for_scale(scale);
            let all = layout.all();
            for (index, (name, rect)) in all.iter().enumerate() {
                for (other_name, other) in &all[index + 1..] {
                    assert!(
                        !rect.overlaps(*other),
                        "{name} overlaps {other_name} at {scale}: {rect:?} and {other:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_window_fits_a_768_pixel_tall_display_at_150_percent() {
        let (width, height) = Layout::client_size(1.5);
        // 768 is a common laptop panel height; the fixed window must leave
        // room for the title bar and taskbar.
        assert!(width <= 900, "{width}");
        assert!(height <= 660, "{height}");
    }

    #[test]
    fn controls_are_tall_enough_for_their_text() {
        // Buttons and fields scale together, so a clickable height at 100%
        // must stay clickable at every scale.
        for scale in SCALES {
            let layout = Layout::for_scale(scale);
            for (rect, name) in layout.interactive() {
                assert!(
                    rect.height >= (24.0 * scale).round() as i32 - 1,
                    "{name} is too short at {scale}: {rect:?}"
                );
            }
        }
    }
}
