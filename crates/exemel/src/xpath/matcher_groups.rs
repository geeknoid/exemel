use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::cmp::Ordering;
use smallvec::SmallVec;

use super::MaterializationBudget;
use crate::dom::{ElementRef, Navigator, NodeHandle, NodeRef, NodeSource};
use crate::{ExpandedName, Interner, NodeKind};
#[cfg(test)]
use core::cell::Cell;

type Name<'a> = (Option<&'a str>, &'a str);
type Descriptor<'a> = (usize, Name<'a>, Option<(Name<'a>, &'a str)>);
type Buckets<'a> = BTreeMap<Name<'a>, BTreeMap<&'a str, Vec<usize>>>;
type OwnedName = (Option<Box<str>>, Box<str>);
type NameMap<T> = Box<[(OwnedName, T)]>;
type Values = Box<[(Box<str>, Box<[usize]>)]>;
type Group = (Box<[usize]>, NameMap<Values>);
type Groups = NameMap<Group>;

struct ResolvedGroup<'a> {
    name: ExpandedName,
    all: &'a [usize],
    attributes: SmallVec<[(ExpandedName, &'a Values); 2]>,
}

#[cfg(test)]
std::thread_local! {
    static CANDIDATE_SORT_ITEMS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Debug, Default)]
pub(crate) struct MatcherGroups {
    count: usize,
    /// The descriptor index and the budget charge of each descriptor, in descriptor order.
    charges: Box<[(usize, usize)]>,
    groups: Groups,
    /// For rules, the owner of each index. Each owner claims a node for its first matching rule.
    #[cfg(feature = "schematron")]
    owners: Box<[usize]>,
    /// Whether the descriptors belong to more than one owner.
    #[cfg(feature = "schematron")]
    several_owners: bool,
}

impl MatcherGroups {
    #[cfg(feature = "xslt")]
    pub(crate) fn templates<'a>(
        count: usize,
        descriptors: impl Iterator<Item = Descriptor<'a>>,
    ) -> Self {
        Self::compile(
            count,
            descriptors,
            8,
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec13 710db46a79d0: Only an empty descriptor stream distinguishes zero from one here; both plans have no groups and decline collection without charging.")]
            0,
            true,
        )
    }

    /// Groups the rules of several owners, such as the patterns of a schema, so that one walk
    /// matches them all. `owners` maps each index to its owner, and owners hold contiguous index
    /// ranges. A single owner needs 8 descriptors before a walk pays off, but several owners
    /// share the walk at any size.
    #[cfg(feature = "schematron")]
    pub(crate) fn rules<'a>(
        owners: Box<[usize]>,
        descriptors: impl Iterator<Item = Descriptor<'a>>,
    ) -> Self {
        let descriptors: Vec<_> = descriptors.collect();
        let several_owners = descriptors
            .windows(2)
            .any(|pair| owners[pair[0].0] != owners[pair[1].0]);
        let minimum_total = if several_owners {
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec13 aa6b01003975: Several owners require at least two descriptors, so either minimum-total threshold is satisfied.")]
            0
        } else {
            8
        };
        let mut groups = Self::compile(
            owners.len(),
            descriptors.into_iter(),
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec13 803a739a3a2f: Every inserted name group contains at least one descriptor, so thresholds zero and one retain exactly the same groups.")]
            1,
            minimum_total,
            false,
        );
        groups.owners = owners;
        groups.several_owners = several_owners;
        groups
    }

    fn compile<'a>(
        count: usize,
        descriptors: impl Iterator<Item = Descriptor<'a>>,
        minimum_group: usize,
        minimum_total: usize,
        bare_names: bool,
    ) -> Self {
        let mut groups: BTreeMap<Name<'a>, (Vec<usize>, Buckets<'a>)> = BTreeMap::new();
        let mut charges = Vec::new();
        for (index, name, bucket) in descriptors {
            // Preserve the execution budget's original borrowed-map accounting,
            // including descriptors discarded by the per-name threshold.
            charges.push((
                index,
                size_of::<(Name<'_>, Buckets<'_>)>()
                    .saturating_add(if bare_names || bucket.is_none() {
                        size_of::<Vec<usize>>()
                    } else {
                        0
                    })
                    .saturating_add(size_of::<usize>())
                    .saturating_add(bucket.map_or(0, |_| {
                        size_of::<(Name<'_>, BTreeMap<&str, Vec<usize>>)>()
                            .saturating_add(size_of::<(&str, Vec<usize>)>())
                    })),
            ));
            let group = groups.entry(name).or_default();
            if let Some((attribute, value)) = bucket {
                group
                    .1
                    .entry(attribute)
                    .or_default()
                    .entry(value)
                    .or_default()
                    .push(index);
            } else {
                group.0.push(index);
            }
        }
        if charges.len() < minimum_total {
            return Self::default();
        }
        groups.retain(|_, (all, buckets)| {
            all.len()
                + buckets
                    .values()
                    .flat_map(BTreeMap::values)
                    .map(Vec::len)
                    .sum::<usize>()
                >= minimum_group
        });
        Self {
            count,
            charges: charges.into_boxed_slice(),
            #[cfg(feature = "schematron")]
            owners: Box::default(),
            #[cfg(feature = "schematron")]
            several_owners:
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec13 170cd965da0a: rules overwrites this field immediately; templates never invokes collect_rules, the only reader of several_owners.")]
                false,
            groups: name_map(groups.into_iter().map(|(name, (mut all, buckets))| {
                if
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Rule indices are already sorted here; sorting template indices only changes traversal order before results are stored in their original index slots.")]
                    !bare_names {
                    all.sort_unstable();
                }
                (
                    name,
                    (
                        all.into_boxed_slice(),
                        name_map(buckets.into_iter().map(|(attribute, values)| {
                            let mut values: Vec<_> = values
                                .into_iter()
                                .map(|(value, mut indices)| {
                                    if
                                        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Rule indices are already sorted here; sorting template indices only changes traversal order before results are stored in their original index slots.")]
                                        !bare_names {
                                        indices.sort_unstable();
                                    }
                                    (Box::<str>::from(value), indices.into_boxed_slice())
                                })
                                .collect();
                            values.sort_unstable_by(|(a, _), (b, _)| key_order(a, b));
                            (attribute, values.into_boxed_slice())
                        })),
                    ),
                )
            })),
        }
    }

    #[cfg(any(test, feature = "xslt"))]
    pub(crate) fn collect(
        &self,
        root: NodeRef<'_, impl Navigator + ?Sized>,
        budget: &MaterializationBudget,
    ) -> crate::Result<Option<Vec<Option<Vec<NodeHandle>>>>> {
        let Some(mut matches) = self.prepare(budget, |_| true)? else {
            return Ok(None);
        };
        let groups = self.resolve_groups(root.document().interner());
        if groups.is_empty() {
            return Ok(Some(matches));
        }
        for node in root.descendants() {
            let Some((element, group)) = Self::group_of(&groups, node) else {
                continue;
            };
            for &index in group.all {
                budget.charge(size_of::<NodeHandle>())?;
                matches[index]
                    .as_mut()
                    .expect("prepared group member")
                    .push(node.handle());
            }
            for attribute in element.attributes() {
                for &index in
                    Self::attribute_match(&group.attributes, attribute, budget)?.unwrap_or_default()
                {
                    budget.charge(size_of::<NodeHandle>())?;
                    matches[index]
                        .as_mut()
                        .expect("prepared group member")
                        .push(node.handle());
                }
            }
        }
        Ok(Some(matches))
    }

    /// Collects, for each rule of an owner for which `active` holds, the nodes for which it is
    /// the owner's first matching rule. Rules of other owners are neither charged nor collected.
    #[cfg(feature = "schematron")]
    pub(crate) fn collect_rules(
        &self,
        root: NodeRef<'_, impl Navigator + ?Sized>,
        budget: &MaterializationBudget,
        active: impl Fn(usize) -> bool,
    ) -> crate::Result<Option<Vec<Option<Vec<NodeHandle>>>>> {
        let Some(mut matches) = self.prepare(budget, |index| active(self.owners[index]))? else {
            return Ok(None);
        };
        let groups = self.resolve_groups(root.document().interner());
        if groups.is_empty() {
            return Ok(Some(matches));
        }
        let mut candidates = Vec::new();
        for node in root.descendants() {
            let Some((element, group)) = Self::group_of(&groups, node) else {
                continue;
            };
            if !self.several_owners {
                let mut first = group.all.first().copied();
                for attribute in element.attributes() {
                    if let Some(&index) =
                        Self::attribute_match(&group.attributes, attribute, budget)?
                            .and_then(<[usize]>::first)
                    {
                        first = Some(first.map_or(index, |previous| previous.min(index)));
                    }
                }
                if let Some(nodes) = first.and_then(|index| matches[index].as_mut()) {
                    budget.charge(size_of::<NodeHandle>())?;
                    nodes.push(node.handle());
                }
                continue;
            }
            // Owners hold contiguous index ranges, so in sorted indices each owner's first rule
            // starts its run. Only a second source of indices needs a merge.
            let mut sorted: &[usize] = group.all;
            candidates.clear();
            for attribute in element.attributes() {
                if let Some(indices) = Self::attribute_match(&group.attributes, attribute, budget)?
                {
                    if sorted.is_empty() {
                        sorted = indices;
                    } else {
                        if candidates.is_empty() {
                            candidates.extend_from_slice(sorted);
                        }
                        candidates.extend_from_slice(indices);
                    }
                }
            }
            if !candidates.is_empty() {
                #[cfg(test)]
                CANDIDATE_SORT_ITEMS.with(|items| items.set(items.get() + candidates.len()));
                candidates.sort_unstable();
                sorted = &candidates;
            }
            while let Some(&index) = sorted.first() {
                let owner = self.owners[index];
                sorted = &sorted[sorted.partition_point(|&other| self.owners[other] == owner)..];
                // An inactive owner has no prepared rules.
                if let Some(nodes) = matches[index].as_mut() {
                    budget.charge(size_of::<NodeHandle>())?;
                    nodes.push(node.handle());
                }
            }
        }
        Ok(Some(matches))
    }

    /// The indices whose literal value `attribute` has, if any.
    #[expect(
        clippy::inline_always,
        reason = "keeps the per-attribute probe inside the context-matching walks"
    )]
    #[inline(always)]
    fn attribute_match<'g>(
        attributes: &[(ExpandedName, &'g Values)],
        attribute: crate::dom::AttributeRef<'_, impl Navigator + ?Sized>,
        budget: &MaterializationBudget,
    ) -> crate::Result<Option<&'g [usize]>> {
        let Ok(found) =
            attributes.binary_search_by_key(&attribute.raw_expanded_name(), |&(name, _)| name)
        else {
            return Ok(None);
        };
        let values = attributes[found].1;
        let value = budget.node_cow(attribute.as_node())?;
        Ok(values
            .binary_search_by(|(key, _)| key_order(key, &value))
            .ok()
            .map(|found| &*values[found].1))
    }

    /// Charges the descriptors for which `charged` holds and prepares an empty node list for each
    /// of their grouped indices. Returns `None` when no group was kept or no descriptor is charged.
    fn prepare(
        &self,
        budget: &MaterializationBudget,
        charged: impl Fn(usize) -> bool,
    ) -> crate::Result<Option<Vec<Option<Vec<NodeHandle>>>>> {
        let mut any = false;
        for &(index, charge) in &self.charges {
            if charged(index) {
                budget.charge(charge)?;
                any = true;
            }
        }
        if !any || self.groups.is_empty() {
            return Ok(None);
        }
        budget.charge(
            self.count
                .saturating_mul(size_of::<Option<Vec<NodeHandle>>>()),
        )?;
        let mut matches: Vec<Option<Vec<NodeHandle>>> = (0..self.count).map(|_| None).collect();
        for (_, (all, attributes)) in &self.groups {
            for &index in all.iter().chain(
                attributes
                    .iter()
                    .flat_map(|(_, values)| values.iter().flat_map(|(_, v)| v.iter())),
            ) {
                if charged(index) {
                    matches[index] = Some(Vec::new());
                }
            }
        }
        Ok(Some(matches))
    }

    fn resolve_groups(&self, names: &Interner) -> SmallVec<[ResolvedGroup<'_>; 8]> {
        let mut groups: SmallVec<[_; 8]> = self
            .groups
            .iter()
            .filter_map(|((namespace, local), (all, attributes))| {
                let name = resolve_name(names, (namespace.as_deref(), local))?;
                let mut attributes: SmallVec<[_; 2]> = attributes
                    .iter()
                    .filter_map(|((namespace, local), values)| {
                        resolve_name(names, (namespace.as_deref(), local))
                            .map(|name| (name, values))
                    })
                    .collect();
                attributes.sort_unstable_by_key(|&(name, _)| name);
                Some(ResolvedGroup {
                    name,
                    all,
                    attributes,
                })
            })
            .collect();
        groups.sort_unstable_by_key(|group| group.name);
        groups
    }

    fn group_of<'g, 'a, 'n, N: Navigator + ?Sized>(
        groups: &'g [ResolvedGroup<'a>],
        node: NodeRef<'n, N>,
    ) -> Option<(ElementRef<'n, N>, &'g ResolvedGroup<'a>)> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Callers traverse descendants, so attributes and namespace nodes are absent. Other non-element kinds have no expanded name and are rejected by raw_expanded_name, without traversal, allocation or budget charges.")]
        node.kind() != NodeKind::Element {
            return None;
        }
        let name =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "group_of already returned None unless node.kind() == NodeKind::Element, and every Element in a valid Navigator has a validated expanded name (ElementRef::raw_expanded_name unwraps it). Thus raw_expanded_name()? always observes Some here.")]
            node.raw_expanded_name()?;
        let found = groups
            .binary_search_by_key(&name, |group| group.name)
            .ok()?;
        Some((
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "group_of immediately returns None unless node.kind()==Element. NodeRef::as_element is defined as Some(ElementRef) exactly when node.kind()==Element, and node metadata is immutable during this read. Thus the selected Option ? can only observe Some and replacing its propagation with panic-on-None changes nothing.")]
            node.as_element()?,
            &groups[found],
        ))
    }
}

fn name_map<'a, T>(entries: impl Iterator<Item = (Name<'a>, T)>) -> NameMap<T> {
    let mut map: Vec<_> = entries
        .map(|((namespace, local), value)| ((namespace.map(Box::from), Box::from(local)), value))
        .collect();
    map.sort_unstable_by(|((a_ns, a_local), _), ((b_ns, b_local), _)| {
        name_order((a_ns.as_deref(), a_local), (b_ns.as_deref(), b_local))
    });
    map.into_boxed_slice()
}

/// Orders keys by length before bytes, so most mismatched probes end without a byte comparison.
fn key_order(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// Orders names by local part first, because namespace URIs are long and usually shared.
fn name_order((a_ns, a_local): Name<'_>, (b_ns, b_local): Name<'_>) -> Ordering {
    key_order(a_local, b_local).then_with(|| match (a_ns, b_ns) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Less,
        (Some(_), None) => Ordering::Greater,
        (Some(a), Some(b)) => key_order(a, b),
    })
}

fn resolve_name(names: &Interner, (namespace, local): Name<'_>) -> Option<ExpandedName> {
    Some(ExpandedName::new(
        match namespace {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            Some(uri) => Some(names.get(uri)?),
            None => None,
        },
        names.get(local)?,
    ))
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;
    #[cfg(feature = "readwrite-dom")]
    use crate::dom::Document;
    #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    #[cfg(feature = "schematron")]
    use alloc::vec;

    #[cfg(feature = "schematron")]
    #[test]
    fn dec12_rule_collection_sorts_only_necessary_candidate_indices() {
        let document = Document::parse(StringEventReader::from_str(
            "<r><item a='x' b='y' c='z'/></r>",
        ))
        .unwrap();
        let cases = [
            (
                vec![0; 8],
                (0..8)
                    .map(|index| {
                        (
                            index,
                            (None, "item"),
                            match index {
                                0 => None,
                                1..=3 => Some(((None, "a"), "x")),
                                4..=5 => Some(((None, "b"), "y")),
                                _ => Some(((None, "c"), "z")),
                            },
                        )
                    })
                    .collect::<Vec<_>>(),
                0,
            ),
            (
                vec![0, 1],
                vec![
                    (0, (None, "item"), Some(((None, "a"), "x"))),
                    (1, (None, "item"), Some(((None, "a"), "x"))),
                ],
                0,
            ),
            (
                vec![0, 1, 2, 3],
                vec![
                    (0, (None, "item"), None),
                    (1, (None, "item"), Some(((None, "a"), "x"))),
                    (2, (None, "item"), Some(((None, "b"), "y"))),
                    (3, (None, "item"), Some(((None, "c"), "z"))),
                ],
                4,
            ),
        ];
        for (case, (owners, descriptors, expected_sort_items)) in cases.into_iter().enumerate() {
            let plan = MatcherGroups::rules(owners.into_boxed_slice(), descriptors.into_iter());
            assert_eq!(plan.several_owners, case != 0);
            assert_eq!(plan.groups.len(), 1);
            CANDIDATE_SORT_ITEMS.with(|items| items.set(0));
            let result = plan
                .collect_rules(
                    document.root().into(),
                    &MaterializationBudget::default(),
                    |_| true,
                )
                .unwrap()
                .expect("grouped descriptors");
            let counts: Vec<_> = result
                .iter()
                .map(|nodes| nodes.as_ref().unwrap().len())
                .collect();
            match case {
                0 => assert_eq!(counts, [1, 0, 0, 0, 0, 0, 0, 0]),
                1 => assert_eq!(counts, [1, 1]),
                _ => assert_eq!(counts, [1, 1, 1, 1]),
            }
            assert_eq!(
                CANDIDATE_SORT_ITEMS.with(Cell::get),
                expected_sort_items,
                "case {case}: actual candidate length passed to sort",
            );
        }
    }

    #[cfg(feature = "xslt")]
    #[test]
    fn interrupted_campaign_template_groups_obey_thresholds_and_exact_collection_charges() {
        let document = Document::parse(StringEventReader::from_str("<r><item/></r>")).unwrap();
        let metadata_per_descriptor = size_of::<(Name<'_>, Buckets<'_>)>()
            + size_of::<Vec<usize>>()
            + size_of::<usize>()
            + size_of::<Option<Vec<NodeHandle>>>();
        let plan = MatcherGroups::templates(8, (0..8).map(|i| (i, (None, "item"), None)));
        assert!(
            plan.prepare(&MaterializationBudget::new(0), |_| false)
                .unwrap()
                .is_none()
        );
        let metadata = 8 * metadata_per_descriptor;
        let required = metadata + 8 * size_of::<NodeHandle>();
        let error = plan
            .collect(
                document.root().into(),
                &MaterializationBudget::new(required - 1),
            )
            .unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        let budget = MaterializationBudget::new(required);
        let matches = plan
            .collect(document.root().into(), &budget)
            .unwrap()
            .unwrap();
        assert!(
            matches
                .iter()
                .all(|nodes| nodes.as_ref().unwrap().len() == 1)
        );
        assert_eq!(budget.remaining(), 0);
        let smaller = MatcherGroups::templates(7, (0..7).map(|i| (i, (None, "item"), None)));
        assert!(
            smaller
                .collect(document.root().into(), &MaterializationBudget::default(),)
                .unwrap()
                .is_none()
        );

        let plan = MatcherGroups::templates(
            8,
            (0..8).map(|i| (i, (None, "item"), Some(((None, "kind"), "a")))),
        );
        let required = metadata
            + 8 * (size_of::<(Name<'_>, BTreeMap<&str, Vec<usize>>)>()
                + size_of::<(&str, Vec<usize>)>());
        let budget = MaterializationBudget::new(required);
        assert!(plan.prepare(&budget, |_| true).unwrap().is_some());
        assert_eq!(budget.remaining(), 0);
    }

    #[cfg(feature = "schematron")]
    #[test]
    fn rule_groups_sort_reversed_descriptors_and_claim_the_node_once() {
        let document =
            Document::parse(StringEventReader::from_str("<r><item kind='a'/></r>")).unwrap();
        for bucket in [None, Some(((None, "kind"), "a"))] {
            let plan = MatcherGroups::rules(
                vec![0; 8].into_boxed_slice(),
                (0..8).rev().map(|index| (index, (None, "item"), bucket)),
            );
            let result = plan
                .collect_rules(
                    document.root().into(),
                    &MaterializationBudget::default(),
                    |_| true,
                )
                .unwrap()
                .unwrap();
            assert_eq!(result[0].as_ref().unwrap().len(), 1);
            assert!(
                result[1..]
                    .iter()
                    .all(|nodes| nodes.as_ref().unwrap().is_empty())
            );
        }
    }

    #[cfg(feature = "schematron")]
    #[test]
    fn rule_group_collection_returns_each_metadata_attribute_and_node_budget_error() {
        let document =
            Document::parse(StringEventReader::from_str("<r><item kind='a'/></r>")).unwrap();
        let metadata = 8
            * (size_of::<(Name<'_>, Buckets<'_>)>()
                + size_of::<usize>()
                + size_of::<(Name<'_>, BTreeMap<&str, Vec<usize>>)>()
                + size_of::<(&str, Vec<usize>)>()
                + size_of::<Option<Vec<NodeHandle>>>());
        for multiple in [false, true] {
            let owners = (0..8)
                .map(|index| usize::from(multiple && index >= 4))
                .collect::<Vec<_>>()
                .into_boxed_slice();
            let plan = MatcherGroups::rules(
                owners,
                (0..8).map(|index| (index, (None, "item"), Some(((None, "kind"), "a")))),
            );
            let required = metadata + (if multiple { 2 } else { 1 }) * size_of::<NodeHandle>();
            for limit in [0, metadata, required - 1] {
                let error = plan
                    .collect_rules(
                        document.root().into(),
                        &MaterializationBudget::new(limit),
                        |_| true,
                    )
                    .unwrap_err();
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            }
            let budget = MaterializationBudget::new(required);
            let result = plan
                .collect_rules(document.root().into(), &budget, |_| true)
                .unwrap()
                .unwrap();
            assert_eq!(result[0].as_ref().unwrap().len(), 1);
            if multiple {
                assert_eq!(result[4].as_ref().unwrap().len(), 1);
            }
            assert_eq!(budget.remaining(), 0);
        }
    }

    #[test]
    fn shared_plan_preserves_exact_metadata_budget_boundaries() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let descriptors = || (0..8).map(|i| (i, (None, "item"), Some(((None, "kind"), "a"))));
        for (bare_names, minimum, group_bytes) in [
            (true, 8, size_of::<(Name<'_>, (Vec<usize>, Buckets<'_>))>()),
            (false, 1, size_of::<(Name<'_>, Buckets<'_>)>()),
        ] {
            let plan = MatcherGroups::compile(8, descriptors(), minimum, 8, bare_names);
            let exact = 8
                * (group_bytes
                    + size_of::<usize>()
                    + size_of::<(Name<'_>, BTreeMap<&str, Vec<usize>>)>()
                    + size_of::<(&str, Vec<usize>)>()
                    + size_of::<Option<Vec<NodeHandle>>>());
            plan.collect(doc.root().into(), &MaterializationBudget::new(exact - 1))
                .unwrap_err();
            for _ in 0..2 {
                let result = plan
                    .collect(doc.root().into(), &MaterializationBudget::new(exact))
                    .unwrap()
                    .unwrap();
                assert_eq!(result.len(), 8);
                assert!(
                    result
                        .iter()
                        .all(|nodes| nodes.as_ref().is_some_and(Vec::is_empty))
                );
            }
        }
    }

    #[test]
    fn lookups_find_every_key_regardless_of_length_and_namespace() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root xmlns:n="urn:n">text<!--item--><?item value?><item v="10"/><item v="9"/><![CDATA[item]]><item v="bb"/><item v="a"/><n:item v="9"/><it v="9"/><item v="zz"/></root>"#,
        ))
        .unwrap();
        let rules = [
            (None, "item", "10"),
            (None, "item", "9"),
            (None, "item", "bb"),
            (None, "item", "a"),
            (Some("urn:n"), "item", "9"),
            (None, "it", "9"),
            (None, "item", "aa"),
            (None, "zz", "9"),
        ];
        let plan = MatcherGroups::compile(
            rules.len(),
            rules
                .iter()
                .enumerate()
                .map(|(i, &(ns, local, value))| (i, (ns, local), Some(((None, "v"), value)))),
            1,
            0,
            false,
        );
        let matches = plan
            .collect(doc.root().into(), &MaterializationBudget::default())
            .unwrap()
            .unwrap();
        let counts: Vec<_> = matches
            .iter()
            .map(|nodes| nodes.as_ref().unwrap().len())
            .collect();
        assert_eq!(counts, [1, 1, 1, 1, 1, 1, 0, 0]);
    }

    #[cfg(feature = "schematron")]
    #[test]
    fn several_rule_owners_share_one_walk_and_each_claims_its_first_match() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<root><item kind="a"/><item kind="b"/><other/></root>"#,
        ))
        .unwrap();
        let descriptors = || {
            [
                (0, (None, "item"), Some(((None, "kind"), "b"))),
                (1, (None, "item"), None),
                (2, (None, "item"), None),
                (3, (None, "item"), Some(((None, "kind"), "a"))),
                (4, (None, "other"), None),
            ]
            .into_iter()
        };
        let plan = MatcherGroups::rules(Box::new([0, 0, 1, 1, 2]), descriptors());
        let counts = |active: fn(usize) -> bool, budget| {
            plan.collect_rules(doc.root().into(), &budget, active)
                .map(|matches| {
                    matches
                        .unwrap()
                        .iter()
                        .map(|nodes| nodes.as_ref().map(Vec::len))
                        .collect::<Vec<_>>()
                })
        };
        let all = counts(|_| true, MaterializationBudget::default()).unwrap();
        assert_eq!(all, [Some(1), Some(1), Some(2), Some(0), Some(1)]);
        let without_middle = counts(|owner| owner != 1, MaterializationBudget::default()).unwrap();
        assert_eq!(without_middle, [Some(1), Some(1), None, None, Some(1)]);

        let charge = |descriptor: &Descriptor<'_>| {
            size_of::<(Name<'_>, Buckets<'_>)>()
                + size_of::<usize>()
                + descriptor.2.map_or(size_of::<Vec<usize>>(), |_| {
                    size_of::<(Name<'_>, BTreeMap<&str, Vec<usize>>)>()
                        + size_of::<(&str, Vec<usize>)>()
                })
        };
        let exact = descriptors()
            .filter(|descriptor| descriptor.0 < 2 || descriptor.0 == 4)
            .map(|descriptor| charge(&descriptor))
            .sum::<usize>()
            + 5 * size_of::<Option<Vec<NodeHandle>>>()
            + 3 * size_of::<NodeHandle>();
        counts(|owner| owner != 1, MaterializationBudget::new(exact - 1)).unwrap_err();
        counts(|owner| owner != 1, MaterializationBudget::new(exact)).unwrap();

        let single = MatcherGroups::rules(Box::new([0; 5]), descriptors());
        assert!(
            single
                .collect_rules(doc.root().into(), &MaterializationBudget::new(0), |_| true)
                .unwrap()
                .is_none()
        );
    }

    #[cfg(feature = "schematron")]
    #[test]
    fn resolved_groups_follow_each_documents_atoms_and_keep_absent_rules_prepared() {
        let plan = MatcherGroups::rules(
            Box::new([0, 0, 1, 1, 1, 1, 1]),
            [
                (
                    0,
                    (Some("urn:items"), "item"),
                    Some(((Some("urn:attrs"), "kind"), "x")),
                ),
                (1, (Some("urn:items"), "item"), None),
                (2, (Some("urn:missing"), "item"), None),
                (3, (None, "ghost"), None),
                (
                    4,
                    (Some("urn:items"), "item"),
                    Some(((Some("urn:missing"), "kind"), "x")),
                ),
                (
                    5,
                    (Some("urn:items"), "item"),
                    Some(((Some("urn:attrs"), "ghost"), "x")),
                ),
                (6, (Some("urn:items"), "item"), None),
            ]
            .into_iter(),
        );
        let documents = [
            "<root xmlns:i='urn:items' xmlns:a='urn:attrs'><i:item a:kind='x'/><i:item a:kind='y'/></root>",
            "<different extra='spare' xmlns:a='urn:attrs' xmlns:i='urn:items'><i:item a:kind='x'/><i:item a:kind='y'/></different>",
        ]
        .map(|source| Document::parse(StringEventReader::from_str(source)).unwrap());
        assert_ne!(
            documents[0].interner().get("item"),
            documents[1].interner().get("item"),
            "the control must use different atom layouts"
        );
        for document in &documents {
            let children: Vec<_> = document
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .map(|element| element.as_node().handle())
                .collect();
            let matches = plan
                .collect_rules(
                    document.root().into(),
                    &MaterializationBudget::default(),
                    |_| true,
                )
                .unwrap()
                .unwrap();
            assert_eq!(matches[0].as_deref(), Some(&children[..1]));
            assert_eq!(matches[1].as_deref(), Some(&children[1..]));
            for nodes in &matches[2..6] {
                assert_eq!(nodes.as_deref(), Some([].as_slice()));
            }
            assert_eq!(matches[6].as_deref(), Some(children.as_slice()));
        }
    }

    #[test]
    fn discarded_template_groups_still_charge_but_ineligible_rules_do_not() {
        let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let descriptors = || (0..7).map(|i| (i, (None, "item"), Some(((None, "kind"), "a"))));
        let templates = MatcherGroups::compile(8, descriptors(), 8, 0, true);
        templates
            .collect(doc.root().into(), &MaterializationBudget::new(0))
            .unwrap_err();
        assert!(
            templates
                .collect(doc.root().into(), &MaterializationBudget::default())
                .unwrap()
                .is_none()
        );
        let rules = MatcherGroups::compile(8, descriptors(), 1, 8, false);
        assert!(
            rules
                .collect(doc.root().into(), &MaterializationBudget::new(0))
                .unwrap()
                .is_none()
        );
    }

    #[cfg(feature = "schematron")]
    #[test]
    fn collect_rules_returns_empty_matches_when_all_rule_names_are_absent() {
        let doc = Document::parse(StringEventReader::from_str("<root><present/></root>")).unwrap();
        let plan = MatcherGroups::rules(
            Box::new([0; 8]),
            (0..8).map(|i| (i, (None, "absent"), None)),
        );
        let matches = plan
            .collect_rules(doc.root().into(), &MaterializationBudget::default(), |_| {
                true
            })
            .unwrap()
            .expect("grouped rules");
        assert_eq!(matches.len(), 8);
        assert!(
            matches
                .iter()
                .all(|nodes| nodes.as_deref() == Some([].as_slice()))
        );
    }

    #[test]
    fn name_order_orders_namespaces_consistently_for_equal_local_names() {
        assert_eq!(name_order((None, "item"), (None, "item")), Ordering::Equal);
        assert_eq!(
            name_order((None, "item"), (Some("urn:a"), "item")),
            Ordering::Less
        );
        assert_eq!(
            name_order((Some("urn:a"), "item"), (None, "item")),
            Ordering::Greater
        );
        assert_eq!(
            name_order((Some("urn:a"), "item"), (Some("urn:b"), "item")),
            Ordering::Less
        );
    }

    #[test]
    fn name_map_sorts_entries_by_name_order() {
        let sorted = name_map([((None, "bb"), 1usize), ((None, "a"), 2)].into_iter());
        assert_eq!(sorted[0].0.1.as_ref(), "a");
        assert_eq!(sorted[0].1, 2);
        assert_eq!(sorted[1].0.1.as_ref(), "bb");
        assert_eq!(sorted[1].1, 1);
    }

    #[cfg(any(feature = "xslt", feature = "schematron"))]
    struct CountingNavigator<'a> {
        inner: &'a Document,
        child_probes: crate::UsizeCell,
    }

    #[cfg(any(feature = "xslt", feature = "schematron"))]
    impl crate::dom::NodeStorage for CountingNavigator<'_> {
        fn local_len(&self) -> usize {
            self.inner.storage_len()
        }
        fn local_resolve(
            &self,
            handle: NodeHandle,
        ) -> core::result::Result<usize, crate::dom::NodeAccessError> {
            self.inner.storage_resolve(handle)
        }
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.inner.storage_handle(position)
        }
        fn local_root(&self) -> usize {
            self.inner.storage_root()
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            self.inner.storage_kind(c)
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            self.inner.storage_parent(c)
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            self.child_probes.set(self.child_probes.get() + 1);
            self.inner.storage_first_child(c)
        }
        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            self.inner.storage_next_sibling(c)
        }
        fn local_prev_sibling(&self, c: usize) -> Option<usize> {
            self.inner.storage_prev_sibling(c)
        }
        fn local_first_attribute(&self, c: usize) -> Option<usize> {
            self.inner.storage_first_attribute(c)
        }
        fn local_next_attribute(&self, c: usize) -> Option<usize> {
            self.inner.storage_next_attribute(c)
        }
        fn local_first_namespace(&self, c: usize) -> Option<usize> {
            self.inner.storage_first_namespace(c)
        }
        fn local_next_namespace(&self, c: usize) -> Option<usize> {
            self.inner.storage_next_namespace(c)
        }
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            self.inner.storage_same_node(a, b)
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            self.inner.storage_document_order(a, b)
        }
        fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
            self.inner.storage_expanded_name(c)
        }
        fn local_qname(&self, c: usize) -> Option<crate::QName> {
            self.inner.storage_qname(c)
        }
        fn local_string_value(&self, c: usize) -> alloc::borrow::Cow<'_, str> {
            self.inner.storage_string_value(c)
        }
        fn local_interner(&self) -> &Interner {
            self.inner.interner()
        }
        fn local_pi_target(&self, c: usize) -> Option<&str> {
            self.inner.storage_pi_target(c)
        }
        fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
            self.inner.storage_namespace_node_name(c)
        }
        fn local_namespace_binding(&self, c: usize) -> Option<(Option<crate::Atom>, crate::Atom)> {
            self.inner.storage_namespace_binding(c)
        }
    }

    #[cfg(any(feature = "xslt", feature = "schematron"))]
    #[test]
    fn collect_and_collect_rules_skip_tree_walk_when_resolved_groups_are_empty() {
        let doc = Document::parse(StringEventReader::from_str("<root><present/></root>")).unwrap();
        let root_handle = doc.root().as_node().handle();

        #[cfg(feature = "xslt")]
        let nav_xslt = CountingNavigator {
            inner: &doc,
            child_probes: crate::UsizeCell::new(0),
        };
        #[cfg(feature = "xslt")]
        let plan_xslt = MatcherGroups::templates(8, (0..8).map(|i| (i, (None, "absent"), None)));
        #[cfg(feature = "xslt")]
        let result_xslt = plan_xslt
            .collect(
                NodeRef::new(&nav_xslt, root_handle),
                &MaterializationBudget::default(),
            )
            .unwrap()
            .expect("prepared template groups");
        #[cfg(feature = "xslt")]
        assert_eq!(result_xslt.len(), 8);
        #[cfg(feature = "xslt")]
        assert_eq!(nav_xslt.child_probes.get(), 0);

        #[cfg(feature = "schematron")]
        {
            let nav = CountingNavigator {
                inner: &doc,
                child_probes: crate::UsizeCell::new(0),
            };
            let plan = MatcherGroups::rules(
                Box::new([0; 8]),
                (0..8).map(|i| (i, (None, "absent"), None)),
            );
            let result = plan
                .collect_rules(
                    NodeRef::new(&nav, root_handle),
                    &MaterializationBudget::default(),
                    |_| true,
                )
                .unwrap()
                .expect("prepared rule groups");
            assert_eq!(result.len(), 8);
            assert_eq!(nav.child_probes.get(), 0);
        }
    }
}
