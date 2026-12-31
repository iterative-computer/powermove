//! What the renderer says (`docs/engine/whole-video.md`): numbers and codes on
//! a line. It may be anyone by now, so everything else is dropped, and
//! nothing it says does more than move a number or name a reason.

use std::io::Read;
use std::sync::Mutex;

/// How far it says it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Told {
    frames: u32,
    /// Of 1000.
    pub drawn: u32,
    pub checking: bool,
    pub stopped: Option<Stopped>,
}

/// Why it stopped, and where.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stopped {
    pub code: u8,
    pub frame: Option<u32>,
    /// The composition, the layer and the asset, by the 16 digits that are
    /// told of an id.
    pub places: [Option<u64>; 3],
}

/// The longest line it has a use for.
const LINE: usize = 160;
/// The most frames a video has.
const FRAMES: u32 = 1_000_000_000;

impl Told {
    fn line(&mut self, line: &str) {
        let number = |word: &str| {
            let plain = !word.is_empty() && word.len() <= 10 && word.bytes().all(|b| b.is_ascii_digit());
            plain.then(|| word.parse::<u32>().ok()).flatten().filter(|&n| n <= FRAMES)
        };
        let far = |n: u32, of: u32| (u64::from(n.min(of)) * 1000 / u64::from(of.max(1))) as u32;
        let words: Vec<&str> = line.split(' ').take(8).collect();
        match words.as_slice() {
            ["frames", n] if self.frames == 0 => self.frames = number(n).unwrap_or(0),
            ["drawn", n] => self.drawn = self.drawn.max(number(n).map_or(0, |n| far(n, self.frames))),
            ["checked", n] if number(n).is_some() => self.checking = true,
            ["stopped", code, frame, composition, layer, asset] if self.stopped.is_none() => {
                let stopped = |code| Stopped {
                    code,
                    frame: number(frame),
                    places: [composition, layer, asset].map(|id| place(id)),
                };
                self.stopped = code.parse().ok().map(stopped);
            }
            _ => {}
        }
    }
}

/// An id's 16 digits, as a number: whatever else is written there is none.
fn place(id: &str) -> Option<u64> {
    let digits = id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    digits.then(|| u64::from_str_radix(id, 16).ok()).flatten()
}

/// Reads until nobody writes any more. A line that is too long is dropped
/// whole.
pub fn listen(mut from: impl Read, told: &Mutex<Told>) {
    let (mut buffer, mut line, mut long) = ([0; 4096], Vec::new(), false);
    while let Ok(n @ 1..) = from.read(&mut buffer) {
        for &byte in &buffer[..n] {
            match byte {
                b'\n' => {
                    if let (false, Ok(line)) = (long, std::str::from_utf8(&line)) {
                        told.lock().expect("no thread panics with it").line(line);
                    }
                    line.clear();
                    long = false;
                }
                _ if line.len() == LINE => long = true,
                _ => line.push(byte),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(text: &[u8]) -> Told {
        let told = Mutex::new(Told::default());
        listen(text, &told);
        told.into_inner().unwrap()
    }

    #[test]
    fn its_numbers_are_heard() {
        let heard = told(b"frames 200\ndrawn 50\ndrawn 100\n");
        assert_eq!(heard, Told { frames: 200, drawn: 500, ..Told::default() });
        let at = Stopped { code: 22, frame: Some(19), places: [Some(0x0123_4567_89ab_cdef), None, None] };
        let heard = told(b"frames 200\ndrawn 200\nchecked 3\nstopped 22 19 0123456789abcdef - -\nstopped 1 - - - -\n");
        assert_eq!(heard, Told { frames: 200, drawn: 1000, checking: true, stopped: Some(at) });
    }

    #[test]
    fn everything_else_is_dropped() {
        let mut text = b"hello\nframes -1\nframes 1e9\nframes 99999999999\ndrawn\ndrawn 5 5\nstopped 300 - - - -\n".to_vec();
        text.extend(b"stopped 5\nframes +7\nchecked x\n\xff\xfe\nframes 5\0\n\n\n");
        text.extend(vec![b'9'; 1 << 20]);
        text.extend(b"\nframes ");
        text.extend(vec![b'1'; 500]);
        assert_eq!(told(&text), Told::default());
        // A place is 16 digits or nothing.
        for id in ["My secret title", "AAAAAAAABBBBBBBB", "+123456789abcdef", "0123456789abcdef0", "0123456789abcde\u{e9}"] {
            let heard = told(format!("stopped 20 - {id} {id} {id}\n").as_bytes()).stopped;
            assert!(heard.is_none_or(|s| s.places == [None; 3]), "{id}");
        }
        // It never goes back, never past the end, and counts its frames once.
        let heard = told(b"frames 10\nframes 1000\ndrawn 4000000\ndrawn 1\n");
        assert_eq!(heard, Told { frames: 10, drawn: 1000, ..Told::default() });
    }
}
