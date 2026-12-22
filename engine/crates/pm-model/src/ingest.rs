//! `v1_ingest`: float seconds from the document to engine ticks
//! (docs/rust-engine.md, section 5, "At the document boundary"; contract 5).
//!
//! The document and the public API keep float seconds; the engine works in
//! [`Tick`]s. This module is the one place that converts.

use pm_time::{
    Rate, RateSource, Tick, TimeError, rate_from_document, seconds_from_ticks, snap_float_rate,
    ticks_from_seconds,
};

use crate::json::Value;

/// The relative tolerance of the frame-index rule (section 26, amendment 1).
pub const FRAME_TOLERANCE: f64 = 1e-9;

/// A composition rate as ingested.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IngestRate {
    /// The exact rate.
    pub rate: Rate,
    /// Which rule produced it.
    pub source: RateSource,
    /// The float rate used for rule 1 and for frame-aligned write-back.
    pub fps: f64,
}

/// One time from the document, in ticks, with the original float.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IngestedTime {
    pub ticks: Tick,
    /// The document's value, echoed when the time is unchanged.
    pub original: f64,
    /// The frame index when rule 1 applied.
    pub frame: Option<i64>,
}

/// `[num, den]` from a document `fpsRational` when both are safe integers.
pub fn fps_rational_of(value: Option<&Value>) -> Option<[i64; 2]> {
    let items = value?.as_array()?;
    if items.len() != 2 {
        return None;
    }
    let int = |v: &Value| {
        let x = v.as_f64()?;
        (x.fract() == 0.0 && x.abs() <= 9_007_199_254_740_991.0).then_some(x as i64)
    };
    Some([int(&items[0])?, int(&items[1])?])
}

impl IngestRate {
    /// The rate of a composition from its `fpsRational` and `fps` members.
    pub fn from_document(
        fps_rational: Option<[i64; 2]>,
        fps: Option<f64>,
    ) -> Result<IngestRate, TimeError> {
        let float = fps.unwrap_or(f64::NAN);
        let resolved = rate_from_document(fps_rational, float)?;
        let consistent = snap_float_rate(float).is_ok_and(|s| s.rate == resolved.rate);
        Ok(IngestRate {
            rate: resolved.rate,
            source: resolved.source,
            fps: if consistent {
                float
            } else {
                resolved.rate.to_f64()
            },
        })
    }

    /// The rate of a composition object.
    pub fn of_composition(comp: &Value) -> Result<IngestRate, TimeError> {
        IngestRate::from_document(
            fps_rational_of(comp.get("fpsRational")),
            comp.get("fps").and_then(Value::as_f64),
        )
    }

    /// Ingests one time (rules 1 and 2 in the module documentation).
    pub fn time(&self, t: f64) -> Result<IngestedTime, TimeError> {
        if !t.is_finite() {
            return Err(TimeError::NonFiniteSeconds);
        }
        let x = t * self.fps;
        if !x.is_finite() {
            return Err(TimeError::Overflow);
        }
        let n = x.round();
        if (x - n).abs() < FRAME_TOLERANCE * n.abs().max(1.0) {
            if n.abs() >= 9.223_372_036_854_775e18 {
                return Err(TimeError::Overflow);
            }
            let frame = n as i64;
            return Ok(IngestedTime {
                ticks: self.rate.frame_start(frame)?,
                original: t,
                frame: Some(frame),
            });
        }
        Ok(IngestedTime {
            ticks: ticks_from_seconds(t)?,
            original: t,
            frame: None,
        })
    }

    /// The float stored for a time the engine created or moved (section 5,
    /// rule 4, as amended): for a frame start, `n / fps_f64` (the document's
    /// own float grid); off the grid, `ticks / TICKS`.
    pub fn seconds_of(&self, ticks: Tick) -> f64 {
        let n = self.rate.frame_of(ticks);
        if self.rate.frame_start(n) == Ok(ticks) {
            let candidate = n as f64 / self.fps;
            if self.time(candidate).is_ok_and(|t| t.ticks == ticks) {
                return candidate;
            }
        }
        seconds_from_ticks(ticks)
    }
}
