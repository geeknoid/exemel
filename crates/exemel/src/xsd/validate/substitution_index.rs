use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug)]
pub(super) struct SubstitutionIndex {
    intervals: BTreeMap<Box<str>, (usize, usize)>,
    /// Every name in visit order, so each head's closure is the slice its interval covers.
    order: Vec<Box<str>>,
}

impl SubstitutionIndex {
    pub(super) fn new(groups: &BTreeMap<String, BTreeSet<String>>) -> Option<Self> {
        if groups.is_empty() {
            return None;
        }
        let mut members = BTreeSet::new();
        for children in groups.values() {
            for child in children {
                if !members.insert(child.as_str()) {
                    return None;
                }
            }
        }
        let count = groups.len()
            + members
                .iter()
                .filter(|&&name| !groups.contains_key(name))
                .count();
        let mut intervals = BTreeMap::new();
        let mut order = Vec::with_capacity(count);
        let mut pending = Vec::with_capacity(count);
        let mut next = 0;
        for root in groups
            .keys()
            .filter(|name| !members.contains(name.as_str()))
        {
            pending.push((root.as_str(), false));
            while let Some((name, exiting)) = pending.pop() {
                if
                // #[gamma::skip(cond.always_false, tag = "timeout", reason = "An exit frame must not enqueue itself as another entry frame.")]
                exiting {
                    let interval: &mut (usize, usize) = intervals
                        .get_mut(name)
                        .expect("an exiting substitution node has an entry");
                    interval.1 = next;
                } else {
                    intervals.insert(
                        Box::<str>::from(name),
                        (
                            next,
                            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This provisional end is overwritten by its matching exit frame before any interval reader can observe it.")]
                            0,
                        ),
                    );
                    order.push(Box::<str>::from(name));
                    next += 1;
                    pending.push((name, {
                        // #[gamma::skip(literal.bool_flip, tag = "timeout", reason = "Replacing the exit marker with another entry repeats traversal indefinitely.")]
                        true
                    }));
                    if let Some(children) = groups.get(name) {
                        pending.extend(children.iter().rev().map(|child| (child.as_str(), false)));
                    }
                }
            }
        }
        // A single-parent cycle has no root and therefore leaves nodes unvisited.
        (intervals.len() == count).then_some(Self { intervals, order })
    }

    /// `head` and every name that may substitute for it, or `None` when `head` heads no group and
    /// substitutes for none.
    pub(super) fn closure(&self, head: &str) -> Option<&[Box<str>]> {
        let &(start, end) = self.intervals.get(head)?;
        self.order.get(start..end)
    }

    /// The half-open range of visit positions that `name` and its members occupy.
    pub(super) fn interval(&self, name: &str) -> Option<(usize, usize)> {
        self.intervals.get(name).copied()
    }

    pub(super) fn contains(&self, head: &str, member: &str) -> bool {
        let Some(&(start, end)) = self.intervals.get(head) else {
            return false;
        };
        self.intervals
            .get(member)
            .is_some_and(|&(position, _)| start <= position && position < end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString as _;
    use alloc::vec;

    fn groups(edges: &[(&str, &[&str])]) -> BTreeMap<String, BTreeSet<String>> {
        edges
            .iter()
            .map(|&(head, members)| {
                (
                    head.to_string(),
                    members.iter().map(|name| (*name).to_string()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn forest_intervals_match_graph_walks_for_every_pair() {
        let graph = groups(&[
            ("urn:a\u{1f}head", &["urn:a\u{1f}branch", "urn:a\u{1f}leaf"]),
            ("urn:a\u{1f}branch", &["urn:b\u{1f}leaf", "urn:c\u{1f}leaf"]),
            ("urn:b\u{1f}leaf", &["urn:d\u{1f}leaf"]),
            ("other", &["disconnected"]),
        ]);
        let index = SubstitutionIndex::new(&graph).expect("fixture is a substitution forest");
        let names: BTreeSet<_> = graph
            .keys()
            .chain(graph.values().flat_map(BTreeSet::iter))
            .map(String::as_str)
            .chain(["missing"])
            .collect();
        for &head in &names {
            for &member in &names {
                let mut pending = vec![head];
                let mut found = false;
                while let Some(name) = pending.pop() {
                    found |= name == member;
                    if let Some(children) = graph.get(name) {
                        pending.extend(children.iter().map(String::as_str));
                    }
                }
                assert_eq!(
                    index.contains(head, member),
                    found && head != "missing",
                    "{head} -> {member}"
                );
            }
            let closure: BTreeSet<&str> = index
                .closure(head)
                .into_iter()
                .flatten()
                .map(|name| &**name)
                .collect();
            let reachable: BTreeSet<&str> = names
                .iter()
                .copied()
                .filter(|member| index.contains(head, member))
                .collect();
            assert_eq!(closure, reachable, "{head}");
        }
    }

    #[test]
    fn multi_head_graphs_and_cycles_keep_graph_walk_fallback() {
        for graph in [
            groups(&[("a", &["b", "c"]), ("b", &["d"]), ("c", &["d"])]),
            groups(&[("a", &["b"]), ("b", &["a"])]),
            groups(&[("root", &["leaf"]), ("a", &["b"]), ("b", &["a"])]),
        ] {
            assert!(SubstitutionIndex::new(&graph).is_none());
        }
    }

    #[test]
    fn empty_groups_need_no_index_and_a_single_head_lists_its_members() {
        assert!(SubstitutionIndex::new(&BTreeMap::new()).is_none());
        let index = SubstitutionIndex::new(&groups(&[("head", &["a", "b"])]))
            .expect("one head is a substitution forest");
        let names = |head| {
            index
                .closure(head)
                .map(|names| names.iter().map(|name| &**name).collect::<Vec<_>>())
        };
        assert_eq!(names("head"), Some(vec!["head", "a", "b"]));
        assert_eq!(names("b"), Some(vec!["b"]));
        assert_eq!(names("missing"), None);
    }
}
