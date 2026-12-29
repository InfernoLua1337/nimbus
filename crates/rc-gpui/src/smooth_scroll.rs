//! Smooth exponential momentum scrolling for GPUI `ScrollHandle` containers (vertical & horizontal).

use gpui::{Point, ScrollHandle, px};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum ScrollKey {
    Named(&'static str),
    Indexed(&'static str, usize),
}

impl From<&'static str> for ScrollKey {
    fn from(name: &'static str) -> Self {
        Self::Named(name)
    }
}

impl From<(&'static str, usize)> for ScrollKey {
    fn from((name, idx): (&'static str, usize)) -> Self {
        Self::Indexed(name, idx)
    }
}

/// Smooth inertial horizontal scroll state using dt-invariant exponential ease-out (~220 ms settle)
/// with automatic sleep (0% CPU when settled) and first-frame idle-spike protection.
#[derive(Clone, Debug, Default)]
pub struct SmoothHorizontalScroll {
    pub target_x: f32,
    pub current_x: f32,
    pub active: bool,
    just_started: bool,
}

impl SmoothHorizontalScroll {
    /// Exponential decay rate: `3 / 13.5 ≈ 222 ms` to 95% settle (~180–240 ms ease-out feel).
    const DECAY_RATE: f32 = 13.5;
    /// Stop threshold in logical pixels; snaps cleanly to whole pixels and halts ticks.
    const SETTLE_EPS_PX: f32 = 0.15;

    /// Queues a delta in logical pixels (positive = scroll left toward 0, negative = scroll right).
    pub fn push_delta(&mut self, handle_x: f32, delta_px: f32, max_offset_x: f32) {
        if delta_px.abs() < 0.01 {
            return;
        }
        if !self.active {
            self.current_x = handle_x;
            self.target_x = handle_x;
            self.just_started = true;
        }
        let max_neg = if max_offset_x > 0.5 {
            -max_offset_x
        } else {
            -160_000.0
        };
        let next = (self.target_x + delta_px).clamp(max_neg, 0.0);
        if (next - self.current_x).abs() > Self::SETTLE_EPS_PX {
            self.target_x = next;
            self.active = true;
        } else {
            self.target_x = next;
            self.current_x = next.round();
            self.active = false;
            self.just_started = false;
        }
    }

    /// Advances interpolation by `dt_secs`. Returns `Some(new_x)` when the handle should update,
    /// or `None` when completely idle (0% CPU).
    #[cfg(test)]
    pub fn step(
        &mut self,
        dt_secs: f32,
        max_offset_x: f32,
        animations_enabled: bool,
    ) -> Option<f32> {
        self.step_with_max_first_dt(dt_secs, max_offset_x, 1.0 / 60.0, animations_enabled)
    }

    pub fn step_with_max_first_dt(
        &mut self,
        dt_secs: f32,
        max_offset_x: f32,
        first_frame_max_dt: f32,
        animations_enabled: bool,
    ) -> Option<f32> {
        if !self.active {
            return None;
        }
        if max_offset_x > 0.5 {
            self.target_x = self.target_x.clamp(-max_offset_x, 0.0);
            self.current_x = self.current_x.clamp(-max_offset_x, 0.0);
        }
        // Protect first frame after idle against stale 50 ms frame delta teleporting 50%+ at once.
        let dt = if self.just_started {
            self.just_started = false;
            dt_secs.clamp(0.001, first_frame_max_dt.clamp(0.004, 1.0 / 60.0))
        } else {
            dt_secs.clamp(0.001, 0.05)
        };
        let diff = self.target_x - self.current_x;
        if diff.abs() <= Self::SETTLE_EPS_PX || !animations_enabled {
            self.current_x = self.target_x.round();
            self.target_x = self.current_x;
            self.active = false;
            return Some(self.current_x);
        }
        let k = 1.0 - (-Self::DECAY_RATE * dt).exp();
        self.current_x += diff * k;
        if (self.target_x - self.current_x).abs() <= Self::SETTLE_EPS_PX {
            self.current_x = self.target_x.round();
            self.target_x = self.current_x;
            self.active = false;
        }
        Some(self.current_x)
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active
    }
}

#[derive(Clone, Default)]
pub struct SmoothAxis {
    pub handle: ScrollHandle,
    pub horiz: SmoothHorizontalScroll,
    pub target_y: f32,
    pub current_y: f32,
    pub active_y: bool,
    just_started_y: bool,
}

#[derive(Default)]
pub struct SmoothScrollBank {
    axes: HashMap<ScrollKey, SmoothAxis>,
}

impl SmoothScrollBank {
    pub fn handle(&mut self, key: impl Into<ScrollKey>) -> ScrollHandle {
        self.axes.entry(key.into()).or_default().handle.clone()
    }

    pub fn current_y(&mut self, key: impl Into<ScrollKey>) -> f32 {
        let entry = self.axes.entry(key.into()).or_default();
        if entry.active_y {
            entry.current_y
        } else {
            f32::from(entry.handle.offset().y)
        }
    }

    pub fn current_x(&mut self, key: impl Into<ScrollKey>) -> f32 {
        let entry = self.axes.entry(key.into()).or_default();
        if entry.horiz.is_active() {
            entry.horiz.current_x
        } else {
            f32::from(entry.handle.offset().x)
        }
    }

    pub fn max_offset_x(&mut self, key: impl Into<ScrollKey>) -> f32 {
        let entry = self.axes.entry(key.into()).or_default();
        f32::from(entry.handle.max_offset().x)
    }

    pub fn is_active(&self) -> bool {
        self.axes
            .values()
            .any(|axis| axis.active_y || axis.horiz.is_active())
    }

    /// Immediately resets vertical scroll offset to `0.0` (e.g. when switching Settings tabs).
    pub fn reset_y(&mut self, key: impl Into<ScrollKey>) {
        let entry = self.axes.entry(key.into()).or_default();
        entry.current_y = 0.0;
        entry.target_y = 0.0;
        entry.active_y = false;
        entry.just_started_y = false;
        entry.handle.set_offset(Point {
            x: entry.handle.offset().x,
            y: px(0.0),
        });
    }

    /// Handles vertical scroll input from both discrete mouse wheels and precise trackpads.
    /// - `precise == true` (Wayland touchpad / smooth high-res wheel): tracks fingers 1:1 with
    ///   zero spring lag and zero amplification.
    /// - `precise == false` (discrete wheel clicks): applies smooth exponential ease-out momentum.
    pub fn push_scroll_y(
        &mut self,
        key: impl Into<ScrollKey>,
        delta_px: f32,
        precise: bool,
        max_y_hint: Option<f32>,
    ) {
        if delta_px.abs() < 0.01 {
            return;
        }
        let entry = self.axes.entry(key.into()).or_default();
        let max_neg = if let Some(h) = max_y_hint {
            -h.max(0.0)
        } else {
            let m = f32::from(entry.handle.max_offset().y);
            if m > 0.5 { -m } else { -160_000.0 }
        };
        if precise {
            let base = if entry.active_y {
                entry.current_y
            } else {
                f32::from(entry.handle.offset().y)
            };
            let next = (base + delta_px).clamp(max_neg, 0.0);
            entry.current_y = next;
            entry.target_y = next;
            entry.active_y = false;
            entry.just_started_y = false;
            let cur = entry.handle.offset();
            entry.handle.set_offset(Point {
                x: cur.x,
                y: px(next),
            });
            return;
        }
        if !entry.active_y {
            let cur = f32::from(entry.handle.offset().y);
            entry.current_y = cur;
            entry.target_y = cur;
            entry.just_started_y = true;
        }
        // Wayland discrete wheel emits SCROLL_LINES=3.0 (~156px at 52px/line); keep step balanced.
        let gain = if cfg!(target_os = "linux") { 0.72 } else { 1.2 };
        let next = (entry.target_y + delta_px * gain).clamp(max_neg, 0.0);
        if (next - entry.current_y).abs() > 0.45 {
            entry.target_y = next;
            entry.active_y = true;
        }
    }

    pub fn push_wheel_y(
        &mut self,
        key: impl Into<ScrollKey>,
        delta_px: f32,
        max_y_hint: Option<f32>,
    ) {
        self.push_scroll_y(key, delta_px, false, max_y_hint);
    }

    /// Handles horizontal scroll input from both discrete mouse wheels and precise trackpads.
    pub fn push_scroll_x(
        &mut self,
        key: impl Into<ScrollKey>,
        delta_px: f32,
        precise: bool,
        max_x_hint: Option<f32>,
    ) {
        if delta_px.abs() < 0.01 {
            return;
        }
        if precise {
            let entry = self.axes.entry(key.into()).or_default();
            let max_x = max_x_hint.unwrap_or_else(|| f32::from(entry.handle.max_offset().x));
            let max_neg = if max_x > 0.5 { -max_x } else { -160_000.0 };
            let base = if entry.horiz.is_active() {
                entry.horiz.current_x
            } else {
                f32::from(entry.handle.offset().x)
            };
            let next = (base + delta_px).clamp(max_neg, 0.0);
            entry.horiz.current_x = next;
            entry.horiz.target_x = next;
            entry.horiz.active = false;
            let cur = entry.handle.offset();
            entry.handle.set_offset(Point {
                x: px(next),
                y: cur.y,
            });
            return;
        }
        let gain = if cfg!(target_os = "linux") { 0.78 } else { 1.15 };
        self.push_step_x(key, delta_px * gain, max_x_hint);
    }

    /// Applies an exact logical-pixel horizontal step (e.g. `< >` shelf arrows) with smooth ease-out.
    pub fn push_step_x(
        &mut self,
        key: impl Into<ScrollKey>,
        step_px: f32,
        max_x_hint: Option<f32>,
    ) {
        if step_px.abs() < 0.01 {
            return;
        }
        let entry = self.axes.entry(key.into()).or_default();
        let handle_x = f32::from(entry.handle.offset().x);
        let max_x = max_x_hint.unwrap_or_else(|| f32::from(entry.handle.max_offset().x));
        entry.horiz.push_delta(handle_x, step_px, max_x);
    }

    /// Advances all active smooth scroll springs. Keeps subpixel continuity while moving
    /// (avoiding integer-rounding staircase judder at high Hz) and snaps to whole pixels on settle.
    pub fn step_with_hz(&mut self, dt_secs: f32, monitor_hz: u32, animations_enabled: bool) -> bool {
        let first_frame_max_dt = (1.0 / monitor_hz.clamp(30, 360) as f32).clamp(0.004, 1.0 / 60.0);
        let mut any_active = false;
        for axis in self.axes.values_mut() {
            let mut changed_y = false;
            let mut changed_x = false;

            if axis.active_y {
                let dt_y = if axis.just_started_y {
                    axis.just_started_y = false;
                    dt_secs.clamp(0.001, first_frame_max_dt)
                } else {
                    dt_secs.clamp(0.001, 0.05)
                };
                let k_y = if animations_enabled {
                    1.0 - (-18.0 * dt_y).exp()
                } else {
                    1.0
                };
                let max_off = f32::from(axis.handle.max_offset().y);
                if max_off > 0.5 {
                    axis.target_y = axis.target_y.clamp(-max_off, 0.0);
                    axis.current_y = axis.current_y.clamp(-max_off, 0.0);
                }
                let diff = axis.target_y - axis.current_y;
                if diff.abs() <= 0.15 || !animations_enabled {
                    // Keep exact bounds at top/bottom so we never round away from a fractional `max_offset`.
                    let snapped = if max_off > 0.5 && (axis.target_y + max_off).abs() < 0.6 {
                        -max_off
                    } else if axis.target_y.abs() < 0.6 {
                        0.0
                    } else {
                        axis.target_y.round()
                    };
                    axis.current_y = snapped;
                    axis.target_y = snapped;
                    axis.active_y = false;
                } else {
                    axis.current_y += diff * k_y;
                    any_active = true;
                }
                changed_y = true;
            }

            if axis.horiz.is_active() {
                let max_off_x = f32::from(axis.handle.max_offset().x);
                if axis
                    .horiz
                    .step_with_max_first_dt(dt_secs, max_off_x, first_frame_max_dt, animations_enabled)
                    .is_some()
                {
                    changed_x = true;
                    if axis.horiz.is_active() {
                        any_active = true;
                    }
                }
            }

            if changed_x || changed_y {
                let cur = axis.handle.offset();
                axis.handle.set_offset(Point {
                    x: if changed_x {
                        let vx = if axis.horiz.is_active() {
                            axis.horiz.current_x
                        } else {
                            axis.horiz.current_x.round()
                        };
                        px(vx)
                    } else {
                        cur.x
                    },
                    y: if changed_y {
                        px(axis.current_y)
                    } else {
                        cur.y
                    },
                });
            }
        }
        any_active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_scroll_clamps_smoothly_and_sleeps_on_settle() {
        let mut h = SmoothHorizontalScroll::default();
        h.push_delta(0.0, -340.0, 500.0);
        assert!(h.is_active());
        assert_eq!(h.target_x, -340.0);

        // Even with a huge 50ms idle dt spike on frame 1, first step is bounded (~1/60s -> ~20% move, not 60%).
        let x1 = h.step(0.05, 500.0, true).expect("first frame updates");
        assert!(x1 < -40.0 && x1 > -100.0, "first step was {x1}");
        assert!(h.is_active());

        // After ~350ms at 60fps, should fully settle to -340 and deactivate (0% idle CPU).
        for _ in 0..45 {
            let _ = h.step(1.0 / 60.0, 500.0, true);
        }
        assert!(!h.is_active());
        assert_eq!(h.current_x, -340.0);
        assert!(h.step(1.0 / 60.0, 500.0, true).is_none());

        // Clamp against right boundary
        h.push_delta(-340.0, -500.0, 500.0);
        assert_eq!(h.target_x, -500.0);
        let snapped = h.step(1.0 / 60.0, 500.0, false).expect("instant when anim off");
        assert_eq!(snapped, -500.0);
        assert!(!h.is_active());
    }

    #[test]
    fn precise_scroll_tracks_one_to_one_without_momentum_lag() {
        let mut bank = SmoothScrollBank::default();
        bank.push_scroll_y("test_scroll", -42.5, true, Some(500.0));
        assert!(!bank.is_active());
        assert_eq!(bank.current_y("test_scroll"), -42.5);
        bank.push_scroll_y("test_scroll", -1000.0, true, Some(500.0));
        assert_eq!(bank.current_y("test_scroll"), -500.0);
        assert!(!bank.is_active());
    }
}
