//! Identify the changed middle of a GTK model while preserving object identity
//! for the common prefix and suffix.

pub(super) fn changed_middle<T, U>(
    previous: &[T],
    next: &[U],
    same: impl Fn(&T, &U) -> bool,
) -> (usize, usize, usize) {
    let start = previous
        .iter()
        .zip(next)
        .take_while(|(a, b)| same(a, b))
        .count();
    let suffix = previous[start..]
        .iter()
        .rev()
        .zip(next[start..].iter().rev())
        .take_while(|(a, b)| same(a, b))
        .count();
    (start, previous.len() - suffix, next.len() - suffix)
}

#[cfg(test)]
mod tests {
    use super::changed_middle;

    #[test]
    fn replacing_or_removing_one_entry_preserves_a_large_prefix_and_suffix() {
        let previous: Vec<_> = (0..10_000).collect();
        let mut next = previous.clone();
        assert_eq!(
            changed_middle(&previous, &next, u32::eq),
            (10_000, 10_000, 10_000)
        );
        next[5_000] = 20_000;
        assert_eq!(
            changed_middle(&previous, &next, u32::eq),
            (5_000, 5_001, 5_001)
        );
        next.remove(5_000);
        assert_eq!(
            changed_middle(&previous, &next, u32::eq),
            (5_000, 5_001, 5_000)
        );
        assert_eq!(
            changed_middle(&next, &previous, u32::eq),
            (5_000, 5_000, 5_001)
        );
    }
}
