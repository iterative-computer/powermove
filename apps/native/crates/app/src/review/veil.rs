//! Keeps a client's words out of what agents see of the app's windows. What
//! shows them has [`veil`] in it, and a capture taken for an agent covers
//! those places ([`cover`]): only a held run ([`super::fix`]) is given a note,
//! and only the one it is about.
use gpui::{App, Bounds, Global, IntoElement, Pixels, Styled as _, Window, canvas};

/// The places found so far, while they are asked for.
struct Found(Vec<Bounds<Pixels>>);
impl Global for Found {}

/// A child of whatever shows a client's words, drawing or picture: it covers
/// all of it.
pub fn veil() -> impl IntoElement {
    let tell = |bounds, (), window: &mut Window, cx: &mut App| {
        if cx.has_global::<Found>() {
            let seen = window.content_mask().bounds;
            cx.global_mut::<Found>().0.push(Bounds::intersect(&bounds, &seen));
        }
    };
    canvas(|_, _, _| {}, tell).absolute().inset_0()
}
/// Where client words are in `window` now: it is drawn once more for it, and
/// that frame shown to nobody.
fn places(window: &mut Window, cx: &mut App) -> Vec<Bounds<Pixels>> {
    cx.set_global(Found(vec![]));
    window.refresh();
    window.draw(cx).clear(cx);
    window.refresh();
    cx.remove_global::<Found>().0
}
/// Covers them in `rgba`, a picture `width` pixels wide of all of `window`, or
/// of it with a title bar of its own above. True when there was one.
pub fn cover(rgba: &mut [u8], width: u32, window: &mut Window, cx: &mut App) -> bool {
    let places = places(window, cx);
    let size = window.viewport_size();
    let height = rgba.len() as u32 / 4 / width.max(1);
    let scale = width as f32 / f32::from(size.width).max(1.);
    let above = (height as f32 - f32::from(size.height) * scale).max(0.);
    // A glass edge draws a little past its bounds.
    let past = 6. * scale;
    for place in &places {
        let across = |at: Pixels, by: f32| ((f32::from(at) * scale + by).max(0.) as u32).min(width);
        let down = |at: Pixels, by: f32| ((f32::from(at) * scale + above + by).max(0.) as u32).min(height);
        let (left, right) = (across(place.left(), -past), across(place.right(), past));
        for y in down(place.top(), -past)..down(place.bottom(), past) {
            let row = (y * width) as usize;
            for pixel in rgba[(row + left as usize) * 4..(row + right as usize) * 4].chunks_exact_mut(4) {
                pixel.copy_from_slice(&[128, 128, 128, 255]);
            }
        }
    }
    !places.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{AppContext as _, Context, ParentElement as _, Render, TestAppContext, div, px, size};

    struct Shows(bool);
    impl Render for Shows {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let note = div().absolute().left(px(40.)).top(px(20.)).w(px(30.)).h(px(10.)).child(veil());
            div().size_full().relative().children(self.0.then_some(note))
        }
    }
    #[test]
    fn a_clients_words_are_covered_where_they_are() {
        let mut cx = TestAppContext::single();
        let window = cx.open_window(size(px(100.), px(50.)), |_, _| Shows(true));
        let covered = |above: usize, cx: &mut TestAppContext| {
            let mut picture = vec![0; 200 * (100 + above) * 4];
            // Not through the view: it is drawn meanwhile.
            let any = cx.update_window(window.into(), |_, window, cx| cover(&mut picture, 200, window, cx)).unwrap();
            (any, picture)
        };
        let grey = |picture: &[u8], x: usize, y: usize| picture[(y * 200 + x) * 4] == 128;
        let (any, picture) = covered(0, &mut cx);
        assert!(any && grey(&picture, 80, 40) && grey(&picture, 139, 59) && !grey(&picture, 60, 40) && !grey(&picture, 80, 20));
        let (_, picture) = covered(20, &mut cx);
        assert!(grey(&picture, 139, 79) && !grey(&picture, 80, 40), "below the title bar");
        window.update(&mut cx, |shows, _, _| shows.0 = false).unwrap();
        let (any, picture) = covered(0, &mut cx);
        assert!(!any && picture.iter().all(|byte| *byte == 0));
    }
}
