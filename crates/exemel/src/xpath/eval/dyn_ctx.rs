//! The dynamic evaluation context.

use crate::dom::NodeHandle;
use crate::xpath::value::Value;

/// A single in-scope range-variable binding (`for`/`some`/`every`) in a linked list.
/// Adding a nested binding does not rebuild the enclosing scope.
pub(crate) struct Local<'a> {
    pub(super) name: &'a str,
    pub(super) value: Value,
    pub(super) is_datetime: bool,
    pub(super) parent: Option<&'a Self>,
}

impl Local<'_> {
    /// Look up a range variable binding by name, most-recently-bound first (shadowing).
    pub(super) fn lookup_binding<'b>(
        mut scope: Option<&'b Local<'b>>,
        name: &str,
    ) -> Option<&'b Local<'b>> {
        while let Some(l) = scope {
            if l.name == name {
                return Some(l);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "An unresolved binding must advance to its parent scope.")]
            scope = l.parent;
        }
        None
    }

    /// Look up a range variable by name, most-recently-bound first (shadowing).
    pub(super) fn lookup<'b>(scope: Option<&'b Local<'b>>, name: &str) -> Option<&'b Value> {
        Self::lookup_binding(scope, name).map(|l| &l.value)
    }
}

/// The dynamic evaluation context.
pub(crate) struct DynCtx<'a> {
    pub(crate) node: NodeHandle,
    pub(crate) position: usize,
    pub(crate) size: usize,
    /// In-scope range variables from enclosing `for`/`some`/`every` expressions (`XPath` 2.0).
    pub(crate) locals: Option<&'a Local<'a>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;

    #[test]
    fn local_lookup_walks_parent_scope_and_honors_shadowing() {
        let outer = Local {
            name: "x",
            value: Value::Str(String::from("outer")),
            is_datetime: false,
            parent: None,
        };
        let inner = Local {
            name: "y",
            value: Value::Str(String::from("inner")),
            is_datetime: false,
            parent: Some(&outer),
        };
        assert!(matches!(
            Local::lookup(Some(&inner), "x"),
            Some(Value::Str(s)) if s == "outer"
        ));
        assert!(matches!(
            Local::lookup(Some(&inner), "y"),
            Some(Value::Str(s)) if s == "inner"
        ));
        assert!(Local::lookup(Some(&inner), "missing").is_none());

        let shadow = Local {
            name: "x",
            value: Value::Str(String::from("shadow")),
            is_datetime: false,
            parent: Some(&outer),
        };
        assert!(matches!(
            Local::lookup(Some(&shadow), "x"),
            Some(Value::Str(s)) if s == "shadow"
        ));
    }
}
