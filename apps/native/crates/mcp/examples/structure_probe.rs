//! structure_probe <fps> < raw RGBA 64×36 frames: the boundaries and shots
//! `pm_mcp::structure` reads (w251: checking it on real footage).
use std::io::Read;
fn main() {
    let fps: f64 = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(4.);
    let mut raw = vec![];
    std::io::stdin().read_to_end(&mut raw).unwrap();
    let size = 64 * 36 * 4;
    let looks: Vec<_> = raw.chunks_exact(size).map(|f| pm_mcp::structure::look(f, 64, 36)).collect();
    let times: Vec<f64> = (0..looks.len()).map(|i| i as f64 / fps).collect();
    let end = looks.len() as f64 / fps;
    let (b, shots) = pm_mcp::structure::shots(&times, &looks, 0., end);
    for x in &b {
        println!("{:>8} {:7.2}–{:7.2}", x.kind.name(), x.start, x.end);
    }
    for s in &shots {
        println!("shot {:7.2}–{:7.2} motion {:.3} luma {:.2}{}", s.start, s.end, s.motion, s.luma, if s.black { " black" } else { "" });
    }
}
