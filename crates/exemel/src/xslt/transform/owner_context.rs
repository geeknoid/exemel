use super::Transform;
use crate::dom::NodeHandle;
use crate::xpath::{BoundXPath, Context};
use crate::xslt::prepared_namespaces::PreparedNamespaces;
use crate::xslt::stylesheet::Stylesheet;
use crate::xslt::vars::Vars;
use alloc::collections::btree_map::Entry;
use alloc::sync::Arc;

/// The parts of an evaluation context that depend only on the owning stylesheet element.
///
/// The context keeps namespace pairs alongside it.
/// Binding a local variable with a prefixed name needs these pairs to expand the name.
/// Recomputing them removes the saving.
pub(crate) struct OwnerContext {
    ns: Arc<PreparedNamespaces>,
    ctx: Arc<Context>,
}

pub(super) struct EvalContext(pub(super) Option<Arc<Context>>);

impl Transform<'_, '_> {
    /// The context for evaluating an expression owned by `owner` with `vars` in scope.
    ///
    /// This is `None` while globals still evaluate because nothing stable is ready to cache.
    /// Callers then build a context from scratch.
    pub(super) fn eval_ctx(
        &self,
        xp: &BoundXPath<Self>,
        owner: Option<NodeHandle>,
        vars: &Vars,
    ) -> crate::Result<EvalContext> {
        let Some(_) = self.base_ctx.as_ref() else {
            return Ok(EvalContext(None));
        };
        let mut contexts = self.owner_ctx.borrow_mut();
        let shared = match contexts.entry(owner) {
            Entry::Occupied(entry) => {
                let shared = entry.into_mut();
                shared.ctx.enable_name_test_cache();
                shared.ctx.enable_resolved_test_cache();
                shared
            }
            Entry::Vacant(entry) => {
                let (ns, ctx) = self.sheet.xpath_context_parts(
                    owner.map(|owner| crate::dom::NodeRef::new(self.sheet.doc.as_ref(), owner)),
                    &self.globals,
                    &self.materialization,
                )?;
                entry.insert(OwnerContext {
                    ns,
                    ctx: Arc::new(ctx),
                })
            }
        };
        if vars.is_empty() || !xp.may_read_variables() {
            // Nothing to add, so the shared context is used as it stands.
            return Ok(EvalContext(Some(Arc::clone(&shared.ctx))));
        }
        Ok(EvalContext(Some(Arc::new(Stylesheet::bind_locals(
            (*shared.ctx).clone(),
            &shared.ns.pairs,
            vars,
            &self.materialization,
            xp.variable_use(),
        )?))))
    }
}
