//! Compiled XSLT match patterns.
//!
//! A template's match pattern depends only on the stylesheet.
//! The compiler compiles it once instead of parsing its source text again on every `transform` call.

use crate::dom::{Navigator, NodeRef};
use crate::xpath::XPath;
use crate::xslt::helpers::is_valid_qname;
use crate::{Result, split_qname_validated};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;

/// One alternative of a match pattern, compiled at stylesheet-compile time.
#[derive(Debug)]
pub(super) enum PatternAlt {
    /// The `/` alternative: selects the start (root) node directly.
    Root,
    /// A compiled location-path alternative (the alternative anchored as an absolute/descendant
    /// path, then compiled once).
    Path(Arc<XPath>),
    /// A bare element `QName`, retained as an expanded string name so transform-time dispatch can
    /// scan source names directly instead of invoking the `XPath` evaluator.
    ElementName {
        namespace: Option<Box<str>>,
        local: Box<str>,
    },
    /// A `key(...)`-headed alternative, evaluated at transform time through the key machinery
    /// (which needs the constructed `Transform`), so it is not compiled here. Templates carrying
    /// such a pattern are routed through the key path by their `uses_key` flag.
    Key,
}

/// A template's match pattern (one alternative per element, since `xsl:template` alternatives are
/// split into one `Template` each).
pub(super) type CompiledPattern = Box<[PatternAlt]>;

/// Rewrite one pattern alternative into the location-path expression that the evaluator runs.
/// This preserves the anchors for absolute (`/`, `//`), `id(...)`, and relative steps.
/// Return `None` for the `/` alternative, which selects the start node directly.
fn pattern_alt_expr(part: &str) -> Option<String> {
    if part == "/" {
        None
    } else if part.starts_with("id(") {
        Some(part.into())
    } else if let Some(rest) = part.strip_prefix('/') {
        if let Some(after) = part.strip_prefix(
            // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "This inner strip_prefix is reached only after strip_prefix(\"/\") succeeded. Prefix xyzzy can never match there. Both the original double-slash branch and fallback reconstruct exactly the complete input: format!(\"//{after}\") equals format!(\"/{rest}\"). Both allocate one same-length result; only fixed-length prefix checks differ.")]
            "//",
        ) {
            Some(format!("//{after}"))
        } else {
            Some(format!("/{rest}"))
        }
    } else {
        Some(format!("//{part}"))
    }
}

/// Compile one pattern alternative.
/// An alternative that starts with `key(...)` waits until transform time.
/// Otherwise, compile the anchored expression now to report invalid patterns during compilation.
///
/// # Errors
/// Returns an error if the (non-`key`) alternative is not a valid location path.
pub(super) fn compile_alt(
    owner: NodeRef<'_, impl Navigator + ?Sized>,
    part: &str,
) -> Result<PatternAlt> {
    if part.starts_with("key(") {
        return Ok(PatternAlt::Key);
    }
    if is_valid_qname(part)
        && let Some((prefix, local)) = split_qname_validated(part)
    {
        let namespace = match prefix {
            Some(prefix) => match owner.namespace_for_prefix(Some(prefix)) {
                Some(namespace) => Some(namespace.into()),
                None => return compile_path_alt(part),
            },
            None => None,
        };
        return Ok(PatternAlt::ElementName {
            namespace,
            local: local.into(),
        });
    }
    compile_path_alt(part)
}

fn compile_path_alt(part: &str) -> Result<PatternAlt> {
    match pattern_alt_expr(part) {
        None => Ok(PatternAlt::Root),
        Some(expr) => Ok(PatternAlt::Path(Arc::new(XPath::compile(&expr)?))),
    }
}

#[cfg(test)]
mod tests {
    use super::pattern_alt_expr;

    #[test]
    fn interrupted_campaign_pattern_anchors_preserve_root_and_named_descendant_plans() {
        assert_eq!(pattern_alt_expr("/"), None);
        assert_eq!(pattern_alt_expr("//item").as_deref(), Some("//item"));
        assert_eq!(pattern_alt_expr("xyzzy").as_deref(), Some("//xyzzy"));
    }
}
