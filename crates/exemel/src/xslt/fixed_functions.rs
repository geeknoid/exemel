use super::fixed_builtin::FixedBuiltin;
use super::stylesheet::Stylesheet;
use crate::xpath::{FunctionDeclaration, FunctionRegistry};
use alloc::sync::Arc;
use alloc::vec::Vec;

/// How a shared declaration slot dispatches. For prefixed functions, `prefix_len` and `local` slice
/// the prefix and local name from `FixedFunctions::declarations[slot].name` so namespace resolution
/// happens against the calling expression's lexical scope.
pub(super) enum FixedCall {
    Builtin(FixedBuiltin),
    Prefixed { prefix_len: usize, local: usize },
}

pub(super) struct FixedFunctions {
    pub(super) declarations: Arc<[FunctionDeclaration]>,
    pub(super) calls: Vec<FixedCall>,
}

impl FixedFunctions {
    pub(super) fn new<S: ?Sized>(_sheet: &Stylesheet, registry: &FunctionRegistry<S>) -> Self {
        let declarations = registry.shared_declarations();
        let calls = declarations
            .iter()
            .map(|declaration| {
                let Some((prefix, _)) = declaration.name.split_once(':') else {
                    return FixedCall::Builtin(
                        FixedBuiltin::from_name(&declaration.name)
                            .expect("shared registry declares a known XSLT builtin"),
                    );
                };
                FixedCall::Prefixed {
                    prefix_len: prefix.len(),
                    local: prefix.len() + 1,
                }
            })
            .collect();
        Self {
            declarations,
            calls,
        }
    }
}
