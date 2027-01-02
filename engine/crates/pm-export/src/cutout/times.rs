//! Which times of a video a cutout of it covers.

/// Which of the `tail` times get an empty frame: those after the last picture,
/// `drawn`, and before the video's end, each after the one before. A second
/// sample at a picture's time, or an earlier one, fails the whole movie.
pub(crate) fn empties<T>(tail: [(T, f64); 2], drawn: f64, length: f64) -> impl Iterator<Item = T> {
    let mut after = drawn;
    tail.into_iter().filter_map(move |(at, seconds)| {
        let fits = seconds > after + 1e-3 && seconds < length - 1e-3;
        if fits {
            after = seconds;
        }
        fits.then_some(at)
    })
}

/// The seconds of `range` to cut out of a video of `length`. Its last picture,
/// one of `every` seconds that stops at `pictures`, shows from then on, so a
/// clip of what comes after is a clip of that one. None when nothing shows.
pub(crate) fn within(range: (f64, f64), pictures: f64, length: f64, every: f64) -> Option<(f64, f64)> {
    let last = (pictures - every / 2.0).max(0.0);
    let (from, to) = (range.0.clamp(0.0, last), range.1.min(length));
    (range.0 < range.1 && from < to).then_some((from, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_empty_frames_after_a_cutout_never_land_on_its_last_picture() {
        let times = |tail: [f64; 2], drawn, length| empties(tail.map(|t| (t, t)), drawn, length).collect::<Vec<_>>();
        // Cut out in the middle of a 10 s video at 10 fps.
        assert_eq!(times([5.0, 9.9], 4.9, 10.0), [5.0, 9.9]);
        // Almost up to its last frame: nothing fits after.
        assert!(times([10.0, 9.9], 9.9, 10.0).is_empty());
    }

    #[test]
    fn a_clip_of_what_comes_after_the_last_picture_is_a_clip_of_that_picture() {
        // Two seconds of picture at 10 fps, and five of sound.
        let within = |from, to| within((from, to), 2.0, 5.0, 0.1);
        assert_eq!(within(0.5, 1.5), Some((0.5, 1.5)));
        assert_eq!(within(-0.1, 9.0), Some((0.0, 5.0)));
        assert_eq!(within(3.0, 4.0), Some((1.95, 4.0)));
        assert_eq!(within(7.0, 8.0), Some((1.95, 5.0)));
        assert!(within(1.0, 1.0).is_none() && within(-2.0, -1.0).is_none());
    }
}
