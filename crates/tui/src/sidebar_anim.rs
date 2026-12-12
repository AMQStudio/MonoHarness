//! Sidebar openness animation on top of `a3s_tui::animation::Transition`.
//!
//! The pinned sidebar pushes the main pane; the hover-revealed sidebar is an
//! overlay. Both share one 0.0–1.0 fraction: when no transition is running the
//! fraction snaps to the logical target, so headless renders (and any code
//! that assigns `prefs.sidebar` directly) see the settled layout immediately,
//! while the live runtime tick-steps the transition at frame rate.

use std::time::Duration;

use a3s_tui::animation::{Easing, Transition};

use crate::config::MotionMode;
use crate::render::MIN_SIDEBAR_COLS;
use crate::state::TuiAppState;

/// Settled sidebar column width.
pub const SIDEBAR_WIDTH: u16 = 30;
/// Pointer columns at the left edge that trigger hover reveal.
pub const HOVER_EDGE_COLS: u16 = 2;
/// Main pane keeps at least this many columns beside a pushed sidebar.
pub const MAIN_MIN_COLS: u16 = 20;
/// Widths below this are not drawn (no 1–3 column sliver mid-animation).
pub const MIN_DRAWN_WIDTH: u16 = 4;
/// Full-motion transition duration.
pub const FULL_DURATION_MS: u64 = 300;
/// Reduced-motion transition duration.
pub const REDUCED_DURATION_MS: u64 = 160;

/// How the sidebar is laid out for one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarLayout {
    /// Not drawn.
    Hidden,
    /// Pinned: sidebar takes `width` columns, main pane takes the rest.
    Pinned(u16),
    /// Hover overlay: sidebar drawn over the left `width` columns.
    Hover(u16),
}

impl SidebarLayout {
    /// Animated sidebar width for this layout (0 when hidden).
    #[must_use]
    pub const fn width(self) -> u16 {
        match self {
            Self::Hidden => 0,
            Self::Pinned(w) | Self::Hover(w) => w,
        }
    }

    /// Whether any sidebar is drawn (pinned or hover-revealed).
    #[must_use]
    pub const fn is_visible(self) -> bool {
        match self {
            Self::Hidden => false,
            Self::Pinned(_) | Self::Hover(_) => true,
        }
    }
}

/// Display mode remembered while a close animation runs (target is hidden, so
/// the logical mode no longer says whether we are shrinking a pinned push or
/// a hover overlay).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayMode {
    Pinned,
    Hover,
}

/// Fraction-based sidebar animator wrapping an a3s-tui [`Transition`].
#[derive(Debug, Clone)]
pub struct SidebarAnimator {
    transition: Transition,
    target: f64,
    target_mode: DisplayMode,
    display_mode: DisplayMode,
}

impl Default for SidebarAnimator {
    fn default() -> Self {
        Self::new()
    }
}

impl SidebarAnimator {
    /// Starts fully hidden.
    #[must_use]
    pub fn new() -> Self {
        Self {
            transition: Transition::new(0.0),
            target: 0.0,
            target_mode: DisplayMode::Pinned,
            display_mode: DisplayMode::Pinned,
        }
    }

    fn duration_for(motion: MotionMode) -> Option<Duration> {
        match motion {
            MotionMode::Full => Some(Duration::from_millis(FULL_DURATION_MS)),
            MotionMode::Reduced => Some(Duration::from_millis(REDUCED_DURATION_MS)),
            MotionMode::Off => None,
        }
    }

    /// Animates the fraction toward `target` (0.0 or 1.0) for `mode`.
    fn animate_to(&mut self, target: f64, mode: DisplayMode, motion: MotionMode) {
        self.target = target;
        self.target_mode = mode;
        self.display_mode = mode;
        match Self::duration_for(motion) {
            Some(duration) => self
                .transition
                .animate_to(target, duration, Easing::EaseInOut),
            None => self.transition.set(target),
        }
    }

    /// Starts showing the sidebar in `mode` (pinned push or hover overlay).
    pub fn show(&mut self, hover: bool, motion: MotionMode) {
        let mode = if hover {
            DisplayMode::Hover
        } else {
            DisplayMode::Pinned
        };
        self.animate_to(1.0, mode, motion);
    }

    /// Starts hiding the sidebar, keeping the current display mode so the
    /// shrink matches the layout it was shown in.
    pub fn hide(&mut self, motion: MotionMode) {
        let mode = self.display_mode;
        self.animate_to(0.0, mode, motion);
    }

    /// Snaps instantly to hidden (resize below the minimum sidebar width).
    pub fn snap_hidden(&mut self) {
        self.target = 0.0;
        self.transition.set(0.0);
    }

    /// Reconciles the animation target with the logical visibility; returns
    /// `true` when a new transition was started.
    pub fn sync(&mut self, visible: bool, hover: bool, motion: MotionMode) -> bool {
        let mode = if hover {
            DisplayMode::Hover
        } else {
            DisplayMode::Pinned
        };
        let target = if visible { 1.0 } else { 0.0 };
        if self.target == target && (!visible || self.target_mode == mode) {
            return false;
        }
        if visible {
            self.show(hover, motion);
        } else {
            self.hide(motion);
        }
        true
    }

    /// Advances the running transition. Call once per frame tick.
    pub fn tick(&mut self) {
        self.transition.tick();
    }

    /// Whether a transition is currently running.
    #[must_use]
    pub fn is_animating(&self) -> bool {
        self.transition.is_animating()
    }

    /// Current openness fraction, clamped to `0.0..=1.0`.
    #[must_use]
    pub fn fraction(&self) -> f64 {
        self.transition.value().clamp(0.0, 1.0)
    }

    /// Display mode used while closing (no logical target to derive it from).
    #[must_use]
    pub const fn display_is_hover(&self) -> bool {
        matches!(self.display_mode, DisplayMode::Hover)
    }
}

/// Computes the sidebar layout for `viewport_width` from logical state.
///
/// Pinned visibility comes from `prefs.sidebar`; hover applies only when not
/// pinned, the pointer is flagged at the left edge, no blocking overlay is
/// open, and the viewport can host a sidebar. While a transition runs, the
/// live fraction drives the width; otherwise the fraction snaps to the
/// logical target so settled renders never depend on animator history.
#[must_use]
pub fn compute_layout(state: &TuiAppState, viewport_width: u16) -> SidebarLayout {
    let anim = &state.sidebar_anim;
    let pinned = state.sidebar_visible(viewport_width);
    let hover = !pinned
        && state.sidebar_hover
        && viewport_width >= MIN_SIDEBAR_COLS
        && !state.has_open_overlay();
    let (logical_visible, is_hover) = if pinned {
        (true, false)
    } else if hover {
        (true, true)
    } else {
        (false, anim.display_is_hover())
    };
    let fraction = if anim.is_animating() {
        anim.fraction()
    } else if logical_visible {
        1.0
    } else {
        0.0
    };
    let max_width = SIDEBAR_WIDTH.min(viewport_width.saturating_sub(MAIN_MIN_COLS));
    let width = ((fraction * f64::from(SIDEBAR_WIDTH)).round() as u16).min(max_width);
    if width < 4 || viewport_width < MIN_SIDEBAR_COLS {
        SidebarLayout::Hidden
    } else if is_hover {
        SidebarLayout::Hover(width)
    } else {
        SidebarLayout::Pinned(width)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_motion_snaps_instantly() {
        let mut anim = SidebarAnimator::new();
        assert_eq!(anim.fraction(), 0.0);
        anim.show(false, MotionMode::Off);
        assert!(!anim.is_animating());
        assert_eq!(anim.fraction(), 1.0);
        anim.hide(MotionMode::Off);
        assert_eq!(anim.fraction(), 0.0);
    }

    #[test]
    fn sync_only_restarts_on_target_change() {
        let mut anim = SidebarAnimator::new();
        assert!(!anim.sync(false, false, MotionMode::Off));
        assert!(anim.sync(true, false, MotionMode::Off));
        assert!(!anim.sync(true, false, MotionMode::Off));
        assert!(anim.sync(true, true, MotionMode::Off));
        assert!(anim.display_is_hover());
        assert!(anim.sync(false, true, MotionMode::Off));
        assert!(anim.display_is_hover());
    }

    #[test]
    fn full_motion_transition_completes_after_duration() {
        let mut anim = SidebarAnimator::new();
        anim.show(false, MotionMode::Full);
        assert!(anim.is_animating());
        std::thread::sleep(Duration::from_millis(FULL_DURATION_MS + 30));
        anim.tick();
        assert!(!anim.is_animating());
        assert_eq!(anim.fraction(), 1.0);
    }

    #[test]
    fn layout_widths_clamp_to_available_space() {
        assert_eq!(SidebarLayout::Hidden.width(), 0);
        assert_eq!(SidebarLayout::Pinned(30).width(), 30);
        assert!(SidebarLayout::Hover(12).is_visible());
        assert!(!SidebarLayout::Hidden.is_visible());
    }
}
