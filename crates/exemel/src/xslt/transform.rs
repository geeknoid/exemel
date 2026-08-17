//! XSLT type `Transform`.

mod avt_segment;
mod body_programs;
mod composite_navigator;
mod external_artifacts;
mod global_binding_depth_guard;
mod instr;
mod literal_element_info;
mod native_template_names;
mod node_index;
mod number_cache;
mod output_namespaces;
mod owner_context;
mod sort_spec_config;

mod whitespace;
mod workspace;
mod xpath_functions;

use crate::LockCell;
#[cfg(test)]
use crate::dom::LegacyNavigator;
use crate::dom::{Document, Navigator, NavigatorExt, NodeHandle, NodeRef};
use crate::dom::{LegacyNavigatorExt, NodeSource};
use crate::schema_loading::{node_base_uri, resolve_location};
use crate::xpath::resumable::Host;
use crate::xpath::{BoundXPath, Context, FunctionRegistry, Value, XPath};
use crate::xslt::decimal_format::{NumberPictureCache, parse_number_picture_budgeted};
use crate::xslt::document_exchange::{SharedExchange, request_document};
use crate::xslt::helpers::*;
use crate::xslt::result::ResultWriter;
use crate::xslt::result::{OutputMethod, OutputSettings};
use crate::xslt::stylesheet::{Stylesheet, expand_ref_name, forward_compatible_at};
use crate::xslt::stylesheet_document::OwnedNavigator;
use crate::{Error, NodeKind, Position, Result, XMLNS_NS_URI};
use crate::{U64Cell, UsizeCell};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use compact_str::{CompactString, format_compact};
use core::cell::{Cell, RefCell};
use core::mem;
use smallvec::SmallVec;

pub(super) use avt_segment::AvtSegment;
pub(super) use avt_segment::parse_avt;
pub(super) use body_programs::BodyPrograms;
use body_programs::{ContentKind, ContentOp};
pub(super) use composite_navigator::CompositeNavigator;
use core::iter;
pub(super) use external_artifacts::ExternalArtifacts;
pub(super) use instr::{DirectSelect, Instr, Operand, direct_select};
pub(super) use literal_element_info::{LiteralAttrExpansion, LiteralElementInfo};
pub(super) use native_template_names::NativeTemplateNames;
pub(super) use node_index::NodeIndex;
pub(super) use number_cache::NumberCache;
pub(super) use output_namespaces::OutputNamespaces;
pub(super) use owner_context::OwnerContext;
pub(super) use workspace::Workspace;

/// Leave ample headroom on 2 MiB worker stacks for the recursive interpreter and its callers.
pub(super) const MAX_INSTANTIATION_DEPTH: u32 = 80;

/// Maximum length of a global `xsl:variable`/`xsl:param` dependency chain before binding aborts
/// with `DepthLimitExceeded`.
///
/// `bind_global_named` recurses once per dependency, so native call depth equals the chain's
/// length. The three-color state map reports cycles as well-formedness errors.
/// It accepts long chains without cycles, such as `$v0 -> $v1 -> ... -> $vK`.
/// No other limit bounds these chains.
/// The reader's `max_depth` caps structural nesting, not the number of sibling globals.
/// Without this limit, binding overflows the stack and aborts the process.
/// Every other limit here stops processing with an error instead.
///
/// Binding uses less stack per frame than template instantiation, so this permits legitimate
/// chains of 100 globals while still leaving headroom on small worker stacks.
const MAX_GLOBAL_DEPENDENCY_DEPTH: u32 = 128;

pub(super) type DocumentRoots = BTreeMap<(bool, String), NodeHandle>;

/// Detached element a result-tree fragment is built under, keeping fragments out of the
/// workspace's own tree so `descendants(root)` and `xsl:number level="any"` never see them.
///
/// It is also the fragment's root node, the one `node-set()` exposes, so `node-set($rtf)/x`
/// selects the fragment's own top-level elements.
pub(in crate::xslt) const RTF_HOST: &str = "__xslt_rtf_host";

/// Per-document key indexes: keyed by `(document-root NodeHandle, key-name)`, each mapping a key value
/// to the matching nodes in document order. Keyed by document root so `key()` is scoped to the
/// context node's document (§12.2), including secondary documents folded into the workspace.
type KeyValues = BTreeMap<String, Vec<NodeHandle>>;
type NamedKeyIndexes = BTreeMap<String, KeyValues>;
type KeyIndexes = BTreeMap<NodeHandle, NamedKeyIndexes>;
type KeyNameCache = BTreeMap<Option<NodeHandle>, BTreeMap<String, Arc<str>>>;

pub(super) struct Transform<'a, 'r> {
    pub(super) sheet: &'a Stylesheet,
    pub(super) sort_key_limit: usize,
    pub(super) sort_reservation_limit: usize,
    /// The mutable source arena, including folded `document()` targets and RTFs.
    pub(super) workspace: Workspace<'a>,
    pub(super) documents: SharedExchange,
    /// Unique document attempts and cumulative accepted document bytes.
    pub(super) secondary_usage: (usize, usize),
    pub(super) secondary_limits: (usize, usize),
    pub(super) unavailable_docs: BTreeSet<(bool, String)>,
    /// Two-level template-match dispatch: an inverted index from a source node to the indices of
    /// the templates whose match pattern selects it (in ascending template order). `find_template`
    /// then examines only a node's actual candidates instead of scanning every template. Built once
    /// per transform from the precomputed per-template match sets.
    pub(super) node_index: NodeIndex,
    pub(super) key_indexes: RefCell<KeyIndexes>,
    pub(super) resolved_key_names: RefCell<KeyNameCache>,
    pub(super) external_artifacts: RefCell<BTreeMap<NodeHandle, ExternalArtifacts>>,
    /// Folded roots keyed by (intrinsic stylesheet access, URI or module identity).
    /// Explicit URIs cannot reuse intrinsic `document('')` answers.
    pub(super) workspace_docs: DocumentRoots,
    /// First error from building a key index on demand through the bound `key()` handler.
    /// That handler cannot propagate the error itself. The transform reports it after the body runs.
    pub(super) key_error: RefCell<Option<Error>>,
    pub(super) out: ResultWriter<'r>,
    pub(super) work_meter: Option<&'r (dyn Fn(u64) -> Result<()> + Sync)>,
    pub(super) default_remaining: Option<Arc<U64Cell>>,
    pub(super) materialization: crate::xpath::MaterializationBudget,
    pub(super) materialize_fragments: bool,
    pub(super) lazy_name_dispatch: bool,
    pub(super) native_template_names: NativeTemplateNames,
    /// Detached fragment trees in the workspace whose nodes have no template candidates indexed
    /// yet. A dispatch to a node in one of them indexes it first.
    pub(super) unindexed_fragments: BTreeSet<NodeHandle>,
    /// Workspace handles of internal `disable-output-escaping` marker elements created by
    /// `RtfOp::RawText`. Tracked out-of-band so untrusted source XML or computed elements can
    /// never forge raw-text output.
    pub(super) rtf_doe_nodes: BTreeSet<NodeHandle>,
    /// Evaluated top-level (global) variable/param bindings, in scope everywhere.
    pub(super) globals: Vars,
    /// Binding state exists only during initialization, including reentrant template calls.
    pub(super) global_state: Option<BTreeMap<Arc<str>, u8>>,
    pub(super) global_binding_ctx: Option<Context>,
    pub(super) global_binding_depth: Option<Arc<UsizeCell>>,
    /// The current XSLT context position and size, supplied to `position()`/`last()`.
    pub(super) ctx_position: usize,
    pub(super) ctx_size: usize,
    pub(super) current_node: Cell<NodeHandle>,
    /// The stylesheet element that owns the current `XPath` expression.
    /// The general `XPath` function path sees only the source context node.
    /// This element lets a `key()` call on that path resolve its key-name `QName` in the correct namespace context.
    pub(super) current_owner: Cell<Option<NodeHandle>>,
    pub(super) scope_start: Cell<usize>,
    /// True while instantiating the content of `xsl:attribute` (or a PI): copy-of/copied nodes
    /// other than text are then ignored together with their content (§7.6.1).
    pub(super) text_only_content: Cell<bool>,
    /// True while instantiating the content of an element that was not created (§7.1.2 recovery).
    /// An xsl:attribute then has no element to attach to, so the engine ignores it.
    /// Opening a result element resets this flag.
    pub(super) no_attr_target: Cell<bool>,
    /// A stack of the namespace bindings declared on each open result element, used to
    /// avoid re-declaring a `(prefix, uri)` already in scope in the output.
    pub(super) out_ns: OutputNamespaces,
    /// Compiled-XPath cache, keyed by expression text.
    /// Stylesheet select/test expressions evaluate once per matched node. Compiling them each time dominated transform cost.
    /// This cache binds each distinct expression at most once per transform.
    /// The registry depends on host function declarations for this invocation.
    /// A stylesheet-wide cache therefore cannot safely share bound expressions across transforms with different hosts.
    /// Runtime syntax, cache keys, and binding storage consume the materialization allowance.
    pub(super) xpath_cache: RefCell<BTreeMap<String, Arc<BoundXPath<Self>>>>,
    pub(super) bound_slots: RefCell<Vec<Option<Arc<BoundXPath<Self>>>>>,
    pub(super) function_registry: Arc<FunctionRegistry<Self>>,
    /// A reusable `XPath` context holding the (fixed) namespace bindings and global variables.
    /// The engine builds it once after binding globals.
    /// Evaluations without local variables reuse it by reference instead of rebuilding namespace and global maps.
    /// This is `None` while globals still evaluate.
    pub(super) base_ctx: Option<Context>,
    /// Per-owner namespace/global contexts, cached after globals become immutable.
    pub(super) owner_ctx: LockCell<BTreeMap<Option<NodeHandle>, OwnerContext>>,
    /// Parsed attribute value templates, keyed by source text.
    pub(super) avt_cache: RefCell<BTreeMap<String, Arc<[AvtSegment]>>>,
    /// Parsed `format-number()` pictures, admitted after a second use so generated one-offs are not
    /// retained for the rest of the transform.
    /// Admission charges the retained keys, parsed affixes, and cache storage.
    pub(super) number_picture_cache: RefCell<NumberPictureCache>,
    /// Cached counting streams for default `xsl:number`, with neither `count` nor `from`, as in plain `<xsl:number/>`.
    /// Numbering the k-th node by walking to it costs O(k), so numbering every node is quadratic.
    /// One pass with a running counter per counting class answers every node in that pass.
    /// The class relation does not depend on the target (see [`NumberClass`]).
    ///
    /// These streams use [`Document::revision`] to track changes.
    /// The transform appends `document()` results and result-tree fragments to the workspace.
    /// Appends do not increase the revision because they cannot change an existing tree.
    /// The common case therefore avoids rebuilding the cache.
    /// An in-place edit increases the revision and drops all cached streams.
    pub(super) number_cache: RefCell<NumberCache>,
    /// Effective `xml:space` scopes indexed by workspace node ordinal and filled on first use.
    pub(super) xml_space_cache: RefCell<Vec<Option<bool>>>,
    /// Host-supplied top-level `xsl:param` values (see [`TransformationOptions::with_param`]). Each
    /// overrides the declared default of the matching global parameter.
    pub(super) host_params: Arc<BTreeMap<String, String>>,
    /// Host-registered extension functions, consulted for namespaced calls the engine and the
    /// built-in EXSLT modules do not implement.
    pub(super) host_functions: Option<&'r (dyn crate::xslt::ExtensionFunctions + Sync)>,
    /// Current template/instruction instantiation nesting depth.
    /// This turns runaway recursion into a `DepthLimitExceeded` error instead of a stack overflow.
    /// Examples include a template that applies itself to the same node or a named-template call that never ends.
    pub(super) depth: u32,
}

struct ContentFrame<'m> {
    node: NodeHandle,
    mode: Option<&'m str>,
    precedence: Option<i32>,
    operations: &'m [ContentOp],
    scope: usize,
    saved_scope_start: usize,
    saved_vars: Option<Vars>,
}

struct ForEachFrame<'m> {
    body: NodeHandle,
    nodes: Vec<NodeHandle>,
    next: usize,
    mode: Option<&'m str>,
    precedence: Option<i32>,
    saved_position: usize,
    saved_size: usize,
}

struct ApplyFrame<'m> {
    nodes: Vec<NodeHandle>,
    next: usize,
    mode: Option<&'m str>,
    supplied: Option<Arc<BTreeMap<Arc<str>, VarBinding>>>,
    saved_position: usize,
    saved_size: usize,
}

struct CopyFrame {
    nodes: Vec<NodeHandle>,
    next: usize,
    source: Option<OwnedNavigator>,
    close: Option<String>,
}

struct ResultElementFrame {
    name: Option<CompactString>,
    saved_no_attr_target: bool,
}

struct FallbackFrame<'m> {
    bodies: Vec<NodeHandle>,
    next: usize,
    node: NodeHandle,
    mode: Option<&'m str>,
    precedence: Option<i32>,
}

struct TextFrame {
    value: String,
    offset: usize,
    escape: bool,
    cdata: bool,
}

enum MarkupFrame {
    Comment {
        value: String,
        offset: usize,
    },
    Pi {
        target: String,
        data: String,
        target_offset: usize,
        data_offset: usize,
        separator_written: bool,
    },
}

enum CopyStep {
    Children(Vec<NodeHandle>),
    Element {
        name: String,
        bindings: Vec<(Option<CompactString>, CompactString)>,
        no_namespace: bool,
        attributes: Vec<(String, String)>,
        children: Vec<NodeHandle>,
    },
    Text(String),
    RawText(String),
    Attribute(String, String, Option<String>),
    Comment(String),
    Pi(String, String),
    Namespace(CompactString, CompactString),
    Ignore,
}

enum ShallowCopyStep {
    Attribute(String, String, Option<String>),
    Namespace(CompactString, CompactString),
    Ignore,
}

const INLINE_VALUE_BYTES: usize = 512;

/// The string value of an `xsl:value-of` whose select reads the context node directly.
fn direct_value_text<'w>(
    workspace: &'w Workspace<'_>,
    materialization: &crate::xpath::MaterializationBudget,
    node: NodeHandle,
    direct: &DirectSelect,
) -> Result<Cow<'w, str>> {
    match direct {
        DirectSelect::Context => materialization.node_cow(NodeRef::new(workspace, node)),
        DirectSelect::Attribute(name) => {
            let value = NodeRef::new(workspace, node)
                .as_element()
                .and_then(|element| element.attribute(name))
                .unwrap_or(Cow::Borrowed(""));
            match value {
                Cow::Borrowed(value) if value.len() > INLINE_VALUE_BYTES => {
                    Ok(Cow::Owned(materialization.copy_string(value)?))
                }
                value => {
                    materialization.charge(value.len())?;
                    Ok(value)
                }
            }
        }
        DirectSelect::Child(name) => workspace
            .node(node)
            .expect("retained source position")
            .child_elements()
            .find(|&child| {
                child.as_node().namespace_uri().is_none()
                    && child.as_node().local_name() == Some(name)
            })
            .map_or_else(
                || Ok(Cow::Borrowed("")),
                |child| materialization.node_cow(child.as_node()),
            ),
    }
}

fn copy_step(
    node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    output_namespaces: &OutputNamespaces,
    is_doe_marker: bool,
    materialization: &crate::xpath::MaterializationBudget,
) -> Result<CopyStep> {
    let doc = node.document();
    Ok(match node.kind() {
        NodeKind::Element => {
            if is_doe_marker {
                return Ok(CopyStep::RawText(materialization.node_string(node)?));
            }
            let name = node.display_name().unwrap_or_default();
            let bindings = node
                .as_element()
                .into_iter()
                .flat_map(crate::dom::ElementRef::raw_namespaces_in_scope)
                .filter_map(|namespace| {
                    namespace
                        .as_node()
                        .raw_namespace_binding()
                        .and_then(|(prefix, uri)| {
                            let prefix = prefix.map(|prefix| doc.interner().resolve(prefix));
                            let uri = doc.interner().resolve(uri);
                            (uri != INTERNAL_NS && !output_namespaces.matches(prefix, uri)).then(
                                || (prefix.map(CompactString::from), CompactString::from(uri)),
                            )
                        })
                })
                .collect();
            let attributes = node
                .as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                .filter(|&attribute| attribute.namespace_uri() != Some(INTERNAL_NS))
                .map(|attribute| {
                    (
                        attribute.display_name().unwrap_or_default(),
                        attribute.node_text().unwrap_or_default().into_owned(),
                    )
                })
                .collect();
            CopyStep::Element {
                name,
                bindings,
                no_namespace: node
                    .raw_expanded_name()
                    .and_then(|name| name.namespace)
                    .is_none(),
                attributes,
                children: node.children().map(NodeRef::handle).collect(),
            }
        }
        NodeKind::Document => CopyStep::Children(node.children().map(NodeRef::handle).collect()),
        NodeKind::Text | NodeKind::CData => {
            CopyStep::Text(node.node_text().unwrap_or_default().into_owned())
        }
        NodeKind::Attribute => CopyStep::Attribute(
            node.display_name().unwrap_or_default(),
            node.node_text().unwrap_or_default().into_owned(),
            node.namespace_uri().map(ToString::to_string),
        ),
        NodeKind::Comment => CopyStep::Comment(node.node_text().unwrap_or_default().into_owned()),
        NodeKind::ProcessingInstruction => CopyStep::Pi(
            node.pi_target().unwrap_or_default().to_string(),
            node.node_text().unwrap_or_default().into_owned(),
        ),
        NodeKind::Namespace => match node.namespace_node_name().filter(|name| !name.is_empty()) {
            Some(name) => CopyStep::Namespace(name.into(), node.string_value().as_ref().into()),
            None => CopyStep::Ignore,
        },
        NodeKind::DocumentType => CopyStep::Ignore,
    })
}

enum ExecutionFrame<'m> {
    Content(ContentFrame<'m>),
    ForEach(ForEachFrame<'m>),
    Apply(ApplyFrame<'m>),
    Copy(CopyFrame),
    ResultElement(ResultElementFrame),
    Fallback(FallbackFrame<'m>),
    Text(TextFrame),
    Markup(MarkupFrame),
}

#[derive(Debug)]
pub(super) enum FrameProgress {
    Pending,
    Complete,
}

#[cfg(test)]
impl FrameProgress {
    const fn is_pending(&self) -> bool {
        matches!(self, Self::Pending)
    }
}

/// Owns the lexical scope and next stylesheet child across instruction boundaries.
/// The common shallow cases keep their suspended frames inline.
pub(super) struct ContentFrames<'m> {
    current: Option<ExecutionFrame<'m>>,
    suspended: SmallVec<[ExecutionFrame<'m>; 2]>,
    vars: Vars,
}

impl<'m> ContentFrames<'m> {
    pub(super) fn new(vars: Vars) -> Self {
        Self {
            current: None,
            suspended: SmallVec::new(),
            vars,
        }
    }

    fn push<'s: 'm>(
        &mut self,
        tx: &mut Transform<'s, '_>,
        body: NodeHandle,
        node: NodeHandle,
        mode: Option<&'m str>,
        precedence: Option<i32>,
        params: Option<BTreeMap<Arc<str>, VarBinding>>,
    ) -> Result<()> {
        Self::admit(tx)?;
        self.enter(tx, body, node, mode, precedence, params, None);
        Ok(())
    }

    /// Charge one content frame and check the instantiation depth before entering it.
    fn admit(tx: &Transform<'_, '_>) -> Result<()> {
        tx.charge_work(1)?;
        tx.check_instantiation_depth()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "a content frame records its XSLT context and the caller's variables"
    )]
    fn enter<'s: 'm>(
        &mut self,
        tx: &mut Transform<'s, '_>,
        body: NodeHandle,
        node: NodeHandle,
        mode: Option<&'m str>,
        precedence: Option<i32>,
        params: Option<BTreeMap<Arc<str>, VarBinding>>,
        saved_vars: Option<Vars>,
    ) {
        let scope = self.vars.len();
        if let Some(params) = params {
            for (name, value) in params {
                self.vars.insert_binding(name, value);
            }
        }
        let frame = ContentFrame {
            node,
            mode,
            precedence,
            operations: tx.sheet.body_program(body),
            scope,
            saved_scope_start: tx.scope_start.replace(scope),
            saved_vars,
        };
        tx.depth += 1;
        self.install(ExecutionFrame::Content(frame));
    }

    fn install(&mut self, frame: ExecutionFrame<'m>) {
        if let Some(parent) = self.current.replace(frame) {
            self.suspended.push(parent);
        }
    }

    fn push_for_each(
        &mut self,
        tx: &Transform<'_, '_>,
        body: NodeHandle,
        nodes: Vec<NodeHandle>,
        mode: Option<&'m str>,
        precedence: Option<i32>,
    ) {
        let frame = ForEachFrame {
            body,
            nodes,
            next: 0,
            mode,
            precedence,
            saved_position: tx.ctx_position,
            saved_size: tx.ctx_size,
        };
        self.install(ExecutionFrame::ForEach(frame));
    }

    fn push_apply(
        &mut self,
        tx: &Transform<'_, '_>,
        nodes: Vec<NodeHandle>,
        mode: Option<&'m str>,
        supplied: Option<BTreeMap<Arc<str>, VarBinding>>,
    ) {
        let frame = ApplyFrame {
            nodes,
            next: 0,
            mode,
            supplied: supplied.map(Arc::new),
            saved_position: tx.ctx_position,
            saved_size: tx.ctx_size,
        };
        self.install(ExecutionFrame::Apply(frame));
    }

    fn push_copy(
        &mut self,
        nodes: Vec<NodeHandle>,
        source: Option<OwnedNavigator>,
        close: Option<String>,
    ) {
        let frame = CopyFrame {
            nodes,
            next: 0,
            source,
            close,
        };
        self.install(ExecutionFrame::Copy(frame));
    }

    fn push_result_element(&mut self, name: Option<CompactString>, saved_no_attr_target: bool) {
        let frame = ResultElementFrame {
            name,
            saved_no_attr_target,
        };
        self.install(ExecutionFrame::ResultElement(frame));
    }

    fn push_fallback(
        &mut self,
        tx: &Transform<'_, '_>,
        instr: NodeHandle,
        node: NodeHandle,
        mode: Option<&'m str>,
        precedence: Option<i32>,
    ) -> Result<()> {
        let instruction = crate::dom::NodeRef::new(tx.sheet.doc.as_ref(), instr);
        let bodies: Vec<_> = instruction
            .child_elements()
            .filter(|&child| {
                child.namespace_uri() == Some(XSL_NS) && child.local_name() == "fallback"
            })
            .map(|element| element.as_node().handle())
            .collect();
        if bodies.is_empty() {
            let doc = &tx.sheet.doc;
            let local = instruction.local_name().unwrap_or_default();
            let display = match instruction.raw_qname().and_then(|q| q.prefix) {
                Some(prefix) => format!("{}:{local}", doc.interner().resolve(prefix)),
                None => local.to_string(),
            };
            return Err(
                Error::well_formedness(Position::START).with_context(format!(
                    "no template rule and no xsl:fallback for element '{display}'"
                )),
            );
        }
        let frame = FallbackFrame {
            bodies,
            next: 0,
            node,
            mode,
            precedence,
        };
        self.install(ExecutionFrame::Fallback(frame));
        Ok(())
    }

    fn push_text(&mut self, tx: &mut Transform<'_, '_>, value: String, escape: bool) -> Result<()> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "all larger inputs already use the framed branch, and lowering/removing the 512-byte inline shortcut only affects existing short inputs. Node capture and deferred whitespace call the same regular text writer on either branch. Otherwise both branches call begin_stream_text once with the complete value, emit the same UTF-8 bytes through stream_text_part, and call end_stream_text once; all admission/output charges remain identical. The only extra state is one fixed TextFrame owning the already-owned String; at most two bounded chunks and one completion step replace a single inline write. Public stream chunk boundaries are not fixed, and the independent writer chunk cap is unchanged. No input-sized copying or unbounded additional-work factor is introduced.")]

        // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "all larger inputs already use the framed branch, and lowering/removing the 512-byte inline shortcut only affects existing short inputs. Node capture and deferred whitespace call the same regular text writer on either branch. Otherwise both branches call begin_stream_text once with the complete value, emit the same UTF-8 bytes through stream_text_part, and call end_stream_text once; all admission/output charges remain identical. The only extra state is one fixed TextFrame owning the already-owned String; at most two bounded chunks and one completion step replace a single inline write. Public stream chunk boundaries are not fixed, and the independent writer chunk cap is unchanged. No input-sized copying or unbounded additional-work factor is introduced.")]
        value.len() <=
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "all larger inputs already use the framed branch, and lowering/removing the 512-byte inline shortcut only affects existing short inputs. Node capture and deferred whitespace call the same regular text writer on either branch. Otherwise both branches call begin_stream_text once with the complete value, emit the same UTF-8 bytes through stream_text_part, and call end_stream_text once; all admission/output charges remain identical. The only extra state is one fixed TextFrame owning the already-owned String; at most two bounded chunks and one completion step replace a single inline write. Public stream chunk boundaries are not fixed, and the independent writer chunk cap is unchanged. No input-sized copying or unbounded additional-work factor is introduced.")]

            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "all larger inputs already use the framed branch, and lowering/removing the 512-byte inline shortcut only affects existing short inputs. Node capture and deferred whitespace call the same regular text writer on either branch. Otherwise both branches call begin_stream_text once with the complete value, emit the same UTF-8 bytes through stream_text_part, and call end_stream_text once; all admission/output charges remain identical. The only extra state is one fixed TextFrame owning the already-owned String; at most two bounded chunks and one completion step replace a single inline write. Public stream chunk boundaries are not fixed, and the independent writer chunk cap is unchanged. No input-sized copying or unbounded additional-work factor is introduced.")]

            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "all larger inputs already use the framed branch, and lowering/removing the 512-byte inline shortcut only affects existing short inputs. Node capture and deferred whitespace call the same regular text writer on either branch. Otherwise both branches call begin_stream_text once with the complete value, emit the same UTF-8 bytes through stream_text_part, and call end_stream_text once; all admission/output charges remain identical. The only extra state is one fixed TextFrame owning the already-owned String; at most two bounded chunks and one completion step replace a single inline write. Public stream chunk boundaries are not fixed, and the independent writer chunk cap is unchanged. No input-sized copying or unbounded additional-work factor is introduced.")]

            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "all larger inputs already use the framed branch, and lowering/removing the 512-byte inline shortcut only affects existing short inputs. Node capture and deferred whitespace call the same regular text writer on either branch. Otherwise both branches call begin_stream_text once with the complete value, emit the same UTF-8 bytes through stream_text_part, and call end_stream_text once; all admission/output charges remain identical. The only extra state is one fixed TextFrame owning the already-owned String; at most two bounded chunks and one completion step replace a single inline write. Public stream chunk boundaries are not fixed, and the independent writer chunk cap is unchanged. No input-sized copying or unbounded additional-work factor is introduced.")]
            512
        {
            Self::write_inline_text(&mut tx.out, &value, escape)?;
            return tx.check_output();
        }
        if tx.out.captures_nodes() || (tx.out.defers_prolog() && value.trim_ascii().is_empty()) {
            tx.emit_text(&value, !escape);
            return tx.check_output();
        }
        let cdata = tx.out.begin_stream_text(&value, escape)?;
        let frame = TextFrame {
            value,
            offset: 0,
            escape,
            cdata,
        };
        self.install(ExecutionFrame::Text(frame));
        Ok(())
    }

    fn write_inline_text(out: &mut ResultWriter<'_>, value: &str, escape: bool) -> Result<()> {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "write_inline_text has only two production callers, both admitting <=512 bytes. These mutations only route additional ordinary non-captured text through ResultWriter::text/text_raw instead of begin_stream_text/stream_text_part/end_stream_text; they never move captured nodes or undecided whitespace off the existing regular-writer path. On the additional states the writer method is already decided or non-whitespace decides XML in both paths; plain-string capture is only enabled together with node capture in production. Both writer implementations charge the complete value by the identical 6*n+32 (or n+32) formula once, flush/start/mark the same parent, use the same raw/text/CDATA/escaping rules, and emit the same bytes. Sticky regular-writer errors are taken immediately by check_output in both callers, matching immediate streamed-writer errors. The affected value is <=512 bytes, bounding helper/scheduling work without changed output, budget, or public chunk limits.")]
        out.captures_nodes()
            || (
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "write_inline_text has only two production callers, both admitting <=512 bytes. These mutations only route additional ordinary non-captured text through ResultWriter::text/text_raw instead of begin_stream_text/stream_text_part/end_stream_text; they never move captured nodes or undecided whitespace off the existing regular-writer path. On the additional states the writer method is already decided or non-whitespace decides XML in both paths; plain-string capture is only enabled together with node capture in production. Both writer implementations charge the complete value by the identical 6*n+32 (or n+32) formula once, flush/start/mark the same parent, use the same raw/text/CDATA/escaping rules, and emit the same bytes. Sticky regular-writer errors are taken immediately by check_output in both callers, matching immediate streamed-writer errors. The affected value is <=512 bytes, bounding helper/scheduling work without changed output, budget, or public chunk limits.")]

                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "write_inline_text has only two production callers, both admitting <=512 bytes. These mutations only route additional ordinary non-captured text through ResultWriter::text/text_raw instead of begin_stream_text/stream_text_part/end_stream_text; they never move captured nodes or undecided whitespace off the existing regular-writer path. On the additional states the writer method is already decided or non-whitespace decides XML in both paths; plain-string capture is only enabled together with node capture in production. Both writer implementations charge the complete value by the identical 6*n+32 (or n+32) formula once, flush/start/mark the same parent, use the same raw/text/CDATA/escaping rules, and emit the same bytes. Sticky regular-writer errors are taken immediately by check_output in both callers, matching immediate streamed-writer errors. The affected value is <=512 bytes, bounding helper/scheduling work without changed output, budget, or public chunk limits.")]

                // #[gamma::skip(logical.and_to_or, tag = "equivalent", reason = "write_inline_text has only two production callers, both admitting <=512 bytes. These mutations only route additional ordinary non-captured text through ResultWriter::text/text_raw instead of begin_stream_text/stream_text_part/end_stream_text; they never move captured nodes or undecided whitespace off the existing regular-writer path. On the additional states the writer method is already decided or non-whitespace decides XML in both paths; plain-string capture is only enabled together with node capture in production. Both writer implementations charge the complete value by the identical 6*n+32 (or n+32) formula once, flush/start/mark the same parent, use the same raw/text/CDATA/escaping rules, and emit the same bytes. Sticky regular-writer errors are taken immediately by check_output in both callers, matching immediate streamed-writer errors. The affected value is <=512 bytes, bounding helper/scheduling work without changed output, budget, or public chunk limits.")]
                out.defers_prolog() && value.trim_ascii().is_empty()
            )
        {
            if escape {
                out.text(value);
            } else {
                out.text_raw(value);
            }
        } else {
            let cdata = out.begin_stream_text(value, escape)?;
            out.stream_text_part(value, escape, cdata);
            out.end_stream_text(cdata);
        }
        Ok(())
    }

    fn push_comment(&mut self, tx: &mut Transform<'_, '_>, value: String) -> Result<()> {
        if tx.out.captures_nodes() || tx.out.defers_prolog() {
            tx.out.comment(&value);
            return tx.check_output();
        }
        if tx.out.begin_stream_comment(&value)? {
            let frame = MarkupFrame::Comment { value, offset: 0 };
            self.install(ExecutionFrame::Markup(frame));
        }
        Ok(())
    }

    fn push_pi(&mut self, tx: &mut Transform<'_, '_>, target: String, data: String) -> Result<()> {
        if tx.out.captures_nodes() || tx.out.defers_prolog() {
            tx.out.pi(&target, &data);
            return tx.check_output();
        }
        if tx.out.begin_stream_pi(target.len(), data.len())? {
            let frame = MarkupFrame::Pi {
                target,
                data,
                target_offset: 0,
                data_offset: 0,
                separator_written: false,
            };
            self.install(ExecutionFrame::Markup(frame));
        }
        Ok(())
    }

    fn copy_one(
        &mut self,
        tx: &mut Transform<'_, '_>,
        node: NodeHandle,
        source: Option<OwnedNavigator>,
    ) -> Result<()> {
        tx.charge_work(1)?;
        let source_node = match source.as_ref() {
            Some(document) => crate::dom::NodeRef::new(document.as_navigator(), node),
            None => crate::dom::NodeRef::new(tx.workspace.as_navigator(), node),
        };
        let is_doe_marker = source.is_none() && tx.rtf_doe_nodes.contains(&node);
        let kind = source_node.kind();
        if tx.text_only_content.get()
            && !matches!(kind, NodeKind::Text | NodeKind::CData)
            && !is_doe_marker
        {
            return Ok(());
        }
        if matches!(kind, NodeKind::Text | NodeKind::CData)
            && let Some(text) = source_node.node_text()
            && (
                // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "At exactly 512 bytes copy falls through to push_text, which uses the same escaping, capture/prolog handling and single writer charge.")]
                text.len() <=
                // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "The text copy threshold only chooses inline versus framed emission; both preserve capture/prolog handling, escaping and a single writer charge.")]
                512
            )
        {
            Self::write_inline_text(&mut tx.out, &text, true)?;
            return tx.check_output();
        }
        let operation = copy_step(source_node, &tx.out_ns, is_doe_marker, &tx.materialization)?;
        match operation {
            CopyStep::Children(children) => self.push_copy(children, source, None),
            CopyStep::Element {
                name,
                bindings,
                no_namespace,
                attributes,
                children,
            } => {
                tx.out.start_element(&name);
                tx.out_ns.push(Vec::new());
                for (prefix, uri) in bindings {
                    tx.declare_ns(prefix, uri);
                }
                if no_namespace {
                    tx.declare_ns(None, CompactString::default());
                }
                for (name, value) in attributes {
                    tx.out.attribute(&name, &value);
                }
                tx.check_output()?;
                self.push_copy(children, source, Some(name));
            }
            CopyStep::Text(text) => self.push_text(tx, text, true)?,
            CopyStep::RawText(text) => self.push_text(tx, text, tx.text_only_content.get())?,
            CopyStep::Attribute(name, value, namespace) => {
                tx.write_attribute(&name, &value, namespace.as_deref());
            }
            CopyStep::Comment(text) => self.push_comment(tx, text)?,
            CopyStep::Pi(target, data) => self.push_pi(tx, target, data)?,
            CopyStep::Namespace(prefix, uri) => tx.declare_ns(Some(prefix), uri),
            CopyStep::Ignore => {}
        }
        tx.check_output()
    }

    pub(super) fn apply_one<'s: 'm>(
        &mut self,
        tx: &mut Transform<'s, '_>,
        node: NodeHandle,
        mode: Option<&'m str>,
        max_precedence: Option<i32>,
        supplied: Option<&BTreeMap<Arc<str>, VarBinding>>,
    ) -> Result<()> {
        tx.charge_work(1)?;
        let source = NodeRef::new(tx.source(), node);
        if
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "should_strip_source_text returns false when the stylesheet has no strip-space rules; the additional read-only check has no budget charge.")]
        !tx.sheet.strip_space.is_empty() && tx.should_strip_source_text(source) {
            return Ok(());
        }
        if let Some((body, precedence)) =
            tx.find_template_at(source.position(), mode, max_precedence)?
        {
            let filtered = supplied
                .map(|params| tx.filter_params_for_template(body, params))
                .transpose()?;
            self.push_isolated(tx, body, node, mode, Some(precedence), filtered)?;
        } else {
            match source.kind() {
                NodeKind::Document | NodeKind::Element => {
                    let children = source
                        .children()
                        .filter(|&child| !tx.should_strip_source_text(child))
                        .map(NodeRef::handle)
                        .collect();
                    self.push_apply(tx, children, mode, None);
                }
                NodeKind::Text | NodeKind::CData | NodeKind::Attribute => {
                    let text = crate::dom::NodeRef::new(&tx.workspace, node)
                        .workspace_text()
                        .unwrap_or_default();
                    if
                    // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.le_to_ge, relational.le_to_lt, tag = "equivalent", reason = "Built-in text emission uses the same escaping, capture/prolog handling and single writer charge on both the inline and push_text paths; only partitioning changes.")]
                    text.len() <=
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "This crossover changes only text lengths <=513. The alternate push_text path uses the same escaping, capture/prolog handling and full-value writer charge. Extra copying is bounded by 512 bytes; the 513-byte case adds one fixed TextFrame and at most two bounded output parts. Both paths use the same final check_output and independent stream chunk cap.")]
                        512
                    {
                        Self::write_inline_text(&mut tx.out, &text, true)?;
                    } else {
                        let text = text.into_owned();
                        self.push_text(tx, text, true)?;
                    }
                }
                _ => {}
            }
            tx.check_output()?;
        }
        Ok(())
    }

    fn push_isolated<'s: 'm>(
        &mut self,
        tx: &mut Transform<'s, '_>,
        body: NodeHandle,
        node: NodeHandle,
        mode: Option<&'m str>,
        precedence: Option<i32>,
        params: Option<BTreeMap<Arc<str>, VarBinding>>,
    ) -> Result<()> {
        Self::admit(tx)?;
        let caller_vars = mem::take(&mut self.vars);
        self.enter(tx, body, node, mode, precedence, params, Some(caller_vars));
        Ok(())
    }

    // #[gamma::skip(fn_value.unit, tag = "timeout", reason = "A completed execution frame must be removed to let execution progress.")]
    fn pop(&mut self, tx: &mut Transform<'_, '_>) {
        if let Some(frame) = self.current.take() {
            match frame {
                ExecutionFrame::Content(frame) => {
                    self.vars.truncate(frame.scope);
                    if let Some(caller_vars) = frame.saved_vars {
                        self.vars = caller_vars;
                    }
                    tx.scope_start.set(frame.saved_scope_start);
                    tx.depth -= 1;
                }
                ExecutionFrame::ForEach(frame) => {
                    tx.ctx_position = frame.saved_position;
                    tx.ctx_size = frame.saved_size;
                }
                ExecutionFrame::Apply(frame) => {
                    tx.ctx_position = frame.saved_position;
                    tx.ctx_size = frame.saved_size;
                }
                ExecutionFrame::ResultElement(frame) => {
                    tx.no_attr_target.set(frame.saved_no_attr_target);
                    if frame.name.is_some() {
                        let namespace_frame = tx.out_ns.pop();
                        debug_assert!(
                            namespace_frame.is_some(),
                            "closing a result element must pop its namespace frame"
                        );
                    }
                }
                ExecutionFrame::Copy(_)
                | ExecutionFrame::Fallback(_)
                | ExecutionFrame::Text(_)
                | ExecutionFrame::Markup(_) => {}
            }
            self.current = self.suspended.pop();
        }
    }

    fn progress(&self) -> FrameProgress {
        if self.current.is_some() {
            FrameProgress::Pending
        } else {
            FrameProgress::Complete
        }
    }

    /// Execute one child, preserving the frame and its variables for the next call.
    #[expect(
        clippy::too_many_lines,
        reason = "one resumable transition dispatches each execution-frame variant"
    )]
    pub(super) async fn step<'s: 'm>(
        &mut self,
        tx: &mut Transform<'s, '_>,
    ) -> Result<FrameProgress> {
        let Some(frame) = self.current.as_mut() else {
            return Ok(FrameProgress::Complete);
        };
        let frame = match frame {
            ExecutionFrame::ForEach(iteration) => {
                let Some(&node) = iteration.nodes.get(iteration.next) else {
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Without popping the exhausted for-each frame, the executor repeatedly steps the same frame.")]
                    self.pop(tx);
                    return Ok(self.progress());
                };
                tx.ctx_position = iteration.next + 1;
                tx.ctx_size = iteration.nodes.len();
                iteration.next += 1;
                let body = iteration.body;
                let mode = iteration.mode;
                let precedence = iteration.precedence;
                self.push(tx, body, node, mode, precedence, None)?;
                return Ok(FrameProgress::Pending);
            }
            ExecutionFrame::Apply(iteration) => {
                let Some(&node) = iteration.nodes.get(iteration.next) else {
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The exhausted apply frame must be removed.")]
                    self.pop(tx);
                    return Ok(self.progress());
                };
                tx.ctx_position = iteration.next + 1;
                tx.ctx_size = iteration.nodes.len();
                iteration.next += 1;
                let mode = iteration.mode;
                let supplied = iteration.supplied.clone();
                tx.prepare_dispatch(node, mode, None).await?;
                self.apply_one(tx, node, mode, None, supplied.as_deref())?;
                return Ok(FrameProgress::Pending);
            }
            ExecutionFrame::Copy(copy) => {
                let Some(&node) = copy.nodes.get(copy.next) else {
                    if let Some(name) = &copy.close {
                        tx.out.end_element(name);
                        let namespace_frame = tx.out_ns.pop();
                        debug_assert!(
                            namespace_frame.is_some(),
                            "closing a copied element must pop its namespace frame"
                        );
                        tx.check_output()?;
                    }
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The exhausted copy frame must be removed.")]
                    self.pop(tx);
                    return Ok(self.progress());
                };
                copy.next += 1;
                let source = copy.source.clone();
                self.copy_one(tx, node, source)?;
                return Ok(FrameProgress::Pending);
            }
            ExecutionFrame::ResultElement(element) => {
                if let Some(name) = &element.name {
                    tx.out.end_element(name);
                    tx.check_output()?;
                }
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The closed result-element frame must be removed.")]
                self.pop(tx);
                return Ok(self.progress());
            }
            ExecutionFrame::Fallback(fallback) => {
                let Some(&body) = fallback.bodies.get(fallback.next) else {
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The exhausted fallback frame must be removed.")]
                    self.pop(tx);
                    return Ok(self.progress());
                };
                fallback.next += 1;
                let (node, mode, precedence) = (fallback.node, fallback.mode, fallback.precedence);
                self.push(tx, body, node, mode, precedence, None)?;
                return Ok(FrameProgress::Pending);
            }
            ExecutionFrame::Text(text) => {
                // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Completed text must leave its frame instead of emitting empty chunks.")]
                if text.offset == text.value.len() {
                    tx.out.end_stream_text(text.cdata);
                    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The completed text frame must be removed.")]
                    self.pop(tx);
                    return Ok(self.progress());
                }
                let mut end =
                    // #[gamma::skip(arith.add_to_mul, tag = "timeout", reason = "Multiplication leaves the initial text cursor at zero.")]
                    (text.offset
                        // #[gamma::skip(literal.int_to_zero, literal.int_to_one, tag = "timeout", reason = "A text chunk must fit a complete UTF-8 character.")]
                        + (
                            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "511 and 513 only repartition streamed text: the writer caps delivered chunks independently, retains CDATA brackets, and charges the complete value once.")]
                            512
                        ))
                        .min(text.value.len());
                while !text.value.is_char_boundary(end) {
                    // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The UTF-8 boundary cursor must retreat.")]
                    // #[gamma::skip(assign.sub_to_add, tag = "equivalent", reason = "Advancing to the next UTF-8 boundary instead of retreating repartitions the same text; end remains within the value and the writer independently caps chunks.")]
                    end -= 1;
                }
                // #[gamma::skip(logical.and_remove_left, relational.lt_to_gt, tag = "equivalent", reason = "Removing only the CDATA check preserves the end-before-length guard, and end cannot exceed length; retreat remains optional safe repartitioning because the writer retains brackets independently.")]
                let has_more_cdata = text.cdata && end < text.value.len();
                // #[gamma::skip(cond.always_true, cond.negate, tag = "timeout", reason = "Unconditional CDATA retreat can prevent text progress.")]
                if
                // #[gamma::skip(cond.always_false, logical.and_remove_right, string.ends_with_to_starts_with, literal.char_to_distinct, literal.char_to_nul, tag = "equivalent", reason = "The end-before-length guard stays intact; omitting this optional bracket check or retreat only changes a safe partition, and the writer retains trailing CDATA brackets independently.")]
                has_more_cdata && text.value[..end].ends_with(']') {
                    // #[gamma::skip(assign.sub_to_add, stmt.delete_assign, tag = "equivalent", reason = "Omitting or advancing this optional retreat only changes a safe UTF-8 partition; the following boundary loop bounds the slice and the writer retains brackets across partitions.")]
                    end -=
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_zero, tag = "equivalent", reason = "Nonfinal text chunks start near 512 bytes, so retreating zero, one or three bytes still progresses; the following UTF-8 loop makes the cut safe and the writer retains CDATA brackets independently.")]
                        2;
                    while !text.value.is_char_boundary(end) {
                        // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The CDATA UTF-8 boundary cursor must retreat.")]
                        // #[gamma::skip(assign.sub_to_add, tag = "equivalent", reason = "Advancing to the next UTF-8 boundary rather than retreating only repartitions the same text; end stays within the value and bracket state belongs to the writer.")]
                        end -= 1;
                    }
                }
                tx.out
                    .stream_text_part(&text.value[text.offset..end], text.escape, text.cdata);
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Repeating the same text chunk grows output without advancing.")]
                text.offset = end;
                return Ok(FrameProgress::Pending);
            }
            ExecutionFrame::Markup(markup) => {
                match markup {
                    MarkupFrame::Comment { value, offset } => {
                        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Completed comments must leave their frame.")]
                        if *offset == value.len() {
                            tx.out.end_stream_comment();
                            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The completed comment frame must be removed.")]
                            self.pop(tx);
                            return Ok(self.progress());
                        }
                        let mut end =
                            // #[gamma::skip(arith.add_to_mul, tag = "timeout", reason = "Multiplication leaves the initial comment cursor at zero.")]
                            (*offset
                                // #[gamma::skip(literal.int_to_zero, literal.int_to_one, tag = "timeout", reason = "A comment chunk must fit a complete UTF-8 character.")]
                                +
                                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "511 and 513 only repartition comment text; the writer receives the next character and repairs hyphens across partitions, with independently capped delivered chunks.")]
                                512)
                                .min(value.len());
                        while !value.is_char_boundary(end) {
                            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The comment UTF-8 boundary cursor must retreat.")]
                            // #[gamma::skip(assign.sub_to_add, tag = "equivalent", reason = "The next UTF-8 boundary is within value.len(); advancing instead of retreating only repartitions the same comment and the writer preserves cross-part hyphens.")]
                            end -= 1;
                        }
                        tx.out
                            .stream_comment_part(&value[*offset..end], value[end..].chars().next());
                        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The comment cursor must advance.")]
                        *offset = end;
                    }
                    MarkupFrame::Pi {
                        target,
                        data,
                        target_offset,
                        data_offset,
                        separator_written,
                    } => {
                        // #[gamma::skip(cond.always_true, relational.lt_to_le, tag = "timeout", reason = "A completed PI target must advance to its data.")]
                        if *target_offset < target.len() {
                            let mut end =
                                // #[gamma::skip(arith.add_to_mul, tag = "timeout", reason = "Multiplication leaves the initial PI-target cursor at zero.")]
                                (*target_offset
                                    // #[gamma::skip(literal.int_to_zero, literal.int_to_one, tag = "timeout", reason = "A PI-target chunk must fit a complete UTF-8 character.")]
                                    +
                                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "511 and 513 only repartition PI target text; UTF-8 cuts stay within the target and delivered chunks are capped independently.")]
                                    512)
                                    .min(target.len());
                            while !target.is_char_boundary(end) {
                                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The PI-target UTF-8 boundary cursor must retreat.")]
                                // #[gamma::skip(assign.sub_to_add, tag = "equivalent", reason = "The next UTF-8 boundary is within target.len(); advancing instead of retreating only repartitions the same PI target.")]
                                end -= 1;
                            }
                            tx.out.stream_pi_target_part(&target[*target_offset..end]);
                            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The PI-target cursor must advance.")]
                            *target_offset = end;
                        // #[gamma::skip(cond.always_true, relational.lt_to_le, tag = "timeout", reason = "Completed PI data must leave its frame.")]
                        } else if *data_offset < data.len() {
                            if !*separator_written {
                                tx.out.stream_pi_target_part(" ");
                                *separator_written = true;
                            }
                            let mut end =
                                // #[gamma::skip(arith.add_to_mul, tag = "timeout", reason = "Multiplication leaves the initial PI-data cursor at zero.")]
                                (*data_offset
                                    // #[gamma::skip(literal.int_to_zero, literal.int_to_one, tag = "timeout", reason = "A PI-data chunk must fit a complete UTF-8 character.")]
                                    +
                                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "511 and 513 only repartition PI data; the writer receives the next character and repairs terminators across partitions, with independently capped delivered chunks.")]
                                    512)
                                    .min(data.len());
                            while !data.is_char_boundary(end) {
                                // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The PI-data UTF-8 boundary cursor must retreat.")]
                                // #[gamma::skip(assign.sub_to_add, tag = "equivalent", reason = "The next UTF-8 boundary is within data.len(); advancing instead of retreating only repartitions the same PI data and the writer preserves cross-part terminators.")]
                                end -= 1;
                            }
                            tx.out.stream_pi_part(
                                &data[*data_offset..end],
                                data[end..].chars().next(),
                            );
                            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The PI-data cursor must advance.")]
                            *data_offset = end;
                        } else {
                            tx.out.end_stream_pi();
                            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The completed PI frame must be removed.")]
                            self.pop(tx);
                            return Ok(self.progress());
                        }
                    }
                }
                return Ok(FrameProgress::Pending);
            }
            ExecutionFrame::Content(frame) => frame,
        };
        let Some((operation, remaining)) = frame.operations.split_first() else {
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The exhausted content frame must be removed.")]
            self.pop(tx);
            return Ok(self.progress());
        };
        frame.operations = remaining;
        let operation = *operation;
        let node = frame.node;
        let mode = frame.mode;
        let precedence = frame.precedence;

        if let ContentKind::Text { emit } = operation.kind {
            tx.charge_work(1)?;
            if emit {
                let text =
                    NodeRef::from_position(tx.sheet.doc.as_ref(), operation.position as usize)
                        .stylesheet_text()
                        .unwrap_or_default();
                if
                // #[gamma::skip(cond.always_false, relational.le_to_lt, tag = "equivalent", reason = "Literal stylesheet text uses identical capture/prolog handling, escaping and writer charges on the inline and push_text paths; only partitioning changes.")]
                text.len() <=
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "The literal-text threshold only selects inline versus framed emission with identical capture/prolog handling, escaping and writer charges.")]
                    512
                {
                    Self::write_inline_text(&mut tx.out, text, true)?;
                    tx.check_output()?;
                } else {
                    self.push_text(tx, text.to_string(), true)?;
                }
            }
            return Ok(FrameProgress::Pending);
        }
        if matches!(operation.kind, ContentKind::Ignored) {
            tx.charge_work(1)?;
            tx.check_output()?;
            return Ok(FrameProgress::Pending);
        }
        let instr =
            NodeRef::from_position(tx.sheet.doc.as_ref(), operation.position as usize).handle();
        if matches!(operation.kind, ContentKind::Instruction) {
            let sheet = tx.sheet;
            let kind = sheet
                .instr_cache
                .get(operation.position as usize)
                .expect("compiled XSLT instruction")
                .as_ref();
            let child_body = match kind {
                Instr::ValueOf {
                    select,
                    disable_esc,
                } => {
                    tx.charge_work(1)?;
                    let value = if let Some(direct) = &select.direct {
                        direct_value_text(&tx.workspace, &tx.materialization, node, direct)?
                    } else {
                        // #[gamma::skip(match_arm.never_matches, tag = "equivalent", reason = "The sole non-wildcard numeric arm and generic consume_string arm charge the same327-byte allowance and use the same formatter. Every f64 text fits the subsequent512-byte inline path with identical writer effects.")]
                        match tx
                            .eval_operand_value(node, select, &self.vars, instr.into())
                            .await?
                        {
                            Value::Num(number) => {
                                // The same allowance `string_cow` charges for a formatted number.
                                tx.materialization.charge(327)?;
                                let mut integer = itoa::Buffer::new();
                                Self::write_inline_text(
                                    &mut tx.out,
                                    &crate::xpath::number_text(number, &mut integer),
                                    !disable_esc,
                                )?;
                                tx.check_output()?;
                                return Ok(FrameProgress::Pending);
                            }
                            value => {
                                Cow::Owned(tx.materialization.consume_string(value, tx.source())?)
                            }
                        }
                    };
                    if value.len() <= INLINE_VALUE_BYTES {
                        Self::write_inline_text(&mut tx.out, &value, !disable_esc)?;
                        tx.check_output()?;
                        return Ok(FrameProgress::Pending);
                    }
                    let value = match value {
                        Cow::Borrowed(value) => tx.materialization.copy_string(value)?,
                        Cow::Owned(value) => value,
                    };
                    self.push_text(tx, value, !disable_esc)?;
                    return Ok(FrameProgress::Pending);
                }
                Instr::Text { value, disable_esc } => {
                    tx.charge_work(1)?;
                    if
                    // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.le_to_lt, relational.le_to_ge, tag = "equivalent", reason = "xsl:text uses identical capture/prolog handling, escaping and writer charges on the inline and push_text paths; its owned copy is unmetered and only partitioning changes.")]
                    value.len() <=
                        // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "The xsl:text threshold only selects inline versus framed emission with identical capture/prolog handling, escaping and writer charges.")]
                        512
                    {
                        Self::write_inline_text(&mut tx.out, value, !disable_esc)?;
                        tx.check_output()?;
                    } else {
                        self.push_text(tx, value.to_string(), !disable_esc)?;
                    }
                    return Ok(FrameProgress::Pending);
                }
                Instr::Comment => {
                    tx.charge_work(1)?;
                    if !tx.text_only_content.get() {
                        let saved = tx.text_only_content.replace(true);
                        let value = tx
                            .body_to_string_in(instr, node, &self.vars, mode, precedence)
                            .await;
                        tx.text_only_content.set(saved);
                        let value = value?;
                        self.push_comment(tx, value)?;
                    }
                    return Ok(FrameProgress::Pending);
                }
                Instr::ProcessingInstruction { name } => {
                    tx.charge_work(1)?;
                    if tx.text_only_content.get() {
                        return Ok(FrameProgress::Pending);
                    }
                    let target = tx.expand_avt(name, node, &self.vars, instr.into()).await?;
                    if target.eq_ignore_ascii_case("xml")
                        || !is_valid_qname(&target)
                        || target.contains(':')
                    {
                        return Err(Error::well_formedness(Position::START).with_context(
                            "xsl:processing-instruction name must be a non-'xml' NCName",
                        ));
                    }
                    let saved = tx.text_only_content.replace(true);
                    let data = tx
                        .body_to_string_in(instr, node, &self.vars, mode, precedence)
                        .await;
                    tx.text_only_content.set(saved);
                    let data = data?;
                    self.push_pi(tx, target, data)?;
                    return Ok(FrameProgress::Pending);
                }
                Instr::Number { .. } => {
                    tx.charge_work(1)?;
                    let value = tx.number_value(instr, node, &self.vars).await?;
                    self.push_text(tx, value, true)?;
                    return Ok(FrameProgress::Pending);
                }
                Instr::If { test } => {
                    tx.charge_work(1)?;
                    tx.eval_operand_bool(node, test, &self.vars, instr.into())
                        .await?
                        .then_some(instr)
                }
                Instr::Choose { whens, otherwise } => {
                    tx.charge_work(1)?;
                    let mut selected = None;
                    for (branch, test) in whens {
                        if tx
                            .eval_operand_bool(node, test, &self.vars, (*branch).into())
                            .await?
                        {
                            selected = Some(*branch);
                            break;
                        }
                    }
                    selected.or(*otherwise)
                }
                Instr::CallTemplate { body, params } => {
                    tx.charge_work(1)?;
                    let body = body.unwrap_or(instr);
                    let supplied = tx
                        .collect_with_params(params, node, &self.vars, mode, precedence)
                        .await?;
                    let filtered = supplied
                        .as_ref()
                        .map(|params| tx.filter_params_for_template(body, params))
                        .transpose()?;
                    self.push_isolated(tx, body, node, mode, precedence, filtered)?;
                    return Ok(FrameProgress::Pending);
                }
                Instr::ForEach { select } => {
                    tx.charge_work(1)?;
                    let mut nodes = tx.node_set(node, select, &self.vars, instr.into()).await?;
                    if !tx.sheet.strip_space.is_empty() {
                        nodes.retain(|&n| {
                            !tx.should_strip_source_text(NodeRef::new(tx.source(), n))
                        });
                    }
                    nodes = tx.sort_nodes(instr, node, nodes, &self.vars).await?;
                    self.push_for_each(tx, instr, nodes, mode, None);
                    return Ok(FrameProgress::Pending);
                }
                Instr::ApplyTemplates {
                    select,
                    mode: amode,
                    params,
                } => {
                    tx.charge_work(1)?;
                    let mut nodes = match select {
                        Some(select) => tx.node_set(node, select, &self.vars, instr.into()).await?,
                        None => tx
                            .source()
                            .node(node)
                            .expect("retained source position")
                            .children()
                            .map(NodeRef::handle)
                            .collect(),
                    };
                    if !tx.sheet.strip_space.is_empty() {
                        nodes.retain(|&selected| {
                            !tx.should_strip_source_text(NodeRef::new(tx.source(), selected))
                        });
                    }
                    nodes = tx.sort_nodes(instr, node, nodes, &self.vars).await?;
                    let supplied = tx
                        .collect_with_params(params, node, &self.vars, mode, precedence)
                        .await?;
                    self.push_apply(tx, nodes, amode.as_deref(), supplied);
                    return Ok(FrameProgress::Pending);
                }
                Instr::ApplyImports => {
                    tx.charge_work(1)?;
                    let precedence = precedence.ok_or_else(|| {
                        Error::well_formedness(Position::START)
                            .with_context("xsl:apply-imports requires a current template rule")
                    })?;
                    tx.prepare_dispatch(node, mode, Some(precedence)).await?;
                    self.apply_one(tx, node, mode, Some(precedence), None)?;
                    return Ok(FrameProgress::Pending);
                }
                Instr::CopyOf { select } => {
                    tx.charge_work(1)?;
                    match tx
                        .eval_operand_value(node, select, &self.vars, instr.into())
                        .await?
                    {
                        Value::Nodes(nodes) => self.push_copy(nodes, None, None),
                        Value::Rtf(_, Some(root)) => {
                            let children = crate::dom::NodeRef::new(tx.source(), root)
                                .children()
                                .map(NodeRef::handle)
                                .collect();
                            self.push_copy(children, None, None);
                        }
                        other => self.push_text(
                            tx,
                            tx.materialization.consume_string(other, tx.source())?,
                            true,
                        )?,
                    }
                    return Ok(FrameProgress::Pending);
                }
                Instr::Element {
                    name,
                    namespace,
                    use_sets,
                } => {
                    tx.charge_work(1)?;
                    if tx.text_only_content.get() {
                        return Ok(FrameProgress::Pending);
                    }
                    let created = tx
                        .open_computed_element(
                            instr,
                            node,
                            name,
                            namespace.as_deref(),
                            use_sets.as_deref(),
                            mode,
                            precedence,
                            &mut self.vars,
                        )
                        .await?;
                    let saved = tx.no_attr_target.replace(created.is_none());
                    self.push_result_element(created, saved);
                    self.push(tx, instr, node, mode, precedence, None)?;
                    return Ok(FrameProgress::Pending);
                }
                Instr::Copy => {
                    tx.charge_work(1)?;
                    let kind = crate::dom::NodeRef::new(tx.source(), node).kind();
                    if tx.text_only_content.get()
                        && !matches!(kind, NodeKind::Text | NodeKind::CData)
                    {
                        return Ok(FrameProgress::Pending);
                    }
                    match kind {
                        NodeKind::Element => {
                            let name = tx
                                .open_shallow_element(instr, node, mode, precedence, &mut self.vars)
                                .await?;
                            let saved = tx.no_attr_target.replace(false);
                            self.push_result_element(Some(name), saved);
                            self.push(tx, instr, node, mode, precedence, None)?;
                        }
                        NodeKind::Document => {
                            let instruction =
                                crate::dom::NodeRef::new(tx.sheet.doc.as_ref(), instr);
                            if let Some(sets) =
                                instruction.stylesheet_attribute("use-attribute-sets")
                            {
                                Box::pin(tx.apply_attribute_sets(
                                    sets,
                                    instruction,
                                    node,
                                    mode,
                                    precedence,
                                    &mut self.vars,
                                ))
                                .await?;
                            }
                            self.push(tx, instr, node, mode, precedence, None)?;
                        }
                        NodeKind::Text | NodeKind::CData => {
                            self.push_text(
                                tx,
                                crate::dom::NodeRef::new(&tx.workspace, node)
                                    .workspace_text()
                                    .unwrap_or_default()
                                    .into_owned(),
                                true,
                            )?;
                        }
                        NodeKind::Comment => {
                            self.push_comment(
                                tx,
                                crate::dom::NodeRef::new(&tx.workspace, node)
                                    .workspace_text()
                                    .unwrap_or_default()
                                    .into_owned(),
                            )?;
                        }
                        NodeKind::ProcessingInstruction => {
                            let target = crate::dom::NodeRef::new(&tx.workspace, node)
                                .pi_target()
                                .unwrap_or_default()
                                .to_string();
                            let data = crate::dom::NodeRef::new(&tx.workspace, node)
                                .workspace_text()
                                .unwrap_or_default()
                                .into_owned();
                            self.push_pi(tx, target, data)?;
                        }
                        _ => {
                            let operation = shallow_copy_step(
                                crate::dom::NodeRef::new(tx.source(), node),
                                &tx.materialization,
                            )?;
                            tx.copy_shallow_misc(operation);
                        }
                    }
                    tx.check_output()?;
                    return Ok(FrameProgress::Pending);
                }
                Instr::Other => {
                    tx.charge_work(1)?;
                    self.push_fallback(tx, instr, node, mode, precedence)?;
                    return Ok(FrameProgress::Pending);
                }
                _ => {
                    tx.charge_work(1)?;
                    tx.xsl_instruction_in(instr, node, &mut self.vars, mode, precedence)
                        .await?;
                    return Ok(FrameProgress::Pending);
                }
            };
            if let Some(body) = child_body {
                self.push(tx, body, node, mode, precedence, None)?;
            }
        } else if matches!(operation.kind, ContentKind::Literal) {
            tx.charge_work(1)?;
            if tx.text_only_content.get() {
                return Ok(FrameProgress::Pending);
            }
            let name = tx
                .open_literal_result(instr, node, mode, precedence, &mut self.vars)
                .await?;
            let saved = tx.no_attr_target.replace(false);
            self.push_result_element(Some(name), saved);
            self.push(tx, instr, node, mode, precedence, None)?;
        } else {
            debug_assert!(matches!(operation.kind, ContentKind::Extension));
            tx.charge_work(1)?;
            self.push_fallback(tx, instr, node, mode, precedence)?;
        }
        Ok(FrameProgress::Pending)
    }

    fn unwind(&mut self, tx: &mut Transform<'_, '_>) {
        while self.current.is_some() {
            // #[gamma::skip(stmt.delete_call, tag="timeout", reason="Recorded gamma timeout: the content frame stack is never unwound.")]
            self.pop(tx);
        }
    }
}

impl Host for Transform<'_, '_> {
    fn work_meter(&self) -> Option<&dyn Fn(u64) -> Result<()>> {
        self.work_meter
            .map(|meter| meter as &dyn Fn(u64) -> Result<()>)
    }

    fn navigator(&self) -> &dyn Navigator {
        self.source()
    }

    async fn call(&mut self, slot: usize, args: Vec<Value>, context: NodeHandle) -> Result<Value> {
        let registry = Arc::clone(&self.function_registry);
        let effect = registry.slot_effect(slot);
        let _depth = if matches!(effect, Some("key" | "dynamic")) {
            self.charge_work(1)?;
            Some(self.materialization.enter_evaluation()?)
        } else {
            None
        };
        if effect == Some("document") {
            return Box::pin(self.document_value(&args)).await;
        }
        if effect == Some("key") {
            let raw_name = match &args[0] {
                Value::Str(name) | Value::Rtf(name, _) => Cow::Borrowed(name.as_str()),
                other => Cow::Owned(self.materialization.string_value(other, self.source())?),
            };
            let owner = self.current_owner.get();
            let key_name = self.resolved_key_name(&raw_name, owner)?;
            let root = crate::dom::NodeRef::new(self.source(), context)
                .root_of()
                .handle();
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "ensure_key_index begins with the identical has_key_index(name, root) check and returns Ok immediately for a hit, before depth, work, materialization, pattern evaluation or mutation. Calling that no-op on a cache hit changes no observable effect.")]
            !self.has_key_index(&key_name, root) {
                Box::pin(self.ensure_key_index(&key_name, root)).await?;
            }
            self.remember_key_name(&raw_name, owner, &key_name)?;
        }
        if effect == Some("dynamic") {
            let expr = self.materialization.string_value(&args[0], self.source())?;
            return match self.compiled(&expr) {
                Ok(xp) => Box::pin(self.evaluate_dynamic(&xp, context)).await,
                Err(error) if error.category() == crate::ErrorCategory::ResourceLimit => Err(error),
                Err(_) => Ok(Value::Nodes(Vec::new())),
            };
        }
        registry.call_slot(
            slot,
            self,
            &args,
            NodeRef::new(self.source().as_navigator(), context),
        )
    }
}

impl<'r> Transform<'_, 'r> {
    pub(super) fn charge_work(&self, units: u64) -> Result<()> {
        if let Some(meter) = self.work_meter {
            meter(units)?;
        } else if let Some(remaining) = &self.default_remaining {
            crate::xslt::transformation_options::charge_default_work(remaining, units)?;
        }
        Ok(())
    }

    fn check_instantiation_depth(&self) -> Result<()> {
        if self.depth >= MAX_INSTANTIATION_DEPTH {
            return Err(Error::depth_limit_exceeded(Position::START)
                .with_context("maximum XSLT instantiation depth exceeded"));
        }
        Ok(())
    }

    fn capture_writer(&self, settings: OutputSettings) -> ResultWriter<'r> {
        ResultWriter::with_work_limit(settings, self.work_meter, self.default_remaining.clone())
    }

    /// The source arena (workspace) navigated by the engine.
    #[inline]
    pub(super) fn source(&self) -> &Workspace<'_> {
        &self.workspace
    }

    /// Materialize a node-set view over a result-tree fragment in the workspace.
    fn workspace_call(&self, name: &str, args: &[Value]) -> Result<Option<Value>> {
        let local = name.rsplit(':').next();
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "For name exactly equal to 'node-set', name.rsplit(':').next() is Some('node-set'), so the second disjunct already holds whenever the removed first disjunct holds. Removing only name == 'node-set' therefore preserves this guard for every UTF-8 name; arguments and all charges are unchanged.")]
        name == "node-set" || matches!(local, Some("node-set")) {
            return Ok(match args.first() {
                Some(Value::Rtf(_, Some(root))) => {
                    self.materialization.charge(mem::size_of::<NodeHandle>())?;
                    Some(Value::Nodes(vec![*root]))
                }
                Some(value @ Value::Nodes(_)) => Some(self.materialization.clone_value(value)?),
                _ => None,
            });
        }
        Ok(None)
    }

    /// Evaluate an already-compiled expression in the current context (used by `dyn:evaluate`).
    async fn evaluate_dynamic(
        &mut self,
        xp: &BoundXPath<Self>,
        context: NodeHandle,
    ) -> Result<Value> {
        self.ensure_global_bindings(xp, &Vars::new(), None).await?;
        let ctx = match &self.base_ctx {
            Some(ctx) => ctx.clone(),
            None => self.sheet.xpath_context_budgeted(
                None,
                &self.globals,
                &Vars::new(),
                &self.materialization,
            )?,
        }
        .with_position(self.ctx_position, self.ctx_size);
        xp.evaluate_resumable(self, context, &ctx).await
    }

    /// Resolve a key or decimal-format `QName` to canonical `{namespace}local` form.
    /// Prefixes bound to the same URI then name the same declaration.
    /// `owner` is the stylesheet element that contains the expression.
    /// When it is unavailable on the general `XPath` function path, the engine uses stylesheet-wide bindings.
    fn key_name_expanded(
        &self,
        raw: &str,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
    ) -> String {
        let Some((prefix, local)) = raw.split_once(':') else {
            return raw.to_string();
        };
        let ns = owner
            .and_then(|n| n.namespace_for_prefix(prefix.into()))
            .or_else(|| {
                self.sheet
                    .namespaces
                    .iter()
                    .find(|(p, _)| p == prefix)
                    .map(|(_, u)| u.as_str())
            });
        match ns {
            Some(u) => {
                let mut s = String::with_capacity(u.len() + local.len() + 2);
                s.push('{');
                s.push_str(u);
                s.push('}');
                s.push_str(local);
                s
            }
            None => raw.to_string(),
        }
    }

    fn resolved_key_name(&self, raw: &str, owner: Option<NodeHandle>) -> Result<Arc<str>> {
        self.materialization.charge_work(raw.len())?;
        if let Some(name) = self
            .resolved_key_names
            .borrow()
            .get(&owner)
            .and_then(|names| names.get(raw))
        {
            return Ok(Arc::clone(name));
        }
        let name = self.key_name_expanded(
            raw,
            owner.map(|owner| crate::dom::NodeRef::new(self.sheet.doc.as_ref(), owner)),
        );
        self.materialization
            .charge(name.len() + 2 * mem::size_of::<usize>())?;
        Ok(Arc::from(name))
    }

    fn remember_key_name(
        &self,
        raw: &str,
        owner: Option<NodeHandle>,
        name: &Arc<str>,
    ) -> Result<()> {
        let mut cache = self.resolved_key_names.borrow_mut();
        if cache
            .get(&owner)
            .is_some_and(|names| names.contains_key(raw))
        {
            return Ok(());
        }
        if !cache.contains_key(&owner) {
            self.materialization
                .charge_map_entry::<Option<NodeHandle>, BTreeMap<String, Arc<str>>>()?;
        }
        self.materialization
            .charge_map_entry::<String, Arc<str>>()?;
        let raw = self.materialization.copy_string(raw)?;
        cache
            .entry(owner)
            .or_default()
            .insert(raw, Arc::clone(name));
        Ok(())
    }

    fn has_key_index(&self, name: &str, doc_root: NodeHandle) -> bool {
        #[cfg(all(test, feature = "std"))]
        super::helpers::campaign_probe::record("key-index-lookup", name.len());
        self.key_indexes
            .borrow()
            .get(&doc_root)
            .is_some_and(|indexes| indexes.contains_key(name))
    }

    /// The engine builds an index only when a `key()` call needs it.
    /// Repeated calls do not rebuild an existing index, even if it is empty.
    /// Each document has a separate cached index.
    async fn ensure_key_index(&mut self, name: &str, doc_root: NodeHandle) -> Result<()> {
        if self.has_key_index(name, doc_root) {
            return Ok(());
        }
        let _depth = self.materialization.enter_evaluation()?;
        self.charge_work(1)?;
        if !self.key_indexes.borrow().contains_key(&doc_root) {
            self.materialization
                .charge_map_entry::<NodeHandle, NamedKeyIndexes>()?;
        }
        self.materialization
            .charge_map_entry::<String, KeyValues>()?;
        self.materialization.charge(name.len())?;
        // §12.2 scopes each key index to the context node's document.
        let mut index: BTreeMap<String, Vec<NodeHandle>> = BTreeMap::new();
        for key in self.sheet.keys.iter().filter(|k| k.name == name) {
            let owner = Some(key.node);
            let root = Some(doc_root);
            let nodes = self
                .eval_pattern_rooted(&key.match_pattern, owner, root)
                .await?;
            self.materialization
                .charge_repeated(mem::size_of::<NodeHandle>(), nodes.capacity())?;
            for node in nodes {
                self.charge_work(1)?;
                let value = self
                    .eval_static_value(
                        node,
                        &key.use_expr,
                        key.use_slot,
                        &Vars::new(),
                        Some(key.node),
                    )
                    .await?;
                self.materialization.charge_clone(&value)?;
                let count = match &value {
                    Value::Nodes(nodes) => nodes.len(),
                    _ => 1,
                };
                self.charge_work(u64::try_from(count).unwrap_or(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "count is a real usize sequence length (or one), which always fits u64 on supported pointer widths. This conversion fallback is unreachable.")]
                    u64::MAX,
                ))?;
                for key_value in value_strings(&value, self.source(), &self.materialization)? {
                    if !index.contains_key(&key_value) {
                        self.materialization
                            .charge_map_entry::<String, Vec<NodeHandle>>()?;
                        self.materialization
                            .charge(key_value.capacity() - key_value.len())?;
                    }
                    let bucket = index.entry(key_value).or_default();
                    if bucket.len() == bucket.capacity() {
                        let additional = bucket.capacity().max(4);
                        self.materialization
                            .charge_repeated(mem::size_of::<NodeHandle>(), additional)?;
                        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "For nonzero-sized NodeHandle, Vec::push grows an empty bucket to four elements and doubles each full capacity thereafter, exactly the additional=capacity.max(4) reserve used here. The conservative charge and every key/node remain unchanged.")]
                        bucket.reserve_exact(additional);
                    }
                    bucket.push(node);
                }
            }
        }
        for nodes in index.values_mut() {
            self.charge_work(u64::try_from(nodes.len()).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "A real usize vector length always fits u64 on supported pointer widths, so this conversion fallback is unreachable.")]
                u64::MAX,
            ))?;
            self.materialization
                .charge_repeated(mem::size_of::<NodeHandle>(), nodes.len())?;
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Every handle in nodes was just yielded by eval_pattern_rooted on the same immutable source; storage_validate_handles is a read-only invariant assertion with no side effects or budget charges.")]
            self.source()
                .storage_validate_handles(nodes)
                .expect("valid retained node identity");
            self.source().storage_sort_dedup(nodes);
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Ordering/deduplication has already produced the final nodes. Keeping its spare capacity changes no key lookup, node order or explicit charge; the original bucket-capacity charge plus normalization allowance already covers the retained vector, and no new allocation is introduced.")]
            nodes.shrink_to_fit();
        }
        self.key_indexes
            .borrow_mut()
            .entry(doc_root)
            .or_default()
            .insert(name.to_string(), index);
        Ok(())
    }

    #[cfg(test)]
    fn lookup_key_nodes(
        &self,
        doc_root: NodeHandle,
        key_name: &str,
        values: &[String],
    ) -> Vec<NodeHandle> {
        let indexes = self.key_indexes.borrow();
        let Some(index) = indexes
            .get(&doc_root)
            .and_then(|indexes| indexes.get(key_name))
        else {
            return Vec::new();
        };
        let mut nodes = Vec::new();
        for value in values {
            if let Some(found) = index.get(value) {
                nodes.extend(found.iter().copied());
            }
        }
        self.source().cursor_in_document_order(nodes)
    }

    fn lookup_key_value(
        &self,
        doc_root: NodeHandle,
        key_name: &str,
        value: &Value,
    ) -> Result<Vec<NodeHandle>> {
        let indexes = self.key_indexes.borrow();
        let index = indexes
            .get(&doc_root)
            .and_then(|indexes| indexes.get(key_name));
        let mut nodes = Vec::new();
        let mut buckets = 0_usize;
        let mut append = |text: &str| -> Result<()> {
            self.materialization.charge_work(text.len())?;
            if let Some(found) = index.and_then(|index| index.get(text)) {
                self.charge_work(u64::try_from(found.len()).unwrap_or(
                    // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "A real usize bucket length always fits u64 on supported pointer widths, so this conversion fallback is unreachable.")]
                    u64::MAX,
                ))?;
                self.materialization.charge_work(found.len())?;
                self.materialization
                    .charge_repeated(mem::size_of::<NodeHandle>(), found.len())?;
                buckets += 1;
                nodes.extend_from_slice(found);
            }
            Ok(())
        };
        match value {
            Value::Nodes(values) if values.len() > 1 => {
                let mut seen: BTreeSet<String> = BTreeSet::new();
                for &node in values {
                    self.charge_work(1)?;
                    self.materialization.charge_work(1)?;
                    let text = self
                        .materialization
                        .node_cow(crate::dom::NodeRef::new(self.source(), node))?;
                    if seen.contains(text.as_ref()) {
                        self.materialization.charge_work(text.len())?;
                        continue;
                    }
                    self.materialization.charge_map_entry::<String, ()>()?;
                    seen.insert(self.materialization.copy_string(&text)?);
                    append(&text)?;
                }
            }
            Value::Nodes(values) => {
                for &node in values {
                    self.charge_work(1)?;
                    self.materialization.charge_work(1)?;
                    let text = self
                        .materialization
                        .node_cow(crate::dom::NodeRef::new(self.source(), node))?;
                    append(&text)?;
                }
            }
            other => {
                self.charge_work(1)?;
                self.materialization.charge_work(1)?;
                let text = self.materialization.string_cow(other, self.source())?;
                append(&text)?;
            }
        }
        // ensure_key_index stores each bucket in document order without duplicates.
        if buckets <= 1 {
            return Ok(nodes);
        }
        #[cfg(all(test, feature = "std"))]
        super::helpers::campaign_probe::record("key-result-order", nodes.len());
        Ok(self.source().cursor_in_document_order(nodes))
    }

    async fn eval_value_basic(
        &mut self,
        node: NodeHandle,
        expr: &str,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<Value> {
        let xp = self.compiled(expr)?;
        self.eval_compiled_basic(node, &xp, vars, owner).await
    }

    fn emit_text(&mut self, text: &str, disable_escaping: bool) {
        if disable_escaping {
            self.out.text_raw(text);
        } else {
            self.out.text(text);
        }
    }

    async fn eval_compiled_basic(
        &mut self,
        node: NodeHandle,
        xp: &BoundXPath<Self>,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<Value> {
        self.ensure_global_bindings(xp, vars, owner).await?;
        let saved_current = self.current_node.replace(node);
        let saved_owner = self.current_owner.replace(owner);
        let cached = self.eval_ctx(xp, owner, vars)?.0;
        let ctx = if let Some(cached) = &cached {
            Cow::Borrowed(cached.as_ref())
        } else {
            Cow::Owned(self.fresh_eval_ctx(xp, owner, vars)?)
        };
        let focus = (self.ctx_position, self.ctx_size);
        let result = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The only production callers of the resumable-at BoundXPath entry points are Transform::eval_compiled_basic/bool. For contains_call=true, the direct branch focuses the context once and the _at branch focuses it inside BoundXPath before the same resumable evaluator; for contains_call=false, both reach the same primitive evaluator with exactly the explicit (position,size). All Transform focuses are valid. XSLT owner/global contexts are built without XSD default_element_namespace or value_type fields; namespace maps, inherited values, annotations and resolved caches are Arc-backed. The possible extra Context clone therefore copies only fixed-size fields/Arc handles and may promote one fixed-size budget-counter header; it neither duplicates variable-size bindings nor changes counters. Existing resolved caches remain shared. Host calls, current-node state, results, errors and metered work are identical; no input-size-dependent clone/allocation is introduced.")]

        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The only production callers of the resumable-at BoundXPath entry points are Transform::eval_compiled_basic/bool. For contains_call=true, the direct branch focuses the context once and the _at branch focuses it inside BoundXPath before the same resumable evaluator; for contains_call=false, both reach the same primitive evaluator with exactly the explicit (position,size). All Transform focuses are valid. XSLT owner/global contexts are built without XSD default_element_namespace or value_type fields; namespace maps, inherited values, annotations and resolved caches are Arc-backed. The possible extra Context clone therefore copies only fixed-size fields/Arc handles and may promote one fixed-size budget-counter header; it neither duplicates variable-size bindings nor changes counters. Existing resolved caches remain shared. Host calls, current-node state, results, errors and metered work are identical; no input-size-dependent clone/allocation is introduced.")]

        // #[gamma::skip(cond.negate, tag = "equivalent", reason = "The only production callers of the resumable-at BoundXPath entry points are Transform::eval_compiled_basic/bool. For contains_call=true, the direct branch focuses the context once and the _at branch focuses it inside BoundXPath before the same resumable evaluator; for contains_call=false, both reach the same primitive evaluator with exactly the explicit (position,size). All Transform focuses are valid. XSLT owner/global contexts are built without XSD default_element_namespace or value_type fields; namespace maps, inherited values, annotations and resolved caches are Arc-backed. The possible extra Context clone therefore copies only fixed-size fields/Arc handles and may promote one fixed-size budget-counter header; it neither duplicates variable-size bindings nor changes counters. Existing resolved caches remain shared. Host calls, current-node state, results, errors and metered work are identical; no input-size-dependent clone/allocation is introduced.")]
        xp.requires_focused_context() {
            let ctx = ctx.into_owned().with_position(focus.0, focus.1);
            xp.evaluate_resumable(self, node, &ctx).await
        } else {
            xp.evaluate_resumable_at(self, node, &ctx, focus).await
        };
        self.current_node.set(saved_current);
        self.current_owner.set(saved_owner);
        result
    }

    /// Build the context for `xp` when no shared owner context exists.
    /// Local bindings share their values and omit names that the expression cannot read.
    fn fresh_eval_ctx(
        &self,
        xp: &BoundXPath<Self>,
        owner: Option<NodeHandle>,
        locals: &Vars,
    ) -> Result<Context> {
        let owner = owner.map(|owner| crate::dom::NodeRef::new(self.sheet.doc.as_ref(), owner));
        if let Some(ctx) = &self.global_binding_ctx {
            let (ns, ctx) = self.sheet.global_binding_context(owner, ctx.clone());
            if !xp.may_read_variables() {
                return Ok(ctx);
            }
            return Stylesheet::bind_locals(
                ctx,
                &ns.pairs,
                locals,
                &self.materialization,
                xp.variable_use(),
            );
        }
        if xp.may_read_variables() {
            let (ns, ctx) =
                self.sheet
                    .xpath_context_parts(owner, &self.globals, &self.materialization)?;
            Stylesheet::bind_locals(
                ctx,
                &ns.pairs,
                locals,
                &self.materialization,
                xp.variable_use(),
            )
        } else {
            self.sheet
                .xpath_context_unbound(owner, &self.globals, locals, &self.materialization)
        }
    }

    /// Evaluate an `xsl:if`/`xsl:when` test without restarting effectful predicates.
    #[cfg(test)]
    async fn eval_bool(
        &mut self,
        node: NodeHandle,
        expr: &str,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<bool> {
        let xp = self.compiled(expr)?;
        self.eval_compiled_bool(node, &xp, vars, owner).await
    }

    async fn eval_compiled_bool(
        &mut self,
        node: NodeHandle,
        xp: &BoundXPath<Self>,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<bool> {
        self.ensure_global_bindings(xp, vars, owner).await?;
        let saved_current = self.current_node.replace(node);
        let saved_owner = self.current_owner.replace(owner);
        let cached = self.eval_ctx(xp, owner, vars)?.0;
        let ctx = if let Some(cached) = &cached {
            Cow::Borrowed(cached.as_ref())
        } else {
            Cow::Owned(self.fresh_eval_ctx(xp, owner, vars)?)
        };
        let focus = (self.ctx_position, self.ctx_size);
        let result = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The only production callers of the resumable-at BoundXPath entry points are Transform::eval_compiled_basic/bool. For contains_call=true, the direct branch focuses the context once and the _at branch focuses it inside BoundXPath before the same resumable evaluator; for contains_call=false, both reach the same primitive evaluator with exactly the explicit (position,size). All Transform focuses are valid. XSLT owner/global contexts are built without XSD default_element_namespace or value_type fields; namespace maps, inherited values, annotations and resolved caches are Arc-backed. The possible extra Context clone therefore copies only fixed-size fields/Arc handles and may promote one fixed-size budget-counter header; it neither duplicates variable-size bindings nor changes counters. Existing resolved caches remain shared. Host calls, current-node state, results, errors and metered work are identical; no input-size-dependent clone/allocation is introduced.")]

        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The only production callers of the resumable-at BoundXPath entry points are Transform::eval_compiled_basic/bool. For contains_call=true, the direct branch focuses the context once and the _at branch focuses it inside BoundXPath before the same resumable evaluator; for contains_call=false, both reach the same primitive evaluator with exactly the explicit (position,size). All Transform focuses are valid. XSLT owner/global contexts are built without XSD default_element_namespace or value_type fields; namespace maps, inherited values, annotations and resolved caches are Arc-backed. The possible extra Context clone therefore copies only fixed-size fields/Arc handles and may promote one fixed-size budget-counter header; it neither duplicates variable-size bindings nor changes counters. Existing resolved caches remain shared. Host calls, current-node state, results, errors and metered work are identical; no input-size-dependent clone/allocation is introduced.")]

        // #[gamma::skip(cond.negate, tag = "equivalent", reason = "The only production callers of the resumable-at BoundXPath entry points are Transform::eval_compiled_basic/bool. For contains_call=true, the direct branch focuses the context once and the _at branch focuses it inside BoundXPath before the same resumable evaluator; for contains_call=false, both reach the same primitive evaluator with exactly the explicit (position,size). All Transform focuses are valid. XSLT owner/global contexts are built without XSD default_element_namespace or value_type fields; namespace maps, inherited values, annotations and resolved caches are Arc-backed. The possible extra Context clone therefore copies only fixed-size fields/Arc handles and may promote one fixed-size budget-counter header; it neither duplicates variable-size bindings nor changes counters. Existing resolved caches remain shared. Host calls, current-node state, results, errors and metered work are identical; no input-size-dependent clone/allocation is introduced.")]
        xp.requires_focused_context() {
            let ctx = ctx.into_owned().with_position(focus.0, focus.1);
            xp.evaluate_boolean_resumable(self, node, &ctx).await
        } else {
            xp.evaluate_boolean_resumable_at(self, node, &ctx, focus)
                .await
        };
        self.current_node.set(saved_current);
        self.current_owner.set(saved_owner);
        result
    }

    async fn eval_operand_value(
        &mut self,
        node: NodeHandle,
        operand: &Operand,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<Value> {
        self.eval_static_value(node, &operand.source, operand.slot, vars, owner)
            .await
    }

    async fn eval_static_value(
        &mut self,
        node: NodeHandle,
        source: &str,
        slot: Option<usize>,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<Value> {
        if let Some(slot) = slot {
            let xp = self.compiled_slot(slot, source)?;
            self.eval_compiled_basic(node, &xp, vars, owner).await
        } else {
            self.eval_value_basic(node, source, vars, owner).await
        }
    }

    async fn eval_operand_bool(
        &mut self,
        node: NodeHandle,
        operand: &Operand,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<bool> {
        let slot = operand
            .slot
            .expect("preparation assigns a slot to every xsl:if and xsl:when test");
        let xp = self.compiled_slot(slot, &operand.source)?;
        self.eval_compiled_bool(node, &xp, vars, owner).await
    }

    fn compiled_slot(&self, slot: usize, source: &str) -> Result<Arc<BoundXPath<Self>>> {
        if let Some(bound) = self.bound_slots.borrow().get(slot).and_then(Option::as_ref) {
            return Ok(Arc::clone(bound));
        }
        let bound = if self.host_functions.is_none() {
            self.sheet.prepared.bindings[slot]
                .as_ref()
                .map_err(Clone::clone)
                .map(|binding| binding.bind(&self.function_registry))?
        } else {
            let prepared = self
                .sheet
                .prepared
                .expressions
                .get(source)
                .expect("an operand slot names a compiled expression")
                .as_ref()
                .map_err(Clone::clone)?;
            self.sheet.prepared.host_bindings.bind(
                slot,
                self.sheet.prepared.bindings.len(),
                prepared,
                &self.function_registry,
            )?
        };
        let mut slots = self.bound_slots.borrow_mut();
        if slots.is_empty() {
            let count = self.sheet.prepared.bindings.len();
            self.materialization
                .charge_repeated(mem::size_of::<Option<Arc<BoundXPath<Self>>>>(), count)?;
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The following resize_with grows the initially empty vector to exactly the same count and initializes every slot to None. At count>=4 its first geometric allocation is the same count; at the mandatory three-default minimum it adds only one unused fixed-size spare cell. Charges and all slot indices are unchanged.")]
            slots.reserve_exact(count);
            slots.resize_with(count, || None);
        }
        self.materialization
            .charge(mem::size_of::<BoundXPath<Self>>() + 2 * mem::size_of::<usize>())?;
        let bound = Arc::new(bound);
        slots[slot] = Some(Arc::clone(&bound));
        Ok(bound)
    }

    async fn eval_operand_string(
        &mut self,
        node: NodeHandle,
        operand: &Operand,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<String> {
        let value = self.eval_operand_value(node, operand, vars, owner).await?;
        self.materialization.consume_string(value, self.source())
    }

    /// Bind prepared syntax once per execution. Only dynamic expressions need compilation here.
    pub(super) fn compiled(&self, expr: &str) -> Result<Arc<BoundXPath<Self>>> {
        if let Some(xp) = self.xpath_cache.borrow().get(expr) {
            return Ok(Arc::clone(xp));
        }
        let prelinked = self.host_functions.is_none();
        let linked = prelinked
            .then(|| {
                self.sheet
                    .prepared
                    .expression_slots
                    .get(expr)
                    .map(|slot| &self.sheet.prepared.bindings[*slot])
            })
            .flatten();
        let xp = Arc::new(if let Some(linked) = linked {
            linked
                .as_ref()
                .map_err(Clone::clone)?
                .bind(&self.function_registry)
        } else if let Some(prepared) = self.sheet.prepared.expressions.get(expr) {
            prepared
                .as_ref()
                .map_err(Clone::clone)?
                .bind(&self.function_registry)?
        } else {
            let compiled = XPath::compile(expr)?;
            compiled.charge_retained(&self.materialization)?;
            compiled.bind(&self.function_registry)?
        });
        self.materialization
            .charge_map_entry::<String, Arc<BoundXPath<Self>>>()?;
        self.materialization
            .charge(mem::size_of::<BoundXPath<Self>>() + 2 * mem::size_of::<usize>())?;
        let cache_key = self.materialization.copy_string(expr)?;
        self.xpath_cache
            .borrow_mut()
            .insert(cache_key, Arc::clone(&xp));
        Ok(xp)
    }

    /// Bind globals in dependency order, including dependencies reached during instantiation.
    pub(super) async fn bind_globals(&mut self) -> Result<()> {
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "With no global declarations the fallback binds zero names and resets the same None initialization state. It adds only fixed context/Arc headers, no input-scaled traversal, variable storage, charge, callback or visible value.")]
        if self.sheet.globals.is_empty() {
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The immutable stylesheet has no globals, so initialization cannot enter a binding phase; this field starts and remains None. The assignment only writes None over None.")]
            self.global_state = None;
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "With an immutable zero-global stylesheet no binding context can be installed. This field starts and remains None, and the assignment drops no live context.")]
            self.global_binding_ctx = None;
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "With an immutable zero-global stylesheet no binding depth can be installed. This field starts and remains None, and the assignment only writes None over None.")]
            self.global_binding_depth = None;
            return Ok(());
        }
        {
            let mut declarations = BTreeSet::new();
            for &decl in self.sheet.globals.iter() {
                let name = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), decl)
                    .stylesheet_attribute("name")
                    .unwrap_or_default();
                let precedence = internal_attribute(
                    crate::dom::NodeRef::new(self.sheet.doc.as_ref(), decl),
                    PREC_ATTR,
                )
                .unwrap_or(
                    // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "finish_level sets precedence metadata before adding every genuine global to declarations. Preparation finishes all root/import levels first, so this missing-precedence fallback is unreachable.")]
                    "0",
                );
                if !declarations.insert((name, precedence)) {
                    return Err(Error::well_formedness(Position::START)
                        .with_context("duplicate variable/param binding in the same scope"));
                }
            }
        }
        self.global_binding_ctx = Some(self.sheet.xpath_context_budgeted(
            None,
            &self.globals,
            &Vars::new(),
            &self.materialization,
        )?);
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "A newly constructed transform has no global-binding depth counter; initialization is entered once. Deleting this reset therefore retains the same None before the first binding.")]
        self.global_binding_depth = None;
        self.global_state = Some(BTreeMap::new());
        let sheet = self.sheet;
        for &decl in sheet.globals.iter() {
            self.charge_work(1)?;
            let decl_node = crate::dom::NodeRef::new(sheet.doc.as_ref(), decl);
            let raw = decl_node.stylesheet_attribute("name").unwrap_or_default();
            let expanded = expand_ref_name(decl_node, raw);
            Box::pin(self.bind_global_named(&expanded)).await?;
        }
        self.global_state = None;
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "global_state has just become None, so ensure_global_bindings returns before reading initialization context. Other post-initialization evaluation uses base_ctx. Retaining this already-budgeted, immutable context until transform drop exposes no callback/value/error and creates no allocation.")]
        self.global_binding_ctx = None;
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "All GlobalBindingDepthGuard values have completed and restored the shared counter to zero. With global_state None, future evaluation never enters initialization; retaining this fixed zero-valued Arc until transform drop changes no depth check, charge or callback.")]
        self.global_binding_depth = None;
        Ok(())
    }

    async fn ensure_global_bindings(
        &mut self,
        xp: &BoundXPath<Self>,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<()> {
        if self.global_state.is_none() {
            return Ok(());
        }
        let owner = owner.map_or_else(
            || self.sheet.doc.root(),
            |owner| NodeRef::new(self.sheet.doc.as_ref(), owner),
        );
        for name in xp.variable_references() {
            let expanded = expand_ref_name(owner, &name);
            self.materialization.charge(name.len())?;
            if vars.fold_oldest(false, |found, local, _| found || local == expanded) {
                continue;
            }
            let dependency = self
                .sheet
                .global_index
                .get_key_value(expanded.as_str())
                .map(|(key, _)| Arc::clone(key));
            if let Some(dependency) = dependency {
                Box::pin(self.bind_global_named(&dependency)).await?;
            }
        }
        Ok(())
    }

    async fn bind_global_named(&mut self, name: &str) -> Result<()> {
        self.charge_work(1)?;
        if self.global_state.as_ref().and_then(|state| state.get(name)) == Some(&2)
            || (
                // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "During initialization, a stored global has state 2 and already returned; after initialization every declared global is stored, so both operands agree for each reachable declared-name call.")]
                self.global_state.is_none() && self.globals.contains_key(name)
            )
        {
            return Ok(());
        }
        let _depth = global_binding_depth_guard::GlobalBindingDepthGuard::enter(
            self.global_binding_depth
                .get_or_insert_with(|| Arc::new(UsizeCell::new(0))),
            name,
        )?;
        if self.global_state.as_ref().and_then(|state| state.get(name)) == Some(&1) {
            return Err(Error::well_formedness(Position::START)
                .with_context(format!("circular global variable reference: {name}")));
        }
        let sheet = self.sheet;
        let Some((key, &decl)) = sheet.global_index.get_key_value(name) else {
            return Ok(());
        };
        self.global_state
            .as_mut()
            .expect("global initialization is active")
            .insert(Arc::clone(key), 1);
        for dep in self.sheet.prepared.global_dependencies[&decl]
            .iter()
            .filter(|dependency| dependency.as_str() != name)
        {
            Box::pin(self.bind_global_named(dep)).await?;
        }
        let decl_node = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), decl);
        let supplied = if decl_node.local_name() == Some("param") {
            self.host_params.get(name).or_else(|| {
                decl_node
                    .stylesheet_attribute("name")
                    .and_then(|raw| self.host_params.get(raw))
            })
        } else {
            None
        };
        let value = if let Some(supplied) = supplied {
            self.materialization.charge(supplied.len())?;
            VarBinding::value(Value::Str(supplied.clone()))
        } else {
            let saved_position = self.ctx_position;
            let saved_size = self.ctx_size;
            self.ctx_position = 1;
            self.ctx_size = 1;
            let literal = if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "For every nonliteral prepared expression literal_value returns None without charging, then the same variable_value fallback runs; the set only avoids this unmetered probe.")]
            self.sheet.prepared.literal_globals.contains(&decl) {
                self.sheet
                    .prepared
                    .variable_selects
                    .get(&decl)
                    .and_then(|select| self.sheet.prepared.expressions.get(select.source.as_ref()))
                    .and_then(|prepared| prepared.as_ref().ok())
                    .map(|prepared| prepared.literal_value(&self.materialization))
                    .transpose()
                    .map(Option::flatten)
            } else {
                Ok(None)
            };
            let value = match literal {
                Ok(Some(value)) => Ok(VarBinding::value(value)),
                Ok(None) => {
                    self.variable_value(decl, self.source().root_handle(), &Vars::new())
                        .await
                }
                Err(error) => Err(error),
            };
            self.ctx_position = saved_position;
            self.ctx_size = saved_size;
            value?
        };
        let value = value.into_shared(&self.materialization)?;
        self.global_binding_ctx = self
            .global_binding_ctx
            .take()
            .map(|ctx| ctx.with_shared_variable(name, Arc::clone(&value)));
        self.globals
            .insert_binding(Arc::clone(key), VarBinding::Shared(value));
        // Every cached context carries a copy of the globals, so any change to them invalidates
        // the cache. In practice this runs while `base_ctx` is still `None` and nothing has been
        // cached yet, but the cache must not depend on that ordering to stay correct.
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "A global can be added only during initialization while base_ctx is None, so eval_ctx cannot populate owner_ctx. After initialization all globals are present and return earlier. This clear therefore always targets an empty cache.")]
        self.owner_ctx.borrow_mut().clear();
        self.global_state
            .as_mut()
            .expect("global initialization is active")
            .insert(Arc::clone(key), 2);
        Ok(())
    }

    pub(super) fn global_dependencies(
        sheet: &Stylesheet,
        decl: crate::xslt::stylesheet_document::SheetRef<'_>,
    ) -> Vec<String> {
        let mut deps = BTreeSet::new();
        let mut scopes = vec![BTreeSet::new()];
        let mut pending = vec![(decl, false)];
        while let Some((node, complete)) = pending.pop() {
            if
            // #[gamma::skip(cond.always_false, tag = "outofmem", reason = "Completed dependency nodes must leave the stack instead of scheduling themselves and their descendants again.")]
            complete {
                scopes.pop();
                if node != decl
                    && node.namespace_uri() == Some(XSL_NS)
                    && matches!(node.local_name(), Some("variable" | "param"))
                    && let Some(name) = node.stylesheet_attribute("name")
                {
                    #[cfg(all(test, feature = "std"))]
                    super::helpers::campaign_probe::record("global-scope-bind", name.len());
                    scopes
                        .last_mut()
                        .expect("parent lexical scope remains open")
                        .insert(expand_ref_name(node, name));
                }
                // #[gamma::skip(loop.delete_continue, tag = "timeout", reason = "A completed dependency node must not be rescheduled as an unvisited node.")]
                continue;
            }
            let mut refs = BTreeSet::new();
            for attr in node
                .as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
            {
                let value = attr
                    .stylesheet_text()
                    .expect("attribute nodes are stylesheet leaves");
                if super::stylesheet::is_avt_attribute(node, attr) {
                    let segments = sheet
                        .prepared
                        .avts
                        .get(value)
                        .map_or_else(|| parse_avt(value).into(), Arc::clone);
                    for segment in segments.iter() {
                        if let AvtSegment::Expr { source, .. } = segment {
                            collect_variable_refs(source, &mut refs);
                        }
                    }
                } else if (
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "This else-if runs only when is_avt_attribute was false. For every non-XSLT element, that helper returns true for an unqualified attribute. Thus attr.namespace_uri().is_none() in this branch already implies node.namespace_uri()==XSL_NS. Removing that implied node-namespace guard adds no admitted attribute or variable reference, only one constant-size namespace classification; no allocation, errors or charges change.")]
                    node.namespace_uri() == Some(XSL_NS) && attr.namespace_uri().is_none()
                ) && matches!(
                    attr.local_name(),
                    Some("select" | "test" | "value" | "count" | "from" | "match" | "use")
                ) {
                    collect_variable_refs(value, &mut refs);
                }
            }
            deps.extend(
                refs.into_iter()
                    .map(|name| expand_ref_name(node, &name))
                    .filter(|name| !scopes.iter().any(|scope| scope.contains(name))),
            );
            scopes.push(BTreeSet::new());
            // #[gamma::skip(literal.bool_flip, tag = "outofmem", reason = "The pending marker must distinguish entry from exit to terminate dependency traversal.")]
            pending.push((node, true));
            #[expect(
                clippy::needless_collect,
                reason = "the stylesheet navigator exposes a forward-only iterator; lexical traversal needs reverse push order"
            )]
            let children: Vec<_> = node.child_elements().collect();
            pending.extend(
                children
                    .into_iter()
                    .rev()
                    .map(|child| (child.as_node(), false)),
            );
        }
        deps.into_iter().collect()
    }

    async fn eval_value(
        &mut self,
        node: NodeHandle,
        expr: &str,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<Value> {
        self.eval_value_basic(node, expr, vars, owner).await
    }

    #[cfg(test)]
    async fn eval_value_at(
        &mut self,
        node: NodeHandle,
        expr: &str,
        vars: &Vars,
        owner: Option<NodeHandle>,
        position: usize,
        size: usize,
    ) -> Result<Value> {
        let saved = (self.ctx_position, self.ctx_size);
        self.ctx_position = position;
        self.ctx_size = size;
        let result = self.eval_value(node, expr, vars, owner).await;
        (self.ctx_position, self.ctx_size) = saved;
        result
    }

    async fn eval_string(
        &mut self,
        node: NodeHandle,
        expr: &str,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<String> {
        let expr = expr.trim_ascii();
        let value = self.eval_value(node, expr, vars, owner).await?;
        self.materialization.consume_string(value, self.source())
    }

    /// Resolve a URI against the stylesheet module owning the expression.
    fn resolve_document_uri(
        uri: &str,
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
    ) -> String {
        if uri.is_empty() {
            return owner.map_or_else(String::new, crate::dom::NodeRef::stylesheet_document_key);
        }
        resolve_href(
            Self::stylesheet_base(owner).as_deref().unwrap_or_default(),
            uri,
        )
    }

    #[cfg(test)]
    async fn fold_uri(&mut self, uri: &str) -> Result<Option<NodeHandle>> {
        self.fold_uri_with_base(uri.to_string(), None, uri.is_empty())
            .await
    }

    /// Resolve `uri` and deep-copy the referenced document into the workspace arena.
    /// Index the stylesheet's templates against the document so `apply-templates` on its nodes dispatches to user templates.
    /// Cache the document in `workspace_docs` and return its folded root.
    /// This method reuses cached roots. URIs that cannot be resolved return `None`.
    #[expect(
        clippy::too_many_lines,
        reason = "document loading validates limits and records the folded document atomically"
    )]
    async fn fold_uri_with_base(
        &mut self,
        uri: String,
        base_uri: Option<String>,
        intrinsic_stylesheet: bool,
    ) -> Result<Option<NodeHandle>> {
        let internal = if intrinsic_stylesheet {
            if uri.is_empty() {
                Some(self.self_document())
            } else {
                self.sheet.doc.module_by_key(&uri)
            }
        } else {
            None
        };
        let cache_key = (internal.is_some(), uri);
        if let Some(&root) = self.workspace_docs.get(&cache_key) {
            return Ok(Some(root));
        }
        if self.unavailable_docs.contains(&cache_key) {
            return Ok(None);
        }
        if self.secondary_usage.0 >= self.secondary_limits.0 {
            return Err(Error::depth_limit_exceeded(Position::START)
                .with_context("XSLT secondary document count limit exceeded"));
        }
        self.charge_work(1)?;
        self.secondary_usage.0 += 1;
        let uri = cache_key.1.as_str();
        let internal_bytes = internal.as_ref().map(|_| self.sheet.self_document_bytes);
        let document = if let Some(document) = internal {
            Some(document)
        } else {
            self.drain_output().await?;
            self.documents.borrow_mut().base_uri = base_uri;
            request_document(&self.documents, uri).await?
        };
        let Some(document) = document else {
            self.unavailable_docs.insert(cache_key);
            return Ok(None);
        };
        let mut bytes = internal_bytes.unwrap_or(0);
        // An overflowing entity sum fails the same byte limit as an oversized total.
        let mut entity_bytes = Some(0_usize);
        if internal_bytes.is_none() {
            for node in document.root().descendants_and_self() {
                self.charge_work(1)?;
                for entry in iter::once(node)
                    .chain(node.attribute_nodes())
                    .chain(node.namespace_nodes())
                {
                    bytes = bytes
                        .checked_add(1)
                        .filter(|bytes| {
                            *bytes
                                <= self
                                    .secondary_limits
                                    .1
                                    .saturating_sub(self.secondary_usage.1)
                        })
                        .ok_or_else(|| {
                            Error::depth_limit_exceeded(Position::START)
                                .with_context("XSLT secondary document byte limit exceeded")
                        })?;
                    let text = matches!(
                        entry.kind(),
                        NodeKind::Text
                            | NodeKind::CData
                            | NodeKind::Comment
                            | NodeKind::ProcessingInstruction
                            | NodeKind::Attribute
                    )
                    .then(|| entry.string_value());
                    let name_bytes = entry.qname().map_or(0, |name| {
                        name.local.len() + name.prefix.map_or(0, |prefix| prefix.len() + 1)
                    });
                    let namespace = entry.raw_namespace_binding();
                    let doctype = entry.doctype_info();
                    for length in
                        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Nonnegative checked byte additions commute; any over-budget prefix returns the same error before cumulative usage is committed, with no per-length callbacks.")]
                        [
                            text.as_deref().map_or(0, str::len),
                            name_bytes,
                            entry.namespace_uri().map_or(0, str::len),
                            entry.pi_target().map_or(0, str::len),
                            namespace
                                .and_then(|(prefix, _)| prefix)
                                .map_or(0, |prefix| document.interner().resolve(prefix).len()),
                            namespace.map_or(0, |(_, uri)| document.interner().resolve(uri).len()),
                            doctype.map_or(0, |(name, _, _)| name.len()),
                            doctype
                                .and_then(|(_, public, _)| public)
                                .map_or(0, str::len),
                            doctype
                                .and_then(|(_, _, system)| system)
                                .map_or(0, str::len),
                        ]
                    {
                        bytes = bytes
                            .checked_add(length)
                            .filter(|bytes| {
                                *bytes
                                    <= self
                                        .secondary_limits
                                        .1
                                        .saturating_sub(self.secondary_usage.1)
                            })
                            .ok_or_else(|| {
                                Error::depth_limit_exceeded(Position::START)
                                    .with_context("XSLT secondary document byte limit exceeded")
                            })?;
                    }
                }
            }
            document.for_each_unparsed_entity(&mut |name, uri| {
                entity_bytes = entity_bytes
                    .and_then(|sum| sum.checked_add(name.len()))
                    .and_then(|sum| sum.checked_add(uri.len()));
            });
        }
        let Some((bytes, total)) = entity_bytes
            .and_then(|entities| bytes.checked_add(entities))
            .and_then(|bytes| {
                self.secondary_usage
                    .1
                    .checked_add(bytes)
                    .filter(|total| *total <= self.secondary_limits.1)
                    .map(|total| (bytes, total))
            })
        else {
            return Err(Error::depth_limit_exceeded(Position::START)
                .with_context("XSLT secondary document byte limit exceeded"));
        };
        self.charge_work(u64::try_from(bytes).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "usize fits in u64 on supported 32-bit and 64-bit targets, so this failed-conversion fallback is unreachable.")]
            u64::MAX,
        ))?;
        self.secondary_usage.1 = total;
        let mut secondary = Document::from_document(document.as_ref())?;
        self.sheet.strip_source_whitespace(&mut secondary);
        let root = self.append_detached_document(&secondary)?;
        let location = if cache_key.0 {
            self.sheet.doc.module_location(uri).unwrap_or(uri)
        } else {
            uri
        }
        .to_string();
        self.remember_folded_document(document, root, location);
        self.workspace_docs.insert(cache_key, root);
        if self.base_ctx.is_some() {
            self.index_templates_for_root(root).await?;
        }
        Ok(Some(root))
    }

    async fn document_value(&mut self, args: &[Value]) -> Result<Value> {
        if !(1..=2).contains(&args.len()) {
            return Err(Error::well_formedness(Position::START)
                .with_context("document() takes one or two arguments"));
        }
        let second_base = match args.get(1) {
            Some(Value::Nodes(nodes)) => {
                let Some(node) = self
                    .source()
                    .cursor_in_document_order(nodes.iter().copied())
                    .first()
                    .copied()
                else {
                    return Ok(Value::Nodes(Vec::new()));
                };
                let node = crate::dom::NodeRef::new(self.source(), node);
                Some((self.document_base(node), node.root_of().handle()))
            }
            Some(_) => {
                return Err(Error::well_formedness(Position::START)
                    .with_context("document() second argument must be a node-set"));
            }
            None => None,
        };
        let targets = match &args[0] {
            Value::Nodes(nodes) => nodes
                .iter()
                .map(|&node| {
                    Ok((
                        self.materialization
                            .node_string(crate::dom::NodeRef::new(self.source(), node))?,
                        second_base.clone().or_else(|| {
                            let node = crate::dom::NodeRef::new(self.source(), node);
                            Some((self.document_base(node), node.root_of().handle()))
                        }),
                    ))
                })
                .collect::<Result<Vec<_>>>()?,
            value => vec![(
                self.materialization.string_value(value, self.source())?,
                second_base,
            )],
        };
        let mut roots = Vec::new();
        for (uri, base) in targets {
            let intrinsic_stylesheet = uri.is_empty() && base.is_none();
            if let Some((base, root)) = &base
                && uri.is_empty()
                && *base == self.document_base(crate::dom::NodeRef::new(self.source(), *root))
            {
                roots.push(*root);
                continue;
            }
            let base = base.map(|(base, _)| base);
            let owner = self
                .current_owner
                .get()
                .map(|owner| crate::dom::NodeRef::new(self.sheet.doc.as_ref(), owner));
            let resolved = match &base {
                Some(base)
                    if
                    // #[gamma::skip(match_guard.always_false, tag = "equivalent", reason = "For an empty URI resolve_href cannot take its special file-prefix branch and calls exactly resolve_location(Some(base), uri), identical to this guarded arm.")]
                    uri.is_empty() =>
                {
                    resolve_location(Some(base), &uri)
                }
                Some(base) => resolve_href(base, &uri),
                None => Self::resolve_document_uri(&uri, owner),
            };
            let base_uri = base.or_else(|| Self::stylesheet_base(owner));
            if let Some(root) = self
                .fold_uri_with_base(resolved, base_uri, intrinsic_stylesheet)
                .await?
            {
                roots.push(root);
            }
        }
        Ok(Value::Nodes(self.source().cursor_in_document_order(roots)))
    }

    fn document_base(
        &self,
        node: crate::dom::NodeRef<'_, impl crate::dom::Navigator + ?Sized>,
    ) -> String {
        let root = node.root_of().handle();
        if root == self.workspace.root_handle() {
            return node_base_uri(node, self.documents.borrow_mut().source_uri.as_deref())
                .unwrap_or_default();
        }
        let artifacts = self.external_artifacts.borrow();
        let source = artifacts
            .get(&root)
            .map(|artifacts| artifacts.location.as_str())
            .or_else(|| {
                self.workspace_docs
                    .iter()
                    .find_map(|((_, uri), &candidate)| (candidate == root).then_some(uri.as_str()))
            });
        node_base_uri(node, source).unwrap_or_default()
    }

    /// Index template matches for a folded secondary-document root or a fragment tree root.
    async fn index_templates_for_root(&mut self, root: NodeHandle) -> Result<()> {
        debug_assert!(
            self.global_state.is_none(),
            "templates are indexed only after global variables are bound"
        );
        self.charge_work(u64::try_from(self.sheet.templates.len()).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
            u64::MAX,
        ))?;
        for i in 0..self.sheet.templates.len() {
            if self.lazy_name_dispatch
                && self
                    .sheet
                    .prepared
                    .template_index
                    .lazy_names
                    .contains(&(i as u32))
            {
                continue;
            }
            #[cfg(all(test, feature = "std"))]
            super::helpers::campaign_probe::record("secondary-template-evaluation", i);
            let set = self.eval_template_pattern(i, Some(root)).await?;
            self.charge_work(u64::try_from(set.len()).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "A real usize vector length always fits u64 on supported pointer widths, so this conversion fallback is unreachable.")]
                u64::MAX,
            ))?;
            let idx = i as u32;
            for n in set {
                let entry = self.node_index.entry(self.workspace.node_ordinal(n));
                if let Err(position) = entry.binary_search(&idx) {
                    entry.insert(position, idx);
                }
            }
        }
        Ok(())
    }

    async fn eval_template_pattern(
        &mut self,
        template: usize,
        root: Option<NodeHandle>,
    ) -> Result<Vec<NodeHandle>> {
        #[cfg(all(test, feature = "std"))]
        super::helpers::campaign_probe::record("template-pattern-evaluation", template);
        let sheet = self.sheet;
        let template = &sheet.templates[template];
        if self.global_state.is_some()
            ||
            // #[gamma::skip(iter.any_to_all, tag = "equivalent", reason = "The sole production constructor in compile_template splits union patterns into separate templates and initializes each matcher with Box::from([compile_alt(child,alt)?]). Every reachable matcher therefore has exactly one alternative, on which any and all agree, including key and path alternatives.")]
            template.matcher.iter().any(|alt| {
                matches!(
                    alt,
                    crate::xslt::pattern_alt::PatternAlt::Path(_)
                        | crate::xslt::pattern_alt::PatternAlt::Key
                )
            })
        {
            self.eval_pattern_rooted(&template.pattern, Some(template.body), root)
                .await
        } else {
            sheet.eval_matcher_budgeted(
                root.map_or_else(
                    || {
                        crate::dom::NodeRef::from_position(
                            self.source(),
                            (self.source()).storage_root(),
                        )
                    },
                    |root| crate::dom::NodeRef::new(self.source(), root),
                ),
                &template.matcher,
                // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "This else branch is reached only without global state and without Path/Key alternatives. Its sole Root or ElementName alternative never reads eval_matcher_budgeted's owner argument; names and namespaces were resolved in compile_alt.")]
                Some(crate::dom::NodeRef::new(
                    self.sheet.doc.as_ref(),
                    template.body,
                )),
                &self.globals,
                // #[gamma::skip(option.is_some_to_is_none, tag = "equivalent", reason = "This else branch has only Root/ElementName alternatives. eval_matcher_budgeted reads rooted only inside the unreachable Path arm; start already selects the requested root independently.")]
                root.is_some(),
                &self.materialization,
                self.work_meter,
            )
        }
    }

    async fn eval_pattern_rooted(
        &mut self,
        pattern: &str,
        owner: Option<NodeHandle>,
        root: Option<NodeHandle>,
    ) -> Result<Vec<NodeHandle>> {
        let start = root.unwrap_or_else(|| self.source().root_handle());
        let mut out = Vec::new();
        let uncached;
        let alternatives = if let Some(alternatives) = self.sheet.prepared.patterns.get(pattern) {
            alternatives
        } else {
            uncached =
                crate::xslt::prepared_stylesheet::PreparedStylesheet::pattern_expressions(pattern);
            &uncached
        };
        for expression in alternatives {
            let Some(expr) = expression else {
                out.push(start);
                continue;
            };
            let linked;
            let cached;
            let xp = if let Some(slot) = expr.slot {
                linked = self.compiled_slot(slot, &expr.source)?;
                linked.as_ref()
            } else {
                cached = self.compiled(expr)?;
                cached.as_ref()
            };
            self.ensure_global_bindings(xp, &Vars::new(), owner).await?;
            let mut ctx = self.fresh_eval_ctx(xp, owner, &Vars::new())?;
            if let Some(root) = root {
                ctx = ctx.with_context_root(root);
            }
            let saved_current = self.current_node.replace(start);
            let saved_owner = self.current_owner.replace(owner);
            let result = xp.evaluate_resumable(self, start, &ctx).await;
            self.current_node.set(saved_current);
            self.current_owner.set(saved_owner);
            out.extend(crate::xslt::stylesheet::pattern_nodes(result?)?);
        }
        Ok(self.source().cursor_in_document_order(out))
    }

    /// The preparsed stylesheet document referenced by `document('')` (§12.1).
    fn self_document(&self) -> OwnedNavigator {
        Arc::clone(&self.sheet.self_document)
    }

    /// The expression owner's effective base, including its module URI and `xml:base`.
    fn stylesheet_base(
        owner: Option<crate::xslt::stylesheet_document::SheetRef<'_>>,
    ) -> Option<String> {
        owner.and_then(|owner| {
            let href = owner.stylesheet_module_href();
            node_base_uri(owner, (!href.is_empty()).then_some(href))
        })
    }

    /// The workspace nodes of a bare `$rtf` reference.
    /// This is a variable bound to a result-tree fragment, named alone with no surrounding expression.
    /// `xsl:copy-of` copies them
    /// directly rather than going through the string value.
    #[cfg(test)]
    fn rtf_nodes_of_bare_variable(&self, expr: &str, vars: &Vars) -> Option<Vec<NodeHandle>> {
        let var = expr.trim_ascii().strip_prefix('$')?;
        #[expect(
            clippy::search_is_some,
            reason = "explicit invalid-character search keeps this parser guard readable"
        )]
        if var
            .chars()
            .find(|&c| !(c == '_' || c == '-' || c == '.' || c == ':' || c.is_alphanumeric()))
            .is_some()
        {
            return None;
        }
        let binding = vars
            .get_binding(var)
            .or_else(|| self.globals.get_binding(var))?;
        let Value::Rtf(_, root) = binding.as_value() else {
            return None;
        };
        Some(root.map_or_else(Vec::new, |root| {
            self.workspace
                .node(root)
                .expect("retained source position")
                .children()
                .map(NodeRef::handle)
                .collect()
        }))
    }

    fn generate_id(node: NodeRef<'_, impl Navigator + ?Sized>) -> String {
        let mut buffer = itoa::Buffer::new();
        let ordinal = buffer.format(node.position());
        // #[gamma::skip(arith.add_to_sub, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        let mut id = String::with_capacity(
            // #[gamma::skip(arith.add_to_mul, literal.int_decrement, literal.int_increment, literal.int_to_zero, tag = "equivalent", reason = "String::with_capacity only pre-reserves storage for the id prefix and ordinal; both push_str calls emit the identical string regardless of initial capacity and no budget meter observes it.")]
            2 + ordinal.len(),
        );
        id.push_str("id");
        id.push_str(ordinal);
        id
    }

    fn format_number(&self, n: f64, picture: &str, name: Option<&str>) -> Result<Value> {
        let name = name
            .map(|raw| {
                if !is_valid_qname(raw) {
                    return Err(Error::well_formedness(Position::START)
                        .with_context("format-number() name is not a valid QName"));
                }
                let owner = self
                    .current_owner
                    .get()
                    .map(|owner| crate::dom::NodeRef::new(self.sheet.doc.as_ref(), owner));
                if let Some((prefix, _)) = raw.split_once(':')
                    && match owner {
                        Some(owner) => owner.namespace_for_prefix(Some(prefix)).is_none(),
                        None => !self.sheet.namespaces.iter().any(|(p, _)| p == prefix),
                    }
                {
                    return Err(Error::well_formedness(Position::START)
                        .with_context("format-number() name uses an undeclared namespace prefix"));
                }
                Ok(self.key_name_expanded(raw, owner))
            })
            .transpose()?;
        let name = name.as_deref();
        if let Some(prepared) = self.sheet.prepared.number_pictures.get(name, picture) {
            let (df, parsed) = prepared?;
            return Ok(Value::Str(format_decimal_budgeted(
                n,
                parsed,
                df,
                &self.materialization,
                self.work_meter,
            )?));
        }
        let resolved = name.and_then(|requested| {
            self.sheet
                .decimal_formats
                .iter()
                .find(|(name, _)| name.as_deref() == Some(requested))
        });
        if name.is_some() && resolved.is_none() {
            return Err(Error::well_formedness(Position::START)
                .with_context("format-number() references an undeclared decimal-format"));
        }
        let identity = resolved.and_then(|(name, _)| name.as_deref());
        let df = resolved
            .map(|(_, format)| format)
            .or_else(|| self.sheet.decimal_formats.get(&None))
            .cloned()
            .unwrap_or_default();
        if let Some(parsed) = self.number_picture_cache.borrow().get(identity, picture) {
            return Ok(Value::Str(format_decimal_budgeted(
                n,
                &parsed,
                &df,
                &self.materialization,
                self.work_meter,
            )?));
        }
        let admit = self
            .number_picture_cache
            .borrow_mut()
            .record_miss(identity, picture);
        let parsed =
            parse_number_picture_budgeted(picture, &df, &self.materialization, self.work_meter)?;
        if admit {
            self.number_picture_cache.borrow().charge_insertion(
                identity,
                picture,
                &parsed,
                &self.materialization,
            )?;
            let parsed = self
                .number_picture_cache
                .borrow_mut()
                .insert(identity, picture, parsed);
            Ok(Value::Str(format_decimal_budgeted(
                n,
                &parsed,
                &df,
                &self.materialization,
                self.work_meter,
            )?))
        } else {
            Ok(Value::Str(format_decimal_budgeted(
                n,
                &parsed,
                &df,
                &self.materialization,
                self.work_meter,
            )?))
        }
    }

    /// Make the template candidates of `node` available to [`Self::find_template_at`].
    ///
    /// While global variables bind, the node index is not built yet, so this matches every
    /// template against `node`. Afterward, a node in a fragment tree that no dispatch has reached
    /// yet has its whole tree indexed.
    async fn prepare_dispatch(
        &mut self,
        node: NodeHandle,
        mode: Option<&str>,
        max_import_precedence: Option<i32>,
    ) -> Result<()> {
        if self.global_state.is_none() {
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "For an empty fragment set, root_of resolves a retained node and removing its root returns false without charges or indexing; the rest of dispatch is unchanged.")]
            if !self.unindexed_fragments.is_empty() {
                let root = NodeRef::new(self.source(), node).root_of().handle();
                if self.unindexed_fragments.remove(&root) {
                    self.index_templates_for_root(root).await?;
                }
            }
            return Ok(());
        }
        let root = NodeRef::new(self.source(), node).root_of().handle();
        let min_import_precedence = self.min_import_precedence(max_import_precedence);
        // The loop examines every template, including those it skips for their mode or precedence.
        self.charge_work(u64::try_from(self.sheet.templates.len()).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
            u64::MAX,
        ))?;
        let mut candidates = Vec::new();
        for i in 0..self.sheet.templates.len() {
            let template = &self.sheet.templates[i];
            if template.mode.as_deref() != mode
                || max_import_precedence.is_some_and(|max| template.import_precedence >= max)
                || min_import_precedence.is_some_and(|min| template.import_precedence < min)
            {
                continue;
            }
            if self
                .eval_template_pattern(i, Some(root))
                .await?
                .contains(&node)
            {
                candidates.push(i as u32);
            }
        }
        let ordinal = self.source().node_ordinal(node);
        *self.node_index.entry(ordinal) = candidates;
        Ok(())
    }

    #[cfg(test)]
    fn find_template(
        &self,
        node: NodeHandle,
        mode: Option<&str>,
        max_import_precedence: Option<i32>,
    ) -> Option<(NodeHandle, i32)> {
        self.find_template_at(
            self.source().node_ordinal(node),
            mode,
            max_import_precedence,
        )
        .expect("test transforms have no work limit")
    }

    /// The `import_low` of the templates at import precedence `max`, when `max` is set.
    fn min_import_precedence(&self, max: Option<i32>) -> Option<i32> {
        max.and_then(|max| self.sheet.prepared.import_lows.get(&max).copied())
    }

    pub(super) fn prepare_native_template_names(&mut self) {
        self.native_template_names = NativeTemplateNames::new(self.sheet, self.source());
    }

    /// The best template for the node at `position`, charging one work unit per indexed candidate.
    fn find_template_at(
        &self,
        position: usize,
        mode: Option<&str>,
        max_import_precedence: Option<i32>,
    ) -> Result<Option<(NodeHandle, i32)>> {
        // Two-level dispatch: level 1 narrows to the templates that actually match this node;
        // level 2 picks the best of those by (import precedence, priority, document order).
        let indexed = self.node_index.get(position);
        self.charge_work(u64::try_from(indexed.map_or(0, Vec::len)).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
            u64::MAX,
        ))?;
        let candidates = indexed.into_iter().flatten().copied();
        let lazy_node = if self.lazy_name_dispatch && self.global_state.is_none() {
            #[cfg(all(test, feature = "std"))]
            super::helpers::campaign_probe::record("lazy-template-name-lookup", position);
            let node = NodeRef::from_position(self.source(), position);
            (node.kind() == NodeKind::Element).then_some(node)
        } else {
            None
        };
        let native_name = lazy_node.and_then(|node| {
            self.native_template_names
                .resolve(self.source(), node.position())
        });
        let lazy_name = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Computing lazy_name eagerly is a pure read-only borrowed lookup with no allocation or budget charge, and lazy_name is only read on the else branch when native_name is None.")]
        native_name.is_none() {
            lazy_node.and_then(|node| node.local_name().map(|local| (node.namespace_uri(), local)))
        } else {
            None
        };
        let lazy = self.sheet.prepared.template_index.lazy_names.iter().copied()
            .filter(|&index| {
                if let Some(matches) = native_name.and_then(|name| {
                    self.native_template_names.matches(index as usize, name, self.source())
                }) {
                    return matches;
                }
                let name = if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When native_name is None, lazy_name holds this exact same pure read-only borrowed lookup, so recomputing it produces the identical Option without allocation or budget charges.")]
                native_name.is_some() {
                    lazy_node.and_then(|node| {
                        node.local_name().map(|local| (node.namespace_uri(), local))
                    })
                } else {
                    lazy_name
                };
                name.is_some_and(|(namespace, local)| {
                    matches!(
                        self.sheet.templates[index as usize].matcher.as_ref(),
                        [crate::xslt::pattern_alt::PatternAlt::ElementName {
                            namespace: expected_namespace, local: expected_local,
                        }] if local == expected_local.as_ref() && namespace == expected_namespace.as_deref()
                    )
                })
            });
        // For xsl:apply-imports (max is Some = the current template's precedence), restrict to the
        // templates imported into the current template's own stylesheet, i.e. precedence in
        // [import_low, max). import_low is shared by all templates at the current precedence.
        let min_import_precedence = self.min_import_precedence(max_import_precedence);
        let best = candidates
            .chain(lazy)
            .map(|candidate| {
                let index = candidate as usize;
                (index, &self.sheet.templates[index])
            })
            .filter(|(_, template)| template.mode.as_deref() == mode)
            .filter(|(_, template)| {
                max_import_precedence.is_none_or(|max| template.import_precedence < max)
            })
            .filter(|(_, template)| {
                min_import_precedence.is_none_or(|min| template.import_precedence >= min)
            })
            .map(|(index, template)| (template.import_precedence, template.priority, index))
            .max_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| {
                        a.1.partial_cmp(&b.1)
                            .expect("validated template priorities cannot be NaN")
                    })
                    .then_with(|| a.2.cmp(&b.2))
            });
        Ok(best.map(|(precedence, _, i)| (self.sheet.templates[i].body, precedence)))
    }

    #[cfg(test)]
    async fn apply_templates_to(
        &mut self,
        node: NodeHandle,
        mode: Option<&str>,
        max_import_precedence: Option<i32>,
        vars: &mut Vars,
    ) -> Result<()> {
        self.charge_work(1)?;
        if self.should_strip_source_text(crate::dom::NodeRef::new(self.source(), node)) {
            return Ok(());
        }
        self.prepare_dispatch(node, mode, max_import_precedence)
            .await?;
        if let Some((body, precedence)) = self.find_template(node, mode, max_import_precedence) {
            // §11: a matched template sees only the global variables and its parameters, not the
            // caller's local variables — instantiate it with a fresh local scope.
            let mut template_vars = Vars::new();
            self.instantiate(body, node, mode, Some(precedence), &mut template_vars)
                .await?;
        } else {
            Box::pin(self.built_in(node, mode, vars)).await?;
        }
        Ok(())
    }

    #[cfg(test)]
    async fn built_in(
        &mut self,
        node: NodeHandle,
        mode: Option<&str>,
        vars: &mut Vars,
    ) -> Result<()> {
        match crate::dom::NodeRef::new(self.source(), node).kind() {
            NodeKind::Document | NodeKind::Element => {
                let children: Vec<NodeHandle> = self
                    .source()
                    .node(node)
                    .expect("retained source position")
                    .children()
                    .filter(|&c| !self.should_strip_source_text(c))
                    .map(NodeRef::handle)
                    .collect();
                let size = children.len();
                for (i, c) in children.into_iter().enumerate() {
                    let saved = (self.ctx_position, self.ctx_size);
                    self.ctx_position = i + 1;
                    self.ctx_size = size;
                    let result = self.apply_templates_to(c, mode, None, vars).await;
                    (self.ctx_position, self.ctx_size) = saved;
                    result?;
                }
            }
            NodeKind::Text | NodeKind::CData | NodeKind::Attribute => {
                let t = crate::dom::NodeRef::new(&self.workspace, node)
                    .workspace_text()
                    .unwrap_or_default();
                self.out.text(&t);
            }
            _ => {}
        }
        if let Some(error) = self.out.take_meter_error() {
            return Err(error);
        }
        Ok(())
    }

    /// Instantiate the children of a template/instruction body.
    async fn instantiate(
        &mut self,
        body: NodeHandle,
        node: NodeHandle,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
        vars: &mut Vars,
    ) -> Result<()> {
        let mut frames = ContentFrames::new(mem::take(vars));
        let result = Box::pin(async {
            frames.push(self, body, node, mode, current_import_precedence, None)?;
            while matches!(frames.step(self).await?, FrameProgress::Pending) {}
            Ok(())
        })
        .await;
        frames.unwind(self);
        *vars = frames.vars;
        result
    }

    #[cfg(test)]
    async fn instantiate_node(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
        vars: &mut Vars,
    ) -> Result<()> {
        let instruction = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), instr);
        self.charge_work(1)?;
        match instruction.kind() {
            NodeKind::Text | NodeKind::CData => {
                let text = instruction.stylesheet_text().unwrap_or_default();
                if !text.trim_ascii().is_empty()
                    || self.stylesheet_space_preserve(instruction)
                    || adjacent_to_character_data(instruction)
                {
                    self.out.text(text);
                }
                // Otherwise a whitespace-only stylesheet text node is stripped (XSLT 1.0 §3.4).
            }
            NodeKind::Element => {
                if instruction.namespace_uri() == Some(XSL_NS) {
                    self.xsl_instruction_in(instr, node, vars, mode, current_import_precedence)
                        .await?;
                } else {
                    self.literal_result_element(instr, node, mode, current_import_precedence, vars)
                        .await?;
                }
            }
            _ => {}
        }
        if let Some(error) = self.out.take_meter_error() {
            return Err(error);
        }
        Ok(())
    }

    #[cfg(test)]
    fn is_extension_element(&self, instr: crate::xslt::stylesheet_document::SheetRef<'_>) -> bool {
        self.sheet.is_extension_element(instr)
    }
}

impl Stylesheet {
    /// Whether `instr` is an extension element.
    /// Its namespace must be an extension namespace in an in-scope `extension-element-prefixes` attribute (XSLT 1.0 §14.1).
    /// Resolve the attribute on its element: unprefixed on `xsl:*`, or `xsl:`-prefixed on a literal result element.
    /// The engine handles the XSLT namespace separately, never here.
    pub(super) fn is_extension_element(
        &self,
        instr: crate::xslt::stylesheet_document::SheetRef<'_>,
    ) -> bool {
        *self
            .extension_cache
            .get_or_init(instr.position(), || self.resolve_extension_element(instr))
    }

    fn resolve_extension_element(
        &self,
        instr: crate::xslt::stylesheet_document::SheetRef<'_>,
    ) -> bool {
        let sdoc = self.doc.as_ref();
        let elem_ns = instr.namespace_uri().unwrap_or("");
        let mut cur = Some(instr);
        while let Some(n) = cur {
            let on_xsl = n.namespace_uri() == Some(XSL_NS);
            for (a, en) in n
                .as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                .filter_map(|a| a.raw_expanded_name().map(|en| (a, en)))
            {
                let attr_ns = en.namespace.map(|x| sdoc.interner().resolve(x));
                let is_directive = if on_xsl {
                    attr_ns.is_none()
                } else {
                    attr_ns == Some(XSL_NS)
                };
                if !is_directive
                    || sdoc.interner().resolve(en.local) != "extension-element-prefixes"
                {
                    continue;
                }
                let has_unbound_extension_prefix = || {
                    a.stylesheet_text()
                        .unwrap_or_default()
                        .split_whitespace()
                        .any(|tok| tok != "#default" && n.namespace_for_prefix(Some(tok)).is_none())
                };
                if
                // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Strict 1.0 compilation rejects every undeclared nondefault extension prefix; an admitted directive with such a token is necessarily forward-compatible.")]
                forward_compatible_at(n) && has_unbound_extension_prefix() {
                    // #[gamma::skip(loop.continue_to_break, tag = "equivalent", reason = "Each element can have only one applicable extension-element-prefixes QName; after this rejected directive all remaining attributes are unrelated and ignored, while the ancestor walk continues unchanged.")]
                    continue;
                }
                for tok in a.stylesheet_text().unwrap_or_default().split_whitespace() {
                    let prefix = (tok.as_bytes() != b"#default").then_some(tok);
                    if n.as_element()
                        .and_then(|element| element.namespace_for_prefix(prefix))
                        != Some(elem_ns)
                    {
                        continue;
                    }
                    return true;
                }
            }
            // §14.1: a directive is scoped to its own stylesheet — stop at an imported/included
            // source-root boundary rather than inheriting the importing stylesheet's directives.
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Indexed module roots are siblings beneath the document container, never nested in an importing stylesheet; the remaining ancestor has no directive attributes.")]
            internal_attribute(n, SOURCE_ROOT_ATTR).is_some() {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing at the module boundary bypasses parent-cursor advancement and repeats the same node.")]
                // #[gamma::skip(loop.delete_break, tag = "equivalent", reason = "A flattened module root's sole remaining ancestor is the attribute-free document container; continuing ancestry cannot add an extension directive.")]
                break;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The extension-scope cursor must advance to its parent.")]
            cur = n.parent();
        }
        false
    }

    /// The namespace prefixes excluded from result-element namespace fixup.
    /// These come from `exclude-result-prefixes` / `extension-element-prefixes` on the element and its ancestors.
    /// The attributes are unprefixed on `xsl:*` elements and `xsl:`-prefixed on literal result elements.
    /// `None` represents `#default`.
    #[cfg(test)]
    fn excluded_result_prefixes(
        &self,
        instr: crate::xslt::stylesheet_document::SheetRef<'_>,
    ) -> BTreeSet<Option<String>> {
        let sdoc = self.doc.as_ref();
        let mut excluded: BTreeSet<Option<String>> = BTreeSet::new();
        let mut cur = Some(instr);
        while let Some(node) = cur {
            let on_xsl = node.namespace_uri() == Some(XSL_NS);
            for (a, en) in node
                .as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                .filter_map(|a| a.raw_expanded_name().map(|en| (a, en)))
            {
                let attr_ns = en.namespace.map(|x| sdoc.interner().resolve(x));
                let is_directive = if on_xsl {
                    attr_ns.is_none()
                } else {
                    attr_ns == Some(XSL_NS) && !self.is_extension_element(node)
                };
                if !is_directive {
                    continue;
                }
                let local = sdoc.interner().resolve(en.local);
                if local == "exclude-result-prefixes" || local == "extension-element-prefixes" {
                    for tok in a.stylesheet_text().unwrap_or_default().split_whitespace() {
                        excluded.insert((tok.as_bytes() != b"#default").then(|| tok.to_string()));
                    }
                }
            }
            if internal_attribute(node, SOURCE_ROOT_ATTR).is_some() {
                break;
            }
            cur = node.parent();
        }
        excluded
    }

    /// The namespace URIs excluded from result-element namespace fixup (XSLT 1.0 §7.1.1).
    /// Each `exclude-result-prefixes` / `extension-element-prefixes` token is resolved in the
    /// namespace scope of the element on which that attribute appears, not on the descendant
    /// literal result element.
    fn excluded_result_namespace_uris(
        &self,
        instr: crate::xslt::stylesheet_document::SheetRef<'_>,
    ) -> BTreeSet<String> {
        let sdoc = self.doc.as_ref();
        let mut excluded_uris: BTreeSet<String> = BTreeSet::new();
        let mut cur = Some(instr);
        while let Some(node) = cur {
            let on_xsl = node.namespace_uri() == Some(XSL_NS);
            for (a, en) in node
                .as_element()
                .into_iter()
                .flat_map(|element| element.attributes().map(crate::dom::AttributeRef::as_node))
                .filter_map(|a| a.raw_expanded_name().map(|en| (a, en)))
            {
                let attr_ns = en.namespace.map(|x| sdoc.interner().resolve(x));
                let is_directive = if on_xsl {
                    attr_ns.is_none()
                } else {
                    attr_ns == Some(XSL_NS) && !self.is_extension_element(node)
                };
                if !is_directive {
                    continue;
                }
                let local = sdoc.interner().resolve(en.local);
                if local == "exclude-result-prefixes" || local == "extension-element-prefixes" {
                    for tok in a.stylesheet_text().unwrap_or_default().split_whitespace() {
                        let prefix = (tok.as_bytes() != b"#default").then_some(tok);
                        if let Some(uri) = node
                            .as_element()
                            .and_then(|element| element.namespace_for_prefix(prefix))
                        {
                            excluded_uris.insert(uri.to_string());
                        }
                    }
                }
            }
            // Stop at an imported/included source-root boundary (§7.1): the importing stylesheet's
            // exclude-result-prefixes / extension-element-prefixes do not apply across it.
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Module roots are siblings below an attribute-free document container, not children of the importing stylesheet, so no exclusion directive exists above this boundary.")]
            internal_attribute(node, SOURCE_ROOT_ATTR).is_some() {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing at the module boundary bypasses parent-cursor advancement and repeats the same node.")]
                // #[gamma::skip(loop.delete_break, tag = "equivalent", reason = "The flattened module root's remaining document ancestor has no exclusion attributes.")]
                break;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The namespace-exclusion cursor must advance to its parent.")]
            cur = node.parent();
        }
        excluded_uris
    }

    /// The in-scope stylesheet namespace bindings that a literal result element must copy to the output (XSLT 1.0 §7.1).
    /// This omits the XSLT namespace and excluded prefixes, and applies namespace aliases.
    pub(super) fn inherited_ns_bindings(
        &self,
        instr: crate::xslt::stylesheet_document::SheetRef<'_>,
    ) -> Vec<(Option<CompactString>, CompactString)> {
        let sdoc = self.doc.as_ref();
        // §7.1.1: exclude-result-prefixes designates namespace *URIs* (via prefixes) resolved in
        // each declaring element's namespace scope; a namespace is excluded from the result
        // whichever prefix names it.
        let excluded_uris = self.excluded_result_namespace_uris(instr);
        let aliases = &self.namespace_aliases;
        let mut out = Vec::new();
        // Walk from the element up, collecting the namespaces in scope (innermost prefix wins), but
        // stop at an imported/included source-root boundary: §7.1 makes a literal result element copy
        // the namespaces of *its own* stylesheet, so the importing stylesheet's root declarations
        // (e.g. an unrelated `xmlns:foo`) must not leak into the result across the flattened boundary.
        let mut seen_prefixes: BTreeSet<Option<CompactString>> = BTreeSet::new();
        let mut cur = Some(instr);
        while let Some(n) = cur {
            for (prefix_atom, uri_atom) in n
                .as_element()
                .into_iter()
                .flat_map(|element| element.namespaces().map(crate::dom::NamespaceRef::as_node))
                .filter_map(crate::dom::NodeRef::raw_namespace_binding)
            {
                let prefix = prefix_atom.map(|a| CompactString::from(sdoc.interner().resolve(a)));
                if !seen_prefixes.insert(prefix.clone()) {
                    continue; // a nearer declaration of this prefix already won
                }
                let uri = CompactString::from(sdoc.interner().resolve(uri_atom));
                if (
                    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Validated source modules reject the reserved internal namespace; fixed simplified wrappers declare only XSLT/XML namespaces, and injected metadata does not create namespace bindings.")]
                    uri == XSL_NS || uri == INTERNAL_NS
                ) || excluded_uris.contains(uri.as_str())
                {
                    continue;
                }
                let uri = aliases.get(uri.as_str()).map_or(uri, |(_, u)| u.clone());
                // A prefixed binding cannot map to the null namespace; drop it after aliasing.
                if !(uri.is_empty() && prefix.is_some()) {
                    out.push((prefix, uri));
                }
            }
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "A flattened module root is below the document container, which has no namespace bindings; it has no importing-stylesheet ancestor to leak bindings.")]
            internal_attribute(n, SOURCE_ROOT_ATTR).is_some() {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing at the module boundary bypasses parent-cursor advancement and repeats the same node.")]
                // #[gamma::skip(loop.delete_break, tag = "equivalent", reason = "Only the binding-free document container remains above an indexed module root.")]
                break;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The namespace-scope cursor must advance to its parent.")]
            cur = n.parent();
        }
        out
    }
}

impl Transform<'_, '_> {
    #[cfg(test)]
    async fn literal_result_element(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
        vars: &mut Vars,
    ) -> Result<()> {
        if self.text_only_content.get() {
            return Ok(());
        }
        let name = self
            .open_literal_result(instr, node, mode, current_import_precedence, vars)
            .await?;
        let saved = self.no_attr_target.replace(false);
        let result = self
            .instantiate(instr, node, mode, current_import_precedence, vars)
            .await;
        self.no_attr_target.set(saved);
        let frame = self.out_ns.pop();
        debug_assert!(
            frame.is_some(),
            "namespace cleanup requires the frame opened for this result element"
        );
        result?;
        self.out.end_element(&name);
        Ok(())
    }

    async fn open_literal_result(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
        vars: &mut Vars,
    ) -> Result<CompactString> {
        let instruction = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), instr);
        let info = self.sheet.literal_info(instruction);
        self.out.start_element(&info.name);
        self.out_ns.push(Vec::new());
        let result: Result<()> = async {
            for (prefix, uri) in &info.ns_bindings {
                self.declare_ns_borrowed(prefix.as_deref(), uri);
            }
            if let Some(sets) = &info.use_sets {
                Box::pin(self.apply_attribute_sets(
                    sets,
                    instruction,
                    node,
                    mode,
                    current_import_precedence,
                    vars,
                ))
                .await?;
            }
            for (((an, av), expansion), namespace) in info
                .attrs
                .iter()
                .zip(&info.attr_expansions)
                .zip(&info.attr_namespaces)
            {
                match expansion {
                    LiteralAttrExpansion::Static => {
                        self.write_literal_attribute(an, av, namespace.as_ref());
                    }
                    LiteralAttrExpansion::DirectAttribute(name) => {
                        let value = crate::dom::NodeRef::new(&self.workspace, node)
                            .as_element()
                            .and_then(|element| element.attribute(name));
                        let value = value.as_deref().unwrap_or_default();
                        // The charge for copying the source value.
                        self.materialization.charge(value.len())?;
                        if namespace.is_none() {
                            self.out.attribute(
                                an.rsplit(
                                    // #[gamma::skip(literal.char_to_nul, tag = "equivalent", reason = "namespace None here comes from LiteralElementInfo: render returns no binding only for an unprefixed no-namespace attribute or an alias to the null namespace, which drops the prefix. Thus the rendered attribute name is a colon-free valid local name and contains neither colon nor NUL. rsplit on either delimiter returns the identical full local name in one same-length scan, without allocation or charging.")]
                                    ':',
                                )
                                .next()
                                .unwrap_or(an),
                                value,
                            );
                        } else {
                            #[cfg(all(test, feature = "std"))]
                            super::helpers::campaign_probe::record(
                                "literal-attribute-copy",
                                value.len(),
                            );
                            let value = String::from(value);
                            self.write_literal_attribute(an, &value, namespace.as_ref());
                        }
                    }
                    LiteralAttrExpansion::Avt(segments) => {
                        let val = self
                            .expand_avt_segments(segments, node, vars, instr.into())
                            .await?;
                        self.write_literal_attribute(an, &val, namespace.as_ref());
                    }
                }
            }
            Ok(())
        }
        .await;
        if result.is_err() {
            let frame = self.out_ns.pop();
            debug_assert!(
                frame.is_some(),
                "failed literal element construction must restore its namespace frame"
            );
        }
        result?;
        Ok(info.name.clone())
    }

    /// Whether the `(prefix, uri)` binding is already in scope in the result output.
    fn ns_active(&self, prefix: Option<&str>, uri: &str) -> bool {
        self.out_ns.matches(prefix, uri)
    }

    /// Emit an `xmlns` declaration for `(prefix, uri)` unless it is already in scope.
    fn declare_ns(&mut self, prefix: Option<CompactString>, uri: CompactString) {
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Every owned caller supplies normalized or validated bindings: an owned xml prefix always has XML_NS, for which ns_active is already true. Namespace aliases use the distinct borrowed method, whose XML-prefix guard remains enabled and tested.")]
        if prefix.as_deref().is_some_and(|p| p.as_bytes() == b"xml")
            || self.ns_active(prefix.as_deref(), &uri)
        {
            return;
        }
        self.emit_ns(prefix, uri);
    }

    fn declare_ns_borrowed(&mut self, prefix: Option<&str>, uri: &str) {
        if prefix == Some("xml") || self.ns_active(prefix, uri) {
            return;
        }
        self.emit_ns(prefix.map(CompactString::from), CompactString::from(uri));
    }

    fn emit_ns(&mut self, prefix: Option<CompactString>, uri: CompactString) {
        if !self.out.has_pending_start() {
            return;
        }
        let attr = match &prefix {
            Some(p) => format!("xmlns:{p}"),
            None => "xmlns".to_string(),
        };
        self.out.attribute(&attr, &uri);
        self.out_ns.record(prefix, uri);
    }

    fn generated_prefix(&mut self) -> CompactString {
        let mut i = self.out_ns.next_generated_prefix();
        loop {
            let prefix = format_compact!("ns{i}");
            // #[gamma::skip(cond.always_false, cond.negate, option.is_none_to_is_some, unary.remove_not, tag = "timeout", reason = "Fresh prefixes must terminate the search rather than exhaust an unbounded sequence.")]
            if self.output_uri_for_prefix(&prefix).is_none()
                && !self.out.element_uses_prefix(&prefix)
            {
                self.out_ns.set_next_generated_prefix(i.saturating_add(1));
                return prefix;
            }
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "A colliding generated prefix must advance to another candidate.")]
            i += 1;
        }
    }

    /// A non-default prefix already bound to `uri` in the current output scope, if any. Each
    /// prefix's effective binding is its innermost declaration, so shadowed outer bindings are
    /// skipped.
    fn output_prefix_for_uri(&self, uri: &str) -> Option<CompactString> {
        self.out_ns.prefix(uri)
    }

    /// The URI currently bound to `prefix` in the result output scope, if any.
    fn output_uri_for_prefix(&self, prefix: &str) -> Option<&str> {
        self.out_ns.uri(Some(prefix))
    }

    fn namespace_for_prefix(
        owner: crate::xslt::stylesheet_document::SheetRef<'_>,
        prefix: &str,
    ) -> Option<String> {
        owner
            .as_element()
            .and_then(|element| element.namespace_for_prefix(Some(prefix)))
            .map(ToString::to_string)
    }

    /// Declare the namespace nodes copied by `xsl:copy`.
    /// Under XSLT 1.0, `xsl:copy` on an element copies all its in-scope namespace nodes, not only the namespace of its own name.
    fn copied_namespace_bindings(
        elem: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    ) -> Vec<(Option<CompactString>, CompactString)> {
        let doc = elem.document();
        let mut bindings: Vec<(Option<CompactString>, CompactString)> = {
            elem.as_element()
                .into_iter()
                .flat_map(crate::dom::ElementRef::raw_namespaces_in_scope)
                .filter_map(|ns| {
                    ns.as_node().raw_namespace_binding().map(|(prefix, uri)| {
                        (
                            prefix.map(|p| CompactString::from(doc.interner().resolve(p))),
                            CompactString::from(doc.interner().resolve(uri)),
                        )
                    })
                })
                // The reserved internal namespace is engine-private bookkeeping on the stylesheet
                // DOM; it must never be visible in copied output (e.g. `copy-of` on `document('')`).
                .filter(|(_, uri)| uri != INTERNAL_NS)
                .collect()
        };
        // An element in no namespace must undeclare any non-empty default namespace active in the
        // output (declare_ns emits `xmlns=""` only when such a default is actually in scope), so a
        // copied no-namespace element does not inherit the surrounding default.
        if elem.raw_expanded_name().and_then(|e| e.namespace).is_none() {
            bindings.push((None, CompactString::default()));
        }
        bindings
    }

    fn declare_namespace_bindings(
        &mut self,
        bindings: Vec<(Option<CompactString>, CompactString)>,
    ) {
        for (prefix, uri) in bindings {
            self.declare_ns(prefix, uri);
        }
    }

    // ContentFrames handles all other variants before delegating these scalar instructions.
    #[cfg(test)]
    async fn xsl_instruction(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        vars: &mut Vars,
    ) -> Result<()> {
        self.xsl_instruction_in(instr, node, vars, None, None).await
    }

    async fn xsl_instruction_in(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        vars: &mut Vars,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
    ) -> Result<()> {
        let instruction = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), instr);
        let kind = self.sheet.classify_instr(instruction);
        match kind {
            Instr::Attribute { name, namespace } => {
                return self
                    .xsl_attribute_instruction(
                        instr,
                        node,
                        name,
                        namespace.as_deref(),
                        vars,
                        mode,
                        current_import_precedence,
                    )
                    .await;
            }
            Instr::Variable { name } => {
                let value = self
                    .variable_value_in(instr, node, vars, mode, current_import_precedence)
                    .await?;
                vars.insert_binding(Arc::clone(name), value);
            }
            Instr::Param { name } => {
                // A parameter's content/select is only the *default*: keep any value already
                // supplied by the caller via xsl:with-param.
                if !vars.contains_since(self.scope_start.get(), name) {
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                    let value = self
                        .variable_value_in(instr, node, vars, mode, current_import_precedence)
                        .await?;
                    vars.insert_binding(Arc::clone(name), value);
                }
            }
            Instr::Message { terminate } => {
                self.drain_output().await?;
                let message = self
                    .body_to_string_in(instr, node, vars, mode, current_import_precedence)
                    .await?;
                let error = terminate.then(|| {
                    Error::well_formedness(Position::START)
                        .with_context(format!("xsl:message terminated: {message}"))
                });
                super::document_exchange::deliver_output(
                    &self.documents,
                    super::TransformationItem::Message(message),
                )
                .await;
                if let Some(error) = error {
                    return Err(error);
                }
            }
            // `xsl:sort` and `xsl:fallback` produce nothing when met as content.
            _ => debug_assert!(
                matches!(kind, Instr::Noop),
                "the frame-driven instruction dispatcher handles every other instruction"
            ),
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "computed result element construction needs its XSLT context"
    )]
    async fn open_computed_element(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        name: &str,
        namespace: Option<&str>,
        use_sets: Option<&str>,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
        vars: &mut Vars,
    ) -> Result<Option<CompactString>> {
        let instruction = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), instr);
        let mut name = self.expand_avt(name, node, vars, instr.into()).await?;
        let namespace = match namespace {
            Some(ns) => Some(self.expand_avt(ns, node, vars, instr.into()).await?),
            None => Option::default(),
        };
        if namespace.as_deref() == Some(XMLNS_NS_URI) {
            return Err(Error::well_formedness(Position::START)
                .with_context("xsl:element cannot use the reserved xmlns namespace"));
        }
        if namespace.as_deref() == Some(INTERNAL_NS) {
            return Err(Error::well_formedness(Position::START)
                .with_context("xsl:element cannot use the reserved internal namespace"));
        }
        // §7.1.2: an explicit empty namespace puts the element in no namespace; a prefixed name
        // then loses its prefix (a prefix cannot bind to the null namespace).
        if let Some((prefix, local)) = name.split_once(':')
            && (namespace.as_deref() == Some("")
                || (prefix == "xml" && namespace.as_deref().is_some_and(|uri| uri != XML_NS)))
        {
            name = local.to_string();
        }
        // §7.1.2 recovery: a computed name that is not a valid QName (empty, whitespace, leading
        // colon, ...) — or a prefixed name whose prefix is not bound to any namespace — creates no
        // element; the content is still instantiated.
        let creatable = is_valid_qname(&name)
            && match name.split_once(':') {
                Some((prefix, _)) => {
                    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "The following namespace_for_prefix lookup always resolves xml to XML_NS, so the explicit xml disjunct cannot change creatability.")]
                    namespace.as_deref().is_some_and(|u| !u.is_empty())
                        || prefix.as_bytes() == b"xml"
                        || Self::namespace_for_prefix(instruction, prefix).is_some()
                }
                None => true,
            };
        if creatable {
            self.out.start_element(&name);
            self.out_ns.push(Vec::new());
            debug_assert!(
                self.out_ns.current_is_empty(),
                "a new computed element starts with an empty namespace frame"
            );
            match &namespace {
                // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "An explicit empty namespace already stripped any prefix; this arm then declares the same empty default namespace as the following Some(_) recovery arm.")]
                Some(uri) if !uri.is_empty() => {
                    let prefix = name.split_once(':').map(|(p, _)| CompactString::from(p));
                    self.declare_ns(prefix, uri.as_str().into());
                }
                // Explicit namespace="" => the null namespace.
                Some(_) => self.declare_ns(None, CompactString::default()),
                None => {
                    if let Some((prefix, _)) = name.split_once(':') {
                        let uri = Self::namespace_for_prefix(instruction, prefix).expect(
                            "creatable admits a prefixed name without a namespace only when its prefix resolves, and xml always resolves",
                        );
                        self.declare_ns(Some(prefix.into()), CompactString::from(uri.as_str()));
                        debug_assert!(
                            self.ns_active(Some(prefix), &uri),
                            "the computed element prefix must be bound after namespace declaration"
                        );
                    } else {
                        // §7.1.2: an unprefixed name uses the stylesheet's default namespace in
                        // scope (undeclaring any output default with xmlns="" if none).
                        let default_ns = instruction
                            .namespace_for_prefix(None)
                            .map(CompactString::from);
                        match default_ns {
                            // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "For Some(empty), declaring that URI is exactly the empty default-namespace declaration performed by the wildcard arm.")]
                            Some(uri) if !uri.is_empty() => self.declare_ns(None, uri),
                            _ => self.declare_ns(None, CompactString::default()),
                        }
                    }
                }
            }
            if let Some(sets) = use_sets {
                let precedence = current_import_precedence;
                if let Err(error) = Box::pin(self.apply_attribute_sets(
                    sets,
                    instruction,
                    node,
                    mode,
                    precedence,
                    vars,
                ))
                .await
                {
                    let frame = self.out_ns.pop();
                    debug_assert!(
                        frame.is_some(),
                        "failed computed element construction must restore its namespace frame"
                    );
                    return Err(error);
                }
            }
            Ok(Some(name.into()))
        } else {
            Ok(None)
        }
    }

    #[inline(never)]
    #[expect(
        clippy::too_many_arguments,
        reason = "computed attribute construction preserves mode and import precedence for nested instructions"
    )]
    async fn xsl_attribute_instruction(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        name: &str,
        namespace: Option<&str>,
        vars: &Vars,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
    ) -> Result<()> {
        let instruction = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), instr);
        if self.no_attr_target.get() {
            return Ok(());
        }
        let mut name = self.expand_avt(name, node, vars, instr.into()).await?;
        let namespace = match namespace {
            Some(ns) => Some(self.expand_avt(ns, node, vars, instr.into()).await?),
            None => Option::default(),
        };
        if namespace.as_deref() == Some(XMLNS_NS_URI) {
            return Err(Error::well_formedness(Position::START)
                .with_context("xsl:attribute cannot use the reserved xmlns namespace"));
        }
        if let Some((prefix, local)) = name.split_once(':')
            && (namespace.as_deref() == Some("")
                || (prefix == "xml" && namespace.as_deref().is_some_and(|uri| uri != XML_NS)))
        {
            name = local.to_string();
        }
        if !is_valid_qname(&name) {
            return Ok(());
        }
        let has_ns = namespace.as_deref().is_some_and(|u| !u.is_empty());
        // §7.1.3: the prefix `xmlns` must not be used to create a namespace declaration. If an
        // explicit namespace is given, create the attribute in that namespace using only the local
        // part; otherwise recover by ignoring it.
        if name == "xmlns" || name.as_bytes().starts_with(b"xmlns:") {
            if namespace.is_some() {
                name = name.rsplit(':').next().unwrap_or_default().to_string();
                if
                // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "is_valid_qname already accepted name, so rsplit on its final colon yields a nonempty local name; only the xmlns comparison can reject here.")]
                name.is_empty() || name == "xmlns" {
                    return Ok(());
                }
            } else {
                return Ok(());
            }
        }
        // A prefixed name with no usable namespace= binding and an unbound prefix cannot be created
        // either; recover by ignoring it.
        if !has_ns
            && let Some((prefix, _)) = name.split_once(':')
            && prefix.as_bytes() != b"xml"
            && Self::namespace_for_prefix(instruction, prefix).is_none()
        {
            return Ok(());
        }
        // Determine the attribute's target namespace URI: the explicit namespace=, or the
        // namespace bound to the name's prefix in the stylesheet when namespace= is absent.
        let local = name.rsplit(':').next().unwrap_or(&name).to_string();
        let target_uri: Option<String> = if has_ns {
            namespace
        } else if let Some((prefix, _)) = name.split_once(':') {
            Self::namespace_for_prefix(instruction, prefix)
        } else {
            Option::default()
        };
        let mut expanded_key: Option<String> = Option::default();
        if let Some(uri) = target_uri.filter(|u| !u.is_empty()) {
            // Keep the name's prefix only if it is free or already bound to this URI; otherwise
            // reuse a prefix already bound to the URI or mint a fresh one.
            let keep = name
                .split_once(':')
                .map(|(p, _)| CompactString::from(p))
                .filter(|p| {
                    let prefix_available = self.output_uri_for_prefix(p).is_none();
                    self.ns_active(p.as_str().into(), &uri) || prefix_available
                });
            let prefix = keep
                .or_else(|| self.output_prefix_for_uri(&uri))
                .unwrap_or_else(|| self.generated_prefix());
            let key = format!("{{{uri}}}{local}");
            expanded_key = key.clone().into();
            debug_assert_eq!(
                expanded_key.as_deref(),
                Some(key.as_str()),
                "the computed attribute must retain its expanded name for duplicate replacement"
            );
            self.declare_ns(Some(prefix.clone()), uri.as_str().into());
            name = format!("{prefix}:{local}");
        }
        let saved = self.text_only_content.replace(true);
        let value = self
            .body_to_string_in(instr, node, vars, mode, current_import_precedence)
            .await;
        self.text_only_content.set(saved);
        let value = value?;
        match &expanded_key {
            Some(key) => self.write_expanded_attribute(&name, &value, key),
            None => self.out.attribute(&name, &value),
        }
        Ok(())
    }

    fn write_expanded_attribute(&mut self, name: &str, value: &str, key: &str) {
        if let Some(dropped_prefix) = self.out.attribute_ns(name, value, key) {
            self.out_ns
                .remove_current_prefix(Some(dropped_prefix.as_str()));
        }
    }

    fn write_attribute(&mut self, name: &str, value: &str, namespace: Option<&str>) {
        let local = name.rsplit(':').next().unwrap_or(name);
        if let Some(uri) = namespace.filter(|uri| !uri.is_empty()) {
            self.write_namespaced_attribute(name, value, uri, &format!("{{{uri}}}{local}"));
        } else {
            self.out.attribute(local, value);
        }
    }

    /// Write a literal attribute, whose namespace URI and expanded name, if any, are prepared.
    fn write_literal_attribute(
        &mut self,
        name: &str,
        value: &str,
        namespace: Option<&(CompactString, Box<str>)>,
    ) {
        match namespace {
            Some((uri, key)) => self.write_namespaced_attribute(name, value, uri, key),
            None => self.out.attribute(
                name.rsplit(
                    // #[gamma::skip(literal.char_to_nul, tag = "equivalent", reason = "This branch handles a compiled literal attribute with no expanded namespace. XML namespace validation ensures such an attribute is unprefixed, so its valid QName contains neither ':' nor NUL. Both splits return the complete same name.")]
                    ':',
                )
                .next()
                .unwrap_or(name),
                value,
            ),
        }
    }

    /// Write attribute `name` with expanded name `key` in namespace `uri`, under its own prefix if
    /// that prefix is free or bound to `uri`, and otherwise under another prefix for `uri`.
    fn write_namespaced_attribute(&mut self, name: &str, value: &str, uri: &str, key: &str) {
        let local = name.rsplit(':').next().unwrap_or(name);
        let prefix = name
            .split_once(':')
            .map(|(prefix, _)| CompactString::from(prefix))
            .filter(|prefix| {
                self.output_uri_for_prefix(prefix).is_none()
                    || self.ns_active(Some(prefix.as_str()), uri)
            })
            .or_else(|| self.output_prefix_for_uri(uri))
            .unwrap_or_else(|| self.generated_prefix());
        self.declare_ns(Some(prefix.clone()), uri.into());
        self.write_expanded_attribute(&format!("{prefix}:{local}"), value, key);
    }

    /// Evaluate templates whose match pattern uses `key()` with this transform's key machinery and add them to `node_index`.
    /// XSLT 1.0 §5.2 allows `key()` at the start of a pattern.
    pub(super) async fn index_key_patterns(&mut self) -> Result<()> {
        let key_templates: Vec<(usize, &str, NodeHandle)> = self
            .sheet
            .templates
            .iter()
            .enumerate()
            .filter(|(_, t)| t.uses_key)
            .map(|(i, t)| (i, &*t.pattern, t.body))
            .collect();
        for (i, pattern, body) in key_templates {
            let set = self.eval_pattern_with_keys(pattern, body.into()).await?;
            self.charge_work(u64::try_from(set.len()).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
                u64::MAX,
            ))?;
            for node in set {
                let ordinal = self.source().node_ordinal(node);
                let entry = self.node_index.entry(ordinal);
                // Keep candidate lists in ascending template order for `find_template`.
                if let Err(pos) = entry.binary_search(&(i as u32)) {
                    entry.insert(pos, i as u32);
                }
            }
        }
        Ok(())
    }

    /// Evaluate a match pattern that can start with `key(...)`, and combine the alternatives into a union.
    async fn eval_pattern_with_keys(
        &mut self,
        pattern: &str,
        owner: Option<NodeHandle>,
    ) -> Result<Vec<NodeHandle>> {
        self.eval_pattern_rooted(pattern, owner, None).await
    }

    async fn collect_with_params(
        &mut self,
        params: &[(Arc<str>, NodeHandle)],
        node: NodeHandle,
        vars: &Vars,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
    ) -> Result<Option<BTreeMap<Arc<str>, VarBinding>>> {
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Empty parameters make the fallback evaluate and insert nothing; callers consume Some(empty) exactly like None with no binding or charge. Only a fixed Arc header can differ, never input-scaled storage or observable values.")]
        if params.is_empty() {
            return Ok(None);
        }
        let mut out = BTreeMap::new();
        for (name, param) in params {
            let value = self
                .variable_value_in(*param, node, vars, mode, current_import_precedence)
                .await?;
            out.insert(Arc::clone(name), value);
        }
        Ok(Some(out))
    }

    fn filter_params_for_template(
        &self,
        body: NodeHandle,
        supplied: &BTreeMap<Arc<str>, VarBinding>,
    ) -> Result<BTreeMap<Arc<str>, VarBinding>> {
        if supplied.is_empty() {
            return Ok(BTreeMap::new());
        }
        #[cfg(all(test, feature = "std"))]
        super::helpers::campaign_probe::record("template-parameter-plan", supplied.len());
        let declared = self
            .sheet
            .template_params
            .get(&body)
            .map_or(&[][..], AsRef::as_ref);
        supplied
            .iter()
            .filter(|(name, _)| declared.iter().any(|p| p.as_str() == &***name))
            .map(|(name, value)| Ok((Arc::clone(name), value.try_clone(&self.materialization)?)))
            .collect()
    }

    async fn variable_value(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
    ) -> Result<VarBinding> {
        self.variable_value_in(instr, node, vars, None, None).await
    }

    async fn variable_value_in(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
    ) -> Result<VarBinding> {
        let instruction = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), instr);
        if let Some(select) = self.sheet.prepared.variable_selects.get(&instr) {
            Ok(VarBinding::value(
                self.eval_operand_value(node, select, vars, Some(instr))
                    .await?,
            ))
        } else if !instruction.children().any(|child| {
            child.kind() == NodeKind::Element
                || (matches!(child.kind(), NodeKind::Text | NodeKind::CData)
                    && (self.stylesheet_space_preserve(child)
                        || !child
                            .stylesheet_text()
                            .unwrap_or(
                                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "This branch retains only Text/CData children, for which immutable StylesheetDocument always stores Some(stylesheet_text). The fallback cannot execute.")]
                                "",
                            )
                            .trim_ascii()
                            .is_empty()))
        }) {
            Ok(VarBinding::value(Value::Str(String::new())))
        } else {
            self.body_to_rtf_in(instr, node, vars, mode, current_import_precedence)
                .await
        }
    }

    async fn node_set(
        &mut self,
        node: NodeHandle,
        expr: &Operand,
        vars: &Vars,
        owner: Option<NodeHandle>,
    ) -> Result<Vec<NodeHandle>> {
        match self.eval_operand_value(node, expr, vars, owner).await? {
            Value::Nodes(v) => Ok(v),
            _ => Err(Error::well_formedness(Position::START)
                .with_context("xsl:for-each/apply-templates select must evaluate to a node-set")),
        }
    }

    fn check_output(&mut self) -> Result<()> {
        if let Some(error) = self.out.take_meter_error() {
            return Err(error);
        }
        Ok(())
    }

    fn copy_shallow_misc(&mut self, operation: ShallowCopyStep) {
        match operation {
            ShallowCopyStep::Attribute(name, value, namespace) => {
                self.write_attribute(&name, &value, namespace.as_deref());
            }
            ShallowCopyStep::Namespace(name, uri) => {
                self.declare_ns(Some(name), uri);
            }
            ShallowCopyStep::Ignore => {}
        }
    }

    async fn open_shallow_element(
        &mut self,
        instr: NodeHandle,
        node: NodeHandle,
        mode: Option<&str>,
        precedence: Option<i32>,
        vars: &mut Vars,
    ) -> Result<CompactString> {
        let instruction = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), instr);
        let source_node = crate::dom::NodeRef::new(self.source(), node);
        let name = source_node.display_name().unwrap_or_default();
        let bindings = Self::copied_namespace_bindings(source_node);
        self.out.start_element(&name);
        self.out_ns.push(Vec::new());
        self.declare_namespace_bindings(bindings);
        if let Some(sets) = instruction.stylesheet_attribute("use-attribute-sets")
            && let Err(error) =
                Box::pin(self.apply_attribute_sets(sets, instruction, node, mode, precedence, vars))
                    .await
        {
            let frame = self.out_ns.pop();
            debug_assert!(
                frame.is_some(),
                "failed shallow copy must restore its namespace frame"
            );
            return Err(error);
        }
        Ok(name.into())
    }

    async fn apply_attribute_sets(
        &mut self,
        names: &str,
        owner: crate::xslt::stylesheet_document::SheetRef<'_>,
        node: NodeHandle,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
        _vars: &mut Vars,
    ) -> Result<()> {
        let mut pending = Vec::new();
        self.push_attribute_sets(&mut pending, names, owner)?;
        while let Some((item, is_attribute)) = pending.pop() {
            self.charge_work(1)?;
            if is_attribute {
                self.xsl_instruction_in(
                    item,
                    node,
                    &mut Vars::new(),
                    mode,
                    current_import_precedence,
                )
                .await?;
                continue;
            }
            #[cfg(all(test, feature = "std"))]
            super::helpers::campaign_probe::record("attribute-set-declaration-scan", item.index());
            let attrs: Vec<_> = self
                .sheet
                .doc
                .node(item)
                .expect("retained source position")
                .child_elements()
                .filter(|&attr| {
                    // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Unconditional stylesheet content-model validation permits only XSLT attribute elements inside attribute-set declarations, including forward-compatible mode. The repeated local-name guard excludes no reachable child.")]
                    attr.namespace_uri() == Some(XSL_NS) && attr.local_name() == "attribute"
                })
                .collect();
            self.charge_work(attrs.len() as u64)?;
            pending.extend(
                attrs
                    .into_iter()
                    .rev()
                    .map(|attr| (attr.as_node().handle(), true)),
            );
            if let Some(nested) = crate::dom::NodeRef::new(self.sheet.doc.as_ref(), item)
                .stylesheet_attribute("use-attribute-sets")
            {
                self.push_attribute_sets(
                    &mut pending,
                    nested,
                    crate::dom::NodeRef::new(self.sheet.doc.as_ref(), item),
                )?;
            }
        }
        Ok(())
    }

    fn push_attribute_sets(
        &self,
        pending: &mut Vec<(NodeHandle, bool)>,
        names: &str,
        owner: crate::xslt::stylesheet_document::SheetRef<'_>,
    ) -> Result<()> {
        for name in names.split_whitespace().rev() {
            self.charge_work(1)?;
            let key = expand_ref_name(owner, name);
            // Compilation rejects a name that no xsl:attribute-set defines.
            let sets = self
                .sheet
                .attribute_sets
                .get(&key)
                .map_or(&[][..], Vec::as_slice);
            self.charge_work(sets.len() as u64)?;
            pending.extend(sets.iter().rev().map(|&set| (set, false)));
        }
        Ok(())
    }

    async fn drain_output(&mut self) -> Result<()> {
        if self.out.is_streaming() {
            while let Some(bytes) = self.out.take_stream_view()? {
                super::document_exchange::deliver_output(
                    &self.documents,
                    super::TransformationItem::Output(bytes),
                )
                .await;
            }
        }
        Ok(())
    }

    /// Concatenate the text produced by a body (used for attribute/variable RTFs).
    #[cfg(test)]
    async fn body_to_string(
        &mut self,
        body: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
    ) -> Result<String> {
        self.body_to_string_in(body, node, vars, None, None).await
    }

    async fn body_to_string_in(
        &mut self,
        body: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
    ) -> Result<String> {
        self.drain_output().await?;
        if self.is_text_body(body) {
            return self.text_body_to_string(body, node, vars).await;
        }
        self.capture_body_to_string_in(body, node, vars, mode, current_import_precedence)
            .await
    }

    #[cfg(test)]
    async fn capture_body_to_string(
        &mut self,
        body: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
    ) -> Result<String> {
        self.capture_body_to_string_in(body, node, vars, None, None)
            .await
    }

    async fn capture_body_to_string_in(
        &mut self,
        body: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
    ) -> Result<String> {
        // Instantiate the body into a temporary text-only writer and take its output: the
        // string-value of the result tree fragment (all text, tags discarded). This handles
        // the full instruction set (xsl:if, xsl:for-each, literal result elements, ...),
        // not just value-of/text/number.
        let settings = OutputSettings {
            method: OutputMethod::Text,
            method_specified: true,
            ..OutputSettings::default()
        };
        let replacement = self.capture_writer(settings);
        let saved_out = mem::replace(&mut self.out, replacement);
        let saved_ns = mem::take(&mut self.out_ns);
        let result = self
            .instantiate(
                body,
                node,
                mode,
                current_import_precedence,
                &mut vars.try_clone(&self.materialization)?,
            )
            .await;
        let captured = mem::replace(&mut self.out, saved_out);
        self.out_ns = saved_ns;
        result?;
        captured.finish_checked()
    }

    /// Whether a body holds only text, `xsl:text`, and `xsl:value-of`, so its string needs no
    /// capture writer, variable scope, or instruction machine.
    fn is_text_body(&self, body: NodeHandle) -> bool {
        let sheet = self.sheet;
        sheet
            .body_program(body)
            .iter()
            .all(|operation| match operation.kind {
                ContentKind::Text { .. } | ContentKind::Ignored => true,
                ContentKind::Instruction => sheet
                    .instr_cache
                    .get(operation.position as usize)
                    .is_some_and(|instr| {
                        matches!(**instr, Instr::ValueOf { .. }) || instr.literal_text().is_some()
                    }),
                ContentKind::Literal | ContentKind::Extension => false,
            })
    }

    /// Build the string of a text body. It charges the same work, in the same order, as
    /// instantiating the body into a text capture writer.
    async fn text_body_to_string(
        &mut self,
        body: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
    ) -> Result<String> {
        self.charge_work(1)?;
        self.check_instantiation_depth()?;
        self.depth += 1;
        let text = self.text_body_parts(body, node, vars).await;
        self.depth -= 1;
        let text = text?;
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When both meters are absent charge_work is an infallible constant-time no-op with no callbacks or state changes. When either exists this condition is already true; the unchanged length arithmetic adds no traversal.")]
        if self.work_meter.is_some() || self.default_remaining.is_some() {
            self.charge_work(u64::try_from(text.len().saturating_add(128)).unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
                u64::MAX,
            ))?;
        }
        Ok(text)
    }

    async fn text_body_parts(
        &mut self,
        body: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
    ) -> Result<String> {
        let sheet = self.sheet;
        let mut text = String::new();
        for operation in sheet.body_program(body) {
            self.charge_work(1)?;
            let position = operation.position as usize;
            match operation.kind {
                ContentKind::Text { emit: true } => {
                    let value = NodeRef::from_position(sheet.doc.as_ref(), position)
                        .stylesheet_text()
                        .unwrap_or_default();
                    self.append_captured_text(&mut text, value, true)?;
                }
                ContentKind::Instruction => {
                    match sheet
                        .instr_cache
                        .get(position)
                        .expect("compiled XSLT instruction")
                        .as_ref()
                    {
                        Instr::ValueOf {
                            select,
                            disable_esc,
                        } => {
                            let value = if let Some(direct) = &select.direct {
                                direct_value_text(
                                    &self.workspace,
                                    &self.materialization,
                                    node,
                                    direct,
                                )?
                            } else {
                                let instr =
                                    NodeRef::from_position(sheet.doc.as_ref(), position).handle();
                                Cow::Owned(
                                    self.eval_operand_string(node, select, vars, instr.into())
                                        .await?,
                                )
                            };
                            // The capture path copies a long borrowed value into a text frame.
                            if value.len() > 512 && matches!(value, Cow::Borrowed(_)) {
                                self.materialization.charge(value.len())?;
                            }
                            self.append_captured_text(&mut text, &value, !disable_esc)?;
                        }
                        other => {
                            let (value, disable_esc) = other
                                .literal_text()
                                .expect("is_text_body admits only xsl:value-of and xsl:text");
                            self.append_captured_text(&mut text, value, !disable_esc)?;
                        }
                    }
                }
                kind => debug_assert!(
                    matches!(
                        kind,
                        ContentKind::Text { emit: false } | ContentKind::Ignored
                    ),
                    "is_text_body rejects result and extension elements"
                ),
            }
        }
        Ok(text)
    }

    /// Append text with the charge that a text capture writer makes for one text write.
    fn append_captured_text(&self, text: &mut String, value: &str, escape: bool) -> Result<()> {
        self.charge_work(
            u64::try_from(
                value
                    .len()
                    .saturating_mul(if escape { 6 } else { 1 })
                    .saturating_add(32),
            )
            .unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "The selected value is only the unwrap_or fallback of u64::try_from a usize length/count/charge. All supported Rust pointer widths are at most 64 bits, so conversion cannot fail and this fallback is unreachable.")]
                u64::MAX,
            ),
        )?;
        text.push_str(value);
        Ok(())
    }

    #[cfg(test)]
    async fn body_to_rtf(
        &mut self,
        body: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
    ) -> Result<VarBinding> {
        self.body_to_rtf_in(body, node, vars, None, None).await
    }

    #[expect(
        clippy::field_reassign_with_default,
        reason = "mutation-visible capture settings are asserted immediately after assignment"
    )]
    async fn body_to_rtf_in(
        &mut self,
        body: NodeHandle,
        node: NodeHandle,
        vars: &Vars,
        mode: Option<&str>,
        current_import_precedence: Option<i32>,
    ) -> Result<VarBinding> {
        self.drain_output().await?;
        let mut settings = OutputSettings::default();
        settings.method_specified = true;
        settings.omit_xml_declaration = true;
        debug_assert!(
            settings.method_specified && settings.omit_xml_declaration,
            "fragment capture must use an explicit method without an XML declaration"
        );
        let replacement = self.capture_writer(settings);
        let saved_out = mem::replace(&mut self.out, replacement);
        self.out.capture_nodes();
        self.out.capture_string_value();
        let saved_ns = mem::take(&mut self.out_ns);
        // A result-tree fragment is its own tree: element/comment/PI nodes are allowed even when
        // the RTF is being built inside xsl:attribute content.
        let saved = self.text_only_content.replace(false);
        let result = self
            .instantiate(
                body,
                node,
                mode,
                current_import_precedence,
                &mut vars.try_clone(&self.materialization)?,
            )
            .await;
        self.text_only_content.set(saved);
        let mut captured_writer = mem::replace(&mut self.out, saved_out);
        self.out_ns = saved_ns;
        result?;
        if let Some(error) = captured_writer.take_meter_error() {
            return Err(error);
        }
        // The writer accumulates the fragment's string value while recording its nodes.
        let value = captured_writer.take_string_value().unwrap_or_default();
        let ops = captured_writer.take_nodes();
        self.charge_work(u64::try_from(ops.len()).unwrap_or(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "A real usize operation-vector length always fits u64 on supported pointer widths, so this conversion fallback is unreachable.")]
            u64::MAX,
        ))?;
        // The body has already run once, including its messages, requests and host calls.
        // Scalar-only stylesheets discard the recorded operations without creating tree nodes.
        // Potential navigation, dynamic evaluation, node IDs or host inspection retain eager replay.
        let host = if self.materialize_fragments {
            Some(self.append_detached_fragment(&ops)?)
        } else {
            None
        };
        Ok(VarBinding::rtf(value, host))
    }

    fn text_content(instr: crate::xslt::stylesheet_document::SheetRef<'_>) -> String {
        let mut s = String::new();
        for c in instr.children() {
            // §7.2: xsl:text emits only its text (and CDATA) children; comment and PI children
            // are not character data and must be ignored.
            if matches!(c.kind(), NodeKind::Text | NodeKind::CData)
                && let Some(t) = c.stylesheet_text()
            {
                s.push_str(t);
            }
        }
        s
    }
}

fn shallow_copy_step(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    budget: &crate::xpath::MaterializationBudget,
) -> Result<ShallowCopyStep> {
    match node.kind() {
        NodeKind::Attribute => Ok(ShallowCopyStep::Attribute(
            node.display_name().unwrap_or_default(),
            budget.copy_string(node.string_value().as_ref())?,
            node.namespace_uri().map(ToString::to_string),
        )),
        NodeKind::Namespace => Ok(node
            .namespace_node_name()
            .filter(|name| !name.is_empty())
            .map_or(ShallowCopyStep::Ignore, |name| {
                ShallowCopyStep::Namespace(
                    CompactString::from(name),
                    CompactString::from(node.string_value().as_ref()),
                )
            })),
        kind => {
            debug_assert!(
                matches!(kind, NodeKind::DocumentType),
                "the frame-driven copy dispatcher handles every other node kind"
            );
            Ok(ShallowCopyStep::Ignore)
        }
    }
}

/// Whether a stylesheet text/CDATA node has an immediate text/CDATA sibling.
/// Adjacent character data forms one logical text node in the XSLT data model.
/// A whitespace-only run next to other character data is therefore significant, not stripped.
/// Examples include the spaces around `<![CDATA[..]]>`.
fn adjacent_to_character_data(node: crate::dom::NodeRef<'_, impl Navigator + ?Sized>) -> bool {
    let is_char_data = |n: Option<crate::dom::NodeRef<'_, _>>| {
        n.is_some_and(|s| matches!(s.kind(), NodeKind::Text | NodeKind::CData))
    };
    is_char_data(node.prev_sibling()) || is_char_data(node.next_sibling())
}

fn collect_variable_refs(s: &str, out: &mut BTreeSet<String>) {
    let mut chars = s.char_indices().peekable();
    let mut quote = None;
    while let Some((_, c)) = chars.next() {
        if let Some(q) = quote {
            // #[gamma::skip(cond.always_true, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '\'' | '"' => quote = Some(c),
            '$' => {
                let mut name = String::new();
                while let Some(&(_, nc)) = chars.peek() {
                    if nc == '_' || nc == '-' || nc == '.' || nc == ':' || nc.is_alphanumeric() {
                        name.push(nc);
                        // #[gamma::skip(stmt.delete_call, tag = "outofmem", reason = "The variable-name scanner must consume the peeked character or name grows without progress.")]
                        chars.next();
                    } else {
                        // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "A non-name character must end scanning; it remains unconsumed for the outer scanner.")]
                        break;
                    }
                }

                if !name.is_empty() {
                    out.insert(name);
                }
            }
            _ => {}
        }
    }
}

fn value_strings(
    value: &Value,
    doc: &(impl Navigator + ?Sized),
    budget: &crate::xpath::MaterializationBudget,
) -> Result<Vec<String>> {
    let count = match value {
        Value::Nodes(nodes) => nodes.len(),
        _ => 1,
    };
    budget.charge_repeated(mem::size_of::<String>(), count)?;
    match value {
        Value::Nodes(nodes) => nodes
            .iter()
            .map(|&node| budget.node_string(crate::dom::NodeRef::new(doc, node)))
            .collect(),
        other => Ok(vec![budget.string_value(other, doc)?]),
    }
}

#[cfg(test)]
mod test_resumable_transform {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use super::Workspace;
    use crate::Result;
    use crate::SyncCell;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::{Arity, Value};
    use crate::xslt::document_exchange::SharedExchange;
    use crate::xslt::{ExtensionFunction, ExtensionFunctions, Stylesheet, TransformationOptions};
    use alloc::boxed::Box;
    use alloc::collections::BTreeMap;
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::sync::Arc;
    use core::task::{Context, Poll, Waker};

    struct Counter(SyncCell<usize>);

    impl ExtensionFunctions for Counter {
        fn declarations(&self) -> &[ExtensionFunction<'_>] {
            &[ExtensionFunction {
                namespace: "urn:counter",
                local: "tick",
                arity: Arity::Exactly(0),
                id: 0,
            }]
        }

        fn call(
            &self,
            _: usize,
            _: &[Value],
            _: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
        ) -> Result<Option<Value>> {
            let next = self.0.get() + 1;
            self.0.set(next);
            Ok(Some(Value::Str(next.to_string())))
        }
    }

    async fn render(
        sheet: &Stylesheet,
        options: &TransformationOptions<'_>,
        source: Document,
        exchange: SharedExchange,
    ) -> Result<String> {
        let mut tx = sheet
            .prepare_transform(Workspace::Owned(source), options, BTreeMap::new(), exchange)
            .await?;
        let root = tx.source().root_handle();
        tx.apply_templates_to(root, None, None, &mut crate::xslt::helpers::Vars::new())
            .await?;
        tx.out.finish_checked()
    }

    fn stylesheet(body: &str) -> Stylesheet {
        crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0"
             xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
             xmlns:c="urn:counter" xmlns:dyn="http://exslt.org/dynamic">
           <xsl:output method="text"/>{body}
           </xsl:stylesheet>"#
        ))
        .unwrap()
    }

    fn answer(exchange: &SharedExchange, location: &str, xml: Option<&str>) {
        let mut state = exchange.borrow_mut();
        assert_eq!(state.location.take().as_deref(), Some(location));
        assert!(state.answer.is_none());
        state.answer = Some(Ok(xml.map(|xml| {
            Arc::new(Document::parse(StringEventReader::from_str(xml)).unwrap())
                as crate::xslt::stylesheet_document::OwnedNavigator
        })));
    }

    #[test]
    fn secondary_byte_budget_charges_empty_nodes_at_the_exact_boundary() {
        let sheet = stylesheet(
            r#"<xsl:template match="/"><xsl:value-of select="count(document('budget')/r)"/></xsl:template>"#,
        );
        // The root's implicit xml namespace contributes 1 + 3 + 36 bytes.
        for (limit, xml, accepted) in [
            (43, "<r/>", true),
            (43, "<r><!----></r>", false),
            (44, "<r><!----></r>", true),
        ] {
            let options = TransformationOptions::new().with_max_secondary_tree_bytes(limit);
            let exchange = SharedExchange::default();
            let mut future = Box::pin(render(
                &sheet,
                &options,
                Document::parse(StringEventReader::from_str("<source/>")).unwrap(),
                Arc::clone(&exchange),
            ));
            let mut context = Context::from_waker(Waker::noop());
            assert!(future.as_mut().poll(&mut context).is_pending());
            answer(&exchange, "budget", Some(xml));
            let Poll::Ready(result) = future.as_mut().poll(&mut context) else {
                panic!("budget document was already supplied");
            };
            if accepted {
                assert_eq!(result.unwrap(), "1");
            } else {
                assert_eq!(
                    result.unwrap_err().context(),
                    Some("XSLT secondary document byte limit exceeded")
                );
            }
        }
    }

    #[test]
    fn conflicting_included_globals_fail_before_requesting_documents() {
        let include = |location: &str| {
            (location == "included").then(|| {
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                 <xsl:param name="conflict" select="'included'"/>
               </xsl:stylesheet>"#
                    .into()
            })
        };
        let sheet = crate::xslt::test_support::compile_with_loader(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:param name="conflict" select="document('must-not-request')"/>
             <xsl:include href="included"/>
           </xsl:stylesheet>"#,
            &crate::xslt::StylesheetOptions::new(),
            &crate::xslt::test_support::resolver(&include),
        );
        let error = match sheet {
            Err(error) => error,
            Ok(sheet) => {
                let options = TransformationOptions::new();
                let exchange = SharedExchange::default();
                let mut future = Box::pin(render(
                    &sheet,
                    &options,
                    Document::parse(StringEventReader::from_str("<source/>")).unwrap(),
                    Arc::clone(&exchange),
                ));
                let mut context = Context::from_waker(Waker::noop());
                match future.as_mut().poll(&mut context) {
                    Poll::Ready(Err(error)) => {
                        assert!(exchange.borrow_mut().location.is_none());
                        error
                    }
                    _ => panic!("conflicting globals must fail before evaluating their defaults"),
                }
            }
        };
        assert_eq!(
            error.context(),
            Some("duplicate variable/param binding in the same scope")
        );
    }

    #[test]
    fn boolean_instruction_tests_keep_lazy_effectful_predicates() {
        let sheet = stylesheet(
            r#"<xsl:template match="/">
             <xsl:if test="/source/item[c:tick() = '1' and document('predicate')/value]">
               <xsl:value-of select="document('value')/value"/>
             </xsl:if>
           </xsl:template>"#,
        );
        let host = Counter(SyncCell::new(0));
        let options = TransformationOptions::new().with_functions(&host);
        let exchange = SharedExchange::default();
        let mut future = Box::pin(render(
            &sheet,
            &options,
            Document::parse(StringEventReader::from_str(
                "<source><item/><item/><item/></source>",
            ))
            .unwrap(),
            Arc::clone(&exchange),
        ));
        let mut context = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert_eq!(host.0.get(), 1);
        answer(&exchange, "predicate", Some("<value>yes</value>"));
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert_eq!(host.0.get(), 1);
        answer(&exchange, "value", Some("<value>selected</value>"));
        match future.as_mut().poll(&mut context) {
            Poll::Ready(result) => assert_eq!(result.unwrap(), "selected"),
            Poll::Pending => panic!("boolean continuation's document was already supplied"),
        }
        assert_eq!(host.0.get(), 1);
    }

    #[test]
    fn lazy_boolean_predicates_keep_position_size_and_numeric_matching() {
        for (test, calls) in [
            ("/source/item[position() = last() and c:tick() = '1']", 1),
            (
                "/source/item[position() >= 2][c:tick() = '1' and position() = 1 and last() = 2]",
                1,
            ),
            ("/source/item[c:tick() = '1'][last() = 1]", 3),
            ("/source/item[number(c:tick())]", 1),
            ("/source/item[c:tick() = '2']/child", 2),
        ] {
            let sheet = stylesheet(&format!(
                r#"<xsl:template match="/"><xsl:if test="{test}">selected</xsl:if></xsl:template>"#,
            ));
            let host = Counter(SyncCell::new(0));
            let options = TransformationOptions::new().with_functions(&host);
            let exchange = SharedExchange::default();
            let mut future = Box::pin(render(
                &sheet,
                &options,
                Document::parse(StringEventReader::from_str(
                    "<source><item/><item><child/></item><item/></source>",
                ))
                .unwrap(),
                exchange,
            ));
            let mut context = Context::from_waker(Waker::noop());
            match future.as_mut().poll(&mut context) {
                Poll::Ready(result) => assert_eq!(result.unwrap(), "selected", "{test}"),
                Poll::Pending => panic!("predicate did not request a document"),
            }
            assert_eq!(host.0.get(), calls, "{test}");
        }
    }

    #[test]
    fn folded_documents_retain_typed_ids_and_unparsed_entity_metadata() {
        let sheet = stylesheet(
            r#"<xsl:template match="/">
             <xsl:for-each select="document('metadata')/doc">
               <xsl:value-of select="id('secondary')"/>
               <xsl:value-of select="unparsed-entity-uri('logo')"/>
             </xsl:for-each>
           </xsl:template>"#,
        );
        let options = TransformationOptions::new();
        let exchange = SharedExchange::default();
        let mut future = Box::pin(render(
            &sheet,
            &options,
            Document::parse(StringEventReader::from_str("<source/>")).unwrap(),
            Arc::clone(&exchange),
        ));
        let mut context = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut context).is_pending());
        answer(
            &exchange,
            "metadata",
            Some(
                r#"<!DOCTYPE doc [
                <!ATTLIST item token ID #IMPLIED>
                <!NOTATION image SYSTEM "image/gif">
                <!ENTITY logo SYSTEM "https://example.invalid/logo.gif" NDATA image>
              ]><doc><item token="secondary">value</item></doc>"#,
            ),
        );
        match future.as_mut().poll(&mut context) {
            Poll::Ready(result) => {
                assert_eq!(result.unwrap(), "valuehttps://example.invalid/logo.gif");
            }
            Poll::Pending => panic!("metadata navigator was already supplied"),
        }
    }

    #[test]
    fn nested_documents_suspend_instruction_and_host_effects_without_replay() {
        let sheet = stylesheet(
            r#"<xsl:template match="/">
             <xsl:message>once</xsl:message>
             <xsl:value-of select="concat(c:tick(), document(concat('dir/', document('index')/index/@href))/entry, c:tick())"/>
           </xsl:template>"#,
        );
        let host = Counter(SyncCell::new(0));
        let options = TransformationOptions::new().with_functions(&host);
        let exchange = SharedExchange::default();
        let mut future = Box::pin(render(
            &sheet,
            &options,
            Document::parse(StringEventReader::from_str("<source/>")).unwrap(),
            Arc::clone(&exchange),
        ));
        let mut context = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert_eq!(host.0.get(), 0);
        assert_eq!(
            exchange.borrow_mut().output.take(),
            Some(crate::xslt::TransformationItem::Message("once".into()))
        );
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert_eq!(host.0.get(), 1);
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert_eq!(host.0.get(), 1);
        answer(&exchange, "index", Some("<index href='entry.xml'/>"));
        assert!(future.as_mut().poll(&mut context).is_pending());
        assert_eq!(host.0.get(), 1);
        assert!(exchange.borrow_mut().output.is_none());
        answer(&exchange, "dir/entry.xml", Some("<entry>value</entry>"));
        match future.as_mut().poll(&mut context) {
            Poll::Ready(result) => assert_eq!(result.unwrap(), "1value2"),
            Poll::Pending => panic!("all requested documents were supplied"),
        }
        assert_eq!(host.0.get(), 2);
    }

    #[test]
    fn effectful_engine_paths_resume_their_original_continuations() {
        for (body, expected) in [
            (
                r#"<xsl:variable name="v" select="document('data')/r"/><xsl:template match="/"><xsl:value-of select="$v"/></xsl:template>"#,
                "7",
            ),
            (
                r#"<xsl:template match="/"><xsl:variable name="v"><xsl:value-of select="document('data')/r"/></xsl:variable><xsl:value-of select="$v"/></xsl:template>"#,
                "7",
            ),
            (
                r#"<xsl:template match="/"><xsl:for-each select="s/n"><xsl:sort select="document('data')/r"/><xsl:value-of select="@id"/></xsl:for-each></xsl:template>"#,
                "ab",
            ),
            (
                r#"<xsl:template match="/"><out a="{document('data')/r}"><xsl:number value="document('data')/r"/></out></xsl:template>"#,
                "7",
            ),
            (
                r#"<xsl:key name="k" match="n" use="document('data')/r"/><xsl:template match="/"><xsl:value-of select="count(key('k', '7'))"/></xsl:template>"#,
                "2",
            ),
            (
                r#"<xsl:template match="/"><xsl:value-of select="dyn:evaluate(&quot;document('data')/r&quot;)"/></xsl:template>"#,
                "7",
            ),
        ] {
            let sheet = stylesheet(body);
            let exchange = SharedExchange::default();
            let options = TransformationOptions::new();
            let mut future = Box::pin(render(
                &sheet,
                &options,
                Document::parse(StringEventReader::from_str("<s><n id='a'/><n id='b'/></s>"))
                    .unwrap(),
                Arc::clone(&exchange),
            ));
            let mut context = Context::from_waker(Waker::noop());
            assert!(future.as_mut().poll(&mut context).is_pending(), "{body}");
            answer(&exchange, "data", Some("<r>7</r>"));
            match future.as_mut().poll(&mut context) {
                Poll::Ready(result) => assert_eq!(result.unwrap(), expected, "{body}"),
                Poll::Pending => panic!("unexpected repeated request in {body}"),
            }
        }
    }

    #[test]
    fn unavailable_documents_are_cached_and_explicit_failures_propagate() {
        let sheet = stylesheet(
            r#"<xsl:template match="/"><xsl:value-of select="concat(count(document('missing')), count(document('missing')))"/></xsl:template>"#,
        );
        let options = TransformationOptions::new();
        let exchange = SharedExchange::default();
        let mut future = Box::pin(render(
            &sheet,
            &options,
            Document::parse(StringEventReader::from_str("<s/>")).unwrap(),
            Arc::clone(&exchange),
        ));
        let mut context = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut context).is_pending());
        answer(&exchange, "missing", None);
        match future.as_mut().poll(&mut context) {
            Poll::Ready(result) => assert_eq!(result.unwrap(), "00"),
            Poll::Pending => panic!("an unavailable URI must not be requested twice"),
        }

        let sheet = stylesheet(
            r#"<xsl:template match="/"><xsl:value-of select="dyn:evaluate(&quot;document('failed')&quot;)"/></xsl:template>"#,
        );
        let exchange = SharedExchange::default();
        let mut future = Box::pin(render(
            &sheet,
            &options,
            Document::parse(StringEventReader::from_str("<s/>")).unwrap(),
            Arc::clone(&exchange),
        ));
        assert!(future.as_mut().poll(&mut context).is_pending());
        exchange.borrow_mut().location.take();
        exchange.borrow_mut().answer =
            Some(Err(crate::Error::well_formedness(crate::Position::START)
                .with_context("explicit document failure")));
        match future.as_mut().poll(&mut context) {
            Poll::Ready(result) => assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("explicit document failure")
            ),
            Poll::Pending => panic!("an explicit failure must terminate the original continuation"),
        }
    }

    #[test]
    fn owned_workspace_dispatches_user_templates_to_node_set_fragments() {
        let sheet = stylesheet(
            r#"<xsl:template match="/" xmlns:exsl="http://exslt.org/common">
             <xsl:variable name="f"><item>a</item><item>b</item></xsl:variable>
             <xsl:apply-templates select="exsl:node-set($f)/*"/>
           </xsl:template>
           <xsl:template match="*[2]">x</xsl:template>"#,
        );
        let options = TransformationOptions::default();
        let mut future = Box::pin(render(
            &sheet,
            &options,
            Document::parse(StringEventReader::from_str("<doc/>")).unwrap(),
            SharedExchange::default(),
        ));
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(result) => assert_eq!(result.unwrap(), "ax"),
            Poll::Pending => panic!("the transform requests no document"),
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
mod tests {
    use super::*;
    use crate::stream::adapters::StringEventReader;
    use crate::xslt::decimal_format::DecimalFormat;
    use crate::xslt::key_decl::KeyDecl;
    use crate::xslt::test_support::collected::CollectTransform as _;
    use core::error;
    use core::fmt;
    use core::ptr;
    use core::task;

    #[test]
    fn direct_attributes_borrow_inline_text_and_charge_long_text_only_once() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"/></xsl:stylesheet>"#
        ))
        .unwrap();
        for size in [0, 5, 512, 513, 8_192] {
            let text = "x".repeat(size);
            let source =
                Document::parse(StringEventReader::from_str(&format!("<r value='{text}'/>")))
                    .unwrap();
            let tx = new_tx(&sheet, &source, &BTreeMap::new());
            let node = tx
                .workspace
                .root()
                .child_elements()
                .next()
                .unwrap()
                .as_node()
                .handle();
            let direct = DirectSelect::Attribute("value".into());
            let budget = crate::xpath::MaterializationBudget::new(size);
            let value = direct_value_text(&tx.workspace, &budget, node, &direct).unwrap();
            assert_eq!(value, text);
            assert_eq!(budget.remaining(), 0);
            assert_eq!(matches!(value, Cow::Borrowed(_)), size <= 512);
            if size > 0 {
                let budget = crate::xpath::MaterializationBudget::new(size - 1);
                assert_eq!(
                    direct_value_text(&tx.workspace, &budget, node, &direct)
                        .unwrap_err()
                        .category(),
                    crate::ErrorCategory::ResourceLimit
                );
            }
            let budget = crate::xpath::MaterializationBudget::new(0);
            assert!(matches!(
                direct_value_text(
                    &tx.workspace,
                    &budget,
                    node,
                    &DirectSelect::Attribute("missing".into()),
                )
                .unwrap(),
                Cow::Borrowed("")
            ));
        }
    }

    #[test]
    fn repeated_template_parameters_do_not_exhaust_materialization_by_copying() {
        let payload = "x".repeat(32_768);
        let stylesheet = format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"/>
            <xsl:variable name="blob" select="'{payload}'"/>
            <xsl:template match="/"><out>
              <xsl:apply-templates select="r/item">
                <xsl:with-param name="p" select="$blob"/>
              </xsl:apply-templates>
            </out></xsl:template>
            <xsl:template match="item"><xsl:param name="p"/>
              <xsl:value-of select="string-length($p)"/>
            </xsl:template></xsl:stylesheet>"#
        );
        let sheet = crate::xslt::test_support::compile(&stylesheet).unwrap();
        let source = Document::parse(StringEventReader::from_str(&format!(
            "<r>{}</r>",
            "<item/>".repeat(2_000)
        )))
        .unwrap();
        let output = sheet
            .collect_transform_with_options(
                &source,
                &TransformationOptions::new().without_work_limit(),
            )
            .expect("the default materialization cap covers real copies")
            .into_output();
        assert_eq!(
            output,
            format!("<out xmlns:p=\"urn:p\">{}</out>", "32768".repeat(2_000))
        );
    }

    #[test]
    fn sorted_calls_without_with_params_keep_template_defaults() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"/>
            <xsl:template match="/"><out>
              <xsl:apply-templates select="r/item">
                <xsl:sort select="@id" data-type="number"/>
              </xsl:apply-templates>
            </out></xsl:template>
            <xsl:template match="item"><xsl:param name="p" select="'default'"/>
              <n><xsl:value-of select="@id"/>:<xsl:value-of select="$p"/></n>
            </xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<r><item id='2'/><item id='1'/></r>",
        ))
        .unwrap();
        assert_eq!(
            sheet.collect_transform(&source).unwrap().into_output(),
            "<out xmlns:p=\"urn:p\"><n>1:default</n><n>2:default</n></out>"
        );
    }
    use crate::xslt::transformation_options::TransformationOptions;

    std::thread_local! {
        static MESSAGES: RefCell<BTreeMap<usize, Vec<String>>> = const { RefCell::new(BTreeMap::new()) };
    }

    fn messages(tx: &Transform<'_, '_>) -> Vec<String> {
        MESSAGES.with(|messages| {
            messages
                .borrow()
                .get(&(Arc::as_ptr(&tx.documents) as usize))
                .cloned()
                .unwrap_or_default()
        })
    }

    fn record_item(exchange: &SharedExchange) -> bool {
        let item = exchange.borrow_mut().output.take();
        if let Some(item) = item {
            if let crate::xslt::TransformationItem::Message(message) = item {
                MESSAGES.with(|messages| {
                    messages
                        .borrow_mut()
                        .entry(Arc::as_ptr(exchange) as usize)
                        .or_default()
                        .push(message);
                });
            }
            true
        } else {
            false
        }
    }

    macro_rules! ready {
        ($tx:ident, $future:expr) => {{
            let exchange = Arc::clone(&$tx.documents);
            resolve($future, &exchange, &|_| {
                panic!("unexpected document request")
            })
        }};
    }

    fn resolve<F: Future>(
        future: F,
        exchange: &SharedExchange,
        load: &dyn Fn(&str) -> Option<String>,
    ) -> F::Output {
        let mut future = Box::pin(future);
        let mut context = task::Context::from_waker(task::Waker::noop());
        loop {
            match future.as_mut().poll(&mut context) {
                task::Poll::Ready(output) => return output,
                task::Poll::Pending => {
                    if record_item(exchange) {
                        continue;
                    }
                    let uri = exchange
                        .borrow_mut()
                        .location
                        .take()
                        .expect("document request");
                    let answer = load(&uri).map(|xml| {
                        Arc::new(Document::parse(StringEventReader::from_str(&xml)).unwrap())
                            as crate::xslt::stylesheet_document::OwnedNavigator
                    });
                    exchange.borrow_mut().answer = Some(Ok(answer));
                }
            }
        }
    }

    fn evaluate_document(
        tx: &mut Transform<'_, '_>,
        node: NodeHandle,
        expression: &str,
        vars: &Vars,
        owner: Option<NodeHandle>,
        load: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Value> {
        let exchange = Arc::clone(&tx.documents);
        resolve(
            tx.eval_value(node, expression, vars, owner),
            &exchange,
            load,
        )
    }

    fn step_documents<'m, 's: 'm>(
        frames: &mut ContentFrames<'m>,
        tx: &mut Transform<'s, '_>,
        load: &dyn Fn(&str) -> Option<String>,
    ) -> Result<bool> {
        let exchange = Arc::clone(&tx.documents);
        resolve(frames.step(tx), &exchange, load).map(|progress| progress.is_pending())
    }

    const HEADER: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p">"#;

    mod survivor_tests {
        include!("transform/survivor_tests.rs");
    }

    mod final_survivors {
        include!("transform/final_survivor_tests.rs");
    }
    mod late_survivors {
        include!("transform/late_survivor_tests.rs");
    }

    #[test]
    fn streamed_text_frames_preserve_unicode_cdata_and_escaping_at_chunk_boundaries() {
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        for cdata in [false, true] {
            let declaration = if cdata {
                r#" cdata-section-elements="out""#
            } else {
                ""
            };
            let sheet = crate::xslt::test_support::compile(format!(
                r#"{HEADER}<xsl:output omit-xml-declaration="yes"{declaration}/><xsl:template match="/"/></xsl:stylesheet>"#
            )).unwrap();
            for value in [
                format!("{}😀{}", "a".repeat(511), "b".repeat(520)),
                format!("{}名]>{}", "a".repeat(508), "é".repeat(300)),
                format!("{}]]>{}", "a".repeat(511), "b".repeat(520)),
                format!("{}]]", "<&>".repeat(180)),
            ] {
                let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
                tx.out.start_element("out");
                let mut frames = ContentFrames::new(Vars::new());
                frames.push_text(&mut tx, value.clone(), true).unwrap();
                let mut completed = false;
                for _ in 0..16 {
                    if !ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
                        completed = true;
                        break;
                    }
                }
                assert!(completed, "text frame did not make bounded progress");
                tx.out.end_element("out");
                let output = tx.out.finish();
                let document = Document::parse(StringEventReader::from_str(&output))
                    .expect("chunk boundaries must preserve well-formed XML");
                assert_eq!(
                    document
                        .document_element()
                        .unwrap()
                        .as_node()
                        .string_value(),
                    value
                );
            }
        }
    }

    #[test]
    fn streamed_markup_frames_preserve_multibyte_names_and_data() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"/></xsl:stylesheet>"#
        )).unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let comment = format!("{}名{}", "c".repeat(511), "é".repeat(300));
        let target = format!("t{}名{}", "p".repeat(510), "é".repeat(200));
        let data = format!("{}😀{}", "d".repeat(511), "z".repeat(520));
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.out.start_element("out");
        let mut frames = ContentFrames::new(Vars::new());
        frames.push_comment(&mut tx, comment.clone()).unwrap();
        for _ in 0..16 {
            if !ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
                break;
            }
        }
        assert!(frames.current.is_none(), "comment must complete");
        frames
            .push_pi(&mut tx, target.clone(), data.clone())
            .unwrap();
        for _ in 0..16 {
            if !ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
                break;
            }
        }
        assert!(frames.current.is_none(), "PI must complete");
        tx.out.end_element("out");
        let output = tx.out.finish();
        assert_eq!(
            output,
            format!("<out><!--{comment}--><?{target} {data}?></out>")
        );
        Document::parse(StringEventReader::from_str(&output))
            .expect("chunked markup remains well formed");
    }

    #[test]
    fn each_content_instruction_charges_one_work_unit_and_propagates_rejection() {
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        for body in [
            "literal text",
            "<!--ignored-->",
            "<xsl:text>text</xsl:text>",
            "<xsl:comment>comment</xsl:comment>",
            r#"<xsl:processing-instruction name="p">data</xsl:processing-instruction>"#,
            "<xsl:number/>",
            r#"<xsl:if test="true()"/>"#,
            r#"<xsl:choose><xsl:when test="true()"/></xsl:choose>"#,
            r#"<xsl:call-template name="named"/>"#,
            r#"<xsl:for-each select="r"/>"#,
            "<xsl:apply-templates/>",
            "<xsl:apply-imports/>",
            r#"<xsl:copy-of select="r"/>"#,
            r#"<xsl:element name="out"/>"#,
            "<xsl:copy/>",
            "<xsl:message>message</xsl:message>",
            "<literal/>",
            r#"<ext:unknown xmlns:ext="urn:ext" xsl:extension-element-prefixes="ext"><xsl:fallback/></ext:unknown>"#,
        ] {
            let sheet = crate::xslt::test_support::compile(format!(
                r#"{HEADER}<xsl:template match="/">{body}</xsl:template><xsl:template name="named"/></xsl:stylesheet>"#
            )).unwrap();
            let charged = crate::SyncCell::new(None);
            let meter = |units| {
                charged.set(Some(units));
                Err(Error::resource_limit(Position::START).with_context("instruction rejected"))
            };
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            let template = sheet
                .templates
                .iter()
                .find(|template| template.pattern.as_ref() == "/")
                .unwrap();
            let root = tx.workspace.root_handle();
            let mut frames = ContentFrames::new(Vars::new());
            frames
                .push(&mut tx, template.body, root, None, Some(0), None)
                .unwrap();
            tx.work_meter = Some(&meter);
            let error = ready!(tx, frames.step(&mut tx)).expect_err(body);
            assert_eq!(error.context(), Some("instruction rejected"), "{body}");
            assert_eq!(charged.get(), Some(1), "{body}");
            frames.unwind(&mut tx);
            assert_eq!(tx.depth, 0);
        }
    }

    #[test]
    fn numeric_value_of_reserves_its_formatting_allowance_at_the_exact_boundary() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:value-of select="42"/></xsl:template></xsl:stylesheet>"#
        )).unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let instruction = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("value-of"))
            .unwrap();
        let Instr::ValueOf { select, .. } = sheet.classify_instr(instruction) else {
            unreachable!()
        };
        for limit in [326, 327, 328] {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            let root = tx.workspace.root_handle();
            ready!(
                tx,
                tx.eval_operand_value(root, select, &Vars::new(), Some(instruction.handle()))
            )
            .unwrap();
            let mut frames = ContentFrames::new(Vars::new());
            frames
                .push(&mut tx, sheet.templates[0].body, root, None, None, None)
                .unwrap();
            tx.materialization = crate::xpath::MaterializationBudget::new(limit);
            let result = ready!(tx, frames.step(&mut tx));
            if limit < 327 {
                assert_eq!(
                    result
                        .expect_err("numeric materialization limit")
                        .category(),
                    crate::ErrorCategory::ResourceLimit
                );
            } else {
                result.unwrap();
                assert_eq!(tx.materialization.remaining(), limit - 327);
                assert_eq!(tx.out.finish(), "42");
            }
        }
    }

    #[test]
    fn shared_secondary_documents_keep_each_folded_roots_location_and_metadata() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"/></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<primary/>")).unwrap();
        let shared = Arc::new(
            Document::parse(StringEventReader::from_str(
                r#"<!DOCTYPE r [
                    <!NOTATION binary SYSTEM "application/octet-stream">
                    <!ENTITY asset SYSTEM "asset.bin" NDATA binary>
                ]><r><item xml:id="same"/></r>"#,
            ))
            .unwrap(),
        );
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let first = tx.workspace.append_document(shared.as_ref()).unwrap();
        let second = tx.workspace.append_document(shared.as_ref()).unwrap();
        let shared: OwnedNavigator = shared;
        tx.remember_folded_document(Arc::clone(&shared), first, "first/data.xml".into());
        tx.remember_folded_document(shared, second, "second/data.xml".into());
        let mut found = Vec::new();
        for (root, location) in [(first, "first/data.xml"), (second, "second/data.xml")] {
            let context = NodeRef::new(tx.source().as_navigator(), root);
            assert_eq!(tx.document_base(context), location);
            let item = tx
                .source()
                .cursor_descendants(root)
                .find(|&node| tx.source().local_name(node) == Some("item"))
                .unwrap();
            assert_eq!(tx.document_id(context, "same"), Some(item));
            assert_eq!(tx.document_id(context, "missing"), None);
            assert_eq!(
                tx.document_entity_uri(context, "asset").as_deref(),
                Some("asset.bin")
            );
            assert_eq!(tx.document_entity_uri(context, "missing"), None);
            found.push(item);
        }
        assert_ne!(found[0], found[1]);
        let primary = NodeRef::new(tx.source().as_navigator(), tx.workspace.root_handle());
        assert_eq!(tx.document_base(primary), "");
        assert_eq!(tx.document_id(primary, "same"), None);
    }

    #[test]
    fn sibling_numbering_resets_at_matching_cached_and_evaluated_boundaries() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/">
          <xsl:number count="i" from="reset"/>
          <xsl:number count="i" from="reset[@yes='1']"/>
        </xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<r><i/><reset yes='1'/><i/><i/></r>",
        ))
        .unwrap();
        let instructions: Vec<_> = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .filter(|&node| sheet.doc.local_name(node) == Some("number"))
            .collect();
        assert_eq!(instructions.len(), 2);
        let targets: Vec<_> = source
            .cursor_descendants(source.root_handle().as_node())
            .filter(|&node| source.local_name(node) == Some("i"))
            .collect();
        let params = BTreeMap::new();
        let mut transform = new_tx(&sheet, &source, &params);
        for (instruction, from) in instructions.into_iter().zip(["reset", "reset[@yes='1']"]) {
            for (&target, expected) in targets.iter().zip([1, 1, 2]) {
                assert_eq!(
                    ready!(
                        transform,
                        transform.sibling_position(instruction, target, Some("i"), Some(from),)
                    )
                    .unwrap(),
                    expected
                );
            }
        }
    }

    #[test]
    fn processing_dec11_global_binding_scan_continues_after_a_local() {
        let sheet = crate::xslt::test_support::compile(format!(
            "{HEADER}<xsl:variable name='z_later' select='2'/>\
             <xsl:template match='/'/></xsl:stylesheet>"
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.globals = Vars::new();
        tx.base_ctx = None;
        tx.global_state = Some(BTreeMap::new());
        let mut locals = Vars::new();
        locals.insert("a_local".into(), Value::Num(1.0));
        let expression = tx.compiled("$z_later + $a_local").unwrap();
        assert_eq!(expression.variable_references(), ["a_local", "z_later"]);
        assert!(!tx.globals.contains_key("z_later"));
        ready!(tx, tx.ensure_global_bindings(&expression, &locals, None)).unwrap();
        assert_eq!(tx.globals.get("z_later"), Some(&Value::Num(2.0)));
        assert!(!tx.globals.contains_key("a_local"));
    }

    #[test]
    fn variable_free_context_does_not_retain_global_payload_and_pattern_errors_propagate() {
        let sheet = crate::xslt::test_support::compile(format!(
            "{HEADER}<xsl:variable name='global' select=\"'payload'\"/>\
             <xsl:template match='r'/></xsl:stylesheet>"
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.globals
            .insert("large".into(), Value::Str("retained-data".repeat(4096)));
        let pure = tx.compiled("1 + 2").unwrap();
        let read = tx.compiled("$large").unwrap();
        let shared = tx
            .globals
            .get_binding("large")
            .unwrap()
            .charged_shared_value();
        let before = Arc::strong_count(&shared);
        let unbound = tx.fresh_eval_ctx(&pure, None, &Vars::new()).unwrap();
        assert!(unbound.variable("large").is_none());
        assert_eq!(Arc::strong_count(&shared), before);
        let bound = tx.fresh_eval_ctx(&read, None, &Vars::new()).unwrap();
        assert!(ptr::eq(bound.variable("large").unwrap(), shared.as_ref()));
        assert!(Arc::strong_count(&shared) > before);
        drop(bound);
        assert_eq!(Arc::strong_count(&shared), before);
        assert_eq!(
            ready!(tx, tx.eval_pattern_rooted("r", None, None))
                .unwrap()
                .len(),
            1
        );
        assert!(tx.global_state.is_none());
        tx.materialization = crate::xpath::MaterializationBudget::new(0);
        let error = ready!(tx, tx.eval_pattern_rooted("r", None, None)).unwrap_err();
        assert_eq!(
            error.context(),
            Some("XPath materialization budget exceeded")
        );
    }

    #[test]
    fn sort_storage_policy_errors_propagate_at_count_first_and_later_reservations() {
        let sheet = crate::xslt::test_support::compile(format!(
            "{HEADER}<xsl:template match='/'><xsl:for-each select='r/i'>\
             <xsl:sort select='@n' data-type='number'/></xsl:for-each>\
             </xsl:template></xsl:stylesheet>"
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(&format!(
            "<r>{}</r>",
            "<i n='1'/>".repeat(4097)
        )))
        .unwrap();
        let instruction = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("for-each"))
            .unwrap()
            .handle();
        let nodes: Vec<_> = source
            .root()
            .as_node()
            .descendants()
            .filter(|node| node.local_name() == Some("i"))
            .map(crate::dom::NodeRef::handle)
            .collect();
        for (count_limit, reservations, expected) in [
            (4096, usize::MAX, "XSLT sort key count overflow"),
            (usize::MAX, 4095, "XSLT sort key reservation limit"),
            (usize::MAX, 4096, "XSLT sort key reservation limit"),
        ] {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.sort_key_limit = count_limit;
            tx.sort_reservation_limit = reservations;
            let root = tx.source().root_handle();
            let error = ready!(
                tx,
                tx.sort_nodes(instruction, root, nodes.clone(), &Vars::new())
            )
            .unwrap_err();
            assert_eq!(error.context(), Some(expected));
            assert_eq!((tx.ctx_position, tx.ctx_size), (1, 1));
        }
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.sort_key_limit = 4097;
        tx.sort_reservation_limit = 4097;
        let root = tx.source().root_handle();
        assert_eq!(
            ready!(
                tx,
                tx.sort_nodes(instruction, root, nodes.clone(), &Vars::new())
            )
            .unwrap(),
            nodes
        );
    }

    #[test]
    fn computed_text_sort_propagates_its_final_casefold_retention_failure() {
        let sheet = crate::xslt::test_support::compile(format!(
            "{HEADER}<xsl:template match='/'><xsl:for-each select='r/i'>\
             <xsl:sort select=\"concat(@n, 'Z')\"/></xsl:for-each>\
             </xsl:template></xsl:stylesheet>"
        ))
        .unwrap();
        let source =
            Document::parse(StringEventReader::from_str("<r><i n='B'/><i n='A'/></r>")).unwrap();
        let instruction = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("for-each"))
            .unwrap()
            .handle();
        let nodes: Vec<_> = source
            .root()
            .as_node()
            .descendants()
            .filter(|node| node.local_name() == Some("i"))
            .map(crate::dom::NodeRef::handle)
            .collect();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(usize::MAX);
        let root = tx.source().root_handle();
        assert_eq!(
            ready!(
                tx,
                tx.sort_nodes(instruction, root, nodes.clone(), &Vars::new())
            )
            .unwrap(),
            [nodes[1], nodes[0]]
        );
        let used = usize::MAX - tx.materialization.remaining();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(used - 1);
        let root = tx.source().root_handle();
        let error = ready!(tx, tx.sort_nodes(instruction, root, nodes, &Vars::new())).unwrap_err();
        assert_eq!(
            error.context(),
            Some("XPath materialization budget exceeded")
        );
    }

    pub(super) fn new_tx<'a, 'r>(
        sheet: &'a Stylesheet,
        source: &'a Document,
        params: &BTreeMap<String, String>,
    ) -> Transform<'a, 'r> {
        let mut node_index = NodeIndex::default();
        for (i, t) in sheet.templates.iter().enumerate() {
            if t.pattern.contains("key(") {
                continue;
            }
            let set = sheet
                .eval_pattern(
                    source,
                    &t.pattern,
                    Some(crate::dom::NodeRef::new(sheet.doc.as_ref(), t.body)),
                    &Vars::new(),
                )
                .unwrap();
            for node in set {
                node_index.entry(source.node_ordinal(node)).push(i as u32);
            }
        }
        let workspace = CompositeNavigator::new(source, false).unwrap();
        let root = crate::dom::LegacyNavigator::root_handle(&workspace);
        let mut tx = Transform {
            sheet,
            sort_key_limit: usize::MAX,
            sort_reservation_limit: usize::MAX,
            workspace: Workspace::Borrowed(Box::new(workspace)),
            documents: SharedExchange::default(),
            secondary_usage: (0, 0),
            secondary_limits: (128, 16 * 1024 * 1024),
            unavailable_docs: BTreeSet::new(),
            node_index,
            key_indexes: RefCell::new(BTreeMap::new()),
            resolved_key_names: RefCell::new(BTreeMap::new()),
            external_artifacts: RefCell::new(BTreeMap::new()),
            workspace_docs: BTreeMap::new(),
            key_error: RefCell::new(None),
            out: ResultWriter::with_settings(sheet.output.as_ref().clone()),
            work_meter: None,
            default_remaining: None,
            materialization: crate::xpath::MaterializationBudget::default(),
            materialize_fragments: true,
            lazy_name_dispatch: false,
            native_template_names: NativeTemplateNames::default(),
            unindexed_fragments: BTreeSet::new(),
            rtf_doe_nodes: BTreeSet::new(),
            globals: Vars::new(),
            global_state: None,
            global_binding_ctx: None,
            global_binding_depth: None,
            ctx_position: 1,
            ctx_size: 1,
            current_node: Cell::new(root),
            current_owner: Cell::new(None),
            scope_start: Cell::new(0),
            text_only_content: Cell::new(false),
            no_attr_target: Cell::new(false),
            out_ns: OutputNamespaces::default(),
            xpath_cache: RefCell::new(BTreeMap::new()),
            bound_slots: RefCell::new(Vec::new()),
            function_registry: Transform::function_registry(sheet, None).unwrap(),
            base_ctx: None,
            owner_ctx: LockCell::new(BTreeMap::new()),
            avt_cache: RefCell::new(BTreeMap::new()),
            number_picture_cache: RefCell::new(NumberPictureCache::default()),
            number_cache: RefCell::new(NumberCache::default()),
            xml_space_cache: RefCell::new(Vec::new()),
            host_params: Arc::new(params.clone()),
            host_functions: None,
            depth: 0,
        };
        MESSAGES.with(|messages| {
            messages
                .borrow_mut()
                .remove(&(Arc::as_ptr(&tx.documents) as usize));
        });
        ready!(tx, tx.bind_globals()).unwrap();
        tx.base_ctx = Some(tx.sheet.xpath_context_with(&tx.globals, &Vars::new()));
        tx
    }

    #[test]
    fn native_lazy_names_preserve_namespaces_and_names_added_by_auxiliary_documents() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="item"/><xsl:template xmlns:a="urn:a" match="a:item"/><xsl:template match="new"/></xsl:stylesheet>"#
        ))
        .unwrap();
        let input = format!(
            "<r xmlns:a='urn:a'>{}<item/><a:item/></r>",
            "<padding/>".repeat(64)
        );
        let source = Document::parse(StringEventReader::from_str(&input)).unwrap();
        let assert_matches = |tx: &Transform<'_, '_>, root| {
            for node in NodeRef::new(tx.source(), root).descendants() {
                let expected = match (node.namespace_uri(), node.local_name()) {
                    (None, Some("item")) => Some(sheet.templates[0].body),
                    (Some("urn:a"), Some("item")) => Some(sheet.templates[1].body),
                    (None, Some("new")) => Some(sheet.templates[2].body),
                    _ => None,
                };
                assert_eq!(
                    tx.find_template_at(node.position(), None, None)
                        .unwrap()
                        .map(|(body, _)| body),
                    expected
                );
            }
        };
        for owned in [false, true] {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            if owned {
                tx.workspace =
                    Workspace::Owned(Document::parse(StringEventReader::from_str(&input)).unwrap());
            }
            tx.node_index = NodeIndex::default();
            tx.lazy_name_dispatch = true;
            tx.prepare_native_template_names();
            assert_matches(&tx, tx.workspace.root_handle());
            let secondary = Document::parse(StringEventReader::from_str(
                "<r xmlns:a='urn:a'><new/><a:item/><item/></r>",
            ))
            .unwrap();
            let root = tx.workspace.append_document(&secondary).unwrap();
            assert_matches(&tx, root);
            tx.workspace = Workspace::Owned(
                Document::parse(StringEventReader::from_str(
                    "<r><other/><item xmlns='urn:different'/><new/></r>",
                ))
                .unwrap(),
            );
            assert_matches(&tx, tx.workspace.root_handle());
        }
    }

    #[test]
    fn runtime_avt_cache_reuses_segments_without_caching_context_values() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<r><item id='first'/><item id='second'/></r>",
        ))
        .unwrap();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let template = "before-{@id}-{{literal}}-}";
        assert!(!sheet.prepared.avts.contains_key(template));
        let first = tx.avt_of(template);
        let second = tx.avt_of(template);
        assert!(Arc::ptr_eq(&first, &second));
        for (node, expected) in source
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .zip(["before-first-{literal}-}", "before-second-{literal}-}"])
        {
            assert_eq!(
                ready!(
                    tx,
                    tx.expand_avt(template, node.as_node().handle(), &Vars::new(), None)
                )
                .unwrap(),
                expected
            );
        }
        assert!(Arc::ptr_eq(&first, &tx.avt_of(template)));
    }

    #[test]
    fn static_operand_slots_reuse_syntax_without_execution_text_caches() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:output method="text"/><xsl:template match="/">
        <xsl:value-of select="concat(system-property('xsl:version'), ':', position())"/>
        </xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let node = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("value-of"))
            .unwrap();
        let instruction = sheet.classify_instr(node);
        let Instr::ValueOf { select, .. } = instruction else {
            unreachable!()
        };
        assert!(select.slot.is_some());
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let root = tx.source().root_handle();
        for position in [1, 2, 1] {
            tx.ctx_position = position;
            tx.ctx_size = 2;
            assert_eq!(
                ready!(
                    tx,
                    tx.eval_operand_string(root, select, &Vars::new(), Some(node.handle()))
                )
                .unwrap(),
                format!("1:{position}")
            );
        }
        assert!(tx.xpath_cache.borrow().is_empty());
        let slot = select.slot.unwrap();
        let first = tx.compiled_slot(slot, &select.source).unwrap();
        let second = tx.compiled_slot(slot, &select.source).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(
            tx.bound_slots
                .borrow()
                .iter()
                .filter(|slot| slot.is_some())
                .count(),
            1
        );
    }

    #[test]
    fn operand_binding_cache_charges_storage_once() {
        let source = Document::new().unwrap();
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><xsl:value-of select="1"/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let node = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("value-of"))
            .unwrap();
        let Instr::ValueOf { select, .. } = sheet.classify_instr(node) else {
            unreachable!()
        };
        let slot = select.slot.unwrap();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let storage = mem::size_of::<Option<Arc<BoundXPath<Transform<'_, '_>>>>>()
            * sheet.prepared.bindings.len()
            + mem::size_of::<BoundXPath<Transform<'_, '_>>>()
            + 2 * mem::size_of::<usize>();
        tx.materialization = crate::xpath::MaterializationBudget::new(storage - 1);
        let error = tx.compiled_slot(slot, &select.source).err().unwrap();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(tx.bound_slots.borrow().iter().all(Option::is_none));
        tx.materialization = crate::xpath::MaterializationBudget::new(storage);
        tx.bound_slots.borrow_mut().clear();
        let first = tx.compiled_slot(slot, &select.source).unwrap();
        assert_eq!(tx.materialization.remaining(), 0);
        let second = tx.compiled_slot(slot, &select.source).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(tx.materialization.remaining(), 0);
    }

    #[test]
    fn cached_operand_bindings_use_each_transforms_host_registry() {
        struct Host {
            declarations: [crate::xslt::ExtensionFunction<'static>; 1],
            value: &'static str,
            calls: crate::SyncCell<usize>,
        }
        impl crate::xslt::ExtensionFunctions for Host {
            fn declarations(&self) -> &[crate::xslt::ExtensionFunction<'_>] {
                &self.declarations
            }

            fn call(
                &self,
                id: usize,
                args: &[Value],
                _: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
            ) -> crate::Result<Option<Value>> {
                assert_eq!(id, self.declarations[0].id);
                assert_eq!(args, []);
                self.calls.set(self.calls.get() + 1);
                Ok(Some(Value::Str(self.value.to_string())))
            }
        }
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:h="urn:host"><xsl:template match="/"><xsl:value-of select="h:value()"/></xsl:template></xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::new().unwrap();
        let node = sheet
            .doc
            .root()
            .descendants()
            .find(|node| node.local_name() == Some("value-of"))
            .unwrap();
        let Instr::ValueOf { select, .. } = sheet.classify_instr(node) else {
            unreachable!()
        };
        let invalid = Host {
            declarations: [crate::xslt::ExtensionFunction {
                namespace: "urn:host",
                local: "value",
                arity: crate::xpath::Arity::Exactly(1),
                id: 5,
            }],
            value: "invalid",
            calls: crate::SyncCell::new(0),
        };
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.host_functions = Some(&invalid);
        tx.function_registry = Transform::function_registry(&sheet, Some(&invalid)).unwrap();
        let remaining = tx.materialization.remaining();
        for _ in 0..2 {
            assert!(
                tx.compiled_slot(select.slot.unwrap(), &select.source)
                    .is_err()
            );
            assert!(tx.bound_slots.borrow().is_empty());
            assert_eq!(tx.materialization.remaining(), remaining);
        }
        assert_eq!(invalid.calls.get(), 0);
        for (id, value) in [(11, "first"), (17, "second")] {
            let host = Host {
                declarations: [crate::xslt::ExtensionFunction {
                    namespace: "urn:host",
                    local: "value",
                    arity: crate::xpath::Arity::Exactly(0),
                    id,
                }],
                value,
                calls: crate::SyncCell::new(0),
            };
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.host_functions = Some(&host);
            tx.function_registry = Transform::function_registry(&sheet, Some(&host)).unwrap();
            let root = tx.source().root_handle();
            for _ in 0..3 {
                assert_eq!(
                    ready!(
                        tx,
                        tx.eval_operand_string(root, select, &Vars::new(), Some(node.handle()))
                    )
                    .unwrap(),
                    value
                );
            }
            assert_eq!(host.calls.get(), 3);
            let first = tx
                .compiled_slot(select.slot.unwrap(), &select.source)
                .unwrap();
            let second = tx
                .compiled_slot(select.slot.unwrap(), &select.source)
                .unwrap();
            assert!(Arc::ptr_eq(&first, &second));
        }
    }

    #[test]
    fn constant_decimal_pictures_do_not_fill_execution_local_caches() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:output method="text"/><xsl:template match="/">
        <xsl:value-of select="format-number(position(), '00')"/>
        </xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        for _ in 0..2 {
            let mut tx = new_tx(&sheet, &source, &params);
            let root = tx.source().root_handle();
            tx.ctx_size = 2;
            for position in [1, 2, 1] {
                tx.ctx_position = position;
                assert_eq!(
                    ready!(
                        tx,
                        tx.eval_value(root, "format-number(position(), '00')", &Vars::new(), None)
                    )
                    .unwrap(),
                    Value::Str(format!("{position:02}"))
                );
            }
            assert!(tx.number_picture_cache.borrow().get(None, "00").is_none());
        }
    }

    #[test]
    fn cached_key_names_keep_owner_namespaces_and_reuse_their_storage() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:template match="a" xmlns:p="urn:first"/>
            <xsl:template match="b" xmlns:p="urn:second"/>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let owners: Vec<_> = crate::dom::NodeRef::new(sheet.doc.as_ref(), sheet.doc.root_handle())
            .descendants()
            .filter(|node| node.local_name() == Some("template"))
            .map(crate::dom::NodeRef::handle)
            .collect();
        assert_eq!(owners.len(), 2);
        let first = tx.resolved_key_name("p:k", Some(owners[0])).unwrap();
        let second = tx.resolved_key_name("p:k", Some(owners[1])).unwrap();
        assert_eq!(first.as_ref(), "{urn:first}k");
        assert_eq!(second.as_ref(), "{urn:second}k");
        tx.remember_key_name("p:k", Some(owners[0]), &first)
            .unwrap();
        tx.remember_key_name("p:k", Some(owners[1]), &second)
            .unwrap();
        tx.materialization = crate::xpath::MaterializationBudget::new(0);
        assert!(Arc::ptr_eq(
            &first,
            &tx.resolved_key_name("p:k", Some(owners[0])).unwrap()
        ));
        assert!(Arc::ptr_eq(
            &second,
            &tx.resolved_key_name("p:k", Some(owners[1])).unwrap()
        ));
    }

    #[test]
    fn reentrant_key_builds_and_dynamic_evaluations_share_depth_headroom() {
        use core::fmt::Write as _;

        let mut keys = String::new();
        for i in 0..6 {
            let use_expr = if i == 5 {
                "''".to_string()
            } else {
                format!("key('k{}', '')", i + 1)
            };
            write!(
                keys,
                r#"<xsl:key name="k{i}" match="item" use="{use_expr}"/>"#
            )
            .unwrap();
        }
        let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:dyn="http://exslt.org/dynamic">{keys}
            <xsl:template match="/"/></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r><item/><item/></r>")).unwrap();
        for limited in [true, false] {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            if limited {
                tx.materialization =
                    crate::xpath::MaterializationBudget::default().with_evaluation_depth_limit(8);
            }
            tx.base_ctx = None;
            let root = tx.source().root_handle();
            let result = ready!(tx, tx.ensure_key_index("k0", root));
            if limited {
                assert!(result.unwrap_err().is_depth_limit_exceeded());
                assert!(
                    !tx.key_indexes
                        .borrow()
                        .get(&root)
                        .is_some_and(|indexes| indexes.contains_key("k0"))
                );
                // A failed nested build must release every entered frame.
                let budget = tx.materialization.clone().with_evaluation_depth_limit(1);
                let _guard = budget.enter_evaluation().unwrap();
            } else {
                result.unwrap();
                assert_eq!(tx.lookup_key_nodes(root, "k0", &[String::new()]).len(), 2);
            }
        }

        let source_xml = format!(
            r#"<r expr="*/dyn:evaluate(@expr)">{0}<n expr="42"/>{1}</r>"#,
            r#"<n expr="*/dyn:evaluate(@expr)">"#.repeat(5),
            "</n>".repeat(5),
        );
        let source = Document::parse(StringEventReader::from_str(&source_xml)).unwrap();
        for limited in [true, false] {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            let expression = tx.compiled("/r/dyn:evaluate(@expr)").unwrap();
            if limited {
                tx.materialization =
                    crate::xpath::MaterializationBudget::default().with_evaluation_depth_limit(8);
            }
            tx.base_ctx = None;
            let root = tx.source().root_handle();
            let result = ready!(tx, tx.evaluate_dynamic(&expression, root));
            if limited {
                assert!(result.unwrap_err().is_depth_limit_exceeded());
                assert_eq!(
                    ready!(tx, tx.eval_value(root, "42", &Vars::new(), None)).unwrap(),
                    Value::Num(42.0)
                );
            } else {
                assert_eq!(result.unwrap().to_number(tx.source()), 42.0);
            }
        }
    }

    #[test]
    fn key_index_pairs_charge_work_and_retained_storage_before_publication() {
        for dense in [true, false] {
            let use_expr = if dense { "../item" } else { "''" };
            let sheet = crate::xslt::test_support::compile(format!(
                r#"{HEADER}<xsl:key name="k" match="item" use="{use_expr}"/>
                <xsl:template match="/"/></xsl:stylesheet>"#
            ))
            .unwrap();
            let source_xml = format!("<r>{}</r>", "<item/>".repeat(64));
            let source = Document::parse(StringEventReader::from_str(&source_xml)).unwrap();
            let remaining = crate::SyncCell::new(200_u64);
            let failure = Error::resource_limit(Position::START).with_context("key pair work");
            let meter = |units| {
                remaining.set(
                    remaining
                        .get()
                        .checked_sub(units)
                        .ok_or_else(|| failure.clone())?,
                );
                Ok(())
            };
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.base_ctx = None;
            if dense {
                tx.work_meter = Some(&meter);
            } else {
                tx.materialization = crate::xpath::MaterializationBudget::new(4_096);
            }
            let root = tx.source().root_handle();
            let error = ready!(tx, tx.ensure_key_index("k", root)).unwrap_err();
            if dense {
                assert_eq!(error.to_string(), failure.to_string());
            } else {
                assert!(
                    error.to_string().contains("materialization budget"),
                    "{error}"
                );
            }
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            assert!(tx.key_indexes.borrow().is_empty());

            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.base_ctx = None;
            let root = tx.source().root_handle();
            ready!(tx, tx.ensure_key_index("k", root)).unwrap();
            assert_eq!(tx.lookup_key_nodes(root, "k", &[String::new()]).len(), 64);
            let remaining = tx.materialization.remaining();
            ready!(tx, tx.ensure_key_index("k", root)).unwrap();
            assert_eq!(tx.materialization.remaining(), remaining);
        }
    }

    #[test]
    fn runtime_expression_and_picture_caches_charge_owned_storage_not_only_text() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:dyn="http://exslt.org/dynamic">
            <xsl:decimal-format name="named"/><xsl:template match="/"/>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.materialization = crate::xpath::MaterializationBudget::new(2_048);
        let expression = format!("({})", vec!["1"; 48].join(","));
        let error = tx.compiled(&expression).err().unwrap();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(tx.xpath_cache.borrow().is_empty());

        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let expression = tx.compiled("dyn:evaluate('17')").unwrap();
        tx.materialization = crate::xpath::MaterializationBudget::new(256);
        tx.base_ctx = None;
        let root = tx.source().root_handle();
        let error = ready!(tx, tx.evaluate_dynamic(&expression, root)).unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(!tx.xpath_cache.borrow().contains_key("17"));

        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let first = tx.compiled("17").unwrap();
        let remaining = tx.materialization.remaining();
        assert!(Arc::ptr_eq(&first, &tx.compiled("17").unwrap()));
        assert_eq!(tx.materialization.remaining(), remaining);
        let root = tx.source().root_handle();
        assert_eq!(
            ready!(tx, tx.evaluate_dynamic(&first, root)).unwrap(),
            Value::Num(17.0)
        );

        for identity in [None, Some("named")] {
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.materialization = crate::xpath::MaterializationBudget::new(512);
            assert_eq!(
                tx.format_number(7.0, "000", identity).unwrap(),
                Value::Str("007".into())
            );
            let error = tx.format_number(7.0, "000", identity).unwrap_err();
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            assert!(
                tx.number_picture_cache
                    .borrow()
                    .get(identity, "000")
                    .is_none()
            );

            let tx = new_tx(&sheet, &source, &BTreeMap::new());
            for _ in 0..2 {
                assert_eq!(
                    tx.format_number(7.0, "000", identity).unwrap(),
                    Value::Str("007".into())
                );
            }
            let remaining = tx.materialization.remaining();
            assert_eq!(
                tx.format_number(12.0, "000", identity).unwrap(),
                Value::Str("012".into())
            );
            let hit_cost = remaining - tx.materialization.remaining();
            assert!(
                hit_cost < 32,
                "cache hit should only charge formatted output, not picture cache storage: {hit_cost}"
            );
            let remaining_after_hit = tx.materialization.remaining();
            assert_eq!(
                tx.format_number(34.0, "000", identity).unwrap(),
                Value::Str("034".into())
            );
            assert_eq!(
                remaining_after_hit - tx.materialization.remaining(),
                hit_cost
            );
        }
    }

    #[test]
    fn format_number_propagates_budget_errors_on_unadmitted_and_admitted_misses() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                 <xsl:template match="/"><out/></xsl:template>
               </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();

        let measure_tx = new_tx(&sheet, &source, &BTreeMap::new());
        let before = measure_tx.materialization.remaining();
        assert_eq!(
            measure_tx.format_number(1.0, "0000000000", None).unwrap(),
            Value::Str("0000000001".into())
        );
        let first_miss_cost = before - measure_tx.materialization.remaining();
        let before_second = measure_tx.materialization.remaining();
        assert_eq!(
            measure_tx.format_number(1.0, "0000000000", None).unwrap(),
            Value::Str("0000000001".into())
        );
        let second_miss_cost = before_second - measure_tx.materialization.remaining();
        assert!(
            measure_tx
                .number_picture_cache
                .borrow()
                .get(None, "0000000000")
                .is_some()
        );

        let mut uncached_tx = new_tx(&sheet, &source, &BTreeMap::new());
        uncached_tx.materialization = crate::xpath::MaterializationBudget::new(first_miss_cost - 1);
        let err = uncached_tx
            .format_number(1.0, "0000000000", None)
            .unwrap_err();
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);

        let mut admitted_tx = new_tx(&sheet, &source, &BTreeMap::new());
        assert_eq!(
            admitted_tx.format_number(1.0, "0000000000", None).unwrap(),
            Value::Str("0000000001".into())
        );
        admitted_tx.materialization =
            crate::xpath::MaterializationBudget::new(second_miss_cost - 1);
        let err = admitted_tx
            .format_number(1.0, "0000000000", None)
            .unwrap_err();
        assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        assert!(
            admitted_tx
                .number_picture_cache
                .borrow()
                .get(None, "0000000000")
                .is_some()
        );
    }

    #[test]
    fn excluded_result_namespace_uris_ignores_non_exclusion_xsl_attributes() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p"><xsl:template match="p"><out/></xsl:template></xsl:stylesheet>"#,
        )
        .unwrap();
        let out_node = sheet
            .doc
            .root()
            .descendants()
            .find(|n| n.local_name() == Some("out"))
            .unwrap();
        assert!(sheet.excluded_result_namespace_uris(out_node).is_empty());
        let source = Document::parse(StringEventReader::from_str("<p/>")).unwrap();
        let result = sheet.collect_transform(&source).unwrap();
        assert!(
            result.output().contains(r#"xmlns:p="urn:p""#),
            "{}",
            result.output()
        );
    }

    #[test]
    fn content_frames_resume_large_result_with_bounded_writer_backlog() {
        let stylesheet = format!(
            "{HEADER}<xsl:output omit-xml-declaration=\"yes\"/><xsl:template match=\"/\">{}</xsl:template></xsl:stylesheet>",
            "<xsl:text>é&amp;</xsl:text>".repeat(6000)
        );
        let sheet = crate::xslt::test_support::compile(&stylesheet).unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        let mut output = Vec::new();
        let mut max_backlog = 0;
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
            while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
                assert!(chunk.len() <= 65_536);
                output.extend(chunk);
            }
            max_backlog = max_backlog.max(tx.out.buffered_len());
        }
        frames.unwind(&mut tx);
        tx.out.close_stream().unwrap();
        while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
            output.extend(chunk);
        }
        assert!(output.len() > 4096 * 8);
        assert!(max_backlog < 65_536, "retained {max_backlog} result bytes");
        drop(frames);
        drop(tx);
        assert_eq!(
            output,
            sheet.collect_transform(&source).unwrap().output.as_bytes()
        );
    }

    #[test]
    fn content_frames_restore_nested_conditional_variable_scopes() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"/>
           <xsl:template match="/">
             <xsl:variable name="v" select="'outer'"/>
             <xsl:if test="true()">
               <xsl:variable name="v" select="'inner'"/>
               <xsl:value-of select="$v"/>
             </xsl:if>
             <xsl:choose><xsl:when test="true()">
               <xsl:value-of select="$v"/>
             </xsl:when><xsl:otherwise>wrong</xsl:otherwise></xsl:choose>
           </xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        let mut nested = false;
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
            nested |= !frames.suspended.is_empty();
        }
        frames.unwind(&mut tx);
        assert!(nested);
        assert_eq!(tx.out.finish_checked().unwrap(), "innerouter");
        assert_eq!(tx.scope_start.get(), 0);
        assert_eq!(tx.depth, 0);
    }

    #[test]
    fn content_frames_unwind_nested_scopes_after_instruction_error() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/">
             <xsl:if test="true()">
               <xsl:variable name="v" select="'scoped'"/>
               <xsl:message terminate="yes">stop</xsl:message>
             </xsl:if>
           </xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        let error = loop {
            match ready!(tx, frames.step(&mut tx)) {
                Ok(FrameProgress::Pending) => {}
                Ok(FrameProgress::Complete) => panic!("terminating message was skipped"),
                Err(error) => break error,
            }
        };
        assert!(error.to_string().contains("stop"));
        frames.unwind(&mut tx);
        assert!(frames.vars.is_empty());
        assert_eq!(tx.scope_start.get(), 0);
        assert_eq!(tx.depth, 0);
        assert_eq!(messages(&tx), ["stop"]);
        frames.pop(&mut tx);
        assert_eq!(messages(&tx), ["stop"]);
    }

    #[test]
    fn content_frames_do_not_execute_past_a_pending_chunk() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:template match="/"><xsl:text>first</xsl:text><xsl:message>later</xsl:message><xsl:text>last</xsl:text></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        let first = loop {
            assert!(ready!(tx, frames.step(&mut tx)).unwrap().is_pending());
            if let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
                break chunk;
            }
        };
        assert_eq!(first, b"first");
        assert_eq!(messages(&tx).len(), 0);
        while messages(&tx).is_empty() {
            assert!(ready!(tx, frames.step(&mut tx)).unwrap().is_pending());
        }
        assert_eq!(messages(&tx), ["later"]);
        let last = loop {
            assert!(ready!(tx, frames.step(&mut tx)).unwrap().is_pending());
            if let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
                break chunk;
            }
        };
        assert_eq!(last, b"last");
        frames.unwind(&mut tx);
    }

    #[test]
    fn content_frames_isolate_named_template_variables_and_bind_params() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output method="text"/>
           <xsl:template match="/"><xsl:variable name="v" select="'caller'"/><xsl:call-template name="echo"><xsl:with-param name="p" select="'supplied'"/></xsl:call-template><xsl:value-of select="$v"/></xsl:template>
           <xsl:template name="echo"><xsl:param name="v" select="'default'"/><xsl:param name="p" select="'missing'"/><xsl:value-of select="$v"/><xsl:value-of select="$p"/></xsl:template>
           </xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {}
        frames.unwind(&mut tx);
        assert_eq!(tx.out.finish_checked().unwrap(), "defaultsuppliedcaller");
        assert!(frames.vars.is_empty());
    }

    #[test]
    fn for_each_frames_release_multi_megabyte_result_between_iterations() {
        let payload = "éx".repeat(480);
        let stylesheet = format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:for-each select="/r/n"><xsl:value-of select="concat(position(), '/', last())"/><xsl:text>{payload}</xsl:text></xsl:for-each></xsl:template></xsl:stylesheet>"#
        );
        let sheet = crate::xslt::test_support::compile(&stylesheet).unwrap();
        let source = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", "<n/>".repeat(2048))),
        ))
        .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        let mut output = Vec::new();
        let mut max_backlog = 0;
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
            while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
                assert!(chunk.len() <= 65_536);
                output.extend(chunk);
            }
            max_backlog = max_backlog.max(tx.out.buffered_len());
        }
        frames.unwind(&mut tx);
        tx.out.close_stream().unwrap();
        while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
            output.extend(chunk);
        }
        assert!(output.len() > 2_000_000);
        assert!(max_backlog < 65_536, "retained {max_backlog} result bytes");
        drop(frames);
        drop(tx);
        let expected = sheet
            .collect_transform_with_options(
                &source,
                &TransformationOptions::new().without_work_limit(),
            )
            .unwrap();
        assert_eq!(output, expected.output.as_bytes());
    }

    #[test]
    fn apply_templates_frames_release_multi_megabyte_result_between_matches() {
        let payload = "λy".repeat(480);
        let stylesheet = format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:apply-templates select="/r/n" mode="m"><xsl:with-param name="p" select="'given'"/></xsl:apply-templates></xsl:template><xsl:template match="n" mode="m"><xsl:param name="p" select="'missing'"/><xsl:value-of select="concat($p, position(), '/', last())"/><xsl:text>{payload}</xsl:text></xsl:template></xsl:stylesheet>"#
        );
        let sheet = crate::xslt::test_support::compile(&stylesheet).unwrap();
        let source = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", "<n/>".repeat(2048))),
        ))
        .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        let mut output = Vec::new();
        let mut max_backlog = 0;
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
            while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
                assert!(chunk.len() <= 65_536);
                output.extend(chunk);
            }
            max_backlog = max_backlog.max(tx.out.buffered_len());
        }
        frames.unwind(&mut tx);
        tx.out.close_stream().unwrap();
        while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
            output.extend(chunk);
        }
        assert!(output.len() > 2_000_000);
        assert!(max_backlog < 65_536, "retained {max_backlog} result bytes");
        drop(frames);
        drop(tx);
        let expected = sheet
            .collect_transform_with_options(
                &source,
                &TransformationOptions::new().without_work_limit(),
            )
            .unwrap();
        assert_eq!(output, expected.output.as_bytes());
    }

    #[test]
    fn apply_frames_preserve_builtin_mode_without_passing_params_through_it() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:template match="/"><xsl:apply-templates select="/r" mode="m"><xsl:with-param name="p" select="'wrong'"/></xsl:apply-templates></xsl:template><xsl:template match="n" mode="m"><xsl:param name="p" select="'default'"/><xsl:value-of select="$p"/></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r><n/><n/></r>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {}
        frames.unwind(&mut tx);
        assert_eq!(tx.out.finish_checked().unwrap(), "defaultdefault");
    }

    #[test]
    fn copy_frames_release_multi_megabyte_subtrees_without_losing_namespaces() {
        let payload = "éx".repeat(480);
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:copy-of select="/r/*"/></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            &(format!(
                "<r xmlns:q=\"urn:q\">{}</r>",
                format!("<q:n a=\"v\">{payload}</q:n>").repeat(2048)
            )),
        ))
        .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        let mut output = Vec::new();
        let mut max_backlog = 0;
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
            while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
                assert!(chunk.len() <= 65_536);
                output.extend(chunk);
            }
            max_backlog = max_backlog.max(tx.out.buffered_len());
        }
        frames.unwind(&mut tx);
        tx.out.close_stream().unwrap();
        while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
            output.extend(chunk);
        }
        assert!(output.len() > 2_000_000);
        assert!(max_backlog < 65_536, "retained {max_backlog} result bytes");
        drop(frames);
        drop(tx);
        let expected = sheet
            .collect_transform_with_options(
                &source,
                &TransformationOptions::new().without_work_limit(),
            )
            .unwrap();
        assert_eq!(output, expected.output.as_bytes());
    }

    #[test]
    fn copy_frames_preserve_fragment_and_external_document_order() {
        let resolver = |uri: &str| {
            (uri == "other.xml")
                .then(|| "<r xmlns:p=\"urn:p\"><p:n>secondary</p:n></r>".to_string())
        };
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:variable name="frag"><n>fragment</n></xsl:variable><xsl:copy-of select="$frag"/><xsl:copy-of select="document('other.xml')/r/p:n"/></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        let mut output = Vec::new();
        while step_documents(&mut frames, &mut tx, &resolver).unwrap() {
            while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
                output.extend(chunk);
            }
        }
        frames.unwind(&mut tx);
        tx.out.close_stream().unwrap();
        while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
            output.extend(chunk);
        }
        drop(frames);
        drop(tx);
        let expected = sheet
            .collect_transform_with_documents(&source, &TransformationOptions::new(), &resolver)
            .unwrap();
        assert_eq!(output, expected.output.as_bytes());
        assert!(expected.output.contains("fragment"));
        assert!(expected.output.contains("secondary"));
    }

    #[test]
    fn literal_element_frames_resume_nested_iteration_after_attributes() {
        let payload = "éx".repeat(480);
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:attribute name="id">result</xsl:attribute><xsl:for-each select="/r/n"><xsl:text>{payload}</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", "<n/>".repeat(2048))),
        ))
        .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        let mut output = Vec::new();
        let mut max_backlog = 0;
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {
            while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
                output.extend(chunk);
            }
            max_backlog = max_backlog.max(tx.out.buffered_len());
        }
        frames.unwind(&mut tx);
        tx.out.close_stream().unwrap();
        while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
            output.extend(chunk);
        }
        assert!(output.len() > 2_000_000);
        assert!(max_backlog < 65_536, "retained {max_backlog} result bytes");
        assert!(output.starts_with(b"<out"));
        assert!(output.windows(11).any(|part| part == b"id=\"result\""));
        drop(frames);
        drop(tx);
        let expected = sheet
            .collect_transform_with_options(
                &source,
                &TransformationOptions::new().without_work_limit(),
            )
            .unwrap();
        assert_eq!(output, expected.output.as_bytes());
    }

    #[test]
    fn external_for_each_frames_release_multi_megabyte_result() {
        let secondary = format!("<r>{}</r>", "<n/>".repeat(2048));
        let resolver = |uri: &str| (uri == "other.xml").then(|| secondary.clone());
        let payload = "éx".repeat(480);
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:for-each select="document('other.xml')/r/n"><xsl:text>{payload}</xsl:text></xsl:for-each></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        let mut output = Vec::new();
        let mut max_backlog = 0;
        while step_documents(&mut frames, &mut tx, &resolver).unwrap() {
            while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
                assert!(chunk.len() <= 65_536);
                output.extend(chunk);
            }
            max_backlog = max_backlog.max(tx.out.buffered_len());
        }
        frames.unwind(&mut tx);
        tx.out.close_stream().unwrap();
        while let Some(chunk) = tx.out.take_stream_chunk().unwrap() {
            output.extend(chunk);
        }
        assert!(output.len() > 2_000_000);
        assert!(max_backlog < 65_536, "retained {max_backlog} result bytes");
        drop(frames);
        drop(tx);
        let expected = sheet
            .collect_transform_with_documents(
                &source,
                &TransformationOptions::new().without_work_limit(),
                &resolver,
            )
            .unwrap();
        assert_eq!(output, expected.output.as_bytes());
    }

    #[test]
    fn document_base_and_repeated_number_picture_use_resolved_inputs() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let resolver = |uri: &str| match uri {
            "base/dir/source.xml" => Some("<base/>".into()),
            "base/dir/leaf.xml" => Some("<doc><v>leaf</v></doc>".into()),
            _ => None,
        };
        let root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let value = evaluate_document(
            &mut tx,
            root,
            "document('leaf.xml', document('base/dir/source.xml'))/doc/v",
            &Vars::new(),
            None,
            &resolver,
        )
        .unwrap();
        let Value::Nodes(nodes) = value else {
            panic!("document selection must return nodes")
        };
        assert_eq!(nodes.len(), 1);
        assert_eq!(tx.source().string_value(nodes[0]), "leaf");

        for _ in 0..3 {
            assert_eq!(
                ready!(
                    tx,
                    tx.eval_value(root, "format-number(7, '00')", &Vars::new(), None)
                )
                .unwrap()
                .into_string(&source),
                "07"
            );
        }
        assert!(tx.number_picture_cache.borrow().get(None, "00").is_some());
        drop(tx);
    }

    #[test]
    fn multiple_number_propagates_invalid_sibling_pattern() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:template match="/"><xsl:number level="multiple"/></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r><item/></r>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let number = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&n| sheet.doc.local_name(n) == Some("number"))
            .unwrap();
        let item = source
            .child_elements(
                source
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            )
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        ready!(tx, tx.multiple_numbers(number, item, Some("*["), None))
            .expect_err("an invalid count pattern must propagate its parse error");
    }

    #[test]
    fn metered_writer_errors_and_literal_attribute_sets_propagate() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}
            <xsl:attribute-set name="attrs"><xsl:attribute name="id">value</xsl:attribute></xsl:attribute-set>
            <xsl:template match="/"><lit xsl:use-attribute-sets="attrs"/></xsl:template>
            </xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r>text</r>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let reject = |_: u64| {
            Err(Error::depth_limit_exceeded(Position::START)
                .with_context("rejected by transform meter"))
        };
        let text = source
            .cursor_children(
                source
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            )
            .next()
            .unwrap();
        tx.out = ResultWriter::with_meter(sheet.output.as_ref().clone(), Some(&reject));
        assert!(
            format!(
                "{:?}",
                ready!(tx, tx.built_in(text, None, &mut Vars::new())).unwrap_err()
            )
            .contains("rejected by transform meter")
        );
        tx.out = ResultWriter::with_meter(sheet.output.as_ref().clone(), Some(&reject));
        tx.out.comment("rejected");
        assert!(
            format!("{:?}", tx.check_output().unwrap_err()).contains("rejected by transform meter")
        );

        let lit = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&n| sheet.doc.local_name(n) == Some("lit"))
            .unwrap();
        tx.out = ResultWriter::with_settings(sheet.output.as_ref().clone());
        tx.work_meter = Some(&reject);
        assert!(
            format!(
                "{:?}",
                ready!(
                    tx,
                    tx.literal_result_element(
                        lit,
                        source.root_handle().as_node(),
                        None,
                        None,
                        &mut Vars::new()
                    )
                )
                .unwrap_err()
            )
            .contains("rejected by transform meter")
        );
        drop(tx);
    }

    #[test]
    fn text_body_string_matches_capture_writer_work() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:variable name="v" select="concat('&lt;', @a)"/><xsl:template match="/"><xsl:for-each select="r"><xsl:attribute name="x">a&amp;<xsl:value-of select="@a"/><xsl:text>-</xsl:text><xsl:value-of select="$v"/><xsl:value-of select="'&lt;'" disable-output-escaping="yes"/><xsl:value-of select="b"/><xsl:value-of select="."/><xsl:value-of select="count(*)"/></xsl:attribute></xsl:for-each></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            r#"<r a="&lt;1&gt;"><b>bee</b>!</r>"#,
        ))
        .unwrap();
        let body = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("attribute"))
            .unwrap();
        let context = source
            .document_element_handle()
            .expect("source has a root element")
            .as_node();
        let mut runs = Vec::new();
        for direct in [false, true] {
            let units = LockCell::new(Vec::new());
            let meter = |amount: u64| {
                units.borrow_mut().push(amount);
                Ok(())
            };
            let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
            tx.work_meter = Some(&meter);
            let vars = Vars::new();
            assert!(
                tx.is_text_body(body),
                "the body holds only text instructions"
            );
            let text = if direct {
                ready!(tx, tx.text_body_to_string(body, context, &vars))
            } else {
                ready!(tx, tx.capture_body_to_string(body, context, &vars))
            }
            .unwrap();
            assert_eq!(
                tx.depth, 0,
                "the text body restores the instantiation depth"
            );
            drop(tx);
            runs.push((text, mem::take(&mut *units.borrow_mut())));
        }
        assert_eq!(runs[0].0, "a&<1>-<<beebee!1");
        assert_eq!(
            runs[1], runs[0],
            "the direct path charges the capture path's work"
        );
    }

    #[test]
    fn text_body_rejects_bodies_with_result_nodes() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><xsl:attribute name="x"><xsl:value-of select="1"/><xsl:if test="1">y</xsl:if></xsl:attribute><xsl:comment><xsl:value-of select="1"/><lit/></xsl:comment><xsl:comment><xsl:value-of select="1"/>text</xsl:comment></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let tx = new_tx(&sheet, &source, &BTreeMap::new());
        let bodies: Vec<bool> = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .filter(|&node| matches!(sheet.doc.local_name(node), Some("attribute" | "comment")))
            .map(|node| tx.is_text_body(node))
            .collect();
        assert_eq!(bodies, [false, false, true]);
        drop(tx);
    }

    #[test]
    fn instantiate_literal_propagates_child_work_limit() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:template match="/"><lit><xsl:text>text</xsl:text></lit></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let lit = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("lit"))
            .unwrap();
        let calls = crate::SyncCell::new(0);
        let meter = |_: u64| {
            calls.set(calls.get() + 1);
            if calls.get() > 1 {
                Err(Error::depth_limit_exceeded(Position::START)
                    .with_context("child work rejected"))
            } else {
                Ok(())
            }
        };
        tx.work_meter = Some(&meter);
        let error = ready!(
            tx,
            tx.instantiate_node(
                lit,
                source.root_handle().as_node(),
                None,
                None,
                &mut Vars::new()
            )
        )
        .unwrap_err();
        assert!(error.to_string().contains("child work rejected"), "{error}");
        assert!(calls.get() > 1);
        drop(tx);
    }

    #[test]
    fn result_tree_fragment_reports_attribute_work_rejected_by_its_writer() {
        let name = "a".repeat(200);
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><xsl:attribute name="{name}"/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        // The capture writer charges the attribute name, the empty value, and one separator.
        let meter = |units: u64| {
            if units == 201 {
                Err(Error::depth_limit_exceeded(Position::START)
                    .with_context("attribute work rejected"))
            } else {
                Ok(())
            }
        };
        tx.work_meter = Some(&meter);
        let root = source.root_handle().as_node();
        let error = ready!(
            tx,
            tx.body_to_rtf(sheet.templates[0].body, root, &Vars::new())
        )
        .err()
        .unwrap();
        assert!(
            error.to_string().contains("attribute work rejected"),
            "{error}"
        );
        drop(tx);
    }

    #[test]
    fn computed_prefixed_element_declaration_uses_stylesheet_namespace() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:template match="/"><xsl:element name="p:child"/></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let template = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&n| sheet.doc.local_name(n) == Some("template"))
            .unwrap();
        ready!(
            tx,
            tx.instantiate(
                template,
                source.root_handle().as_node(),
                None,
                None,
                &mut Vars::new()
            )
        )
        .unwrap();
        let output = tx.out.finish();
        assert!(
            output.contains(r#"<p:child xmlns:p="urn:p"></p:child>"#),
            "{output}"
        );
    }

    #[test]
    fn frame_driven_copy_preserves_selected_attribute() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"/>
        <xsl:template match="/"><out><xsl:apply-templates select="r/@a"/></out></xsl:template>
        <xsl:template match="@a"><xsl:copy/></xsl:template>
        </xsl:stylesheet>"#
        ))
        .unwrap();
        let output = sheet
            .collect_transform(
                &Document::parse(StringEventReader::from_str("<r a='kept'/>")).unwrap(),
            )
            .unwrap()
            .output;
        assert!(
            output.contains(r#"<out xmlns:p="urn:p" a="kept"></out>"#),
            "{output}"
        );
    }

    #[test]
    fn frame_driven_instruction_dispatch_agrees_with_public_transform() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}
        <xsl:output method="xml" omit-xml-declaration="yes"/>
        <xsl:template name="named"><xsl:param name="p" select="'default'"/><named><xsl:value-of select="$p"/></named></xsl:template>
        <xsl:template match="i"><item><xsl:value-of select="."/></item></xsl:template>
        <xsl:template match="/">
            <out>
                <xsl:variable name="v" select="'set'"/>
                <xsl:value-of select="r/@a"/>
                <xsl:text>:</xsl:text>
                <xsl:if test="count(r/i) = 2"><yes/></xsl:if>
                <xsl:choose><xsl:when test="false()"><wrong/></xsl:when><xsl:otherwise><chosen/></xsl:otherwise></xsl:choose>
                <xsl:element name="computed"><xsl:attribute name="v"><xsl:value-of select="$v"/></xsl:attribute>text</xsl:element>
                <xsl:for-each select="r/i"><each><xsl:value-of select="position()"/>:<xsl:value-of select="."/></each></xsl:for-each>
                <xsl:apply-templates select="r/i"/>
                <xsl:copy-of select="r/i[1]"/>
                <xsl:call-template name="named"><xsl:with-param name="p" select="'supplied'"/></xsl:call-template>
                <xsl:comment>comment</xsl:comment>
                <xsl:processing-instruction name="target">data</xsl:processing-instruction>
                <xsl:message>observed</xsl:message>
            </out>
        </xsl:template>
        </xsl:stylesheet>"#
    ))
    .unwrap();
        let source =
            Document::parse(StringEventReader::from_str("<r a='A'><i>B</i><i>C</i></r>")).unwrap();
        let expected = sheet.collect_transform(&source).unwrap().output;
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let template = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&n| {
                sheet.doc.local_name(n) == Some("template")
                    && sheet.doc.attribute(n, "match") == Some("/")
            })
            .unwrap();
        let root = tx.workspace.root_handle();
        ready!(
            tx,
            tx.instantiate(template, root, None, None, &mut Vars::new())
        )
        .unwrap();
        assert_eq!(messages(&tx), ["observed"]);
        let output = tx.out.finish();
        assert_eq!(output, expected);
        for part in [
            "A:",
            "<yes",
            "<chosen",
            "v=\"set\"",
            "<each>1:B</each>",
            "<each>2:C</each>",
            "<item>B</item>",
            "<item>C</item>",
            "<i>B</i>",
            "<named>supplied</named>",
            "<!--comment-->",
            "<?target data?>",
        ] {
            assert!(output.contains(part), "missing {part}: {output}");
        }
        assert!(!output.contains("wrong"), "{output}");
    }

    #[test]
    fn frame_driven_copy_number_fragment_and_fallback_match_public_transform() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}
        <xsl:output omit-xml-declaration="yes"/>
        <xsl:template match="/">
            <out>
                <xsl:copy-of select="r/@a"/>
                <xsl:variable name="frag"><fragment>fragment text</fragment></xsl:variable>
                <xsl:copy-of select="$frag"/>
                <xsl:for-each select="r/i">
                    <xsl:copy><xsl:attribute name="position"><xsl:number value="position()"/></xsl:attribute><xsl:value-of select="."/></xsl:copy>
                </xsl:for-each>
                <xsl:apply-templates select="r/i"/>
                <xsl:element name="other"><xsl:copy-of select="r/i[1]"/></xsl:element>
                <xsl:choose><xsl:when test="true()"><chosen/></xsl:when><xsl:otherwise><wrong/></xsl:otherwise></xsl:choose>
                <ext:unknown xmlns:ext="urn:extension" xsl:extension-element-prefixes="ext"><xsl:fallback><recovered/></xsl:fallback></ext:unknown>
                <xsl:message>recorded</xsl:message>
            </out>
        </xsl:template>
        <xsl:template match="i"><copy><xsl:copy-of select="text()"/></copy></xsl:template>
        </xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<r a='yes'><i>A</i><i>B</i></r>",
        ))
        .unwrap();
        let expected = sheet.collect_transform(&source).unwrap().output;
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let template = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&n| {
                sheet.doc.local_name(n) == Some("template")
                    && sheet.doc.attribute(n, "match") == Some("/")
            })
            .unwrap();
        let root = tx.workspace.root_handle();
        ready!(
            tx,
            tx.instantiate(template, root, None, None, &mut Vars::new())
        )
        .unwrap();
        assert_eq!(messages(&tx), ["recorded"]);
        let actual = tx.out.finish();
        assert_eq!(actual, expected);
        for part in [
            "<fragment>fragment text</fragment>",
            "a=\"yes\"",
            "position=\"1\"",
            "position=\"2\"",
            "<copy>A</copy>",
            "<copy>B</copy>",
            "<chosen",
            "<recovered",
        ] {
            assert!(actual.contains(part), "missing {part}: {actual}");
        }
        assert!(!actual.contains("wrong"), "{actual}");
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one integration-style test covers related internal fast paths"
    )]
    fn internal_fast_context_and_matching_edges() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}
        <xsl:strip-space elements="*"/>
        <xsl:attribute-set name="s"><xsl:attribute name="a">v</xsl:attribute></xsl:attribute-set>
        <xsl:template match="/"><lit/><!--c--><?pi d?></xsl:template>
        </xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(r#"<r xmlns:p="urn:p" id="x"><p:i>1</p:i><p:i>2</p:i><strip> </strip><preserve xml:space="preserve"> </preserve></r>"#))
    .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let vars = Vars::new();

        assert_eq!(
            ready!(tx, tx.eval_value_basic(root, "count(/r/p:i)", &vars, None))
                .unwrap()
                .to_number(&source),
            2.0
        );
        assert!(ready!(tx, tx.eval_bool(root, "count(/r/p:i)=2", &vars, None)).unwrap());
        assert!(
            ready!(
                tx,
                tx.eval_value_at(root, "position() = 3 and last() = 5", &vars, None, 3, 5)
            )
            .unwrap()
            .to_boolean()
        );
        assert!(
            ready!(
                tx,
                tx.eval_value(root, "function-available('count')", &vars, None)
            )
            .unwrap()
            .to_boolean()
        );
        assert_eq!(
            ready!(
                tx,
                tx.eval_string(root, "document('')/*/@version", &vars, None)
            )
            .unwrap(),
            "1.0"
        );
        assert!(
            matches!(ready!(tx, tx.eval_value(root, "/r", &vars, None)).unwrap(),
        Value::Nodes(nodes) if nodes == vec![root])
        );
        ready!(
            tx,
            tx.eval_value(root, "key('undeclared','v')", &vars, None)
        )
        .unwrap_err();
        assert_eq!(
            ready!(tx, tx.eval_value(root, "string(())", &vars, None))
                .unwrap()
                .into_string(&source),
            ""
        );
        let attr = source.cursor_attributes(root).next().unwrap();
        // An attribute node has a distinct, non-empty generated id (§12.4), different from its
        // parent element's.
        let attr_id =
            Transform::generate_id(crate::dom::NodeRef::new(tx.source().as_navigator(), attr));
        assert_ne!(attr_id, "");
        assert_ne!(
            attr_id,
            Transform::generate_id(crate::dom::NodeRef::new(tx.source().as_navigator(), root))
        );

        let prefixed = source
            .cursor_descendants(root)
            .find(|&n| source.display_name(n).as_deref() == Some("p:i"))
            .unwrap();
        assert!(strip_name_matches(
            crate::dom::NodeRef::new(&source, prefixed),
            "p:*",
            &tx.sheet.namespaces
        ));
        assert!(!strip_name_matches(
            crate::dom::NodeRef::new(&source, attr),
            "*",
            &tx.sheet.namespaces
        ));
        assert!(!tx.should_strip_source_text(crate::dom::NodeRef::new(tx.source(), root)));

        let strip = source
            .cursor_descendants(root)
            .find(|&n| source.local_name(n) == Some("strip"))
            .unwrap();
        let strip_text = source.cursor_children(strip).next().unwrap();
        let mut local_vars = Vars::new();
        ready!(
            tx,
            tx.apply_templates_to(strip_text, None, None, &mut local_vars)
        )
        .unwrap();

        let preserve = source
            .cursor_descendants(root)
            .find(|&n| source.local_name(n) == Some("preserve"))
            .unwrap();
        let preserved_text = source.cursor_children(preserve).next().unwrap();
        assert!(
            !tx.should_strip_source_text(crate::dom::NodeRef::new(tx.source(), preserved_text))
        );

        assert_eq!(
            ready!(
                tx,
                tx.eval_value_at(root, "format-number(position(), '0')", &vars, None, 2, 3)
            )
            .unwrap()
            .into_string(&source),
            "2"
        );
        assert_eq!(
            ready!(
                tx,
                tx.eval_value(root, "format-number(7, '00')", &vars, None)
            )
            .unwrap()
            .into_string(&source),
            "07"
        );
        // §12.2: key() with an undeclared key name is an error.
        ready!(tx, tx.eval_value(root, "key('missing', 'v')", &vars, None)).unwrap_err();
        tx.global_state = Some(BTreeMap::from([(Arc::from("already"), 2)]));
        ready!(tx, tx.bind_global_named("already")).unwrap();
        tx.global_state = None;
        assert_ne!(
            ready!(tx, tx.eval_string(root, "document('')", &vars, None)).unwrap(),
            ""
        );
        assert_eq!(
            ready!(
                tx,
                tx.eval_string(root, "document('')/*/@version", &vars, None)
            )
            .unwrap(),
            "1.0"
        );
        assert!(
            matches!(evaluate_document(&mut tx, root, "document('absent.xml')",
        &vars, None, &|_| None).unwrap(), Value::Nodes(nodes) if nodes.is_empty())
        );
        assert!(tx.ns_active(Some("xml"), XML_NS));
        tx.out_ns.push(vec![(
            Some(CompactString::from("ns0")),
            CompactString::default(),
        )]);
        assert_eq!(tx.generated_prefix(), "ns1");
        let ns = source
            .cursor_namespaces_in_scope(root)
            .into_iter()
            .next()
            .unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames.copy_one(&mut tx, ns, None).unwrap();
        let operation =
            shallow_copy_step(NodeRef::new(tx.source(), ns), &tx.materialization).unwrap();
        tx.copy_shallow_misc(operation);
        let template = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&n| sheet.doc.local_name(n) == Some("template"))
            .unwrap();
        for n in sheet.doc.cursor_children(template) {
            ready!(
                tx,
                tx.instantiate_node(n, root, None, None, &mut local_vars)
            )
            .unwrap();
        }
        ready!(
            tx,
            tx.apply_attribute_sets(
                "s",
                NodeRef::new(sheet.doc.as_ref(), template),
                root,
                None,
                None,
                &mut local_vars
            )
        )
        .unwrap();
        let second = source
            .cursor_descendants(root)
            .filter(|&n| source.display_name(n).as_deref() == Some("p:i"))
            .nth(1)
            .unwrap();
        assert!(ready!(tx, tx.sibling_position(root, second, None, None)).unwrap() > 0);
        assert_eq!(
            ready!(tx, tx.any_number(template, second, None, None)).unwrap(),
            2
        );
        assert_eq!(
            ready!(tx, tx.any_number(template, second, None, Some("never"))).unwrap(),
            2
        );
        assert_eq!(
            ready!(
                tx,
                tx.sibling_position(template, second, None, Some("never"))
            )
            .unwrap(),
            2
        );
        assert_eq!(
            ready!(tx, tx.single_number(template, second)).unwrap(),
            Some(2)
        );
        assert_eq!(
            ready!(
                tx,
                tx.sibling_position(template, source.root_handle().as_node(), None, None)
            )
            .unwrap(),
            1
        );
        let root_number_sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:template match="/"><xsl:number count="/"/></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let root_number = root_number_sheet
            .doc
            .cursor_descendants(root_number_sheet.doc.root_handle())
            .find(|&n| root_number_sheet.doc.local_name(n) == Some("number"))
            .unwrap();
        let mut root_number_tx = new_tx(&root_number_sheet, &source, &params);
        assert_eq!(
            ready!(
                root_number_tx,
                root_number_tx.single_number(root_number, source.root_handle().as_node())
            )
            .unwrap(),
            Some(1)
        );
        let mut globals = Vars::new();
        globals.insert_binding("x".into(), VarBinding::value(Value::Str("y".into())));
        let _ctx = tx.sheet.xpath_context(&globals);
        drop(tx);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "single internal fixture exercises related edge paths that share Transform setup"
    )]
    fn internal_workspace_key_document_and_external_edges() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}
        <xsl:key name="k" match="item" use="@code"/>
        <xsl:key name="other" match="item" use="@code"/>
        <xsl:template match="/"><xsl:for-each select="/things/thing"><xsl:value-of select="position()"/>:<xsl:value-of select="."/></xsl:for-each></xsl:template>
        <xsl:template match="thing"><hit><xsl:value-of select="."/></hit></xsl:template>
        <xsl:template match="key('k','a')"><keyed/></xsl:template>
        </xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            r#"<r><item code="a">A</item><item code="b">B</item><uri>doc.xml</uri></r>"#,
        ))
        .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let vars = Vars::new();

        let item = source
            .cursor_descendants(root)
            .find(|&n| source.local_name(n) == Some("item"))
            .unwrap();
        let code_attr = source.cursor_attributes(item).next().unwrap();
        ready!(tx, tx.ensure_key_index("k", source.root_handle().as_node())).unwrap();
        let key_result = tx
            .call_builtin(
                "key",
                &[Value::Str("k".into()), Value::Nodes(vec![code_attr])],
                crate::dom::NodeRef::new(tx.source().as_navigator(), root),
            )
            .unwrap();
        assert!(matches!(key_result, Value::Nodes(nodes) if nodes.len() == 1));
        for args in [
            vec![],
            vec![Value::Str("k".into())],
            vec![
                Value::Str("k".into()),
                Value::Str("a".into()),
                Value::Str("extra".into()),
            ],
        ] {
            let error = tx
                .call_builtin(
                    "key",
                    &args,
                    crate::dom::NodeRef::new(tx.source().as_navigator(), root),
                )
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                crate::Error::well_formedness(crate::Position::START)
                    .with_context("key() takes exactly two arguments")
                    .to_string()
            );
        }
        for args in [
            vec![Value::Num(1.0)],
            vec![
                Value::Num(1.0),
                Value::Str("0".into()),
                Value::Str("f".into()),
                Value::Str("extra".into()),
            ],
        ] {
            let error = tx
                .call_builtin(
                    "format-number",
                    &args,
                    crate::dom::NodeRef::new(tx.source().as_navigator(), root),
                )
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                crate::Error::well_formedness(crate::Position::START)
                    .with_context("format-number() takes two or three arguments")
                    .to_string()
            );
        }
        let missing_key_value = tx
            .call_builtin(
                "key",
                &[Value::Str("k".into()), Value::Str("missing".into())],
                crate::dom::NodeRef::new(tx.source().as_navigator(), root),
            )
            .unwrap();
        assert!(matches!(missing_key_value, Value::Nodes(nodes) if nodes.is_empty()));
        let generated = tx
            .call_builtin(
                "generate-id",
                &[],
                crate::dom::NodeRef::new(tx.source().as_navigator(), root),
            )
            .unwrap()
            .into_string(&source);
        assert_eq!(
            generated,
            Transform::generate_id(crate::dom::NodeRef::new(tx.source().as_navigator(), root))
        );
        let unknown = tx
            .call_builtin(
                "definitely-unknown",
                &[],
                crate::dom::NodeRef::new(tx.source().as_navigator(), root),
            )
            .unwrap_err()
            .to_string();
        assert!(
            unknown.contains("call to an unknown or unavailable function"),
            "{unknown}"
        );
        tx.call_builtin(
            "format-number",
            &[Value::Num(1.0)],
            crate::dom::NodeRef::new(tx.source().as_navigator(), root),
        )
        .unwrap_err();

        assert_eq!(tx.key_name_expanded("p:k", None), "{urn:p}k");
        assert_eq!(tx.key_name_expanded("missing:k", None), "missing:k");

        tx.workspace_docs
            .insert((false, "doc.xml".into()), tx.workspace.root_handle());
        let uri_text = source
            .cursor_descendants(root)
            .find(|&n| source.kind(n) == NodeKind::Text && source.string_value(n) == "doc.xml")
            .unwrap();
        assert!(matches!(
            ready!(tx, tx.document_value(&[Value::Nodes(vec![uri_text])])).unwrap(),
            Value::Nodes(nodes) if !nodes.is_empty()
        ));
        assert!(
            matches!(evaluate_document(&mut tx, root, "document('absent.xml')", &vars, None, &|_| None).unwrap(),
        Value::Nodes(nodes) if nodes.is_empty())
        );
        assert!(matches!(
            tx.workspace_call("node-set", &[Value::Rtf("x".into(), Some(root))]).unwrap(),
            Some(Value::Nodes(nodes)) if nodes == vec![root]
        ));
        assert!(matches!(
            tx.workspace_call("exsl:node-set", &[Value::Nodes(vec![root])]).unwrap(),
            Some(Value::Nodes(nodes)) if nodes == vec![root]
        ));
        assert!(
            tx.workspace_call("node-set", &[Value::Num(1.0)])
                .unwrap()
                .is_none()
        );
        assert!(tx.workspace_call("unknown", &[]).unwrap().is_none());

        tx.base_ctx = None;
        let xp = tx.compiled("1 + 1").unwrap();
        assert_eq!(
            ready!(tx, tx.evaluate_dynamic(&xp, root))
                .unwrap()
                .into_string(&source),
            "2"
        );
        assert!(ready!(tx, tx.eval_bool(root, "true()", &vars, None)).unwrap());
        assert!(
            ready!(
                tx,
                tx.eval_value_at(root, "position() = 2 and last() = 3", &vars, None, 2, 3,)
            )
            .unwrap()
            .to_boolean()
        );
        tx.base_ctx = Some(tx.sheet.xpath_context_with(&tx.globals, &Vars::new()));

        ready!(tx, tx.eval_value(root, "document($missing)", &vars, None)).unwrap_err();
        assert!(Arc::ptr_eq(&tx.self_document(), &sheet.self_document));
        let self_root = ready!(tx, tx.fold_uri("")).unwrap().unwrap();
        assert_eq!(ready!(tx, tx.fold_uri("")).unwrap(), Some(self_root));

        tx.workspace_docs.remove(&(false, "doc.xml".into()));
        let resolver = |uri: &str| (uri == "doc.xml").then(|| "<doc><v>loaded</v></doc>".into());
        let loaded =
            evaluate_document(&mut tx, root, "document('doc.xml')", &vars, None, &resolver)
                .unwrap();
        let Value::Nodes(loaded_nodes) = loaded else {
            panic!("document root node-set")
        };
        assert_eq!(tx.source().string_value(loaded_nodes[0]), "loaded");
        assert_eq!(
            ready!(tx, tx.eval_value(root, "document('doc.xml')", &vars, None)).unwrap(),
            Value::Nodes(loaded_nodes.clone())
        );
        assert_eq!(
            ready!(
                tx,
                tx.eval_string(root, "document('doc.xml')/doc/v", &vars, None)
            )
            .unwrap(),
            "loaded"
        );
        assert!(
            matches!(evaluate_document(&mut tx, root, "document('missing.xml')", &vars, None, &resolver).unwrap(),
        Value::Nodes(nodes) if nodes.is_empty())
        );
        assert_eq!(
            ready!(
                tx,
                tx.eval_string(root, "document('missing.xml')", &vars, None)
            )
            .unwrap(),
            ""
        );
        assert_eq!(Transform::resolve_document_uri("rel.xml", None), "rel.xml");
        assert_eq!(
            ready!(tx, tx.eval_value(root, "document(/r/uri)", &vars, None)).unwrap(),
            Value::Nodes(loaded_nodes)
        );
        assert!(
            ready!(
                tx,
                tx.eval_value(root, "document('doc.xml')/doc/v = 'loaded'", &vars, None)
            )
            .unwrap()
            .to_boolean()
        );
        assert!(
            matches!(ready!(tx, tx.eval_value(root, "document(/r/missing)", &vars, None)).unwrap(),
        Value::Nodes(nodes) if nodes.is_empty())
        );
        tx.out_ns.push(vec![
            (None, "urn:default".into()),
            (Some("old".into()), "urn:old".into()),
            (Some("reuse".into()), "urn:reuse".into()),
        ]);
        assert_eq!(tx.output_prefix_for_uri("urn:reuse"), Some("reuse".into()));
        assert_eq!(tx.output_prefix_for_uri("urn:missing"), None);
        assert_eq!(tx.output_uri_for_prefix("reuse"), Some("urn:reuse"));
        assert_eq!(
            ready!(tx, tx.eval_pattern_with_keys("not-a-call", None))
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            ready!(tx, tx.eval_pattern_with_keys("id('x')", None))
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            ready!(tx, tx.eval_pattern_with_keys("key('k','missing')", None))
                .unwrap()
                .len(),
            0
        );

        let mut bad_key_sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let owner = bad_key_sheet
            .doc
            .cursor_descendants(bad_key_sheet.doc.root_handle())
            .find(|&n| bad_key_sheet.doc.local_name(n) == Some("template"))
            .unwrap();
        bad_key_sheet.keys = vec![KeyDecl {
            name: "bad".into(),
            match_pattern: "item".into(),
            use_expr: "1 +".into(),
            use_slot: None,
            node: owner,
        }]
        .into();
        let mut bad_key_tx = new_tx(&bad_key_sheet, &source, &params);
        assert!(
            ready!(
                bad_key_tx,
                bad_key_tx.ensure_key_index("bad", source.root_handle().as_node())
            )
            .is_err()
        );
        assert!(bad_key_tx.key_error.borrow().is_none());
        assert_eq!(
            bad_key_tx
                .lookup_key_nodes(source.root_handle().as_node(), "bad", &[String::from("x")])
                .len(),
            0
        );

        let import_resolver = |uri: &str| -> Option<String> {
            (uri == "owner.xsl").then(|| {
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><own/></xsl:template></xsl:stylesheet>"#
                .into()
        })
        };
        let imported_sheet = crate::xslt::test_support::compile_with_loader(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:import href="owner.xsl"/><xsl:template match="/"><main/></xsl:template></xsl:stylesheet>"#,
        &crate::xslt::StylesheetOptions::new(),
        &crate::xslt::test_support::resolver(&import_resolver),
    )
    .unwrap();
        let mut imported_tx = new_tx(&imported_sheet, &source, &params);
        let imported_owner = imported_sheet
            .doc
            .cursor_descendants(imported_sheet.doc.root_handle())
            .find(|&n| {
                internal_attribute(
                    crate::dom::NodeRef::new(&imported_sheet.doc, n),
                    SOURCE_ROOT_ATTR,
                ) == Some("owner.xsl")
            })
            .unwrap();
        assert_eq!(
            Transform::resolve_document_uri(
                "rel.xml",
                Some(crate::dom::NodeRef::new(
                    &imported_tx.sheet.doc,
                    imported_owner
                ))
            ),
            "rel.xml"
        );
        assert!(
            Transform::stylesheet_base(Some(crate::dom::NodeRef::new(
                &imported_tx.sheet.doc,
                imported_owner
            )))
            .is_some()
        );
        let owner_value = ready!(
            imported_tx,
            imported_tx.eval_value(root, "document('')", &vars, Some(imported_owner))
        )
        .unwrap();
        let Value::Nodes(owner_nodes) = &owner_value else {
            panic!("module root node-set")
        };
        assert!(
            imported_tx
                .source()
                .cursor_descendants(owner_nodes[0])
                .any(|node| imported_tx.source().local_name(node) == Some("own"))
        );
        assert_eq!(
            owner_value,
            ready!(
                imported_tx,
                imported_tx.eval_value(root, "document('')", &vars, Some(imported_owner))
            )
            .unwrap()
        );
        let mut invalid_imported_tx = new_tx(&imported_sheet, &source, &params);
        let value = evaluate_document(
            &mut invalid_imported_tx,
            root,
            "document('')",
            &vars,
            Some(imported_owner),
            &|_| panic!("included self-document must not request external data"),
        )
        .unwrap();
        assert!(matches!(value, Value::Nodes(nodes) if nodes.len() == 1));

        let before = tx.external_artifacts.borrow().len();
        let indexed = evaluate_document(
            &mut tx,
            root,
            "document('external.xml')/things/thing",
            &vars,
            None,
            &|uri| {
                (uri == "external.xml")
                    .then(|| "<things><thing>A</thing><thing>B</thing></things>".into())
            },
        )
        .unwrap();
        let cached = ready!(
            tx,
            tx.eval_value(root, "document('external.xml')/things/thing", &vars, None)
        )
        .unwrap();
        assert_eq!(cached, indexed);
        let Value::Nodes(nodes) = indexed else {
            panic!("external element node-set")
        };
        for node in nodes {
            assert!(tx.find_template(node, None, None).is_some());
        }
        assert_eq!(tx.external_artifacts.borrow().len(), before + 1);
        drop(xp);
        drop(tx);

        let with_doctype =
            Document::parse(StringEventReader::from_str("<!DOCTYPE doc><doc/>")).unwrap();
        let mut tx = new_tx(&sheet, &with_doctype, &params);
        let doctype = tx
            .source()
            .cursor_children(tx.source().root_handle())
            .find(|&n| tx.source().kind(n) == NodeKind::DocumentType)
            .unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        frames.copy_one(&mut tx, doctype, None).unwrap();
        let operation =
            shallow_copy_step(NodeRef::new(tx.source(), doctype), &tx.materialization).unwrap();
        tx.copy_shallow_misc(operation);
        assert_eq!(tx.out.finish(), "<?xml version=\"1.0\"?>");

        let unresolved_sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}
        <xsl:template match="/">
            <xsl:apply-templates select="document('absent.xml')/*"><xsl:with-param name="p" select="'x'"/></xsl:apply-templates>
            <xsl:for-each select="document('absent.xml')/*"><xsl:value-of select="."/></xsl:for-each>
        </xsl:template>
        </xsl:stylesheet>"#
    ))
    .unwrap();
        let mut unresolved_tx = new_tx(&unresolved_sheet, &source, &params);
        let unresolved_template = unresolved_sheet
            .doc
            .cursor_descendants(unresolved_sheet.doc.root_handle())
            .find(|&n| unresolved_sheet.doc.local_name(n) == Some("template"))
            .unwrap();
        let mut vars = Vars::new();
        let exchange = Arc::clone(&unresolved_tx.documents);
        resolve(
            unresolved_tx.instantiate(unresolved_template, root, None, None, &mut vars),
            &exchange,
            &|_| None,
        )
        .unwrap();
        let apply_imports_sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:template match="/"><xsl:apply-imports/></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let mut apply_imports_tx = new_tx(&apply_imports_sheet, &source, &params);
        let apply_imports_template = apply_imports_sheet
            .doc
            .cursor_descendants(apply_imports_sheet.doc.root_handle())
            .find(|&n| apply_imports_sheet.doc.local_name(n) == Some("template"))
            .unwrap();
        let error = ready!(
            apply_imports_tx,
            apply_imports_tx.instantiate(
                apply_imports_template,
                root,
                None,
                None,
                &mut Vars::new()
            )
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("requires a current template rule")
        );
        assert_eq!(unresolved_tx.out.finish(), "<?xml version=\"1.0\"?>");
    }

    #[test]
    fn internal_special_value_dispatch_returns_observable_values() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}
        <xsl:key name="k" match="item" use="@id"/>
        <xsl:template match="/"><out/></xsl:template>
        </xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            r#"<r><item id="a">A</item><item id="b">B</item></r>"#,
        ))
        .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let vars = Vars::new();

        let keyed = ready!(tx, tx.eval_value(root, "key('k','a')", &vars, None)).unwrap();
        assert!(
            matches!(keyed, Value::Nodes(ref nodes) if nodes.len() == 1),
            "{keyed:?}"
        );
        assert_eq!(
            ready!(
                tx,
                tx.eval_value(root, "format-number(7, '00')", &vars, None)
            )
            .unwrap()
            .into_string(&source),
            "07"
        );
        assert_ne!(
            ready!(
                tx,
                tx.eval_value(root, "generate-id(/r/item[1])", &vars, None)
            )
            .unwrap()
            .into_string(&source),
            ""
        );
        assert_eq!(
            ready!(
                tx,
                tx.eval_value(root, "system-property('xsl:version')", &vars, None)
            )
            .unwrap()
            .into_string(&source),
            "1"
        );
        assert!(
            ready!(
                tx,
                tx.eval_value(root, "function-available('format-number')", &vars, None)
            )
            .unwrap()
            .to_boolean()
        );
        assert!(
            ready!(
                tx,
                tx.eval_value(root, "element-available('xsl:if')", &vars, None)
            )
            .unwrap()
            .to_boolean()
        );

        let second = source
            .cursor_descendants(root)
            .find(|&n| source.attribute(n, "id") == Some("b"))
            .unwrap();
        tx.current_node.set(second);
        assert!(matches!(
            ready!(tx, tx.eval_value(second, "current()", &vars, None))
                .unwrap(),
            Value::Nodes(nodes) if nodes == vec![second]
        ));
        assert!(matches!(
            evaluate_document(&mut tx, root, "document('missing.xml')", &vars, None, &|_| None)
                .unwrap(),
            Value::Nodes(nodes) if nodes.is_empty()
        ));
    }

    #[test]
    fn shared_workspace_folds_fragments_without_copying_or_mutating_source() {
        let shared = Arc::new(Document::parse(StringEventReader::from_str("<r/>")).unwrap());
        let root = shared
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut workspace = Workspace::Borrowed(Box::new(
            CompositeNavigator::new(shared.as_ref(), false).unwrap(),
        ));

        let fragment = workspace
            .append_fragment(&[crate::xslt::result::RtfOp::Text("fragment".into())])
            .unwrap();

        assert!(matches!(workspace, Workspace::Borrowed(_)));
        assert_eq!(workspace.string_value(fragment), "fragment");
        assert_eq!(workspace.string_value(root), "");
        assert_eq!(shared.attribute(root, "copied"), None);
    }

    #[test]
    fn internal_done_globals_and_document_base_edges() {
        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:variable name="v" select="'bound'"/><xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        tx.globals.truncate(0);
        tx.global_state = Some(BTreeMap::from([(Arc::from("v"), 2)]));
        ready!(tx, tx.bind_global_named("v")).unwrap();
        tx.global_state = None;
        assert!(!tx.globals.contains_key("v"));
        assert_eq!(Transform::stylesheet_base(None), None);

        let resolver = |uri: &str| -> Option<String> {
            (uri == "sub/owner.xsl").then(|| {
                format!(r#"{HEADER}<xsl:template match="/"><own/></xsl:template></xsl:stylesheet>"#)
            })
        };
        let imported = crate::xslt::test_support::compile_with_loader(
            format!(r#"{HEADER}<xsl:import href="sub/owner.xsl"/></xsl:stylesheet>"#),
            &crate::xslt::StylesheetOptions::new(),
            &crate::xslt::test_support::resolver(&resolver),
        )
        .unwrap();
        let imported_tx = new_tx(&imported, &source, &params);
        let owner = imported
            .doc
            .cursor_descendants(imported.doc.root_handle())
            .find(|&n| {
                internal_attribute(crate::dom::NodeRef::new(&imported.doc, n), SOURCE_ROOT_ATTR)
                    == Some("sub/owner.xsl")
            })
            .unwrap();
        assert_eq!(
            Transform::stylesheet_base(Some(crate::dom::NodeRef::new(
                &imported_tx.sheet.doc,
                owner
            )))
            .as_deref(),
            Some("sub/owner.xsl")
        );
        assert_eq!(
            Transform::resolve_document_uri(
                "",
                Some(crate::dom::NodeRef::new(&imported_tx.sheet.doc, owner))
            ),
            imported.doc.self_document_key(owner)
        );
        assert_eq!(
            Transform::resolve_document_uri(
                "data.xml",
                Some(crate::dom::NodeRef::new(&imported_tx.sheet.doc, owner))
            ),
            "sub/data.xml"
        );
    }

    // coverage:off -- Unknown URI fallback is not exercised by this focused resolver fixture.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "related internal folding and fragment edge assertions"
    )]
    fn internal_document_folding_indexes_and_rtf_name_edges() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}
        <xsl:strip-space elements="*"/>
        <xsl:template match="/"><out/></xsl:template>
        <xsl:template match="v"><hit/></xsl:template>
        </xsl:stylesheet>"#
        ))
        .unwrap();
        let source =
            Document::parse(StringEventReader::from_str("<r><uri>doc.xml</uri></r>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let resolver = |uri: &str| -> Option<String> {
            (uri == "doc.xml").then(|| "<doc>  <v>V</v>  </doc>".into())
        };
        let root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let vars = Vars::new();
        assert!(
            matches!(evaluate_document(&mut tx, root, "document('doc.xml')/doc/v", &vars, None, &resolver).unwrap(),
        Value::Nodes(nodes) if nodes.len() == 1)
        );
        assert!(tx.workspace_docs.contains_key(&(false, "doc.xml".into())));
        let mut prefold_tx = new_tx(&sheet, &source, &params);
        let empty_sensitive_resolver = |uri: &str| match uri {
            "" => Some("<bogus/>".into()),
            "doc.xml" => Some("<doc>  <v>V</v>  </doc>".into()),
            _ => None,
        };
        assert_eq!(
            evaluate_document(
                &mut prefold_tx,
                root,
                "count(document('doc.xml')/doc/v)",
                &vars,
                None,
                &empty_sensitive_resolver
            )
            .unwrap(),
            Value::Num(1.0)
        );
        let mut dynamic_vars = Vars::new();
        dynamic_vars.insert_binding(
            "empty-uri".into(),
            VarBinding::value(Value::Str(String::new())),
        );
        ready!(
            prefold_tx,
            prefold_tx.eval_value(root, "document($empty-uri)", &dynamic_vars, None)
        )
        .unwrap();
        let self_root = prefold_tx.workspace_docs[&(true, String::new())];
        let self_element = prefold_tx
            .workspace
            .node(self_root)
            .expect("source node")
            .child_elements()
            .next()
            .unwrap();
        assert_eq!(
            prefold_tx
                .workspace
                .local_name(self_element.as_node().handle()),
            Some("stylesheet")
        );

        let folded_root = ready!(tx, tx.fold_uri("doc.xml")).unwrap().unwrap();
        assert!(
            tx.workspace
                .cursor_descendants(folded_root)
                .filter(|&node| tx.workspace.kind(node) == NodeKind::Text)
                .all(|node| !tx.workspace.string_value(node).trim().is_empty())
        );
        let folded_v = tx
            .workspace
            .cursor_descendants(folded_root)
            .find(|&n| tx.workspace.local_name(n) == Some("v"))
            .unwrap();
        assert!(
            tx.node_index
                .get(tx.source().node_ordinal(folded_v))
                .is_some()
        );

        let mut local_vars = Vars::new();
        local_vars.insert_binding("_".into(), VarBinding::rtf("ok".into(), Some(folded_root)));
        local_vars.insert_binding(
            "scalar".into(),
            VarBinding::value(Value::Str("not a fragment".into())),
        );
        // The fragment's top-level nodes are the wrapper root's children, taken from the
        // workspace arena the fragment was instantiated into.
        assert_eq!(
            tx.rtf_nodes_of_bare_variable("$_", &local_vars),
            Some(
                tx.workspace
                    .cursor_children(folded_root)
                    .collect::<Vec<_>>()
            )
        );
        assert!(
            tx.rtf_nodes_of_bare_variable("$missing", &local_vars)
                .is_none()
        );
        assert!(
            tx.rtf_nodes_of_bare_variable("$scalar", &local_vars)
                .is_none()
        );
        assert!(tx.rtf_nodes_of_bare_variable("$_/x", &local_vars).is_none());
        assert!(
            tx.rtf_nodes_of_bare_variable("count(//x)", &local_vars)
                .is_none()
        );
        drop(prefold_tx);
        drop(tx);
    }

    // coverage:on
    #[test]
    fn internal_instantiation_depth_restores_on_success_and_error() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"/></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let body = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&n| sheet.doc.local_name(n) == Some("template"))
            .unwrap();
        let mut tx = new_tx(&sheet, &source, &params);
        tx.depth = MAX_INSTANTIATION_DEPTH - 1;
        ready!(tx, tx.instantiate(body, root, None, None, &mut Vars::new())).unwrap();
        assert_eq!(tx.depth, MAX_INSTANTIATION_DEPTH - 1);

        tx.depth = MAX_INSTANTIATION_DEPTH;
        let error = ready!(tx, tx.instantiate(body, root, None, None, &mut Vars::new()))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("maximum XSLT instantiation depth exceeded"),
            "{error}"
        );
        assert_eq!(tx.depth, MAX_INSTANTIATION_DEPTH);
    }

    #[test]
    fn internal_collect_refs_and_adjacent_character_data_edges() {
        let mut refs = BTreeSet::new();
        collect_variable_refs(
            r#"concat('$not', "$also_not", $a_b, $p:q, $x-y.z)"#,
            &mut refs,
        );
        assert_eq!(
            refs,
            BTreeSet::from([
                String::from("a_b"),
                String::from("p:q"),
                String::from("x-y.z")
            ])
        );

        let mut doc = Document::new().unwrap();
        let root = doc.create_element_handle("r").unwrap();
        doc.append_child(doc.root_handle().as_node(), root);
        let first_text = doc.create_text_handle("a").unwrap();
        let cdata = doc.create_cdata_handle("b").unwrap();
        let c = doc.create_element_handle("c").unwrap();
        let trailing_text = doc.create_text_handle(" ").unwrap();
        doc.append_child(root, first_text);
        doc.append_child(root, cdata);
        doc.append_child(root, c);
        doc.append_child(root, trailing_text);
        assert!(adjacent_to_character_data(crate::dom::NodeRef::new(
            &doc, first_text
        )));
        assert!(adjacent_to_character_data(crate::dom::NodeRef::new(
            &doc, cdata
        )));
        assert!(!adjacent_to_character_data(crate::dom::NodeRef::new(
            &doc,
            trailing_text
        )));
    }

    #[test]
    fn internal_literal_info_keeps_attribute_namespace_rules() {
        let sheet = crate::xslt::test_support::compile(
            r##"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:src="urn:src"
            xmlns:dst="urn:dst"
            xmlns="urn:default">
            <xsl:namespace-alias stylesheet-prefix="src" result-prefix="dst"/>
            <xsl:namespace-alias stylesheet-prefix="#default" result-prefix="#default"/>
            <xsl:template match="/"><src:out bare="v" src:a="w"/></xsl:template>
        </xsl:stylesheet>"##,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let tx = new_tx(&sheet, &source, &params);
        let lit = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&n| sheet.doc.local_name(n) == Some("out"))
            .unwrap();
        let info = tx
            .sheet
            .literal_info(crate::dom::NodeRef::new(&tx.sheet.doc, lit));
        assert_eq!(info.name, "src:out");
        assert!(
            info.ns_bindings
                .iter()
                .any(|(p, u)| p.as_deref() == Some("src") && u == "urn:dst")
        );
        assert!(
            info.attrs
                .iter()
                .any(|(name, value)| name == "bare" && value == "v")
        );
        assert!(
            info.attrs
                .iter()
                .any(|(name, value)| name == "src:a" && value == "w")
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one namespace fixture covers interacting scope, alias, and import boundaries"
    )]
    fn internal_namespace_directive_boundaries_are_observable() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:e="urn:extension" xmlns:d="urn:drop" xmlns:k="urn:keep" xmlns:z="urn:z"
            extension-element-prefixes="d e">
            <xsl:template match="/">
                <outer xmlns="urn:default" k:exclude-result-prefixes="k"
                    xsl:version="1.0" xsl:exclude-result-prefixes="d #default">
                    <e:run><xsl:fallback/></e:run>
                    <k:not-extension/>
                    <k:kept/>
                    <inner xmlns:k="urn:inner"><k:value/></inner>
                </outer>
            </xsl:template>
        </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let extension = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("run"))
            .unwrap();
        let outer = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("outer"))
            .unwrap();
        let not_extension = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("not-extension"))
            .unwrap();
        let inner = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("inner"))
            .unwrap();

        assert!(tx.is_extension_element(crate::dom::NodeRef::new(&tx.sheet.doc, extension)));
        assert!(!tx.is_extension_element(crate::dom::NodeRef::new(&tx.sheet.doc, not_extension)));
        let excluded = tx
            .sheet
            .excluded_result_prefixes(crate::dom::NodeRef::new(&tx.sheet.doc, outer));
        assert!(excluded.contains(&None));
        assert!(excluded.contains(&Some("d".to_string())));
        assert!(!excluded.contains(&Some("k".to_string())));
        assert!(!excluded.contains(&Some("1.0".to_string())));
        let inherited = tx
            .sheet
            .inherited_ns_bindings(crate::dom::NodeRef::new(&tx.sheet.doc, outer));
        assert!(
            inherited
                .iter()
                .any(|(prefix, uri)| prefix.as_deref() == Some("k") && uri == "urn:keep")
        );
        assert!(!inherited.iter().any(|(_, uri)| uri == "urn:drop"));
        assert!(!inherited.iter().any(|(_, uri)| uri == "urn:default"));
        let inner_bindings = tx
            .sheet
            .inherited_ns_bindings(crate::dom::NodeRef::new(&tx.sheet.doc, inner));
        assert!(
            inner_bindings
                .iter()
                .any(|(prefix, uri)| prefix.as_deref() == Some("k") && uri == "urn:inner")
        );
        assert!(
            inner_bindings
                .iter()
                .any(|(prefix, uri)| prefix.as_deref() == Some("z") && uri == "urn:z")
        );
        assert!(
            !inner_bindings
                .iter()
                .any(|(prefix, uri)| prefix.as_deref() == Some("k") && uri == "urn:keep")
        );

        tx.out_ns.push(vec![
            (
                Some(CompactString::from("kept")),
                CompactString::from("urn:target"),
            ),
            (
                Some(CompactString::from("other")),
                CompactString::from("urn:other"),
            ),
        ]);
        assert_eq!(
            tx.output_prefix_for_uri("urn:target").as_deref(),
            Some("kept")
        );

        let resolver = |uri: &str| {
            (uri == "imported.xsl").then(|| {
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:leak="urn:leak">
                <xsl:template name="imported"><result/></xsl:template>
            </xsl:stylesheet>"#
                .to_string()
        })
        };
        let owned_resolver = crate::xslt::test_support::resolver(&resolver);
        let options = crate::xslt::StylesheetOptions::new();
        let imported = crate::xslt::test_support::compile_with_loader(
            r#"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:leak="urn:leak" exclude-result-prefixes="leak">
            <xsl:import href="imported.xsl"/>
            <xsl:template match="/"><xsl:call-template name="imported"/></xsl:template>
        </xsl:stylesheet>"#,
            &options,
            &owned_resolver,
        )
        .unwrap();
        let imported_result = imported
            .doc
            .cursor_descendants(imported.doc.root_handle())
            .find(|&node| imported.doc.local_name(node) == Some("result"))
            .unwrap();
        let imported_source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let imported_tx = new_tx(&imported, &imported_source, &params);
        assert!(
            imported_tx
                .sheet
                .inherited_ns_bindings(crate::dom::NodeRef::new(&imported.doc, imported_result))
                .iter()
                .any(|(prefix, uri)| prefix.as_deref() == Some("leak") && uri == "urn:leak")
        );

        let null_alias = crate::xslt::test_support::compile(
            r##"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:z="urn:z" xmlns:p="urn:p">
            <xsl:namespace-alias stylesheet-prefix="p" result-prefix="#default"/>
            <xsl:template match="/"><p:dropped><z:kept/></p:dropped></xsl:template>
        </xsl:stylesheet>"##,
        )
        .unwrap();
        let null_source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let null_tx = new_tx(&null_alias, &null_source, &params);
        let dropped = null_alias
            .doc
            .cursor_descendants(null_alias.doc.root_handle())
            .find(|&node| null_alias.doc.local_name(node) == Some("dropped"))
            .unwrap();
        let bindings = null_tx
            .sheet
            .inherited_ns_bindings(crate::dom::NodeRef::new(&null_tx.sheet.doc, dropped));
        assert!(
            !bindings
                .iter()
                .any(|(prefix, _)| prefix.as_deref() == Some("p"))
        );
        assert!(
            bindings
                .iter()
                .any(|(prefix, uri)| prefix.as_deref() == Some("z") && uri == "urn:z")
        );
    }

    #[test]
    fn transform_observable_dynamic_documents_sort_and_positions() {
        let resolver = |uri: &str| -> Option<String> {
            (uri == "ext.xml").then(|| "<doc><v>one</v><v>two</v><v>three</v></doc>".to_string())
        };
        let opts = TransformationOptions::new();
        let external_for_each = crate::xslt::test_support::transform_str_with_documents(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:template match="/"><xsl:variable name="uri" select="'ext.xml'"/><xsl:for-each select="document($uri)/doc/v"><xsl:message>loop</xsl:message></xsl:for-each></xsl:template>
        </xsl:stylesheet>"#,
        "<r/>",
        &crate::xslt::StylesheetOptions::new(),
        &opts,
    &resolver)
    .unwrap();
        assert_eq!(external_for_each.messages, ["loop", "loop", "loop"]);
        let dynamic_doc = crate::xslt::test_support::transform_str_with_documents(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:template match="/"><out><xsl:variable name="u" select="/r/@href"/><xsl:apply-templates select="document($u)/doc/v"/></out></xsl:template>
            <xsl:template match="v">[<xsl:value-of select="."/>]</xsl:template>
        </xsl:stylesheet>"#,
        r#"<r href="ext.xml"/>"#,
        &crate::xslt::StylesheetOptions::new(),
        &opts,
    &resolver)
    .unwrap()
    .output;
        assert!(dynamic_doc.contains("[one][two][three]"), "{dynamic_doc}");

        let sorted = crate::xslt::test_support::transform_str(
        format!(
            r#"{HEADER}
            <xsl:template match="/"><out><xsl:for-each select="/r/i"><xsl:sort select="position() = 3" order="descending"/><xsl:value-of select="."/></xsl:for-each></out></xsl:template>
            </xsl:stylesheet>"#
        ),
        "<r><i>1</i><i>2</i><i>3</i></r>",
    )
    .unwrap();
        assert!(sorted.contains(">312</out>"), "{sorted}");

        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}
        <xsl:template match="thing"><xsl:message>external</xsl:message><xsl:value-of select="position() = 3"/>:<xsl:value-of select="."/>,</xsl:template>
        </xsl:stylesheet>"#
    ))
    .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let external = Arc::new(
            Document::parse(StringEventReader::from_str(
                "<things><thing>A</thing><thing>B</thing><thing>C</thing></things>",
            ))
            .unwrap(),
        );
        let mut tx = new_tx(&sheet, &source, &params);
        let external_root = tx.workspace.append_document(&external).unwrap();
        ready!(tx, tx.index_templates_for_root(external_root)).unwrap();
        let nodes: Vec<NodeHandle> = tx
            .source()
            .cursor_descendants(external_root)
            .filter(|&node| tx.source().local_name(node) == Some("thing"))
            .collect();
        let mut frames = ContentFrames::new(Vars::new());
        frames.push_apply(&tx, nodes, None, Some(BTreeMap::new()));
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {}
        assert_eq!(messages(&tx), ["external", "external", "external"]);
        let out = tx.out.finish();
        assert!(out.contains("false:A,false:B,true:C,"), "{out}");

        let mut tx = new_tx(&sheet, &source, &params);
        let mut frames = ContentFrames::new(Vars::new());
        frames.push_apply(&tx, Vec::new(), None, Some(BTreeMap::new()));
        assert!(!ready!(tx, frames.step(&mut tx)).unwrap().is_pending());
        let root = tx.source().root_handle();
        assert!(
            ready!(
                tx,
                tx.eval_value(root, "key('missing', 'x')", &Vars::new(), None)
            )
            .unwrap_err()
            .to_string()
            .contains("undeclared key")
        );
    }

    #[test]
    fn external_frames_propagate_per_node_work_limit() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="thing"/></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let external = Arc::new(
            Document::parse(StringEventReader::from_str("<things><thing/></things>")).unwrap(),
        );
        let body = sheet.templates[0].body;
        for apply in [false, true] {
            let mut tx = new_tx(&sheet, &source, &params);
            let root = tx.workspace.append_document(&external).unwrap();
            ready!(tx, tx.index_templates_for_root(root)).unwrap();
            let node = tx
                .source()
                .cursor_descendants(root)
                .find(|&node| tx.source().local_name(node) == Some("thing"))
                .unwrap();
            let mut frames = ContentFrames::new(Vars::new());
            if apply {
                frames.push_apply(&tx, vec![node], None, Some(BTreeMap::new()));
            } else {
                frames.push_for_each(&tx, body, vec![node], None, None);
            }
            tx.default_remaining = Some(Arc::new(U64Cell::new(0)));
            assert!(
                ready!(tx, frames.step(&mut tx))
                    .unwrap_err()
                    .to_string()
                    .contains("XSLT default work limit exceeded")
            );
        }
    }

    #[test]
    fn direct_value_of_preserves_disable_output_escaping() {
        let output = crate::xslt::test_support::transform_str(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output omit-xml-declaration="yes"/>
            <xsl:template match="/r"><out>
                <xsl:value-of select="@a" disable-output-escaping="yes"/>
                <xsl:value-of select="v" disable-output-escaping="yes"/>
            </out></xsl:template>
        </xsl:stylesheet>"#,
            r#"<r a="&lt;a/&gt;"><v>&lt;b/&gt;</v></r>"#,
        )
        .expect("direct value-of transform succeeds");
        assert_eq!(output, "<out><a/><b/></out>");

        let namespace_filter = crate::xslt::test_support::transform_str(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output omit-xml-declaration="yes"/>
            <xsl:template match="/r"><out><xsl:value-of select="v"/></out></xsl:template>
        </xsl:stylesheet>"#,
            r#"<r xmlns:p="urn:p"><p:v>wrong</p:v><v>right</v></r>"#,
        )
        .unwrap();
        assert_eq!(namespace_filter, "<out>right</out>");
    }

    #[test]
    fn transform_namespace_fallback_copy_and_attribute_set_edges() {
        let null_xsl_names_are_literal = crate::xslt::test_support::transform_str(
        format!(
            r#"{HEADER}<xsl:template match="/"><out><template><value-of select="'literal'"/></template></out></xsl:template></xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
        assert!(
            null_xsl_names_are_literal
                .contains(r#"<template><value-of select="'literal'"></value-of></template>"#),
            "{null_xsl_names_are_literal}"
        );

        let extension_decl_scoping = crate::xslt::test_support::transform_str(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:template match="/"><wrap xmlns:e="urn:e" bogus="e"><e:child/></wrap></xsl:template>
        </xsl:stylesheet>"#,
            "<r/>",
        )
        .unwrap();
        assert!(
            extension_decl_scoping.contains("<e:child"),
            "{extension_decl_scoping}"
        );

        let copied_namespace = crate::xslt::test_support::transform_str(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output omit-xml-declaration="yes"/>
            <xsl:template match="/"><out xmlns="urn:out"><xsl:copy-of select="/*/*"/></out></xsl:template>
        </xsl:stylesheet>"#,
        r#"<r><n xmlns="urn:n"/></r>"#,
    )
    .unwrap();
        assert!(
            copied_namespace.contains(r#"<n xmlns="urn:n""#),
            "{copied_namespace}"
        );
        assert!(
            !copied_namespace.contains(r#"<n xmlns="""#),
            "{copied_namespace}"
        );

        let fallback = crate::xslt::test_support::transform_str(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:e="urn:e" extension-element-prefixes="e">
            <xsl:template match="/"><out><e:missing><fallback>bad</fallback><xsl:fallback>good</xsl:fallback></e:missing></out></xsl:template>
        </xsl:stylesheet>"#,
        "<r/>",
    )
    .unwrap();
        assert!(fallback.contains("<out>good</out>"), "{fallback}");
        assert!(!fallback.contains("bad"), "{fallback}");

        let mut attr_sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}
        <xsl:attribute-set name="s"><xsl:attribute name="good">yes</xsl:attribute><xsl:attribute name="bad">bad</xsl:attribute></xsl:attribute-set>
        <xsl:template match="/"><out xsl:use-attribute-sets="s"/></xsl:template>
        </xsl:stylesheet>"#
    ))
    .unwrap();
        let bad = attr_sheet
            .doc
            .cursor_descendants(attr_sheet.doc.root_handle())
            .find(|&node| attr_sheet.doc.attribute(node, "name") == Some("bad"))
            .unwrap();
        Arc::get_mut(&mut attr_sheet.doc)
            .unwrap()
            .set_namespace(bad, "urn:data");
        let attr_source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut attr_tx = new_tx(&attr_sheet, &attr_source, &params);
        let root = attr_source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let out_lit = attr_sheet
            .doc
            .cursor_descendants(attr_sheet.doc.root_handle())
            .find(|&n| attr_sheet.doc.local_name(n) == Some("out"))
            .unwrap();
        ready!(
            attr_tx,
            attr_tx.literal_result_element(out_lit, root, None, None, &mut Vars::new())
        )
        .unwrap();
        let attr_sets = attr_tx.out.finish();
        assert!(attr_sets.contains(r#"good="yes""#), "{attr_sets}");
        assert!(!attr_sets.contains("bad="), "{attr_sets}");

        let attr_copy = crate::xslt::test_support::transform_str(
        format!(
            r#"{HEADER}<xsl:template match="/r"><out><xsl:attribute name="a"><xsl:copy/></xsl:attribute></out></xsl:template></xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
        assert!(attr_copy.contains(r#"a="""#), "{attr_copy}");

        let element_copy_attribute = crate::xslt::test_support::transform_str(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output omit-xml-declaration="yes"/>
            <xsl:template match="/r"><xsl:copy><xsl:attribute name="a">v</xsl:attribute></xsl:copy></xsl:template>
        </xsl:stylesheet>"#,
        "<r/>",
    )
    .unwrap();
        assert_eq!(element_copy_attribute, r#"<r a="v"></r>"#);

        let computed_attributes = crate::xslt::test_support::transform_str(
        r#"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output omit-xml-declaration="yes"/>
            <xsl:template match="/">
                <out xmlns:taken="urn:old" xmlns:bound="urn:bound" xmlns:other="urn:bound" bound:used="yes">
                    <xsl:attribute name="{''}">ignored</xsl:attribute>
                    <xsl:attribute name="xmlns:made" namespace="urn:made">kept</xsl:attribute>
                    <xsl:attribute name="xmlns:forbidden">forbidden</xsl:attribute>
                    <xsl:attribute name="missing:value">ignored</xsl:attribute>
                    <xsl:attribute name="bound:a">bound</xsl:attribute>
                    <xsl:attribute name="other:a">second</xsl:attribute>
                    <xsl:attribute name="bound:b">bee</xsl:attribute>
                    <xsl:attribute name="safe">ok<xsl:comment>bad-comment</xsl:comment><xsl:element name="nested">bad-element</xsl:element><xsl:copy/></xsl:attribute>
                    <inner taken:used="yes"><xsl:attribute name="taken:a" namespace="urn:new">new</xsl:attribute></inner>
                    <xsl:element name="empty" namespace=""/>
                    <xsl:element name="p:named" namespace="urn:named"/>
                </out>
            </xsl:template>
        </xsl:stylesheet>"#,
        "<r/>",
    )
    .unwrap();
        assert!(
            !computed_attributes.contains("ignored"),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("made=\"kept\""),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("urn:made"),
            "{computed_attributes}"
        );
        assert!(
            !computed_attributes.contains("xmlns:made=\""),
            "{computed_attributes}"
        );
        assert!(
            !computed_attributes.contains("forbidden"),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("urn:new"),
            "{computed_attributes}"
        );
        assert!(
            !computed_attributes.contains("bound:a=\"bound\""),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("xmlns:bound=\"urn:bound\""),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("other:a=\"second\""),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("bound:b=\"bee\""),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("taken:used=\"yes\""),
            "{computed_attributes}"
        );
        assert!(
            !computed_attributes.contains("taken:a=\"new\""),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("a=\"new\""),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("<empty"),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("urn:named"),
            "{computed_attributes}"
        );
        assert!(
            computed_attributes.contains("safe=\"ok\""),
            "{computed_attributes}"
        );
        assert!(
            !computed_attributes.contains("bad-comment"),
            "{computed_attributes}"
        );
        assert!(
            !computed_attributes.contains("bad-element"),
            "{computed_attributes}"
        );

        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source =
            Document::parse(StringEventReader::from_str(r#"<r xmlns:p="urn:p"/>"#)).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ns = source
            .cursor_namespaces_in_scope(root)
            .into_iter()
            .find(|&n| source.namespace_node_name(n) == Some("p"))
            .unwrap();
        tx.out.start_element("out");
        tx.out_ns.push(Vec::new());
        let operation =
            shallow_copy_step(NodeRef::new(tx.source(), ns), &tx.materialization).unwrap();
        tx.copy_shallow_misc(operation);
        tx.out.end_element("out");
        tx.out_ns.pop();
        let copied_ns = tx.out.finish();
        assert!(copied_ns.contains(r#"xmlns:p="urn:p""#), "{copied_ns}");
    }

    #[test]
    fn transform_avt_strip_space_choose_edges() {
        let avt = crate::xslt::test_support::transform_str(
        format!(
            r#"{HEADER}<xsl:template match="/"><out v="{{/r/@id}}"/></xsl:template></xsl:stylesheet>"#
        ),
        r#"<r id="7"/>"#,
    )
    .unwrap();
        assert!(avt.contains(r#"v="7""#), "{avt}");

        let stripped = crate::xslt::test_support::transform_str(
        format!(
            r#"{HEADER}<xsl:strip-space elements="*"/><xsl:template match="/"><out><xsl:apply-templates select="/r/a"/></out></xsl:template></xsl:stylesheet>"#
        ),
        "<r><a>   </a></r>",
    )
    .unwrap();
        assert!(stripped.contains("></out>"), "{stripped}");
        assert!(!stripped.contains("   "), "{stripped}");

        let mut space_sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let space_template = space_sheet
            .doc
            .cursor_descendants(space_sheet.doc.root_handle())
            .find(|&n| space_sheet.doc.local_name(n) == Some("template"))
            .unwrap();
        Arc::get_mut(&mut space_sheet.doc).unwrap().set_attribute(
            space_template,
            "space",
            "preserve",
        );
        let space_source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let space_tx = new_tx(&space_sheet, &space_source, &params);
        assert!(
            !space_tx.stylesheet_space_preserve(crate::dom::NodeRef::new(
                &space_tx.sheet.doc,
                space_template
            ))
        );

        let choose = crate::xslt::test_support::transform_str(
        format!(
            r#"{HEADER}<xsl:template match="/"><out><xsl:choose><xsl:when test="false()">never</xsl:when><xsl:otherwise>first</xsl:otherwise><xsl:otherwise>second</xsl:otherwise></xsl:choose></out></xsl:template></xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
        assert!(choose.contains(">first</out>"), "{choose}");

        let first_true_when = crate::xslt::test_support::transform_str(
        format!(
            r#"{HEADER}<xsl:template match="/"><out><xsl:choose><xsl:when test="true()">first</xsl:when><xsl:when test="true()">second</xsl:when><xsl:otherwise>third</xsl:otherwise></xsl:choose></out></xsl:template></xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
        assert!(
            first_true_when.contains(">first</out>"),
            "{first_true_when}"
        );
        assert!(!first_true_when.contains("second"), "{first_true_when}");

        let sheet = crate::xslt::test_support::compile(format!(
        r#"{HEADER}<xsl:strip-space elements="*"/><xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
        let source =
            Document::parse(StringEventReader::from_str("<r><a>   </a><b>x</b></r>")).unwrap();
        let params = BTreeMap::new();
        let tx = new_tx(&sheet, &source, &params);
        let a = source
            .cursor_descendants(source.root_handle().as_node())
            .find(|&n| source.local_name(n) == Some("a"))
            .unwrap();
        let a_text = source.cursor_children(a).next().unwrap();
        let b = source
            .cursor_descendants(source.root_handle().as_node())
            .find(|&n| source.local_name(n) == Some("b"))
            .unwrap();
        let b_text = source.cursor_children(b).next().unwrap();
        assert!(tx.should_strip_source_text(crate::dom::NodeRef::new(tx.source(), a_text)));
        assert!(!tx.should_strip_source_text(crate::dom::NodeRef::new(tx.source(), b_text)));

        for name in ["_", "-", ".", ":", "a"] {
            let mut vars = Vars::new();
            vars.insert_binding(
                name.into(),
                VarBinding::rtf("ok".into(), Some(source.root_handle().as_node())),
            );
            assert!(
                tx.rtf_nodes_of_bare_variable(&format!("${name}"), &vars)
                    .is_some(),
                "RTF variable name {name:?} was not recognized"
            );
        }
    }

    #[test]
    fn variable_ref_scanning_skips_literals_and_empty_names() {
        let mut refs = BTreeSet::new();
        collect_variable_refs(r"'x $bad' $good", &mut refs);
        assert_eq!(refs, BTreeSet::from([String::from("good")]));
        collect_variable_refs("$ + $", &mut refs);
        assert_eq!(refs, BTreeSet::from([String::from("good")]));
    }

    #[test]
    fn mutant_workspace_call_rejects_unrelated_names() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let tx = new_tx(&sheet, &source, &params);
        assert!(
            tx.workspace_call(
                "definitely-not-node-set",
                &[Value::Rtf("x".into(), Some(source.root_handle().as_node()))]
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn static_operand_and_document_fallbacks_report_errors() {
        for body in [
            r#"<xsl:value-of select="current("/>"#,
            r#"<xsl:if test="("/>"#,
            r#"<xsl:variable name="v" select="document("/>"#,
            r#"<xsl:copy-of select="document("/>"#,
            r#"<out a="{document(}"/>"#,
        ] {
            crate::xslt::test_support::compile(format!(
                r#"{HEADER}<xsl:template match="/">{body}</xsl:template></xsl:stylesheet>"#
            ))
            .unwrap_err();
        }

        let avt = crate::xslt::test_support::transform_str(
        format!(
            r#"{HEADER}<xsl:template match="/"><out a="{{document('')/*/@version}}"/></xsl:template></xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
        assert!(avt.contains(r#"a="1.0""#), "{avt}");

        let unbound = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="missing:r"><out/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let output = unbound
            .collect_transform(&Document::parse(StringEventReader::from_str("<r/>")).unwrap())
            .unwrap()
            .output;
        assert!(!output.contains("<out"));
    }

    #[test]
    fn mutant_two_arg_format_number_does_not_use_empty_named_format() {
        let mut sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let empty_named = DecimalFormat {
            nan: "EMPTY-NAMED".into(),
            ..DecimalFormat::default()
        };
        Arc::get_mut(&mut sheet.decimal_formats)
            .unwrap()
            .insert(Some(String::new()), empty_named);
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let out = ready!(
            tx,
            tx.eval_value(
                source
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
                "format-number(number('not-a-number'), '0')",
                &Vars::new(),
                None,
            )
        )
        .unwrap()
        .into_string(&source);
        assert_eq!(out, "NaN");
    }

    #[test]
    fn mutant_literal_info_keeps_unprefixed_attributes_out_of_namespaces() {
        let aliased = crate::xslt::test_support::transform_str(
            r##"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns="urn:src"
            xmlns:r="urn:result">
            <xsl:namespace-alias stylesheet-prefix="#default" result-prefix="r"/>
            <xsl:template match="/"><e a="v"/></xsl:template>
        </xsl:stylesheet>"##,
            "<r/>",
        )
        .unwrap();
        assert!(aliased.contains(r#" a="v""#), "{aliased}");
        assert!(!aliased.contains(":a=\"v\""), "{aliased}");

        let unaliased = crate::xslt::test_support::transform_str(
            r#"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:template match="/"><outer xmlns="urn:o" a="v"/></xsl:template>
        </xsl:stylesheet>"#,
            "<r/>",
        )
        .unwrap();
        assert!(
            unaliased.contains(r#"<outer xmlns="urn:o" a="v""#),
            "{unaliased}"
        );

        let null_alias_sheet = crate::xslt::test_support::compile(
            r##"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:r="urn:r">
            <xsl:namespace-alias stylesheet-prefix="#default" result-prefix="r"/>
            <xsl:template match="/"><e a="v"/></xsl:template>
        </xsl:stylesheet>"##,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let tx = new_tx(&null_alias_sheet, &source, &params);
        let null_alias_e = null_alias_sheet
            .doc
            .cursor_descendants(null_alias_sheet.doc.root_handle())
            .find(|&n| null_alias_sheet.doc.local_name(n) == Some("e"))
            .unwrap();
        let null_alias_info = tx
            .sheet
            .literal_info(crate::dom::NodeRef::new(&tx.sheet.doc, null_alias_e));
        assert!(
            null_alias_info
                .attrs
                .iter()
                .any(|(name, value)| name == "a" && value == "v")
        );
        assert!(!null_alias_info.attrs.iter().any(|(name, _)| name == "r:a"));

        let null_sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><e a="v"/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let tx = new_tx(&null_sheet, &source, &params);
        let null_e = null_sheet
            .doc
            .cursor_descendants(null_sheet.doc.root_handle())
            .find(|&n| null_sheet.doc.local_name(n) == Some("e"))
            .unwrap();
        let null_info = tx
            .sheet
            .literal_info(crate::dom::NodeRef::new(&tx.sheet.doc, null_e));
        assert_eq!(
            null_info
                .ns_bindings
                .iter()
                .filter(|(prefix, uri)| prefix.is_none() && uri.is_empty())
                .count(),
            1
        );
    }

    #[test]
    fn exslt_call_declines_unsupported_names_in_each_namespace() {
        let sheet =
            crate::xslt::test_support::compile(format!("{HEADER}</xsl:stylesheet>")).unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let tx = new_tx(&sheet, &source, &params);
        let root = source.root_handle().as_node();
        for uri in [
            "http://exslt.org/math",
            "http://exslt.org/sets",
            "http://exslt.org/strings",
            "http://exslt.org/common",
            "urn:not-exslt",
        ] {
            let result = tx
                .exslt_call(
                    uri,
                    "unsupported",
                    &[],
                    crate::dom::NodeRef::new(tx.source().as_navigator(), root),
                )
                .unwrap();
            assert!(result.is_none(), "{uri}");
        }
    }

    #[test]
    fn internal_exslt_and_sort_boundaries_are_observable() {
        let mut sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:math="http://exslt.org/math"
            xmlns:set="http://exslt.org/sets">
            <xsl:template match="/">
                <xsl:for-each select="/r/item">
                    <xsl:sort xmlns:q="urn:q" select="position() = last()"
                        data-type="{concat('te', substring('xt', 1 + count(q:*) * 0))}"
                        order="{substring('ascendingdescending', 1 + count(q:*) * 9, 10)}"/>
                    <xsl:sort xmlns:q="urn:q" select="count(q:child)" data-type="number" order="descending"/>
                </xsl:for-each>
            </xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
        sheet.namespaces = sheet
            .namespaces
            .iter()
            .filter(|(prefix, _)| prefix != "q")
            .cloned()
            .collect::<Vec<_>>()
            .into();
        let source = Document::parse(StringEventReader::from_str(r#"<r><marker xmlns="urn:q"/><n id="nan">bad</n><n id="lo">1</n><n id="hi">9</n><item id="a"><child xmlns="urn:q"/><child xmlns="urn:q"/></item><item id="b"/></r>"#))
    .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let nodes: Vec<NodeHandle> = source
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .filter(|&node| source.local_name(node) == Some("n"))
            .collect();

        for local in ["highest", "lowest"] {
            let result = tx
                .exslt_call(
                    "http://exslt.org/math",
                    local,
                    &[Value::Nodes(nodes.clone())],
                    crate::dom::NodeRef::new(tx.source().as_navigator(), root),
                )
                .unwrap()
                .unwrap();
            assert!(matches!(result, Value::Nodes(ref selected) if selected.is_empty()));
        }

        for local in ["leading", "trailing"] {
            let result = tx
                .exslt_call(
                    "http://exslt.org/sets",
                    local,
                    &[Value::Nodes(nodes.clone()), Value::Nodes(Vec::new())],
                    crate::dom::NodeRef::new(tx.source().as_navigator(), root),
                )
                .unwrap()
                .unwrap();
            assert!(matches!(result, Value::Nodes(ref selected) if selected == &nodes));
        }

        let for_each = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("for-each"))
            .unwrap();
        let items: Vec<NodeHandle> = source
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .filter(|&node| source.local_name(node) == Some("item"))
            .collect();
        assert_eq!(
            ready!(
                tx,
                tx.sort_nodes(for_each, root, items.clone(), &Vars::new())
            )
            .unwrap(),
            [items[1], items[0]]
        );
        let charged = crate::SyncCell::new(0);
        let meter = |units| {
            charged.set(charged.get() + units);
            Ok(())
        };
        tx.work_meter = Some(&meter);
        assert_eq!(
            ready!(
                tx,
                tx.sort_nodes(for_each, root, items.clone(), &Vars::new())
            )
            .unwrap(),
            [items[1], items[0]]
        );
        assert!(charged.get() >= 8);
        drop(tx);
    }

    #[test]
    #[expect(clippy::too_many_lines, reason = "focused number/cache boundary table")]
    fn internal_number_cache_and_formatting_boundaries_are_observable() {
        let mut sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:template match="/">
                <xsl:number/>
                <xsl:number value="12345" grouping-size="3" grouping-separator=","/>
                <xsl:number level="multiple" count="section|item" from="root"/>
                <xsl:number level="any" count="item" from="reset"/>
                <xsl:number count="item"/>
                <xsl:number value="12345" grouping-size="0" grouping-separator=","/>
                <xsl:number value="12345" grouping-size="3"/>
                <xsl:number xmlns:p="urn:p" count="p:item" from="p:stop"/>
                <xsl:number level="multiple" count="outer|section|item" from="section"/>
                <xsl:number count="section"/>
                <xsl:number xmlns:p="urn:p" value="count(p:item)"
                    format="{substring('1a', 1 + count(p:item), 1)}"
                    grouping-size="{count(p:item)}"
                    grouping-separator="{substring(',', 1, count(p:item) * 0 + 1)}"/>
                <xsl:number xmlns:p="urn:p" level="multiple" count="p:item" from="p:stop"/>
                <xsl:number xmlns:p="urn:p" count="p:item" from="p:stop"/>
                <xsl:number xmlns:p="urn:p" level="any" count="p:item" from="p:stop"/>
                <xsl:number value="1234" grouping-size="1" grouping-separator=","/>
                <xsl:number xmlns:p="urn:p" value="1234"
                    grouping-size="{count(p:item)}"
                    grouping-separator="{substring(',', count(p:item), 1)}"/>
            </xsl:template>
        </xsl:stylesheet>"#,
        )
        .unwrap();
        sheet.namespaces = sheet
            .namespaces
            .iter()
            .filter(|(prefix, _)| prefix != "p")
            .cloned()
            .collect::<Vec<_>>()
            .into();
        let source = Document::parse(StringEventReader::from_str(
            r#"<root>
            <section><item/><item id="nested"/></section>
            <reset/><item/><item id="last"/>
            <stop xmlns="urn:p"><item/><item id="prefixed"><item/></item></stop>
            <outer><section><item/><item id="deep"/></section></outer>
            <item xmlns="urn:p"><stop><other id="boundary"/></stop></item>
        </root>"#,
        ))
        .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let numbers: Vec<NodeHandle> = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .filter(|&node| sheet.doc.local_name(node) == Some("number"))
            .collect();
        let nested = source
            .cursor_descendants(source.root_handle().as_node())
            .find(|&node| source.attribute(node, "id") == Some("nested"))
            .unwrap();
        let last = source
            .cursor_descendants(source.root_handle().as_node())
            .find(|&node| source.attribute(node, "id") == Some("last"))
            .unwrap();
        let prefixed = source
            .cursor_descendants(source.root_handle().as_node())
            .find(|&node| source.attribute(node, "id") == Some("prefixed"))
            .unwrap();
        let deep = source
            .cursor_descendants(source.root_handle().as_node())
            .find(|&node| source.attribute(node, "id") == Some("deep"))
            .unwrap();
        let boundary = source
            .cursor_descendants(source.root_handle().as_node())
            .find(|&node| source.attribute(node, "id") == Some("boundary"))
            .unwrap();
        let vars = Vars::new();

        assert_eq!(
            ready!(tx, tx.number_value(numbers[0], nested, &vars)).unwrap(),
            "2"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[1], nested, &vars)).unwrap(),
            "12,345"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[2], nested, &vars)).unwrap(),
            "1.2"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[3], last, &vars)).unwrap(),
            "2"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[4], last, &vars)).unwrap(),
            "2"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[5], nested, &vars)).unwrap(),
            "12345"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[6], nested, &vars)).unwrap(),
            "12345"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[7], prefixed, &vars)).unwrap(),
            "2"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[8], deep, &vars)).unwrap(),
            "2"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[9], deep, &vars)).unwrap(),
            "1"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[10], prefixed, &vars)).unwrap(),
            "a"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[11], prefixed, &vars)).unwrap(),
            "2"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[12], boundary, &vars)).unwrap(),
            ""
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[13], prefixed, &vars)).unwrap(),
            "2"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[14], prefixed, &vars)).unwrap(),
            "1,2,3,4"
        );
        assert_eq!(
            ready!(tx, tx.number_value(numbers[15], prefixed, &vars)).unwrap(),
            "1,2,3,4"
        );

        let parent = source.cursor_parent(last).unwrap();
        assert_eq!(
            ready!(tx, tx.sibling_position(numbers[0], last, None, None)).unwrap(),
            2
        );
        assert_eq!(
            ready!(tx, tx.any_number(numbers[0], last, None, None)).unwrap(),
            4
        );
        let (_, siblings, any) = tx.test_number_cache_state();
        assert_eq!(siblings, 2);
        assert!(any);

        let stale = source.revision().wrapping_add(1);
        tx.test_force_number_cache_revision(stale);
        assert_eq!(
            ready!(tx, tx.sibling_position(numbers[0], last, None, None)).unwrap(),
            2
        );
        assert_eq!(tx.test_number_cache_state(), (source.revision(), 1, false));
        ready!(tx, tx.any_number(numbers[0], last, None, None)).unwrap();
        let stale = source.revision().wrapping_add(1);
        tx.test_force_number_cache_revision(stale);
        ready!(tx, tx.any_number(numbers[0], last, None, None)).unwrap();
        assert_eq!(tx.test_number_cache_state(), (source.revision(), 0, true));

        let attribute = source.cursor_attributes(nested).next().unwrap();
        assert_eq!(
            ready!(tx, tx.sibling_position(numbers[0], attribute, None, None)).unwrap(),
            1
        );
        assert_eq!(
            ready!(
                tx,
                tx.single_number(numbers[4], source.root_handle().as_node())
            )
            .unwrap(),
            None
        );
        assert_eq!(source.cursor_parent(last), Some(parent));
    }

    #[test]
    fn single_number_stops_at_from_boundary() {
        let mut sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:template match="/">
                <xsl:number xmlns:p="urn:p" count="p:item" from="p:stop"/>
            </xsl:template>
        </xsl:stylesheet>"#,
        )
        .unwrap();
        sheet.namespaces = Arc::from([]);
        let source = Document::parse(StringEventReader::from_str(
            r#"<root><item xmlns="urn:p"><stop><other id="target"/></stop></item></root>"#,
        ))
        .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let instr = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("number"))
            .unwrap();
        let target = source
            .cursor_descendants(source.root_handle().as_node())
            .find(|&node| source.attribute(node, "id") == Some("target"))
            .unwrap();
        assert_eq!(ready!(tx, tx.single_number(instr, target)).unwrap(), None);
    }

    #[test]
    fn number_walks_charge_work_and_survive_detached_tree_appends() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:template match="/"><xsl:number/></xsl:template>
        </xsl:stylesheet>"#,
        )
        .unwrap();
        let source =
            Document::parse(StringEventReader::from_str("<root><i/>t<i/><i/></root>")).unwrap();
        let owned = Document::from_document(&source).unwrap();
        let items: Vec<NodeHandle> = owned
            .cursor_descendants(owned.root_handle().as_node())
            .filter(|&node| owned.local_name(node) == Some("i"))
            .collect();
        let text = owned
            .cursor_descendants(owned.root_handle().as_node())
            .find(|&node| owned.kind(node) == NodeKind::Text)
            .unwrap();
        let instr = sheet
            .doc
            .cursor_descendants(sheet.doc.root_handle())
            .find(|&node| sheet.doc.local_name(node) == Some("number"))
            .unwrap();
        let charged = crate::SyncCell::new(0);
        let meter = |units| {
            charged.set(charged.get() + units);
            Ok(())
        };
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        tx.workspace = Workspace::Owned(owned);
        tx.work_meter = Some(&meter);
        macro_rules! number_all {
            ($tx:ident) => {{
                assert_eq!(
                    ready!($tx, $tx.any_number(instr, items[2], None, None)).unwrap(),
                    3
                );
                assert_eq!(
                    ready!($tx, $tx.sibling_position(instr, items[2], None, None)).unwrap(),
                    3
                );
                assert_eq!(
                    ready!($tx, $tx.any_number(instr, items[2], Some("i"), None)).unwrap(),
                    3
                );
                assert_eq!(
                    ready!($tx, $tx.sibling_position(instr, items[2], Some("i"), None)).unwrap(),
                    3
                );
                assert_eq!(
                    ready!($tx, $tx.sibling_position(instr, text, Some("i"), None)).unwrap(),
                    1
                );
            }};
        }

        // Each walk charges the nodes it visits: 6 per tree walk, 4 per child-list walk.
        number_all!(tx);
        assert_eq!(charged.get(), 6 + 4 + 6 + 4 + 4);

        let before = tx.source().revision();
        let ops = [
            crate::xslt::result::RtfOp::Start {
                name: "x".into(),
                attrs: Vec::new(),
            },
            crate::xslt::result::RtfOp::End,
        ];
        tx.append_detached_fragment(&ops).unwrap();
        assert_ne!(tx.source().revision(), before);
        assert_eq!(
            tx.test_number_cache_state(),
            (tx.source().revision(), 1, true)
        );
        // The cached streams survive the append; only the uncached walk charges again.
        number_all!(tx);
        assert_eq!(charged.get(), 24 + 4);

        // An append does not revive streams that were already stale before it.
        tx.test_force_number_cache_revision(u64::MAX);
        tx.append_detached_fragment(&ops).unwrap();
        assert_eq!(tx.test_number_cache_state().0, u64::MAX);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "focused workspace/key boundary table"
    )]
    fn internal_workspace_key_and_context_state_boundaries_are_observable() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:key xmlns:p="urn:p" name="k" match="p:item" use="@code"/>
            <xsl:key xmlns:p="urn:p" name="k2" match="p:item" use="count(p:child)"/>
            <xsl:template match="/"/>
        </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
        r#"<root xmlns:p="urn:p"><p:item code="a"><p:child/></p:item><p:item code="b"/></root>"#,
    ))
    .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().document_element_handle().unwrap();

        let first_doc = Document::parse(StringEventReader::from_str("<first/>")).unwrap();
        let first_root = tx.workspace.append_document(&first_doc).unwrap();
        let second_doc = Document::parse(StringEventReader::from_str("<second/>")).unwrap();
        let second_root = tx.workspace.append_document(&second_doc).unwrap();
        tx.workspace_docs
            .insert((false, "first.xml".into()), first_root);
        tx.workspace_docs
            .insert((false, "second.xml".into()), second_root);
        assert!(matches!(
            ready!(tx, tx.document_value(&[Value::Str("first.xml".into())])).unwrap(),
            Value::Nodes(nodes) if nodes == vec![first_root]
        ));
        ready!(
            tx,
            tx.document_value(&[
                Value::Str("first.xml".into()),
                Value::Str("second.xml".into()),
            ])
        )
        .unwrap_err();
        let uri_doc = Document::parse(StringEventReader::from_str(
            "<uris><u>first.xml</u><u>second.xml</u></uris>",
        ))
        .unwrap();
        let uri_root = tx.workspace.append_document(&uri_doc).unwrap();
        let uri_nodes: Vec<_> = tx
            .source()
            .cursor_descendants(uri_root)
            .filter(|&node| tx.source().local_name(node) == Some("u"))
            .collect();
        assert!(matches!(
            ready!(tx, tx.document_value(&[Value::Nodes(uri_nodes)])).unwrap(),
            Value::Nodes(nodes) if nodes == vec![first_root, second_root]
        ));

        ready!(tx, tx.ensure_key_index("k", tx.source().root_handle())).unwrap();
        let keyed = tx.lookup_key_nodes(tx.source().root_handle(), "k", &["b".into(), "a".into()]);
        assert_eq!(keyed.len(), 2);
        assert!(tx.source().node_ordinal(keyed[0]) < tx.source().node_ordinal(keyed[1]));
        ready!(tx, tx.ensure_key_index("k2", tx.source().root_handle())).unwrap();
        assert_eq!(
            tx.lookup_key_nodes(tx.source().root_handle(), "k2", &["1".into()]),
            vec![keyed[0]]
        );
        let secondary = Document::parse(StringEventReader::from_str(
            r#"<secondary xmlns:p="urn:p"><p:item code="secondary"/></secondary>"#,
        ))
        .unwrap();
        let secondary_root = tx.workspace.append_document(&secondary).unwrap();
        ready!(tx, tx.ensure_key_index("k", secondary_root)).unwrap();
        let secondary_keyed = tx.lookup_key_nodes(secondary_root, "k", &["secondary".into()]);
        assert_eq!(secondary_keyed.len(), 1);
        assert_eq!(tx.source().root_of(secondary_keyed[0]), secondary_root);

        tx.ctx_position = 3;
        tx.ctx_size = 5;
        let dynamic = tx.compiled("concat(position(), '/', last())").unwrap();
        assert_eq!(
            ready!(tx, tx.evaluate_dynamic(&dynamic, root))
                .unwrap()
                .into_string(&source),
            "3/5"
        );
        tx.ctx_position = 7;
        tx.ctx_size = 9;
        assert_eq!(
            ready!(
                tx,
                tx.eval_value_at(
                    root,
                    "concat(position(), '/', last())",
                    &Vars::new(),
                    None,
                    2,
                    4
                )
            )
            .unwrap()
            .into_string(&source),
            "2/4"
        );
        assert_eq!((tx.ctx_position, tx.ctx_size), (7, 9));
        ready!(tx, tx.eval_value_at(root, "1 +", &Vars::new(), None, 2, 4)).unwrap_err();
        assert_eq!((tx.ctx_position, tx.ctx_size), (7, 9));
        tx.no_attr_target.set(true);
        tx.text_only_content.set(true);
        ready!(
            tx,
            tx.body_to_rtf(sheet.templates[0].body, root, &Vars::new())
        )
        .unwrap();
        assert!(tx.no_attr_target.get());
        assert!(tx.text_only_content.get());
        tx.ctx_position = 3;
        tx.ctx_size = 5;

        let saved_node = tx.current_node.get();
        let saved_owner = tx.current_owner.get();
        let owner = sheet.keys[0].node;
        let vars = Vars::new();
        ready!(tx, tx.eval_value(root, "1 +", &vars, owner.into())).unwrap_err();
        assert_eq!(tx.current_node.get(), saved_node);
        assert_eq!(tx.current_owner.get(), saved_owner);
        assert!(
            ready!(
                tx,
                tx.eval_value_basic(root, "position() = 3 and last() = 5", &vars, Some(owner))
            )
            .unwrap()
            .to_boolean()
        );
        assert!(
            !ready!(
                tx,
                tx.eval_value_basic(root, "current()/@missing", &vars, Some(owner))
            )
            .unwrap()
            .to_boolean()
        );
        assert!(
            ready!(
                tx,
                tx.eval_bool(root, "position() = 3 and last() = 5", &vars, owner.into())
            )
            .unwrap()
        );
        assert_eq!(tx.current_node.get(), saved_node);
        assert_eq!(tx.current_owner.get(), saved_owner);

        tx.base_ctx = None;
        assert!(ready!(tx, tx.eval_bool(root, "true()", &vars, Some(owner))).unwrap());
        assert_eq!(tx.current_node.get(), saved_node);
        assert_eq!(tx.current_owner.get(), saved_owner);
        ready!(
            tx,
            tx.eval_value_at(
                root,
                "position() = 2 and last() = 4",
                &vars,
                Some(owner),
                2,
                4,
            )
        )
        .unwrap();
        assert_eq!(tx.current_node.get(), saved_node);
        assert_eq!(tx.current_owner.get(), saved_owner);
        assert!(
            ready!(
                tx,
                tx.eval_bool(root, "position() = 3 and last() = 5", &vars, Some(owner))
            )
            .unwrap()
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "checks related document dispatch and diagnostic cases against shared state"
    )]
    fn internal_document_dispatch_and_diagnostics_are_observable() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:key name="k" match="item" use="@code"/>
            <xsl:strip-space elements="*"/>
            <xsl:template match="item"><first/></xsl:template>
            <xsl:template match="item"><second/></xsl:template>
            <xsl:template match="item" mode="m"><mode/></xsl:template>
            <xsl:template match="/"/>
        </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(r#"<r><uri>one.xml</uri><uri>missing.xml</uri><item code="a"/><item code="b"/><space> </space></r>"#))
    .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().document_element_handle().unwrap();
        let vars = Vars::new();

        for (expr, expected) in [
            (
                "key('k')",
                "wrong number of arguments for host function 'key'",
            ),
            ("key('missing', 'x')", "key() references an undeclared key"),
            (
                "format-number(1)",
                "wrong number of arguments for host function 'format-number'",
            ),
        ] {
            let error = ready!(tx, tx.eval_value(root, expr, &vars, None))
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{expr}: {error}");
        }

        let one = Document::parse(StringEventReader::from_str("<one/>")).unwrap();
        let one_root = tx.workspace.append_document(&one).unwrap();
        tx.workspace_docs
            .insert((false, "one.xml".into()), one_root);
        assert_eq!(
            evaluate_document(&mut tx, root, "document(/r/uri)", &vars, None, &|_| None).unwrap(),
            Value::Nodes(vec![one_root])
        );
        let missing = Document::parse(StringEventReader::from_str("<missing/>")).unwrap();
        let missing_root = tx.workspace.append_document(&missing).unwrap();
        tx.workspace_docs
            .insert((false, "missing.xml".into()), missing_root);
        assert_eq!(
            ready!(tx, tx.eval_value(root, "document(/r/uri)", &vars, None)).unwrap(),
            Value::Nodes(vec![one_root, missing_root])
        );
        assert_eq!(
            ready!(tx, tx.eval_value(root, "document(/r/none)", &vars, None)).unwrap(),
            Value::Nodes(Vec::new())
        );

        let items: Vec<NodeHandle> = tx
            .source()
            .cursor_descendants(root)
            .filter(|&node| tx.source().local_name(node) == Some("item"))
            .collect();
        let id = ready!(tx, tx.eval_value(root, "generate-id(/r/item)", &vars, None))
            .unwrap()
            .into_string(&source);
        assert_eq!(
            id,
            Transform::generate_id(crate::dom::NodeRef::new(
                tx.source().as_navigator(),
                items[0]
            ))
        );

        for invalid in ["$bad?", "$!", "$a/b"] {
            assert!(tx.rtf_nodes_of_bare_variable(invalid, &vars).is_none());
        }

        let (body, _) = tx.find_template(items[0], None, None).unwrap();
        let selected = sheet
            .doc
            .node(body)
            .expect("source node")
            .child_elements()
            .next()
            .and_then(|node| sheet.doc.local_name(node.as_node().handle()));
        assert_eq!(selected, Some("second"));
        let (mode_body, _) = tx.find_template(items[0], Some("m"), None).unwrap();
        let selected = sheet
            .doc
            .node(mode_body)
            .expect("source node")
            .child_elements()
            .next()
            .and_then(|node| sheet.doc.local_name(node.as_node().handle()));
        assert_eq!(selected, Some("mode"));

        let space = tx
            .source()
            .cursor_descendants(root)
            .find(|&node| tx.source().local_name(node) == Some("space"))
            .unwrap();
        let text = tx.source().cursor_children(space).next().unwrap();
        assert!(tx.should_strip_source_text(crate::dom::NodeRef::new(tx.source(), text)));

        let resolver =
            |uri: &str| (uri == "loaded.xml").then(|| "<loaded><v/></loaded>".to_string());
        assert_eq!(
            evaluate_document(
                &mut tx,
                root,
                "document('absent.xml')",
                &vars,
                None,
                &resolver
            )
            .unwrap(),
            Value::Nodes(Vec::new())
        );
        assert!(
            matches!(evaluate_document(&mut tx, root, "document('loaded.xml')", &vars, None, &resolver).unwrap(),
        Value::Nodes(nodes) if nodes.len() == 1)
        );
        drop(tx);
    }

    #[test]
    fn disable_output_marker_requires_both_private_namespace_and_local_name() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"/></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<source/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let copied = Arc::new(Document::parse(StringEventReader::from_str(&(format!(
        r#"<r xmlns:i="{INTERNAL_NS}"><{DOE_MARKER}>plain</{DOE_MARKER}><i:other>private</i:other></r>"#
    ))))
    .unwrap());
        tx.out.start_element("out");
        let mut frames = ContentFrames::new(Vars::new());
        for child in copied
            .child_elements(
                copied
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            )
            .map(|element| element.as_node().handle())
        {
            frames
                .copy_one(&mut tx, child, Some(Arc::<Document>::clone(&copied)))
                .unwrap();
            while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {}
        }
        tx.out.end_element("out");
        let output = tx.out.finish();
        assert!(output.contains(&format!("<{DOE_MARKER}")), "{output}");
        assert!(
            output.contains(&format!(">plain</{DOE_MARKER}>")),
            "{output}"
        );
        assert!(output.contains("<i:other"), "{output}");
        assert!(output.contains("private</i:other>"), "{output}");
    }

    #[test]
    fn mutant_expand_avt_parses_unclosed_expression_as_expression() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(r#"<r id="expanded"/>"#)).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let expanded = ready!(
            tx,
            tx.expand_avt(
                "{/r/@id",
                source
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
                &Vars::new(),
                None,
            )
        )
        .unwrap();
        assert_eq!(expanded, "expanded");
    }

    #[test]
    fn frame_text_and_comment_copy_propagate_writer_meter_failures() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="text()"><xsl:copy/></xsl:template>
            <xsl:template match="comment()"><xsl:copy/></xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            &(format!(
                "<r>long enough text<!--{}--></r>",
                "long comment ".repeat(8)
            )),
        ))
        .unwrap();
        let root = source
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let meter = |units: u64| {
            if units >= 40 {
                Err(Error::depth_limit_exceeded(Position::START).with_context("rejected output"))
            } else {
                Ok(())
            }
        };
        let params = BTreeMap::new();
        for node in source.cursor_children(root) {
            let mut tx = new_tx(&sheet, &source, &params);
            tx.out = ResultWriter::with_meter(sheet.output.as_ref().clone(), Some(&meter));
            let mut frames = ContentFrames::new(Vars::new());
            frames.apply_one(&mut tx, node, None, None, None).unwrap();
            let error = loop {
                match ready!(tx, frames.step(&mut tx)) {
                    Ok(FrameProgress::Pending) => {}
                    Ok(FrameProgress::Complete) => {
                        panic!("xsl:copy did not try to serialize the source node")
                    }
                    Err(error) => break error,
                }
            };
            assert!(error.to_string().contains("rejected output"), "{error}");
            frames.unwind(&mut tx);
        }
    }

    #[test]
    fn built_in_text_fallback_propagates_writer_meter_failure() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"/></xsl:stylesheet>"#
        ))
        .unwrap();
        let source =
            Document::parse(StringEventReader::from_str("<r>long enough text</r>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let meter = |units: u64| {
            if units >= 40 {
                Err(Error::depth_limit_exceeded(Position::START)
                    .with_context("rejected built-in text"))
            } else {
                Ok(())
            }
        };
        tx.out = ResultWriter::with_meter(sheet.output.as_ref().clone(), Some(&meter));
        let node = source
            .cursor_first_child(
                source
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            )
            .unwrap();
        let mut frames = ContentFrames::new(Vars::new());
        let error = frames
            .apply_one(&mut tx, node, None, None, None)
            .unwrap_err();
        assert!(
            error.to_string().contains("rejected built-in text"),
            "{error}"
        );
        drop(tx);
    }

    #[test]
    fn instantiate_node_preserves_stylesheet_character_data_and_reports_write_errors() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:output method="text"/>
            <xsl:template match="/" xml:space="preserve">lead<![CDATA[ & tail]]></xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let template = sheet
            .templates
            .iter()
            .find(|t| t.pattern.as_ref() == "/")
            .unwrap()
            .body;
        let text_nodes: Vec<_> = sheet
            .doc
            .cursor_children(template)
            .filter(|&node| matches!(sheet.doc.kind(node), NodeKind::Text | NodeKind::CData))
            .collect();
        assert_ne!(text_nodes.len(), 0);
        let mut tx = new_tx(&sheet, &source, &params);
        let root = source.root_handle().as_node();
        for node in &text_nodes {
            ready!(
                tx,
                tx.instantiate_node(*node, root, None, None, &mut Vars::new())
            )
            .unwrap();
        }
        let expected: String = text_nodes
            .iter()
            .map(|&node| sheet.doc.node_text(node).unwrap())
            .collect();
        assert_eq!(tx.out.finish(), expected);

        let reject = |_: u64| {
            Err(Error::depth_limit_exceeded(Position::START)
                .with_context("stylesheet text rejected"))
        };
        let mut tx = new_tx(&sheet, &source, &params);
        tx.out = ResultWriter::with_meter(sheet.output.as_ref().clone(), Some(&reject));
        let error = ready!(
            tx,
            tx.instantiate_node(text_nodes[0], root, None, None, &mut Vars::new())
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("stylesheet text rejected"),
            "{error}"
        );
    }

    #[test]
    fn instantiate_node_retains_preserved_and_adjacent_whitespace() {
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        for (body, expected) in [
            (
                r#"<xsl:template match="/" xml:space="preserve"> </xsl:template>"#,
                " ",
            ),
            (
                r#"<xsl:template match="/"> <![CDATA[x]]></xsl:template>"#,
                " x",
            ),
        ] {
            let sheet = crate::xslt::test_support::compile(format!(
                r#"{HEADER}<xsl:output method="text"/>{body}</xsl:stylesheet>"#
            ))
            .unwrap();
            let template = sheet
                .templates
                .iter()
                .find(|template| template.pattern.as_ref() == "/")
                .unwrap()
                .body;
            let mut tx = new_tx(&sheet, &source, &params);
            for child in sheet.doc.cursor_children(template) {
                if matches!(sheet.doc.kind(child), NodeKind::Text | NodeKind::CData) {
                    ready!(
                        tx,
                        tx.instantiate_node(
                            child,
                            source.root_handle().as_node(),
                            None,
                            None,
                            &mut Vars::new()
                        )
                    )
                    .unwrap();
                }
            }
            assert_eq!(tx.out.finish(), expected);
        }
    }

    #[test]
    fn instantiate_node_retains_whitespace_adjacent_to_cdata_without_xml_space() {
        let mut document = Document::parse(StringEventReader::from_str(
            &(format!(
                r#"{HEADER}<xsl:output method="text"/><xsl:template match="/"/></xsl:stylesheet>"#
            )),
        ))
        .unwrap();
        let body = document
            .cursor_descendants(document.root_handle().as_node())
            .find(|&node| document.local_name(node) == Some("template"))
            .unwrap();
        let whitespace = document.create_text_handle(" ").unwrap();
        let cdata = document.create_cdata_handle("x").unwrap();
        document.append_child(body, whitespace);
        document.append_child(body, cdata);
        let sheet = Stylesheet::compile(document)
            .unwrap()
            .into_result()
            .unwrap();
        let template = sheet
            .templates
            .iter()
            .find(|template| template.pattern.as_ref() == "/")
            .unwrap()
            .body;
        let whitespace = sheet.doc.cursor_first_child(template).unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        assert!(!tx.stylesheet_space_preserve(crate::dom::NodeRef::new(&tx.sheet.doc, whitespace)));
        ready!(
            tx,
            tx.instantiate_node(
                whitespace,
                source.root_handle().as_node(),
                None,
                None,
                &mut Vars::new()
            )
        )
        .unwrap();
        assert_eq!(tx.out.finish(), " ");
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn borrowed_workspace_reads_attributes_without_copying_the_source() {
        let doc = Document::parse(StringEventReader::from_str("<r a='v'/>")).unwrap();
        let read_only = crate::dom::ReadOnlyDocument::from_document(&doc)
            .expect("document fits read-only storage");
        let workspace = Workspace::Borrowed(Box::new(
            CompositeNavigator::new(&read_only, false).unwrap(),
        ));
        assert_eq!(
            workspace
                .attribute(
                    read_only
                        .document_element_handle()
                        .map(crate::dom::ElementHandle::as_node)
                        .unwrap(),
                    "a"
                )
                .as_deref(),
            Some("v")
        );
    }

    #[test]
    fn applying_stripped_source_text_does_not_emit_a_builtin_text_result() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:strip-space elements="*"/>
            <xsl:template match="/"/></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r>   </r>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let node = source
            .cursor_first_child(
                source
                    .document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
                    .unwrap(),
            )
            .unwrap();
        assert!(tx.should_strip_source_text(crate::dom::NodeRef::new(tx.source(), node)));
        let mut frames = ContentFrames::new(Vars::new());
        frames.apply_one(&mut tx, node, None, None, None).unwrap();
        assert!(frames.current.is_none());
        assert_eq!(tx.out.finish(), "<?xml version=\"1.0\"?>");
    }

    #[test]
    fn empty_and_unwound_content_frames_do_not_resume_execution() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        let mut frames = ContentFrames::new(Vars::new());
        assert!(!ready!(tx, frames.step(&mut tx)).unwrap().is_pending());
        let root = source.root_handle().as_node();
        let (body, precedence) = tx.find_template(root, None, None).unwrap();
        frames
            .push(&mut tx, body, root, None, Some(precedence), None)
            .unwrap();
        frames.unwind(&mut tx);
        assert!(!ready!(tx, frames.step(&mut tx)).unwrap().is_pending());
    }
    #[test]
    fn audit_materialization_budget_is_shared_across_expressions_and_variable_copies() {
        let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"/></xsl:stylesheet>"#,
    ).unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&sheet, &source, &params);
        tx.base_ctx = None;
        // Include first-use syntax/cache storage before exercising cumulative value copies.
        tx.materialization = crate::xpath::MaterializationBudget::new(4_096);
        let vars = Vars::new();
        let root = source.root_handle().as_node();
        let mut completed = 0;
        loop {
            match ready!(
                tx,
                tx.eval_value(root, "concat('abcd', 'efgh')", &vars, None)
            ) {
                Ok(value) => {
                    assert!(matches!(value, Value::Str(ref text) if text == "abcdefgh"));
                    completed += 1;
                    assert!(
                        completed < 512,
                        "expression evaluations must share their budget"
                    );
                }
                Err(error) => {
                    assert!(error.to_string().contains("materialization budget"));
                    assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                    break;
                }
            }
        }
        assert!(completed > 0);
        let budget = crate::xpath::MaterializationBudget::new(4);
        let mut locals = Vars::new();
        locals.insert("v".into(), Value::Str("12345".into()));
        assert!(locals.try_clone(&budget).is_err());
        assert!(matches!(locals.get("v"), Some(Value::Str(text)) if text == "12345"));
    }

    #[test]
    fn omitted_template_match_roots_use_the_primary_document() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"/><xsl:template match="item"/></xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r><item/><item/></r>")).unwrap();
        let root = source.root_handle().as_node();
        let items: Vec<_> = source
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|element| element.as_node().handle())
            .collect();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        for (index, template) in sheet.templates.iter().enumerate() {
            let expected = if template.pattern.as_ref() == "/" {
                vec![root]
            } else {
                items.clone()
            };
            assert_eq!(
                ready!(tx, tx.eval_template_pattern(index, None)).unwrap(),
                expected
            );
            assert_eq!(
                ready!(tx, tx.eval_template_pattern(index, Some(root))).unwrap(),
                expected
            );
        }
        let owner = crate::dom::NodeRef::new(sheet.doc.as_ref(), sheet.doc.root_handle());
        let matcher = ["item[1]", "item[2]"]
            .map(|pattern| crate::xslt::pattern_alt::compile_alt(owner, pattern).unwrap());
        for selected_root in [None, Some(root)] {
            assert_eq!(
                sheet
                    .eval_matcher_rooted(&source, &matcher, None, &Vars::new(), selected_root,)
                    .unwrap(),
                items
            );
        }
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "sweep instruction fixtures through cached and uncached materialization budgets"
    )]
    fn materialization_exhaustion_propagates_through_instruction_and_context_boundaries() {
        let source = Document::parse(StringEventReader::from_str(
            "<r a='attribute' b='Upper'><child>value</child><child>more</child><?pi data?><!--note--></r>",
        ))
        .unwrap();
        let root = source.document_element().unwrap().as_node().handle();
        for (body, expected) in [
            (r#"<xsl:value-of select="@a"/>"#, "attribute"),
            (r#"<xsl:value-of select="child"/>"#, "value"),
            (r#"<out value="{@a}"/>"#, "<out value=\"attribute\"></out>"),
            (
                r#"<out><xsl:copy-of select="@a"/></out>"#,
                "<out a=\"attribute\"></out>",
            ),
            (
                r#"<out><xsl:for-each select="@a"><xsl:copy/></xsl:for-each></out>"#,
                "<out a=\"attribute\"></out>",
            ),
            (r#"<xsl:copy-of select="concat('a','b')"/>"#, "ab"),
            (
                r#"<xsl:value-of xmlns:d="http://exslt.org/dynamic" select="d:evaluate(&quot;'dynamic'&quot;)"/>"#,
                "dynamic",
            ),
            (
                r#"<xsl:if xmlns:m="http://exslt.org/math" test="child[m:abs(-1)]">selected</xsl:if>"#,
                "selected",
            ),
            (
                r#"<xsl:if xmlns:d="http://exslt.org/dynamic" test="child[d:evaluate('true()')]">selected</xsl:if>"#,
                "selected",
            ),
            (
                r#"<xsl:for-each select="processing-instruction() | comment()"><xsl:copy/></xsl:for-each>"#,
                "<?pi data?><!--note-->",
            ),
            (
                r#"<xsl:apply-templates select="child"><xsl:with-param name="p" select="'pass'"/></xsl:apply-templates>"#,
                "passpass",
            ),
            (
                r#"<xsl:variable name="v" select="'ready'"/><xsl:if test="$v = 'ready'"><xsl:value-of select="$v"/></xsl:if>"#,
                "ready",
            ),
            (
                r#"<out><xsl:attribute name="value"><xsl:value-of select="@a"/></xsl:attribute></out>"#,
                "<out value=\"attribute\"></out>",
            ),
            (
                r#"<xsl:call-template name="named"><xsl:with-param name="p" select="'pass'"/></xsl:call-template>"#,
                "pass",
            ),
            (r#"<xsl:value-of select="format-number(1, '0', @a)"/>"#, "1"),
            (r#"<xsl:value-of select="unparsed-entity-uri(@a)"/>"#, ""),
            (
                r#"<xsl:for-each select="child"><xsl:sort select="."/><xsl:value-of select="."/></xsl:for-each>"#,
                "morevalue",
            ),
            (
                r#"<xsl:for-each select="."><xsl:sort select="@b"/><xsl:value-of select="@b"/></xsl:for-each>"#,
                "Upper",
            ),
        ] {
            let sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
              <xsl:variable name="global" select="'retained'"/>
              <xsl:decimal-format name="attribute"/>
              <xsl:output omit-xml-declaration="yes"/>
              <xsl:template match="r">{body}</xsl:template>
              <xsl:template match="child"><xsl:param name="p"/><xsl:value-of select="$p"/></xsl:template>
              <xsl:template name="named"><xsl:param name="p"/><xsl:value-of select="$p"/></xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
            let template = sheet
                .templates
                .iter()
                .find(|template| template.pattern.as_ref() == "r")
                .unwrap()
                .body;
            for cached in [false, true] {
                let mut completed = false;
                for limit in 0..=4096 {
                    let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
                    tx.materialization = crate::xpath::MaterializationBudget::new(limit);
                    let base_ctx = tx.base_ctx.take().unwrap();
                    tx.base_ctx =
                        cached.then(|| base_ctx.with_materialization_budget(&tx.materialization));
                    match ready!(
                        tx,
                        tx.instantiate(template, root, None, None, &mut Vars::new())
                    ) {
                        Ok(()) => {
                            assert_eq!(
                                tx.out.finish(),
                                expected,
                                "{body}, cached {cached}, allowance {limit}"
                            );
                            completed = true;
                            break;
                        }
                        Err(error) => {
                            assert!(
                                error.to_string().contains("materialization budget"),
                                "{body}, cached {cached}, allowance {limit}: {error}"
                            );
                            assert!(matches!(
                                tx.globals.get("global"),
                                Some(Value::Str(value)) if value == "retained"
                            ));
                        }
                    }
                }
                assert!(
                    completed,
                    "small instruction must fit its allowance: {body}, cached {cached}"
                );
            }
            assert_eq!(sheet.collect_transform(&source).unwrap().output, expected);
        }
    }

    #[test]
    fn materialization_exhaustion_propagates_from_document_targets_and_literal_globals() {
        let source =
            Document::parse(StringEventReader::from_str("<r><child>doc.xml</child></r>")).unwrap();
        let root = source.document_element().unwrap().as_node().handle();
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
              <xsl:variable name="global" select="'a literal global value'"/>
              <xsl:output omit-xml-declaration="yes"/>
              <xsl:template match="r"><xsl:value-of select="document(child)/d"/></xsl:template>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let template = sheet
            .templates
            .iter()
            .find(|template| template.pattern.as_ref() == "r")
            .unwrap()
            .body;
        let load = |_: &str| Some(String::from("<d>loaded</d>"));
        for (globals, expected) in [(true, ""), (false, "loaded")] {
            let mut completed = false;
            for limit in 0..=4096 {
                let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
                tx.materialization = crate::xpath::MaterializationBudget::new(limit);
                let exchange = Arc::clone(&tx.documents);
                let result = if globals {
                    tx.globals = Vars::new();
                    resolve(tx.bind_globals(), &exchange, &load)
                } else {
                    resolve(
                        tx.instantiate(template, root, None, None, &mut Vars::new()),
                        &exchange,
                        &load,
                    )
                };
                match result {
                    Ok(()) => {
                        assert_eq!(tx.out.finish(), expected, "allowance {limit}");
                        completed = true;
                        break;
                    }
                    Err(error) => assert!(
                        error.to_string().contains("materialization budget"),
                        "allowance {limit}: {error}"
                    ),
                }
            }
            assert!(
                completed,
                "globals {globals} must fit the largest allowance"
            );
        }
    }

    #[test]
    fn audit_scalar_fragments_match_eager_output_effects_and_fallbacks() {
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let xml = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/><xsl:template match="/"><xsl:variable name="v"><xsl:message>capture</xsl:message><w><xsl:value-of select="document('more')/r"/></w></xsl:variable><xsl:value-of select="$v"/><xsl:value-of select="$v"/></xsl:template></xsl:stylesheet>"#;
        let mut sheet = crate::xslt::test_support::compile(xml).unwrap();
        assert!(!sheet.fragment_trees_required);
        let requests = Cell::new(0);
        let load = |_: &str| {
            requests.set(requests.get() + 1);
            Some("<r>value</r>".into())
        };
        let options = TransformationOptions::new();
        let scalar = sheet
            .collect_transform_with_documents(&source, &options, &load)
            .unwrap();
        assert_eq!(requests.get(), 1);
        sheet.fragment_trees_required = true;
        let eager = sheet
            .collect_transform_with_documents(&source, &options, &load)
            .unwrap();
        assert_eq!(requests.get(), 2);
        assert_eq!(scalar.output, "valuevalue");
        assert_eq!(scalar.output, eager.output);
        assert_eq!(scalar.messages, ["capture"]);
        assert_eq!(scalar.messages, eager.messages);
        for instruction in [
            r#"<xsl:copy-of select="$v"/>"#,
            r#"<xsl:value-of select="node-set($v)"/>"#,
            r#"<xsl:value-of select="generate-id()"/>"#,
            r#"<xsl:value-of select="d:evaluate('$v')" xmlns:d="http://exslt.org/dynamic"/>"#,
        ] {
            let modified = xml.replace(r#"<xsl:value-of select="$v"/>"#, instruction);
            assert!(
                crate::xslt::test_support::compile(&modified)
                    .unwrap()
                    .fragment_trees_required
            );
        }
    }

    #[test]
    fn audit_host_functions_keep_fragment_node_identity() {
        struct Inspect;
        impl crate::xslt::ExtensionFunctions for Inspect {
            fn declarations(&self) -> &[crate::xslt::ExtensionFunction<'_>] {
                &[crate::xslt::ExtensionFunction {
                    namespace: "urn:host",
                    local: "inspect",
                    arity: crate::xpath::Arity::Exactly(1),
                    id: 0,
                }]
            }

            fn call(
                &self,
                _: usize,
                args: &[Value],
                _: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
            ) -> crate::Result<Option<Value>> {
                Ok(Some(Value::Bool(matches!(args, [Value::Rtf(_, Some(_))]))))
            }
        }
        let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:h="urn:host"><xsl:output method="text"/><xsl:template match="/"><xsl:variable name="v"><w>value</w></xsl:variable><xsl:value-of select="h:inspect($v)"/></xsl:template></xsl:stylesheet>"#,
    ).unwrap();
        assert!(!sheet.fragment_trees_required);
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let options = TransformationOptions::new().with_functions(&Inspect);
        assert_eq!(
            sheet
                .collect_transform_with_options(&source, &options)
                .unwrap()
                .output,
            "true"
        );
    }

    #[test]
    fn builtins_without_an_owner_resolve_prefixes_from_the_stylesheet_element() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p" xmlns:math="http://exslt.org/math">
              <xsl:decimal-format name="p:f" decimal-separator=","/>
              <xsl:template match="/"/>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let tx = new_tx(&sheet, &source, &BTreeMap::new());
        assert_eq!(tx.current_owner.get(), None);
        let call = |name: &str, args: &[Value]| {
            tx.call_builtin(
                name,
                args,
                crate::dom::NodeRef::new(tx.source().as_navigator(), tx.source().root_handle()),
            )
        };
        assert_eq!(
            call(
                "format-number",
                &[
                    Value::Num(1.5),
                    Value::Str("0,0".into()),
                    Value::Str("p:f".into())
                ]
            )
            .unwrap(),
            Value::Str("1,5".into())
        );
        assert!(
            call(
                "format-number",
                &[
                    Value::Num(1.5),
                    Value::Str("0.0".into()),
                    Value::Str("q:f".into())
                ]
            )
            .unwrap_err()
            .to_string()
            .contains("format-number() name uses an undeclared namespace prefix")
        );
        assert_eq!(
            call("function-available", &[Value::Str("math:abs".into())]).unwrap(),
            Value::Bool(true)
        );
        assert_eq!(
            call("function-available", &[Value::Str("math:missing".into())]).unwrap(),
            Value::Bool(false)
        );
        // document() runs through its effect path; a direct builtin call has no loader.
        assert!(
            call("document", &[Value::Str(String::new())])
                .unwrap_err()
                .to_string()
                .contains("call to an unknown or unavailable function")
        );
    }

    #[test]
    fn generate_id_rejects_a_node_outside_the_transformation_workspace() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}<xsl:template match="/"/></xsl:stylesheet>"#
        ))
        .unwrap();
        let parse = |xml: &str| Document::parse(StringEventReader::from_str(xml)).unwrap();
        let source = parse("<r/>");
        let foreign = parse("<other/>");
        let tx = new_tx(&sheet, &source, &BTreeMap::new());
        let context =
            crate::dom::NodeRef::new(tx.source().as_navigator(), tx.source().root_handle());
        tx.call_builtin(
            "generate-id",
            &[Value::Nodes(vec![foreign.root_handle().as_node()])],
            context,
        )
        .unwrap_err();
    }

    #[test]
    fn reindexing_a_root_keeps_each_template_candidate_once() {
        let sheet = crate::xslt::test_support::compile(format!(
            r#"{HEADER}
            <xsl:key name="k" match="item" use="@code"/>
            <xsl:template match="item"/>
            <xsl:template match="key('k', 'a')"/>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let source =
            Document::parse(StringEventReader::from_str("<r><item code='a'/></r>")).unwrap();
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        let root = tx.source().root_handle();
        let item = source
            .cursor_descendants(source.root_handle().as_node())
            .find(|&n| source.local_name(n) == Some("item"))
            .unwrap();
        for _ in 0..2 {
            ready!(tx, tx.index_key_patterns()).unwrap();
            ready!(tx, tx.index_templates_for_root(root)).unwrap();
        }
        let candidates = tx.node_index.get(tx.workspace.node_ordinal(item)).unwrap();
        assert_eq!(candidates.len(), 2, "{candidates:?}");
        assert!(candidates[0] < candidates[1], "{candidates:?}");
    }

    #[test]
    fn exslt_registry_fallback_propagates_host_failure_source() {
        use crate::xslt::{ExtensionFunction, ExtensionFunctions};
        use core::error::Error as _;

        #[derive(Debug)]
        struct Cause;
        impl fmt::Display for Cause {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("extension failure")
            }
        }
        impl error::Error for Cause {}
        struct Host;
        impl ExtensionFunctions for Host {
            fn declarations(&self) -> &[ExtensionFunction<'_>] {
                &[ExtensionFunction {
                    namespace: "http://exslt.org/dynamic",
                    local: "evaluate",
                    arity: crate::xpath::Arity::Exactly(1),
                    id: 3,
                }]
            }
            fn call(
                &self,
                id: usize,
                args: &[Value],
                _: crate::dom::NodeRef<'_, dyn crate::dom::Navigator + '_>,
            ) -> crate::Result<Option<Value>> {
                assert_eq!(id, 3);
                match &args[0] {
                    Value::Str(text) if text == "answer" => Ok(Some(Value::Str("host".into()))),
                    Value::Str(text) if text == "decline" => Ok(None),
                    _ => {
                        Err(crate::Error::invalid_state(crate::Position::START).with_source(Cause))
                    }
                }
            }
        }
        let sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:dyn="http://exslt.org/dynamic"><xsl:template match="/"/></xsl:stylesheet>"#
    ).unwrap();
        let source = Document::new().unwrap();
        let host = Host;
        let mut tx = new_tx(&sheet, &source, &BTreeMap::new());
        tx.host_functions = Some(&host);
        let registry = Transform::function_registry(&sheet, Some(&host)).unwrap();
        // Normal dynamic evaluation uses its effect path, not this registry fallback.
        let expression = crate::xpath::XPath::compile("dyn:evaluate('1')")
            .unwrap()
            .bind(&registry)
            .unwrap();
        let error = expression
            .evaluate(
                crate::dom::Navigator::root(tx.source()),
                &crate::xpath::Context::new(),
                &tx,
            )
            .unwrap_err();
        assert!(error.source().unwrap().downcast_ref::<Cause>().is_some());
        let evaluate = |argument: &str| {
            crate::xpath::XPath::compile(format!("dyn:evaluate('{argument}')"))
                .unwrap()
                .bind(&registry)
                .unwrap()
                .evaluate(
                    crate::dom::Navigator::root(tx.source()),
                    &crate::xpath::Context::new(),
                    &tx,
                )
        };
        assert_eq!(evaluate("answer").unwrap(), Value::Str("host".into()));
        assert!(
            evaluate("decline")
                .unwrap_err()
                .to_string()
                .contains("call to an unknown or unavailable function")
        );
    }

    #[test]
    fn audit_scalar_fragment_coercions_and_aliases_match_eager() {
        let source = Document::parse(StringEventReader::from_str("<r><n>7</n></r>")).unwrap();
        for (content, expression, expected, eager_required) in [
            ("", "boolean($a)", "true", false),
            ("", "count($a)", "1", false),
            ("", "$a = ''", "true", false),
            ("", "$a = true()", "true", false),
            ("", "e:object-type($a)", "RTF", false),
            ("7", "string($a)", "7", false),
            ("7", "name($a)", "", false),
            ("7", "local-name($a)", "", false),
            ("7", "namespace-uri($a)", "", false),
            ("7", "sum($a)", "7", false),
            ("7", "number($a) + 1", "8", false),
            ("7", "$a = /r/n", "true", false),
            ("7", "$a = $b", "true", false),
            ("7", "$a eq $b", "true", false),
            ("7", "count(($a, $b))", "2", false),
            ("7", "math:max($a)", "NaN", false),
            ("7", "count(set:distinct($a))", "0", false),
            ("7", "count(e:node-set($a))", "1", true),
            ("7", "local-name(alias:node-set($a)/*)", "w", true),
            ("7", "namespace-uri(alias:node-set($a)/*)", "urn:w", true),
            (
                "7",
                "generate-id(alias:node-set($a)) = generate-id(e:node-set($a))",
                "true",
                true,
            ),
        ] {
            let xml = format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:e="http://exslt.org/common" xmlns:alias="http://exslt.org/common" xmlns:math="http://exslt.org/math" xmlns:set="http://exslt.org/sets"><xsl:output method="text"/><xsl:template match="/"><xsl:variable name="v"><xsl:message>capture</xsl:message><w xmlns="urn:w">{content}</w></xsl:variable><xsl:variable name="alias" select="$v"/><xsl:call-template name="observe"><xsl:with-param name="a" select="$alias"/></xsl:call-template></xsl:template><xsl:template name="observe"><xsl:param name="a"/><xsl:variable name="b"><other>{content}</other></xsl:variable><xsl:value-of select="{expression}"/></xsl:template></xsl:stylesheet>"#,
            );
            let mut sheet = crate::xslt::test_support::compile(&xml).unwrap();
            assert_eq!(
                sheet.fragment_trees_required, eager_required,
                "{expression}"
            );
            let candidate = sheet.collect_transform(&source).unwrap();
            sheet.fragment_trees_required = true;
            let eager = sheet.collect_transform(&source).unwrap();
            assert_eq!(candidate.output, expected, "{expression}");
            assert_eq!(candidate.output, eager.output, "{expression}");
            assert_eq!(candidate.messages, ["capture"], "{expression}");
            assert_eq!(candidate.messages, eager.messages, "{expression}");
        }
    }

    #[test]
    fn audit_scalar_fragment_node_operand_errors_match_eager() {
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        for expression in ["$a/*", "$a | /r", "$a[1]"] {
            let xml = format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/><xsl:template match="/"><xsl:variable name="v"><w>7</w></xsl:variable><xsl:variable name="a" select="$v"/><xsl:value-of select="{expression}"/></xsl:template></xsl:stylesheet>"#,
            );
            let mut sheet = crate::xslt::test_support::compile(&xml).unwrap();
            assert!(!sheet.fragment_trees_required, "{expression}");
            let candidate = sheet.collect_transform(&source).unwrap_err();
            sheet.fragment_trees_required = true;
            let eager = sheet.collect_transform(&source).unwrap_err();
            assert_eq!(candidate.to_string(), eager.to_string(), "{expression}");
            assert!(
                candidate.to_string().contains("node-set"),
                "{expression}: {candidate}"
            );
        }
    }

    #[test]
    fn transform_copy_doe_markers_enforce_budgets_and_source_boundaries() {
        use crate::xpath::MaterializationBudget;

        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:output omit-xml-declaration="yes"/>
                <xsl:template match="/"/>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<r><doe>raw&lt;text-long-enough-to-exceed-budget</doe></r>",
        ))
        .unwrap();
        let params = BTreeMap::new();
        let source_root: NodeHandle = source.root_handle().into();
        let doe_handle = source
            .cursor_descendants(source_root)
            .find(|&n| source.local_name(n) == Some("doe"))
            .unwrap();
        let mut tx = new_tx(&sheet, &source, &params);
        tx.rtf_doe_nodes.insert(doe_handle);
        tx.materialization = MaterializationBudget::new(4);
        let mut frames = ContentFrames::new(Vars::new());
        let _ = frames.copy_one(&mut tx, doe_handle, None).unwrap_err();

        let ext_doc =
            Arc::new(Document::parse(StringEventReader::from_str("<ext>hello</ext>")).unwrap());
        let ext_elem: NodeHandle = ext_doc.document_element().unwrap().handle().into();
        let ext_nav: OwnedNavigator = ext_doc;
        let mut tx = new_tx(&sheet, &source, &params);
        tx.rtf_doe_nodes.insert(ext_elem);
        let mut frames = ContentFrames::new(Vars::new());
        frames.copy_one(&mut tx, ext_elem, Some(ext_nav)).unwrap();
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {}
        assert_eq!(tx.out.finish(), "<ext>hello</ext>");

        let mut tx = new_tx(&sheet, &source, &params);
        tx.rtf_doe_nodes.insert(doe_handle);
        tx.text_only_content.set(true);
        let mut frames = ContentFrames::new(Vars::new());
        frames.copy_one(&mut tx, doe_handle, None).unwrap();
        while ready!(tx, frames.step(&mut tx)).unwrap().is_pending() {}
        assert_eq!(tx.out.finish(), "raw&lt;text-long-enough-to-exceed-budget");
    }

    #[test]
    fn transform_lookup_key_value_enforces_order_dedup_and_exact_work_charges() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:key name="k" match="item" use="@k"/>
                <xsl:template match="/"/>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<r><item k=\"\" id=\"0\"/><item k=\"bb\" id=\"1\"/><item k=\"aaaaaa\" id=\"2\"/><item k=\"aaaaaa\" id=\"3\"/><q>aaaaaa</q><q>aaaaaa</q><q>bb</q></r>",
        ))
        .unwrap();
        let params = BTreeMap::new();
        let source_root: NodeHandle = source.root_handle().into();
        let charges = std::sync::Mutex::new(Vec::<u64>::new());
        let call_count = core::sync::atomic::AtomicUsize::new(0);
        let fail_target = core::sync::atomic::AtomicUsize::new(usize::MAX);
        let shared_meter = |units: u64| -> Result<()> {
            let idx = call_count.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            charges.lock().unwrap().push(units);
            if idx == fail_target.load(core::sync::atomic::Ordering::Relaxed) {
                return Err(Error::resource_limit(Position::START));
            }
            Ok(())
        };
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        ready!(tx, tx.ensure_key_index("k", root)).unwrap();
        let items: Vec<NodeHandle> = source
            .cursor_descendants(source_root)
            .filter(|&n| source.local_name(n) == Some("item"))
            .collect();
        let qs: Vec<NodeHandle> = source
            .cursor_descendants(source_root)
            .filter(|&n| source.local_name(n) == Some("q"))
            .collect();

        assert_eq!(
            tx.lookup_key_value(root, "k", &Value::Nodes(Vec::new()))
                .unwrap(),
            []
        );
        assert_eq!(
            tx.lookup_key_value(root, "k", &Value::Nodes(vec![qs[0], qs[2]]))
                .unwrap(),
            vec![items[1], items[2], items[3]]
        );

        tx.work_meter = Some(&shared_meter);
        charges.lock().unwrap().clear();
        call_count.store(0, core::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            tx.lookup_key_value(root, "k", &Value::Nodes(vec![qs[0], qs[1]]))
                .unwrap(),
            vec![items[2], items[3]]
        );
        assert_eq!(*charges.lock().unwrap(), vec![1, 2, 1]);

        let triple = Value::Nodes(vec![qs[0], qs[1], qs[2]]);
        charges.lock().unwrap().clear();
        call_count.store(0, core::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            tx.lookup_key_value(root, "k", &triple).unwrap(),
            vec![items[1], items[2], items[3]]
        );
        let work_calls = charges.lock().unwrap().len();
        assert_eq!(work_calls, 5);
        for fail_at in 0..work_calls {
            call_count.store(0, core::sync::atomic::Ordering::Relaxed);
            fail_target.store(fail_at, core::sync::atomic::Ordering::Relaxed);
            tx.lookup_key_value(root, "k", &triple)
                .expect_err("work failure must propagate");
        }
    }

    #[test]
    fn transform_lookup_key_value_enforces_exact_materialization_and_op_work_budgets() {
        use crate::xpath::MaterializationBudget;

        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:key name="k" match="item" use="@k"/>
                <xsl:template match="/"/>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = Document::parse(StringEventReader::from_str(
            "<r><item k=\"\" id=\"0\"/><item k=\"bb\" id=\"1\"/><item k=\"aaaaaa\" id=\"2\"/><item k=\"aaaaaa\" id=\"3\"/><q>aaaaaa</q><q>aaaaaa</q><q>bb</q><e/><e/></r>",
        ))
        .unwrap();
        let params = BTreeMap::new();
        let source_root: NodeHandle = source.root_handle().into();
        let mut tx = new_tx(&sheet, &source, &params);
        let root = tx.source().root_handle();
        ready!(tx, tx.ensure_key_index("k", root)).unwrap();
        let items: Vec<NodeHandle> = source
            .cursor_descendants(source_root)
            .filter(|&n| source.local_name(n) == Some("item"))
            .collect();
        let qs: Vec<NodeHandle> = source
            .cursor_descendants(source_root)
            .filter(|&n| source.local_name(n) == Some("q"))
            .collect();
        let empties: Vec<NodeHandle> = source
            .cursor_descendants(source_root)
            .filter(|&n| source.local_name(n) == Some("e"))
            .collect();

        let op_cell = Arc::new(crate::U64Cell::new(100_000));
        tx.materialization = MaterializationBudget::new(100_000)
            .with_operation_work_budget(Arc::clone(&op_cell), "op");
        assert_eq!(
            tx.lookup_key_value(root, "k", &Value::Nodes(vec![empties[0], empties[1]]))
                .unwrap(),
            vec![items[0]]
        );
        let empty_pair_work = 100_000 - op_cell.get();
        let map_entry =
            u64::try_from(mem::size_of::<(String, ())>() + mem::size_of::<usize>()).unwrap();
        let handle_bytes = u64::try_from(mem::size_of::<NodeHandle>()).unwrap();
        assert_eq!(empty_pair_work, 2 + map_entry * 16 + 1 + handle_bytes);

        let triple = Value::Nodes(vec![qs[0], qs[1], qs[2]]);
        let triple_op = Arc::new(crate::U64Cell::new(100_000));
        tx.materialization = MaterializationBudget::new(100_000)
            .with_operation_work_budget(Arc::clone(&triple_op), "op");
        assert_eq!(
            tx.lookup_key_value(root, "k", &triple).unwrap(),
            vec![items[1], items[2], items[3]]
        );
        let exact_op_work = 100_000 - triple_op.get();
        let exact_bytes = 100_000 - tx.materialization.remaining();
        for budget in 0..exact_op_work {
            tx.materialization = MaterializationBudget::new(100_000)
                .with_operation_work_budget(Arc::new(crate::U64Cell::new(budget)), "op");
            tx.lookup_key_value(root, "k", &triple)
                .expect_err("insufficient op_work budget must fail");
        }
        for bytes in 0..exact_bytes {
            tx.materialization = MaterializationBudget::new(bytes);
            tx.lookup_key_value(root, "k", &triple)
                .expect_err("insufficient byte budget must fail");
        }
    }

    #[test]
    fn transform_params_format_number_and_native_template_names_are_exact() {
        use crate::xpath::MaterializationBudget;

        let param_sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0"
                xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                xmlns:p="urn:p">
                <xsl:output method="text"/>
                <xsl:param name="p:foo">default</xsl:param>
                <xsl:template match="/"><xsl:value-of select="$p:foo"/></xsl:template>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let tiny_doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let opts = TransformationOptions::new().with_param("p:foo", "override");
        assert_eq!(
            param_sheet
                .collect_transform_with_options(&tiny_doc, &opts)
                .unwrap()
                .output,
            "override"
        );

        let fmt_sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="/"><xsl:value-of select="format-number(1, '0.0000000000000000')"/></xsl:template>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let params = BTreeMap::new();
        let mut tx = new_tx(&fmt_sheet, &tiny_doc, &params);
        tx.materialization = MaterializationBudget::new(4);
        let _ = tx
            .format_number(1.0, "0.0000000000000000", None)
            .unwrap_err();
        tx.materialization = MaterializationBudget::new(32);
        let _ = tx.format_number(1e40, "0.0", None).unwrap_err();
        tx.materialization = MaterializationBudget::new(100_000);
        assert_eq!(
            tx.format_number(1.0, "0.0", None).unwrap(),
            Value::Str("1.0".into())
        );
        tx.materialization = MaterializationBudget::new(4);
        let _ = tx.format_number(1e40, "0.0", None).unwrap_err();

        let big_xml = format!("<r>{}</r>", "<item/>".repeat(61));
        let big_doc = Document::parse(StringEventReader::from_str(&big_xml)).unwrap();
        let lazy_sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="item">x</xsl:template>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let item_pos = big_doc
            .cursor_descendants(big_doc.root_handle().into())
            .find(|&n| big_doc.local_name(n) == Some("item"))
            .map(|n| big_doc.node_ordinal(n))
            .unwrap();
        let mut lazy_tx = new_tx(&lazy_sheet, &big_doc, &params);
        lazy_tx.native_template_names = NativeTemplateNames::default();
        assert!(
            lazy_tx
                .native_template_names
                .resolve(lazy_tx.source(), item_pos)
                .is_none()
        );
        lazy_tx.prepare_native_template_names();
        assert!(
            lazy_tx
                .native_template_names
                .resolve(lazy_tx.source(), item_pos)
                .is_some()
        );
    }

    #[test]
    fn transform_exclusions_emit_ns_generated_prefix_and_internal_ns_are_exact() {
        let tiny_doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let params = BTreeMap::new();

        let dir_sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0"
                xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                xmlns:k="urn:keep">
                <xsl:template match="k"><out/></xsl:template>
            </xsl:stylesheet>"#,
        )
        .unwrap();
        let out_node = dir_sheet
            .doc
            .cursor_descendants(dir_sheet.doc.root_handle())
            .find(|&n| dir_sheet.doc.local_name(n) == Some("out"))
            .unwrap();
        let excluded =
            dir_sheet.excluded_result_prefixes(crate::dom::NodeRef::new(&dir_sheet.doc, out_node));
        assert!(!excluded.contains(&Some("k".to_string())));

        let mut ns_tx = new_tx(&dir_sheet, &tiny_doc, &params);
        ns_tx.out_ns.push(Vec::new());
        assert!(!ns_tx.out.has_pending_start());
        ns_tx.emit_ns(Some("ghost".into()), "urn:ghost".into());
        assert_eq!(ns_tx.out_ns.uri(Some("ghost")), None);
        assert_eq!(ns_tx.generated_prefix().as_str(), "ns0");
        assert_eq!(ns_tx.out_ns.next_generated_prefix(), 1);
        assert_eq!(ns_tx.generated_prefix().as_str(), "ns1");

        let internal_sheet = crate::xslt::test_support::compile(format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="/"><xsl:element name="e" namespace="{INTERNAL_NS}"/></xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let err = internal_sheet.collect_transform(&tiny_doc).unwrap_err();
        assert!(
            err.to_string()
                .contains("xsl:element cannot use the reserved internal namespace"),
            "{err}"
        );
    }
}
