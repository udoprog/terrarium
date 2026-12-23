//! What the paths of each platform have in common, which is how they are
//! read where that is the same on both.

/// How long what leads to the last part of `units` is, the way
/// [`std::path::Path::parent`] finds it, which is what directories are made
/// along with like [`std::fs::create_dir_all`] makes them.
///
/// The first `before` units are what the parts come after: a prefix, the root
/// and `.` at the start, which are never taken away. Separators that are
/// doubled or come after the last part are not parts, and neither is `.`
/// unless the path is `verbatim`. Without a part after what comes before, a
/// path that is only `.` leads to `current`, and anything else leads nowhere.
pub(crate) fn parent<U>(
    units: &[U],
    before: usize,
    current: Option<usize>,
    dot: U,
    separator: impl Fn(U) -> bool + Copy,
    verbatim: bool,
) -> Option<usize>
where
    U: Copy + PartialEq,
{
    /// Where the last part starts, and what is left before the separator
    /// that comes before it.
    fn split<U: Copy>(units: &[U], separator: impl Fn(U) -> bool) -> (usize, usize) {
        let start = units
            .iter()
            .rposition(|unit| separator(*unit))
            .map_or(0, |at| at.saturating_add(1));
        (start, start.saturating_sub(1))
    }

    /// Without what is not a part at the end.
    fn trim<U: Copy + PartialEq>(
        mut units: &[U],
        dot: U,
        separator: impl Fn(U) -> bool + Copy,
        verbatim: bool,
    ) -> &[U] {
        while !units.is_empty() {
            let (start, rest) = split(units, separator);

            match units.get(start..).unwrap_or_default() {
                [] => {}
                [unit] if *unit == dot && !verbatim => {}
                _ => break,
            }

            units = units.get(..rest).unwrap_or_default();
        }

        units
    }

    let body = trim(units.get(before..)?, dot, separator, verbatim);

    if body.is_empty() {
        return current;
    }

    let (_, rest) = split(body, separator);
    let kept = trim(body.get(..rest)?, dot, separator, verbatim);
    Some(before.saturating_add(kept.len()))
}
