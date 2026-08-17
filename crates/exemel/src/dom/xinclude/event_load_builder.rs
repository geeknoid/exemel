use alloc::string::String;
use alloc::vec::Vec;

use crate::dom::dtd_metadata::{DtdMetadata, OwnedDtdMetadata};
use crate::dom::event_structure::EventStructure;
use crate::dom::filtered_sink::FilteredSink;
use crate::dom::tree_builder::TreeBuilder;
use crate::dom::{DocumentFilter, NodeHandle};
use crate::{
    Atom, Attribute, Error, ExpandedName, Interner, NamespaceBinding, QName, Result, XmlEvent,
};

use super::event_engine::EventExpansion;
use super::event_tape::{Context, EventTape};
use super::{XINCLUDE_NS, XIncludeOptions};

/// What the open elements of the main document change in the context of their content. The entries
/// share one text buffer, outermost element first, and an end tag truncates both.
#[derive(Debug, Default)]
struct Scopes {
    text: String,
    entries: Vec<ScopeEntry>,
}

#[derive(Debug)]
struct ScopeEntry {
    /// The depth of the element that declares the entry.
    depth: usize,
    kind: ScopeKind,
    /// The entry in the text. A namespace binding is the prefix, then the URI from `split`.
    start: usize,
    split: usize,
    end: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScopeKind {
    /// An `xml:base` value.
    Base,
    /// The base of an element that an external entity produced, which replaces the enclosing base.
    Origin,
    Namespace {
        prefixed: bool,
    },
}

impl Scopes {
    /// Record what the start tag of the element at `depth` declares.
    #[inline]
    fn enter(
        &mut self,
        depth: usize,
        attributes: &[Attribute<'_>],
        namespaces: &[NamespaceBinding],
        names: &Interner,
    ) {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When false, there are no declarations or xml attributes; the guarded loops and scope update are empty.")]
        !namespaces.is_empty()
            || attributes
                .iter()
                .any(|attr| attr.expanded.namespace == Some(Atom::XML_NS_URI))
        {
            self.declare(depth, attributes, namespaces, names);
        }
    }

    #[cold]
    fn declare(
        &mut self,
        depth: usize,
        attributes: &[Attribute<'_>],
        namespaces: &[NamespaceBinding],
        names: &Interner,
    ) {
        for attr in attributes {
            if attr.expanded.namespace == Some(Atom::XML_NS_URI)
                && names.resolve(attr.expanded.local) == "base"
            {
                self.push(
                    depth,
                    ScopeKind::Base,
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Base entries read only second(), whose split follows this unused first segment.")]
                    "",
                    attr.value.as_str(),
                );
            }
        }
        for namespace in namespaces {
            let prefix = namespace.prefix.map(|prefix| names.resolve(prefix));
            self.push(
                depth,
                ScopeKind::Namespace {
                    prefixed: prefix.is_some(),
                },
                prefix.unwrap_or_default(),
                names.resolve(namespace.uri),
            );
        }
    }

    fn push(&mut self, depth: usize, kind: ScopeKind, first: &str, second: &str) {
        let start = self.text.len();
        self.text.push_str(first);
        let split = self.text.len();
        self.text.push_str(second);
        self.entries.push(ScopeEntry {
            depth,
            kind,
            start,
            split,
            end: self.text.len(),
        });
    }

    /// Drop what the element at `depth` declared, at its end tag.
    #[inline]
    fn leave(&mut self, depth: usize) {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Without a declaration at this depth, truncate retains every entry and the complete text.")]
        self
            .entries
            .last()
            .is_some_and(|entry| entry.depth == depth)
        {
            self.truncate(depth);
        }
    }

    #[cold]
    fn truncate(&mut self, depth: usize) {
        let kept = self
            .entries
            .iter()
            .rposition(|entry| entry.depth < depth)
            .map_or(0, |last| last + 1);
        let end = self.entries.get(kept).map_or(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "leave calls truncate only with an entry at this depth, so get(kept) is Some; the eagerly evaluated real String length is at most isize::MAX.")]
            self.text.len(),
            |first| first.start,
        );
        self.text.truncate(end);
        self.entries.truncate(kept);
    }

    /// Record that an external entity produced the element at `depth`, the innermost open one.
    fn retain_origin(&mut self, depth: usize, base_uri: &str) {
        let base = self
            .entries
            .iter()
            .rev()
            .take_while(|entry| entry.depth == depth)
            .filter(|entry| entry.kind == ScopeKind::Base)
            .last();
        let origin = base.map_or_else(
            || String::from(base_uri),
            |base| crate::uri::resolve(base_uri, self.second(base)),
        );
        self.push(depth, ScopeKind::Origin, "", &origin);
    }

    fn first(&self, entry: &ScopeEntry) -> &str {
        &self.text[entry.start..entry.split]
    }

    fn second(&self, entry: &ScopeEntry) -> &str {
        &self.text[entry.split..entry.end]
    }

    /// The contexts of `open` elements, outermost first, as [`Context::enter`] builds them.
    fn contexts(&self, open: usize) -> Vec<Context> {
        let mut contexts: Vec<Context> = Vec::with_capacity(open);
        let mut rest = self.entries.as_slice();
        for depth in 0..open {
            let mut context = contexts.last().cloned().unwrap_or_default();
            let count = rest.iter().take_while(|entry| entry.depth == depth).count();
            let (own, after) = rest.split_at(count);
            rest = after;
            if let Some(origin) = own.iter().rfind(|entry| entry.kind == ScopeKind::Origin) {
                context.base = Some(String::from(self.second(origin)));
                context.boundary = true;
            } else {
                for base in own.iter().filter(|entry| entry.kind == ScopeKind::Base) {
                    let base = self.second(base);
                    context.base = Some(context.base.as_deref().map_or_else(
                        || String::from(base),
                        |enclosing| crate::uri::resolve(enclosing, base),
                    ));
                }
            }
            for entry in own {
                if let ScopeKind::Namespace { prefixed } = entry.kind {
                    let prefix = prefixed.then(|| String::from(self.first(entry)));
                    context
                        .namespaces
                        .retain(|(existing, _)| *existing != prefix);
                    context
                        .namespaces
                        .push((prefix, String::from(self.second(entry))));
                }
            }
            contexts.push(context);
        }
        contexts
    }
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about the main document before its first inclusion"
)]
pub(in crate::dom) struct EventLoadBuilder<B> {
    pub(super) sink: FilteredSink<B>,
    pub(super) tape: EventTape,
    /// The check of the expanded events, which starts at the first inclusion. The events before it
    /// go to the tree as their parser or loader checked them.
    pub(super) structure: Option<EventStructure>,
    /// The open elements of the main document before the first inclusion, outermost first.
    open: Vec<(QName, ExpandedName)>,
    scopes: Scopes,
    pub(super) metadata: OwnedDtdMetadata,
    /// Whether the main document declares XML 1.1.
    pub(super) xml11: bool,
    started: bool,
    seen_root: bool,
    /// Whether the parser recovers, so that the expansion accepts what the parser accepts.
    recover: bool,
    pub(super) owner: NodeHandle,
}

impl<B: TreeBuilder> EventLoadBuilder<B>
where
    B::Error: Into<Error>,
{
    pub(in crate::dom) fn new(filter: DocumentFilter, recover: bool) -> Result<Self> {
        Ok(Self {
            sink: FilteredSink::new(B::new()?, filter),
            tape: EventTape::new(),
            structure: None,
            open: Vec::new(),
            scopes: Scopes::default(),
            metadata: OwnedDtdMetadata::default(),
            xml11:
            // #[gamma::skip(literal.bool_flip, bool_expr.negate, tag = "equivalent", reason = "The event loaders validate or natively parse StartDocument before any inclusion, and push(StartDocument) unconditionally overwrites this field from its declaration. EventExpansion reads it only after loading finishes, so flipping either the literal or its isolated boolean block has the identical unobserved effect.")]
            {
                false
            },
            started: false,
            seen_root: false,
            recover,
            owner: NodeHandle::fresh_owner()?,
        })
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
impl EventLoadBuilder<crate::dom::DocumentSink> {
    pub(in crate::dom) fn freeze_campaign_sink_names(&mut self) {
        let names = &mut self.sink.inner_mut().doc.interner;
        names.set_capacity_limits(names.len(), usize::MAX);
    }
}

#[cfg(all(test, feature = "readwrite-dom", feature = "std"))]
mod tests {
    use super::*;
    use crate::dom::DocumentSink;
    use crate::dom::doc_tag::DocTag;
    use crate::dom::dtd_metadata::IdDeclarations;
    use alloc::vec;

    fn attribute(local: Atom, namespace: Option<Atom>, value: &'static str) -> Attribute<'static> {
        Attribute {
            name: QName {
                prefix: namespace.map(|_| Atom::XML),
                local,
            },
            expanded: ExpandedName::new(namespace, local),
            value: crate::XmlText::from(value),
        }
    }

    fn start(name: QName, expanded: ExpandedName) -> XmlEvent<'static> {
        XmlEvent::StartElement {
            name,
            expanded,
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        }
    }

    #[test]
    fn scope_contexts_keep_nearest_bases_bindings_and_external_origin_boundaries() {
        let mut names = Interner::new();
        let base = names.intern("base");
        let lang = names.intern("lang");
        let prefix = names.intern("p");
        let outer = names.intern("urn:outer");
        let inner = names.intern("urn:inner");
        let mut scopes = Scopes::default();
        scopes.enter(
            0,
            &[
                attribute(base, Some(Atom::XML_NS_URI), "https://example.test/outer/"),
                attribute(base, None, "ignored/"),
                attribute(lang, Some(Atom::XML_NS_URI), "also-ignored/"),
            ],
            &[NamespaceBinding {
                prefix: Some(prefix),
                uri: outer,
            }],
            &names,
        );
        scopes.enter(
            1,
            &[attribute(base, Some(Atom::XML_NS_URI), "inner/")],
            &[NamespaceBinding {
                prefix: Some(prefix),
                uri: inner,
            }],
            &names,
        );
        scopes.enter(2, &[], &[], &names);
        let contexts = scopes.contexts(3);
        assert_eq!(
            contexts[2].base.as_deref(),
            Some("https://example.test/outer/inner/")
        );
        assert_eq!(
            contexts[2].namespaces,
            [(Some(String::from("p")), String::from("urn:inner"))]
        );
        let mut origin = Scopes::default();
        origin.retain_origin(0, "https://entity.test/source");
        assert_eq!(origin.text.len(), "https://entity.test/source".len());
        let contexts = origin.contexts(2);
        assert!(contexts[0].boundary && contexts[1].boundary);
        assert_eq!(
            contexts[1].base.as_deref(),
            Some("https://entity.test/source")
        );
    }

    #[test]
    fn unprefixed_attribute_neighbors_do_not_hide_xml_base_and_closed_scopes_are_removed() {
        let mut names = Interner::new();
        let base = names.intern("base");
        let mut scopes = Scopes::default();
        scopes.enter(
            0,
            &[
                attribute(base, None, "ignored/"),
                attribute(base, Some(Atom::XML_NS_URI), "https://example.test/root/"),
            ],
            &[],
            &names,
        );
        scopes.enter(
            1,
            &[attribute(base, Some(Atom::XML_NS_URI), "stale/")],
            &[],
            &names,
        );
        scopes.leave(1);
        assert_eq!(
            scopes.contexts(2)[1].base.as_deref(),
            Some("https://example.test/root/")
        );
        scopes.leave(0);
        assert!(scopes.entries.is_empty());
        assert_eq!(scopes.text, "");
    }

    #[test]
    fn an_empty_namespace_undeclaration_does_not_leak_into_a_later_include() {
        let mut builder =
            EventLoadBuilder::<DocumentSink>::new(DocumentFilter::NONE, false).expect("builder");
        let mut reader =
            crate::reader::PushReader::with_options(&crate::stream::ReaderOptions::default());
        super::super::read_included_xml(
            &mut reader,
            "<r><a xmlns=''/><b xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='resource'/></b></r>",
            true,
            |event, names| builder.push(event, names, None),
        )
        .expect("document");
        let contexts = builder.contexts();
        assert_eq!(contexts.len(), 2);
        assert_eq!(
            contexts[1].namespaces,
            [(Some("xi".into()), XINCLUDE_NS.into())]
        );
    }

    #[test]
    fn main_document_siblings_do_not_inherit_the_previous_siblings_scope() {
        let mut builder =
            EventLoadBuilder::<DocumentSink>::new(DocumentFilter::NONE, false).expect("builder");
        let mut reader =
            crate::reader::PushReader::with_options(&crate::stream::ReaderOptions::default());
        super::super::read_included_xml(&mut reader,
                "<r xml:base='root/' xmlns:xi='http://www.w3.org/2001/XInclude'><a xml:base='stale/'/><b><xi:include href='resource'/></b></r>",
                true, |event, names| builder.push(event, names, None)).expect("document");
        let contexts = builder.contexts();
        assert_eq!(contexts.len(), 2);
        assert_eq!(contexts[1].base.as_deref(), Some("root/"));
    }

    #[test]
    fn builder_identity_event_and_metadata_admission_failures_are_returned_not_unwound() {
        for budget in [0, 1] {
            DocTag::with_identity_budget(budget, || {
                assert!(
                    EventLoadBuilder::<DocumentSink>::new(DocumentFilter::NONE, false)
                        .expect_err("identity exhausted")
                        .is_capacity_exceeded()
                );
            });
        }
        let mut builder =
            EventLoadBuilder::<DocumentSink>::new(DocumentFilter::NONE, false).expect("builder");
        let mut names = Interner::new();
        let name = QName::local(names.intern("payload"));
        let limit = builder.sink.inner_mut().doc.nodes.len();
        builder.sink.inner_mut().doc.limit_campaign_nodes(limit);
        assert!(
            builder
                .push(
                    &start(name, ExpandedName::no_namespace(name.local)),
                    &names,
                    None
                )
                .expect_err("node cannot fit")
                .is_capacity_exceeded()
        );
        let mut builder =
            EventLoadBuilder::<DocumentSink>::new(DocumentFilter::NONE, false).expect("builder");
        let names = &mut builder.sink.inner_mut().doc.interner;
        names.set_capacity_limits(names.len(), usize::MAX);
        let metadata = DtdMetadata {
            declared_ids: IdDeclarations::Borrowed(vec![crate::model::DeclaredIdAttribute::new(
                "new-element",
                "new-id",
            )]),
            unparsed_entities: Vec::new(),
        };
        assert!(
            builder
                .finish(Some(metadata), None, XIncludeOptions::default())
                .expect_err("metadata cannot fit")
                .is_capacity_exceeded()
        );
    }

    #[test]
    fn deferral_preserves_input_lexical_snapshots_when_event_interners_change() {
        let mut old = Interner::new();
        let root = QName::local(old.intern("outer"));
        let expanded = ExpandedName::no_namespace(root.local);
        let mut new = Interner::new();
        new.intern("shadow");
        let include = QName::local(new.intern("include"));
        let include_expanded = ExpandedName::new(Some(new.intern(XINCLUDE_NS)), include.local);
        let mut input = EventStructure::resume(false, false, false, [], &old);
        let mut builder =
            EventLoadBuilder::<DocumentSink>::new(DocumentFilter::NONE, false).expect("builder");
        input
            .push(&start(root, expanded), &old)
            .expect("input root");
        builder
            .push(&start(root, expanded), &old, Some(&input))
            .expect("root");
        input
            .push(&start(include, include_expanded), &new)
            .expect("input include");
        builder
            .push(&start(include, include_expanded), &new, Some(&input))
            .expect("defer");
        let resumed = builder.structure.as_mut().expect("resumed");
        resumed
            .push(
                &XmlEvent::EndElement {
                    name: root,
                    expanded,
                },
                &old,
            )
            .expect("original lexical end");
        resumed.finish().expect("optional document boundaries");
    }

    #[test]
    fn first_include_deferral_preserves_an_unframed_unseen_document_root() {
        let mut names = Interner::new();
        let include = QName::local(names.intern("include"));
        let include_expanded = ExpandedName::new(Some(names.intern(XINCLUDE_NS)), include.local);
        let payload = QName::local(names.intern("payload"));
        let expanded = ExpandedName::no_namespace(payload.local);
        let mut builder =
            EventLoadBuilder::<DocumentSink>::new(DocumentFilter::NONE, false).expect("builder");
        builder
            .push(&start(include, include_expanded), &names, None)
            .expect("defer first root");
        let resumed = builder.structure.as_mut().expect("resumed");
        resumed
            .push(&start(payload, expanded), &names)
            .expect("first expanded root");
        resumed
            .push(
                &XmlEvent::EndElement {
                    name: payload,
                    expanded,
                },
                &names,
            )
            .expect("root end");
        resumed
            .finish()
            .expect("optional boundaries remain optional");
    }
}

impl<B: TreeBuilder> EventLoadBuilder<B>
where
    B::Error: Into<Error>,
{
    /// Push the next event of the main document. `input` is the loader's check, which has already
    /// accepted `event`. Without it, the parser checked the events and `names` is its interner.
    pub(in crate::dom) fn push(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        input: Option<&EventStructure>,
    ) -> Result<()> {
        if self.structure.is_some() {
            return self.tape.push(event, names, None);
        }
        if let XmlEvent::StartElement { expanded, .. } = event
            && expanded
                .namespace
                .is_some_and(|uri| names.resolve(uri) == XINCLUDE_NS)
            && names.resolve(expanded.local) == "include"
        {
            return self.defer(event, names, input);
        }
        self.sink.push_event(event, names).map_err(Into::into)?;
        match event {
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                ..
            } => {
                self.scopes
                    .enter(self.open.len(), attributes, namespaces, names);
                self.open.push((*name, *expanded));
                self.seen_root = true;
            }
            XmlEvent::EndElement { .. } => {
                self.open.pop();
                self.scopes.leave(self.open.len());
            }
            XmlEvent::StartDocument { declaration } => {
                self.started = true;
                self.xml11 = declaration
                    .as_ref()
                    .and_then(|declaration| declaration.version.as_deref())
                    == Some("1.1");
            }
            _ => {}
        }
        Ok(())
    }

    /// Start the check of the expanded events at the first inclusion, and record the rest.
    #[cold]
    fn defer(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        input: Option<&EventStructure>,
    ) -> Result<()> {
        self.structure = Some(match input {
            Some(input) => input.resume_before_last_start(self.seen_root),
            None => EventStructure::resume(
                self.recover,
                self.started,
                self.seen_root,
                self.open.iter().copied(),
                names,
            ),
        });
        self.tape.push(event, names, None)
    }

    /// The contexts of the open elements, outermost first, as [`Context::enter`] builds them.
    pub(super) fn contexts(&self) -> Vec<Context> {
        self.scopes.contexts(self.open.len())
    }

    pub(in crate::dom) fn retain_origin(
        &mut self,
        event: &XmlEvent<'_>,
        origin: crate::model::EventOrigin<'_>,
        kind: crate::NodeKind,
    ) {
        use crate::sink::Sink as _;
        if self.structure.is_some() {
            self.tape.retain_origin(origin);
        } else {
            self.sink.event_origin(origin, kind);
            if matches!(event, XmlEvent::StartElement { .. })
                && let Some(depth) = self.open.len().checked_sub(1)
            {
                self.scopes.retain_origin(depth, origin.base_uri());
            }
        }
    }

    pub(in crate::dom) fn finish(
        mut self,
        metadata: Option<DtdMetadata<'_>>,
        base_uri: Option<String>,
        options: XIncludeOptions,
    ) -> Result<EventExpansion<B>> {
        if let Some(metadata) = metadata {
            self.metadata = OwnedDtdMetadata::from_metadata(&metadata);
            self.sink.inner_mut().absorb_metadata(metadata)?;
        }
        self.sink.inner_mut().set_base_uri(base_uri.clone());
        Ok(EventExpansion::new(self, base_uri, options))
    }
}
