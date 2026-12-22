//! Single-stroke key legends, in the same millimetre space as the caps.
//! Keeping them on the mesh also makes them visible in reflections.
use super::{Mesh, Vec3, v3};

// Points on a 5 × 7 grid. A space lifts the pen.
fn strokes(c: char) -> &'static str {
    match c {
        'A' => "062046 1434",
        'B' => "06003041423303 3344453606",
        'C' => "4130100105163645",
        'D' => "06002041453606",
        'E' => "40000646 0333",
        'F' => "060040 0333",
        'G' => "41301001051636454323",
        'H' => "0006 4046 0343",
        'I' => "2026",
        'J' => "4045361605",
        'K' => "0006 4004 1346",
        'L' => "000646",
        'M' => "0600234046",
        'N' => "06004640",
        'O' | '0' => "100105163645413010",
        'P' => "06003041423303",
        'Q' => "100105163645413010 2446",
        'R' => "06003041423303 2346",
        'S' => "413010010213334445361605",
        'T' => "0040 2026",
        'U' => "000516364540",
        'V' => "002640",
        'W' => "0016233640",
        'X' => "0046 0640",
        'Y' => "002340 2326",
        'Z' => "00400646",
        '1' => "012026",
        '2' => "01103041420646",
        '3' => "011030414233234445361605",
        '4' => "36300444",
        '5' => "40000313334445361605",
        '6' => "30020313444536160502",
        '7' => "004016",
        '8' => "130201103041423313041636454433",
        '9' => "16434233020110304143",
        '-' => "0343",
        '=' => "0242 0444",
        '[' => "30101636",
        ']' => "10303616",
        '/' => "0640",
        '\\' => "0046",
        ';' => "2122 2416",
        ',' => "2416",
        '.' => "2526",
        '\'' => "2022",
        '`' => "1022",
        '←' => "210325 0343",
        '→' => "214325 0343",
        '↑' => "022042 2026",
        '↓' => "042644 2026",
        _ => "",
    }
}

pub(super) fn label(mesh: &mut Mesh, center: Vec3, text: &str, height: f32) {
    let unit = height / 6.;
    let width = text.chars().count() as f32 * 6. - 2.;
    for (i, c) in text.chars().enumerate() {
        let origin = center + v3(i as f32 * 6. - width / 2., 0., -3.) * unit;
        for path in strokes(c).split_whitespace() {
            let point =
                |p: &[u8]| origin + v3((p[0] - b'0') as f32, 0., (p[1] - b'0') as f32) * unit;
            for pair in path.as_bytes().windows(4).step_by(2) {
                let a = point(pair);
                let b = point(&pair[2..]);
                let along = (b - a).normalize() * (unit * 0.44);
                let across = along.cross(Vec3::Y);
                let start = mesh.positions.len() as u32;
                for p in [
                    a - along - across,
                    a - along + across,
                    b + along + across,
                    b + along - across,
                ] {
                    mesh.vertex(p, Vec3::Y, [0.; 2]);
                }
                mesh.indices.push([start, start + 1, start + 2]);
                mesh.indices.push([start, start + 2, start + 3]);
            }
        }
    }
}
