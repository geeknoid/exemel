use super::NodeStorage;
use crate::{Atom, ExpandedName, Interner};
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum IdAttribute {
    Global(ExpandedName),
    #[cfg_attr(
        not(any(feature = "readwrite-dom", feature = "readonly-dom")),
        expect(dead_code, reason = "constructed by DOM stores")
    )]
    Scoped {
        element: Atom,
        attribute: Atom,
    },
}

impl IdAttribute {
    pub(super) const fn global(self) -> Option<ExpandedName> {
        match self {
            Self::Global(name) => Some(name),
            Self::Scoped { .. } => None,
        }
    }

    #[cfg(feature = "readwrite-dom")]
    pub(super) fn atoms(self) -> impl Iterator<Item = Atom> {
        match self {
            Self::Global(name) =>
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Dec13 4deafbfb3867: Callers only use these atoms for deduplicated name admission or interning; iteration order cannot change capacity or the remapped declaration.")]
            {
                [name.namespace, Some(name.local)]
            }
            Self::Scoped { element, attribute } =>
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Dec13 1aace3dc5774: Callers only use these atoms for deduplicated name admission or interning; iteration order cannot change capacity or the remapped declaration.")]
            {
                [Some(element), Some(attribute)]
            }
        }
        .into_iter()
        .flatten()
    }

    #[cfg(feature = "readwrite-dom")]
    pub(super) fn remap(self, source: &Interner, target: &mut Interner) -> Self {
        match self {
            Self::Global(name) => Self::Global(ExpandedName::new(
                name.namespace
                    .map(|atom| target.intern(source.resolve(atom))),
                target.intern(source.resolve(name.local)),
            )),
            Self::Scoped { element, attribute } => Self::Scoped {
                element: target.intern(source.resolve(element)),
                attribute: target.intern(source.resolve(attribute)),
            },
        }
    }
}

/// A qualified name as interned atoms, packed as the prefix code above the local part so that
/// comparing keys is one integer comparison.
type NameKey = u64;

/// An optional prefix atom as an integer: zero for none, else the atom index plus one.
fn prefix_code(prefix: Option<Atom>) -> u64 {
    // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Adding one to every optional-prefix code is injective and preserves prefix ordering; codes remain at most u32::MAX+1 in u64, and the interner's u32 byte budget actually bounds every atom below 2^31, so subsequent 32-bit packing cannot overflow.")]
    prefix.map_or(0, |prefix| {
        u64::from(prefix.index()) +
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Changing present-prefix codes from index+1 to index+2 leaves None at zero and all present codes distinct and ordered. The interner byte budget bounds atom indexes below 2^31, so these codes still fit the upper 32-bit field.")]
        1
    })
}

fn name_key(prefix: Option<Atom>, local: Atom) -> NameKey {
    (prefix_code(prefix) <<
        // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Distinct interned strings share a u32 total-byte budget. At most 65793 byte strings have length <=2; 2^31 distinct strings would therefore require at least 3*(2^31-65793)>u32::MAX bytes. Thus atom indexes and index+1 prefix codes fit 31 bits. Shifts 31, 32, and 33 all pack these nonoverlapping fields injectively in u64 with the same prefix-then-local ordering.")]
        32)
        | u64::from(local.index())
}

/// The ID declarations of one document, indexed so that testing an attribute does not scan the
/// declarations.
///
/// Element-scoped declarations are keyed by interned name parts, so the test compares atoms
/// instead of resolving and splitting strings. Build the matcher once the names it must match are
/// interned. A declaration whose parts are not interned cannot match any name in the document, so
/// it is left out.
pub(super) struct IdMatcher {
    /// The globally declared ID attribute names, sorted.
    globals: Vec<ExpandedName>,
    /// The distinct attribute keys of the scoped declarations, sorted.
    attributes: Vec<NameKey>,
    /// Where the declarations of each element local name start in `scoped`.
    owners: OwnerStarts,
    /// `(attribute, element prefix code)` of each scoped declaration, grouped by the element's local
    /// name and sorted within each group.
    scoped: Vec<(NameKey, u64)>,
}

impl IdMatcher {
    pub(super) fn new(declarations: &[IdAttribute], names: &Interner) -> Self {
        let mut globals = Vec::new();
        let mut pairs = Vec::new();
        for &declaration in declarations {
            let IdAttribute::Scoped { element, attribute } = declaration else {
                globals.extend(declaration.global());
                continue;
            };
            for_each_name_reading(attribute, names, &mut |prefix, local| {
                let attribute = name_key(prefix, local);
                for_each_name_reading(element, names, &mut |prefix, local| {
                    pairs.push((local.index(), attribute, prefix_code(prefix)));
                });
            });
        }
        globals.sort_unstable();
        // #[gamma::skip(iter.remove_dedup, tag = "equivalent", reason = "Binary-search membership is unchanged by duplicate equal keys.")]
        globals.dedup();
        pairs.sort_unstable();
        // #[gamma::skip(iter.remove_dedup, tag = "equivalent", reason = "Duplicate sorted pairs remain in the same owner range and cannot change binary-search membership.")]
        pairs.dedup();
        let mut attributes: Vec<NameKey> =
            pairs.iter().map(|&(_, attribute, _)| attribute).collect();
        attributes.sort_unstable();
        // #[gamma::skip(iter.remove_dedup, tag = "equivalent", reason = "Binary-search membership is unchanged by duplicate equal keys.")]
        attributes.dedup();
        let mut groups: Vec<(u32, usize)> = Vec::new();
        let mut scoped = Vec::with_capacity(pairs.len());
        for (owner, attribute, prefix) in pairs {
            if groups.last().is_none_or(|&(last, _)| last != owner) {
                groups.push((owner, scoped.len()));
            }
            scoped.push((attribute, prefix));
        }
        let owners = OwnerStarts::new(groups, scoped.len());
        Self {
            globals,
            attributes,
            owners,
            scoped,
        }
    }

    /// Whether a global declaration makes `name` an ID attribute name.
    pub(super) fn declares_global(&self, name: ExpandedName) -> bool {
        self.globals.binary_search(&name).is_ok()
    }

    /// Whether the attribute at `position` is ID-typed by one of the scoped declarations.
    #[inline]
    pub(super) fn matches_scoped(&self, source: &impl NodeStorage, position: usize) -> bool {
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "With no scoped declarations the helper necessarily finds no owner group and returns false.")]
        !self.scoped.is_empty() && self.matches_declared_scoped(source, position)
    }

    fn matches_declared_scoped(&self, source: &impl NodeStorage, position: usize) -> bool {
        let Some(name) = source.local_qname(position) else {
            return false;
        };
        let attribute = name_key(name.prefix, name.local);
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "An attribute absent from this aggregate index is absent from every owner range searched below.")]
        self.attributes.binary_search(&attribute).is_err() {
            return false;
        }
        let Some(owner) = source
            .local_parent(position)
            .and_then(|parent| source.local_qname(parent))
        else {
            return false;
        };
        let Some((start, end)) = self.owners.group(owner.local.index(), self.scoped.len()) else {
            return false;
        };
        self.scoped.get(start..end).is_some_and(|group| {
            group
                .binary_search(&(attribute, prefix_code(owner.prefix)))
                .is_ok()
        })
    }
}

/// Where the declarations of each element local name start in the grouped declarations. A group
/// ends where the next one starts.
enum OwnerStarts {
    /// Indexed by the atom index of the local name, when the largest index is small next to the
    /// number of groups.
    Direct(Vec<usize>),
    /// `(atom index, start)` sorted by atom index.
    Sparse(Vec<(u32, usize)>),
}

impl OwnerStarts {
    #[expect(
        clippy::blocks_in_conditions,
        reason = "blocks isolate exact mutation-directive AST scopes"
    )]
    fn new(groups: Vec<(u32, usize)>, total: usize) -> Self {
        let Some(&(last, _)) = groups.last() else {
            return Self::Sparse(groups);
        };
        let last = last as usize;
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Direct and Sparse encode the same declaration ranges; empty direct ranges and missing sparse groups both reject membership.")]
        {
            // #[gamma::skip(cond.always_true, relational.gt_to_ge, arith.mul_to_add, arith.mul_to_div, literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "groups is nonempty here; this threshold only chooses direct or sparse storage of the same grouped declarations. Both return the same nonempty ranges and both reject absent declarations in matches_declared_scoped.")]
            last >
                // #[gamma::skip(literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "This threshold selects only between equivalent Direct and Sparse owner indexes.")]
                16 * groups.len() +
                // #[gamma::skip(literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "This threshold selects only between equivalent Direct and Sparse owner indexes.")]
                1024
        } {
            return Self::Sparse(groups);
        }
        let mut starts = vec![0; last + 2];
        for (position, &(owner, start)) in groups.iter().enumerate() {
            let end = groups.get(position + 1).map_or(total, |&(_, next)| next);
            starts[owner as usize + 1] = end - start;
        }
        for index in
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "starts[0] is always zero: counts are stored at owner+1. The first prefix-sum step only adds this zero to starts[1], so starting at two gives identical owner ranges.")]
            1..starts.len()
        {
            starts[index] += starts[index - 1];
        }
        Self::Direct(starts)
    }

    /// The range of the declarations for the local name with atom index `owner`, if it has any.
    fn group(&self, owner: u32, total: usize) -> Option<(usize, usize)> {
        match self {
            Self::Direct(starts) => {
                let owner = owner as usize;
                Some((*starts.get(owner)?, *starts.get(owner + 1)?))
            }
            Self::Sparse(groups) => {
                let slot = groups
                    .binary_search_by_key(&owner, |&(local, _)| local)
                    .ok()?;
                let end = groups.get(slot + 1).map_or(total, |&(_, next)| next);
                Some((
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The successful binary search above proves slot is a valid groups index.")]
                    groups.get(slot)?.1,
                    end,
                ))
            }
        }
    }
}

/// Visit every reading of the interned lexical name `name` as a qualified name whose parts are all
/// interned: the whole name unprefixed, and the split at each colon. A name in the document has
/// the lexical form of `name` exactly when its atoms equal one of these readings.
fn for_each_name_reading(name: Atom, names: &Interner, visit: &mut impl FnMut(Option<Atom>, Atom)) {
    visit(None, name);
    let lexical = names.resolve(name);
    for (colon, _) in lexical.match_indices(':') {
        if let (Some(prefix), Some(local)) = (
            names.get(&lexical[..colon]),
            names.get(&lexical[colon + 1..]),
        ) {
            visit(Some(prefix), local);
        }
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::Document;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;

    #[test]
    fn optional_prefix_keys_do_not_alias_an_explicit_empty_prefix_from_an_edit() {
        let mut document = Document::new().expect("document");
        let root = document
            .append_element("r")
            .expect("root")
            .into_handle()
            .as_node();
        document
            .set_attribute_qualified(root, Some("urn:explicit"), Some(""), "key", "namespaced")
            .expect("editable qualified attribute");
        document
            .set_attribute(root, "key", "plain")
            .expect("plain attribute");
        let element = document.interner.get("r").expect("element");
        let attribute = document.interner.get("key").expect("attribute");
        let matcher = IdMatcher::new(
            &[IdAttribute::Scoped { element, attribute }],
            &document.interner,
        );
        for attribute in document
            .resolve_element(document.document_element_handle().expect("root"))
            .expect("element")
            .attributes()
        {
            assert_eq!(
                matcher.matches_scoped(&document, attribute.as_node().position()),
                attribute.value() == "plain"
            );
        }
    }

    #[test]
    fn direct_owner_ranges_accumulate_the_first_and_last_possible_groups() {
        let owners = OwnerStarts::new(vec![(0, 0), (1, 2), (3, 5)], 7);
        assert_eq!(owners.group(0, 7), Some((0, 2)));
        assert_eq!(owners.group(1, 7), Some((2, 5)));
        assert_eq!(owners.group(2, 7), Some((5, 5)));
        assert_eq!(owners.group(3, 7), Some((5, 7)));
        assert_eq!(owners.group(4, 7), None);
    }

    #[test]
    fn scoped_attribute_keys_do_not_alias_other_prefixes_at_the_same_local_name() {
        use core::fmt::Write as _;
        let mut xml = String::from("<r code='unprefixed'");
        for index in 0..32 {
            write!(xml, " xmlns:p{index}='urn:{index}' p{index}:code='{index}'")
                .expect("write fixture");
        }
        xml.push_str("/>");
        let mut document =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml))
                .expect("namespaced attributes");
        let attributes: Vec<_> = document
            .document_element()
            .expect("root")
            .attributes()
            .map(|attribute| attribute.as_node().position())
            .collect();
        let element = document.interner.get("r").expect("root name");
        for index in 0..32 {
            let prefix = document.interner.get(format!("p{index}"));
            let attribute = document.interner.intern(format!("p{index}:code"));
            let matcher = IdMatcher::new(
                &[IdAttribute::Scoped { element, attribute }],
                &document.interner,
            );
            for &position in &attributes {
                assert_eq!(
                    matcher.matches_scoped(&document, position),
                    document
                        .local_qname(position)
                        .expect("attribute name")
                        .prefix
                        == prefix,
                    "declaration p{index}:code, attribute {position}"
                );
            }
        }
    }

    #[test]
    fn a_detached_attribute_matches_no_scoped_declaration() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<!DOCTYPE r [<!ATTLIST r key ID #IMPLIED>]><r key='a'/>",
        ))
        .expect("valid ID declaration");
        let root = document.document_element_handle().expect("root").as_node();
        let ids = IdMatcher::new(&document.id_attributes, &document.interner);
        let attribute = document.remove_attribute(root, "key").expect("removed");
        assert!(document.local_parent(attribute.index()).is_none());
        assert!(document.local_qname(attribute.index()).is_some());
        assert!(!ids.matches_scoped(&document, attribute.index()));
    }

    #[test]
    fn a_colon_split_reading_needs_both_parts_interned() {
        let mut names = Interner::new();
        let element = names.intern("r");
        let attribute = names.intern("z:y");
        let unprefixed = IdMatcher::new(&[IdAttribute::Scoped { element, attribute }], &names);
        assert_eq!(unprefixed.attributes, [name_key(None, attribute)]);
        assert_eq!(unprefixed.scoped.len(), 1);

        let prefix = names.intern("z");
        let local = names.intern("y");
        let split = IdMatcher::new(&[IdAttribute::Scoped { element, attribute }], &names);
        let mut expected = [name_key(None, attribute), name_key(Some(prefix), local)];
        expected.sort_unstable();
        assert_eq!(split.attributes, expected);
        assert_eq!(split.scoped.len(), 2);
    }

    #[test]
    fn sparse_owner_starts_find_only_declared_owners() {
        let owners = OwnerStarts::new(vec![(5_000, 0), (6_000, 2)], 3);
        assert!(matches!(owners, OwnerStarts::Sparse(_)));
        assert_eq!(owners.group(5_000, 3), Some((0, 2)));
        assert_eq!(owners.group(6_000, 3), Some((2, 3)));
        assert_eq!(owners.group(7, 3), None);
    }

    #[test]
    fn unsorted_global_declarations_and_duplicates_preserve_membership() {
        let mut names = Interner::new();
        let declared: Vec<_> = ["first", "second", "third", "fourth"]
            .into_iter()
            .map(|name| ExpandedName::no_namespace(names.intern(name)))
            .collect();
        let missing = ExpandedName::no_namespace(names.intern("missing"));
        let matcher = IdMatcher::new(
            &[
                IdAttribute::Global(declared[3]),
                IdAttribute::Global(declared[0]),
                IdAttribute::Global(declared[2]),
                IdAttribute::Global(declared[1]),
                IdAttribute::Global(declared[0]),
            ],
            &names,
        );
        for name in declared {
            assert!(matcher.declares_global(name), "declared global ID name");
        }
        assert!(!matcher.declares_global(missing));
    }

    #[test]
    fn scoped_id_matching_keeps_element_and_attribute_prefixes_distinct() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'><p:item id='a' p:key='b'/><item id='c' p:key='d'/></r>",
        ))
        .expect("document");
        let prefixed_element = document.interner.intern("p:item");
        let prefixed_attribute = document.interner.intern("p:key");
        let plain_element = document.interner.intern("item");
        let plain_attribute = document.interner.intern("id");
        let matcher = IdMatcher::new(
            &[
                IdAttribute::Scoped {
                    element: prefixed_element,
                    attribute: prefixed_attribute,
                },
                IdAttribute::Scoped {
                    element: plain_element,
                    attribute: plain_attribute,
                },
            ],
            &document.interner,
        );
        let root = document.document_element().expect("root").as_node();
        for element in root.child_elements() {
            for attribute in element.attributes() {
                let expected = matches!(attribute.value().as_ref(), "b" | "c");
                assert_eq!(
                    matcher.matches_scoped(&document, attribute.as_node().position()),
                    expected,
                    "{}",
                    attribute.value(),
                );
            }
        }
    }

    #[test]
    fn scoped_xml_prefixed_ids_do_not_match_unprefixed_attributes() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<item key='plain' xml:key='qualified'/>",
        ))
        .expect("document");
        let element = document.interner.intern("item");
        let attribute = document.interner.intern("xml:key");
        let matcher = IdMatcher::new(
            &[IdAttribute::Scoped { element, attribute }],
            &document.interner,
        );
        for attribute in document.document_element().expect("root").attributes() {
            assert_eq!(
                matcher.matches_scoped(&document, attribute.as_node().position()),
                attribute.namespace_uri() == Some(crate::XML_NS_URI),
            );
        }
    }
}
