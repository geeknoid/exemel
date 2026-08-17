use super::super::model::IdentityConstraint;
use crate::xpath::{Context, MaterializationBudget, SharedNamespaces};
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;

/// The `XPath` evaluation contexts of one identity constraint, built once per checker.
///
/// The contexts depend only on the prefix bindings and `xpathDefaultNamespace` values of the
/// selector and the fields. Those inputs are kept with the contexts, so an entry found under a reused constraint
/// address is used only when it still describes that constraint.
pub(super) struct IdentityContexts {
    selector_namespaces: SharedNamespaces,
    field_namespaces: Vec<SharedNamespaces>,
    selector_default_ns: Option<CompactString>,
    field_default_ns: Vec<Option<CompactString>>,
    pub(super) selector: Context,
    pub(super) fields: Vec<Context>,
}

impl IdentityContexts {
    /// The selector context and one context per field, each carrying the prefix bindings of its
    /// own element plus that node's effective `xpathDefaultNamespace` for unprefixed element name
    /// tests (XSD 1.1; XSTS Id/id050), and charging `budget`.
    pub(super) fn new(c: &IdentityConstraint, budget: &MaterializationBudget) -> Self {
        let context = |namespaces: &SharedNamespaces, default_ns: Option<&CompactString>| {
            let context = Context::new()
                .with_shared_namespaces(namespaces)
                .with_materialization_budget(budget);
            match default_ns {
                Some(ns) => context.with_default_element_namespace(ns),
                None => context,
            }
        };
        let fields = (0..c.fields.len())
            .map(|i| {
                context(
                    &c.field_namespaces[i],
                    c.field_default_ns.get(i).and_then(Option::as_ref),
                )
            })
            .collect();
        Self {
            selector_namespaces: Arc::clone(&c.selector_namespaces),
            field_namespaces: c.field_namespaces.clone(),
            selector_default_ns: c.selector_default_ns.clone(),
            field_default_ns: c.field_default_ns.clone(),
            selector: context(&c.selector_namespaces, c.selector_default_ns.as_ref()),
            fields,
        }
    }

    pub(super) fn describes(&self, c: &IdentityConstraint) -> bool {
        let bindings_match = (
            // #[gamma::skip(logical.and_remove_right, tag="equivalent", reason="Parsed constraints retain one namespace map per field, and contexts retain one Context per field. The independent fields.len equality below already enforces this same length invariant.")]
            Arc::ptr_eq(&self.selector_namespaces, &c.selector_namespaces)
                && self.field_namespaces.len() == c.field_namespaces.len()
        ) && self
            .field_namespaces
            .iter()
            .zip(&c.field_namespaces)
            .all(|(cached, current)| Arc::ptr_eq(cached, current))
            && self.selector_default_ns == c.selector_default_ns
            && self.field_default_ns == c.field_default_ns;
        // #[gamma::skip(logical.and_remove_right, tag="equivalent", reason="new builds exactly one Context per field; parsed constraints have exactly one namespace map per field, whose length equality was already required in bindings_match.")]
        bindings_match && self.fields.len() == c.fields.len()
    }
}
