//! Looks again, from closer up, where the model misses a piece of the subject
//! for a few pictures: an arm it saw before and sees after. Found that way, the
//! piece is taken from what the model sees in that very picture. Nothing is
//! carried over from another one, so nothing is there that the picture hasn't got.

use std::collections::VecDeque;
use std::path::Path;

use super::linux::{Finder, Frame, SIDE, Source, Time};
use super::{Mask, mask::INSIDE, webm};
use crate::Error;

/// Masks are compared in squares, so many across and down.
const GRID: usize = 128;
/// For how many pictures at most a piece may be missing.
const GAP: usize = 4;
/// The least of the picture, across and down, that a closer look takes in: the
/// model has to see what the piece belongs to.
const CLOSER: f64 = 0.6;

/// The part of a picture from `x`, `y`, `w` wide and `h` high, all of it 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Part {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Part {
    pub const ALL: Self = Self { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };
}

/// The squares of a picture that something takes: a row each, a bit a square.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Squares([u128; GRID]);

impl Squares {
    const NONE: Self = Self([0; GRID]);

    fn of(mask: &Mask) -> Self {
        let each = mask.w / GRID;
        let mut squares = Self::NONE;
        for (row, lines) in squares.0.iter_mut().zip(mask.data.chunks_exact(mask.w * each)) {
            let mut sums = [0u32; GRID];
            for line in lines.chunks_exact(mask.w) {
                for (sum, part) in sums.iter_mut().zip(line.chunks_exact(each)) {
                    *sum += part.iter().map(|&v| u32::from(v)).sum::<u32>();
                }
            }
            *row = bits(|x| sums[x] >= u32::from(INSIDE) * (each * each) as u32);
        }
        squares
    }

    /// Those that `at` says, by how far across and down they are.
    fn from(at: impl Fn(usize, usize) -> bool) -> Self {
        Self(std::array::from_fn(|y| bits(|x| at(x, y))))
    }

    /// How far across and down each is.
    fn each(&self) -> impl Iterator<Item = (usize, usize)> + use<> {
        self.0.into_iter().enumerate().flat_map(|(y, row)| (0..GRID).filter(move |x| row >> x & 1 == 1).map(move |x| (x, y)))
    }

    fn count(&self) -> usize {
        self.0.iter().map(|row| row.count_ones() as usize).sum()
    }

    fn with(&self, other: &Self, join: impl Fn(u128, u128) -> u128) -> Self {
        Self(std::array::from_fn(|y| join(self.0[y], other.0[y])))
    }

    fn and(&self, other: &Self) -> Self {
        self.with(other, |a, b| a & b)
    }

    fn without(&self, other: &Self) -> Self {
        self.with(other, |a, b| a & !b)
    }

    fn or(&self, other: &Self) -> Self {
        self.with(other, |a, b| a | b)
    }

    /// The rows above and below `y`.
    fn beside(&self, y: usize) -> (u128, u128) {
        (if y > 0 { self.0[y - 1] } else { 0 }, self.0.get(y + 1).copied().unwrap_or(0))
    }

    /// With the squares above, below and on either side, `by` times.
    fn grown(&self, by: usize) -> Self {
        (0..by).fold(*self, |from, _| {
            Self(std::array::from_fn(|y| {
                let (row, (above, below)) = (from.0[y], from.beside(y));
                row | row << 1 | row >> 1 | above | below
            }))
        })
    }

    /// Without its outermost squares.
    fn core(&self) -> Self {
        Self(std::array::from_fn(|y| {
            let (row, (above, below)) = (self.0[y], self.beside(y));
            row & row << 1 & row >> 1 & above & below
        }))
    }

    /// What of it hangs together, each on its own.
    fn pieces(&self) -> Vec<Self> {
        let (mut left, mut pieces) = (*self, vec![]);
        while let Some((x, y)) = left.each().next() {
            let mut piece = Self::NONE;
            let mut more = Self::from(|a, b| (a, b) == (x, y));
            while more != piece {
                piece = more;
                more = piece.grown(1).and(&left);
            }
            left = left.without(&piece);
            pieces.push(piece);
        }
        pieces
    }

    /// The pieces of this that `here` lacks, but for what its edge does when it moves.
    fn lost(&self, here: &Self) -> Vec<Self> {
        let solid = self.without(&here.grown(1)).core().grown(2);
        let mut pieces = solid.and(self).without(here).pieces();
        pieces.retain(|piece| piece.count() >= 12);
        pieces
    }

    /// Whether the two are of one shot, by how much they share.
    fn like(&self, other: &Self) -> bool {
        self.and(other).count() * 2 > self.or(other).count()
    }
}

/// A row of squares.
fn bits(on: impl Fn(usize) -> bool) -> u128 {
    (0..GRID).fold(0, |row, x| row | u128::from(on(x)) << x)
}

/// A piece that `here` lacks.
struct Missing {
    /// Where it was before and is after.
    at: Squares,
    /// How many squares it takes there.
    size: f64,
}

impl Missing {
    /// The largest that is in one of `before`, the last one first, and about as
    /// large nearby in one of `after`.
    fn of(before: &[&Squares], here: &Squares, after: &[&Squares]) -> Option<Self> {
        let lost = |from: &[&Squares]| -> Vec<(usize, Squares)> {
            from.iter()
                .enumerate()
                .filter(|(_, there)| there.like(here))
                .flat_map(|(n, there)| there.lost(here).into_iter().map(move |piece| (n + 1, piece)))
                .collect()
        };
        let (was, is) = (lost(before), lost(after));
        was.iter()
            .flat_map(|was| is.iter().map(move |is| (was, is)))
            .filter(|((since, a), (until, b))| {
                let (less, more) = (a.count().min(b.count()), a.count().max(b.count()));
                since + until <= GAP + 1 && less * 2 > more && a.grown(3).and(&b.grown(3)).count() > 0
            })
            .max_by_key(|((_, a), (_, b))| a.count().min(b.count()))
            .map(|((_, a), (_, b))| Self { at: a.or(b), size: (a.count() + b.count()) as f64 / 2.0 })
    }

    /// What to look at: the piece in the middle, with what is around it.
    fn part(&self) -> Part {
        let along = |of: fn((usize, usize)) -> usize| {
            let on = || self.at.each().map(of);
            let (from, to) = (on().min().unwrap_or(0) as f64, on().max().unwrap_or(0) as f64 + 1.0);
            let long = ((to - from) / GRID as f64 * 2.2).clamp(CLOSER, 1.0);
            (((from + to) / 2.0 / GRID as f64 - long / 2.0).clamp(0.0, 1.0 - long), long)
        };
        let ((x, w), (y, h)) = (along(|(x, _)| x), along(|(_, y)| y));
        Part { x, y, w, h }
    }

    /// What `closer`, a look at `part`, found of it that `here` lacks: about
    /// as much as there was, and where it was. Else None.
    fn found(&self, here: &Squares, closer: &Mask, part: Part) -> Option<Squares> {
        let near = self.at.grown(3);
        let middle = |n: usize| (n as f64 + 0.5) / GRID as f64;
        let seen = Squares::from(|x, y| sample(closer, part, middle(x), middle(y)) >= INSIDE);
        let pieces = seen.without(here).pieces();
        let found = pieces
            .iter()
            .filter(|piece| piece.and(&near).count() > 0 && piece.core().count() > 0)
            .fold(Squares::NONE, |all, piece| all.or(piece));
        let size = found.count() as f64;
        let inside = found.and(&near).count() as f64;
        (size > self.size * 0.5 && size < self.size * 1.6 && inside > size * 0.8).then_some(found)
    }
}

/// What `closer`, a mask of `part` of a picture, says at `x`, `y` of the picture.
fn sample(closer: &Mask, part: Part, x: f64, y: f64) -> u8 {
    let (x, y) = ((x - part.x) / part.w, (y - part.y) / part.h);
    if !(0.0..1.0).contains(&x) || !(0.0..1.0).contains(&y) {
        return 0;
    }
    let (x, y) = ((x * closer.w as f64 - 0.5).max(0.0), (y * closer.h as f64 - 0.5).max(0.0));
    let (left, top) = (x as usize, y as usize);
    let at = |x: usize, y: usize| f64::from(closer.data[y.min(closer.h - 1) * closer.w + x.min(closer.w - 1)]);
    let (across, down) = (x.fract(), y.fract());
    let row = |y: usize| at(left, y) * (1.0 - across) + at(left + 1, y) * across;
    (row(top) * (1.0 - down) + row(top + 1) * down).round() as u8
}

/// A picture that waits for those after it.
struct Late {
    frame: Frame,
    at: Time,
    mask: Option<(Mask, Squares)>,
}

/// Writes the movie, a few pictures late.
pub(crate) struct Writer<'a> {
    movie: webm::Writer<'a>,
    finder: &'a Finder,
    /// What the last ones written take, the last one first.
    before: VecDeque<Option<Squares>>,
    late: VecDeque<Late>,
}

impl<'a> Writer<'a> {
    pub fn new(out: &'a Path, source: &Source, frame: &Frame, finder: &'a Finder) -> Result<Self, Error> {
        let movie = webm::Writer::new(out, source, frame)?;
        Ok(Self { movie, finder, before: VecDeque::new(), late: VecDeque::new() })
    }

    /// `mask` is how the subject lies in `frame`; without one nothing shows.
    pub fn append(&mut self, frame: &Frame, mask: Option<&Mask>, at: Time, stop: &dyn Fn() -> bool) -> Result<(), Error> {
        let mask = mask.map(|mask| (mask.clone(), Squares::of(mask)));
        self.late.push_back(Late { frame: frame.clone(), at, mask });
        if self.late.len() > GAP { self.write(stop) } else { Ok(()) }
    }

    /// Writes the first of those that wait.
    fn write(&mut self, stop: &dyn Fn() -> bool) -> Result<(), Error> {
        let Some(Late { frame, at, mask }) = self.late.pop_front() else {
            return Ok(());
        };
        let (mut mask, here) = mask.unzip();
        if let (Some(mask), Some(here)) = (&mut mask, &here) {
            let before: Vec<_> = self.before.iter().map_while(Option::as_ref).collect();
            let after: Vec<_> = self.late.iter().map_while(|late| Some(&late.mask.as_ref()?.1)).collect();
            if let Some(missing) = Missing::of(&before, here, &after) {
                let part = missing.part();
                let closer = self.finder.closer(&frame, part, &|_| stop())?;
                if let Some(found) = missing.found(here, &closer, part) {
                    add(mask, &found, &closer, part);
                }
            }
        }
        self.movie.append(&frame, mask.as_ref(), at, stop)?;
        self.before.push_front(here);
        self.before.truncate(GAP);
        Ok(())
    }

    pub fn finish(mut self, end: Time, stop: &dyn Fn() -> bool) -> Result<(), Error> {
        while !self.late.is_empty() {
            self.write(stop)?;
        }
        self.movie.finish(end)
    }
}

/// Adds to `mask` what `closer` says of the squares `found`, and of those
/// beside them for the edge.
fn add(mask: &mut Mask, found: &Squares, closer: &Mask, part: Part) {
    let (found, each) = (found.grown(1), SIDE / GRID);
    let w = mask.w;
    for (across, down) in found.each() {
        for y in down * each..(down + 1) * each {
            for x in across * each..(across + 1) * each {
                let middle = |n: usize| (n as f64 + 0.5) / SIDE as f64;
                let to = &mut mask.data[y * w + x];
                *to = (*to).max(sample(closer, part, middle(x), middle(y)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body, and an arm of `long` squares that reaches out at `high`.
    fn body(high: usize, long: usize) -> Squares {
        Squares::from(|x, y| {
            (60..90).contains(&x) && y > 30 || (60 - long..60).contains(&x) && (high..high + 8).contains(&y)
        })
    }

    /// A mask of what `at` says of each place from 0 to 1.
    fn mask(at: impl Fn(f64, f64) -> bool) -> Mask {
        let middle = |n: usize| (n as f64 + 0.5) / SIDE as f64;
        let data = (0..SIDE * SIDE).map(|i| if at(middle(i % SIDE), middle(i / SIDE)) { 255 } else { 0 }).collect();
        Mask { data, w: SIDE, h: SIDE }
    }

    #[test]
    fn an_arm_that_is_gone_for_some_pictures_is_missed() {
        let (with, lower, without) = (body(50, 20), body(56, 22), body(50, 0));
        let missing = Missing::of(&[&with], &without, &[&without, &lower]).expect("before and after");
        assert!((150.0..180.0).contains(&missing.size), "{}", missing.size);
        assert!(Missing::of(&[&with], &without, &[]).is_none(), "it went");
        assert!(Missing::of(&[&without], &without, &[&lower]).is_none(), "it came");
        assert!(Missing::of(&[&with], &lower, &[&body(60, 20)]).is_none(), "it moves");
                assert!(Missing::of(&[&with], &Squares::NONE, &[&with]).is_none(), "another shot");
        let long = [&without, &without, &without, &with];
        assert!(Missing::of(&long[..], &without, &[&without, &with]).is_none(), "too long");
    }

    #[test]
    fn only_what_was_there_is_taken_from_a_closer_look() {
        let (with, here) = (body(50, 20), body(50, 0));
        let missing = Missing::of(&[&with], &here, &[&with]).unwrap();
        let part = missing.part();
        assert!(part.w >= CLOSER && part.h >= CLOSER && part.x >= 0.0 && part.x + part.w <= 1.0, "{part:?}");
        let whole = |squares: &Squares, x: f64, y: f64| squares.0[(y * 128.0) as usize] >> (x * 128.0) as usize & 1 == 1;
        let closer = |squares: &Squares| mask(|x, y| whole(squares, part.x + x * part.w, part.y + y * part.h));
        let seen = closer(&with);
        let found = missing.found(&here, &seen, part).expect("the arm");
        let mut mended = mask(|x, y| whole(&here, x, y));
        add(&mut mended, &found, &seen, part);
        assert_eq!(Squares::of(&mended), with);
        assert!(missing.found(&here, &closer(&here), part).is_none(), "it isn't there");
        let more = with.or(&Squares::from(|x, y| x < 60 && y > 40));
        assert!(missing.found(&here, &closer(&more), part).is_none(), "much more than there was");
    }
}
