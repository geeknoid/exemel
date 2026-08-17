//! The `XPath` evaluator and its evaluation context.

mod descend_rev_iter;
mod dyn_ctx;
#[cfg(feature = "xslt")]
mod evaluated_arguments;
mod evaluator;
mod function_arguments;
mod name_part;
mod resolved_tests;

pub(super) use dyn_ctx::DynCtx;
pub(super) use evaluator::{Budget, Evaluator};
#[cfg(feature = "xslt")]
pub(super) use evaluator::{LAZY_EXISTS_STEPS, validate_core_arity};
pub(super) use resolved_tests::{ResolvedTestSlot, ResolvedTests};
