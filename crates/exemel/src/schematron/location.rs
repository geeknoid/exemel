//! The `XPath` location of a fired assertion's context node.

use crate::NodeKind;
use crate::dom::Navigator;
use alloc::string::String;
#[cfg(test)]
use alloc::vec::Vec;

/// Build an absolute `XPath` expression that selects `node` and nothing else.
///
/// Steps use `*[local-name()='x'][namespace-uri()='u'][n]` without namespace prefixes.
/// An SVRL reader has no access to the source document's prefix bindings.
/// Paths with prefixes require the reader to bind those same prefixes to the same URIs.
/// The reference XSLT implementations use this same form for `svrl:*/@location`.
///
/// The position predicate counts preceding siblings with the same expanded name, as required by its step.
/// Attributes end with a `/@*[...]` step. Namespace nodes end with a `/namespace::*[...]` step.
/// The document root is `/`.
#[cfg(test)]
pub(super) fn location_of(node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>) -> String {
    let mut steps = Vec::new();
    let mut current = node;
    while let Some(parent) = current.parent() {
        let mut step = String::new();
        push_step(current, None, &mut step);
        if !step.is_empty() {
            steps.push(step);
        }
        current = parent;
    }
    if steps.is_empty() {
        return String::from("/");
    }
    let mut out = String::new();
    for step in steps.iter().rev() {
        out.push('/');
        out.push_str(step);
    }
    out
}

#[cfg(test)]
pub(super) fn legacy_location(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    budget: &crate::xpath::MaterializationBudget,
) -> crate::Result<String> {
    let mut current = node;
    budget.charge(1)?;
    while let Some(parent) = current.parent() {
        let names = current
            .local_name()
            .unwrap_or_default()
            .len()
            .saturating_add(current.namespace_uri().unwrap_or_default().len())
            .saturating_add(current.namespace_node_name().unwrap_or_default().len());
        budget.charge(names.saturating_mul(8).saturating_add(256))?;
        current = parent;
    }
    Ok(location_of(node))
}

/// The most bytes a step adds besides its names and the quoting of names with both quote kinds.
pub(super) const STEP_OVERHEAD: usize = 64;

/// Append one location step selecting `node` among its siblings.
///
/// `position` is the step's position predicate when the caller already knows it.
pub(super) fn push_step(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    position: Option<usize>,
    out: &mut String,
) {
    match node.kind() {
        NodeKind::Attribute => {
            out.push_str("@*");
            push_name_predicates(
                node.local_name().unwrap_or_default(),
                node.namespace_uri().unwrap_or_default(),
                out,
            );
            return;
        }
        NodeKind::Namespace => {
            out.push_str("namespace::*[local-name()=");
            push_literal(node.namespace_node_name().unwrap_or_default(), out);
            out.push(']');
            return;
        }
        NodeKind::Element => {
            out.push('*');
            push_name_predicates(
                node.local_name().unwrap_or_default(),
                node.namespace_uri().unwrap_or_default(),
                out,
            );
        }
        NodeKind::Text | NodeKind::CData => out.push_str("text()"),
        NodeKind::Comment => out.push_str("comment()"),
        NodeKind::ProcessingInstruction => {
            out.push_str("processing-instruction()");
        }
        // Neither is addressable by a location step: the document node *is* the root of the path,
        // and the XPath data model has no node for a doctype. Neither can be a rule context.
        NodeKind::Document | NodeKind::DocumentType => return,
    }
    push_position(position.unwrap_or_else(|| sibling_position(node)), out);
}

/// Append `/*[local-name()='…'][namespace-uri()='…'][n]`, one element step of an absolute path.
pub(super) fn push_element_step(local: &str, namespace: &str, position: usize, out: &mut String) {
    out.push_str("/*");
    push_name_predicates(local, namespace, out);
    push_position(position, out);
}

/// Append `[local-name()='…'][namespace-uri()='…']` for a named node.
fn push_name_predicates(local: &str, namespace: &str, out: &mut String) {
    out.reserve(local.len() + namespace.len() + STEP_OVERHEAD);
    #[cfg(all(test, feature = "std"))]
    let reserved_capacity = out.capacity();
    out.push_str("[local-name()=");
    push_literal(local, out);
    out.push_str("][namespace-uri()=");
    push_literal(namespace, out);
    out.push(']');
    #[cfg(all(test, feature = "std"))]
    if out.capacity() != reserved_capacity {
        crate::dom::campaign_work::record(crate::dom::campaign_work::Work::SchematronNameGrowth);
    }
}

/// Append the position predicate `[position]`.
fn push_position(position: usize, out: &mut String) {
    out.push('[');
    out.push_str(itoa::Buffer::new().format(position));
    out.push(']');
}

/// The 1-based position of `node` among the preceding siblings its step also selects.
fn sibling_position(node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>) -> usize {
    let kind = node.kind();
    let name = node.raw_expanded_name();
    let mut position = 1;
    let mut preceding = node.prev_sibling();
    while let Some(sibling) = preceding {
        let same = match kind {
            NodeKind::Element => {
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Only element siblings can share this Some expanded name; child-list non-elements have no expanded name.")]
                sibling.kind() == NodeKind::Element && sibling.raw_expanded_name() == name
            }
            // `text()` selects both text and CDATA nodes, so they share one numbering.
            NodeKind::Text | NodeKind::CData => {
                matches!(sibling.kind(), NodeKind::Text | NodeKind::CData)
            }
            other => sibling.kind() == other,
        };
        if same {
            position += 1;
        }
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The sibling walk must advance to terminate.")]
        preceding = sibling.prev_sibling();
    }
    position
}

/// Append an `XPath` 1.0 string literal denoting `value`.
///
/// `XPath` 1.0 literals have no escape character.
/// Use a quote character that the value does not contain.
/// If the value contains both quote characters, assemble it with `concat()`.
/// No XML name or legal URI reference contains both.
pub(super) fn push_literal(value: &str, out: &mut String) {
    if !value.contains('\'') {
        out.push('\'');
        out.push_str(value);
        out.push('\'');
    } else if !value.contains('"') {
        out.push('"');
        out.push_str(value);
        out.push('"');
    } else {
        out.push_str("concat(");
        for (i, part) in value.split('\'').enumerate() {
            if i > 0 {
                out.push_str(",\"'\",");
            }
            out.push('\'');
            out.push_str(part);
            out.push('\'');
        }
        out.push(')');
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use crate::NodeKind;
    use alloc::string::String;

    use super::{location_of, push_literal};
    use crate::dom::ReadOnlyDocument as Document;
    use crate::dom::{LegacyNavigator, LegacyNavigatorExt};
    use crate::stream::adapters::StringEventReader;
    #[cfg(feature = "std")]
    use alloc::format;
    use alloc::vec::Vec;

    #[test]
    fn explicitly_supplied_step_positions_are_not_recomputed_from_siblings() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><n/><n/></r>",
        ))
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let second = root.children().nth(1).unwrap();
        let mut output = String::new();
        super::push_step(second, Some(17), &mut output);
        assert_eq!(output, "*[local-name()='n'][namespace-uri()=''][17]");
    }

    #[cfg(feature = "std")]
    #[test]
    fn long_location_names_reserve_once_without_multiplicative_scratch_growth() {
        let local = "x".repeat(256);
        let mut output = String::new();
        let ((), work) = crate::dom::campaign_work::observe(|| {
            super::push_element_step(&local, "", 1, &mut output);
        });
        assert_eq!(
            output,
            format!("/*[local-name()='{local}'][namespace-uri()=''][1]")
        );
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::SchematronNameGrowth));
        assert!(output.capacity() <= local.len() + super::STEP_OVERHEAD + 2);
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn legacy_locations_charge_root_and_named_steps_at_the_exact_boundary() {
        use crate::xpath::MaterializationBudget;

        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<p:root xmlns:p='urn:p'/>",
        ))
        .unwrap();
        let root = document.root().as_node();
        let budget = MaterializationBudget::new(1);
        assert_eq!(super::legacy_location(root, &budget).unwrap(), "/");
        assert_eq!(budget.remaining(), 0);
        let element = document.document_element().unwrap().as_node();
        let required = 1 + 8 * ("root".len() + "urn:p".len()) + 256;
        for allowance in [1, required - 1, required] {
            let budget = MaterializationBudget::new(allowance);
            let result = super::legacy_location(element, &budget);
            if allowance == required {
                assert_eq!(result.unwrap(), location_of(element));
                assert_eq!(budget.remaining(), 0);
            } else {
                result.expect_err("an underfunded path must return a budget error");
            }
        }
    }

    #[test]
    fn locations_cover_namespace_comment_pi_and_unaddressable_doctype_nodes() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<!DOCTYPE r><r xmlns:p="urn:p"><!--c--><?go data?></r>"#,
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let namespace = crate::dom::NodeRef::new(&doc, root)
            .as_element()
            .unwrap()
            .namespaces_in_scope()
            .map(|namespace| namespace.as_node().handle())
            .find(|&n| doc.namespace_node_name(n) == Some("p"))
            .unwrap();
        let comment = doc
            .cursor_children(root)
            .find(|&n| doc.kind(n) == NodeKind::Comment)
            .unwrap();
        let pi = doc
            .cursor_children(root)
            .find(|&n| doc.kind(n) == NodeKind::ProcessingInstruction)
            .unwrap();
        let doctype = doc
            .cursor_children(doc.root_handle().as_node())
            .find(|&n| doc.kind(n) == NodeKind::DocumentType)
            .unwrap();

        assert!(
            location_of(crate::dom::NodeRef::new(&doc, namespace))
                .ends_with("/namespace::*[local-name()='p']")
        );
        assert!(location_of(crate::dom::NodeRef::new(&doc, comment)).ends_with("/comment()[1]"));
        assert!(
            location_of(crate::dom::NodeRef::new(&doc, pi))
                .ends_with("/processing-instruction()[1]")
        );
        assert_eq!(location_of(crate::dom::NodeRef::new(&doc, doctype)), "/");

        #[cfg(feature = "readwrite-dom")]
        {
            use crate::dom::Document;
            let mut chars = Document::parse(StringEventReader::from_str("<r>a</r>")).unwrap();
            let chars_root = chars
                .document_element_handle()
                .map(crate::dom::ElementHandle::as_node)
                .unwrap();
            let cdata = chars.create_cdata_handle("b").unwrap();
            chars.append_child(chars_root, cdata);
            assert!(location_of(crate::dom::NodeRef::new(&chars, cdata)).ends_with("/text()[2]"));
        }
    }

    #[test]
    fn xpath_literal_uses_concat_when_both_quote_kinds_are_present() {
        let mut out = String::new();
        push_literal("a'b", &mut out);
        assert_eq!(out, "\"a'b\"");

        out.clear();
        push_literal("a'b\"c", &mut out);
        assert_eq!(out, "concat('a',\"'\",'b\"c')");
    }

    #[test]
    fn element_positions_count_only_siblings_with_the_same_expanded_name() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:a="urn:a"><x/><y/><a:x/><x/><a:x/></r>"#,
        ))
        .unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let children: Vec<_> = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .collect();
        assert!(
            location_of(crate::dom::NodeRef::new(&doc, children[3]))
                .ends_with("*[local-name()='x'][namespace-uri()=''][2]")
        );
        assert!(
            location_of(crate::dom::NodeRef::new(&doc, children[4]))
                .ends_with("*[local-name()='x'][namespace-uri()='urn:a'][2]")
        );
    }
}
