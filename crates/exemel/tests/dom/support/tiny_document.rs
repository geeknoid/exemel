//! Independent node storage for public navigator integration tests.
#![expect(dead_code, reason = "shared provider fixture APIs vary by test target")]
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test fixtures and assertions"
)]

use std::borrow::Cow;
use std::cmp::Ordering;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use exemel::dom::{DocumentIdentity, NodeAccessError, NodeHandle, NodeProvider, SourceDocument};
use exemel::model::{Declaration, EventKind, ExpandedName, NodeKind, QName};
use exemel::stream::adapters::StringEventReader;

#[derive(Clone, Debug)]
pub(crate) struct OwnedQName {
    pub(crate) prefix: Option<String>,
    pub(crate) local: String,
}

impl OwnedQName {
    pub(crate) fn view(&self) -> QName<'_> {
        QName {
            prefix: self.prefix.as_deref(),
            local: &self.local,
        }
    }
}

impl From<QName<'_>> for OwnedQName {
    fn from(name: QName<'_>) -> Self {
        Self {
            prefix: name.prefix.map(str::to_owned),
            local: name.local.to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OwnedExpandedName {
    pub(crate) namespace: Option<String>,
    pub(crate) local: String,
}

impl OwnedExpandedName {
    pub(crate) fn view(&self) -> ExpandedName<'_> {
        ExpandedName::new(self.namespace.as_deref(), &self.local)
    }
}

impl From<ExpandedName<'_>> for OwnedExpandedName {
    fn from(name: ExpandedName<'_>) -> Self {
        Self {
            namespace: name.namespace.map(str::to_owned),
            local: name.local.to_owned(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Row {
    pub(crate) kind: NodeKind,
    pub(crate) parent: Option<u32>,
    pub(crate) first: Option<u32>,
    pub(crate) next: Option<u32>,
    pub(crate) prev: Option<u32>,
    pub(crate) attribute: Option<u32>,
    pub(crate) namespace: Option<u32>,
    pub(crate) name: Option<OwnedQName>,
    pub(crate) expanded: Option<OwnedExpandedName>,
    pub(crate) binding: Option<(Option<String>, String)>,
    pub(crate) target: Option<String>,
    pub(crate) value: String,
}

impl Row {
    pub(crate) fn new(kind: NodeKind, parent: Option<u32>) -> Self {
        Self {
            kind,
            parent,
            first: None,
            next: None,
            prev: None,
            attribute: None,
            namespace: None,
            name: None,
            expanded: None,
            binding: None,
            target: None,
            value: String::new(),
        }
    }
}

/// Independent storage: no `Document`, `ReadOnlyDocument`, or borrowed backing navigator.
#[derive(Debug)]
pub(crate) struct TinyDocument {
    pub(crate) handles: DocumentIdentity,
    pub(crate) handle_offset: u32,
    pub(crate) rows: Vec<Row>,
    pub(crate) declaration: Option<Declaration>,
    pub(crate) base_uri: Option<String>,
    pub(crate) declared_ids: Vec<OwnedExpandedName>,
    pub(crate) enumeration: Option<Vec<NodeHandle>>,
    pub(crate) owned_leaf_text: bool,
    pub(crate) changing_text_reads: Option<AtomicUsize>,
}

impl TinyDocument {
    pub(crate) fn chain(local: &str, levels: usize) -> SourceDocument<Self> {
        assert!(levels > 0);
        let mut provider = Self::parse_provider(&format!("<{local}/>"));
        let mut parent = 1;
        for _ in 1..levels {
            let mut row = Row::new(NodeKind::Element, Some(parent));
            row.name = Some(OwnedQName {
                prefix: None,
                local: local.into(),
            });
            row.expanded = Some(OwnedExpandedName {
                namespace: None,
                local: local.into(),
            });
            parent = provider.append(row);
        }
        SourceDocument::new(provider).unwrap()
    }

    pub(crate) fn empty() -> SourceDocument<Self> {
        let mut provider = Self::parse_provider("<empty/>");
        provider.rows.truncate(1);
        provider.rows[0] = Row::new(NodeKind::Document, None);
        SourceDocument::new(provider).unwrap()
    }

    pub(crate) fn parse(xml: &str) -> SourceDocument<Self> {
        SourceDocument::new(Self::parse_provider(xml)).unwrap()
    }

    pub(crate) fn parse_provider(xml: &str) -> Self {
        let mut doc = Self {
            handles: DocumentIdentity::new().unwrap(),
            handle_offset: 0,
            rows: vec![Row::new(NodeKind::Document, None)],
            declaration: None,
            base_uri: None,
            declared_ids: Vec::new(),
            enumeration: None,
            owned_leaf_text: false,
            changing_text_reads: None,
        };
        let mut parents = vec![0];
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            let parent = *parents.last().unwrap();
            let event = event.unwrap();
            match event.kind() {
                EventKind::StartDocument { declaration } => doc.declaration = declaration.cloned(),
                EventKind::EndDocument => {}
                EventKind::StartElement {
                    name,
                    attributes,
                    namespaces,
                    ..
                } => {
                    let mut row = Row::new(NodeKind::Element, Some(parent));
                    row.name = Some(
                        QName {
                            prefix: name.prefix,
                            local: name.local,
                        }
                        .into(),
                    );
                    row.expanded = Some(ExpandedName::new(name.namespace, name.local).into());
                    let element = doc.append(row);
                    for ns in namespaces {
                        let mut row = Row::new(NodeKind::Namespace, Some(element));
                        row.binding = Some((ns.prefix.map(str::to_owned), ns.uri.to_owned()));
                        doc.append(row);
                    }
                    for attr in attributes {
                        let mut row = Row::new(NodeKind::Attribute, Some(element));
                        row.name = Some(
                            QName {
                                prefix: attr.name.prefix,
                                local: attr.name.local,
                            }
                            .into(),
                        );
                        row.expanded =
                            Some(ExpandedName::new(attr.name.namespace, attr.name.local).into());
                        attr.value.clone_into(&mut row.value);
                        doc.append(row);
                    }
                    parents.push(element);
                }
                EventKind::EndElement { .. } => {
                    parents.pop();
                }
                EventKind::Text(text) | EventKind::CData(text) => {
                    let mut row = Row::new(NodeKind::Text, Some(parent));
                    text.clone_into(&mut row.value);
                    doc.append(row);
                }
                EventKind::Comment(text) => {
                    let mut row = Row::new(NodeKind::Comment, Some(parent));
                    text.clone_into(&mut row.value);
                    doc.append(row);
                }
                EventKind::ProcessingInstruction { target, data } => {
                    let mut row = Row::new(NodeKind::ProcessingInstruction, Some(parent));
                    row.target = Some(target.to_owned());
                    data.clone_into(&mut row.value);
                    doc.append(row);
                }
                EventKind::Doctype(_) | EventKind::EntityReference(_) => {
                    panic!("TinyDocument fixtures do not support DTD nodes")
                }
            }
        }
        doc
    }

    pub(crate) fn append(&mut self, row: Row) -> u32 {
        let index = u32::try_from(self.rows.len()).unwrap();
        let parent = &mut self.rows[row.parent.unwrap() as usize];
        let first = match row.kind {
            NodeKind::Attribute => &mut parent.attribute,
            NodeKind::Namespace => &mut parent.namespace,
            _ => &mut parent.first,
        };
        let previous = *first;
        if previous.is_none() {
            *first = Some(index);
        }
        self.rows.push(row);
        if let Some(mut previous) = previous {
            while let Some(next) = self.rows[previous as usize].next {
                previous = next;
            }
            self.rows[previous as usize].next = Some(index);
            self.rows[index as usize].prev = Some(previous);
        }
        index
    }

    pub(crate) fn handle(&self, index: u32) -> NodeHandle {
        self.handles.handle(self.handle_offset + index).unwrap()
    }
}

impl TinyDocument {
    pub(crate) fn storage_len(&self) -> usize {
        self.rows.len()
    }
    pub(crate) fn storage_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        let position = self
            .handles
            .resolve(handle, self.handle_offset as usize + self.rows.len())?;
        let position = position
            .checked_sub(self.handle_offset as usize)
            .ok_or(NodeAccessError::InvalidHandle)?;
        (position < self.rows.len())
            .then_some(position)
            .ok_or(NodeAccessError::InvalidHandle)
    }
    pub(crate) fn storage_handle(&self, position: usize) -> NodeHandle {
        assert!(position < self.rows.len());
        self.handle(u32::try_from(position).unwrap())
    }
    #[expect(
        clippy::unused_self,
        reason = "fixture primitive matches checked forwarding signatures"
    )]
    pub(crate) fn storage_root(&self) -> usize {
        0
    }
    pub(crate) fn declaration(&self) -> Option<&Declaration> {
        self.declaration.as_ref()
    }
    pub(crate) fn for_each_declared_id_attribute<'a>(
        &'a self,
        visit: &mut dyn FnMut(ExpandedName<'a>),
    ) {
        for name in &self.declared_ids {
            visit(name.view());
        }
    }
    pub(crate) fn storage_kind(&self, c: usize) -> NodeKind {
        self.rows[c].kind
    }
    pub(crate) fn storage_parent(&self, c: usize) -> Option<usize> {
        (self.rows[c].parent).map(|position| position as usize)
    }
    pub(crate) fn storage_first_child(&self, c: usize) -> Option<usize> {
        (self.rows[c].first).map(|position| position as usize)
    }
    pub(crate) fn storage_next_sibling(&self, c: usize) -> Option<usize> {
        let row = &self.rows[c];
        if matches!(row.kind, NodeKind::Attribute | NodeKind::Namespace) {
            None
        } else {
            (row.next).map(|position| position as usize)
        }
    }
    pub(crate) fn storage_prev_sibling(&self, c: usize) -> Option<usize> {
        let row = &self.rows[c];
        if matches!(row.kind, NodeKind::Attribute | NodeKind::Namespace) {
            None
        } else {
            (row.prev).map(|position| position as usize)
        }
    }
    pub(crate) fn storage_first_attribute(&self, c: usize) -> Option<usize> {
        (self.rows[c].attribute).map(|position| position as usize)
    }
    pub(crate) fn storage_next_attribute(&self, c: usize) -> Option<usize> {
        let row = &self.rows[c];
        if row.kind == NodeKind::Attribute {
            (row.next).map(|position| position as usize)
        } else {
            None
        }
    }
    pub(crate) fn storage_first_namespace(&self, c: usize) -> Option<usize> {
        (self.rows[c].namespace).map(|position| position as usize)
    }
    pub(crate) fn storage_next_namespace(&self, c: usize) -> Option<usize> {
        let row = &self.rows[c];
        if row.kind == NodeKind::Namespace {
            (row.next).map(|position| position as usize)
        } else {
            None
        }
    }
    pub(crate) fn storage_same_node(&self, a: usize, b: usize) -> bool {
        assert!(a < self.rows.len() && b < self.rows.len());
        a == b
    }
    pub(crate) fn storage_document_order(&self, a: usize, b: usize) -> Ordering {
        assert!(a < self.rows.len() && b < self.rows.len());
        a.cmp(&b)
    }
    pub(crate) fn storage_expanded_name(&self, c: usize) -> Option<ExpandedName<'_>> {
        self.rows[c].expanded.as_ref().map(OwnedExpandedName::view)
    }
    pub(crate) fn storage_qname(&self, c: usize) -> Option<QName<'_>> {
        self.rows[c].name.as_ref().map(OwnedQName::view)
    }
    pub(crate) fn storage_pi_target(&self, c: usize) -> Option<&str> {
        self.rows[c].target.as_deref()
    }
    pub(crate) fn storage_namespace_binding(&self, c: usize) -> Option<(Option<&str>, &str)> {
        self.rows[c]
            .binding
            .as_ref()
            .map(|(prefix, uri)| (prefix.as_deref(), uri.as_str()))
    }
    pub(crate) fn storage_namespace_node_name(&self, c: usize) -> Option<&str> {
        self.rows[c]
            .binding
            .as_ref()
            .map(|(prefix, _)| prefix.as_deref().unwrap_or(""))
    }
    pub(crate) fn storage_string_value(&self, c: usize) -> Cow<'_, str> {
        let row = &self.rows[c];
        if let Some((_, uri)) = &row.binding {
            return Cow::Borrowed(uri);
        }
        if !matches!(row.kind, NodeKind::Document | NodeKind::Element) {
            if self.owned_leaf_text {
                return Cow::Owned(row.value.clone());
            }
            return Cow::Borrowed(&row.value);
        }
        let mut text = String::new();
        let mut pending = Vec::new();
        let mut child = self.storage_first_child(c);
        while let Some(node) = child {
            if self.rows[node].kind == NodeKind::Text {
                text.push_str(&self.rows[node].value);
            }
            if let Some(next) = self.storage_next_sibling(node) {
                pending.push(next);
            }
            child = self.storage_first_child(node).or_else(|| pending.pop());
        }
        Cow::Owned(text)
    }
}

macro_rules! checked_value {
    ($($name:ident => $raw:ident -> $result:ty;)*) => {$(
        fn $name(&self, node: NodeHandle) -> Result<$result, NodeAccessError> {
            Ok(self.$raw(self.storage_resolve(node)?))
        }
    )*};
}

macro_rules! checked_link {
    ($($name:ident => $raw:ident;)*) => {$(
        fn $name(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
            Ok(self.$raw(self.storage_resolve(node)?)
                .map(|position| self.storage_handle(position)))
        }
    )*};
}

impl NodeProvider for TinyDocument {
    fn base_uri(&self) -> Option<&str> {
        self.base_uri.as_deref()
    }

    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        if let Some(handles) = &self.enumeration {
            for &handle in handles {
                visitor(handle);
            }
            return;
        }
        for position in 0..self.storage_len() {
            visitor(self.storage_handle(position));
        }
    }
    fn root_handle(&self) -> NodeHandle {
        self.storage_handle(self.storage_root())
    }
    fn declaration(&self) -> Option<&Declaration> {
        self.declaration()
    }
    fn for_each_declared_id_attribute<'a>(&'a self, visitor: &mut dyn FnMut(ExpandedName<'a>)) {
        self.for_each_declared_id_attribute(visitor);
    }
    fn same_node(&self, a: NodeHandle, b: NodeHandle) -> Result<bool, NodeAccessError> {
        Ok(self.storage_same_node(self.storage_resolve(a)?, self.storage_resolve(b)?))
    }
    fn document_order(&self, a: NodeHandle, b: NodeHandle) -> Result<Ordering, NodeAccessError> {
        Ok(self.storage_document_order(self.storage_resolve(a)?, self.storage_resolve(b)?))
    }
    checked_value! {
        kind => storage_kind -> NodeKind;
        expanded_name => storage_expanded_name -> Option<ExpandedName<'_>>;
        qname => storage_qname -> Option<QName<'_>>;
        pi_target => storage_pi_target -> Option<&str>;
        namespace_node_name => storage_namespace_node_name -> Option<&str>;
        namespace_binding => storage_namespace_binding -> Option<(Option<&str>, &str)>;
    }
    fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
        let position = self.storage_resolve(node)?;
        if self.rows[position].value == "inner"
            && let Some(reads) = &self.changing_text_reads
        {
            let reads = reads.fetch_add(1, AtomicOrdering::Relaxed);
            return Ok(Cow::Borrowed(if reads < 8 { "inner" } else { "match" }));
        }
        Ok(self.storage_string_value(position))
    }
    checked_link! {
        parent => storage_parent;
        first_child => storage_first_child;
        next_sibling => storage_next_sibling;
        prev_sibling => storage_prev_sibling;
        first_attribute => storage_first_attribute;
        next_attribute => storage_next_attribute;
        first_namespace => storage_first_namespace;
        next_namespace => storage_next_namespace;
    }
}
