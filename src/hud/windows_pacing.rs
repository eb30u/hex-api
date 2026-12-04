//! Windows HUD frame pacing (~60 Hz cap).

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use rune::Tx;

use super::{Hud, HudEvent, RESHOW_AFTER};

pub const HUD_FRAME: Duration = Duration::from_micros(16_667);

pub fn should_arm(
    wants: bool,
    last_drawn: Option<Instant>,
    polled_at: Option<Instant>,
    now: Instant,
) -> bool {
    wants
        && last_drawn.is_some_and(|at| {
            polled_at.is_none_or(|polled| at > polled)
                || now.saturating_duration_since(at) < RESHOW_AFTER
        })
}

pub fn wall_dt(stepped_at: Option<Instant>, now: Instant, fallback: f32) -> f32 {
    stepped_at.map_or(fallback, |at| now.saturating_duration_since(at).as_secs_f32())
}

pub fn meter_update(hud: &mut Hud, event: HudEvent) -> bool {
    let draws = !hud.armed;
    hud.handle(event);
    draws
}

pub fn poll(hud: &mut Hud, _now: f64, tx: &mut Tx) -> bool {
    let wants = hud.animating.load(Ordering::Acquire) && hud.is_shown();
    let now = Instant::now();
    hud.armed = should_arm(wants, hud.last_drawn, hud.polled_at, now);
    hud.polled_at = Some(now);
    if hud.armed {
        tx.wake_after(HUD_FRAME);
    }
    false
}
