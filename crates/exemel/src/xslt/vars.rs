//! XSLT variable binding and lexical scope stack.

use crate::OnceSlot;
use crate::dom::NodeHandle;
use crate::xpath::Value;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem;

pub(super) enum VarBinding {
    Owned {
        value: Value,
        shared: OnceSlot<Arc<Value>>,
    },
    Shared(Arc<Value>),
}

impl Clone for VarBinding {
    fn clone(&self) -> Self {
        match self {
            Self::Owned { value, .. } => Self::value(value.clone()),
            Self::Shared(value) => Self::Shared(Arc::clone(value)),
        }
    }
}

impl VarBinding {
    pub(super) fn into_shared(
        self,
        budget: &crate::xpath::MaterializationBudget,
    ) -> crate::Result<Arc<Value>> {
        match self {
            Self::Shared(value) => Ok(value),
            Self::Owned { value, .. } => {
                budget.charge(mem::size_of::<Value>() + 2 * mem::size_of::<usize>())?;
                Ok(Arc::new(value))
            }
        }
    }

    pub(super) fn try_clone(
        &self,
        budget: &crate::xpath::MaterializationBudget,
    ) -> crate::Result<Self> {
        Ok(Self::Shared(self.shared_value(budget)?))
    }

    pub(super) fn value(value: Value) -> Self {
        Self::Owned {
            value,
            shared: OnceSlot::new(),
        }
    }

    pub(super) fn as_value(&self) -> &Value {
        match self {
            Self::Owned { value, .. } => value,
            Self::Shared(value) => value,
        }
    }

    pub(super) fn shared_value(
        &self,
        budget: &crate::xpath::MaterializationBudget,
    ) -> crate::Result<Arc<Value>> {
        if let Self::Owned { value, shared } = self
            && shared.get().is_none()
        {
            budget.charge_clone(value)?;
        }
        Ok(self.charged_shared_value())
    }

    /// The shared value, for a caller that has already charged its copy.
    pub(super) fn charged_shared_value(&self) -> Arc<Value> {
        match self {
            Self::Shared(value) => Arc::clone(value),
            Self::Owned { value, shared } => {
                Arc::clone(shared.get_or_init(|| Arc::new(value.clone())))
            }
        }
    }

    /// An RTF binding with its string value and optional workspace root.
    pub(super) fn rtf(value: String, root: Option<NodeHandle>) -> Self {
        Self::value(Value::Rtf(value, root))
    }
}

type Binding = (Arc<str>, VarBinding);

struct VarSegment {
    bindings: Arc<Vec<Binding>>,
    end: usize,
    parent: Option<Arc<Self>>,
    len: usize,
}

impl Drop for VarSegment {
    fn drop(&mut self) {
        let mut current = self.parent.take();
        while let Some(segment) = current {
            let Ok(mut segment) = Arc::try_unwrap(segment) else {
                break;
            };
            current = segment.parent.take();
        }
    }
}

/// A shared lexical variable scope with a mutable tail.
/// An external transform calls [`Self::fork`], which seals the current tail into an immutable segment without copying its bindings.
/// Later bindings accumulate in a private tail, so they cannot leak back to the parent.
/// Ordinary short-lived scopes keep a plain `Vec` tail to avoid a heap allocation for empty scopes.
///
/// XSLT scopes are nested and isolated.
/// Variables in a `for-each`, `if`, or template body must not leak to siblings.
/// The engine records the stack depth on scope entry and truncates it on exit (see `Transform::instantiate`).
/// XSLT forbids duplicate names within a scope, so `insert` pushes a new binding.
/// A nested scope can shadow an outer binding, so `get` scans from the top, newest first.
#[derive(Clone, Default)]
pub(super) struct Vars {
    head: Option<Arc<VarSegment>>,
    tail: Vec<Binding>,
}

impl Vars {
    pub(super) fn try_clone(
        &self,
        budget: &crate::xpath::MaterializationBudget,
    ) -> crate::Result<Self> {
        let tail = self
            .tail
            .iter()
            .map(|(name, binding)| {
                budget.charge(name.len())?;
                Ok((Arc::clone(name), binding.try_clone(budget)?))
            })
            .collect::<crate::Result<Vec<_>>>()?;
        Ok(Self {
            head: self.head.clone(),
            tail,
        })
    }

    fn tail_bindings(&self) -> &[Binding] {
        &self.tail
    }

    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn len(&self) -> usize {
        self.head.as_ref().map_or(0, |segment| segment.len) + self.tail.len()
    }

    /// Drop every binding pushed since the stack was `len` deep (restoring a saved scope).
    pub(super) fn truncate(&mut self, len: usize) {
        let head_len = self.head.as_ref().map_or(0, |segment| segment.len);
        if
        // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "At len == head_len, both paths clear the tail and retain a head covering exactly its original bindings. The alternative reconstructs an equivalent segment with the same parent, binding slice, end and length; lookup/folding order and budget counters are unchanged.")]
        len >= head_len {
            self.tail.truncate(len - head_len);
            return;
        }

        self.tail.clear();
        let mut segment = self.head.take();
        while let Some(current) = segment.as_ref() {
            let parent_len = current.parent.as_ref().map_or(0, |parent| parent.len);
            if
            // #[gamma::skip(relational.ge_to_gt, tag = "equivalent", reason = "At len == parent_len, continuing the loop advances to that parent. It then retains a segment covering exactly that parent, which has the same binding slice and ancestor chain as directly choosing current.parent; the mutable tail was already cleared and no work meter is charged.")]
            len >= parent_len {
                self.head = if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "At len == parent_len the alternative retains a zero-length segment above the same parent. get_binding and fold_bindings iterate an empty slice in that segment and then the original parent; len remains parent_len and subsequent truncation can discard the empty wrapper. Only an unmetered allocation changes.")]
                len == parent_len {
                    current.parent.clone()
                } else {
                    Some(Arc::new(VarSegment {
                        bindings: Arc::clone(&current.bindings),
                        end: len - parent_len,
                        parent: current.parent.clone(),
                        len,
                    }))
                };
                return;
            }
            let parent = current.parent.clone();
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Binding traversal must advance to its parent segment.")]
            segment = parent;
        }
    }

    /// Seal the mutable tail, then fork an isolated scope that shares every existing binding.
    ///
    /// This is intentionally distinct from [`Clone`]: the caller is about to mutate the fork, so
    /// sealing first prevents copy-on-write from duplicating the caller's local bindings.
    #[cfg(test)]
    fn fork(&mut self) -> Self {
        self.seal();
        Self {
            head: self.head.clone(),
            tail: Vec::new(),
        }
    }

    /// Bind `name` in the current scope with a fresh push.
    /// Duplicate names within a scope are a static XSLT error.
    /// `get` scans newest-first to resolve shadowing by nested scopes.
    #[cfg(test)]
    pub(super) fn insert(&mut self, name: Arc<str>, value: Value) {
        self.insert_binding(name, VarBinding::value(value));
    }

    pub(super) fn insert_binding(&mut self, name: Arc<str>, value: VarBinding) {
        self.tail.push((name, value));
    }

    /// The value bound to `name`, or `None`. The innermost, most recently pushed binding wins.
    #[cfg(test)]
    pub(super) fn get(&self, name: &str) -> Option<&Value> {
        self.get_binding(name).map(VarBinding::as_value)
    }

    pub(super) fn get_binding(&self, name: &str) -> Option<&VarBinding> {
        if let Some((_, value)) = self
            .tail_bindings()
            .iter()
            .rev()
            .find(|(candidate, _)| **candidate == *name)
        {
            return Some(value);
        }
        let mut segment = self.head.as_deref();
        while let Some(current) = segment {
            if let Some((_, value)) = current.bindings[..current.end]
                .iter()
                .rev()
                .find(|(candidate, _)| **candidate == *name)
            {
                return Some(value);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Binding lookup must advance to its parent segment.")]
            segment = current.parent.as_deref();
        }
        None
    }

    pub(super) fn contains_key(&self, name: &str) -> bool {
        self.get_binding(name).is_some()
    }

    pub(super) fn contains_since(&self, len: usize, name: &str) -> bool {
        let mut remaining = self.len().saturating_sub(len);
        for (candidate, _) in self.tail_bindings().iter().rev() {
            if remaining == 0 {
                return false;
            }
            if **candidate == *name {
                return true;
            }
            remaining -= 1;
        }
        let mut segment = self.head.as_deref();
        while let Some(current) = segment.filter(|_|
            // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Every segment iteration checks remaining == 0 before reading a binding; visiting an extra exhausted segment still returns false.")]
            remaining > 0)
        {
            for (candidate, _) in current.bindings[..current.end].iter().rev() {
                if remaining == 0 {
                    return false;
                }
                if **candidate == *name {
                    return true;
                }
                remaining -= 1;
            }
            segment = current.parent.as_deref();
        }
        false
    }

    /// Fold bindings oldest-first, so a consumer that inserts them into a map (for example, an `XPath`
    /// `Context`) has the newest shadowing binding win.
    pub(super) fn fold_oldest<T>(
        &self,
        initial: T,
        mut fold: impl FnMut(T, &str, &Value) -> T,
    ) -> T {
        self.fold_bindings(initial, |value, name, binding| {
            fold(value, name, binding.as_value())
        })
    }

    pub(super) fn fold_bindings<T>(
        &self,
        initial: T,
        mut fold: impl FnMut(T, &str, &VarBinding) -> T,
    ) -> T {
        fn fold_frames<T>(
            frame: Option<&VarSegment>,
            initial: T,
            fold: &mut impl FnMut(T, &str, &VarBinding) -> T,
        ) -> T {
            match frame {
                Some(frame) => {
                    let accumulated = fold_frames(frame.parent.as_deref(), initial, fold);
                    frame.bindings[..frame.end]
                        .iter()
                        .fold(accumulated, |value, (name, binding)| {
                            fold(value, name, binding)
                        })
                }
                None => initial,
            }
        }
        self.tail_bindings().iter().fold(
            fold_frames(self.head.as_deref(), initial, &mut fold),
            |value, (name, binding)| fold(value, name, binding),
        )
    }

    #[cfg(test)]
    fn seal(&mut self) {
        if self.tail.is_empty() {
            return;
        }
        let bindings = Arc::new(mem::take(&mut self.tail));
        let end = bindings.len();
        let parent = self.head.take();
        let len = parent.as_ref().map_or(0, |segment| segment.len) + end;
        self.head = Some(Arc::new(VarSegment {
            bindings,
            end,
            parent,
            len,
        }));
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::float_cmp, reason = "test checks exact XPath numeric values")]

    use alloc::string::String;
    use alloc::vec::Vec;

    #[test]
    fn dec10_cloning_tail_bindings_returns_name_admission_errors_before_sharing_values() {
        use super::{VarBinding, Vars};
        use crate::xpath::{MaterializationBudget, Value};
        use alloc::sync::Arc;
        let name = "retained-local-name";
        let mut parent = Vars::new();
        parent.insert_binding(name.into(), VarBinding::Shared(Arc::new(Value::Bool(true))));
        assert_eq!(
            parent
                .try_clone(&MaterializationBudget::new(name.len() - 1))
                .map(|_| ())
                .expect_err("the local name does not fit")
                .context(),
            Some("XPath materialization budget exceeded"),
        );
        let copy = parent
            .try_clone(&MaterializationBudget::new(name.len()))
            .expect("exact name allowance");
        parent.truncate(0);
        assert_eq!(copy.get(name), Some(&Value::Bool(true)));
    }

    #[test]
    fn interrupted_campaign_owned_binding_sharing_charges_the_arc_header_before_moving_the_payload()
    {
        use super::VarBinding;
        use crate::xpath::{MaterializationBudget, Value};

        let allowance = size_of::<Value>() + 2 * size_of::<usize>();
        for limit in [allowance - 1, allowance] {
            let budget = MaterializationBudget::new(limit);
            let result = VarBinding::value(Value::Str("payload".into())).into_shared(&budget);
            if limit == allowance {
                assert_eq!(
                    *result.expect("exact shared-value allowance"),
                    Value::Str("payload".into())
                );
                assert_eq!(budget.remaining(), 0);
            } else {
                assert_eq!(
                    result
                        .expect_err("insufficient shared-value allowance")
                        .category(),
                    crate::ErrorCategory::ResourceLimit
                );
            }
        }
    }

    #[test]
    fn interrupted_campaign_sealed_segments_keep_the_latest_shadowing_binding() {
        use super::Vars;
        use crate::xpath::Value;

        let mut vars = Vars::new();
        vars.insert("x".into(), Value::Num(1.0));
        vars.insert("x".into(), Value::Num(2.0));
        let mut fork = vars.fork();
        assert_eq!(fork.get("x"), Some(&Value::Num(2.0)));
        fork.truncate(1);
        assert_eq!(fork.get("x"), Some(&Value::Num(1.0)));
        assert_eq!(vars.get("x"), Some(&Value::Num(2.0)));
    }

    #[test]
    fn shared_parameter_clones_charge_the_payload_only_once() {
        use super::{VarBinding, Vars};
        use crate::xpath::{MaterializationBudget, Value};

        let binding = VarBinding::value(Value::Str("abcd".into()));
        let budget = MaterializationBudget::new(4);
        let first = binding.try_clone(&budget).expect("first owned copy");
        let second = binding
            .try_clone(&budget)
            .expect("reuse without another copy");
        assert_eq!(budget.remaining(), 0);
        let mut parent = Vars::new();
        parent.insert_binding("v".into(), first);
        let child = parent
            .try_clone(&MaterializationBudget::new(1))
            .expect("only the binding name is copied");
        parent.truncate(0);
        assert_eq!(child.get("v"), Some(&Value::Str("abcd".into())));
        assert_eq!(second.as_value(), &Value::Str("abcd".into()));
    }

    #[test]
    fn shared_bindings_clone_and_share_without_charging() {
        use super::VarBinding;
        use crate::xpath::{MaterializationBudget, Value};
        use alloc::sync::Arc;

        let value = Arc::new(Value::Str("abcd".into()));
        let binding = VarBinding::Shared(Arc::clone(&value));
        assert!(matches!(
            binding.clone(),
            VarBinding::Shared(copy) if Arc::ptr_eq(&copy, &value)
        ));
        let shared = binding
            .into_shared(&MaterializationBudget::new(0))
            .expect("a shared binding needs no new allocation");
        assert!(Arc::ptr_eq(&shared, &value));
    }

    #[test]
    fn vars_scope_stack_shadows_and_truncates() {
        use super::Vars;
        use crate::xpath::Value;
        let mut v = Vars::new();
        assert!(v.is_empty());
        v.insert("x".into(), Value::Num(1.0));
        assert!(!v.is_empty());
        let outer = v.len();
        // A nested scope shadows `x` and adds `y`; `get` sees the newest binding.
        v.insert("x".into(), Value::Num(2.0));
        v.insert("y".into(), Value::Num(3.0));
        assert!(matches!(v.get("x"), Some(Value::Num(n)) if *n == 2.0));
        assert!(matches!(v.get("y"), Some(Value::Num(n)) if *n == 3.0));
        assert!(v.contains_key("y"));
        // Leaving the nested scope restores the outer binding and drops `y`.
        v.truncate(outer);
        assert!(matches!(v.get("x"), Some(Value::Num(n)) if *n == 1.0));
        assert!(v.get("y").is_none());
        assert!(!v.contains_key("y"));

        let shared = v.clone();
        v.insert("z".into(), Value::Num(4.0));
        assert!(shared.get("z").is_none());
        assert!(matches!(v.get("z"), Some(Value::Num(n)) if *n == 4.0));
    }

    fn segmented_vars() -> super::Vars {
        use crate::xpath::Value;

        let mut vars = super::Vars::new();
        for (name, value) in [("a", 1.0), ("b", 2.0), ("c", 3.0)] {
            vars.insert(name.into(), Value::Num(value));
        }
        let mut vars = vars.fork();
        vars.insert("d".into(), Value::Num(4.0));
        vars.insert("e".into(), Value::Num(5.0));
        let mut vars = vars.fork();
        vars.insert("f".into(), Value::Num(6.0));
        vars.insert("g".into(), Value::Num(7.0));
        vars
    }

    fn names(vars: &super::Vars) -> Vec<String> {
        vars.fold_oldest(Vec::new(), |mut names, name, _| {
            names.push(name.into());
            names
        })
    }

    #[test]
    fn segmented_scope_truncation_honors_every_boundary() {
        let mut vars = segmented_vars();
        assert_eq!(vars.len(), 7);
        assert_eq!(names(&vars), ["a", "b", "c", "d", "e", "f", "g"]);

        vars.truncate(5);
        assert_eq!(names(&vars), ["a", "b", "c", "d", "e"]);
        assert_eq!(vars.len(), 5);

        let mut vars = segmented_vars();
        vars.truncate(4);
        assert_eq!(names(&vars), ["a", "b", "c", "d"]);
        assert_eq!(vars.len(), 4);
        assert!(vars.get("e").is_none());

        let mut vars = segmented_vars();
        vars.truncate(3);
        assert_eq!(names(&vars), ["a", "b", "c"]);
        assert_eq!(vars.len(), 3);

        let mut vars = segmented_vars();
        vars.truncate(1);
        assert_eq!(names(&vars), ["a"]);
        assert_eq!(vars.len(), 1);
        assert!(matches!(vars.get("a"), Some(crate::xpath::Value::Num(1.0))));

        vars.truncate(0);
        assert!(vars.is_empty());
        assert_eq!(names(&vars).len(), 0);
    }

    #[test]
    fn contains_since_stops_exactly_at_saved_depth_across_segments() {
        let vars = segmented_vars();

        assert!(!vars.contains_since(7, "g"));
        assert!(vars.contains_since(6, "g"));
        assert!(!vars.contains_since(6, "f"));
        assert!(vars.contains_since(4, "e"));
        assert!(!vars.contains_since(4, "d"));
        assert!(vars.contains_since(2, "c"));
        assert!(!vars.contains_since(2, "b"));
        assert!(vars.contains_since(0, "a"));
        assert!(!vars.contains_since(0, "missing"));
    }

    #[test]
    fn fork_seals_parent_without_leaking_child_bindings() {
        use crate::xpath::Value;

        let mut parent = super::Vars::new();
        parent.insert("outer".into(), Value::Num(1.0));
        let mut child = parent.fork();
        child.insert("child".into(), Value::Num(2.0));
        let mut grandchild = child.fork();
        grandchild.insert("grandchild".into(), Value::Num(3.0));

        assert_eq!(names(&parent), ["outer"]);
        assert_eq!(names(&child), ["outer", "child"]);
        assert_eq!(names(&grandchild), ["outer", "child", "grandchild"]);
        assert!(parent.get("child").is_none());
        assert!(child.get("grandchild").is_none());
        assert!(matches!(grandchild.get("outer"), Some(Value::Num(1.0))));
    }

    #[cfg(feature = "std")]
    #[test]
    fn deep_var_segment_chain_drops_iteratively_on_small_stack() {
        use crate::xpath::Value;

        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn(|| {
                let mut vars = super::Vars::new();
                for index in 0..20_000 {
                    vars.insert("x".into(), Value::Num(f64::from(index)));
                    vars.seal();
                }
                drop(vars);
            })
            .expect("spawn small-stack thread")
            .join()
            .expect("deep VarSegment chain must drop iteratively");
    }
}
