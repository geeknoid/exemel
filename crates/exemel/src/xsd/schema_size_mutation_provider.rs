#![expect(clippy::unwrap_used, reason = "fixed test document handles")]

use super::XSD_NS;
use crate::dom::{DocumentIdentity, NodeAccessError, NodeHandle, NodeProvider};
use crate::model::{ExpandedName, NodeKind, QName};
use alloc::borrow::Cow;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub(super) struct SchemaProvider {
    identity: DocumentIdentity,
    variant: u8,
    generated_names: Vec<String>,
}

impl SchemaProvider {
    pub(super) fn new(variant: u8) -> Self {
        Self {
            identity: DocumentIdentity::new().unwrap(),
            variant,
            generated_names: if variant == 27 {
                (0..64).map(|i| format!("ns{i}")).collect()
            } else {
                Vec::new()
            },
        }
    }

    fn handle(&self, index: u32) -> NodeHandle {
        self.identity.handle(index).unwrap()
    }

    fn index(&self, node: NodeHandle) -> Result<usize, NodeAccessError> {
        self.identity.resolve(
            node,
            match self.variant {
                27 => 67,
                28 => 6,
                _ => 4,
            },
        )
    }
}

impl NodeProvider for SchemaProvider {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        if self.variant == 28 {
            for index in [2, 3, 0, 1, 4, 5] {
                visitor(self.handle(index));
            }
            return;
        }
        for index in 0..if self.variant == 27 { 67 } else { 4 } {
            visitor(self.handle(index));
        }
    }

    fn root_handle(&self) -> NodeHandle {
        self.handle(0)
    }

    fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError> {
        Ok(match self.index(node)? {
            0 => NodeKind::Document,
            4 if self.variant == 28 => NodeKind::Attribute,
            5 if self.variant == 28 => NodeKind::ProcessingInstruction,
            2 if matches!(self.variant, 8 | 12) => NodeKind::Text,
            2 if self.variant >=
                // #[gamma::skip(literal.int_decrement, tag="equivalent", reason="Lowering thirteen to twelve adds only variant twelve, already matched by the preceding Text arm for variants eight or twelve.")]
                13 =>
            {
                NodeKind::Attribute
            }
            1 | 2 => NodeKind::Element,
            _ => NodeKind::Namespace,
        })
    }

    fn parent(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        Ok(
            // #[gamma::skip(match_arm.never_matches, tag="timeout", reason="a0ab95ccf782/d8f40c3c7f5a: the only two unguarded nonfallback arms terminate ancestor traversal; removing either produces an ancestor cycle.")]
            match self.index(node)? {
                0 => None,
                1 => Some(self.handle(
                    // #[gamma::skip(literal.int_increment, tag="timeout", reason="5ca47edaff2f: handle one is this element itself, so ancestor traversal never advances.")]
                    0,
                )),
                2 if self.variant == 7 => None,
                2 if self.variant == 8 => Some(self.handle(0)),
                _ => Some(self.handle(1)),
            },
        )
    }

    fn first_child(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        Ok(match self.index(node)? {
            0 => Some(self.handle(1)),
            1 if self.variant == 28 => Some(self.handle(
                // #[gamma::skip(literal.int_to_zero, literal.int_to_one, tag="timeout", reason="745dbad4af61/4184249c7b81: a document or self child forms a traversal cycle.")]
                5,
            )),
            1 if self.variant >= 13 => None,
            1 => Some(self.handle(
                // #[gamma::skip(literal.int_decrement, tag="outofmem", reason="ae1783f7a729: a self child grows traversal storage without bound.")]
                2,
            )),
            _ => None,
        })
    }

    fn next_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.index(node).map(|_| None)
    }
    fn prev_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.index(node).map(|_| None)
    }
    fn first_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        Ok((self.index(node)? == 1 && self.variant >= 13).then(|| self.handle(2)))
    }
    fn next_attribute(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        Ok((
            // #[gamma::skip(logical.and_remove_left, tag="outofmem", reason="4aed8da9f443: returning attribute four after itself creates an unbounded attribute list.")]
            self.index(node)? == 2 && self.variant == 28
        )
        .then(|| self.handle(4)))
    }
    fn next_namespace(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        let index = self.index(node)?;
        Ok((self.variant == 27 && (3..66).contains(&index)).then(|| {
            self.handle(
                // #[gamma::skip(arith.add_to_mul, tag="outofmem", reason="8c000459a485: multiplying by one repeats the current namespace forever.")]
                u32::try_from(index).expect("fixture index fits") +
                // #[gamma::skip(literal.int_decrement, tag="outofmem", reason="3be2de9a2602: adding zero repeats the current namespace forever.")]
                1,
            )
        }))
    }

    fn first_namespace(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        Ok((self.index(node)? == 1 && self.variant != 0).then(|| self.handle(3)))
    }

    fn expanded_name(&self, node: NodeHandle) -> Result<Option<ExpandedName<'_>>, NodeAccessError> {
        Ok(match self.index(node)? {
            4 if self.variant == 28 => Some(ExpandedName::new(None, "second")),
            1 if self.variant == 23 => None,
            1 if self.variant == 21 => Some(ExpandedName::new(
                Some("http://www.w3.org/2000/xmlns/"),
                "schema",
            )),
            1 if self.variant == 9 => Some(ExpandedName::new(None, "schema")),
            1 => Some(ExpandedName::new(Some(XSD_NS), "schema")),
            2 if matches!(self.variant, 2 | 9 | 22) => None,
            2 if self.variant == 24 => Some(ExpandedName::new(
                Some("http://www.w3.org/2007/XMLSchema-versioning"),
                "typeUnavailable",
            )),
            2 if self.variant == 25 => Some(ExpandedName::new(Some(""), "version")),
            2 if self.variant == 27 => Some(ExpandedName::new(Some("urn:attribute"), "a")),
            2 if self.variant == 20 => Some(ExpandedName::new(None, "type")),
            2 if self.variant == 15 => Some(ExpandedName::new(Some("urn:attribute"), "a")),
            2 if self.variant == 17 => Some(ExpandedName::new(None, "xmlns")),
            2 if self.variant == 18 => Some(ExpandedName::new(None, "é")),
            2 if self.variant >= 13 => Some(ExpandedName::new(None, "a")),
            2 if self.variant == 10 => Some(ExpandedName::new(Some(XSD_NS), "different")),
            2 if self.variant == 11 => Some(ExpandedName::new(Some(XSD_NS), "bad:name")),
            2 => Some(ExpandedName::new(
                Some(if self.variant == 4 {
                    "urn:other"
                } else {
                    XSD_NS
                }),
                "element",
            )),
            _ => None,
        })
    }

    fn qname(&self, node: NodeHandle) -> Result<Option<QName<'_>>, NodeAccessError> {
        Ok(match self.index(node)? {
            4 if self.variant == 28 => Some(QName::local("second")),
            1 if self.variant == 9 => Some(QName::local("schema")),
            1 => Some(QName::prefixed("xs", "schema")),
            2 if matches!(self.variant, 1 | 9) => None,
            2 if self.variant == 24 => Some(QName::prefixed("vc", "typeUnavailable")),
            2 if self.variant == 25 => Some(QName::local("version")),
            2 if self.variant == 20 => Some(QName::local("type")),
            2 if self.variant == 14 => Some(QName::prefixed("p", "a")),
            2 if self.variant == 17 => Some(QName::local("xmlns")),
            2 if self.variant == 18 => Some(QName::local("é")),
            2 if self.variant >= 13 => Some(QName::local("a")),
            2 if self.variant == 11 => Some(QName::prefixed("xs", "bad:name")),
            2 => Some(QName::prefixed(
                if self.variant == 3 { "other" } else { "xs" },
                "element",
            )),
            _ => None,
        })
    }

    fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
        Ok(Cow::Borrowed(
            if self.variant == 28 && self.index(node)? == 4 {
                "second"
            } else if self.variant == 28 &&
                // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="For variant 28 the preceding if already resolved this immutable handle; otherwise short circuit skips this call.")]
                self.index(node)? == 5
            {
                "payload"
            } else if self.index(node)? == 2 && self.variant == 24 {
                "xml:lang"
            } else if
            // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The preceding unconditional index check returned successfully for this immutable handle and identity.")]
            self.index(node)? == 2 && self.variant == 20 {
                "0:string"
            } else if
            // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The preceding unconditional index check returned successfully for this immutable handle and identity.")]
            self.index(node)? == 2 && self.variant == 19 {
                "&"
            } else if
            // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The preceding unconditional index check returned successfully for this immutable handle and identity.")]
            self.index(node)? == 2 && self.variant >= 13 {
                "v"
            } else if
            // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="The preceding unconditional index check returned successfully for this immutable handle and identity.")]
            self.index(node)? == 2 && self.variant == 8 {
                "x"
            } else {
                ""
            },
        ))
    }

    fn pi_target(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
        Ok((self.index(node)? == 5 && self.variant == 28).then_some("inspect"))
    }

    fn base_uri(&self) -> Option<&str> {
        (self.variant == 28).then_some("https://source.test/schema.xml")
    }

    fn for_each_declared_id_attribute<'a>(&'a self, visitor: &mut dyn FnMut(ExpandedName<'a>)) {
        if self.variant == 28 {
            visitor(ExpandedName::new(None, "a"));
        }
    }

    fn namespace_node_name(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
        if self.variant == 27 {
            return Ok(self
                .index(node)?
                .checked_sub(3)
                .and_then(|i| self.generated_names.get(i))
                .map(String::as_str));
        }
        Ok((self.index(node)? == 3).then_some(if self.variant == 24 {
            "xml"
        } else if self.variant == 20 {
            "0"
        } else if self.variant == 5 {
            "other"
        } else {
            "xs"
        }))
    }

    fn namespace_binding(
        &self,
        node: NodeHandle,
    ) -> Result<Option<(Option<&str>, &str)>, NodeAccessError> {
        if self.variant == 27 {
            return Ok(self
                .namespace_node_name(node)?
                .map(|prefix| (Some(prefix), "urn:occupied")));
        }
        Ok((self.index(node)? == 3).then_some((
            Some(if self.variant == 24 {
                "xml"
            } else if self.variant == 20 {
                "0"
            } else if self.variant == 5 {
                "other"
            } else {
                "xs"
            }),
            if self.variant == 24 {
                ""
            } else if self.variant == 6 {
                "urn:other"
            } else {
                XSD_NS
            },
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec;

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one independent contract table covers all fixture variants"
    )]
    fn dec12_schema_provider_preserves_each_fixture_contract() {
        let child_names = [
            (Some(XSD_NS), "element", Some("xs"), "element"),
            (Some(XSD_NS), "element", None, ""),
            (None, "", Some("xs"), "element"),
            (Some(XSD_NS), "element", Some("other"), "element"),
            (Some("urn:other"), "element", Some("xs"), "element"),
            (Some(XSD_NS), "element", Some("xs"), "element"),
            (Some(XSD_NS), "element", Some("xs"), "element"),
            (Some(XSD_NS), "element", Some("xs"), "element"),
            (Some(XSD_NS), "element", Some("xs"), "element"),
            (None, "", None, ""),
            (Some(XSD_NS), "different", Some("xs"), "element"),
            (Some(XSD_NS), "bad:name", Some("xs"), "bad:name"),
            (Some(XSD_NS), "element", Some("xs"), "element"),
            (None, "a", None, "a"),
            (None, "a", Some("p"), "a"),
            (Some("urn:attribute"), "a", None, "a"),
            (None, "a", None, "a"),
            (None, "xmlns", None, "xmlns"),
            (None, "é", None, "é"),
            (None, "a", None, "a"),
            (None, "type", None, "type"),
            (None, "a", None, "a"),
            (None, "", None, "a"),
            (None, "a", None, "a"),
            (
                Some("http://www.w3.org/2007/XMLSchema-versioning"),
                "typeUnavailable",
                Some("vc"),
                "typeUnavailable",
            ),
            (Some(""), "version", None, "version"),
            (None, "a", None, "a"),
            (Some("urn:attribute"), "a", None, "a"),
            (None, "a", None, "a"),
        ];
        let child_values = [
            "", "", "", "", "", "", "", "", "x", "", "", "", "", "v", "v", "v", "v", "v", "v", "&",
            "0:string", "v", "v", "v", "xml:lang", "v", "v", "v", "v",
        ];
        for variant in 0..=28 {
            let provider = SchemaProvider::new(variant);
            let count = match variant {
                27 => 67,
                28 => 6,
                _ => 4,
            };
            assert_eq!(
                provider.generated_names.len(),
                if variant == 27 { 64 } else { 0 }
            );
            let expected_order: Vec<_> = if variant == 28 {
                [2, 3, 0, 1, 4, 5]
                    .into_iter()
                    .map(|i| provider.handle(i))
                    .collect()
            } else {
                (0..count).map(|i| provider.handle(i)).collect()
            };
            let mut visited = Vec::new();
            provider.visit_nodes(&mut |node| visited.push(node));
            assert_eq!(visited, expected_order, "variant {variant}");
            assert_eq!(provider.root_handle(), provider.handle(0));
            let root_name = match variant {
                9 => (None, "schema"),
                21 => (Some("http://www.w3.org/2000/xmlns/"), "schema"),
                23 => (None, ""),
                _ => (Some(XSD_NS), "schema"),
            };
            for index in 0..count {
                let node = provider.handle(index);
                let context = (variant, index);
                assert_eq!(provider.index(node), Ok(index as usize), "{context:?}");
                let kind = match index {
                    0 => NodeKind::Document,
                    1 => NodeKind::Element,
                    2 => match variant {
                        8 | 12 => NodeKind::Text,
                        13.. => NodeKind::Attribute,
                        _ => NodeKind::Element,
                    },
                    4 if variant == 28 => NodeKind::Attribute,
                    5 if variant == 28 => NodeKind::ProcessingInstruction,
                    _ => NodeKind::Namespace,
                };
                assert_eq!(provider.kind(node), Ok(kind), "{context:?}");
                let parent = match (index, variant) {
                    (0, _) | (2, 7) => None,
                    (1, _) | (2, 8) => Some(0),
                    _ => Some(1),
                };
                assert_eq!(
                    provider.parent(node),
                    Ok(parent.map(|i| provider.handle(i))),
                    "{context:?}"
                );
                let child = match (index, variant) {
                    (0, _) => Some(1),
                    (1, 28) => Some(5),
                    (1, 0..=12) => Some(2),
                    _ => None,
                };
                assert_eq!(
                    provider.first_child(node),
                    Ok(child.map(|i| provider.handle(i))),
                    "{context:?}"
                );
                assert_eq!(provider.next_sibling(node), Ok(None));
                assert_eq!(provider.prev_sibling(node), Ok(None));
                let attribute = match (index, variant) {
                    (1, 13..=28) => Some(2),
                    _ => None,
                };
                assert_eq!(
                    provider.first_attribute(node),
                    Ok(attribute.map(|i| provider.handle(i))),
                    "{context:?}"
                );
                assert_eq!(
                    provider.next_attribute(node),
                    Ok(match (index, variant) {
                        (2, 28) => Some(provider.handle(4)),
                        _ => None,
                    }),
                    "{context:?}"
                );
                assert_eq!(
                    provider.first_namespace(node),
                    Ok(match (index, variant) {
                        (1, 1..=28) => Some(provider.handle(3)),
                        _ => None,
                    }),
                    "{context:?}"
                );
                assert_eq!(
                    provider.next_namespace(node),
                    Ok(match (index, variant) {
                        (3..=65, 27) => Some(provider.handle(index + 1)),
                        _ => None,
                    }),
                    "{context:?}"
                );
                let (namespace, local) = match index {
                    1 => root_name,
                    2 => (
                        child_names[usize::from(variant)].0,
                        child_names[usize::from(variant)].1,
                    ),
                    4 if variant == 28 => (None, "second"),
                    _ => (None, ""),
                };
                let expected_name =
                    (!local.is_empty()).then(|| ExpandedName::new(namespace, local));
                assert_eq!(
                    provider.expanded_name(node),
                    Ok(expected_name),
                    "{context:?}"
                );
                let (prefix, local) = match index {
                    1 if variant == 9 => (None, "schema"),
                    1 => (Some("xs"), "schema"),
                    2 => (
                        child_names[usize::from(variant)].2,
                        child_names[usize::from(variant)].3,
                    ),
                    4 if variant == 28 => (None, "second"),
                    _ => (None, ""),
                };
                let lexical_name = (!local.is_empty()).then_some(match prefix {
                    Some(prefix) => QName::prefixed(prefix, local),
                    None => QName::local(local),
                });
                assert_eq!(provider.qname(node), Ok(lexical_name), "{context:?}");
                let value = match index {
                    2 => child_values[usize::from(variant)],
                    4 if variant == 28 => "second",
                    5 if variant == 28 => "payload",
                    _ => "",
                };
                assert_eq!(provider.string_value(node).unwrap(), value, "{context:?}");
                assert_eq!(
                    provider.pi_target(node),
                    Ok(match (index, variant) {
                        (5, 28) => Some("inspect"),
                        _ => None,
                    }),
                    "{context:?}"
                );
                let generated = format!("ns{}", index.saturating_sub(3));
                let prefix = match (index, variant) {
                    (3..=66, 27) => Some(generated.as_str()),
                    (3, 5) => Some("other"),
                    (3, 20) => Some("0"),
                    (3, 24) => Some("xml"),
                    (3, _) => Some("xs"),
                    _ => None,
                };
                assert_eq!(
                    provider.namespace_node_name(node),
                    Ok(prefix),
                    "{context:?}"
                );
                let uri = match variant {
                    6 => "urn:other",
                    24 => "",
                    27 => "urn:occupied",
                    _ => XSD_NS,
                };
                assert_eq!(
                    provider.namespace_binding(node),
                    Ok(prefix.map(|prefix| (Some(prefix), uri))),
                    "{context:?}"
                );
            }
            assert_eq!(
                provider.base_uri(),
                (variant == 28).then_some("https://source.test/schema.xml")
            );
            let mut ids = Vec::new();
            provider.for_each_declared_id_attribute(&mut |name| ids.push(name));
            assert_eq!(
                ids,
                if variant == 28 {
                    vec![ExpandedName::new(None, "a")]
                } else {
                    Vec::new()
                }
            );
            provider
                .index(provider.handle(count))
                .expect_err("exact fixture bound");
        }
    }

    #[test]
    fn dec12_schema_provider_rejects_foreign_and_out_of_range_handles() {
        let foreign = SchemaProvider::new(0).root_handle();
        for variant in [0, 27, 28] {
            let provider = SchemaProvider::new(variant);
            let bound = match variant {
                27 => 67,
                28 => 6,
                _ => 4,
            };
            for node in [foreign, provider.handle(bound)] {
                provider.index(node).expect_err("invalid handle");
                provider.kind(node).expect_err("invalid handle");
                provider.parent(node).expect_err("invalid handle");
                provider.first_child(node).expect_err("invalid handle");
                provider.next_sibling(node).expect_err("invalid handle");
                provider.prev_sibling(node).expect_err("invalid handle");
                provider.first_attribute(node).expect_err("invalid handle");
                provider.next_attribute(node).expect_err("invalid handle");
                provider.first_namespace(node).expect_err("invalid handle");
                provider.next_namespace(node).expect_err("invalid handle");
                provider.expanded_name(node).expect_err("invalid handle");
                provider.qname(node).expect_err("invalid handle");
                provider.string_value(node).expect_err("invalid handle");
                provider.pi_target(node).expect_err("invalid handle");
                provider
                    .namespace_node_name(node)
                    .expect_err("invalid handle");
                provider
                    .namespace_binding(node)
                    .expect_err("invalid handle");
            }
        }
    }
}
