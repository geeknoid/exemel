use super::corpus::{self, Shape};
use exemel::dom::{Document, Navigator, NodeHandle, NodeRef, ReadOnlyDocument};
use exemel::stream::WriterOptions;
use exemel::stream::adapters::StringEventReader;

pub(crate) struct ShapeInputs {
    mutable: Document,
    readonly: ReadOnlyDocument,
    options: WriterOptions,
}

impl ShapeInputs {
    pub(crate) fn new(shape: Shape, indent: bool) -> Self {
        Self::scaled(shape, indent, corpus::DEFAULT_SIZE)
    }

    pub(crate) fn scaled(shape: Shape, indent: bool, bytes: usize) -> Self {
        let xml = corpus::document(shape, bytes);
        let mutable = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let readonly = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        let options = WriterOptions::default().with_indent(indent.then(|| "  ".into()));
        let input = Self {
            mutable,
            readonly,
            options,
        };
        assert_eq!(
            input.readonly_bytes(),
            input.mutable.to_bytes_with_options(&input.options).unwrap()
        );
        assert_eq!(
            input.readonly_string(),
            input
                .mutable
                .to_xml_string_with_options(&input.options)
                .unwrap()
        );
        let expected = reference_walk(input.mutable.root().as_node());
        assert_eq!(input.mutable_walk(), expected);
        assert_eq!(input.readonly_walk(), expected);
        input
    }

    pub(crate) fn readonly_bytes(&self) -> Vec<u8> {
        self.readonly.to_bytes_with_options(&self.options).unwrap()
    }

    pub(crate) fn readonly_string(&self) -> String {
        self.readonly
            .to_xml_string_with_options(&self.options)
            .unwrap()
    }

    pub(crate) fn mutable_walk(&self) -> (usize, usize) {
        generic_walk(self.mutable.root().as_node())
    }

    pub(crate) fn readonly_walk(&self) -> (usize, usize) {
        generic_walk(self.readonly.root().as_node())
    }
}

fn generic_walk<N: Navigator + ?Sized>(root: NodeRef<'_, N>) -> (usize, usize) {
    root.descendants()
        .fold((0, 0), |(nodes, attributes), node| {
            (
                nodes + 1,
                attributes
                    + node
                        .as_element()
                        .map_or(0, |element| element.attributes().count()),
            )
        })
}

fn reference_walk<N: Navigator + ?Sized>(root: NodeRef<'_, N>) -> (usize, usize) {
    let mut pending = Vec::new();
    let mut child = root.first_child();
    while let Some(node) = child {
        pending.push(node);
        child = node.next_sibling();
    }
    let mut counts = (0, 0);
    while let Some(node) = pending.pop() {
        counts.0 += 1;
        if let Some(element) = node.as_element() {
            counts.1 += element.attributes().count();
        }
        let mut child = node.first_child();
        while let Some(node) = child {
            pending.push(node);
            child = node.next_sibling();
        }
    }
    counts
}

pub(crate) struct AxisInputs {
    document: Document,
    selected: NodeHandle,
}

impl AxisInputs {
    pub(crate) fn new(shape: Shape, position: usize) -> Self {
        Self::scaled(shape, position, 16 * 1024)
    }

    pub(crate) fn scaled(shape: Shape, position: usize, bytes: usize) -> Self {
        assert!(position < 3);
        let xml = corpus::document(shape, bytes);
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let nodes: Vec<_> = document.root().as_node().descendants().collect();
        let leaves: Vec<_> = nodes
            .iter()
            .copied()
            .filter(|node| {
                node.as_element()
                    .is_some_and(|element| element.as_node().child_elements().next().is_none())
            })
            .collect();
        let node = leaves[[0, leaves.len() / 2, leaves.len() - 1][position]];
        let index = nodes
            .iter()
            .position(|candidate| *candidate == node)
            .unwrap();
        let following_index = index + 1 + node.descendants().count();
        let expected_first = nodes.get(following_index).map(|node| node.handle());
        let expected_following = nodes.len() - following_index;
        // The document node is outside `nodes` but is included by `ancestors()`.
        let expected_preceding = index + 1 - node.ancestors().count();
        let selected = node.handle();
        let input = Self { document, selected };
        assert_eq!(input.following_first(), expected_first);
        assert_eq!(input.following_count(), expected_following);
        assert_eq!(input.preceding_count(), expected_preceding);
        input
    }

    pub(crate) fn following_first(&self) -> Option<NodeHandle> {
        self.document
            .resolve(self.selected)
            .unwrap()
            .following()
            .next()
            .map(NodeRef::handle)
    }

    pub(crate) fn following_count(&self) -> usize {
        self.document
            .resolve(self.selected)
            .unwrap()
            .following()
            .count()
    }

    pub(crate) fn preceding_count(&self) -> usize {
        self.document
            .resolve(self.selected)
            .unwrap()
            .preceding()
            .count()
    }
}
