//! Retiming on the render side (plan section 5 rules 4, 5, and 7;
//! amendment 16; section 10, the precomp row).
//!
//! `pm-eval` answers a layer's source time (`sourceTime`: time remap,
//! constant speed and trim, variable speed integrated at the owning
//! composition's rate). The render graph turns it into what is drawn:
//!
//! - **Video.** The nonnegative source time selects the media frame by
//!   section 5 rule 7 in `pm-media` (the last frame with PTS ≤ t + q/2),
//!   holding the last frame beyond the source's end on every surface. With an
//!   Interpret Footage frame-rate override (`asset.interpret.frameRate`),
//!   frame n is shown at n / rate instead of at its PTS: the frame is the
//!   last n with n / rate ≤ t + q/2, q a quarter of the overridden frame
//!   duration, clamped to the file's frames.
//! - **Precomps.** The child composition renders at the layer's source
//!   time; with "Keep frame rate when nested" (`d.keepFrameRate`) the time
//!   is first quantized down to the start of the child's own frame
//!   (section 5 rule 4).

use pm_eval::Comp;
use pm_eval::node;
use pm_model::Node;
use pm_time::{Rate, TICKS_PER_SECOND, Tick};

/// The frame at a source tick, with a one-eighth frame tolerance.
pub fn override_frame_at(ticks: Tick, rate: Rate) -> Option<usize> {
    let t = i128::from(ticks);
    // n ≤ (t / TICKS + 1 / (8 · rate)) · rate
    //   = (8 · t · num + TICKS · den) / (8 · TICKS · den).
    let num = i128::from(rate.num());
    let den = i128::from(rate.den());
    let ticks_per_second = i128::from(TICKS_PER_SECOND);
    let top = 8 * t * num + ticks_per_second * den;
    if top < 0 {
        return None;
    }
    let n = top / (8 * ticks_per_second * den);
    usize::try_from(n).ok()
}

/// Section 5 rule 4: with `d.keepFrameRate`, the child's time quantized
/// down to the start of its own frame (`n / fps` of the child, the
/// document's own float, amendment 1). Without a valid child rate the time
/// is kept.
pub fn keep_frame_rate(layer: &Node, child: &Comp<'_>, time: f64) -> f64 {
    let keep = node::member(node::member(Some(layer), "d"), "keepFrameRate");
    if !node::truthy(keep) {
        return time;
    }
    quantize(child, time)
}

/// The start of the frame of `child` containing `time`.
pub fn quantize(child: &Comp<'_>, time: f64) -> f64 {
    let Some(rate) = child.rate() else {
        return time;
    };
    let Ok(t) = pm_time::ticks_from_seconds(time) else {
        return time;
    };
    let n = rate.rate.frame_of(t);
    match rate.rate.frame_start(n) {
        Ok(start) => rate.seconds_of(start as Tick),
        Err(_) => time,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Node {
        Node::from_value(pm_model::json::parse(s).unwrap(), 0)
    }

    #[test]
    fn keep_frame_rate_quantizes_to_the_child_frame() {
        let d = pm_model::Document::new(
            Some(
                pm_model::json::parse(
                    r#"{"id":"P","compId":"C","fps":60,"layers":[],"comps":{"K":{"id":"K","fps":24,"layers":[]}}}"#,
                )
                .unwrap(),
            ),
            1,
        );
        let child = Comp::resolve(&d, "K").unwrap();
        let on = parse(r#"{"d":{"keepFrameRate":true}}"#);
        let off = parse(r#"{"d":{}}"#);
        assert_eq!(keep_frame_rate(&off, &child, 0.05), 0.05);
        assert_eq!(keep_frame_rate(&on, &child, 0.05), 1.0 / 24.0);
        assert_eq!(keep_frame_rate(&on, &child, 1.0 / 24.0), 1.0 / 24.0);
        assert_eq!(keep_frame_rate(&on, &child, 0.0), 0.0);
        assert_eq!(keep_frame_rate(&on, &child, -0.01), -1.0 / 24.0);
        let t = 10.0 + 0.5 / 24.0;
        assert_eq!(keep_frame_rate(&on, &child, t), 240.0 / 24.0);
    }
}
