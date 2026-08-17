use super::{Document, NodeData, NodeIndex};
use core::iter;

use alloc::{vec, vec::Vec};

impl Document {
    pub(super) fn deep_equals_local(&self, a: NodeIndex, b: NodeIndex) -> bool {
        let mut stack = vec![(a, b)];
        while let Some((left, right)) = stack.pop() {
            if !self.node_equals_shallow_local(left, right) {
                return false;
            }
            // Queue the child pairs; a length mismatch is detected here rather than by a
            // separate recursive pass.
            let mut lc = self.nodes[left.get() as usize].first_child;
            let mut rc = self.nodes[right.get() as usize].first_child;
            loop {
                match (lc, rc) {
                    (Some(l), Some(r)) => {
                        stack.push((l, r));
                        lc = self.nodes[l.get() as usize].next;
                        rc = self.nodes[r.get() as usize].next;
                    }
                    (None, None) => {
                        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "Dec12 a53ce703c900/31ea084eaf4b: both cursors are exhausted and unchanged; continuing or deleting the break repeats this arm forever.")]
                        break;
                    }
                    _ => return false,
                }
            }
        }
        true
    }

    pub(super) fn node_equals_shallow_local(&self, a: NodeIndex, b: NodeIndex) -> bool {
        match (
            &self.nodes[a.get() as usize].data,
            &self.nodes[b.get() as usize].data,
        ) {
            (NodeData::Element { expanded: ea, .. }, NodeData::Element { expanded: eb, .. }) => {
                ea == eb
                    && self.attribute_sets_equal_local(a, b)
                    && self.namespaces_equal_local(a, b)
            }
            (
                NodeData::Attribute {
                    expanded: ea,
                    value: va,
                    ..
                },
                NodeData::Attribute {
                    expanded: eb,
                    value: vb,
                    ..
                },
            ) => ea == eb && self.text_value(*va) == self.text_value(*vb),
            (NodeData::Text(a), NodeData::Text(b))
            | (NodeData::CData(a), NodeData::CData(b))
            | (NodeData::Comment(a), NodeData::Comment(b)) => {
                self.text_value(*a) == self.text_value(*b)
            }
            (NodeData::Pi(a), NodeData::Pi(b)) => {
                let (a, b) = (self.pi_data(*a), self.pi_data(*b));
                a.target == b.target && a.data == b.data
            }
            (NodeData::Doctype(a), NodeData::Doctype(b)) => {
                let (a, b) = (self.doctype_data(*a), self.doctype_data(*b));
                a.name == b.name && a.public_id == b.public_id && a.system_id == b.system_id
            }
            (
                NodeData::Namespace {
                    prefix: pa,
                    uri: ua,
                },
                NodeData::Namespace {
                    prefix: pb,
                    uri: ub,
                },
            ) => pa == pb && ua == ub,
            (NodeData::Document, NodeData::Document) => true,
            _ => false,
        }
    }

    fn attribute_sets_equal_local(&self, a: NodeIndex, b: NodeIndex) -> bool {
        let attrs_a: Vec<_> = iter::successors(self.nodes[a.get() as usize].first_attr, |index| {
            self.nodes[index.get() as usize].next
        })
        .collect();
        let attrs_b: Vec<_> = iter::successors(self.nodes[b.get() as usize].first_attr, |index| {
            self.nodes[index.get() as usize].next
        })
        .collect();
        attrs_a.len() == attrs_b.len()
            && attrs_a.into_iter().all(|left| {
                attrs_b
                    .iter()
                    .any(|&right| self.node_equals_shallow_local(left, right))
            })
    }

    fn namespaces_equal_local(&self, a: NodeIndex, b: NodeIndex) -> bool {
        let namespaces_a: Vec<_> =
            iter::successors(self.nodes[a.get() as usize].first_ns, |index| {
                self.nodes[index.get() as usize].next
            })
            .collect();
        let namespaces_b: Vec<_> =
            iter::successors(self.nodes[b.get() as usize].first_ns, |index| {
                self.nodes[index.get() as usize].next
            })
            .collect();
        namespaces_a.len() == namespaces_b.len()
            && namespaces_a.into_iter().all(|left| {
                namespaces_b
                    .iter()
                    .any(|&right| self.node_equals_shallow_local(left, right))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::node_data::{DoctypeData, PiData};
    use crate::{ExpandedName, QName};

    type AttributeFixture<'a> = &'a [(&'a str, &'a str)];
    type NamespaceFixture<'a> = &'a [(Option<&'a str>, &'a str)];
    type MemberFixture<'a> = (&'a str, AttributeFixture<'a>, NamespaceFixture<'a>);

    fn allocate(document: &mut Document, data: NodeData) -> NodeIndex {
        document.alloc(data).expect("fixture node").storage_index()
    }

    fn element(document: &mut Document, name: &str) -> NodeIndex {
        document
            .create_element_handle(name)
            .expect("fixture element")
            .storage_index()
    }

    fn owned(
        document: &mut Document,
        owner: NodeIndex,
        attributes: &[(&str, &str)],
        namespaces: &[(Option<&str>, &str)],
    ) {
        let owner = document.node_handle(owner.get());
        let mut previous = None;
        for &(name, value) in attributes {
            let local = document.interner.intern(name);
            let value = document.store_text(value).expect("attribute text");
            previous = Some(
                document
                    .alloc_owned(
                        owner,
                        previous,
                        NodeData::Attribute {
                            name: QName::local(local),
                            expanded: ExpandedName::new(None, local),
                            value,
                        },
                    )
                    .expect("attribute"),
            );
        }
        previous = None;
        for &(prefix, uri) in namespaces {
            let prefix = prefix.map(|prefix| document.interner.intern(prefix));
            let uri = document.interner.intern(uri);
            previous = Some(
                document
                    .alloc_owned(owner, previous, NodeData::Namespace { prefix, uri })
                    .expect("namespace"),
            );
        }
    }

    #[test]
    fn gamma_shallow_equality_checks_each_payload_field_and_node_kind() {
        let mut document = Document::new().expect("document");
        let mut cases = Vec::new();
        for _ in 0..2 {
            cases.push(("document", allocate(&mut document, NodeData::Document)));
            for name in ["a", "b"] {
                cases.push((name, element(&mut document, name)));
            }
            for (key, name, value) in [
                ("attr-a-x", "a", "x"),
                ("attr-b-x", "b", "x"),
                ("attr-a-y", "a", "y"),
            ] {
                let local = document.interner.intern(name);
                let value = document.store_text(value).expect("attribute text");
                cases.push((
                    key,
                    allocate(
                        &mut document,
                        NodeData::Attribute {
                            name: QName::local(local),
                            expanded: ExpandedName::new(None, local),
                            value,
                        },
                    ),
                ));
            }
            for (key, text, kind) in [
                ("text-x", "x", 0),
                ("text-y", "y", 0),
                ("cdata-x", "x", 1),
                ("cdata-y", "y", 1),
                ("comment-x", "x", 2),
                ("comment-y", "y", 2),
            ] {
                let text = document.store_text(text).expect("text");
                let data = match kind {
                    0 => NodeData::Text(text),
                    1 => NodeData::CData(text),
                    _ => NodeData::Comment(text),
                };
                cases.push((key, allocate(&mut document, data)));
            }
            for (key, target, data) in [
                ("pi-a-x", "a", "x"),
                ("pi-b-x", "b", "x"),
                ("pi-a-y", "a", "y"),
            ] {
                let pi = document.store_pi(PiData {
                    target: target.into(),
                    data: data.into(),
                });
                cases.push((key, allocate(&mut document, NodeData::Pi(pi))));
            }
            for (key, name, public, system) in [
                ("dt-a-p-s", "a", Some("p"), Some("s")),
                ("dt-b-p-s", "b", Some("p"), Some("s")),
                ("dt-a-q-s", "a", Some("q"), Some("s")),
                ("dt-a-p-t", "a", Some("p"), Some("t")),
                ("dt-a-none-s", "a", None, Some("s")),
                ("dt-a-none-none", "a", None, None),
            ] {
                let doctype = document.store_doctype(DoctypeData {
                    name: name.into(),
                    public_id: public.map(Into::into),
                    system_id: system.map(Into::into),
                });
                cases.push((key, allocate(&mut document, NodeData::Doctype(doctype))));
            }
            for (key, prefix, uri) in [
                ("ns-p-u", Some("p"), "urn:u"),
                ("ns-q-u", Some("q"), "urn:u"),
                ("ns-p-v", Some("p"), "urn:v"),
                ("ns-none-u", None, "urn:u"),
            ] {
                let prefix = prefix.map(|prefix| document.interner.intern(prefix));
                let uri = document.interner.intern(uri);
                cases.push((
                    key,
                    allocate(&mut document, NodeData::Namespace { prefix, uri }),
                ));
            }
        }
        for &(left_key, left) in &cases {
            for &(right_key, right) in &cases {
                assert_eq!(
                    document.node_equals_shallow_local(left, right),
                    left_key == right_key,
                    "{left_key} ({left:?}), {right_key} ({right:?})"
                );
            }
        }
    }

    #[test]
    fn gamma_owned_member_sets_compare_all_members_independent_of_order() {
        let mut document = Document::new().expect("document");
        let fixtures: &[MemberFixture<'_>] = &[
            ("empty", &[], &[]),
            ("attrs", &[("a", "x"), ("b", "y")], &[]),
            ("attrs", &[("b", "y"), ("a", "x")], &[]),
            ("attr-first", &[("a", "different"), ("b", "y")], &[]),
            ("attr-last", &[("a", "x"), ("b", "different")], &[]),
            ("attr-short", &[("a", "x")], &[]),
            ("attr-name", &[("a", "x"), ("c", "y")], &[]),
            ("ns", &[], &[(Some("p"), "urn:p"), (Some("q"), "urn:q")]),
            ("ns", &[], &[(Some("q"), "urn:q"), (Some("p"), "urn:p")]),
            (
                "ns-first",
                &[],
                &[(Some("p"), "urn:other"), (Some("q"), "urn:q")],
            ),
            (
                "ns-last",
                &[],
                &[(Some("p"), "urn:p"), (Some("q"), "urn:other")],
            ),
            ("ns-short", &[], &[(Some("p"), "urn:p")]),
            (
                "ns-name",
                &[],
                &[(Some("p"), "urn:p"), (Some("s"), "urn:q")],
            ),
            (
                "both",
                &[("a", "x"), ("b", "y")],
                &[(None, "urn:d"), (Some("q"), "urn:q")],
            ),
            (
                "both",
                &[("b", "y"), ("a", "x")],
                &[(Some("q"), "urn:q"), (None, "urn:d")],
            ),
        ];
        let mut cases = Vec::new();
        for &(key, attributes, namespaces) in fixtures {
            let node = element(&mut document, "same");
            owned(&mut document, node, attributes, namespaces);
            cases.push((key, node, attributes, namespaces));
        }
        for &(left_key, left, left_attrs, left_ns) in &cases {
            for &(right_key, right, right_attrs, right_ns) in &cases {
                let attrs_equal = left_attrs.len() == right_attrs.len()
                    && left_attrs.iter().all(|member| right_attrs.contains(member));
                let ns_equal = left_ns.len() == right_ns.len()
                    && left_ns.iter().all(|member| right_ns.contains(member));
                assert_eq!(
                    document.attribute_sets_equal_local(left, right),
                    attrs_equal,
                    "attributes: {left_key}, {right_key}"
                );
                assert_eq!(
                    document.namespaces_equal_local(left, right),
                    ns_equal,
                    "namespaces: {left_key}, {right_key}"
                );
                assert_eq!(
                    document.node_equals_shallow_local(left, right),
                    left_key == right_key,
                    "elements: {left_key}, {right_key}"
                );
            }
        }
    }

    #[test]
    fn gamma_deep_equality_visits_every_ordered_child_and_checks_both_lengths() {
        use crate::stream::adapters::StringEventReader;

        let mut document = Document::new().expect("document");
        let fixtures = [
            ("empty", "<r/>"),
            ("empty", "<r></r>"),
            ("tree", "<r><a>one</a><b>two</b><c>three</c></r>"),
            ("tree", "<r><a>one</a><b>two</b><c>three</c></r>"),
            ("first", "<r><a>changed</a><b>two</b><c>three</c></r>"),
            ("middle", "<r><a>one</a><b>changed</b><c>three</c></r>"),
            ("last", "<r><a>one</a><b>two</b><c>changed</c></r>"),
            ("short", "<r><a>one</a><b>two</b></r>"),
            ("long", "<r><a>one</a><b>two</b><c>three</c><d/></r>"),
            ("order", "<r><c>three</c><b>two</b><a>one</a></r>"),
            ("name", "<s><a>one</a><b>two</b><c>three</c></s>"),
            ("nested", "<r><a><n>one</n></a><b/><c/></r>"),
            ("nested", "<r><a><n>one</n></a><b/><c/></r>"),
            ("nested-change", "<r><a><n>two</n></a><b/><c/></r>"),
        ];
        let mut cases = Vec::new();
        for (key, xml) in fixtures {
            let source = Document::parse(StringEventReader::from_str(xml)).expect("fixture");
            let root = document
                .append_document(&source)
                .expect("import")
                .as_node()
                .storage_index();
            cases.push((key, root));
        }
        for &(left_key, left) in &cases {
            for &(right_key, right) in &cases {
                assert_eq!(
                    document.deep_equals_local(left, right),
                    left_key == right_key,
                    "{left_key}, {right_key}"
                );
            }
        }
    }
}
