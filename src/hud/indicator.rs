//! Dot scope HUD lifecycle state machine.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use crate::hud::dot_scope::{self, Pose, Scope, Stage, Tuning};

const SILENT: f32 = -120.0;
const COMPLETED_VISIBLE_DURATION: Duration = Duration::from_millis(100);
const FAILED_VISIBLE_DURATION: Duration = Duration::from_millis(600);

#[derive(Clone, Debug)]
pub enum HudEvent {
    Started,
    Meter { average: f32 },
    Submitted { job_id: u64 },
    Discarded,
    Cancelled,
    JobCompleted { job_id: u64 },
    JobFailed { job_id: u64 },
    Failed,
}

impl HudEvent {
    pub fn meter(samples: &[f32]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let count = samples.len() as f32;
        let mean = samples.iter().sum::<f32>() / count;
        let mut sum_of_squares = 0.0;
        for sample in samples {
            let centered = sample - mean;
            sum_of_squares += centered * centered;
        }
        Some(Self::Meter {
            average: (sum_of_squares / count).sqrt(),
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
enum HudState {
    Hidden,
    Recording { jobs: BTreeSet<u64> },
    Transcribing { jobs: BTreeSet<u64> },
    Completed { started: Instant },
    Failed { started: Instant },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum JobOutcome {
    Completed,
    Failed,
}

impl HudState {
    fn take_jobs(&mut self) -> BTreeSet<u64> {
        match self {
            Self::Recording { jobs } | Self::Transcribing { jobs } => std::mem::take(jobs),
            Self::Hidden | Self::Completed { .. } | Self::Failed { .. } => BTreeSet::new(),
        }
    }

    fn status(&self) -> Option<&'static str> {
        match self {
            Self::Recording { .. } => Some("Recording"),
            Self::Transcribing { .. } => Some("Transcribing"),
            Self::Failed { .. } => Some("Failed"),
            Self::Hidden | Self::Completed { .. } => None,
        }
    }

    fn stage(&self) -> Option<Stage> {
        match self {
            Self::Recording { .. } => Some(Stage::Recording),
            Self::Transcribing { .. } => Some(Stage::Processing),
            Self::Completed { .. } => Some(Stage::Done),
            Self::Failed { .. } => Some(Stage::Failed),
            Self::Hidden => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DotFrame {
    pub pose: Pose,
    pub tuning: Tuning,
    pub columns: usize,
    pub rows: usize,
    pub dots: Vec<[u16; 2]>,
}

pub struct IndicatorModel {
    state: HudState,
    scope: Scope,
    stage: Stage,
    loudness: f32,
    active: bool,
}

impl IndicatorModel {
    pub fn new(tuning: Tuning) -> Self {
        Self {
            state: HudState::Hidden,
            scope: Scope::new(tuning),
            stage: Stage::Recording,
            loudness: SILENT,
            active: false,
        }
    }

    pub fn active(&self) -> bool {
        self.active
    }

    pub fn recording(&self) -> bool {
        matches!(self.state, HudState::Recording { .. })
    }

    pub fn status(&self) -> Option<&'static str> {
        self.state.status()
    }

    pub fn frame(&self) -> DotFrame {
        DotFrame {
            pose: self.scope.pose(),
            tuning: self.scope.tuning(),
            columns: self.scope.columns(),
            rows: self.scope.rows(),
            dots: self
                .scope
                .dots()
                .iter()
                .map(|value| value.map(|v| (v.clamp(0.0, 1.0) * 65535.0).round() as u16))
                .collect(),
        }
    }

    pub fn handle(&mut self, event: HudEvent, now: Instant, reduce: bool) {
        self.active = true;
        match event {
            HudEvent::Started => {
                let jobs = self.state.take_jobs();
                self.state = HudState::Recording { jobs };
                self.loudness = SILENT;
                self.stage = Stage::Recording;
                self.scope.restart(reduce);
            }
            HudEvent::Meter { average } => {
                self.loudness = dot_scope::loudness(average);
            }
            HudEvent::Submitted { job_id } => {
                let mut jobs = self.state.take_jobs();
                jobs.insert(job_id);
                self.state = HudState::Transcribing { jobs };
            }
            HudEvent::Discarded | HudEvent::Cancelled => {
                self.finish_capture(now, false);
            }
            HudEvent::JobCompleted { job_id } => {
                self.finish_job(job_id, now, JobOutcome::Completed);
            }
            HudEvent::JobFailed { job_id } => {
                self.finish_job(job_id, now, JobOutcome::Failed);
            }
            HudEvent::Failed => {
                self.finish_capture(now, true);
            }
        }
    }

    fn finish_capture(&mut self, now: Instant, failed: bool) {
        match std::mem::replace(&mut self.state, HudState::Hidden) {
            HudState::Recording { jobs } if !jobs.is_empty() => {
                self.state = HudState::Transcribing { jobs };
            }
            HudState::Transcribing { jobs } => {
                self.state = HudState::Transcribing { jobs };
            }
            _ => {
                self.state = if failed {
                    HudState::Failed { started: now }
                } else {
                    HudState::Hidden
                };
            }
        }
    }

    fn finish_job(&mut self, job_id: u64, now: Instant, outcome: JobOutcome) {
        match &mut self.state {
            HudState::Recording { jobs } => {
                jobs.remove(&job_id);
            }
            HudState::Transcribing { jobs } => {
                if !jobs.remove(&job_id) || !jobs.is_empty() {
                    return;
                }
                self.state = match outcome {
                    JobOutcome::Completed => HudState::Completed { started: now },
                    JobOutcome::Failed => HudState::Failed { started: now },
                };
            }
            HudState::Hidden | HudState::Completed { .. } | HudState::Failed { .. } => {}
        }
    }

    pub fn step(&mut self, now: Instant, dt: f32, reduce: bool) -> DotFrame {
        let dt = dt.clamp(1.0 / 240.0, 1.0 / 20.0);
        match self.state {
            HudState::Completed { started }
                if now.saturating_duration_since(started) >= COMPLETED_VISIBLE_DURATION =>
            {
                self.state = HudState::Hidden;
            }
            HudState::Failed { started }
                if now.saturating_duration_since(started) >= FAILED_VISIBLE_DURATION =>
            {
                self.state = HudState::Hidden;
            }
            _ => {}
        }
        let visible = !matches!(self.state, HudState::Hidden);
        if let Some(stage) = self.state.stage() {
            self.stage = stage;
        }
        self.scope.advance(
            dt,
            dot_scope::Frame {
                stage: self.stage,
                visible,
                loudness: self.loudness,
                reduce_motion: reduce,
            },
        );
        self.active = visible || !self.scope.settled();
        self.frame()
    }
}
