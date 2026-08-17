use super::{Stylesheet, XSL_NS, adjacent_to_character_data};
use crate::NodeKind;
use crate::dom::{NodeHandle, NodeRef};
use alloc::boxed::Box;
use alloc::vec::Vec;
use core::iter;
use hashbrown::HashTable;

#[derive(Clone, Copy)]
pub(in crate::xslt) enum ContentKind {
    Instruction,
    Literal,
    Extension,
    Text { emit: bool },
    Ignored,
}

#[derive(Clone, Copy)]
pub(in crate::xslt) struct ContentOp {
    pub(super) position: u32,
    pub(super) kind: ContentKind,
}

#[derive(Default)]
pub(in crate::xslt) struct BodyPrograms {
    programs: HashTable<(u32, Box<[ContentOp]>)>,
}

// #[gamma::skip(fn_value.one, fn_value.zero, parameter.default_shadow, literal.int_to_one, literal.int_to_zero, literal.int_increment, literal.int_decrement, tag="equivalent", reason="These safe digest changes only redistribute the immutable HashTable. insert_unique and find both use hash and always compare the complete ordinal; no digest or table iteration order is exposed.")]
// #[gamma::skip(expr.increment, tag = "equivalent", reason = "The widened u32 cannot overflow u64. The multiplication/rotation can equal u64::MAX only for inverse preimage 0x87eb6b5aa25512f3, outside u32, so the complete digest increment is safe too. Both perturbations only redistribute full-key-equality lookups; Into performs no arithmetic on the narrow key.")]
fn hash(ordinal: u32) -> u64 {
    let ordinal: u64 = ordinal.into();
    ordinal.wrapping_mul(0xf135_7aea_2e62_a9c5).rotate_left(26)
}

impl BodyPrograms {
    pub(in crate::xslt) fn compile(sheet: &Stylesheet) -> Self {
        let root = sheet.doc.root();
        let bodies = iter::once(root)
            .chain(root.descendants())
            .filter(|node| node.first_child().is_some())
            .count();
        let mut programs = Self {
            programs: HashTable::with_capacity(bodies),
        };
        for body in iter::once(root).chain(root.descendants()) {
            let count = body.children().count();
            if
            // #[gamma::skip(cond.always_false, tag="equivalent", reason="Compiling an empty body adds an empty program; body_program's uncached empty-body fallback returns the same empty operation slice. The zero-length Vec has no allocation.")]
            count == 0 {
                // #[gamma::skip(loop.delete_continue, tag="equivalent", reason="The only added execution is an empty body's zero-iteration operation loop and empty cache entry; body_program otherwise returns the same empty operation slice.")]
                continue;
            }
            let mut operations = Vec::with_capacity(count);
            for node in body.children() {
                let kind = match node.kind() {
                    NodeKind::Text | NodeKind::CData => {
                        let text = node.stylesheet_text().unwrap_or_default();
                        ContentKind::Text {
                            emit: !text.trim_ascii().is_empty()
                                || sheet
                                    .xml_space_scopes
                                    .get(node.position())
                                    .copied()
                                    .unwrap_or(
                                        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The stylesheet's immutable xml_space_scopes vector is populated for every position in doc.arena_len before BodyPrograms::compile visits admitted nodes. Each node.position is within that same extent, so get always returns Some and this fallback is unreachable.")]
                                        false,
                                    )
                                || adjacent_to_character_data(node),
                        }
                    }
                    NodeKind::Element if node.namespace_uri() == Some(XSL_NS) => {
                        ContentKind::Instruction
                    }
                    NodeKind::Element if sheet.is_extension_element(node) => ContentKind::Extension,
                    NodeKind::Element => ContentKind::Literal,
                    _ => ContentKind::Ignored,
                };
                operations.push(ContentOp {
                    position: node.compact_position(),
                    kind,
                });
            }
            programs.insert(body.compact_position(), operations.into_boxed_slice());
        }
        programs
    }

    fn insert(&mut self, ordinal: u32, operations: Box<[ContentOp]>) {
        self.programs
            .insert_unique(hash(ordinal), (ordinal, operations), |entry| hash(entry.0));
    }

    fn get(&self, ordinal: u32) -> Option<&[ContentOp]> {
        self.programs
            .find(hash(ordinal), |entry| entry.0 == ordinal)
            .map(|entry| entry.1.as_ref())
    }
}

impl Stylesheet {
    pub(in crate::xslt) fn body_program(&self, body: NodeHandle) -> &[ContentOp] {
        let node = NodeRef::new(self.doc.as_ref(), body);
        if let Some(program) = self.body_programs.get(node.compact_position()) {
            program
        } else {
            assert!(
                node.first_child().is_none(),
                "nonempty stylesheet body was not compiled"
            );
            &[]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BodyPrograms, ContentKind, ContentOp};
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::vec::Vec;

    #[test]
    fn adjacent_real_text_nodes_keep_the_whitespace_operation_executable() {
        use crate::dom::Document;
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'>\
             <xsl:template match='/'/></xsl:stylesheet>",
        ))
        .expect("stylesheet");
        let template = document
            .root()
            .as_node()
            .descendants()
            .find(|node| node.local_name() == Some("template"))
            .expect("template")
            .handle();
        for value in ["left", " ", "right"] {
            let text = document.create_text_handle(value).expect("text");
            document.append_child(template, text);
        }
        let sheet = crate::xslt::Stylesheet::compile(document)
            .expect("compile")
            .into_result()
            .expect("complete");
        let template = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("template"))
            .expect("template");
        let operations = sheet
            .body_programs
            .get(template.compact_position())
            .expect("compiled body");
        assert_eq!(operations.len(), 3);
        assert!(
            operations
                .iter()
                .all(|op| matches!(op.kind, ContentKind::Text { emit: true }))
        );
    }

    #[test]
    fn interrupted_campaign_body_programs_remain_reachable_across_hash_probe_groups() {
        let ordinals: Vec<_> = (0..65_536u32)
            .filter(|&ordinal| super::hash(ordinal).trailing_zeros() >= 7)
            .take(32)
            .collect();
        assert_eq!(ordinals.len(), 32);
        let mut programs = BodyPrograms {
            programs: hashbrown::HashTable::with_capacity(ordinals.len()),
        };
        for &ordinal in &ordinals {
            programs.insert(
                ordinal,
                Box::new([ContentOp {
                    position: ordinal,
                    kind: ContentKind::Ignored,
                }]),
            );
        }
        for &ordinal in &ordinals {
            assert_eq!(
                programs
                    .get(ordinal)
                    .expect("same hash used for insert and lookup")[0]
                    .position,
                ordinal
            );
        }
    }

    #[test]
    fn interrupted_campaign_body_plan_capacity_tracks_nonempty_bodies_not_leaf_count() {
        let source = format!(
            "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'>\
             <xsl:template match='/'><r>{}</r></xsl:template></xsl:stylesheet>",
            "<leaf/>".repeat(128),
        );
        let sheet = crate::xslt::test_support::compile(source).expect("valid stylesheet");
        let programs = BodyPrograms::compile(&sheet);
        assert!(!programs.programs.is_empty());
        assert!(programs.programs.capacity() <= programs.programs.len() * 2);
    }

    #[test]
    fn maximum_ordinal_program_keeps_its_complete_key_and_operation() {
        let mut programs = BodyPrograms::default();
        for ordinal in [0, u32::MAX] {
            programs.insert(
                ordinal,
                Box::new([ContentOp {
                    position: ordinal,
                    kind: ContentKind::Ignored,
                }]),
            );
        }
        assert_eq!(programs.get(0).expect("zero program")[0].position, 0);
        assert_eq!(
            programs.get(u32::MAX).expect("maximum program")[0].position,
            u32::MAX
        );
        assert!(programs.get(u32::MAX - 1).is_none());
    }

    #[test]
    fn programs_stay_reachable_when_the_table_grows() {
        let mut programs = BodyPrograms::default();
        for ordinal in 0..32 {
            let op = ContentOp {
                position: ordinal + 100,
                kind: ContentKind::Ignored,
            };
            programs.insert(ordinal, Box::new([op]));
        }
        for ordinal in 0..32 {
            let program = programs.get(ordinal).expect("inserted program");
            assert_eq!(program.len(), 1);
            assert_eq!(program[0].position, ordinal + 100);
        }
        assert!(programs.get(32).is_none());
    }
}
