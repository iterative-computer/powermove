//! S079–S082. v1.2.0 shared/publish.ts, store/publish-form.ts,
//! main/cloud/publish.ts. Validation and a confirmation-bound worker protocol.
//! Scanner, compiler, upload, account and native confirmation are capabilities,
//! never inferred successes. No public network mutation runs in these models.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub path: String,
    pub line: u32,
}
impl Finding {
    pub fn key(&self) -> String {
        format!("{}:{}", self.path, self.line)
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Plan {
    pub local_id: String,
    pub coordinate: String,
    pub suggested_version: String,
    pub last_version: Option<String>,
    /// Versions this listing published and withdrew: never used again.
    #[serde(default)]
    pub withdrawn: Vec<String>,
    pub first_publish: bool,
    pub listing: Value,
    pub blocked_findings: Vec<Value>,
    pub permission_findings: Vec<Value>,
    /// Where the code loads more code at run time (`path:line`): out of the
    /// scan's reach, so said plainly, never a failure.
    #[serde(default)]
    pub dynamic_imports: Vec<String>,
    pub waivable_findings: Vec<Finding>,
    pub sandbox: SandboxState,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SandboxState {
    Running,
    CouldNotRun,
    FullAccess,
    Passed,
    Failed,
    Cancelled,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Draft {
    pub version: String,
    pub notes: String,
    pub name: String,
    pub tagline: String,
    pub category: String,
    pub licence: String,
    pub visibility: String,
    pub icon_png: Option<String>,
    pub reasons: BTreeMap<String, String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Problem {
    VersionRequired,
    VersionInvalid,
    VersionNotHigher,
    /// A version published before and withdrawn.
    VersionWithdrawn,
    NotesTooLong,
    NameRequired,
    NameTooLong,
    TaglineTooLong,
    WaiverTooShort,
    WaiverTooLong,
    BlockedFinding,
    PermissionFinding,
    CategoryInvalid,
    LicenceInvalid,
    VisibilityInvalid,
    SandboxNotPassed,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldProblem {
    pub field: String,
    pub problem: Problem,
}
/// A release version by the registry's rule: three numbers of up to six
/// digits, compared as numbers (`01.0.0` is 1.0.0). The Store's own reads and
/// the installer (`pm_store_host::identity::release_version`) keep the same rule.
pub fn release_version(s: &str) -> Option<[u32; 3]> {
    let parts: Vec<_> = s.split('.').collect();
    if parts.len() != 3
        || parts
            .iter()
            .any(|s| s.is_empty() || s.len() > 6 || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some([
        parts[0].parse().ok()?,
        parts[1].parse().ok()?,
        parts[2].parse().ok()?,
    ])
}
impl Plan {
    /// The highest version this listing ever published, withdrawn ones too:
    /// a new release goes above it.
    pub fn highest_version(&self) -> Option<&str> {
        self.last_version
            .iter()
            .chain(&self.withdrawn)
            .map(String::as_str)
            .filter(|v| release_version(v).is_some())
            .max_by_key(|v| release_version(v))
    }
}
fn chars(s: &str) -> usize {
    s.encode_utf16().count()
}
impl Draft {
    pub fn for_plan(plan: &Plan) -> Self {
        let field = |key| {
            plan.listing
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        Self {
            version: plan.suggested_version.clone(),
            name: field("name"),
            tagline: field("tagline"),
            category: field("category"),
            licence: "MIT".into(),
            visibility: "public".into(),
            ..Self::default()
        }
    }
    pub fn problems(&self, plan: &Plan) -> Vec<FieldProblem> {
        let mut result = Vec::new();
        let mut add = |field: &str, problem| {
            result.push(FieldProblem {
                field: field.into(),
                problem,
            })
        };
        let value = self.version.trim();
        if value.is_empty() {
            add("version", Problem::VersionRequired);
        } else if let Some(v) = release_version(value) {
            if plan
                .withdrawn
                .iter()
                .filter_map(|w| release_version(w))
                .any(|w| w == v)
            {
                add("version", Problem::VersionWithdrawn);
            } else if plan.highest_version().and_then(release_version).is_some_and(|last| v <= last) {
                add("version", Problem::VersionNotHigher);
            }
        } else {
            add("version", Problem::VersionInvalid);
        }
        if chars(&self.notes) > 4000 {
            add("notes", Problem::NotesTooLong);
        }
        if plan.first_publish {
            if self.name.trim().is_empty() {
                add("name", Problem::NameRequired);
            } else if chars(self.name.trim()) > 80 {
                add("name", Problem::NameTooLong);
            }
            if chars(&self.tagline) > 160 {
                add("tagline", Problem::TaglineTooLong);
            }
            if ![
                "effects",
                "transitions",
                "panels",
                "layers",
                "themes",
                "commands",
                "tools",
            ]
            .contains(&self.category.as_str())
            {
                add("category", Problem::CategoryInvalid);
            }
            if self.licence != "MIT" {
                add("licence", Problem::LicenceInvalid);
            }
            if !["public", "unlisted"].contains(&self.visibility.as_str()) {
                add("visibility", Problem::VisibilityInvalid);
            }
        }
        if !plan.blocked_findings.is_empty() {
            add("findings", Problem::BlockedFinding);
        }
        if !plan.permission_findings.is_empty() {
            add("permissions", Problem::PermissionFinding);
        }
        if !matches!(
            plan.sandbox,
            SandboxState::Passed | SandboxState::FullAccess
        ) {
            add("sandbox", Problem::SandboxNotPassed);
        }
        for finding in &plan.waivable_findings {
            let key = finding.key();
            let n = chars(self.reasons.get(&key).map(|s| s.trim()).unwrap_or(""));
            if n < 3 {
                add(&key, Problem::WaiverTooShort);
            } else if n > 200 {
                add(&key, Problem::WaiverTooLong);
            }
        }
        result
    }
    pub fn form(&self, plan: &Plan) -> Result<Value, Vec<FieldProblem>> {
        let problems = self.problems(plan);
        if !problems.is_empty() {
            return Err(problems);
        }
        let mut form = json!({"version":self.version.trim(),"waivers":plan.waivable_findings.iter().map(|f| json!({"path":f.path,"line":f.line,"reason":self.reasons.get(&f.key()).map(|s|s.trim()).unwrap_or("")})).collect::<Vec<_>>()});
        if !self.notes.trim().is_empty() {
            form["notes"] = json!(self.notes.trim());
        }
        if plan.first_publish {
            form["listing"] = json!({"name":self.name.trim(),"tagline":self.tagline.trim(),"category":self.category,"licence":self.licence});
            form["visibility"] = json!(self.visibility);
            if let Some(icon) = self.icon_png.as_ref().filter(|s| !s.is_empty()) {
                form["iconPng"] = json!(icon);
            }
        }
        Ok(form)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconProblem {
    TooLarge,
    NotPng,
    NotSquare,
    InvalidDimensions,
}
/// Cheap preflight only. Host must fully decode PNG before upload. Unlike the
/// tagged 24-byte probe, zero-sized or non-IHDR input never appears accepted.
pub fn check_icon(bytes: &[u8]) -> Result<(), IconProblem> {
    if bytes.len() > 256 * 1024 {
        return Err(IconProblem::TooLarge);
    }
    if bytes.len() < 33
        || !bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10])
        || &bytes[12..16] != b"IHDR"
        || bytes[8..12] != 13u32.to_be_bytes()
    {
        return Err(IconProblem::NotPng);
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    if width == 0 || height == 0 {
        return Err(IconProblem::InvalidDimensions);
    }
    if width != height {
        return Err(IconProblem::NotSquare);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plan() -> Plan {
        Plan {
            local_id: "local".into(),
            coordinate: "author/tool".into(),
            suggested_version: "1.2.1".into(),
            last_version: Some("1.2.0".into()),
            withdrawn: vec![],
            first_publish: true,
            listing: json!({"name":"Tool","tagline":"","category":"tools"}),
            blocked_findings: vec![],
            permission_findings: vec![],
            dynamic_imports: vec![],
            waivable_findings: vec![],
            sandbox: SandboxState::Passed,
        }
    }
    #[test]
    fn tagged_version_grammar_includes_leading_zero_and_six_digits() {
        for v in ["01.02.000003", "999999.0.1", "1.2.1"] {
            assert!(release_version(v).is_some());
        }
        for v in ["1.2", "1.2.3-beta", "1000000.1.1", "v1.2.3", "1.2.-1"] {
            assert!(release_version(v).is_none());
        }
        let p = plan();
        let mut d = Draft::for_plan(&p);
        d.version = " 01.002.000000 ".into();
        assert!(
            d.problems(&p)
                .iter()
                .any(|p| p.problem == Problem::VersionNotHigher)
        );
    }
    /// Hand run 2: a withdrawn version is refused on the page, by name,
    /// before anything is sent; a version under it is not higher.
    #[test]
    fn a_withdrawn_version_is_named_and_the_next_goes_above_it() {
        let mut p = plan();
        p.withdrawn = vec!["1.2.1".into(), "1.2.3".into()];
        assert_eq!(p.highest_version(), Some("1.2.3"));
        let problem = |version: &str| {
            let mut d = Draft::for_plan(&p);
            d.version = version.into();
            d.problems(&p)
                .into_iter()
                .find(|p| p.field == "version")
                .map(|p| p.problem)
        };
        assert_eq!(problem("1.2.1"), Some(Problem::VersionWithdrawn));
        assert_eq!(problem("01.2.3"), Some(Problem::VersionWithdrawn));
        assert_eq!(problem("1.2.2"), Some(Problem::VersionNotHigher));
        assert_eq!(problem("1.2.4"), None);
    }
    #[test]
    fn update_omits_first_publish_fields_and_trims_exactly() {
        let mut p = plan();
        p.first_publish = false;
        let mut d = Draft::for_plan(&p);
        d.name.clear();
        d.category.clear();
        d.notes = " notes ".into();
        let f = d.form(&p).unwrap();
        assert_eq!(f, json!({"version":"1.2.1","notes":"notes","waivers":[]}));
    }
    #[test]
    fn utf16_limits_and_each_waiver_are_enforced() {
        let mut p = plan();
        p.waivable_findings = vec![Finding {
            path: "a.ts".into(),
            line: 2,
        }];
        let mut d = Draft::for_plan(&p);
        d.name = "😀".repeat(41);
        d.notes = "😀".repeat(2001);
        let problems = d.problems(&p);
        for problem in [
            Problem::NameTooLong,
            Problem::NotesTooLong,
            Problem::WaiverTooShort,
        ] {
            assert!(problems.iter().any(|p| p.problem == problem));
        }
        d.name = "Tool".into();
        d.notes.clear();
        d.reasons.insert("a.ts:2".into(), " safe fixture ".into());
        assert_eq!(d.form(&p).unwrap()["waivers"][0]["reason"], "safe fixture");
    }
    #[test]
    fn hard_and_permission_findings_cannot_be_waived() {
        let mut p = plan();
        let d = Draft::for_plan(&p);
        p.blocked_findings.push(json!({"kind":"fixture"}));
        p.permission_findings.push(json!({"needs":"network"}));
        let errors = d.form(&p).unwrap_err();
        assert!(errors.iter().any(|p| p.problem == Problem::BlockedFinding));
        assert!(
            errors
                .iter()
                .any(|p| p.problem == Problem::PermissionFinding)
        );
    }
    #[test]
    fn icon_preflight_rejects_tag_probe_false_positives() {
        assert_eq!(
            check_icon(&vec![0; 256 * 1024 + 1]),
            Err(IconProblem::TooLarge)
        );
        assert_eq!(check_icon(&[0; 24]), Err(IconProblem::NotPng));
        let mut bytes = vec![0; 33];
        bytes[..8].copy_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        bytes[8..12].copy_from_slice(&13u32.to_be_bytes());
        bytes[12..16].copy_from_slice(b"IHDR");
        assert_eq!(check_icon(&bytes), Err(IconProblem::InvalidDimensions));
        bytes[16..20].copy_from_slice(&1u32.to_be_bytes());
        assert_eq!(check_icon(&bytes), Err(IconProblem::InvalidDimensions));
        bytes[20..24].copy_from_slice(&1u32.to_be_bytes());
        assert_eq!(check_icon(&bytes), Ok(()));
    }
    #[test]
    fn sandbox_must_pass_or_explicitly_require_full_access_before_publish() {
        let mut p = plan();
        let draft = Draft::for_plan(&p);
        for state in [
            SandboxState::Running,
            SandboxState::CouldNotRun,
            SandboxState::Failed,
            SandboxState::Cancelled,
        ] {
            p.sandbox = state;
            assert!(
                draft
                    .problems(&p)
                    .iter()
                    .any(|p| p.problem == Problem::SandboxNotPassed)
            );
        }
        p.sandbox = SandboxState::FullAccess;
        assert!(draft.form(&p).is_ok());
    }
}
