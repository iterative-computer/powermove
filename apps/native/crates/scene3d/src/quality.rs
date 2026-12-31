//! Studio 3D has one quality, and a higher one an export may ask for. A
//! composition stores a policy only where someone set numbers of their own;
//! exports can set theirs without writing it.
//! The presets there used to be (Draft, Preview, Production, Final, Cinema)
//! are still read, in files and in requests, and all mean the one quality.
use crate::{Error, Result, fail};
use serde_json::{Value, json};
const RETIRED: [&str; 5] = ["draft", "preview", "production", "final", "cinema"];
pub const HIGH: &str = "high";
/// The quality everything 3D renders with.
pub fn standard() -> Value {
    json!({"preset":"final","noiseThreshold":0.12,"minSamples":8,"maxSamples":128,"timeLimitSeconds":3.,
        "maxBounces":8,"caustics":true,"denoise":true,"motionBlurSamples":2,"perceptualNoise":true,
        "edgeSamplesMultiplier":2,"diffuseBounces":4,"glossyBounces":8,"transmissionBounces":8})
}
/// An export that shows what its rays found rather than what the denoiser makes of
/// few of them. A pixel gets between these many, by how noisy its surroundings are.
pub fn high() -> Value {
    let mut out = standard();
    out["preset"] = json!(HIGH);
    out["minSamples"] = json!(32);
    out["maxSamples"] = json!(4096);
    out["diffuseBounces"] = json!(8);
    // Every pass through glass counts as one here.
    for key in ["maxBounces", "glossyBounces", "transmissionBounces"] {
        out[key] = json!(16);
    }
    out
}
fn named(name: &str) -> Result<Value> {
    if name == HIGH { Ok(high()) } else if RETIRED.contains(&name) { Ok(standard()) } else { fail("Unknown Studio quality") }
}
pub fn get(comp: &Value) -> Result<Value> {
    saved(comp.get("studioQuality"))
}
/// What a stored policy renders with. A preset is only its name: the numbers
/// saved beside it are from when there was a choice.
pub fn saved(policy: Option<&Value>) -> Result<Value> {
    let Some(policy) = policy else { return Ok(standard()) };
    let policy = validate(policy.clone())?;
    match policy["preset"].as_str() {
        Some("custom") => Ok(policy),
        Some(name) => named(name),
        None => Ok(standard()),
    }
}
/// Samples past which a small denoised still gains nothing one can see.
const LOOK_SAMPLES: f64 = 32.;
/// `update` is a patch, or "look": the current quality for a small still,
/// never finer than it needs. A retired preset's name is the one quality.
pub fn resolve(current: &Value, update: &Value) -> Result<Value> {
    if let Some(name) = update.as_str() {
        if name == "look" {
            let mut out = current.clone();
            // Without the denoiser fewer samples would show as grain.
            let keys: &[&str] = if out["denoise"] == true { &["minSamples", "maxSamples"] } else { &[] };
            for &key in keys {
                out[key] = json!(out[key].as_f64().unwrap_or(LOOK_SAMPLES).min(LOOK_SAMPLES) as u32);
            }
            return validate(out);
        }
        return named(name);
    }
    let patch = update
        .as_object()
        .ok_or_else(|| Error("Expected Studio quality settings".into()))?;
    let mut out = if let Some(name) = patch.get("preset").and_then(Value::as_str) {
        if name == "custom" {
            current.clone()
        } else {
            named(name)?
        }
    } else {
        current.clone()
    };
    for (k, v) in patch {
        out[k] = v.clone();
    }
    if patch.keys().any(|k| k != "preset") {
        out["preset"] = json!("custom");
    }
    validate(out)
}
pub fn validate(v: Value) -> Result<Value> {
    crate::schema::strict(
        &v,
        &[
            "preset",
            "noiseThreshold",
            "minSamples",
            "maxSamples",
            "timeLimitSeconds",
            "maxBounces",
            "caustics",
            "denoise",
            "motionBlurSamples",
            "perceptualNoise", "edgeSamplesMultiplier", "diffuseBounces", "glossyBounces", "transmissionBounces",
        ],
    )?;
    if !v["preset"]
        .as_str()
        .is_some_and(|s| s == "custom" || s == HIGH || RETIRED.contains(&s))
    {
        return fail("Invalid Studio quality");
    }
    for (key, lo, hi, integer) in [
        ("noiseThreshold", 0., 1., false),
        ("minSamples", 1., 4096., true),
        ("maxSamples", 1., 4096., true),
        ("timeLimitSeconds", 0., 3600., false),
        ("maxBounces", 1., 32., true),
        ("motionBlurSamples", 1., 64., true),
    ] {
        if !v[key]
            .as_f64()
            .is_some_and(|n| n.is_finite() && n >= lo && n <= hi && (!integer || n.fract() == 0.))
        {
            return fail(format!("Invalid Studio quality {key}"));
        }
    }
    for (key,lo,hi) in [("edgeSamplesMultiplier",1.,8.),("diffuseBounces",0.,32.),("glossyBounces",0.,32.),("transmissionBounces",0.,32.)] {
        if let Some(value)=v.get(key)
            && !value.as_f64().is_some_and(|n|n.is_finite()&&n>=lo&&n<=hi&&n.fract()==0.) {return fail(format!("Invalid Studio quality {key}"));}
    }
    if v["minSamples"].as_f64() > v["maxSamples"].as_f64() {
        return fail("Minimum samples must not exceed maximum samples");
    }
    if v.get("perceptualNoise").is_some_and(|p|!p.is_boolean()){return fail("Invalid Studio quality perceptualNoise");}
    for key in ["caustics", "denoise"] {
        if !v[key].is_boolean() {
            return fail(format!("Invalid Studio quality {key}"));
        }
    }
    Ok(v)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_look_takes_fewer_samples_and_keeps_everything_else() {
        let full = standard();
        let look = resolve(&full, &json!("look")).unwrap();
        assert_eq!(look["maxSamples"], 32);
        let mut back = look.clone();
        back["minSamples"] = full["minSamples"].clone();
        back["maxSamples"] = full["maxSamples"].clone();
        assert_eq!(back, full);
        // A quality already below it is left alone, and so is one that
        // would show its grain.
        let small = resolve(&full, &json!({"maxSamples": 16})).unwrap();
        assert_eq!(resolve(&small, &json!("look")).unwrap(), small);
        let mut raw = full;
        raw["denoise"] = json!(false);
        assert_eq!(resolve(&raw, &json!("look")).unwrap(), raw);
    }
    #[test]
    fn high_keeps_the_look_and_takes_more_samples() {
        let high = resolve(&standard(), &json!("high")).unwrap();
        assert_eq!(saved(Some(&high)).unwrap(), high);
        assert!(high["maxSamples"].as_u64() > standard()["maxSamples"].as_u64());
        for (key, value) in standard().as_object().unwrap() {
            if key.ends_with("Bounces") {
                assert!(high[key].as_u64() > value.as_u64(), "{key}");
            } else if !["preset", "minSamples", "maxSamples"].contains(&key.as_str()) {
                assert_eq!(&high[key], value, "{key}");
            }
        }
    }
    #[test]
    fn every_retired_preset_is_the_one_quality_and_own_numbers_stay() {
        for name in RETIRED {
            // As a file saved it, with the numbers it had then.
            let mut stored = standard();
            stored["preset"] = json!(name);
            stored["maxSamples"] = json!(2048);
            stored["caustics"] = json!(false);
            assert_eq!(saved(Some(&stored)).unwrap(), standard(), "{name}");
            assert_eq!(resolve(&stored, &json!(name)).unwrap(), standard(), "{name}");
        }
        let own = resolve(&standard(), &json!({"maxSamples": 512})).unwrap();
        assert_eq!(own["preset"], "custom");
        assert_eq!(saved(Some(&own)).unwrap(), own);
        assert!(resolve(&standard(), &json!("ultra")).is_err());
    }
}
