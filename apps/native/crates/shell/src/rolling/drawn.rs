//! The words as we draw them: what both lines begin and end with stays (the
//! end glides to its place), and each letter between rises out of the way of
//! the next.
use super::TAKES;
use gpui::{prelude::*, *};
use std::time::Instant;

/// How far a letter rises, as a share of its size, and how much of the time
/// the last one waits for the first.
const RISE: f32 = 0.6;
const WAITS: f32 = 0.35;

/// One line of words that rolls over into the next one.
#[derive(Clone, Default)]
pub(crate) struct Rolling {
    text: SharedString,
    was: Option<(SharedString, Instant)>,
}

/// How much of both lines is the same from the start, and from the end.
fn shared(one: &str, other: &str) -> (usize, usize) {
    let start: usize = one.chars().zip(other.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
    let end = one[start..].chars().rev().zip(other[start..].chars().rev());
    (start, end.take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum())
}
fn eased(at: f32) -> f32 {
    1. - (1. - at.clamp(0., 1.)).powi(3)
}

impl Rolling {
    /// Says `text` from now on, at once or rolling over to it.
    pub(crate) fn say(&mut self, text: &str, rolls: bool) {
        if self.text != text {
            let was = std::mem::replace(&mut self.text, text.to_owned().into());
            self.was = (rolls && !was.is_empty()).then(|| (was, Instant::now()));
        }
    }
    /// The words at `size` in `ink`; asks for frames while they change.
    pub(crate) fn element(&self, size: f32, ink: u32) -> AnyElement {
        let line = div().flex_none().whitespace_nowrap().text_size(px(size)).text_color(rgb(ink));
        let gone = self.was.clone().map(|(was, since)| (was, since.elapsed().as_secs_f32() / TAKES as f32));
        let Some((was, at)) = gone.filter(|(_, at)| *at < 1.) else {
            return line.child(self.text.clone()).into_any_element();
        };
        let text = self.text.clone();
        let rolls = canvas(
            |_, window, _| window.request_animation_frame(),
            move |bounds, _, window, cx| {
                let style = window.text_style();
                let high = bounds.size.height;
                let put = |text: &str, x: Pixels, y: f32, there: f32, window: &mut Window, cx: &mut App| {
                    let mut run = style.to_run(text.len());
                    run.color = rgb_to_hsla(crate::kit::ink(ink, there));
                    let line = window.text_system().shape_line(text.to_owned().into(), px(size), &[run]);
                    let wide = line.width;
                    let _ = line.paint(bounds.origin + point(x, px(y * size)), high, TextAlign::Left, None, window, cx);
                    wide
                };
                let (start, end) = shared(&was, &text);
                let from = put(&text[..start], px(0.), 0., 1., window, cx);
                let mut ends = [from; 2];
                for (n, line) in [&was, &text].into_iter().enumerate() {
                    let middle = &line[start..line.len() - end];
                    let last = middle.chars().count().saturating_sub(1).max(1) as f32;
                    for (i, letter) in middle.char_indices().map(|(at, c)| &middle[at..at + c.len_utf8()]).enumerate() {
                        let at = eased((at - WAITS * i as f32 / last) / (1. - WAITS));
                        let (y, there) = if n == 0 { (-RISE * at, 1. - at) } else { (RISE * (1. - at), at) };
                        ends[n] += put(letter, ends[n], y, there, window, cx);
                    }
                }
                let x = ends[0] + (ends[1] - ends[0]) * eased(at);
                put(&text[text.len() - end..], x, 0., 1., window, cx);
            },
        );
        line.relative()
            .child(div().invisible().child(self.text.clone()))
            .child(rolls.absolute().inset_0())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[::core::prelude::v1::test]
    fn what_stays_is_found_from_both_ends_and_never_twice() {
        assert_eq!(shared("Working · 34s", "Working · 35s"), (12, 1));
        assert_eq!(shared("aa", "aaa"), (2, 0));
        assert_eq!(shared("né", "nè"), (1, 0));
        assert_eq!(shared("", "x"), (0, 0));
    }
}
