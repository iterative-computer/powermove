//! Colour reads of a frame, as a colourist's scopes read it: luma levels
//! (a waveform's), the white balance of what should be neutral, black and
//! white levels, saturation and where the colour sits on a vectorscope.
//! Levels are percent of full scale (0 black, 100 white) of the frame as it
//! is drawn: the engine's own render, or a file's decoded frame.
use base64::Engine as _;
use serde_json::{Value, json};

/// Straight RGBA8 from a PNG (any bit depth or colour type the engine writes).
pub fn decode_png(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::ALPHA | png::Transformations::STRIP_16 | png::Transformations::EXPAND);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut pixels = vec![0; reader.output_buffer_size().ok_or("frame too large")?];
    let info = reader.next_frame(&mut pixels).map_err(|e| e.to_string())?;
    pixels.truncate(info.buffer_size());
    let (w, h) = (info.width, info.height);
    let rgba = match info.color_type {
        png::ColorType::Rgba => pixels,
        png::ColorType::GrayscaleAlpha => pixels.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Rgb => pixels.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::Grayscale => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return Err("indexed PNG".into()),
    };
    Ok((rgba, w, h))
}
/// A base64 PNG (an engine image) measured.
pub fn measure_base64(data: &str, region: Option<[f64; 4]>) -> Result<Value, String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
    let (rgba, w, h) = decode_png(&bytes)?;
    Ok(measure(&rgba, w, h, region))
}

fn r1(v: f64) -> f64 {
    (v * 10.).round() / 10.
}
fn r3(v: f64) -> f64 {
    (v * 1000.).round() / 1000.
}
fn quantile(sorted: &[f32], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.;
    }
    f64::from(sorted[((sorted.len() - 1) as f64 * q).round() as usize])
}

/// The measurements of an RGBA8 frame, over `region` ([x0, y0, x1, y1]
/// fractions of the frame; the whole frame when none). Transparent pixels
/// (alpha under 50%) are left out.
pub fn measure(rgba: &[u8], width: u32, height: u32, region: Option<[f64; 4]>) -> Value {
    let (w, h) = (width as usize, height as usize);
    let [x0, y0, x1, y1] = region.unwrap_or([0., 0., 1., 1.]);
    let span = |a: f64, b: f64, n: usize| -> (usize, usize) {
        let (a, b) = (a.clamp(0., 1.).min(b.clamp(0., 1.)), a.clamp(0., 1.).max(b.clamp(0., 1.)));
        let lo = (a * n as f64).floor() as usize;
        let hi = ((b * n as f64).ceil() as usize).clamp(lo + 1, n.max(1));
        (lo.min(n.saturating_sub(1)), hi)
    };
    let (cx0, cx1) = span(x0, x1, w);
    let (cy0, cy1) = span(y0, y1, h);
    // Columns of the waveform: ten across the region.
    const COLUMNS: usize = 10;
    let mut columns: Vec<Vec<f32>> = vec![vec![]; COLUMNS];
    let mut luma: Vec<f32> = Vec::with_capacity((cx1 - cx0) * (cy1 - cy0));
    let mut chroma: Vec<f32> = Vec::with_capacity(luma.capacity());
    let mut sum = [0f64; 3];
    let (mut neutral, mut neutral_sum) = (0usize, [0f64; 3]);
    let (mut crushed, mut clipped) = (0usize, 0usize);
    let (mut cb_sum, mut cr_sum) = (0f64, 0f64);
    let mut hues = [0f64; 6];
    let mut sat_sum = 0f64;
    let mut sats: Vec<f32> = Vec::with_capacity(luma.capacity());
    for y in cy0..cy1 {
        for x in cx0..cx1 {
            let at = (y * w + x) * 4;
            let Some(px) = rgba.get(at..at + 4) else { continue };
            if px[3] < 128 {
                continue;
            }
            let (r, g, b) = (f64::from(px[0]) / 255., f64::from(px[1]) / 255., f64::from(px[2]) / 255.);
            // Rec.709 luma and colour difference of the encoded values, as
            // a waveform and vectorscope read them.
            let yy = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let cb = (b - yy) / 1.8556;
            let cr = (r - yy) / 1.5748;
            let c = (cb * cb + cr * cr).sqrt();
            luma.push(yy as f32);
            chroma.push(c as f32);
            columns[((x - cx0) * COLUMNS / (cx1 - cx0).max(1)).min(COLUMNS - 1)].push(yy as f32);
            sum[0] += r;
            sum[1] += g;
            sum[2] += b;
            cb_sum += cb;
            cr_sum += cr;
            let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
            let s = if mx > 1e-6 { (mx - mn) / mx } else { 0. };
            sat_sum += s;
            sats.push(s as f32);
            if mx <= 2. / 255. {
                crushed += 1;
            }
            if px[0] >= 254 || px[1] >= 254 || px[2] >= 254 {
                clipped += 1;
            }
            // What should be neutral: low colour, neither black nor white.
            if s < 0.25 && (0.15..=0.9).contains(&yy) {
                neutral += 1;
                neutral_sum[0] += r;
                neutral_sum[1] += g;
                neutral_sum[2] += b;
            }
            if c > 0.02 {
                // Hue on the vectorscope: red 0°, yellow 60°, green 120°,
                // cyan 180°, blue 240°, magenta 300° (HSV hue of the pixel).
                let hue = if mx - mn < 1e-9 {
                    0.
                } else if mx == r {
                    60. * (((g - b) / (mx - mn)).rem_euclid(6.))
                } else if mx == g {
                    60. * ((b - r) / (mx - mn) + 2.)
                } else {
                    60. * ((r - g) / (mx - mn) + 4.)
                };
                hues[((hue + 30.).rem_euclid(360.) / 60.) as usize % 6] += c;
            }
        }
    }
    let n = luma.len();
    if n == 0 {
        return json!({"pixels":0,"note":"The region holds no opaque pixels."});
    }
    let nf = n as f64;
    let mut sorted = luma.clone();
    sorted.sort_by(f32::total_cmp);
    let pct = |q: f64| r1(quantile(&sorted, q) * 100.);
    let mut chroma_sorted = chroma.clone();
    chroma_sorted.sort_by(f32::total_cmp);
    sats.sort_by(f32::total_cmp);
    let mean = [sum[0] / nf, sum[1] / nf, sum[2] / nf];
    // White balance from what reads neutral; grey world when too little does.
    let (basis, wb) = if neutral as f64 >= nf * 0.05 {
        ("neutral", [neutral_sum[0] / neutral as f64, neutral_sum[1] / neutral as f64, neutral_sum[2] / neutral as f64])
    } else {
        ("whole frame", mean)
    };
    let g = wb[1].max(1e-6);
    let (rg, bg) = (wb[0] / g, wb[2] / g);
    // The cast: warm/cool along red–blue, green/magenta along the tint axis.
    let warmth = (rg / bg.max(1e-6)).ln();
    let tint = (g / ((wb[0] * wb[2]).sqrt().max(1e-6))).ln();
    let mut cast = vec![];
    if warmth > 0.04 {
        cast.push("warm");
    } else if warmth < -0.04 {
        cast.push("cool");
    }
    if tint > 0.03 {
        cast.push("green");
    } else if tint < -0.03 {
        cast.push("magenta");
    }
    let cast = if cast.is_empty() { "neutral".to_owned() } else { cast.join(" and ") };
    let (mcb, mcr) = (cb_sum / nf, cr_sum / nf);
    let hue_total: f64 = hues.iter().sum::<f64>().max(1e-9);
    let share = |i: usize| r3(hues[i] / hue_total);
    let waveform: Vec<Value> = columns
        .iter()
        .map(|c| {
            let mut c = c.clone();
            c.sort_by(f32::total_cmp);
            json!([r1(quantile(&c, 0.05) * 100.), r1(quantile(&c, 0.5) * 100.), r1(quantile(&c, 0.95) * 100.)])
        })
        .collect();
    json!({
        "pixels": n,
        "luma": {"mean": r1(sorted.iter().map(|v| f64::from(*v)).sum::<f64>() / nf * 100.),
            "p1": pct(0.01), "p5": pct(0.05), "p25": pct(0.25), "p50": pct(0.5), "p75": pct(0.75), "p95": pct(0.95), "p99": pct(0.99)},
        "rgb": {"r": r1(mean[0] * 100.), "g": r1(mean[1] * 100.), "b": r1(mean[2] * 100.)},
        "whiteBalance": {"rOverG": r3(rg), "bOverG": r3(bg), "cast": cast, "warmth": r3(warmth), "tint": r3(tint),
            "basis": basis, "neutralShare": r3(neutral as f64 / nf)},
        "levels": {"black": pct(0.005), "white": pct(0.995), "crushed": r3(crushed as f64 / nf), "clipped": r3(clipped as f64 / nf)},
        "saturation": {"mean": r1(sat_sum / nf * 100.), "p95": r1(quantile(&sats, 0.95) * 100.)},
        "waveform": waveform,
        "vectorscope": {"meanCb": r3(mcb), "meanCr": r3(mcr), "castHueDeg": r1(mcr.atan2(mcb).to_degrees().rem_euclid(360.)),
            "castChroma": r3((mcb * mcb + mcr * mcr).sqrt()), "chromaP50": r3(quantile(&chroma_sorted, 0.5)), "chromaP95": r3(quantile(&chroma_sorted, 0.95)),
            "hues": {"red": share(0), "yellow": share(1), "green": share(2), "cyan": share(3), "blue": share(4), "magenta": share(5)}},
    })
}

/// What the numbers mean, once per result.
pub const NOTE: &str = "Levels are percent of full scale (0 black, 100 white) of the frame as drawn. luma: Rec.709 luma percentiles. whiteBalance: R/G and B/G of what reads neutral (low saturation, mid luma; the whole frame when under 5% does), 1.00 each when neutral; warmth = ln((R/G)/(B/G)) (+ warm, − cool), tint = ln(G/√(R·B)) (+ green, − magenta). levels: black = 0.5th and white = 99.5th luma percentile; crushed: share at or under 2/255 in every channel; clipped: share at 254/255 or over in any channel. saturation: HSV saturation, percent. waveform: ten columns left to right, each [p5, p50, p95] luma. vectorscope: mean Cb/Cr (a cast shows as a mean away from 0, at castHueDeg), chroma p50/p95 and each hue's share of the colour (red 0°, yellow 60°, green 120°, cyan 180°, blue 240°, magenta 300°).";

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut v = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let [r, g, b] = f(x, y);
                v.extend_from_slice(&[r, g, b, 255]);
            }
        }
        v
    }

    #[test]
    fn a_grey_ramp_reads_neutral_with_its_levels() {
        let px = frame(256, 16, |x, _| [x as u8, x as u8, x as u8]);
        let m = measure(&px, 256, 16, None);
        assert_eq!(m["whiteBalance"]["cast"], "neutral");
        assert!((m["whiteBalance"]["rOverG"].as_f64().unwrap() - 1.).abs() < 1e-3);
        assert!(m["levels"]["black"].as_f64().unwrap() < 1.);
        assert!(m["levels"]["white"].as_f64().unwrap() > 99.);
        assert!((m["luma"]["p50"].as_f64().unwrap() - 50.).abs() < 1.);
        // The waveform rises left to right.
        let wf = m["waveform"].as_array().unwrap();
        assert!(wf[0][1].as_f64().unwrap() < wf[9][1].as_f64().unwrap());
        assert_eq!(m["saturation"]["mean"], 0.);
    }

    #[test]
    fn a_warm_webcam_cast_reads_warm_and_by_how_much() {
        // Grey scaled by R 1.13, B 0.9: a tungsten-ish cast.
        let px = frame(64, 64, |x, y| {
            let v = 60. + ((x + y) % 120) as f64;
            [(v * 1.13).min(255.) as u8, v as u8, (v * 0.9) as u8]
        });
        let m = measure(&px, 64, 64, None);
        let wb = &m["whiteBalance"];
        assert_eq!(wb["cast"], "warm");
        assert!((wb["rOverG"].as_f64().unwrap() - 1.13).abs() < 0.02, "{wb}");
        assert!((wb["bOverG"].as_f64().unwrap() - 0.9).abs() < 0.02, "{wb}");
        // Its vectorscope mean sits toward red–yellow.
        let hue = m["vectorscope"]["castHueDeg"].as_f64().unwrap();
        assert!((90.0..180.).contains(&hue), "{hue}");
    }

    #[test]
    fn a_region_reads_only_its_pixels_and_clipping_counts() {
        // Left half black, right half pure white.
        let px = frame(100, 10, |x, _| if x < 50 { [0, 0, 0] } else { [255, 255, 255] });
        let all = measure(&px, 100, 10, None);
        assert!((all["levels"]["crushed"].as_f64().unwrap() - 0.5).abs() < 1e-3);
        assert!((all["levels"]["clipped"].as_f64().unwrap() - 0.5).abs() < 1e-3);
        let right = measure(&px, 100, 10, Some([0.5, 0., 1., 1.]));
        assert_eq!(right["levels"]["clipped"], 1.);
        assert_eq!(right["pixels"], 500);
        // A PNG round trip measures the same.
        let mut bytes = vec![];
        {
            let mut e = png::Encoder::new(&mut bytes, 100, 10);
            e.set_color(png::ColorType::Rgba);
            e.set_depth(png::BitDepth::Eight);
            e.write_header().unwrap().write_image_data(&px).unwrap();
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        assert_eq!(measure_base64(&b64, None).unwrap(), all);
    }

    #[test]
    fn a_green_tint_reads_green() {
        let px = frame(32, 32, |x, _| {
            let v = 80. + x as f64 * 3.;
            [v as u8, (v * 1.08) as u8, v as u8]
        });
        assert_eq!(measure(&px, 32, 32, None)["whiteBalance"]["cast"], "green");
    }
}
