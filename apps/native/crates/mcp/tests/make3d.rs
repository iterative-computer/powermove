//! 3D models written as code, made and changed through `pm.make3d`.
use pm_mcp::{Automation, McpSession};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

fn session() -> (tempfile::TempDir, McpSession) {
    let dir = tempfile::tempdir().unwrap();
    let [profile, exports] = ["profile", "exports"].map(|n| dir.path().join(n));
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::create_dir_all(&exports).unwrap();
    let mut host = Automation::new(profile, exports).unwrap();
    host.create_project(&json!({"name": "Make", "duration": 6})).unwrap();
    let mut session = McpSession::new(Arc::new(Mutex::new(host)));
    let started = session.call("start_session", json!({"prompt": "Make"}));
    assert_ne!(started["isError"], true, "{started}");
    (dir, session)
}
fn run(session: &mut McpSession, script: &str) -> Value {
    let reply = session.call("run_script", json!({"script": script}));
    let text = reply["content"][0]["text"].as_str().unwrap_or("");
    let body: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    assert_eq!(body["ok"], true, "{script}\n{text}");
    body["value"].clone()
}
fn fails(session: &mut McpSession, script: &str) -> String {
    let reply = session.call("run_script", json!({"script": script}));
    let text = reply["content"][0]["text"].as_str().unwrap_or("").to_owned();
    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    assert_ne!(body["ok"], true, "{script}\n{text}");
    text
}

#[test]
fn a_model_is_made_with_a_camera_and_light_and_edited_in_place() {
    let (_dir, mut s) = session();
    let made = run(&mut s, r##"return await pm.make3d("Pet", "len=0.3\ntint=#c84\nfur(sphere(1),{len,color:tint,n:500})")"##);
    assert!(made["triangles"].as_u64().unwrap() > 1000, "{made}");
    assert!(made.to_string().len() < 400, "the answer stays short: {made}");
    let layers = run(&mut s, "return (await pm.layers.list()).map(l => l.name)");
    let count = layers.as_array().unwrap().len();
    assert!(count >= 3, "a camera and light come with it: {layers}");

    // A slider is an ordinary property: set it, key it, read it back.
    let id = made["id"].as_str().unwrap();
    run(&mut s, &format!(r##"await pm.properties.set("{id}", "code.len", 0.5)"##));
    let code = run(&mut s, r##"return await pm.read3d("Pet")"##);
    assert!(code.as_str().unwrap().contains("len=0.5"), "{code}");
    run(&mut s, &format!(r##"await pm.keyframes.set("{id}", "code.len", [{{time:0,value:0.1}},{{time:2,value:0.6}}])"##));

    // Changing the code keeps the layer and the animated slider.
    let again = run(&mut s, r##"return await pm.make3d("Pet", [["sphere(1)", "box(1,1,1)"]])"##);
    assert_eq!(again["id"], made["id"]);
    let kept = run(&mut s, &format!(r##"return (await pm.layers.get("{id}")).properties.find(p => p.path === "code.len")?.keyframes?.length"##));
    assert_eq!(kept, 2);
    let after = run(&mut s, "return (await pm.layers.list()).length");
    assert_eq!(after, count);
}

#[test]
fn a_model_is_made_and_edited_in_a_composition_that_is_not_open() {
    let (_dir, mut s) = session();
    let got = run(&mut s, r##"
        const other = await pm.compositions.add({ name: "Other", duration: 4 });
        const names = async (p) => (await p.layers.list()).map((l) => l.name);
        const before = await names(pm);
        const there = await pm.compositions.with(other, async (p) => {
            const made = await p.make3d("Pet", "sphere(1)");
            const again = await p.make3d("Pet", [["sphere(1)", "box(1,1,1)"]], { cam: [40, 20] });
            const word = await p.text.add("Hi", { name: "Word", start: 0, duration: 2 });
            await p.scene3d.extrude(word, { lights: false });
            return { same: made.id === again.id, code: await p.read3d("Pet"), names: await names(p) };
        });
        return { there, untouched: JSON.stringify(before) === JSON.stringify(await names(pm)) };
    "##);
    assert_eq!(got["untouched"], true, "the open composition stays as it was: {got}");
    assert_eq!(got["there"]["same"], true, "{got}");
    assert_eq!(got["there"]["code"].as_str().unwrap().trim(), "box(1,1,1)", "{got}");
    let names = got["there"]["names"].to_string();
    assert!(names.contains("Pet") && names.contains("Camera"), "{got}");
}

#[test]
fn a_layer_made_another_way_takes_a_new_shape_in_its_place() {
    let (_dir, mut s) = session();
    run(&mut s, r##"await pm.scene3d.edit({ operation: "add_object", id: "ball", name: "Ball", object: { source: { primitive: "sphere" }, p: { x: 2 } } })"##);
    let made = run(&mut s, r##"return await pm.make3d("Ball", "fur(sphere(1), {n: 200})")"##);
    assert_eq!(made["id"], "ball");
    let x = run(&mut s, r##"return (await pm.layers.get("ball")).properties.find(p => p.path === "position.x")?.value"##);
    assert_eq!(x, 2);
}

#[test]
fn a_mistake_names_its_line_and_changes_nothing() {
    let (_dir, mut s) = session();
    let text = fails(&mut s, r##"return await pm.make3d("Bad", "sphere(1)\nbox(1,1,wat)")"##);
    assert!(text.contains("wat") && text.to_lowercase().contains("line 2"), "{text}");
    assert_eq!(run(&mut s, "return (await pm.layers.list()).length"), 0);
    run(&mut s, r##"return await pm.make3d("Good", "sphere(1)")"##);
    let text = fails(&mut s, r##"return await pm.make3d("Good", [["cone", "box"]])"##);
    assert!(text.contains("sphere(1)"), "says what the code is: {text}");
}

#[test]
fn a_camera_goes_round_what_it_looks_at() {
    let (_dir, mut s) = session();
    run(&mut s, r##"return await pm.make3d("Ball", "sphere(1)", { cam: [{ t: 0, angle: [0, 10], ease: "linear" }, { t: 4, angle: [360, 10] }] })"##);
    let far = r##"const id = (await pm.layers.list()).find(l => l.name === "Camera")!.id; const all = (await pm.layers.get(id)).properties; const keys = (axis: string) => (all.find(p => p.path === `camera.${axis}` || p.path === `position.${axis}`)?.keyframes ?? []) as any[]; const [x, z] = [keys("x"), keys("z")]; if (!x.length) return all.map(p => p.path); return Array.from({ length: Math.min(x.length, z.length) }, (_: unknown, i: number) => Math.hypot(x[i].value, z[i].value))"##;
    let radii: Vec<f64> = run(&mut s, far).as_array().unwrap().iter().map(|v| v.as_f64().unwrap_or_else(|| panic!("{v}"))).collect();
    assert!(radii.len() > 40, "{radii:?}");
    let (lo, hi) = radii.iter().fold((f64::MAX, 0f64), |(a, b), v| (a.min(*v), b.max(*v)));
    assert!(lo > 2. && hi / lo < 1.02, "a round path: {radii:?}");
    // Moving the camera alone needs no words of code.
    run(&mut s, r##"return await pm.make3d("Ball", [], { cam: [{ t: 0, from: [-5, 1, 0], to: [0, 0, 0] }, { t: 4, from: [0, 1, 5], to: [0, 0, 0] }] })"##);
    let radii: Vec<f64> = run(&mut s, far).as_array().unwrap().iter().map(|v| v.as_f64().unwrap_or_else(|| panic!("{v}"))).collect();
    assert!(radii.len() > 8 && radii.iter().all(|r| (r - 5.).abs() < 0.05), "{radii:?}");
}
