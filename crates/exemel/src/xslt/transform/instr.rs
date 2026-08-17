use super::Transform;
use crate::dom::NodeHandle;
use crate::xslt::helpers::{attr_eq, expanded_name};
use crate::xslt::stylesheet::{Stylesheet, expand_ref_name};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Deref;

#[derive(Debug)]
pub(crate) enum DirectSelect {
    Context,
    Attribute(Box<str>),
    Child(Box<str>),
}

/// The names and elements of the `xsl:with-param` children of a call, in document order.
type WithParams = Box<[(Arc<str>, NodeHandle)]>;

fn with_params(call: crate::xslt::stylesheet_document::SheetRef<'_>) -> WithParams {
    call.child_elements()
        .filter(|element| element.local_name() == "with-param")
        .map(|element| {
            let param = element.as_node();
            let raw = param.stylesheet_attribute("name").unwrap_or_default();
            (expand_ref_name(param, raw).into(), param.handle())
        })
        .collect()
}

#[derive(Debug)]
pub(crate) struct Operand {
    pub(super) source: Box<str>,
    pub(super) direct: Option<DirectSelect>,
    pub(super) slot: Option<usize>,
}

impl Deref for Operand {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.source
    }
}

impl Operand {
    pub(in crate::xslt) fn new(source: &str, slot: Option<usize>) -> Self {
        Self {
            source: source.into(),
            direct: direct_select(source),
            slot,
        }
    }

    pub(in crate::xslt) fn link(&mut self, slot: Option<usize>) {
        self.slot = slot;
    }
}

/// The typed classification of an `xsl:*` instruction element, computed once per stylesheet node.
/// Variants carry the instruction's static attributes, which classification resolves from the DOM.
/// `XPath` and attribute-value template (AVT) strings still evaluate per context node during instantiation.
/// DOM dispatch and attribute extraction happen outside that frequent evaluation path.
#[derive(Debug)]
pub(crate) enum Instr {
    ValueOf {
        select: Operand,
        disable_esc: bool,
    },
    Text {
        value: Box<str>,
        disable_esc: bool,
    },
    ApplyTemplates {
        select: Option<Operand>,
        mode: Option<Box<str>>,
        params: WithParams,
    },
    ApplyImports,
    ForEach {
        select: Operand,
    },
    /// `xsl:sort` / `xsl:fallback`: handled by their parent, a no-op when reached directly.
    Noop,
    If {
        test: Operand,
    },
    Choose {
        whens: Vec<(NodeHandle, Operand)>,
        otherwise: Option<NodeHandle>,
    },
    Element {
        name: Box<str>,
        namespace: Option<Box<str>>,
        use_sets: Option<Box<str>>,
    },
    Attribute {
        name: Box<str>,
        namespace: Option<Box<str>>,
    },
    CopyOf {
        select: Operand,
    },
    Copy,
    Number {
        value: Option<Operand>,
    },
    CallTemplate {
        body: Option<NodeHandle>,
        params: WithParams,
    },
    Variable {
        name: Arc<str>,
    },
    Param {
        name: Arc<str>,
    },
    Message {
        terminate: bool,
    },
    Comment,
    ProcessingInstruction {
        name: Box<str>,
    },
    /// An unrecognized (extension) element: instantiate its `xsl:fallback` children.
    Other,
}

impl Instr {
    /// The text and `disable-output-escaping` flag of an `xsl:text` instruction.
    pub(in crate::xslt) fn literal_text(&self) -> Option<(&str, bool)> {
        match self {
            Self::Text { value, disable_esc } => Some((value, *disable_esc)),
            _ => None,
        }
    }
}

impl Stylesheet {
    /// Classify an `xsl:*` instruction element into a typed [`Instr`], memoized per stylesheet node.
    #[expect(
        clippy::too_many_lines,
        reason = "exact mutation directives keep each unreachable fallback in its own expression"
    )]
    pub(in crate::xslt) fn classify_instr(
        &self,
        instr: crate::xslt::stylesheet_document::SheetRef<'_>,
    ) -> &Instr {
        let ordinal = instr.position();
        if let Some(kind) = self.instr_cache.get(ordinal) {
            return kind.as_ref();
        }
        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Absent local names classify as Other: neither the empty fallback nor xyzzy is a recognized instruction name.")]
        let local = instr.local_name().unwrap_or("");
        let operand = |source: &str| {
            Operand::new(source, self.prepared.expression_slots.get(source).copied())
        };
        let kind = match local {
            "value-of" => Instr::ValueOf {
                select: operand(instr.stylesheet_attribute("select").unwrap_or(
                    // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Every public stylesheet compilation requires select on all XSLT value-of nodes before classification, even in forward-compatible mode; executable instructions are then cached immutably, so this fallback is unreachable.")]
                    ".",
                )),
                disable_esc: attr_eq(instr, "disable-output-escaping", "yes"),
            },
            "text" => Instr::Text {
                value: Transform::text_content(instr).into_boxed_str(),
                disable_esc: attr_eq(instr, "disable-output-escaping", "yes"),
            },
            "apply-templates" => Instr::ApplyTemplates {
                select: instr.stylesheet_attribute("select").map(operand),
                mode: instr
                    .stylesheet_attribute("mode")
                    .map(|m| expanded_name(instr, m).into()),
                params: with_params(instr),
            },
            "apply-imports" => Instr::ApplyImports,
            "for-each" => Instr::ForEach {
                select: operand(instr.stylesheet_attribute("select").unwrap_or(
                    // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Unconditional required-attribute validation precedes cached instruction classification and requires for-each/select, including forward-compatible stylesheets. This fallback is unreachable.")]
                    ".",
                )),
            },
            "sort" | "fallback" => Instr::Noop,
            "if" => Instr::If {
                test: operand(instr.stylesheet_attribute("test").unwrap_or(
                    // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Unconditional required-attribute validation precedes cached instruction classification and requires if/test, including forward-compatible stylesheets. This fallback is unreachable.")]
                    "false()",
                )),
            },
            "choose" => {
                let mut whens = Vec::new();
                let mut otherwise = None;
                for b in instr.child_elements() {
                    let local = b.local_name();
                    if local == "when" {
                        whens.push((
                            b.as_node().handle(),
                            operand(b.as_node().stylesheet_attribute("test").unwrap_or(
                                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Unconditional required-attribute validation precedes cached instruction classification and requires when/test, including forward-compatible stylesheets. This fallback is unreachable.")]
                                "false()",
                            )),
                        ));
                    } else if
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Unconditional choose content-model validation allows only XSLT when/otherwise elements. The preceding branch consumes every when, so the remaining local name is necessarily otherwise.")]
                    local == "otherwise" && otherwise.is_none() {
                        otherwise = Some(b);
                    }
                }
                Instr::Choose {
                    whens,
                    otherwise: otherwise.map(|element| element.as_node().handle()),
                }
            }
            "element" => Instr::Element {
                name: instr
                    .stylesheet_attribute("name")
                    .unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Unconditional required-attribute validation precedes cached instruction classification and requires element/name, including forward-compatible stylesheets. This fallback is unreachable.")]
                        "",
                    )
                    .into(),
                namespace: instr.stylesheet_attribute("namespace").map(Box::from),
                use_sets: instr
                    .stylesheet_attribute("use-attribute-sets")
                    .map(Box::from),
            },
            "attribute" => Instr::Attribute {
                name: instr
                    .stylesheet_attribute("name")
                    .unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Unconditional required-attribute validation precedes cached instruction classification and requires attribute/name, including forward-compatible stylesheets. This fallback is unreachable.")]
                        "",
                    )
                    .into(),
                namespace: instr.stylesheet_attribute("namespace").map(Box::from),
            },
            "copy-of" => Instr::CopyOf {
                select: operand(instr.stylesheet_attribute("select").unwrap_or(
                    // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Unconditional required-attribute validation precedes cached instruction classification and requires copy-of/select, including forward-compatible stylesheets. This fallback is unreachable.")]
                    ".",
                )),
            },
            "copy" => Instr::Copy,
            "number" => Instr::Number {
                value: instr.stylesheet_attribute("value").map(operand),
            },
            "call-template" => Instr::CallTemplate {
                body: instr
                    .stylesheet_attribute("name")
                    .and_then(|name| self.named.get(&expand_ref_name(instr, name)))
                    .copied(),
                params: with_params(instr),
            },
            "variable" => Instr::Variable {
                name: expand_ref_name(
                    instr,
                    instr.stylesheet_attribute("name").unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag="equivalent", reason="validate_required_attributes rejects every xsl:variable without name before instruction classification, including forward-compatible stylesheets.")]
                        "",
                    ),
                )
                .into(),
            },
            "param" => Instr::Param {
                name: expand_ref_name(
                    instr,
                    instr.stylesheet_attribute("name").unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag="equivalent", reason="validate_required_attributes rejects every xsl:param without name before instruction classification.")]
                        "",
                    ),
                )
                .into(),
            },
            "message" => Instr::Message {
                terminate: attr_eq(instr, "terminate", "yes"),
            },
            "comment" => Instr::Comment,
            "processing-instruction" => Instr::ProcessingInstruction {
                name: instr
                    .stylesheet_attribute("name")
                    .unwrap_or(
                        // #[gamma::skip(literal.str_to_xyzzy, tag="equivalent", reason="validate_required_attributes rejects missing processing-instruction names before classification; the fallback is unreachable.")]
                        "",
                    )
                    .into(),
            },
            _ => Instr::Other,
        };
        self.instr_cache
            .get_or_init(ordinal, || Arc::new(kind))
            .as_ref()
    }
}

pub(in crate::xslt) fn direct_select(source: &str) -> Option<DirectSelect> {
    if source == "." {
        return Some(DirectSelect::Context);
    }
    if let Some(name) = source.strip_prefix('@')
        && !name.contains(':')
        && crate::xslt::helpers::is_valid_qname(name)
    {
        return Some(DirectSelect::Attribute(name.into()));
    }
    if !source.contains(':') && crate::xslt::helpers::is_valid_qname(source) {
        return Some(DirectSelect::Child(source.into()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{DirectSelect, direct_select};

    #[test]
    fn interrupted_campaign_direct_selection_keeps_simple_attribute_and_child_plans() {
        assert!(matches!(direct_select("."), Some(DirectSelect::Context)));
        assert!(
            matches!(direct_select("@item"), Some(DirectSelect::Attribute(name)) if &*name == "item")
        );
        assert!(
            matches!(direct_select("item"), Some(DirectSelect::Child(name)) if &*name == "item")
        );
        for expression in ["@p:item", "p:item", "@", "item[1]", "item/child", "1bad"] {
            assert!(direct_select(expression).is_none(), "{expression}");
        }
    }
}
