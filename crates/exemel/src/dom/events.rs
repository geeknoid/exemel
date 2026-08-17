//! XML events borrowed from a document or element subtree.

use super::DefaultNavigator;
use crate::dom::NodeSource;
use alloc::string::String;

use alloc::borrow::Cow;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use crate::dom::namespace_scope::NamespaceScope;
use crate::dom::{Navigator, NodeRef};
use crate::sink::SinkNs;
use crate::stream::adapters::EventReader;
use crate::sync::OnceSlot;
use crate::{
    Attribute, DoctypeInfo, Error, Interner, NamespaceBinding, NodeKind, Position, QName, XmlEvent,
    XmlText,
};

enum Work<'a, S: ?Sized> {
    Open(NodeRef<'a, S>, bool),
    CloseElement(QName, crate::ExpandedName, usize),
    CloseDocument,
}

/// A reader of the XML events of a document, or of one element and its content.
///
/// Get an `Events` from the `events` method of a document, of a
/// [`DocumentRef`](super::DocumentRef::events), or of an [`ElementRef`](super::ElementRef::events).
/// The reader works with both document stores and with a custom [`Navigator`]. It does not copy the
/// tree.
///
/// `Events` is a lending reader: the names in an event borrow the reader. Finish with an event
/// before you ask for the next one. For this reason, `Events` does not implement [`Iterator`]. It
/// implements [`EventReader`], so you can give it to code that reads events from any source.
///
/// # What the events contain
///
/// - The events of a document start with `StartDocument` and end with `EndDocument`.
/// - The events of an element cover only that element and its content. The start event of the
///   element declares the namespaces that the content needs. So the events are complete without
///   the rest of the document.
/// - Text in an event can borrow the document. Names borrow the reader until the next call to
///   [`Self::next`].
/// - Each start event of an element allocates its lists of attributes and namespace declarations.
/// - The tree does not keep all lexical details. For example, it does not record if an empty
///   element was `<a/>` or `<a></a>`. The `empty` flag of an event describes the current tree.
/// - [`EventReader::base_uri`] returns the URI of the source document.
/// - A whole-document reader also reports DTD ID declarations and unparsed entities through
///   [`EventReader`]. Subtree readers do not. IDs registered by the application are not DTD
///   declarations.
/// - To repair namespace declarations, the reader can add names to a private copy of the name
///   table. The source does not change.
/// - A custom navigator with a document type node must give its details through
///   [`NodeRef::doctype_info`](crate::dom::NodeRef::doctype_info).
///
/// An event is an error if a document type node has no details, or if namespace repair runs out
/// of names or unused prefixes. Either error ends the stream. Later calls return `None`.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::model::EventKind;
/// use exemel::stream::adapters::StringEventReader;
///
/// let doc = Document::parse(StringEventReader::from_str("<root><item/></root>"))?;
/// let root = doc.document_element().ok_or("missing root")?;
///
/// let mut names = Vec::new();
/// let mut events = root.events();
/// while let Some(event) = events.next() {
///     if let EventKind::StartElement { name, .. } = event?.kind() {
///         names.push(name.local.to_owned());
///     }
/// }
/// assert_eq!(names, ["root", "item"]);
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[must_use = "event readers are lazy and do nothing unless consumed"]
pub struct Events<'a, S: ?Sized = DefaultNavigator<'a>> {
    doc: &'a S,
    interner: Cow<'a, Interner>,
    scope: NamespaceScope<&'a str, &'a str>,
    work: Vec<Work<'a, S>>,
    event_origin: Option<Cow<'a, str>>,
    root_origin: Option<String>,
    document_entities: Option<OnceSlot<Vec<(String, String)>>>,
}

impl<S: Navigator + fmt::Debug + ?Sized> fmt::Debug for Events<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Events")
            .field("doc", &self.doc)
            .field("interner", &self.interner)
            .field("scope", &self.scope)
            .field("work", &self.work)
            .field("event_origin", &self.event_origin)
            .field("root_origin", &self.root_origin)
            .field("document_entities", &self.document_entities)
            .finish()
    }
}

impl<S: Navigator + ?Sized> fmt::Debug for Work<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open(node, flag) => f.debug_tuple("Open").field(node).field(flag).finish(),
            Self::CloseElement(name, expanded, scope) => f
                .debug_tuple("CloseElement")
                .field(name)
                .field(expanded)
                .field(scope)
                .finish(),
            Self::CloseDocument => f.write_str("CloseDocument"),
        }
    }
}

impl<'a, S: Navigator + ?Sized> Events<'a, S> {
    pub(crate) fn interner(&self) -> &Interner {
        &self.interner
    }

    /// Returns the next event, or `None` after the last event.
    ///
    /// The names in the event borrow this reader until the next call.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<a>text</a>"))?;
    /// let mut events = doc.events();
    /// let mut count = 0;
    /// while let Some(event) = events.next() {
    ///     event?;
    ///     count += 1;
    /// }
    /// // StartDocument, <a>, text, </a>, EndDocument
    /// assert_eq!(count, 5);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if a document type node has no details, or if the name table is full during
    /// namespace repair, or if no unused namespace prefix is available. The reader returns the
    /// error once and then returns `None`.
    #[expect(
        clippy::should_implement_trait,
        reason = "event names borrow this reader until its next advance"
    )]
    pub fn next(&mut self) -> Option<crate::Result<crate::model::XmlEvent<'_, 'a>>> {
        self.next_raw_event().map(|event| {
            event.map(|event| {
                crate::model::XmlEvent::from_raw(event, self.interner()).with_origin(
                    self.event_origin
                        .as_deref()
                        .map(crate::model::EventOrigin::new),
                )
            })
        })
    }

    fn intern_name(&mut self, name: &str) -> crate::Result<crate::Atom> {
        if let Some(atom) = self.interner.get(name) {
            Ok(atom)
        } else {
            self.interner.to_mut().try_intern(name)
        }
    }

    /// Read a document, subtree, or child-list leaf.
    ///
    /// # Panics
    /// Panics if `node` is an attribute or namespace node.
    pub(crate) fn new(node: NodeRef<'a, S>) -> Self {
        let doc = node.document();
        assert!(
            !matches!(node.kind(), NodeKind::Attribute | NodeKind::Namespace),
            "DOM event reader requires a child-list node"
        );
        Self {
            doc,
            interner: Cow::Borrowed(doc.interner()),
            scope: NamespaceScope::new(),
            work: vec![Work::Open(node, false)],
            event_origin: None,
            root_origin: node.detached_entity_origin(),
            document_entities: (node.kind() == NodeKind::Document).then(OnceSlot::new),
        }
    }

    fn open_element(
        &mut self,
        node: NodeRef<'a, S>,
        child: Option<NodeRef<'a, S>>,
    ) -> crate::Result<XmlEvent<'a>> {
        let name = node.raw_qname().expect("element has a name");
        let expanded = node.raw_expanded_name().expect("element has a name");
        let lexical_prefix = name.prefix.map(|p| self.doc.interner().resolve(p));
        let mut declarations: Vec<SinkNs<'a>> = node
            .as_element()
            .expect("element has valid name metadata")
            .namespaces()
            .map(super::typed_node_refs::NamespaceRef::as_node)
            .map(|ns| {
                let (prefix, uri) = ns.raw_namespace_binding().expect("namespace has a binding");
                SinkNs {
                    prefix: prefix.map(|p| self.doc.interner().resolve(p)),
                    uri: self.doc.interner().resolve(uri),
                }
            })
            .collect();
        let prefix = super::namespace_repair::synthesize_namespace_for(
            self.doc.interner(),
            expanded.namespace,
            lexical_prefix,
            true,
            &self.scope,
            &mut declarations,
            |_| false,
        )?;
        let event_name = QName {
            prefix: prefix.map(|p| self.intern_name(p)).transpose()?,
            local: name.local,
        };
        let mut used_prefixes: Vec<&'a str> = prefix.into_iter().collect();
        let attributes = node
            .as_element()
            .expect("element has valid name metadata")
            .attributes()
            .map(super::attribute_ref::AttributeRef::as_node)
            .map(|attr| {
                let q = attr.raw_qname().expect("attribute has a name");
                let attr_expanded = attr.raw_expanded_name().expect("attribute has a name");
                let lexical_prefix = q.prefix.map(|p| self.doc.interner().resolve(p));
                let prefix = if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "synthesize_namespace_for(None,None,false) returns None without declaration, scope or name-admission side effects.")]
                attr_expanded.namespace.is_none() && lexical_prefix.is_none() {
                    None
                } else {
                    super::namespace_repair::synthesize_namespace_for(
                        self.doc.interner(),
                        attr_expanded.namespace,
                        lexical_prefix,
                        false,
                        &self.scope,
                        &mut declarations,
                        |candidate| used_prefixes.contains(&candidate),
                    )?
                };
                used_prefixes.extend(prefix);
                Ok(Attribute {
                    name: QName {
                        prefix: prefix.map(|p| self.intern_name(p)).transpose()?,
                        local: q.local,
                    },
                    expanded: attr_expanded,
                    value: XmlText::from(attr.string_value()),
                })
            })
            .collect::<crate::Result<Vec<_>>>()?;
        // Every declaration names a document atom or a generated prefix that the element or an
        // attribute above has interned.
        let interned = |name| {
            self.interner
                .get(name)
                .expect("every declaration names an interned atom")
        };
        let namespaces = declarations
            .iter()
            .map(|ns| NamespaceBinding {
                prefix: ns.prefix.map(interned),
                uri: interned(ns.uri),
            })
            .collect();
        let pushed = declarations.len();
        self.scope
            .extend(declarations.iter().map(|ns| (ns.prefix, ns.uri)));
        self.work
            .push(Work::CloseElement(event_name, expanded, pushed));
        if let Some(child) = child {
            self.work.push(Work::Open(child, true));
        }
        Ok(XmlEvent::StartElement {
            name: event_name,
            expanded,
            attributes,
            namespaces,
            empty: child.is_none(),
        })
    }
}

impl<'a, S: Navigator + ?Sized> Events<'a, S> {
    pub(crate) fn next_raw_event(&mut self) -> Option<crate::Result<XmlEvent<'a>>> {
        self.event_origin = None;
        while let Some(work) = self.work.pop() {
            match work {
                Work::CloseDocument => return Some(Ok(XmlEvent::EndDocument)),
                Work::CloseElement(name, expanded, pushed) => {
                    self.scope.truncate(self.scope.len() - pushed);
                    return Some(Ok(XmlEvent::EndElement { name, expanded }));
                }
                Work::Open(node, siblings) => {
                    self.event_origin = if matches!(
                        node.kind(),
                        NodeKind::Element | NodeKind::ProcessingInstruction
                    ) {
                        node.entity_origin().map(Cow::Borrowed).or_else(|| {
                            (!siblings)
                                .then(|| self.root_origin.take().map(Cow::Owned))
                                .flatten()
                        })
                    } else {
                        None
                    };
                    if siblings && let Some(next) = node.next_sibling() {
                        self.work.push(Work::Open(next, true));
                    }
                    let child = node.first_child();
                    match node.kind() {
                        NodeKind::Document => {
                            self.work.push(Work::CloseDocument);
                            if let Some(child) = child {
                                self.work.push(Work::Open(child, true));
                            }
                            return Some(Ok(XmlEvent::StartDocument {
                                declaration: self.doc.declaration().cloned(),
                            }));
                        }
                        NodeKind::Element => {
                            let result = self.open_element(node, child);
                            if result.is_err() {
                                self.work.clear();
                            }
                            return Some(result);
                        }
                        NodeKind::Text => {
                            return Some(Ok(XmlEvent::Text(XmlText::from(node.string_value()))));
                        }
                        NodeKind::CData => {
                            return Some(Ok(XmlEvent::CData(XmlText::from(node.string_value()))));
                        }
                        NodeKind::Comment => {
                            return Some(Ok(XmlEvent::Comment(XmlText::from(node.string_value()))));
                        }
                        NodeKind::ProcessingInstruction => {
                            return Some(Ok(XmlEvent::ProcessingInstruction {
                                target: XmlText::from(node.pi_target().expect("PI has a target")),
                                data: XmlText::from(node.string_value()),
                            }));
                        }
                        NodeKind::DocumentType => {
                            let Some((name, public_id, system_id)) = node.doctype_info() else {
                                self.work.clear();
                                return Some(Err(Error::malformed_tag(Position::START)
                                    .with_context(
                                        "navigator has a doctype node without doctype details",
                                    )));
                            };
                            return Some(Ok(XmlEvent::Doctype(DoctypeInfo {
                                name: XmlText::from(name),
                                public_id: public_id.map(XmlText::from),
                                system_id: system_id.map(XmlText::from),
                            })));
                        }
                        NodeKind::Attribute | NodeKind::Namespace => {}
                    }
                }
            }
        }
        None
    }
}

impl<'a, S: Navigator + ?Sized> EventReader<'a> for Events<'a, S> {
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    fn declared_id_attributes(&self) -> Vec<crate::model::DeclaredIdAttribute<'_>> {
        let mut declarations = Vec::new();
        if self.document_entities.is_some() {
            let names = self.doc.interner();
            self.doc
                .storage_for_each_scoped_id_attribute(&mut |element, attribute| {
                    declarations.push(crate::model::DeclaredIdAttribute::new(
                        names.resolve(element),
                        names.resolve(attribute),
                    ));
                });
        }
        declarations
    }

    fn for_each_unparsed_entity<'s>(&'s self, visit: &mut dyn FnMut(&'s str, &'s str)) {
        let Some(entities) = &self.document_entities else {
            return;
        };
        // Navigator strings can expire when the callback returns. Cache copies so the visitor
        // can keep its references for the duration of the borrow of this reader.
        let entities = entities.get_or_init(|| {
            let mut pairs = Vec::new();
            self.doc.for_each_unparsed_entity(&mut |name, uri| {
                pairs.push((String::from(name), String::from(uri)));
            });
            pairs
        });
        for (name, uri) in entities {
            visit(name, uri);
        }
    }

    fn base_uri(&self) -> Option<&str> {
        self.doc.base_uri()
    }

    fn event_origin(&self) -> Option<crate::model::EventOrigin<'_>> {
        self.event_origin
            .as_deref()
            .map(crate::model::EventOrigin::new)
    }

    fn next_event(&mut self) -> Option<crate::Result<crate::model::XmlEvent<'_, 'a>>> {
        self.next()
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;

    #[test]
    fn events_debug_includes_all_struct_field_names() {
        let doc = Document::parse(StringEventReader::from_str("<a/>")).expect("parse");
        let events = Events::new(doc.root().as_node());
        let formatted = format!("{events:?}");
        for field in [
            "Events { ",
            "doc: ",
            ", interner: ",
            ", scope: ",
            ", work: ",
            ", event_origin: ",
            ", root_origin: ",
            ", document_entities: ",
        ] {
            assert!(
                formatted.contains(field),
                "missing {field:?} in {formatted}"
            );
        }
        assert_eq!(
            formatted.matches(", interner: ").count(),
            2,
            "expected both Document and Events interner fields in {formatted}"
        );
    }
}
