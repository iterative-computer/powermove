//! The arrow keys among pictures in rows.
/// Where an arrow key leads from `at` among `all`, `across` to a row.
pub(crate) fn step(at: Option<usize>, key: char, across: usize, all: usize) -> Option<usize> {
    let by: isize = match key {
        '\u{f700}' => -(across as isize),
        '\u{f701}' => across as isize,
        '\u{f702}' => -1,
        '\u{f703}' => 1,
        _ => return None,
    };
    let Some(at) = at else { return Some(0) };
    // It stays where it is rather than leave its row or the last one.
    let to = at.checked_add_signed(by).filter(|to| *to < all && (by.unsigned_abs() > 1 || to / across == at / across));
    Some(to.unwrap_or(at))
}

#[cfg(test)]
mod tests {
    use super::step;

    #[test]
    fn arrows_go_round_the_rows_and_stop_at_their_ends() {
        let (up, down, left, right) = ('\u{f700}', '\u{f701}', '\u{f702}', '\u{f703}');
        let go = |at, key| step(Some(at), key, 5, 25);
        assert_eq!([go(6, up), go(6, down), go(6, left), go(6, right)], [Some(1), Some(11), Some(5), Some(7)]);
        assert_eq!([go(1, up), go(24, down), go(5, left), go(4, right)], [Some(1), Some(24), Some(5), Some(4)]);
        assert_eq!((step(None, left, 5, 25), go(6, 'a')), (Some(0), None));
    }
}
