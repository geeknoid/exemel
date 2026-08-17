use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::ControlFlow;

#[derive(Debug, Clone)]
pub(super) struct PatternIndex {
    rows: Box<[usize]>,
    // Descending pattern byte lengths and their first row positions.
    groups: Box<[(usize, usize)]>,
}

impl PatternIndex {
    pub(super) fn new<T>(entries: &[(String, T)]) -> Option<Self> {
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        if
        // #[gamma::skip(relational.lt_to_le, literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "PatternIndex is a pure acceleration structure whose threshold only selects indexed vs linear catalog lookup with identical observable matches.")]
        entries.len() < 64 {
            return None;
        }
        let mut rows: Vec<_> = (
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Row 0 is always matched directly via entries.first() and filtered out by row != 0 in for_each_remaining_match, so omitting row 0 from rows cannot change visited matches.")]
            0..entries.len()
        )
            .collect();
        rows.sort_unstable_by(|&left, &right| {
            entries[right]
                .0
                .len()
                .cmp(&entries[left].0.len())
                .then_with(|| entries[left].0.cmp(&entries[right].0))
                .then_with(|| left.cmp(&right))
        });
        let mut groups = Vec::new();
        for (position, &row) in rows.iter().enumerate() {
            let length = entries[row].0.len();
            if groups
                .last()
                .is_none_or(|&(previous, _)| previous != length)
            {
                groups.push((length, position));
            }
        }
        // Keep linear scans when lengths do not form useful search groups.
        if
        // #[gamma::skip(cond.always_false, relational.gt_to_ge, arith.div_to_mul, literal.int_decrement, literal.int_increment, literal.int_to_one, tag = "equivalent", reason = "The group-density check only chooses between indexed and linear lookup; both return identical matches.")]
        groups.len() > entries.len() / 4 {
            return None;
        }
        Some(Self {
            rows: rows.into_boxed_slice(),
            groups: groups.into_boxed_slice(),
        })
    }

    #[inline]
    pub(super) fn for_each_match<T, R>(
        &self,
        entries: &[(String, T)],
        key: &str,
        suffix: bool,
        matches: impl Fn(&str, &str) -> bool,
        mut visit: impl FnMut(usize) -> ControlFlow<R>,
    ) -> ControlFlow<R> {
        if let Some((pattern, _)) = entries.first()
            && matches(key, pattern)
        {
            visit(0)?;
        }
        self.for_each_remaining_match(entries, key, suffix, matches, visit)
    }

    #[inline(never)]
    fn for_each_remaining_match<T, R>(
        &self,
        entries: &[(String, T)],
        key: &str,
        suffix: bool,
        matches: impl Fn(&str, &str) -> bool,
        mut visit: impl FnMut(usize) -> ControlFlow<R>,
    ) -> ControlFlow<R> {
        let first = self
            .groups
            .partition_point(|&(length, _)| length > key.len());
        for group in first..self.groups.len() {
            let (length, start) = self.groups[group];
            let end = self
                .groups
                .get(group + 1)
                .map_or(self.rows.len(), |&(_, position)| position);
            let candidate = if suffix {
                key.get(key.len() - length..)
            } else {
                key.get(..length)
            };
            let Some(candidate) = candidate else {
                continue;
            };
            let rows = &self.rows[start..end];
            let position = rows.partition_point(|&row| entries[row].0.as_str() < candidate);
            for &row in rows[position..]
                .iter()
                .take_while(|&&row| entries[row].0 == candidate)
            {
                if row != 0 && matches(key, &entries[row].0) {
                    visit(row)?;
                }
            }
        }
        ControlFlow::Continue(())
    }
}

#[cfg(test)]
mod tests {
    use super::{ControlFlow, PatternIndex};
    use alloc::string::ToString;
    use alloc::vec::Vec;
    use core::cmp::Reverse;

    #[test]
    fn indexed_visits_keep_linear_order_and_stop_at_the_first_break() {
        let mut entries: Vec<_> = (0..96)
            .map(|index| {
                let pattern = [
                    "",
                    "\u{e9}",
                    "\u{e9}x",
                    "\u{e9}x/",
                    "\u{e9}l\u{e9}ment",
                    "a\0",
                ][index % 6];
                (pattern.to_string(), index)
            })
            .collect();
        entries.sort_by_key(|entry| Reverse(entry.0.len()));
        let Some(index) = PatternIndex::new(&entries) else {
            unreachable!("the fixture must exercise the indexed path");
        };
        for suffix in [false, true] {
            for query in [
                "",
                "\u{e9}",
                "\u{e9}x/leaf",
                "\u{e9}lite",
                "none",
                "leaf\u{e9}x",
                "leaf\u{e9}l\u{e9}ment",
                "a\0",
            ] {
                let matches = |key: &str, pattern: &str| {
                    if suffix {
                        key.ends_with(pattern)
                    } else {
                        key.starts_with(pattern)
                    }
                };
                let expected: Vec<_> = entries
                    .iter()
                    .enumerate()
                    .filter_map(|(row, (pattern, _))| matches(query, pattern).then_some(row))
                    .collect();
                let mut actual = Vec::new();
                assert_eq!(
                    index.for_each_match(&entries, query, suffix, matches, |row| {
                        actual.push(row);
                        ControlFlow::<()>::Continue(())
                    },),
                    ControlFlow::Continue(())
                );
                assert_eq!(actual, expected, "{query:?} suffix={suffix}");
                assert_eq!(
                    index.for_each_match(&entries, query, suffix, matches, ControlFlow::Break,),
                    expected
                        .first()
                        .map_or(ControlFlow::Continue(()), |&row| ControlFlow::Break(row)),
                );
            }
        }
    }

    #[test]
    fn indexed_visits_apply_caller_match_predicate_for_nonzero_rows() {
        let mut entries: Vec<_> = (0..64)
            .map(|index| {
                let pattern = if index == 0 {
                    "http://longer.example.org/"
                } else {
                    "http://example.org"
                };
                (pattern.to_string(), index)
            })
            .collect();
        entries.sort_by_key(|entry| Reverse(entry.0.len()));
        let index = PatternIndex::new(&entries).expect("64 grouped entries build an index");
        let boundary_match = |key: &str, pattern: &str| {
            key.strip_prefix(pattern)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };

        let mut rejected = Vec::new();
        let _ = index.for_each_match(
            &entries,
            "http://example.org.evil/leaf",
            false,
            boundary_match,
            |row| {
                rejected.push(row);
                ControlFlow::<()>::Continue(())
            },
        );
        assert_eq!(rejected, Vec::<usize>::new());

        let mut accepted = Vec::new();
        let _ = index.for_each_match(
            &entries,
            "http://example.org/leaf",
            false,
            boundary_match,
            |row| {
                accepted.push(row);
                ControlFlow::<()>::Continue(())
            },
        );
        assert_eq!(accepted.len(), 63);
    }
}
