use crate::dom::NodeHandle;
use crate::xpath::{Context, MaterializationBudget, XPath};
use alloc::boxed::Box;
use alloc::vec::Vec;

use super::{Assertion, SchLet};

#[derive(Debug)]
pub(crate) struct Rule {
    /// The compiled `//context` selection that yields the rule's matched nodes.
    pub(crate) context: XPath,
    pub(crate) context_src: Box<str>,
    pub(crate) lets: Vec<SchLet>,
    pub(crate) assertions: Vec<Assertion>,
}

/// The shared evaluation state for each rule, passed to [`crate::schematron::Schematron::check_rule`].
///
/// This contains the prebuilt context of schema variables and namespaces, identical for every matched node.
/// It also contains fragment roots added for `<let>` fragment resolution.
pub(crate) struct RuleEnv<'a> {
    pub(crate) base_ctx: &'a Context,
    pub(crate) frag_roots: &'a [NodeHandle],
    pub(crate) budget: &'a MaterializationBudget,
}
