//! Smooth exponential momentum scrolling for GPUI `ScrollHandle` containers (60–360Hz buttery feel).

use gpui::{Point, ScrollHandle, px};
use std::collections::HashMap;

#[derive(Clone)]
pub struct SmoothAxis {
    pub handle: ScrollHandle,
    pub target_y: f32,
    pub current_y: f32,
    pub active: bool,
    pub no_clamp_fallback: f32,
}

impl Default for SmoothAxis {
    fn default() -> Self {
        Self {
            handle: ScrollHandle::new(),
            target_y: 0.0,
            current_y: 0.0,
            active: false,
            no_clamp_fallback: 0.0,
        }
    }
}

#[derive(Default)]
pub struct SmoothScrollBank {
    axes: HashMap<&'static str, SmoothAxis>,
}

impl SmoothScrollBank {
    pub fn handle(&mut self, key: &'static str) -> ScrollHandle {
        self.axes.entry(key).or_default().handle.clone()
    }

    pub fn current_y(&mut self, key: &'static str) -> f32 {
        self.axes.entry(key).or_default().current_y
    }

    pub fn push_wheel_y(&mut self, key: &'static str, delta_px: f32, max_y_hint: Option<f32>) {
        let entry = self.axes.entry(key).or_default();
        if !entry.active {
            let cur = f32::from(entry.handle.offset().y);
            entry.current_y = cur;
            entry.target_y = cur;
        }
        let max_neg = if let Some(h) = max_y_hint {
            -h.max(0.0)
        } else {
            let m = f32::from(entry.handle.max_offset().y);
            if m > 0.5 { -m } else { -120_000.0 }
        };
        // Amplify classic notched mouse wheel slightly for responsive Windows feel.
        entry.target_y = (entry.target_y + delta_px * 1.35).clamp(max_neg, 0.0);
        entry.no_clamp_fallback = max_neg;
        entry.active = true;
    }

    /// Advances all active smooth scroll springs. Returns `true` if any container is still gliding.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        let dt = dt_secs.clamp(0.001, 0.05);
        // Frame-rate independent exponential smoothing (~14.5 feels crisp and Apple-fluid).
        let k = 1.0 - (-14.5 * dt).exp();
        let mut any_active = false;
        for axis in self.axes.values_mut() {
            if !axis.active {
                continue;
            }
            let max_off = f32::from(axis.handle.max_offset().y);
            if max_off > 0.5 {
                axis.target_y = axis.target_y.clamp(-max_off, 0.0);
            }
            let diff = axis.target_y - axis.current_y;
            if diff.abs() < 0.35 {
                axis.current_y = axis.target_y;
                axis.active = false;
            } else {
                axis.current_y += diff * k;
                any_active = true;
            }
            axis.handle.set_offset(Point {
                x: px(0.0),
                y: px(axis.current_y),
            });
        }
        any_active
    }
}
