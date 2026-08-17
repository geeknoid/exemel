//! Canonical token serialization for the event adapter, and the namespace and attribute
//! ordering it shares with the contextual tree adapters.

use alloc::vec::Vec;

use crate::{Atom, Interner};
#[cfg(all(test, feature = "std"))]
use core::cell::Cell;

#[cfg(all(test, feature = "std"))]
std::thread_local! {
    static STAGING_ALLOCATIONS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

#[cfg(all(test, feature = "std"))]
pub(super) fn staging_allocations(reset: bool) -> (usize, usize) {
    STAGING_ALLOCATIONS.with(|counts| {
        if reset {
            counts.replace((0, 0))
        } else {
            counts.get()
        }
    })
}

#[cfg(all(test, feature = "std"))]
pub(super) fn record_sort_allocation() {
    STAGING_ALLOCATIONS.with(|counts| {
        let (tokens, sorts) = counts.get();
        counts.set((tokens, sorts + 1));
    });
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Escape {
    None,
    Text,
    Attribute,
}

#[derive(Debug)]
pub(super) enum Token<V> {
    Literal(&'static str),
    Value(V, Escape),
}

pub(super) trait Tokens<V> {
    fn literal(&mut self, value: &'static str);
    fn value(&mut self, value: V, escape: Escape);
}

impl<V> Tokens<V> for Vec<Token<V>> {
    fn literal(&mut self, value: &'static str) {
        #[cfg(all(test, feature = "std"))]
        if self.len() == self.capacity() {
            STAGING_ALLOCATIONS.with(|counts| {
                let (tokens, sorts) = counts.get();
                counts.set((tokens + 1, sorts));
            });
        }
        self.push(Token::Literal(value));
    }

    fn value(&mut self, value: V, escape: Escape) {
        #[cfg(all(test, feature = "std"))]
        if self.len() == self.capacity() {
            STAGING_ALLOCATIONS.with(|counts| {
                let (tokens, sorts) = counts.get();
                counts.set((tokens + 1, sorts));
            });
        }
        self.push(Token::Value(value, escape));
    }
}

pub(super) fn name<V, S: Tokens<V>>(sink: &mut S, prefix: Option<V>, local: V) {
    if let Some(prefix) = prefix {
        sink.value(prefix, Escape::None);
        sink.literal(":");
    }
    sink.value(local, Escape::None);
}

pub(super) fn open<V, S: Tokens<V>>(sink: &mut S, prefix: Option<V>, local: V) {
    sink.literal("<");
    name(sink, prefix, local);
}

pub(super) fn finish_open<V, S: Tokens<V>>(sink: &mut S) {
    sink.literal(">");
}

pub(super) fn newline<V, S: Tokens<V>>(sink: &mut S) {
    sink.literal("\n");
}

pub(super) fn close<V, S: Tokens<V>>(sink: &mut S, prefix: Option<V>, local: V) {
    sink.literal("</");
    name(sink, prefix, local);
    sink.literal(">");
}

pub(super) fn namespace<V, S: Tokens<V>>(sink: &mut S, prefix: Option<V>, uri: V) {
    sink.literal(" xmlns");
    if let Some(prefix) = prefix {
        sink.literal(":");
        sink.value(prefix, Escape::None);
    }
    sink.literal("=\"");
    sink.value(uri, Escape::Attribute);
    sink.literal("\"");
}

pub(super) fn attribute<V, S: Tokens<V>>(sink: &mut S, prefix: Option<V>, local: V, value: V) {
    sink.literal(" ");
    name(sink, prefix, local);
    sink.literal("=\"");
    sink.value(value, Escape::Attribute);
    sink.literal("\"");
}

pub(super) fn comment<V, S: Tokens<V>>(sink: &mut S, value: V) {
    sink.literal("<!--");
    sink.value(value, Escape::None);
    sink.literal("-->");
}

pub(super) fn pi<V, S: Tokens<V>>(sink: &mut S, target: V, data: Option<V>) {
    sink.literal("<?");
    sink.value(target, Escape::None);
    if let Some(data) = data {
        sink.literal(" ");
        sink.value(data, Escape::None);
    }
    sink.literal("?>");
}

pub(super) fn sort_namespaces(bindings: &mut [(Option<Atom>, Atom)], interner: &Interner) {
    if
    // #[gamma::skip(cond.always_true, cond.always_false, cond.negate, relational.gt_to_ge, tag = "equivalent", reason = "both stable sorts order None before Some(prefix) and compare the identical resolved strings; resolving an atom is O(1), so both remain O(n log n), charge no logical budget and expose neither temporary allocation nor capacity")]
    // #[gamma::skip(relational.gt_to_lt, literal.int_decrement, literal.int_increment, literal.int_to_zero, literal.int_to_one, tag="equivalent", reason="The threshold only chooses between stable sorts with identical namespace ordering.")]
    bindings.len() > 8 {
        sort_many_namespaces(bindings, interner);
    } else {
        bindings.sort_by_key(|(prefix, _)| {
            prefix.map_or(
                (
                    // #[gamma::skip(literal.int_increment, tag="equivalent", reason="The default namespace still sorts before every nonempty prefix: its empty string breaks the resulting equal integer keys.")]
                    0,
                    // #[gamma::skip(literal.str_to_xyzzy, tag="equivalent", reason="The default namespace is ordered by its leading zero key, before every Some prefix with leading one; its secondary string is never compared against a present prefix.")]
                    "",
                ),
                |p| {
                    (
                        // #[gamma::skip(literal.int_increment, literal.int_decrement, tag="equivalent", reason="Two keeps present prefixes after the default; zero ties the leading key but the default empty string still sorts before every admitted nonempty prefix.")]
                        1,
                        interner.resolve(p),
                    )
                },
            )
        });
    }
}

/// Resolve each prefix once instead of twice per comparison. Kept out of line so that the short
/// sort stays inlined into each element's rendering.
#[inline(never)]
fn sort_many_namespaces(bindings: &mut [(Option<Atom>, Atom)], interner: &Interner) {
    bindings.sort_by_cached_key(|(prefix, _)| prefix.map(|p| interner.resolve(p)));
}

pub(super) fn sort_attributes<'a, T>(
    attributes: &mut [T],
    mut key: impl FnMut(&T) -> (&'a str, &'a str),
) {
    attributes.sort_by(|a, b| key(a).cmp(&key(b)));
}
