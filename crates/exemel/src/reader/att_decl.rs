//! Reader type `AttDecl`.

use crate::{Atom, XmlText};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::String;

#[cfg(test)]
mod interrupted_campaign_tests {
    use super::*;

    #[test]
    fn keyword_attribute_types_keep_their_static_spelling_without_allocating() {
        for keyword in [
            "CDATA", "ID", "IDREF", "IDREFS", "ENTITY", "ENTITIES", "NMTOKEN", "NMTOKENS",
        ] {
            assert!(
                matches!(AttDecl::type_name(keyword), Cow::Borrowed(actual) if actual == keyword)
            );
        }
    }

    #[test]
    fn absent_defaults_charge_nothing_and_yield_no_text() {
        let declaration = AttDecl {
            element_full: Box::from("r"),
            element_qname: Atom::XML,
            element: Atom::XML,
            attribute_full: Box::from("a"),
            attribute_qname: Atom::XMLNS,
            attribute: Atom::XMLNS,
            value: None,
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: false,
            att_type: Cow::Borrowed("CDATA"),
            required: false,
            external: false,
        };
        assert_eq!(declaration.default_text("a='value'"), None);
        assert_eq!(declaration.default_cost(), 0);
    }
}

#[derive(Clone, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "distinct attribute-declaration flags"
)]
pub(super) struct AttDecl {
    /// The element type name exactly as declared in the DTD (including any prefix).
    pub(super) element_full: Box<str>,
    /// The element type name exactly as declared, interned for parser-internal `QName` matching.
    pub(super) element_qname: Atom,
    /// The element type's local name, exposed through public declaration metadata.
    pub(super) element: Atom,
    /// The attribute name exactly as declared in the DTD (including any prefix).
    pub(super) attribute_full: Box<str>,
    pub(super) attribute_qname: Atom,
    pub(super) attribute: Atom,
    pub(super) value: Option<Box<str>>,
    /// Byte offset of a default that was written verbatim in the parser input. A start tag that
    /// sees the same input can then borrow the default instead of copying it per element.
    pub(super) value_offset: Option<usize>,
    pub(super) fixed: bool,
    pub(super) is_id: bool,
    /// True for any non-`CDATA` declared type (`ID`, `IDREF(S)`, `ENTITY(IES)`,
    /// `NMTOKEN(S)`, enumerated, `NOTATION`), which triggers tokenized attribute-value
    /// normalization (collapse internal space runs, strip leading/trailing spaces).
    pub(super) tokenized: bool,
    /// The declared type as written (`CDATA`, `ID`, `IDREF`, …, `NOTATION (a|b)`, or an
    /// enumeration `(a|b)`), used for attribute validity checks.
    pub(super) att_type: Cow<'static, str>,
    /// Whether the attribute was declared `#REQUIRED`.
    pub(super) required: bool,
    /// Whether this declaration came from the external subset (or an external parameter entity),
    /// for the Standalone Document Declaration validity constraint (XML 1.0 §2.9).
    pub(super) external: bool,
}

impl AttDecl {
    /// The declared type, without allocating for the keyword types every DTD repeats.
    pub(super) fn type_name(ty: &str) -> Cow<'static, str> {
        match ty {
            "CDATA" => Cow::Borrowed("CDATA"),
            "ID" => Cow::Borrowed("ID"),
            "IDREF" => Cow::Borrowed("IDREF"),
            "IDREFS" => Cow::Borrowed("IDREFS"),
            "ENTITY" => Cow::Borrowed("ENTITY"),
            "ENTITIES" => Cow::Borrowed("ENTITIES"),
            "NMTOKEN" => Cow::Borrowed("NMTOKEN"),
            "NMTOKENS" => Cow::Borrowed("NMTOKENS"),
            _ => Cow::Owned(String::from(ty)),
        }
    }

    /// What applying the default charges against the entity-expansion allowance: the attribute
    /// written out as `name=value`, so an empty default still costs its name. A declaration
    /// without a default costs nothing.
    pub(super) fn default_cost(&self) -> usize {
        self.value.as_ref().map_or(0, |value| {
            self.attribute_full
                .len()
                .saturating_add(1)
                .saturating_add(value.len())
        })
    }

    /// The default value, borrowed from `input` when it still holds the declared literal.
    pub(super) fn default_text<'b>(&self, input: &'b str) -> Option<XmlText<'b>> {
        let value = self.value.as_deref()?;
        Some(
            self.value_offset
                .and_then(|start| input.get(start..)?.get(..value.len()))
                .filter(|source| *source == value)
                .map_or_else(|| XmlText::Owned(Box::from(value)), XmlText::Borrowed),
        )
    }
}
