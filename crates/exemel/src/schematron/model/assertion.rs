use crate::xpath::XPath;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::sync::Arc;

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Debug)]
pub(crate) struct Assertion {
    pub(crate) kind: AssertKind,
    pub(crate) test: XPath,
    pub(crate) test_src: Arc<str>,
    pub(crate) id: Option<Arc<str>>,
    pub(crate) role: Option<Arc<str>>,
    pub(crate) message: Vec<MsgPart>,
    /// Ids of the `<diagnostic>`s referenced by this assertion's `@diagnostics`.
    pub(crate) diagnostics: super::AttachmentRefs,
    /// Ids of the `<property>`s referenced by this assertion's `@properties`.
    pub(crate) properties: super::AttachmentRefs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AssertKind {
    Assert,
    Report,
}

#[derive(Debug)]
pub(crate) enum MsgPart {
    Text(Box<str>),
    Literal {
        text: Box<str>,
        charges: LiteralCharges,
    },
    ValueOf(XPath),
    /// `<name>`: the context node's name.
    /// With `@path`, this is the name of the node selected by the compiled path expression (§5.4.6).
    Name(Option<XPath>),
}

/// The budget charges of a literal message: each text part's length, then the joined length.
#[derive(Debug)]
pub(crate) enum LiteralCharges {
    /// One text part of this many bytes, so the part and the joined text charge the same amount.
    Single(usize),
    Each(Box<[usize]>),
}

impl MsgPart {
    pub(crate) fn prepare_literal(parts: &mut Vec<Self>) {
        let mut texts = Vec::with_capacity(parts.len());
        for part in parts.iter() {
            let Self::Text(text) = part else {
                return;
            };
            texts.push(&**text);
        }
        let (raw, charges) = if let [text] = texts.as_slice() {
            (Cow::Borrowed(*text), LiteralCharges::Single(text.len()))
        } else {
            let mut charges = Vec::with_capacity(
                texts.len() +
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Only one temporary usize of spare Vec reservation is added; literal charges and all emitted text stay identical.")]
            1,
            );
            charges.extend(texts.iter().map(|text| text.len()));
            let raw = texts.concat();
            #[cfg(all(test, feature = "std"))]
            if charges.len() == charges.capacity() {
                crate::dom::campaign_work::record(
                    crate::dom::campaign_work::Work::SchematronLiteralGrowth,
                );
            }
            charges.push(raw.len());
            (
                Cow::Owned(raw),
                LiteralCharges::Each(charges.into_boxed_slice()),
            )
        };
        let text = raw
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .into_boxed_str();
        *parts = vec![Self::Literal { text, charges }];
    }

    /// Charges `budget` for a [`Self::Literal`] message and returns its text.
    pub(crate) fn render_literal(
        text: &str,
        charges: &LiteralCharges,
        budget: &crate::xpath::MaterializationBudget,
    ) -> crate::Result<String> {
        match charges {
            LiteralCharges::Single(bytes) => {
                budget.charge(*bytes)?;
                budget.charge(*bytes)?;
            }
            LiteralCharges::Each(charges) => {
                for &bytes in charges {
                    budget.charge(bytes)?;
                }
            }
        }
        Ok(String::from(text))
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::panic, clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use crate::xpath::MaterializationBudget;
    #[cfg(feature = "std")]
    use alloc::vec;

    #[cfg(feature = "std")]
    #[test]
    fn literal_charge_vectors_reserve_the_joined_text_slot_before_collecting_parts() {
        let mut parts = vec![MsgPart::Text("a ".into()), MsgPart::Text(" b".into())];
        let ((), work) =
            crate::dom::campaign_work::observe(|| MsgPart::prepare_literal(&mut parts));
        let [MsgPart::Literal { text, charges }] = parts.as_slice() else {
            panic!("literal");
        };
        assert_eq!(&**text, "a b");
        assert_eq!(
            MsgPart::render_literal(text, charges, &MaterializationBudget::new(8))
                .expect("exact charges"),
            "a b"
        );
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::SchematronLiteralGrowth));
    }

    #[test]
    fn literal_messages_charge_each_part_then_the_joined_text() {
        for (texts, joined, charged) in [
            (&[][..], "", 0),
            (&[" a  b "][..], "a b", 6 + 6),
            (&["ab ", " c"][..], "ab c", 3 + 2 + 5),
        ] {
            let mut parts = texts
                .iter()
                .map(|text| MsgPart::Text((*text).into()))
                .collect();
            MsgPart::prepare_literal(&mut parts);
            let [MsgPart::Literal { text, charges }] = parts.as_slice() else {
                panic!("text parts prepare one literal");
            };
            let budget = MaterializationBudget::new(100);
            let rendered = MsgPart::render_literal(text, charges, &budget);
            assert_eq!(rendered.ok().as_deref(), Some(joined));
            assert_eq!(budget.remaining(), 100 - charged);
            if charged > 0 {
                let short = MaterializationBudget::new(charged - 1);
                MsgPart::render_literal(text, charges, &short).unwrap_err();
            }
        }
    }
}
