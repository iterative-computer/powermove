//! A join card: what an agent can't hear, drawn. The levels about a second
//! either side of a cut, the edge marked, the words that should play there
//! on their times, and what listening heard, as one PNG (w232: every agent
//! asked to "hear" a flagged join).
use serde_json::Value;

const W: usize = 960;
const H: usize = 300;
/// The levels band (y) and its dB range.
const TOP: usize = 34;
const BOTTOM: usize = 186;
const DB_LO: f64 = -70.;
const DB_HI: f64 = 0.;

type Rgb = [u8; 3];
const BG: Rgb = [18, 20, 24];
const GRID: Rgb = [48, 52, 60];
const OUT: Rgb = [94, 160, 255];
const IN: Rgb = [110, 214, 140];
const EDGE: Rgb = [255, 69, 58];
const TEXT: Rgb = [230, 232, 236];
const DIM: Rgb = [150, 156, 166];
const WORD_OUT: Rgb = [40, 72, 120];
const WORD_IN: Rgb = [40, 96, 62];
const WORD_CUT: Rgb = [110, 40, 40];
const BREATH: Rgb = [232, 170, 60];

struct Canvas {
    px: Vec<u8>,
}
impl Canvas {
    fn new() -> Self {
        let mut px = vec![0; W * H * 3];
        for p in px.chunks_mut(3) {
            p.copy_from_slice(&BG);
        }
        Self { px }
    }
    fn set(&mut self, x: usize, y: usize, c: Rgb) {
        if x < W && y < H {
            let i = (y * W + x) * 3;
            self.px[i..i + 3].copy_from_slice(&c);
        }
    }
    fn rect(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, c: Rgb) {
        for y in y0..y1.min(H) {
            for x in x0..x1.min(W) {
                self.set(x, y, c);
            }
        }
    }
    /// Text in the 5×7 font at `scale`, clipped at `max_x`; returns the x it reached.
    fn text(&mut self, x: usize, y: usize, s: &str, scale: usize, c: Rgb, max_x: usize) -> usize {
        let mut cx = x;
        for ch in s.chars() {
            if cx + 5 * scale > max_x.min(W) {
                break;
            }
            let rows = glyph(ch.to_ascii_uppercase());
            for (r, bits) in rows.iter().enumerate() {
                for col in 0..5 {
                    if bits & (0b10000 >> col) != 0 {
                        self.rect(cx + col * scale, y + r * scale, cx + (col + 1) * scale, y + (r + 1) * scale, c);
                    }
                }
            }
            cx += 6 * scale;
        }
        cx
    }
}

/// The card for `spec` (all times composition seconds):
/// `{ window: [t0, t1], at, levels: { start, step, db: [..] }, quietDb?, speechDb?,
///    words: [{ text, start, end, cut? }], breaths?: [{ start, end }], lines: [string], title }`.
pub fn render(spec: &Value) -> Result<Vec<u8>, String> {
    let num = |v: &Value| v.as_f64();
    let window = spec["window"].as_array().ok_or("window: [start, end]")?;
    let (t0, t1) = (
        window.first().and_then(num).ok_or("window start")?,
        window.get(1).and_then(num).ok_or("window end")?,
    );
    if !(t1 > t0) {
        return Err("window needs start < end".into());
    }
    let at = spec["at"].as_f64().ok_or("at: the join's time")?;
    let x_of = |t: f64| (((t - t0) / (t1 - t0)) * W as f64).clamp(0., (W - 1) as f64) as usize;
    let y_of = |db: f64| {
        let k = ((db - DB_LO) / (DB_HI - DB_LO)).clamp(0., 1.);
        BOTTOM - (k * (BOTTOM - TOP) as f64) as usize
    };
    let mut c = Canvas::new();
    c.text(8, 8, spec["title"].as_str().unwrap_or("Join"), 2, TEXT, W - 8);
    // dB grid every 10 dB.
    for db in (-60..=0).step_by(10) {
        let y = y_of(f64::from(db));
        for x in (0..W).step_by(4) {
            c.set(x, y, GRID);
        }
        c.text(W - 34, y.saturating_sub(8), &format!("{db}"), 1, DIM, W);
    }
    // Ticks every 0.1 s.
    let mut t = (t0 * 10.).ceil() / 10.;
    while t <= t1 {
        let x = x_of(t);
        for y in BOTTOM..BOTTOM + 4 {
            c.set(x, y, DIM);
        }
        t += 0.1;
    }
    for (key, colour) in [("quietDb", DIM), ("speechDb", TEXT)] {
        if let Some(db) = spec[key].as_f64() {
            let y = y_of(db);
            for x in (0..W).step_by(8) {
                c.rect(x, y, x + 4, y + 1, colour);
            }
        }
    }
    // The levels: a bar per step, blue before the edge, green after.
    let levels = &spec["levels"];
    if let (Some(start), Some(step), Some(db)) = (levels["start"].as_f64(), levels["step"].as_f64(), levels["db"].as_array()) {
        for (i, v) in db.iter().enumerate() {
            let Some(v) = v.as_f64() else { continue };
            let (a, b) = (start + i as f64 * step, start + (i + 1) as f64 * step);
            if b <= t0 || a >= t1 {
                continue;
            }
            let colour = if (a + b) / 2. < at { OUT } else { IN };
            c.rect(x_of(a), y_of(v), x_of(b).max(x_of(a) + 1), BOTTOM, colour);
        }
    }
    // Breaths the join touches (w247: a breath-cut verdict said nothing of
    // where the breath was): an amber band over the levels, named.
    for b in spec["breaths"].as_array().into_iter().flatten() {
        let (Some(a), Some(e)) = (b["start"].as_f64(), b["end"].as_f64()) else { continue };
        if e <= t0 || a >= t1 {
            continue;
        }
        let (x0, x1) = (x_of(a), x_of(e).max(x_of(a) + 2));
        c.rect(x0, TOP, x1, TOP + 6, BREATH);
        c.text(x0, TOP + 9, "BREATH", 1, BREATH, x1.max(x0 + 40));
    }
    // The edge.
    let xe = x_of(at);
    c.rect(xe.saturating_sub(1), TOP - 6, xe + 2, BOTTOM + 30, EDGE);
    c.text(xe + 5, TOP - 6, "CUT", 1, EDGE, W);
    // The words on their times (the cut's own in red, kept either side).
    for w in spec["words"].as_array().into_iter().flatten() {
        let (Some(a), Some(b)) = (w["start"].as_f64(), w["end"].as_f64()) else { continue };
        if b <= t0 || a >= t1 {
            continue;
        }
        let colour = if w["cut"] == true { WORD_CUT } else if (a + b) / 2. < at { WORD_OUT } else { WORD_IN };
        let (x0, x1) = (x_of(a), x_of(b).max(x_of(a) + 2));
        c.rect(x0, BOTTOM + 8, x1, BOTTOM + 26, colour);
        c.text(x0 + 2, BOTTOM + 12, w["text"].as_str().unwrap_or(""), 1, TEXT, x1.max(x0 + 60));
    }
    // What listening heard and what should play.
    let mut y = BOTTOM + 36;
    for line in spec["lines"].as_array().into_iter().flatten().filter_map(Value::as_str).take(4) {
        c.text(8, y, line, 1, TEXT, W - 8);
        y += 12;
    }
    encode(&c.px)
}

fn encode(rgb: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = vec![];
    {
        let mut e = png::Encoder::new(&mut out, W as u32, H as u32);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::Fast);
        let mut w = e.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(rgb).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// A 5×7 glyph, one row per byte (bit 4 is the leftmost column).
fn glyph(ch: char) -> [u8; 7] {
    match ch {
        'A' => [14, 17, 17, 31, 17, 17, 17],
        'B' => [30, 17, 17, 30, 17, 17, 30],
        'C' => [14, 17, 16, 16, 16, 17, 14],
        'D' => [30, 17, 17, 17, 17, 17, 30],
        'E' => [31, 16, 16, 30, 16, 16, 31],
        'F' => [31, 16, 16, 30, 16, 16, 16],
        'G' => [14, 17, 16, 23, 17, 17, 15],
        'H' => [17, 17, 17, 31, 17, 17, 17],
        'I' => [14, 4, 4, 4, 4, 4, 14],
        'J' => [7, 2, 2, 2, 2, 18, 12],
        'K' => [17, 18, 20, 24, 20, 18, 17],
        'L' => [16, 16, 16, 16, 16, 16, 31],
        'M' => [17, 27, 21, 21, 17, 17, 17],
        'N' => [17, 17, 25, 21, 19, 17, 17],
        'O' => [14, 17, 17, 17, 17, 17, 14],
        'P' => [30, 17, 17, 30, 16, 16, 16],
        'Q' => [14, 17, 17, 17, 21, 18, 13],
        'R' => [30, 17, 17, 30, 20, 18, 17],
        'S' => [15, 16, 16, 14, 1, 1, 30],
        'T' => [31, 4, 4, 4, 4, 4, 4],
        'U' => [17, 17, 17, 17, 17, 17, 14],
        'V' => [17, 17, 17, 17, 17, 10, 4],
        'W' => [17, 17, 17, 21, 21, 21, 10],
        'X' => [17, 17, 10, 4, 10, 17, 17],
        'Y' => [17, 17, 10, 4, 4, 4, 4],
        'Z' => [31, 1, 2, 4, 8, 16, 31],
        '0' => [14, 17, 19, 21, 25, 17, 14],
        '1' => [4, 12, 4, 4, 4, 4, 14],
        '2' => [14, 17, 1, 2, 4, 8, 31],
        '3' => [31, 2, 4, 2, 1, 17, 14],
        '4' => [2, 6, 10, 18, 31, 2, 2],
        '5' => [31, 16, 30, 1, 1, 17, 14],
        '6' => [6, 8, 16, 30, 17, 17, 14],
        '7' => [31, 1, 2, 4, 8, 8, 8],
        '8' => [14, 17, 17, 14, 17, 17, 14],
        '9' => [14, 17, 17, 15, 1, 2, 12],
        '.' => [0, 0, 0, 0, 0, 12, 12],
        ',' => [0, 0, 0, 0, 12, 4, 8],
        ':' => [0, 12, 12, 0, 12, 12, 0],
        ';' => [0, 12, 12, 0, 12, 4, 8],
        '\'' | '’' => [4, 4, 8, 0, 0, 0, 0],
        '"' | '“' | '”' => [10, 10, 0, 0, 0, 0, 0],
        '-' | '–' | '—' => [0, 0, 0, 31, 0, 0, 0],
        '+' => [0, 4, 4, 31, 4, 4, 0],
        '?' => [14, 17, 1, 2, 4, 0, 4],
        '!' => [4, 4, 4, 4, 4, 0, 4],
        '(' => [2, 4, 8, 8, 8, 4, 2],
        ')' => [8, 4, 2, 2, 2, 4, 8],
        '[' => [14, 8, 8, 8, 8, 8, 14],
        ']' => [14, 2, 2, 2, 2, 2, 14],
        '/' => [1, 1, 2, 4, 8, 16, 16],
        '%' => [24, 25, 2, 4, 8, 19, 3],
        '<' => [2, 4, 8, 16, 8, 4, 2],
        '>' => [8, 4, 2, 1, 2, 4, 8],
        '=' => [0, 0, 31, 0, 31, 0, 0],
        '|' => [4, 4, 4, 4, 4, 4, 4],
        '_' => [0, 0, 0, 0, 0, 0, 31],
        ' ' => [0; 7],
        _ => [31, 17, 17, 17, 17, 17, 31],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The card is a PNG of the fixed size; the edge, levels and words land
    /// where their times put them.
    #[test]
    fn a_join_card_draws_levels_edge_and_words() {
        let db: Vec<f64> = (0..200).map(|i| if (60..140).contains(&i) { -60. } else { -18. }).collect();
        let png = render(&json!({
            "window": [9., 11.], "at": 10., "title": "Join at 10.00 s: clipped:I",
            "levels": {"start": 9., "step": 0.01, "db": db}, "quietDb": -45, "speechDb": -20,
            "words": [{"text": "world.", "start": 9.4, "end": 9.6}, {"text": "Blood", "start": 9.62, "end": 9.8, "cut": true}, {"text": "I", "start": 10.4, "end": 10.48}],
            "breaths": [{"start": 10.05, "end": 10.3}],
            "lines": ["Heard: world I never", "Should play: world. I never"]
        }))
        .unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let decoder = png::Decoder::new(std::io::Cursor::new(png));
        let mut reader = decoder.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (W as u32, H as u32));
        let at = |x: usize, y: usize| [buf[(y * W + x) * 3], buf[(y * W + x) * 3 + 1], buf[(y * W + x) * 3 + 2]];
        // The edge at the middle, red; loud blue before it, green after it.
        assert_eq!(at(W / 2, 100), EDGE);
        assert_eq!(at(50, BOTTOM - 5), OUT);
        assert_eq!(at(W - 50, BOTTOM - 5), IN);
        // Quiet between 9.6 and 10.4 s: no bar high up there.
        assert_ne!(at(W / 2 - 60, TOP + 10), OUT);
        // The breath's span over the levels, amber.
        assert_eq!(at(W / 2 + 80, TOP + 2), BREATH);
        assert!(render(&json!({"window": [1, 1], "at": 1})).is_err());
    }
}
