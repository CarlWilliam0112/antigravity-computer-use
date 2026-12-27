//! Smooth cubic ease-out cursor motion interpolator and micro-animation state machine.
//!
//! Drives the ~60fps Win32 `WM_TIMER` ONLY while an animation (motion, click ripple,
//! or feedback pulse) is active, dropping to 0% CPU when stationary.

use acu_core::{CursorPhase, PhysicalPoint};
use std::time::{Duration, Instant};

/// Standard animation frame interval (~60 FPS).
pub const ANIMATION_TICK_MS: u32 = 16;

/// Default duration for expanding click ripple micro-animation.
pub const CLICK_RIPPLE_DURATION_MS: u64 = 460;

/// Default duration for Verified / Failed badge entrance pulse.
pub const FEEDBACK_PULSE_DURATION_MS: u64 = 320;

/// Cubic ease-out curve: fast smooth launch, gentle precise arrival (`1 - (1 - t)^3`).
#[inline]
pub fn ease_out_cubic(t: f64) -> f64 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Linearly interpolate two physical points using an easing parameter `e in [0, 1]`.
#[inline]
pub fn lerp_point(from: PhysicalPoint, to: PhysicalPoint, e: f64) -> PhysicalPoint {
    let x = from.x as f64 + (to.x as f64 - from.x as f64) * e;
    let y = from.y as f64 + (to.y as f64 - from.y as f64) * e;
    PhysicalPoint::new(x.round() as i32, y.round() as i32)
}

/// Snapshot of animated visual parameters sampled at a specific instant for rendering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimationSample {
    /// Current interpolated AI cursor tip in virtual desktop physical coordinates.
    pub position: PhysicalPoint,
    /// Click ripple progress in `[0.0, 1.0]` when a click ripple is active, else `None`.
    pub ripple_progress: Option<f64>,
    /// Badge pop-in / pulse progress in `[0.0, 1.0]` (1.0 when settled).
    pub feedback_progress: f64,
    /// Whether motion has finished settling at target position.
    pub motion_complete: bool,
    /// Whether ANY animation is still running (determines if 60fps timer stays active).
    pub is_animating: bool,
}

/// Tracks active cursor motion, click ripple, and feedback badge animations.
#[derive(Debug, Clone)]
pub struct CursorAnimator {
    has_position: bool,
    start_pos: PhysicalPoint,
    target_pos: PhysicalPoint,
    current_pos: PhysicalPoint,
    motion_start: Instant,
    motion_duration: Duration,
    motion_active: bool,

    ripple_start: Option<Instant>,
    ripple_duration: Duration,

    feedback_start: Option<Instant>,
    feedback_duration: Duration,
}

impl Default for CursorAnimator {
    fn default() -> Self {
        Self::new()
    }
}

impl CursorAnimator {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            has_position: false,
            start_pos: PhysicalPoint::default(),
            target_pos: PhysicalPoint::default(),
            current_pos: PhysicalPoint::default(),
            motion_start: now,
            motion_duration: Duration::ZERO,
            motion_active: false,
            ripple_start: None,
            ripple_duration: Duration::from_millis(CLICK_RIPPLE_DURATION_MS),
            feedback_start: None,
            feedback_duration: Duration::from_millis(FEEDBACK_PULSE_DURATION_MS),
        }
    }

    /// Current rendered cursor position.
    pub fn current_position(&self) -> PhysicalPoint {
        self.current_pos
    }

    /// Scale click ripple and feedback badge durations cleanly (e.g., `1.0` Normal, `1.8` Demo).
    pub fn set_speed_scale(&mut self, scale: f64) {
        let clamped = if scale.is_finite() {
            scale.clamp(0.25, 5.0)
        } else {
            1.0
        };
        self.ripple_duration =
            Duration::from_millis(((CLICK_RIPPLE_DURATION_MS as f64) * clamped).round() as u64);
        self.feedback_duration =
            Duration::from_millis(((FEEDBACK_PULSE_DURATION_MS as f64) * clamped).round() as u64);
    }

    /// Start moving smoothly toward `target` over `animate_ms` milliseconds.
    /// Returns `true` if a multi-frame motion animation was started, `false` if snapped immediately.
    pub fn set_target(&mut self, target: PhysicalPoint, animate_ms: u32, now: Instant) -> bool {
        // Sample current position first if a previous animation was mid-flight.
        if self.motion_active {
            let s = self.sample(now);
            self.current_pos = s.position;
        }

        if !self.has_position || animate_ms == 0 || self.current_pos.chebyshev_distance(target) <= 1
        {
            self.has_position = true;
            self.start_pos = target;
            self.target_pos = target;
            self.current_pos = target;
            self.motion_start = now;
            self.motion_duration = Duration::ZERO;
            self.motion_active = false;
            return false;
        }

        self.start_pos = self.current_pos;
        self.target_pos = target;
        self.motion_start = now;
        self.motion_duration = Duration::from_millis(animate_ms as u64);
        self.motion_active = true;
        true
    }

    /// Trigger phase-specific micro-animations (click ripple or feedback badge pulse).
    pub fn trigger_phase(&mut self, phase: CursorPhase, now: Instant) {
        match phase {
            CursorPhase::Clicking => {
                self.ripple_start = Some(now);
            }
            CursorPhase::Verified
            | CursorPhase::Failed
            | CursorPhase::Paused
            | CursorPhase::EmergencyStopped => {
                self.feedback_start = Some(now);
            }
            CursorPhase::Idle => {
                self.ripple_start = None;
                self.feedback_start = None;
                self.motion_active = false;
            }
            _ => {}
        }
    }

    /// Immediately stop all ongoing animations (e.g., on Emergency Stop or session clear).
    pub fn cancel_all(&mut self) {
        self.motion_active = false;
        self.current_pos = self.target_pos;
        self.ripple_start = None;
        self.feedback_start = None;
    }

    /// Reset cursor position tracking (e.g., when hidden/cleared so next show snaps cleanly).
    pub fn reset(&mut self) {
        self.has_position = false;
        self.motion_active = false;
        self.ripple_start = None;
        self.feedback_start = None;
    }

    /// Sample and advance animation state at `now`.
    pub fn sample(&mut self, now: Instant) -> AnimationSample {
        // 1. Position interpolation
        if self.motion_active {
            let elapsed = now.saturating_duration_since(self.motion_start);
            if elapsed >= self.motion_duration || self.motion_duration.is_zero() {
                self.current_pos = self.target_pos;
                self.motion_active = false;
            } else {
                let t = elapsed.as_secs_f64() / self.motion_duration.as_secs_f64();
                let eased = ease_out_cubic(t);
                self.current_pos = lerp_point(self.start_pos, self.target_pos, eased);
            }
        }

        // 2. Click ripple progress
        let ripple_progress = if let Some(start) = self.ripple_start {
            let elapsed = now.saturating_duration_since(start);
            if elapsed >= self.ripple_duration {
                self.ripple_start = None;
                None
            } else {
                Some((elapsed.as_secs_f64() / self.ripple_duration.as_secs_f64()).clamp(0.0, 1.0))
            }
        } else {
            None
        };

        // 3. Feedback badge entrance pulse
        let feedback_progress = if let Some(start) = self.feedback_start {
            let elapsed = now.saturating_duration_since(start);
            if elapsed >= self.feedback_duration {
                self.feedback_start = None;
                1.0
            } else {
                ease_out_cubic(elapsed.as_secs_f64() / self.feedback_duration.as_secs_f64())
            }
        } else {
            1.0
        };

        let is_animating =
            self.motion_active || ripple_progress.is_some() || self.feedback_start.is_some();

        AnimationSample {
            position: self.current_pos,
            ripple_progress,
            feedback_progress,
            motion_complete: !self.motion_active,
            is_animating,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_ease_out_monotonic_and_bounded() {
        assert_eq!(ease_out_cubic(-0.5), 0.0);
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(2.0), 1.0);

        // Ease-out progresses faster in first half than linear
        let mid = ease_out_cubic(0.5);
        assert!((mid - 0.875).abs() < 1e-9, "expected 0.875, got {mid}");

        let mut prev = 0.0;
        for i in 1..=100 {
            let v = ease_out_cubic(i as f64 / 100.0);
            assert!(v >= prev, "ease_out_cubic must be monotonic");
            prev = v;
        }
    }

    #[test]
    fn animator_interpolates_and_becomes_idle_after_duration() {
        let mut anim = CursorAnimator::new();
        let t0 = Instant::now();

        // First target snaps immediately so cursor doesn't fly in from (0, 0).
        let started_first = anim.set_target(PhysicalPoint::new(100, 200), 280, t0);
        assert!(!started_first);
        let s0 = anim.sample(t0);
        assert_eq!(s0.position, PhysicalPoint::new(100, 200));
        assert!(!s0.is_animating);

        // Second target animates smoothly across negative and positive coordinates.
        let started_second = anim.set_target(PhysicalPoint::new(-300, 600), 200, t0);
        assert!(started_second);

        let mid = anim.sample(t0 + Duration::from_millis(100));
        assert!(mid.is_animating);
        assert!(!mid.motion_complete);
        // At t=0.5, ease_out_cubic = 0.875 -> x = 100 + (-400)*0.875 = -250, y = 200 + 400*0.875 = 550
        assert_eq!(mid.position, PhysicalPoint::new(-250, 550));

        let end = anim.sample(t0 + Duration::from_millis(200));
        assert_eq!(end.position, PhysicalPoint::new(-300, 600));
        assert!(end.motion_complete);
        assert!(!end.is_animating);
    }

    #[test]
    fn click_ripple_runs_and_terminates_cleanly() {
        let mut anim = CursorAnimator::new();
        let t0 = Instant::now();
        anim.set_target(PhysicalPoint::new(50, 50), 0, t0);
        anim.trigger_phase(CursorPhase::Clicking, t0);

        let mid = anim.sample(t0 + Duration::from_millis(230));
        assert!(mid.is_animating);
        let rp = mid.ripple_progress.expect("ripple should be active");
        assert!(rp > 0.45 && rp < 0.55);

        let done = anim.sample(t0 + Duration::from_millis(CLICK_RIPPLE_DURATION_MS + 10));
        assert!(done.ripple_progress.is_none());
        assert!(!done.is_animating);
    }

    #[test]
    fn speed_scale_extends_ripple_and_feedback_durations() {
        let mut anim = CursorAnimator::new();
        anim.set_speed_scale(1.8);
        let t0 = Instant::now();
        anim.set_target(PhysicalPoint::new(50, 50), 0, t0);
        anim.trigger_phase(CursorPhase::Clicking, t0);

        // Still active well past the normal 460ms ripple duration when scaled by 1.8 (828ms)
        let mid = anim.sample(t0 + Duration::from_millis(CLICK_RIPPLE_DURATION_MS + 50));
        assert!(mid.is_animating);
        assert!(mid.ripple_progress.is_some());

        // Completes cleanly after scaled duration
        let done = anim.sample(t0 + Duration::from_millis(900));
        assert!(done.ripple_progress.is_none());
        assert!(!done.is_animating);
    }
}
