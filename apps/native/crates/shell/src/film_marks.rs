//! Where everything lies on the bar that plays a comparison's film, in points:
//! the film from end to end with the stretches that changed lying in it as
//! clips do. What stands close together is one to the pointer.
use crate::native::version_rows::Mark;

/// The film's lane, and the row it is pressed in.
pub(crate) const LANE: f64 = 14.;
pub(crate) const HIGH: f64 = 22.;
/// From the lane's edge to what lies in it, which is as round as that leaves.
pub(crate) const IN: f64 = 2.;
pub(crate) const CLIP: f64 = 3.;
/// From the picture to that row.
pub(crate) const UNDER: f64 = 4.;
/// How much room the row takes between the picture and what turns it.
pub(crate) const ROOM: f64 = UNDER + HIGH;
/// What plays it, in line with what turns it, and from the panel's edge.
pub(crate) const BUTTON: f64 = 28.;
/// Marks closer than this are one, and the pointer is on one from as far.
pub(crate) const CLOSE: f64 = 9.;
/// The shortest change is a dot.
pub(crate) const DOT: f64 = LANE - 2. * IN;
pub(crate) const HEAD: f64 = 2.5;

/// Marks that stand at one place of the bar, where the first of them is, by
/// their numbers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Spot {
    pub x: f64,
    pub marks: Vec<usize>,
}
/// Where `marks` stand on a bar `w` long.
pub(crate) fn spots(marks: &[Mark], length: f64, w: f64) -> Vec<Spot> {
    let mut all: Vec<(f64, usize)> = marks.iter().enumerate().map(|(n, mark)| (share(mark.at, length) * w, n)).collect();
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<Spot> = vec![];
    for (x, n) in all {
        match out.last_mut().filter(|spot| x - spot.x < CLOSE) {
            Some(spot) => spot.marks.push(n),
            None => out.push(Spot { x, marks: vec![n] }),
        }
    }
    out
}
pub(crate) fn share(at: f64, length: f64) -> f64 {
    if length > 0. { (at / length).clamp(0., 1.) } else { 0. }
}
/// The one the pointer is on, `x` from the row's edge.
pub(crate) fn spot_at(spots: &[Spot], x: f64) -> Option<usize> {
    let far = |spot: &Spot| (spot.x + IN - x).abs();
    let near = spots.iter().enumerate().min_by(|a, b| far(a.1).total_cmp(&far(b.1)));
    near.filter(|(_, spot)| far(spot) <= CLOSE).map(|(n, _)| n)
}
impl Spot {
    /// The mark a press on it picks: the next of them where one is.
    pub fn next(&self, lit: Option<usize>) -> usize {
        let at = lit.and_then(|lit| self.marks.iter().position(|mark| *mark == lit));
        self.marks[at.map_or(0, |at| (at + 1) % self.marks.len())]
    }
    /// All that is there, a line each.
    pub fn says(&self, marks: &[Mark]) -> String {
        const MOST: usize = 5;
        let mut lines: Vec<_> = self.marks.iter().take(MOST).map(|mark| marks[*mark].name.clone()).collect();
        if self.marks.len() > MOST {
            lines.push(format!("and {} more", self.marks.len() - MOST));
        }
        lines.join("\n")
    }
}
/// `1:07`, and with hours `1:02:07`.
pub(crate) fn time(at: f64) -> String {
    let all = at.max(0.) as u64;
    let (hours, minutes, seconds) = (all / 3600, all / 60 % 60, all % 60);
    if hours > 0 { format!("{hours}:{minutes:02}:{seconds:02}") } else { format!("{minutes}:{seconds:02}") }
}
/// Where a change from `from` to `to` lies on a lane `long`: all of it to be
/// seen, however short it is.
pub(crate) fn clip([from, to]: [f64; 2], long: f64) -> [f64; 2] {
    let wide = (to - from).max(DOT).min(long);
    let from = ((from + to - wide) / 2.).clamp(0., long - wide);
    [from, from + wide]
}
/// A step of who has no pointer, from `at`.
pub(crate) fn nudged(at: f64, length: f64, by: f64) -> f64 {
    (at + by * (length / 50.).max(1.)).clamp(0., length)
}

/// Which mark was picked, which is now, and how far on that is.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Picked {
    pub was: Option<usize>,
    pub now: Option<usize>,
    pub grown: f64,
}
impl Picked {
    /// How much the `n`th mark is the picked one.
    fn is(&self, n: usize) -> f64 {
        if self.now == Some(n) { self.grown } else if self.was == Some(n) { 1. - self.grown } else { 0. }
    }
    /// How much any is.
    fn any(&self) -> f64 {
        match (self.was, self.now) {
            (Some(_), Some(_)) => 1.,
            (None, Some(_)) => self.grown,
            (Some(_), None) => 1. - self.grown,
            (None, None) => 0.,
        }
    }
    /// How much of the `n`th is there: the others step back from it.
    pub fn there(&self, n: usize) -> f64 {
        1. - 0.6 * self.any() * (1. - self.is(n))
    }
    /// The longest lie under the others, and the picked one over all.
    pub fn order(&self, clips: &[[f64; 2]]) -> Vec<usize> {
        let mut order: Vec<usize> = (0..clips.len()).collect();
        let long_of = |n: &usize| (clips[*n][1] - clips[*n][0]).round();
        order.sort_by(|a, b| self.is(*a).total_cmp(&self.is(*b)).then(long_of(b).total_cmp(&long_of(a))).then(clips[*a][0].total_cmp(&clips[*b][0])));
        order
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(at: f64) -> Mark {
        Mark { at, runs: [at, at + 1.], name: format!("Title {at}"), fill: 0 }
    }
    #[test]
    fn marks_at_one_place_are_one_that_names_them_all() {
        let marks = [mark(5.), mark(0.), mark(5.1), mark(10.)];
        let all = spots(&marks, 10., 200.);
        assert_eq!(all.iter().map(|spot| spot.marks.clone()).collect::<Vec<_>>(), [vec![1], vec![0, 2], vec![3]]);
        assert_eq!((all[0].x, all[1].x, all[2].x), (0., 100., 200.));
        assert_eq!(all[1].says(&marks), "Title 5\nTitle 5.1");
        // Pressed again it goes on to the next that is there.
        assert_eq!((all[1].next(None), all[1].next(Some(0)), all[1].next(Some(2)), all[1].next(Some(3))), (0, 2, 0, 0));
    }
    #[test]
    fn a_change_lies_where_it_is_and_the_shortest_is_a_dot() {
        assert_eq!([[50., 90.], [50., 50.], [0., 1.], [199., 200.], [0., 200.]].map(|runs| clip(runs, 200.)), [[50., 90.], [45., 55.], [0., 10.], [190., 200.], [0., 200.]]);
    }
    #[test]
    fn a_row_of_many_stays_a_row() {
        let marks: Vec<_> = (0..128).map(|n| mark(f64::from(n))).collect();
        let all = spots(&marks, 128., 256.);
        assert_eq!(all.len(), 26);
        assert!(all.windows(2).all(|two| two[1].x - two[0].x >= CLOSE));
        let one = spots(&marks, 100_000., 200.);
        assert_eq!(one[0].says(&marks).lines().last(), Some("and 123 more"));
        assert!(spots(&marks[..1], 0., 200.)[0].x == 0., "a film of no length");
    }
    #[test]
    fn a_time_reads_as_a_clock_does() {
        assert_eq!([0., 7.9, 67., 3727.].map(time), ["0:00", "0:07", "1:07", "1:02:07"]);
    }
    #[test]
    fn the_longest_lies_under_and_the_picked_one_over_all() {
        let clips = [[0., 100.], [20., 30.], [40., 90.]];
        let none = Picked { was: None, now: None, grown: 1. };
        assert_eq!((none.order(&clips), none.there(0)), (vec![0, 2, 1], 1.));
        let first = Picked { now: Some(0), ..none };
        assert_eq!((first.order(&clips), first.there(0), first.there(1)), (vec![2, 1, 0], 1., 0.4));
        // Halfway from one to the other both are half there.
        let turns = Picked { was: Some(1), now: Some(0), grown: 0.5 };
        assert_eq!([0, 1, 2].map(|n| turns.there(n)), [0.7, 0.7, 0.4]);
    }
}
