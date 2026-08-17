//! The compiled Schematron pattern/rule/assertion model.
//! A [`crate::schematron::Schematron`] holds this model in memory after compilation.
//! This module also defines the evaluation state passed through validation.

mod assertion;
mod attachment_refs;
pub(super) use attachment_refs::AttachmentRefs;
mod fragment_copy_plan;
mod fragment_document;
mod let_value;
mod pattern;
mod phase;
mod rule;

pub(super) use assertion::{AssertKind, Assertion, MsgPart};
pub(super) use fragment_document::FragmentDocument;
pub(super) use let_value::{LetValue, SchLet};
pub(super) use pattern::Pattern;
pub(super) use phase::{ActivePhase, Phase};
pub(super) use rule::{Rule, RuleEnv};
