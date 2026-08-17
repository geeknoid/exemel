use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use crate::dom::{ElementRef, Navigator, NodeHandle, NodeRef};
use crate::{NodeKind, Result};

use super::{is_ncname, xi_error};

pub(super) fn check(
    holder: NodeRef<'_, dyn Navigator + '_>,
    selected: &[NodeHandle],
) -> Result<()> {
    for &handle in selected {
        let node = holder.document().resolve(handle).map_err(|error| {
            xi_error(&format!(
                "xpointer selection contains an invalid retained node handle: {error}"
            ))
        })?;
        if matches!(
            node.kind(),
            NodeKind::Document | NodeKind::Attribute | NodeKind::Namespace
        ) {
            return Err(xi_error("xpointer selection must contain child-list nodes"));
        }
        if !node.ancestors().any(|ancestor| ancestor == holder) {
            return Err(xi_error(
                "xpointer selection contains a node outside the included resource",
            ));
        }
    }
    Ok(())
}

pub(super) fn resolve(
    holder: NodeRef<'_, dyn Navigator + '_>,
    pointer: &str,
) -> Result<Vec<NodeHandle>> {
    let node = if let Some(inner) = pointer
        .strip_prefix("xpointer(")
        .and_then(|s| s.strip_suffix(')'))
    {
        xpointer(holder, inner.trim())?
    } else if let Some(inner) = pointer
        .strip_prefix("element(")
        .and_then(|s| s.strip_suffix(')'))
    {
        element(holder, inner)?
    } else if is_ncname(pointer) {
        find_id(holder, pointer, "xpointer barename did not match any id")?
    } else {
        return Err(xi_error("unsupported xpointer scheme"));
    };
    Ok(vec![node.handle()])
}

pub(super) fn xpointer<'a>(
    holder: NodeRef<'a, dyn Navigator + 'a>,
    inner: &str,
) -> Result<NodeRef<'a, dyn Navigator + 'a>> {
    if let Some(rest) = inner.strip_prefix("id(") {
        let close = rest
            .find(')')
            .ok_or_else(|| xi_error("malformed xpointer() id() call"))?;
        let literal = rest[..close].trim();
        let id = literal
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .or_else(|| literal.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
            .ok_or_else(|| xi_error("xpointer() id() argument must be a quoted string"))?;
        let node = find_id(holder, id, "xpointer() id() did not match")?;
        walk(node, rest[close + 1..].trim_start_matches('/'))
    } else if inner.starts_with('/') {
        element(holder, inner)
    } else {
        Err(xi_error(
            "unsupported xpointer() expression (XPath predicates are not supported here)",
        ))
    }
}

pub(super) fn walk<'a>(
    mut node: NodeRef<'a, dyn Navigator + 'a>,
    steps: &str,
) -> Result<NodeRef<'a, dyn Navigator + 'a>> {
    for step in steps.split('/').filter(|step| !step.is_empty()) {
        let n = step
            .parse()
            .map_err(|_error| xi_error("invalid xpointer child number"))?;
        node =
            nth_element(node, n).ok_or_else(|| xi_error("xpointer child number out of range"))?;
    }
    Ok(node)
}

pub(super) fn element<'a>(
    holder: NodeRef<'a, dyn Navigator + 'a>,
    inner: &str,
) -> Result<NodeRef<'a, dyn Navigator + 'a>> {
    let mut parts = inner.split('/');
    let first = parts.next().unwrap_or(
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "str::split yields at least one item, including for empty input, so this fallback is unreachable.")]
        "",
    );
    let mut node = if first.is_empty() {
        holder
    } else {
        find_id(holder, first, "xpointer element() id did not match")?
    };
    for step in parts {
        let n = step
            .parse()
            .map_err(|_error| xi_error("invalid xpointer element() child number"))?;
        node = nth_element(node, n)
            .ok_or_else(|| xi_error("xpointer element() child number out of range"))?;
    }
    if node == holder {
        return Err(xi_error("xpointer element() selected nothing"));
    }
    Ok(node)
}

fn nth_element<'a>(
    node: NodeRef<'a, dyn Navigator + 'a>,
    n: usize,
) -> Option<NodeRef<'a, dyn Navigator + 'a>> {
    n.checked_sub(1).and_then(|index| {
        node.children()
            .filter(|node| node.kind() == NodeKind::Element)
            .nth(index)
    })
}

fn find_id<'a>(
    holder: NodeRef<'a, dyn Navigator + 'a>,
    id: &str,
    message: &str,
) -> Result<NodeRef<'a, dyn Navigator + 'a>> {
    holder
        .element_by_id(id)
        .map(ElementRef::as_node)
        .ok_or_else(|| xi_error(message))
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;

    #[test]
    fn event_backed_pointer_helpers_keep_slash_steps_and_exact_rejection_diagnostics() {
        let document = Document::parse(StringEventReader::from_str(
            "<holder><item xml:id='chosen'><first/><second><target/></second></item></holder>",
        ))
        .expect("document");
        let holder = Navigator::resolve(
            &document,
            document
                .document_element_handle()
                .expect("holder")
                .as_node(),
        )
        .expect("holder");
        for pointer in [
            "xpointer(id('chosen')/2/1)",
            "xpointer(/1/2/1)",
            "element(chosen/2/1)",
        ] {
            let selected = resolve(holder, pointer).expect("supported selection");
            assert_eq!(selected.len(), 1);
            assert_eq!(document.local_name(selected[0]), Some("target"));
        }
        for (pointer, expected) in [
            ("missing", "xpointer barename did not match any id"),
            ("element(missing)", "xpointer element() id did not match"),
            (
                "element(/not-a-number)",
                "invalid xpointer element() child number",
            ),
            (
                "xpointer(unsupported())",
                "unsupported xpointer() expression (XPath predicates are not supported here)",
            ),
            ("xpointer(id('chosen')x1)", "invalid xpointer child number"),
            (
                "xpointer(id('chosen')\0/1)",
                "invalid xpointer child number",
            ),
            (
                "xpointer(id('chosen')/99)",
                "xpointer child number out of range",
            ),
            ("element()", "xpointer element() selected nothing"),
        ] {
            assert_eq!(
                resolve(holder, pointer)
                    .expect_err("rejected pointer")
                    .context(),
                Some(expected)
            );
        }
    }
}
