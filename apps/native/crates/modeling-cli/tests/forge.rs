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
