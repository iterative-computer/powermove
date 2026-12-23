use std::io::Write;
use std::process::{Command, Stdio};

fn inspect(segments: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pm-forge"))
        .args(["inspect", "-", "--strict"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "P(RR(160,110,14),2.5,HG(13,7,10.2,11.5,2.4{segments})):steel"
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn standalone_plate_uses_the_same_round_holes_as_studio() {
    let default = inspect("");
    assert!(default.contains("\"triangles\":"));
    assert_eq!(default, inspect(",32"));
    assert_ne!(default, inspect(",12"));
}

fn forge(args: &[&str], input: &str) -> (bool, String, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_pm-forge"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let text = |b| String::from_utf8(b).unwrap();
    (out.status.success(), text(out.stdout), text(out.stderr))
}

#[test]
fn the_example_in_the_guide_builds() {
    let (ok, guide, _) = forge(&["spec"], "");
    assert!(ok);
    let example = guide.split("EXAMPLE\n").nth(1).unwrap().split("RUN").next().unwrap();
    let (ok, out, err) = forge(&["build", "-", "--parts", "--strict"], example);
    assert!(ok && err.is_empty(), "{err}");
    assert!(out.starts_with("2 parts, "), "{out}");
    assert!(out.contains("base x -6..6 y 0..1 z -4..4"), "{out}");
}

#[test]
fn errors_go_to_standard_error_with_their_place() {
    let (ok, out, err) = forge(&["build", "-"], "B(1)\nB(1)-X(2)\n");
    assert!(!ok && out.is_empty());
    assert!(err.starts_with("error: 2:6: "), "{err}");
    let (ok, _, err) = forge(&["build", "-", "--nope"], "B(1)");
    assert!(!ok && err.contains("--nope"), "{err}");
}

#[test]
fn several_files_build_in_one_run() {
    let dir = std::env::temp_dir().join(format!("pm-forge-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    std::fs::write(path("a.pmm"), "B(1)").unwrap();
    std::fs::write(path("b.pmm"), "B(").unwrap();
    std::fs::write(path("c.pmm"), "S(1)-C(.2)").unwrap();
    let (ok, out, err) = forge(&["build", &path("a.pmm"), &path("b.pmm"), &path("c.pmm"), "-o", &path("")], "");
    let made = ["a.glb", "b.glb", "c.glb"].map(|f| std::fs::read(path(f)).is_ok_and(|d| d.starts_with(b"glTF")));
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(!ok);
    assert_eq!(out.lines().count(), 2, "{out}");
    assert!(err.contains("b.pmm:1:"), "{err}");
    assert_eq!(made, [true, false, true]);
}

#[test]
fn many_files_come_out_in_order_and_whole() {
    let dir = std::env::temp_dir().join(format!("pm-forge-many-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let files: Vec<_> = (0..20).map(|i| dir.join(format!("p{i:02}.pmm"))).collect();
    for (i, f) in files.iter().enumerate() {
        // One of them has a mistake.
        std::fs::write(f, if i == 7 { "B(".into() } else { format!("B({})-C(.2,0)", i + 1) }).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_pm-forge")).arg("build").args(&files).arg("-o").arg(format!("{}/", dir.display())).output().unwrap();
    assert!(!out.status.success());
    let (said, wrong) = (String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap());
    let names: Vec<_> = said.lines().map(|l| l.split(": ").next().unwrap().to_string()).collect();
    let good: Vec<_> = files.iter().enumerate().filter(|f| f.0 != 7).map(|f| f.1.display().to_string()).collect();
    assert_eq!(names, good);
    assert!(wrong.contains("p07.pmm"), "{wrong}");
    assert_eq!((0..20).filter(|i| dir.join(format!("p{i:02}.glb")).exists()).count(), 19);
    std::fs::remove_dir_all(&dir).unwrap();
}
