//! Per-composition Studio quality. Export overrides resolve without writing it.
//! Final is the delivery preset. Production, which it replaced, still reads as
//! Final, and so does a Final saved with its old 512–1024 samples.
use crate::{Error, Result, fail};
use serde_json::{Value, json};
pub fn preset(name: &str) -> Result<Value> {
    let name = if name == "production" { "final" } else { name };
    let (noise, min, max, time, bounces, caustics, blur) = match name {
        "draft" => (0.12, 4, 16, 0.5, 4, false, 1),
        "preview" => (0.06, 16, 64, 2., 6, false, 2),
        "final" => (0.12, 8, 128, 3., 8, true, 2),
        "cinema" => (0.01, 256, 2048, 60., 12, true, 4),
        _ => return fail("Unknown Studio quality preset"),
    };
    let mut quality=json!({"preset":name,"noiseThreshold":noise,"minSamples":min,"maxSamples":max,"timeLimitSeconds":time,"maxBounces":bounces,"caustics":caustics,"denoise":true,"motionBlurSamples":blur});
    if name=="final" { quality["perceptualNoise"]=json!(true);quality["edgeSamplesMultiplier"]=json!(2);quality["diffuseBounces"]=json!(4);quality["glossyBounces"]=json!(8);quality["transmissionBounces"]=json!(8); }
    if name=="cinema" { quality["perceptualNoise"]=json!(true);quality["edgeSamplesMultiplier"]=json!(4);quality["diffuseBounces"]=json!(8);quality["glossyBounces"]=json!(12);quality["transmissionBounces"]=json!(12); }
    Ok(quality)
}
pub fn get(comp: &Value) -> Result<Value> {
    saved(comp.get("studioQuality"))
}
/// What a stored policy renders with, or Final where none is stored. Final is
/// its name: the numbers saved beside it may be from before it changed.
pub fn saved(policy: Option<&Value>) -> Result<Value> {
    let Some(policy) = policy else { return preset("final") };
    let policy = validate(policy.clone())?;
    match policy["preset"].as_str() {
        Some(name @ ("production" | "final")) => preset(name),
        _ => Ok(policy),
    }
}
/// Samples past which a small denoised still gains nothing one can see.
const LOOK_SAMPLES: f64 = 32.;
/// `update` is a preset's name, a patch, or "look": the current quality for a
/// small still, never finer than it needs.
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
        return preset(name);
    }
    let patch = update
        .as_object()
        .ok_or_else(|| Error("Expected Studio quality preset or patch".into()))?;
    let mut out = if let Some(name) = patch.get("preset").and_then(Value::as_str) {
        if name == "custom" {
            current.clone()
        } else {
            preset(name)?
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
        .is_some_and(|s| ["draft", "preview", "production", "final", "cinema", "custom"].contains(&s))
    {
        return fail("Invalid Studio quality preset");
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
        let full = preset("production").unwrap();
        let look = resolve(&full, &json!("look")).unwrap();
        assert_eq!(look["maxSamples"], 32);
        let mut back = look.clone();
        back["minSamples"] = full["minSamples"].clone();
        back["maxSamples"] = full["maxSamples"].clone();
        assert_eq!(back, full);
        // A quality already below it is left alone, and so is one that
        // would show its grain.
        let draft = preset("draft").unwrap();
        assert!(resolve(&draft, &json!("look")).unwrap()["maxSamples"].as_f64() <= draft["maxSamples"].as_f64());
        let mut raw = full;
        raw["denoise"] = json!(false);
        assert_eq!(resolve(&raw, &json!("look")).unwrap(), raw);
    }
}
