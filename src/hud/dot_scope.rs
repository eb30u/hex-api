//! Dot scope configuration and auto-level calculation.

use serde::{Deserialize, Serialize};

use crate::hud::spring::MORPH;

mod scope;
pub use scope::*;

pub const MAX_COLUMNS: usize = 96;
pub const MAX_ROWS: usize = 15;
pub const MAX_DOTS: usize = 1024;
pub const PLATE_HEIGHT: f32 = 26.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tuning {
    pub columns: f32,
    pub rows: f32,
    pub spacing: f32,
    pub width: f32,
    pub processing_width: f32,
    pub height: f32,
    pub braid_speed: f32,
    pub helix_cycles: f32,
    pub gain: f32,
    pub response: f32,
    pub release: f32,
    pub history_speed: f32,
    pub phosphor: f32,
    pub glow: f32,
    pub saturation: f32,
    pub shimmer_pass: f32,
    pub shimmer: f32,
    pub transition: f32,
    pub bounce: f32,
    pub auto_level: bool,
    pub auto_release: f32,
    pub noise_floor: f32,
    pub processing: Processing,
    pub placement: Placement,
    pub pretend_notch: bool,
    pub island_spread: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Processing {
    Sweep,
    #[default]
    Flow,
    Pulse,
}

impl Processing {
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ALL: [Self; 3] = [Self::Sweep, Self::Flow, Self::Pulse];
}

impl Tuning {
    #[allow(dead_code)]
    pub fn columns_in(&self, room: f32, edge: f32) -> f32 {
        (((room - 2.0 * edge) / self.spacing + 1e-3).floor() + 1.0).max(1.0)
    }

    pub fn clamped(mut self) -> Self {
        let clamp = |v: f32, min: f32, max: f32, def: f32| {
            if v.is_finite() { v.clamp(min, max) } else { def }
        };
        let d = Self::default();
        self.columns = clamp(self.columns, 11.0, MAX_COLUMNS as f32, d.columns).round();
        self.rows = clamp(self.rows, 3.0, MAX_ROWS as f32, d.rows).round();
        self.spacing = clamp(self.spacing, 1.6, 4.0, d.spacing);
        self.width = clamp(self.width, 40.0, 280.0, d.width);
        self.processing_width = clamp(self.processing_width, 26.0, 280.0, d.processing_width);
        self.height = clamp(self.height, 14.0, 40.0, d.height);
        self.braid_speed = clamp(self.braid_speed, 0.0, 3.0, d.braid_speed);
        self.helix_cycles = clamp(self.helix_cycles, 0.0, 4.0, d.helix_cycles);
        self.gain = clamp(self.gain, 0.25, 3.0, d.gain);
        self.response = clamp(self.response, 1.0, 16.0, d.response);
        self.release = clamp(self.release, 0.03, 0.6, d.release);
        self.history_speed = clamp(self.history_speed, 40.0, 400.0, d.history_speed);
        self.phosphor = clamp(self.phosphor, 0.05, 1.5, d.phosphor);
        self.glow = clamp(self.glow, 0.0, 3.0, d.glow);
        self.saturation = clamp(self.saturation, 0.0, 2.5, d.saturation);
        self.shimmer_pass = clamp(self.shimmer_pass, 0.2, 1.5, d.shimmer_pass);
        self.shimmer = clamp(self.shimmer, 0.0, 2.5, d.shimmer);
        self.transition = clamp(self.transition, 0.1, 0.8, d.transition);
        self.bounce = clamp(self.bounce, 0.0, 0.6, d.bounce);
        self.auto_release = clamp(self.auto_release, 0.5, 10.0, d.auto_release);
        self.noise_floor = clamp(self.noise_floor, -80.0, -30.0, d.noise_floor);
        self.island_spread = clamp(self.island_spread, 0.0, 60.0, d.island_spread);
        let rows = (MAX_DOTS / self.columns as usize).min(MAX_ROWS);
        self.rows = self.rows.min(rows as f32);
        self
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Placement {
    #[default]
    Below,
    MenuBar,
    Notch,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            columns: 43.0,
            rows: 9.0,
            spacing: 2.6,
            width: 112.0,
            processing_width: 76.0,
            height: PLATE_HEIGHT,
            braid_speed: 1.0,
            helix_cycles: 1.6,
            gain: 1.0,
            response: 6.5,
            release: 0.15,
            history_speed: 150.0,
            phosphor: 0.6,
            glow: 1.0,
            saturation: 1.0,
            shimmer_pass: 0.55,
            shimmer: 1.0,
            transition: MORPH.duration,
            bounce: MORPH.bounce,
            auto_level: true,
            auto_release: 3.0,
            noise_floor: -60.0,
            processing: Processing::default(),
            placement: Placement::default(),
            pretend_notch: false,
            island_spread: 28.0,
        }
    }
}

pub fn loudness(rms: f32) -> f32 {
    20.0 * (rms.max(0.0) + 1e-6).log10()
}

pub fn fixed_level(loudness: f32) -> f32 {
    ((loudness + 40.0) / 30.0).clamp(0.0, 1.0)
}

const AUTO_MIN_SPAN: f32 = 16.0;
const AUTO_RANGE: f32 = 24.0;
const AUTO_ROOM_MARGIN: f32 = 5.0;
const AUTO_ATTACK: f32 = 0.04;
const ROOM_FALL: f32 = 0.3;
const ROOM_RISE: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoLevel {
    peak: f32,
    room: f32,
}

impl Default for AutoLevel {
    fn default() -> Self {
        Self {
            peak: -30.0,
            room: -55.0,
        }
    }
}

impl AutoLevel {
    pub fn step(&mut self, loudness: f32, h: f32, release: f32, noise_floor: f32) -> f32 {
        let db = loudness.max(-120.0);
        let follow = |value: &mut f32, target: f32, time: f32| {
            *value += (target - *value) * (1.0 - (-h / time.max(1e-3)).exp());
        };
        let room_time = if db < self.room { ROOM_FALL } else { ROOM_RISE };
        follow(&mut self.room, db, room_time);
        let lowest = self.room.max(noise_floor) + AUTO_MIN_SPAN;
        if db > self.peak {
            follow(&mut self.peak, db, AUTO_ATTACK);
        } else {
            follow(&mut self.peak, lowest, release);
        }
        self.peak = self.peak.max(lowest);
        self.level(db, noise_floor)
    }

    pub fn level(&self, loudness: f32, noise_floor: f32) -> f32 {
        let low = (self.room.max(noise_floor) + AUTO_ROOM_MARGIN).max(self.peak - AUTO_RANGE);
        ((loudness - low) / (self.peak - low).max(1.0)).clamp(0.0, 1.0)
    }
}
