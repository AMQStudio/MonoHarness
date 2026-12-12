//! Sidebar openness animation on top of `a3s_tui::animation::Transition`.
//!
//! The sidebar always pushes the main pane (pinned toggle and left-edge
//! hover reveal behave identically): one 0.0-1.0 fraction drives the
//! sidebar column width. When no transition is running the fraction snaps
//! to the logical target, so headless renders (and any code that assigns
//! `prefs.sidebar` directly) see the settled layout immediately, while the
//! live runtime tick-steps the transition at frame rate.

use std::time::Duration;

use a3s_tui::animation::{Easing, Transition};

use crate::config::MotionMode;
use crate::render::MIN_SIDEBAR_COLS;
use crate::state::TuiAppState;

/// Settled sidebar column width.
pub const SIDEBAR_WIDTH: u16 = 30;
/// Pointer columns at the left edge that trigger hover reveal.
pub const HOVER_EDGE_COLS: u16 = 2;
/// Main pane keeps at least this many columns beside the pushed sidebar.
pub const MAIN_MIN_COLS: u16 = 20;
/// Widths below this are not drawn (no 1-3 column sliver mid-animation).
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
    /// Sidebar takes `width` columns, main pane takes the rest (push).
    Pinned(u16),
}

impl SidebarLayout {
    /// Animated sidebar width for this layout (0 when hidden).
    #[must_use]
    pub const fn width(self) -> u16 {
        match self {
            Self::Hidden => 0,
            Self::Pinned(w) => w,
        }
    }

    /// Whether the sidebar is drawn.
    #[must_use]
    pub const fn is_visible(self) -> bool {
        match self {
            Self::Hidden => false,
            Self::Pinned(_) => true,
        }
    }
}

/// Fraction-based sidebar animator wrapping an a3s-tui [`Transition`].
#[derive(Debug, Clone)]
pub struct SidebarAnimator {
    transition: Transition,
    target: f64,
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
        }
    }

    fn duration_for(motion: MotionMode) -> Option<Duration> {
        match motion {
            MotionMode::Full => Some(Duration::from_millis(FULL_DURATION_MS)),
            MotionMode::Reduced => Some(Duration::from_millis(REDUCED_DURATION_MS)),
            MotionMode::Off => None,
        }
    }

    /// Animates the fraction toward `target` (0.0 or 1.0).
    fn animate_to(&mut self, target: f64, motion: MotionMode) {
        self.target = target;
        match Self::duration_for(motion) {
            Some(duration) => self
                .transition
                .animate_to(target, duration, Easing::EaseInOut),
            None => self.transition.set(target),
        }
    }

    /// Starts showing the sidebar (push layout).
    pub fn show(&mut self, motion: MotionMode) {
        self.animate_to(1.0, motion);
    }

    /// Starts hiding the sidebar (push shrink).
    pub fn hide(&mut self, motion: MotionMode) {
        self.animate_to(0.0, motion);
    }

    /// Snaps instantly to hidden (resize below the minimum sidebar width).
    pub fn snap_hidden(&mut self) {
        self.target = 0.0;
        self.transition.set(0.0);
    }

    /// Reconciles the animation target with the logical visibility; returns
    /// `true` when a new transition was started.
    pub fn sync(&mut self, visible: bool, motion: MotionMode) -> bool {
        let target = if visible { 1.0 } else { 0.0 };
        if self.target == target {
            return false;
        }
        if visible {
            self.show(motion);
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
}

/// Computes the sidebar layout for `viewport_width` from logical state.
///
/// Pinned visibility comes from `prefs.sidebar`; hover applies only when not
/// pinned, the pointer is flagged at the left edge, no blocking overlay is
/// open, and the viewport can host a sidebar. Both use the same push
/// layout. While a transition runs, the live fraction drives the width;
/// otherwise the fraction snaps to the logical target so settled renders
/// never depend on animator history.
#[must_use]
pub fn compute_layout(state: &TuiAppState, viewport_width: u16) -> SidebarLayout {
    let anim = &state.sidebar_anim;
    let pinned = state.sidebar_visible(viewport_width);
    let hover = !pinned
        && state.sidebar_hover
        && viewport_width >= MIN_SIDEBAR_COLS
        && !state.has_open_overlay();
    let logical_visible = pinned || hover;
    let fraction = if anim.is_animating() {
        anim.fraction()
    } else if logical_visible {
        1.0
    } else {
        0.0
    };
    let max_width = SIDEBAR_WIDTH.min(viewport_width.saturating_sub(MAIN_MIN_COLS));
    let width = ((fraction * f64::from(SIDEBAR_WIDTH)).round() as u16).min(max_width);
    if width < MIN_DRAWN_WIDTH || viewport_width < MIN_SIDEBAR_COLS {
        SidebarLayout::Hidden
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
        anim.show(MotionMode::Off);
        assert!(!anim.is_animating());
        assert_eq!(anim.fraction(), 1.0);
        anim.hide(MotionMode::Off);
        assert_eq!(anim.fraction(), 0.0);
    }

    #[test]
    fn sync_only_restarts_on_target_change() {
        let mut anim = SidebarAnimator::new();
        assert!(!anim.sync(false, MotionMode::Off));
        assert!(anim.sync(true, MotionMode::Off));
        assert!(!anim.sync(true, MotionMode::Off));
        assert!(anim.sync(false, MotionMode::Off));
        assert!(!anim.sync(false, MotionMode::Off));
    }

    #[test]
    fn full_motion_transition_completes_after_duration() {
        let mut anim = SidebarAnimator::new();
        anim.show(MotionMode::Full);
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
        assert!(SidebarLayout::Pinned(12).is_visible());
        assert!(!SidebarLayout::Hidden.is_visible());
    }
}
