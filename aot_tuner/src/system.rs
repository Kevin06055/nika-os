//! The boundary between one console's logs and the scoring they share.
//!
//! A new console implements [`GuestSystem`] and joins [`SYSTEMS`]. Its units of
//! work, log format and drawing counters stay on its side. Scores, thresholds and
//! comparisons use only [`GuestRun`], so none of them can depend on a console or
//! a title.

use crate::telemetry::{ps1_player_log, tagged, SpikeReport};

/// What a finished run says about itself, in terms every console has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestRun {
    /// A label from the log. Nothing may branch on it.
    pub title: String,
    pub region: String,
    /// Emulated frames.
    pub frames: u64,
    /// Guest instructions, which identify runs that did the same work.
    pub instructions: u64,
    /// Drawing work in whatever unit the console counts, to spot a blank screen.
    pub drawn: u64,
    /// Audio periods stretched to hide a slow guest, if the host counts them.
    pub stretched_audio_periods: Option<u64>,
    pub report: SpikeReport,
}

pub trait GuestSystem: Sync {
    fn name(&self) -> &'static str;
    /// `None` when the log is not from this console or holds no telemetry.
    fn parse(&self, log: &str) -> Option<GuestRun>;
}

/// Consoles that `pace-compare` reads. The first one that knows a log takes it.
pub const SYSTEMS: &[&dyn GuestSystem] = &[&Ps1];

pub struct Ps1;

impl GuestSystem for Ps1 {
    fn name(&self) -> &'static str {
        "ps1"
    }

    fn parse(&self, log: &str) -> Option<GuestRun> {
        let report = ps1_player_log(log)?;
        let player = tagged(log, "[NIKA-PS1-PLAYER]");
        let number = |key: &str| player.get(key).and_then(|value| value.parse::<u64>().ok());
        Some(GuestRun {
            title: tagged(log, "[NIKA-DISC-RESOLVER]")
                .get("slug")
                .map_or("untitled", |slug| slug)
                .to_owned(),
            region: log
                .lines()
                .filter(|line| line.contains("[NIKA-PS1-PLAYER]"))
                .find_map(|line| line.split_once(" region="))
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .unwrap_or("unknown")
                .to_owned(),
            frames: number("frames").unwrap_or(0),
            instructions: number("retired").unwrap_or(0),
            // Primitives, plus macroblocks for a title that is playing video.
            drawn: number("gpu_prim").unwrap_or(0) + number("mdec").unwrap_or(0),
            stretched_audio_periods: tagged(log, "[NIKA-PS1-AUDIO]")
                .get("stretched_periods")
                .and_then(|value| value.parse().ok()),
            report,
        })
    }
}
