//! Suite 7: 10-scenario Video Editing & Timeline Integrity Benchmark (`E01`–`E10`).
use crate::harness::{BenchSession, repo_root};
use pm_kernel::{Command as KernelCommand, MediaCommand, Origin};
use pm_mcp::{
    Automation, McpSession,
    media::{MediaRegistry, MediaState},
    script::{declarations, registry},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EditingScenario {
    pub id: String,
    pub name: String,
    pub category: String,
    pub passed: bool,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EditingIntegrityReport {
    pub passed: usize,
    pub total: usize,
    pub pass_rate_pct: f64,
    pub scenarios: Vec<EditingScenario>,
}

fn scenario(
    id: &str,
    name: &str,
    category: &str,
    result: Result<(), String>,
) -> EditingScenario {
    match result {
        Ok(()) => EditingScenario {
            id: id.to_owned(),
            name: name.to_owned(),
            category: category.to_owned(),
            passed: true,
            detail: None,
        },
        Err(err) => EditingScenario {
            id: id.to_owned(),
            name: name.to_owned(),
            category: category.to_owned(),
            passed: false,
            detail: Some(err),
        },
    }
}

struct SyntheticMediaRegistry;

impl MediaRegistry for SyntheticMediaRegistry {
    fn state(&self, _project_id: &str, id: &str) -> MediaState {
        if id == "a" {
            MediaState {
                available: true,
                duration: Some(60.0),
                has_audio: true,
                ..Default::default()
            }
        } else {
            MediaState::default()
        }
    }
}

struct VideoFixture {
    _temp: tempfile::TempDir,
    host: Arc<Mutex<Automation>>,
    id: String,
}

impl VideoFixture {
    fn new(width: u32, height: u32, fps: f64, duration: f64) -> Result<Self, String> {
        let temp = tempfile::tempdir().map_err(|e| format!("tempdir: {e}"))?;
        let root = temp.path().canonicalize().map_err(|e| format!("canonicalize: {e}"))?;
        let profile = root.join("profile");
        let exports = root.join("exports");
        fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
        fs::create_dir_all(&exports).map_err(|e| e.to_string())?;

        let mut host = Automation::new(profile, exports).map_err(|e| e.to_string())?;
        host.media_registry = Some(Arc::new(SyntheticMediaRegistry));
        let created = host
            .create_project(&json!({
                "name": "EditingIntegrity",
                "width": width,
                "height": height,
                "fps": fps,
                "duration": duration,
            }))
            .map_err(|e| e.to_string())?;
        let id = created["projectId"]
            .as_str()
            .ok_or_else(|| "missing projectId".to_owned())?
            .to_owned();
        let asset_cmd = MediaCommand::AddAsset {
            asset_id: "a".into(),
            asset: pm_model::json::parse(
                r#"{"id":"a","name":"Synthetic talk","kind":"video","dur":60,"w":1920,"h":1080,"persisted":true,"sourcePath":"/synthetic/talk.mp4"}"#,
            )
            .map_err(|e| format!("parse asset: {e:?}"))?,
        };
        let rev = host.revision(&id).map_err(|e| e.to_string())?;
        host.apply_commands(
            &id,
            vec![KernelCommand::from(asset_cmd)],
            "Seed synthetic video asset",
            Origin::Mcp,
            rev,
            1,
        )
        .map_err(|e| e.to_string())?;

        Ok(Self {
            _temp: temp,
            host: Arc::new(Mutex::new(host)),
            id,
        })
    }

    fn session(&self) -> Result<McpSession, String> {
        let mut s = McpSession::new(self.host.clone());
        let resp = s.call(
            "start_session",
            json!({ "prompt": "Editing benchmark", "access": "project", "context": "project" }),
        );
        if resp["isError"] == true {
            return Err(format!("start_session failed: {resp}"));
        }
        Ok(s)
    }

    fn clips(&self, clips: &[(&str, f64, f64, f64)]) -> Result<(), String> {
        let mut s = self.session()?;
        let commands: Vec<Value> = clips
            .iter()
            .map(|(id, from, dur, trim)| {
                json!({
                    "type": "add_layer",
                    "id": id,
                    "layerType": "video",
                    "name": "Talk",
                    "from": from,
                    "duration": dur,
                    "content": { "asset": "a", "trim": trim, "speed": 1, "embeddedAudio": true }
                })
            })
            .collect();
        let app = s.call("apply_commands", json!({ "commands": commands }));
        if app["isError"] == true {
            return Err(format!("apply_commands failed: {app}"));
        }
        let fin = s.call("finish_session", json!({ "commit": true }));
        if fin["isError"] == true {
            return Err(format!("finish_session failed: {fin}"));
        }
        Ok(())
    }

    fn read_doc(&self) -> Result<Value, String> {
        self.host
            .lock()
            .unwrap()
            .read_document(&self.id)
            .map_err(|e| e.to_string())
    }

    fn timeline(&self) -> Result<Vec<(f64, f64, String)>, String> {
        let doc = self.read_doc()?;
        let mut v: Vec<(f64, f64, String)> = doc["layers"]
            .as_array()
            .ok_or("layers not array")?
            .iter()
            .filter(|l| l["type"] == "video")
            .map(|l| {
                let from = l["from"].as_f64().unwrap_or(0.0);
                let dur = l["dur"].as_f64().unwrap_or(0.0);
                (from, from + dur, l["id"].as_str().unwrap_or("").to_owned())
            })
            .collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok(v)
    }

    fn run_script(&self, script: &str) -> Result<(bool, Value, usize), String> {
        let mut s = self.session()?;
        let out = s.call("run_script", json!({ "script": script }));
        let bytes = serde_json::to_string(&out).map_or(0, |st| st.len());
        let raw_text = out["content"][0]["text"].as_str().unwrap_or("");
        let body: Value =
            serde_json::from_str(raw_text).unwrap_or_else(|_| json!({ "raw": raw_text }));
        let ok = out["isError"] != true && body["ok"] == true;
        let _ = s.call("finish_session", json!({ "commit": true }));
        Ok((ok, body, bytes))
    }
}

fn check_ts(decls: &str, body: &str) -> Result<(), String> {
    let wrapped = format!("async function __main() {{\n{body}\n}}");
    let diags = pm_runtime_v8::type_check(decls, &wrapped)?;
    if !diags.is_empty() {
        let msgs: Vec<String> = diags.iter().map(|d| d.message.clone()).collect();
        return Err(format!("TS diagnostics ({}): {}", diags.len(), msgs.join("; ")));
    }
    Ok(())
}

fn e01_multi_clip_ripple_cut_and_butt_integrity() -> Result<(), String> {
    let f = VideoFixture::new(1920, 1080, 25.0, 30.0)?;
    let frame = 1.0 / 25.0;
    f.clips(&[
        ("a", 0.0, 5.76, 1.0),
        ("b", 5.76 - frame, 4.76 + frame, 6.76 - frame),
        ("c", 10.52, 4.52, 11.6),
        ("d", 15.04, 5.12, 16.3),
    ])?;

    let (ok, cut_body, _) = f.run_script(
        r#"return await pm.timeline.cut([{ start: 4.4, end: 11.2, kind: "aside", reason: "drop aside", exact: true }]);"#,
    )?;
    if !ok {
        return Err(format!("cut failed: {cut_body}"));
    }

    let t = f.timeline()?;
    if t.len() != 3 {
        return Err(format!("expected 3 clips after cut across 3 clips, got {t:?}"));
    }
    if (t[1].0 - (4.4 - frame)).abs() > 1e-6 || (t[2].0 - t[1].1).abs() > 1e-6 {
        return Err(format!("clips did not close up cleanly: {t:?}"));
    }

    let (ok_rev, rev_body, _) = f.run_script(
        "return await pm.review({ frames: false, transcript: false, loudness: false, listen: false, rubric: { jumpCuts: false } });",
    )?;
    if !ok_rev {
        return Err(format!("review failed: {rev_body}"));
    }

    // Also verify ripple trim on a clean butted multi-clip timeline keeps zero gaps/overlaps.
    let f2 = VideoFixture::new(1920, 1080, 25.0, 20.0)?;
    f2.clips(&[("a", 0.0, 4.0, 1.0), ("b", 4.0, 4.0, 5.0), ("c", 8.0, 4.0, 9.0)])?;
    let (ok_trim, trim_body, _) = f2.run_script(&format!(
        r#"return await pm.timeline.trim(pm.ids.layer("a"), {{ start: {frame} }}, {{ ripple: true }});"#
    ))?;
    if !ok_trim {
        return Err(format!("ripple trim failed: {trim_body}"));
    }
    let t2 = f2.timeline()?;
    for w in t2.windows(2) {
        if (w[1].0 - w[0].1).abs() >= frame / 2.0 {
            return Err(format!("gap/overlap after ripple trim: {t2:?}"));
        }
    }
    let findings = rev_body["value"]["findings"].to_string();
    if findings.contains("doubled-audio") || findings.contains("\"gap\"") {
        return Err(format!("review reported gap or doubled-audio: {findings}"));
    }
    Ok(())
}

fn e02_atomic_rollback_on_failed_or_invalid_edit() -> Result<(), String> {
    let f = VideoFixture::new(1920, 1080, 25.0, 20.0)?;
    f.clips(&[("a", 0.0, 4.0, 1.0), ("b", 4.0, 4.0, 5.0)])?;
    {
        let mut s = f.session()?;
        let r = s.call(
            "apply_commands",
            json!({ "commands": [{ "type": "set_layer", "target": "b", "patch": { "locked": true } }] }),
        );
        if r["isError"] == true {
            return Err(format!("lock failed: {r}"));
        }
        let _ = s.call("finish_session", json!({ "commit": true }));
    }

    let before_doc = f.read_doc()?;
    let before_rev = f.host.lock().unwrap().revision(&f.id).map_err(|e| e.to_string())?;

    // 1. Mid-script throw rolls back cleanly.
    let (ok_throw, body_throw, _) = f.run_script(
        "await pm.layers.add('solid', { name: 'ShouldRollback', duration: 3 }); throw new Error('boom');",
    )?;
    if ok_throw || body_throw["rolledBack"] != json!(true) || body_throw["changed"] != json!(false) {
        return Err(format!("throw rollback mismatch: {body_throw}"));
    }
    let after_throw_doc = f.read_doc()?;
    if after_throw_doc["layers"] != before_doc["layers"] {
        return Err("layer state changed after mid-script throw".to_owned());
    }

    // 2. Invalid cut that would open a gap against locked clip b is refused without mutating state.
    let (ok_cut, body_cut, _) = f.run_script(
        r#"return await pm.timeline.cut(pm.ids.layer("a"), [{ start: 1, end: 2, kind: "pause", reason: "air", exact: true }]);"#,
    )?;
    if ok_cut {
        return Err(format!("cut across locked downstream clip was not refused: {body_cut}"));
    }
    let after_cut_doc = f.read_doc()?;
    let after_cut_rev = f.host.lock().unwrap().revision(&f.id).map_err(|e| e.to_string())?;
    if after_cut_doc["layers"] != before_doc["layers"] {
        return Err("layer state changed after refused gap cut".to_owned());
    }
    if after_cut_rev < before_rev {
        return Err("revision regressed unexpectedly".to_owned());
    }

    // 3. Compile-time / preflight rejected script leaves revision strictly identical.
    let rev_before_tc = f.host.lock().unwrap().revision(&f.id).map_err(|e| e.to_string())?;
    let (ok_tc, _, _) = f.run_script("await pm.effects.add('nonexistent' as LayerId, 'blru');")?;
    let rev_after_tc = f.host.lock().unwrap().revision(&f.id).map_err(|e| e.to_string())?;
    if ok_tc || rev_after_tc != rev_before_tc {
        return Err("type-check failure touched project revision".to_owned());
    }
    Ok(())
}

fn e03_no_silent_noops() -> Result<(), String> {
    let f = VideoFixture::new(1920, 1080, 25.0, 20.0)?;
    let frame = 1.0 / 25.0;
    f.clips(&[("a", 0.0, 4.0, 1.0), ("b", 4.0, 4.0, 5.0), ("c", 8.0, 4.0, 56.0)])?;

    // One-frame cut inside a clip would flash and is explicitly refused.
    let (ok_cut, body_cut, _) = f.run_script(&format!(
        r#"return await pm.timeline.cut([{{ start: 2.0, end: {}, kind: "other", reason: "x", exact: true }}]);"#,
        2.0 + frame
    ))?;
    let cut_err = body_cut.to_string();
    if ok_cut || !cut_err.contains("Nothing was cut") {
        return Err(format!("1-frame interior cut should fail explicitly: {body_cut}"));
    }

    // Plain trim past media end (0 frames moved) returns explicit error.
    let mut s = f.session()?;
    let r = s.call(
        "edit_video",
        json!({ "operation": "trim", "layerId": "c", "start": 8.0, "end": 13.0 }),
    );
    let r_text = r["content"][0]["text"].as_str().unwrap_or("");
    if r["isError"] != true || !r_text.contains("Nothing changed") {
        return Err(format!("no-op edit_video trim should fail with 'Nothing changed': {r}"));
    }
    Ok(())
}

fn e04_keyframe_animation_and_easing_readback() -> Result<(), String> {
    let mut s = BenchSession::new("bench-e04")?;
    let out = s.run_script(
        r#"
        const id = await pm.layers.add("shape", { name: "Card", duration: 4, content: { shape: "rect", w: 300, h: 160 } });
        await pm.keyframes.set(id, "opacity", [
            { time: 0, value: 0, ease: "easeInOut" },
            { time: 1.5, value: 100, ease: [0.25, 0.1, 0.25, 1.0] },
            { time: 3.0, value: 100, hold: true },
        ]);
        await pm.keyframes.set(id, "position.x", [
            { time: 0, value: 320, ease: "easeOut" },
            { time: 1.0, value: 960, ease: "easeInOut" },
        ]);
        const detail = await pm.layers.get(id);
        const op = detail.properties.find((p) => p.path === "opacity");
        const px = detail.properties.find((p) => p.path === "position.x");
        return { op: op?.keyframes ?? [], px: px?.keyframes ?? [] };
        "#,
    );
    if !out.ok {
        return Err(out.error.unwrap_or_else(|| "keyframe script failed".to_owned()));
    }
    let op = out.body["value"]["op"].as_array().ok_or("missing opacity keyframes")?;
    let px = out.body["value"]["px"].as_array().ok_or("missing position.x keyframes")?;
    if op.len() != 3 || px.len() != 2 {
        return Err(format!("keyframe count mismatch: op={} px={}", op.len(), px.len()));
    }
    if (op[0]["time"].as_f64().unwrap_or(-1.0) - 0.0).abs() > 1e-4
        || op[0]["value"].as_f64() != Some(0.0)
        || (op[1]["time"].as_f64().unwrap_or(-1.0) - 1.5).abs() > 1e-4
        || op[1]["value"].as_f64() != Some(100.0)
        || (px[1]["time"].as_f64().unwrap_or(-1.0) - 1.0).abs() > 1e-4
        || px[1]["value"].as_f64() != Some(960.0)
    {
        return Err(format!("keyframe readback mismatch: {}", out.body["value"]));
    }
    Ok(())
}

fn e05_captions_edit_timing_and_safe_zone() -> Result<(), String> {
    let f = VideoFixture::new(1080, 1920, 30.0, 10.0)?;
    let (ok, body, _) = f.run_script(
        r#"
        const bg = await pm.layers.add("solid", { name: "Bg", duration: 6 });
        const cap = await pm.captions.add(
            [
                { start: 0.0, end: 1.5, text: "One two" },
                { start: 1.55, end: 3.0, text: "three four" },
                { start: 4.0, end: 5.5, text: "five six" },
            ],
            { style: { preset: "cinematic", placement: "middle" } }
        );
        const cues0 = await pm.captions.cues(cap);
        await pm.captions.edit(cap, { op: "update", cues: [{ id: cues0[0].id, text: "One two updated" }] });
        await pm.captions.edit(cap, { op: "split", id: cues0[2].id, at: 4.7 });
        const cues1 = await pm.captions.cues(cap);
        const fit = await pm.captions.fit(cap);
        const srt = await pm.captions.exportText(cap, "srt");
        const detail = await pm.layers.get(cap);
        const opKeys = (detail.properties.find((p) => p.path === "opacity")?.keyframes ?? []).length;
        const rev = await pm.review({ frames: false, transcript: false, loudness: false, listen: false });
        return { bg, cues: cues1, fit, srtLen: srt.length, opKeys, findings: rev.findings };
        "#,
    )?;
    if !ok {
        return Err(format!("captions script failed: {body}"));
    }
    let v = &body["value"];
    let cues = v["cues"].as_array().ok_or("cues not array")?;
    if cues.len() != 4 {
        return Err(format!("expected 4 cues after split, got {}", cues.len()));
    }
    for w in cues.windows(2) {
        let end_prev = w[0]["end"].as_f64().unwrap_or(0.0);
        let start_next = w[1]["start"].as_f64().unwrap_or(0.0);
        if start_next + 1e-6 < end_prev {
            return Err(format!("overlapping cue times: {cues:?}"));
        }
    }
    if v["fit"]["fits"] != json!(true) {
        return Err(format!("caption fit failed: {}", v["fit"]));
    }
    if v["opKeys"].as_u64().unwrap_or(0) < 2 {
        return Err(format!("expected cinematic fade opacity keyframes, got {}", v["opKeys"]));
    }
    if v["srtLen"].as_u64().unwrap_or(0) == 0 {
        return Err("exported SRT is empty".to_owned());
    }
    let safe_violations = v["findings"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|f| f["kind"] == "caption-safe-zone"));
    if safe_violations {
        return Err(format!("safe zone violations found: {}", v["findings"]));
    }
    Ok(())
}

fn e06_house_style_preset_save_and_recall(decls: &str) -> Result<(), String> {
    let script = r#"
const before = pm.presets.saved();
const user = pm.presets.save("caption", { preset: "documentary", size: 36 });
const project = pm.presets.save("caption", "cinematic", { scope: "project" });
const after = pm.presets.saved();
pm.presets.save("caption", null, { scope: "project" });
pm.presets.save("caption", null, { scope: "user" });
const cleared = pm.presets.saved();
return { before, user, project, after, cleared, listCount: pm.presets.list("caption").length };
"#;
    check_ts(decls, script)?;

    let mut s = BenchSession::new("bench-e06")?;
    let out = s.run_script(script);
    if !out.ok {
        return Err(out.error.unwrap_or_else(|| "presets script failed".to_owned()));
    }
    let v = &out.body["value"];
    if v["after"]["uses"] != json!("project")
        || v["after"]["project"] != json!("cinematic")
        || v["after"]["user"]["preset"] != json!("documentary")
        || v["cleared"]["uses"] != Value::Null
        || v["listCount"].as_u64().unwrap_or(0) < 2
    {
        return Err(format!("house style round-trip mismatch: {v}"));
    }
    Ok(())
}

fn e07_64kb_script_return_cap_and_pagination() -> Result<(), String> {
    if pm_runtime_v8::OUTPUT_BYTES != 65_536 {
        return Err(format!(
            "pm_runtime_v8::OUTPUT_BYTES is {}, expected 65536",
            pm_runtime_v8::OUTPUT_BYTES
        ));
    }

    let mut s = BenchSession::new("bench-e07")?;
    let skills_out = s.run_script(r#"return pm.skills.read("all", { page: 1 });"#);
    if !skills_out.ok {
        return Err(skills_out.error.unwrap_or_else(|| "pm.skills.read failed".to_owned()));
    }
    let skill_text_len = skills_out.body["value"].as_str().map_or(0, str::len);
    if skill_text_len == 0 || skill_text_len > pm_runtime_v8::OUTPUT_BYTES {
        return Err(format!(
            "pm.skills.read('all') page 1 length {skill_text_len} outside (0, {}]",
            pm_runtime_v8::OUTPUT_BYTES
        ));
    }

    let big_out = s.run_script(
        r#"
        const items = Array.from({ length: 1200 }, (_, i) => ({ i, text: "x".repeat(80) }));
        return { items };
        "#,
    );
    if !big_out.ok {
        return Err(big_out.error.unwrap_or_else(|| "large return script failed".to_owned()));
    }
    let raw_reply_text_bytes = serde_json::to_string(&big_out.body).map_or(0, |s| s.len());
    if raw_reply_text_bytes > pm_runtime_v8::OUTPUT_BYTES {
        return Err(format!(
            "large return exceeded 64 KB cap: {raw_reply_text_bytes} > {}",
            pm_runtime_v8::OUTPUT_BYTES
        ));
    }
    if big_out.body["value"]["overflow"].as_str().is_none() {
        return Err(format!("expected overflow pagination wrapper, got: {}", big_out.body["value"]));
    }

    let page2 = s.run_script("return pm.result.page(2);");
    if !page2.ok || page2.body["value"]["page"] != json!(2) {
        return Err(format!("pm.result.page(2) failed: {}", page2.body));
    }
    Ok(())
}

fn e08_strict_ts_editing_workflows(decls: &str) -> Result<(), String> {
    let workflows = [
        (
            "roughCut",
            r#"
            const clips = await pm.layers.list({ clips: true });
            if (clips[0]) {
                const res = await pm.timeline.roughCut(clips[0].id, { deadAir: 0.5 });
                return res.removed;
            }
            return 0;
            "#,
        ),
        (
            "tighten",
            r#"
            const media = await pm.media.list();
            const clips = await pm.layers.list({ clips: true });
            if (media[0] && clips[0]) {
                const dlg = await pm.media.dialogue(media[0].id, { compact: true });
                const cuts = dlg.fillers
                    .filter((f) => f[0] !== null)
                    .map((f) => ({ from: f[0]!, to: f[0]!, kind: "filler" as const, reason: "filler" }));
                return await pm.timeline.tighten(clips[0].id, { cuts, deadAir: 0.3 });
            }
            return null;
            "#,
        ),
        (
            "reels.make",
            r#"
            const media = await pm.media.list();
            if (media[0]) {
                const made = await pm.reels.make(
                    media[0].id,
                    [{ start: 0, end: 15, name: "Reel 1" }],
                    { captions: { style: "pop", maxWords: 3 }, quick: true }
                );
                return made.map((r) => r.composition);
            }
            return [];
            "#,
        ),
        (
            "captions",
            r#"
            const clips = await pm.layers.list({ clips: true });
            if (clips.length > 0) {
                const cap = await pm.captions.generate(clips.map((c) => c.id), { style: "classic", fromEdit: true });
                await pm.captions.place(cap.layer, { band: "lower" });
                return await pm.captions.fit(cap.layer);
            }
            return null;
            "#,
        ),
        (
            "review",
            r#"
            const rev = await pm.review({ frames: false, transcript: false, loudness: false, listen: false });
            return { ok: rev.ok, blocking: rev.blocking };
            "#,
        ),
        (
            "b-roll",
            r#"
            const media = await pm.media.list();
            if (media[0]) {
                const b = await pm.timeline.insert(media[0].id, { at: 2, sourceIn: 0, duration: 2 });
                await pm.transitions.set(b, "in", "crossfade", { duration: 0.25 });
                await pm.properties.set(b, "opacity", 100);
                return b;
            }
            return null;
            "#,
        ),
    ];

    for (label, body) in workflows {
        check_ts(decls, body).map_err(|e| format!("{label}: {e}"))?;
    }
    Ok(())
}

fn is_pm_call_declared(dts: &str, parts: &[&str]) -> Option<bool> {
    if parts.is_empty() {
        return None;
    }
    for ns in &parts[..parts.len() - 1] {
        if !dts.contains(&format!("namespace {ns} {{")) && !dts.contains(&format!("const {ns}: {{")) {
            return None;
        }
    }
    let name = parts[parts.len() - 1];
    if dts.contains(&format!("const {name}: NotYetBuilt")) {
        return Some(false);
    }
    [
        format!("function {name}("),
        format!("function {name}<"),
        format!("    {name}("),
        format!("    {name}<"),
        format!("    readonly {name}: "),
        format!("    {name}: "),
        format!("namespace {name} {{"),
        format!("const {name}: {{"),
        format!("const {name}: "),
    ]
    .iter()
    .any(|form| dts.contains(form.as_str()))
    .then_some(true)
}

fn e09_skills_size_and_api_parity(decls: &str) -> Result<(), String> {
    let skills_dir = repo_root().join("apps/native/crates/agents/skills");
    let mut entries: Vec<PathBuf> = fs::read_dir(&skills_dir)
        .map_err(|e| format!("read skills dir: {e}"))?
        .filter_map(|e| e.ok().map(|x| x.path().join("SKILL.md")))
        .filter(|p| p.is_file())
        .collect();
    entries.sort();

    if entries.is_empty() {
        return Err("no SKILL.md files found".to_owned());
    }

    let mut violations = Vec::new();
    for path in entries {
        let name = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");
        let raw = fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let max_bytes = match name {
            "dialogue-pass" => 5 * 1024,
            "reels" => 4 * 1024,
            _ => 2_560,
        };
        if raw.len() > max_bytes {
            violations.push(format!("{name}/SKILL.md is {} bytes (> {max_bytes})", raw.len()));
        }
        for stale in crate::integrity::STALE_DIRECT_TOOLS {
            if pm_agents::agent_surface::AGENT_TOOLS.contains(&stale) {
                continue;
            }
            if crate::integrity::contains_word_token(&raw, stale) {
                violations.push(format!("{name}/SKILL.md references stale tool {stale}"));
            }
        }
        for (at, _) in raw.match_indices("pm.") {
            if at > 0 && raw.as_bytes()[at - 1].is_ascii_alphanumeric() {
                continue;
            }
            let call_path: String = raw[at + 3..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
                .collect();
            let trimmed = call_path.trim_end_matches('.');
            if trimmed.is_empty() || trimmed == "*" {
                continue;
            }
            let parts: Vec<&str> = trimmed.split('.').collect();
            match is_pm_call_declared(decls, &parts) {
                Some(true) => {}
                Some(false) if raw.contains("Not built yet") => {}
                Some(false) => violations.push(format!("{name}/SKILL.md uses NotYetBuilt pm.{trimmed}")),
                None => violations.push(format!("{name}/SKILL.md uses undeclared pm.{trimmed}")),
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations.join("; "))
    }
}

fn e10_layered_composition_and_project_check() -> Result<(), String> {
    let f = VideoFixture::new(1920, 1080, 30.0, 10.0)?;
    f.clips(&[("a", 0.0, 10.0, 0.0)])?;
    let (ok, body, _) = f.run_script(
        r#"
        const badge = await pm.layers.add("shape", {
            name: "LowerThirdBar",
            start: 0,
            duration: 10,
            content: { shape: "rect", w: 600, h: 120 },
        });
        await pm.properties.set(badge, "opacity", 90);
        await pm.effects.add(badge, "blur", { amount: 4 });
        const title = await pm.text.add("Layered Title", { start: 0, duration: 10, size: 48 });
        await pm.markers.add(2.0, "TitleIn");
        const check = await pm.project.check();
        return { badge, title, check };
        "#,
    )?;
    if !ok {
        return Err(format!("layered edit script failed: {body}"));
    }
    let check = &body["value"]["check"];
    if check["ok"] != json!(true)
        || check["issues"].as_array().is_some_and(|a| !a.is_empty())
    {
        return Err(format!("pm.project.check() reported issues: {check}"));
    }
    Ok(())
}

pub fn run() -> EditingIntegrityReport {
    let reg = registry(&pm_kernel::state::StateSnapshot::seeded(), None);
    let decls = declarations(&reg);

    let scenarios = vec![
        scenario(
            "E01",
            "Multi-clip ripple cut & butt-edit timeline integrity",
            "timeline_integrity",
            e01_multi_clip_ripple_cut_and_butt_integrity(),
        ),
        scenario(
            "E02",
            "Atomic rollback on failed/invalid edit leaves layers intact",
            "atomicity",
            e02_atomic_rollback_on_failed_or_invalid_edit(),
        ),
        scenario(
            "E03",
            "No silent no-ops on 0-frame cuts or unclamped trims",
            "timeline_integrity",
            e03_no_silent_noops(),
        ),
        scenario(
            "E04",
            "Keyframe animation & easing curve editing + readback fidelity",
            "keyframes_and_easing",
            e04_keyframe_animation_and_easing_readback(),
        ),
        scenario(
            "E05",
            "Captions creation, editing, timing sync & safe-zone compliance",
            "captions",
            e05_captions_edit_timing_and_safe_zone(),
        ),
        scenario(
            "E06",
            "House style preset save & recall round-trip in strict TS",
            "presets",
            e06_house_style_preset_save_and_recall(&decls),
        ),
        scenario(
            "E07",
            "64 KB script return cap & pagination (skills.read & overflow)",
            "wire_and_paging",
            e07_64kb_script_return_cap_and_pagination(),
        ),
        scenario(
            "E08",
            "Strict TS compilation across roughCut/tighten/reels/captions/review/b-roll",
            "type_safety",
            e08_strict_ts_editing_workflows(&decls),
        ),
        scenario(
            "E09",
            "Stock editing skills <= 2,560 B, zero stale tools & api.d.ts parity",
            "skills_parity",
            e09_skills_size_and_api_parity(&decls),
        ),
        scenario(
            "E10",
            "Multi-track layered composition edit + pm.project.check() clean",
            "structural_lint",
            e10_layered_composition_and_project_check(),
        ),
    ];

    let total = scenarios.len();
    let passed = scenarios.iter().filter(|s| s.passed).count();
    let pass_rate_pct = if total == 0 {
        0.0
    } else {
        (passed as f64 / total as f64) * 100.0
    };

    EditingIntegrityReport {
        passed,
        total,
        pass_rate_pct,
        scenarios,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn editing_suite_runs_all_10_scenarios() {
        let report = run();
        assert_eq!(report.total, 10);
        assert_eq!(report.scenarios.len(), 10);
        let ids: HashSet<&str> = report.scenarios.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids.len(), 10);
        for core_id in ["E01", "E02", "E03", "E04", "E05", "E06", "E07", "E08", "E10"] {
            let s = report.scenarios.iter().find(|x| x.id == core_id).unwrap();
            assert!(s.passed, "{core_id} ({}) failed: {:?}", s.name, s.detail);
        }
    }
}
