//! S094/S095: v1.2.0 panels/easing/{library,curve,operations}.ts.
//! Authored JSON is retained, including future fields and unsupported versions.
//! No persistence fallback silently replaces a rejected library with defaults.
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const STORAGE_KEY: &str = "pm.easing.library.v1";
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    LibraryShape,
    UnsupportedVersion,
    Group,
    DuplicateId,
    Preset,
    CurvePoints,
    Coordinates,
    Handles,
    Endpoints,
    MissingTarget,
    LastGroup,
    Name,
    IdCollision,
    NonConsecutive,
    FlatSpan,
}
#[derive(Debug, Clone)]
pub struct Library {
    raw: Value,
}
/// Always retains the complete rejected source for migration/recovery/export.
#[derive(Debug, Clone)]
pub struct Rejected {
    pub source: Value,
    pub problem: Problem,
}
fn text(value: &Value, max: usize) -> bool {
    value
        .as_str()
        .is_some_and(|s| !s.is_empty() && s.encode_utf16().count() <= max)
}
fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.is_finite())
}
pub fn validate_curve(curve: &Value) -> Result<(), Problem> {
    let points = curve["points"].as_array().ok_or(Problem::CurvePoints)?;
    if !(2..=256).contains(&points.len()) {
        return Err(Problem::CurvePoints);
    }
    let mut previous = None;
    for p in points {
        let t = number(&p["t"]).ok_or(Problem::Coordinates)?;
        let v = number(&p["v"]).ok_or(Problem::Coordinates)?;
        if !(0. ..=1.).contains(&t) || v.abs() > 100. || previous.is_some_and(|old| t <= old) {
            return Err(Problem::Coordinates);
        }
        previous = Some(t);
        for side in ["in", "out"] {
            if !matches!(
                p[format!("{side}Interp")].as_str(),
                Some("linear" | "bezier" | "hold")
            ) {
                return Err(Problem::Handles);
            }
            let ease = &p[format!("{side}Ease")];
            let speed = number(&ease["speed"]).ok_or(Problem::Handles)?;
            let influence = number(&ease["influence"]).ok_or(Problem::Handles)?;
            if speed.abs() > 1e8 || !(0.1..=100.).contains(&influence) {
                return Err(Problem::Handles);
            }
        }
    }
    if points[0]["t"] != json!(0) && points[0]["t"] != json!(0.) {
        return Err(Problem::Endpoints);
    }
    if number(&points[0]["v"]) != Some(0.)
        || number(&points.last().unwrap()["t"]) != Some(1.)
        || number(&points.last().unwrap()["v"]) != Some(1.)
    {
        return Err(Problem::Endpoints);
    }
    Ok(())
}
fn validate(raw: &Value) -> Result<(), Problem> {
    if raw["version"] != json!(1) {
        return Err(Problem::UnsupportedVersion);
    }
    let groups = raw["groups"].as_array().ok_or(Problem::LibraryShape)?;
    if groups.is_empty() || groups.len() > 100 {
        return Err(Problem::LibraryShape);
    }
    let mut ids = BTreeSet::new();
    let mut total = 0;
    for g in groups {
        if !text(&g["id"], 200) || !text(&g["name"], 100) {
            return Err(Problem::Group);
        }
        if !ids.insert(g["id"].as_str().unwrap()) {
            return Err(Problem::DuplicateId);
        }
        for p in g["presets"].as_array().ok_or(Problem::Group)? {
            total += 1;
            if total > 5000 || !text(&p["id"], 200) || !text(&p["name"], 100) {
                return Err(Problem::Preset);
            }
            if !ids.insert(p["id"].as_str().unwrap()) {
                return Err(Problem::DuplicateId);
            }
            validate_curve(&p["curve"])?;
        }
    }
    Ok(())
}
impl Library {
    pub fn read(raw: Value) -> Result<Self, Rejected> {
        match validate(&raw) {
            Ok(()) => Ok(Self { raw }),
            Err(problem) => Err(Rejected {
                source: raw,
                problem,
            }),
        }
    }
    pub fn source(&self) -> &Value {
        &self.raw
    }
    pub fn add_group(&self, id: &str, name: &str) -> Result<Change, Problem> {
        let mut raw = self.raw.clone();
        raw["groups"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":id,"name":name,"presets":[]}));
        raw["active"] = json!(id);
        self.change(raw)
    }
    pub fn save_preset(
        &self,
        group_id: &str,
        id: &str,
        name: &str,
        curve: Value,
    ) -> Result<Change, Problem> {
        validate_curve(&curve)?;
        let mut raw = self.raw.clone();
        let group = raw["groups"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|g| g["id"] == group_id)
            .ok_or(Problem::MissingTarget)?;
        group["presets"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":id,"name":name,"color":"","curve":curve}));
        self.change(raw)
    }
    /// Caller supplies the already specified/entered duplicate name; this model
    /// does not invent a suffix or other visible copy.
    pub fn duplicate_preset(&self, id: &str, new_id: &str, name: &str) -> Result<Change, Problem> {
        let mut raw = self.raw.clone();
        let group = raw["groups"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|g| {
                g["presets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p["id"] == id)
            })
            .ok_or(Problem::MissingTarget)?;
        let mut preset = group["presets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap()
            .clone();
        preset["id"] = json!(new_id);
        preset["name"] = json!(name);
        group["presets"].as_array_mut().unwrap().push(preset);
        self.change(raw)
    }
    pub fn set_color(&self, id: &str, color: &str) -> Result<Change, Problem> {
        if !(color.is_empty()
            || color.len() == 7
                && color.starts_with('#')
                && color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit))
        {
            return Err(Problem::Preset);
        }
        let mut raw = self.raw.clone();
        let mut found = false;
        for group in raw["groups"].as_array_mut().unwrap() {
            for preset in group["presets"].as_array_mut().unwrap() {
                if preset["id"] == id {
                    preset["color"] = json!(color);
                    found = true;
                }
            }
        }
        if !found {
            return Err(Problem::MissingTarget);
        }
        self.change(raw)
    }
    pub fn active(&self) -> &str {
        let groups = self.raw["groups"].as_array().unwrap();
        groups
            .iter()
            .find(|g| g["id"] == self.raw["active"])
            .unwrap_or(&groups[0])["id"]
            .as_str()
            .unwrap()
    }
    pub fn move_preset(
        &self,
        id: &str,
        group_id: &str,
        before: Option<&str>,
    ) -> Result<Change, Problem> {
        let mut raw = self.raw.clone();
        let groups = raw["groups"].as_array_mut().unwrap();
        let destination = groups
            .iter()
            .position(|g| g["id"] == group_id)
            .ok_or(Problem::MissingTarget)?;
        let preset = groups
            .iter()
            .flat_map(|g| g["presets"].as_array().unwrap())
            .find(|p| p["id"] == id)
            .cloned()
            .ok_or(Problem::MissingTarget)?;
        if before == Some(id) {
            return self.change(raw);
        }
        for group in groups.iter_mut() {
            group["presets"]
                .as_array_mut()
                .unwrap()
                .retain(|p| p["id"] != id);
        }
        let presets = groups[destination]["presets"].as_array_mut().unwrap();
        let at = before
            .and_then(|id| presets.iter().position(|p| p["id"] == id))
            .unwrap_or(presets.len());
        presets.insert(at, preset);
        self.change(raw)
    }
    pub fn rename(&self, id: &str, name: &str) -> Result<Change, Problem> {
        if name.is_empty() || name.encode_utf16().count() > 100 {
            return Err(Problem::Name);
        }
        let mut raw = self.raw.clone();
        let mut found = false;
        for g in raw["groups"].as_array_mut().unwrap() {
            if g["id"] == id {
                g["name"] = json!(name);
                found = true;
                break;
            }
            for p in g["presets"].as_array_mut().unwrap() {
                if p["id"] == id {
                    p["name"] = json!(name);
                    found = true;
                    break;
                }
            }
        }
        if !found {
            return Err(Problem::MissingTarget);
        }
        self.change(raw)
    }
    pub fn remove(&self, id: &str) -> Result<Change, Problem> {
        let mut raw = self.raw.clone();
        let groups = raw["groups"].as_array_mut().unwrap();
        if let Some(index) = groups.iter().position(|g| g["id"] == id) {
            if groups.len() == 1 {
                return Err(Problem::LastGroup);
            }
            groups.remove(index);
            // Match tagged group deletion's active-first behavior.
            raw["active"] = raw["groups"][0]["id"].clone();
        } else {
            let mut found = false;
            for g in groups {
                let presets = g["presets"].as_array_mut().unwrap();
                let n = presets.len();
                presets.retain(|p| p["id"] != id);
                found |= n != presets.len();
            }
            if !found {
                return Err(Problem::MissingTarget);
            }
        }
        self.change(raw)
    }
    /// S095: retain non-conflicting IDs, use one supplied fresh ID per conflict.
    pub fn merge(&self, incoming: &Library, ids: &[String]) -> Result<Change, Problem> {
        let mut used: BTreeSet<String> = self.raw["groups"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| {
                std::iter::once(g["id"].as_str().unwrap().to_owned()).chain(
                    g["presets"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|p| p["id"].as_str().unwrap().to_owned()),
                )
            })
            .collect();
        let mut ids = ids.iter();
        let mut raw = self.raw.clone();
        let mut assign = |value: &mut Value| -> Result<(), Problem> {
            let old = value.as_str().unwrap();
            if used.contains(old) {
                let id = ids.next().ok_or(Problem::IdCollision)?;
                if !used.insert(id.clone()) {
                    return Err(Problem::IdCollision);
                }
                *value = json!(id);
            } else {
                used.insert(old.into());
            }
            Ok(())
        };
        for group in incoming.raw["groups"].as_array().unwrap() {
            let mut group = group.clone();
            assign(&mut group["id"])?;
            for preset in group["presets"].as_array_mut().unwrap() {
                assign(&mut preset["id"])?;
            }
            raw["active"] = group["id"].clone();
            raw["groups"].as_array_mut().unwrap().push(group);
        }
        if ids.next().is_some() {
            return Err(Problem::IdCollision);
        }
        self.change(raw)
    }
    fn change(&self, after: Value) -> Result<Change, Problem> {
        validate(&after)?;
        Ok(Change { after })
    }
}
#[derive(Debug, Clone)]
pub struct Change {
    after: Value,
}
impl Change {
    pub fn preview(&self) -> &Value {
        &self.after
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn point(t: f64, v: f64) -> Value {
        json!({"t":t,"v":v,"inInterp":"bezier","outInterp":"linear","inEase":{"speed":2.,"influence":33.,"future":1},"outEase":{"speed":3.,"influence":66.},"autoBezier":true,"continuous":true,"futurePoint":1})
    }
    fn curve() -> Value {
        json!({"points":[point(0.,0.),point(1.,1.)],"futureCurve":1})
    }
    fn raw() -> Value {
        json!({"version":1,"groups":[{"id":"g","name":"Group","presets":[{"id":"p","name":"Preset","color":"#abcdef","curve":curve(),"futurePreset":1}],"futureGroup":1},{"id":"other","name":"Other","presets":[]}],"active":"g","preferences":{"columns":0,"size":44,"future":1},"futureLibrary":1})
    }
    #[test]
    fn exact_authored_json_and_unknown_fields_survive() {
        let input = raw();
        let l = Library::read(input.clone()).unwrap();
        assert_eq!(l.source(), &input);
        assert_eq!(
            l.source()["groups"][0]["presets"][0]["curve"]["points"][0]["autoBezier"],
            true
        );
    }
    #[test]
    fn invalid_or_future_library_is_retained_not_reset() {
        let mut source = raw();
        source["version"] = json!(2);
        let rejected = Library::read(source.clone()).unwrap_err();
        assert_eq!(rejected.source, source);
        assert_eq!(rejected.problem, Problem::UnsupportedVersion);
    }
    #[test]
    fn global_ids_and_curve_limits_match_tag() {
        let mut source = raw();
        source["groups"][1]["id"] = json!("p");
        assert_eq!(
            Library::read(source).unwrap_err().problem,
            Problem::DuplicateId
        );
        let mut c = curve();
        c["points"][1]["t"] = json!(0.);
        assert_eq!(validate_curve(&c), Err(Problem::Coordinates));
        let mut c = curve();
        c["points"][0]["outEase"]["influence"] = json!(0.);
        assert_eq!(validate_curve(&c), Err(Problem::Handles));
    }
    #[test]
    fn overshoot_values_and_full_precision_are_not_clamped() {
        let mut c = curve();
        c["points"]
            .as_array_mut()
            .unwrap()
            .insert(1, point(0.3333333333333333, 1.25));
        assert!(validate_curve(&c).is_ok());
    }
    #[test]
    fn move_preserves_payload_and_missing_before_appends() {
        let l = Library::read(raw()).unwrap();
        let c = l.move_preset("p", "other", Some("missing")).unwrap();
        assert_eq!(
            c.preview()["groups"][1]["presets"][0],
            raw()["groups"][0]["presets"][0]
        );
        assert!(
            c.preview()["groups"][0]["presets"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(l.source(), &raw());
    }
    #[test]
    fn merge_remaps_every_id_and_is_atomic_on_collision() {
        let l = Library::read(raw()).unwrap();
        let ids = vec!["new-group".into(), "new-preset".into(), "last-group".into()];
        let change = l.merge(&l, &ids).unwrap();
        assert_eq!(change.preview()["active"], "last-group");
        assert_eq!(
            change.preview()["groups"][2]["presets"][0]["futurePreset"],
            1
        );
        assert!(
            l.merge(&l, &["g".into(), "p".into(), "other".into()])
                .is_err()
        );
        assert_eq!(l.source(), &raw());
    }
    #[test]
    fn removing_active_group_falls_back_and_last_group_cannot_be_removed() {
        let l = Library::read(raw()).unwrap();
        let next = Library::read(l.remove("g").unwrap().preview().clone()).unwrap();
        assert_eq!(next.active(), "other");
        assert!(matches!(next.remove("other"), Err(Problem::LastGroup)));
    }
    #[test]
    fn fallback_active_is_projection_only_and_rename_preserves_extras() {
        let mut input = raw();
        input["active"] = json!("missing");
        let l = Library::read(input).unwrap();
        assert_eq!(l.active(), "g");
        assert_eq!(l.source()["active"], "missing");
        let change = l.rename("p", "New").unwrap();
        assert_eq!(
            change.preview()["groups"][0]["presets"][0]["futurePreset"],
            1
        );
        assert!(matches!(
            l.rename("p", &"😀".repeat(51)),
            Err(Problem::Name)
        ));
    }
    #[test]
    fn save_duplicate_and_colour_preserve_curve_and_all_future_payloads() {
        let library = Library::read(raw()).unwrap();
        let change = library
            .duplicate_preset("p", "copy", "Entered name")
            .unwrap();
        let copy = &change.preview()["groups"][0]["presets"][1];
        assert_eq!(copy["curve"], curve());
        assert_eq!(copy["futurePreset"], 1);
        assert_eq!(copy["name"], "Entered name");
        let change = library
            .save_preset("other", "saved", "Custom", curve())
            .unwrap();
        assert_eq!(
            change.preview()["groups"][1]["presets"][0]["curve"],
            curve()
        );
        let change = library.set_color("p", "#AbC123").unwrap();
        assert_eq!(
            change.preview()["groups"][0]["presets"][0]["color"],
            "#AbC123"
        );
        assert!(library.set_color("p", "red").is_err());
        let change = library.add_group("new", "Entered group").unwrap();
        assert_eq!(change.preview()["active"], "new");
        assert!(library.add_group("g", "collision").is_err());
    }
    #[test]
    fn import_keeps_nonconflicting_ids() {
        let library = Library::read(raw()).unwrap();
        let mut incoming = raw();
        incoming["groups"][0]["id"] = json!("unique");
        incoming["groups"][0]["presets"][0]["id"] = json!("unique-preset");
        incoming["groups"].as_array_mut().unwrap().pop();
        let change = library
            .merge(&Library::read(incoming).unwrap(), &[])
            .unwrap();
        assert_eq!(change.preview()["groups"][2]["id"], "unique");
        assert_eq!(
            change.preview()["groups"][2]["presets"][0]["id"],
            "unique-preset"
        );
    }
}
