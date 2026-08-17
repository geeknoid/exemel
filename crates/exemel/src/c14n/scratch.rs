//! Reusable per-element working buffers for the canonicalization walk.

use alloc::vec::Vec;

use crate::Atom;

use crate::c14n::attr_entry::AttrEntry;

/// The capacity of a walk buffer: room for a typical document when the walk fills the buffer, so
/// that it does not grow one element at a time, and no allocation when the walk never fills it.
pub(super) const fn walk_capacity(filled: bool) -> usize {
    if filled { 16 } else { 0 }
}

/// Buffers that the element walk reuses to assemble each element's start tag without allocating.
///
/// The walk drains or clears every field before use. Field contents never outlive the element that the walk writes.
/// One instance therefore serves the whole document.
/// A fresh `Vec` for each field of each element costs two to five allocations per element.
/// One function builds, sorts, emits, and drops all of them.
#[derive(Default)]
pub(super) struct Scratch<'a> {
    /// Namespace declarations this element must render, sorted in place before emission.
    pub(super) ns_render: Vec<(Option<Atom>, Atom)>,
    /// Prefixes visibly used by this element's name and attribute names (exclusive mode).
    pub(super) utilized: Vec<Option<Atom>>,
    /// Deduplicated render candidates built from `utilized` plus `InclusiveNamespaces` (exclusive
    /// mode).
    pub(super) candidates: Vec<Option<Atom>>,
    /// This element's attributes, sorted in place before emission.
    pub(super) attrs: Vec<AttrEntry<'a>>,
    /// An element's namespace bindings that are both in scope and in the selected set.
    /// The document-subset walk uses them to compute the declarations to render.
    /// For an output element, descendants compare against this set to remove declarations that the nearest output ancestor already supplies.
    pub(super) subset_own: Vec<(Option<Atom>, Atom)>,
}
