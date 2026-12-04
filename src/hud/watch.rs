//! Windows HUD first-frame watch & failure backoff.

use std::time::{Duration, Instant};

use crate::config::HudPosition;

#[derive(Default)]
pub struct Watch {
    pub position: HudPosition,
    pub logged: Option<String>,
    pub described: bool,
    pub first_frame: FirstFrame,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PriorFailure {
    failures: u32,
    reason: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub enum FirstFrame {
    #[default]
    Idle,
    Waiting {
        attempt: u64,
        started: Instant,
        presents: u64,
        prior: Option<PriorFailure>,
    },
    Presented {
        attempt: u64,
    },
    Failed {
        attempt: u64,
        failures: u32,
        until: Instant,
        reason: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HideAttempt {
    pub attempt: u64,
    presents: u64,
}

pub struct FirstFrameCheck {
    pub reason: Option<String>,
    pub hide: Option<HideAttempt>,
    pub backoff: Option<Duration>,
}

pub const FIRST_FRAME: Duration = Duration::from_millis(1500);
pub const HUD_BACKOFF: Duration = Duration::from_secs(60);
pub const HUD_BACKOFF_MAX: Duration = Duration::from_secs(30 * 60);

pub fn backoff_after(failures: u32) -> Duration {
    HUD_BACKOFF
        .saturating_mul(1 << failures.saturating_sub(1).min(5))
        .min(HUD_BACKOFF_MAX)
}

impl FirstFrame {
    pub fn start(&mut self, at: Instant, presents: u64) -> bool {
        if self.backing_off(at) {
            return false;
        }
        let (attempt, prior) = match std::mem::take(self) {
            Self::Idle => (1, None),
            Self::Waiting { attempt, prior, .. } => (attempt + 1, prior),
            Self::Presented { attempt } => (attempt + 1, None),
            Self::Failed {
                attempt,
                failures,
                reason,
                ..
            } => (attempt + 1, Some(PriorFailure { failures, reason })),
        };
        *self = Self::Waiting {
            attempt,
            started: at,
            presents,
            prior,
        };
        true
    }

    pub fn backing_off(&self, now: Instant) -> bool {
        matches!(self, Self::Failed { until, .. } if now < *until)
    }

    pub fn failed(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }

    pub fn failed_attempts(&self) -> u32 {
        match self {
            Self::Failed { failures, .. } => *failures,
            Self::Waiting {
                prior: Some(prior), ..
            } => prior.failures,
            Self::Idle | Self::Waiting { prior: None, .. } | Self::Presented { .. } => 0,
        }
    }

    fn current_attempt(&self) -> Option<u64> {
        match self {
            Self::Idle => None,
            Self::Waiting { attempt, .. }
            | Self::Presented { attempt }
            | Self::Failed { attempt, .. } => Some(*attempt),
        }
    }

    fn unpresented(&self) -> Option<&str> {
        match self {
            Self::Failed { reason, .. } => Some(reason.as_str()),
            Self::Waiting {
                prior: Some(prior), ..
            } => Some(prior.reason.as_str()),
            Self::Idle | Self::Waiting { prior: None, .. } | Self::Presented { .. } => None,
        }
    }

    pub fn should_apply_hide(&self, hide: HideAttempt, presents: u64) -> bool {
        self.current_attempt() == Some(hide.attempt) && hide.presents == presents
    }

    pub fn poll(
        &mut self,
        now: Instant,
        presents: u64,
        failure: Option<&str>,
        surface: Option<&str>,
    ) -> FirstFrameCheck {
        let ready = matches!(
            self,
            Self::Waiting { started, .. } if now.saturating_duration_since(*started) >= FIRST_FRAME
        );
        if ready {
            let Self::Waiting {
                attempt,
                presents: baseline,
                prior,
                ..
            } = std::mem::take(self)
            else {
                unreachable!();
            };
            if presents == baseline {
                let failures = prior.map_or(0, |p| p.failures).saturating_add(1);
                let cooldown = backoff_after(failures);
                let reason = format!(
                    "shown but presented no frame in {} ms; surface: {}",
                    FIRST_FRAME.as_millis(),
                    surface.unwrap_or("none")
                );
                *self = Self::Failed {
                    attempt,
                    failures,
                    until: now + cooldown,
                    reason: reason.clone(),
                };
                return FirstFrameCheck {
                    reason: failure.map(str::to_owned).or(Some(reason)),
                    hide: Some(HideAttempt { attempt, presents }),
                    backoff: Some(cooldown),
                };
            }
            *self = Self::Presented { attempt };
            return FirstFrameCheck {
                reason: None,
                hide: None,
                backoff: None,
            };
        }
        if let Self::Waiting {
            attempt,
            presents: baseline,
            ..
        } = self
            && presents > *baseline
        {
            *self = Self::Presented { attempt: *attempt };
        }
        FirstFrameCheck {
            reason: failure
                .map(str::to_owned)
                .or_else(|| self.unpresented().map(str::to_owned)),
            hide: None,
            backoff: None,
        }
    }
}
