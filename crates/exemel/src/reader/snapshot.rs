//! Reader type `Snapshot`.

use crate::Atom;
use crate::reader::open_elem::OpenElem;
use crate::reader::phase::Phase;
use crate::reader::xml_space::XmlSpace;
use crate::{ExpandedName, QName};
use alloc::vec::Vec;

/// State captured before an event is attempted on an incomplete buffer, so the parser can be
/// rolled back when the attempt ends in `NeedMore`.
///
/// The DTD tables (entities, notations, element models, attribute declarations, …) are only ever
/// *appended to* while an event is produced, so recording their lengths and truncating on restore
/// is equivalent to — and vastly cheaper than — deep-cloning them. Cloning all of them before
/// every single event made streaming roughly two orders of magnitude slower than the in-memory
/// path on the same document. A lexical preflight skips this snapshot when the next event is
/// fully buffered. Namespace scopes are append-only until an end event succeeds, except during
/// recovery, so normal suspension records their length instead of cloning inherited bindings.
/// Lexical retry cursors and work credit are deliberately not rolled back.
#[derive(Clone, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "parser state snapshot mirrors the parser's flags"
)]
pub(super) struct Snapshot {
    pub(super) pos: usize,
    pub(super) phase: Phase,
    pub(super) pending_end: Option<(QName, ExpandedName)>,
    pub(super) open: Vec<OpenElem>,
    pub(super) ns_stack: Option<Vec<(Option<Atom>, Atom)>>,
    pub(super) ns_stack_len: usize,
    pub(super) validation_stack: Vec<crate::reader::validation_frame::ValidationFrame>,
    pub(super) entities_len: usize,
    pub(super) param_entities_len: usize,
    pub(super) external_entities_len: usize,
    pub(super) unparsed_entities_len: usize,
    pub(super) ndata_notations_len: usize,
    pub(super) element_models_len: usize,
    pub(super) notations_len: usize,
    pub(super) ids_declared_len: usize,
    pub(super) idrefs_len: usize,
    pub(super) att_decls_len: usize,
    pub(super) external_general_entities_len: usize,
    pub(super) external_param_entities_len: usize,
    pub(super) doctype_name: Option<Atom>,
    pub(super) standalone: bool,
    pub(super) saw_external_markup: bool,
    pub(super) saw_root: bool,
    pub(super) saw_doctype: bool,
    pub(super) depth: usize,
    pub(super) xml_space: XmlSpace,
    pub(super) failed_size_limit: bool,
    pub(super) has_external_subset: bool,
    pub(super) saw_external_pe: bool,
    pub(super) saw_pe_reference: bool,
    pub(super) in_external_subset: bool,
    /// The expansion allowance still unspent. Rolled back with everything else so that re-parsing
    /// the same span after a refill does not re-charge the entities it contains: without this the
    /// draw-down accumulates once per refill and chunking alone decides whether a document parses.
    pub(super) entity_budget: usize,
}
