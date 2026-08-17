//! One-factor namespace and token ladders. Fixture construction and byte oracles are untimed.

#![allow(
    unused_imports,
    reason = "several targets compile this module, and not every target triggers the lint"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZero;
use std::sync::OnceLock;

use std::fmt::Write as _;

use std::hint::black_box;

use bytesbuf::BytesView;

use exemel::bench_reader::Corpus;

use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};

use exemel::c14n::CanonicalizerError;
use exemel::dom::ElementHandle;
use exemel::dom::ElementRef;
use exemel::dom::NavigatorExt;
use exemel::dom::NodeRef;
use exemel::dom::{Document, NodeHandle};
use exemel::stream::adapters::StringEventReader;

#[derive(Clone, Copy)]
struct Shape {
    depth: usize,
    bindings: usize,
    shadow: bool,
    inclusive: usize,
    attributes: usize,
    text: usize,
}

impl Default for Shape {
    fn default() -> Self {
        Self {
            depth: 8,
            bindings: 4,
            shadow: true,
            inclusive: 0,
            attributes: 4,
            text: 1,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Path {
    Whole,
    Subtree,
    Dense,
    Sparse,
    Orphan,
    Events,
    Bytes,
}

pub(super) struct Fixture {
    xml: String,
    doc: Document,
    leaf: NodeHandle,
    dense: BTreeSet<NodeHandle>,
    sparse: BTreeSet<NodeHandle>,
    orphan: BTreeSet<NodeHandle>,
    engine: CanonicalizationEngine,
    events: Corpus<'static>,
    whole_expected: Vec<u8>,
    leaf_expected: Vec<u8>,
    sparse_expected: Vec<u8>,
    orphan_expected: Vec<u8>,
}

fn prefix(shape: Shape, depth: usize, index: usize) -> String {
    if shape.shadow {
        format!("p{index:03}")
    } else {
        format!("p{depth:03}_{index:03}")
    }
}

fn start_tag(bindings: &BTreeMap<String, String>, shape: Shape) -> String {
    let mut tag = String::from("<e");
    for (prefix, uri) in bindings {
        write!(tag, " xmlns:{prefix}=\"{uri}\"").unwrap();
    }
    for index in 0..shape.attributes {
        write!(tag, " a{index:03}=\"v\"").unwrap();
    }
    tag.push('>');
    tag
}

impl Fixture {
    #[expect(
        clippy::too_many_lines,
        reason = "fixture construction and independent byte oracles"
    )]
    fn new(shape: Shape, exclusive: bool, materialized: bool) -> Self {
        let inclusive: Vec<_> = (0..shape.inclusive).map(|i| prefix(shape, 0, i)).collect();
        let engine = CanonicalizationEngine::builder()
            .mode(if exclusive {
                CanonicalizationMode::Exclusive
            } else {
                CanonicalizationMode::InclusiveXml11
            })
            .inclusive_prefixes(inclusive.clone())
            .output_chunk_size(NonZero::new(4096).unwrap())
            .build();
        let mut xml = String::new();
        let mut expected = String::new();
        let mut scope = BTreeMap::new();
        let mut leaf_bindings = BTreeMap::new();
        let mut leaf_local = BTreeMap::new();
        for depth in 0..shape.depth {
            let local: BTreeMap<_, _> = (0..shape.bindings)
                .map(|i| (prefix(shape, depth, i), format!("urn:{depth}:{i}")))
                .collect();
            scope.extend(local.clone());
            let visible: BTreeMap<_, _> = local
                .iter()
                .filter(|(prefix, _)| !exclusive || inclusive.contains(prefix))
                .map(|(p, u)| (p.clone(), u.clone()))
                .collect();
            xml.push_str(
                start_tag(
                    &local,
                    Shape {
                        attributes: 0,
                        ..shape
                    },
                )
                .trim_end_matches('>'),
            );
            for index in (0..shape.attributes).rev() {
                write!(xml, " a{index:03}=\"v\"").unwrap();
            }
            xml.push('>');
            expected.push_str(&start_tag(&visible, shape));
            if depth + 1 == shape.depth {
                leaf_local = visible;
                leaf_bindings = scope
                    .iter()
                    .filter(|(prefix, _)| !exclusive || inclusive.contains(prefix))
                    .map(|(p, u)| (p.clone(), u.clone()))
                    .collect();
            }
        }
        let text = "t".repeat(shape.text);
        xml.push_str(&text);
        expected.push_str(&text);
        for _ in 0..shape.depth {
            xml.push_str("</e>");
            expected.push_str("</e>");
        }
        let leaf_expected = format!("{}{text}</e>", start_tag(&leaf_bindings, shape)).into_bytes();
        let sparse_expected = format!("{}{text}</e>", start_tag(&leaf_local, shape)).into_bytes();
        let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        if materialized {
            doc.materialize_namespace_nodes().unwrap();
        }
        let elements: Vec<_> = doc
            .root()
            .as_node()
            .descendants()
            .filter_map(NodeRef::as_element)
            .collect();
        let leaf = *elements.last().unwrap();
        let mut dense: BTreeSet<_> = doc
            .root()
            .as_node()
            .descendants()
            .map(NodeRef::handle)
            .collect();
        for &element in &elements {
            dense.extend(element.attributes().map(|node| node.as_node().handle()));
            dense.extend(
                element
                    .namespaces_in_scope()
                    .map(|node| node.as_node().handle()),
            );
        }
        let mut sparse = BTreeSet::from([leaf.as_node().handle()]);
        sparse.extend(leaf.as_node().children().map(NodeRef::handle));
        sparse.extend(leaf.attributes().map(|node| node.as_node().handle()));
        // Only leaf declarations are selected: inherited declaration IDs in the fallback
        // axis would also select orphan namespace nodes on omitted ancestors.
        let leaf_prefixes: BTreeSet<_> = (0..shape.bindings)
            .map(|index| prefix(shape, shape.depth - 1, index))
            .collect();
        sparse.extend(
            leaf.namespaces_in_scope()
                .filter(|&node| {
                    node.as_node()
                        .namespace_node_name()
                        .is_some_and(|name| leaf_prefixes.contains(name))
                })
                .map(|node| node.as_node().handle()),
        );
        let orphan_node = leaf.namespaces_in_scope().into_iter().find(|&node| {
            node.as_node().namespace_node_name() == Some(prefix(shape, shape.depth - 1, 0).as_str())
        });
        let orphan: BTreeSet<_> = orphan_node
            .into_iter()
            .map(|node| node.as_node().handle())
            .collect();
        let orphan_expected = if shape.bindings != 0
            && (!exclusive || inclusive.contains(&prefix(shape, shape.depth - 1, 0)))
        {
            format!(
                " xmlns:{}=\"urn:{}:0\"",
                prefix(shape, shape.depth - 1, 0),
                shape.depth - 1
            )
            .into_bytes()
        } else {
            Vec::new()
        };
        let events = Corpus::parse_owned(&xml).unwrap();
        let leaf = leaf.as_node().handle();
        Self {
            xml,
            doc,
            leaf,
            dense,
            sparse,
            orphan,
            engine,
            events,
            whole_expected: expected.into_bytes(),
            leaf_expected,
            sparse_expected,
            orphan_expected,
        }
    }

    pub(super) fn expected(&self, path: Path) -> &[u8] {
        match path {
            Path::Whole | Path::Dense | Path::Events | Path::Bytes => &self.whole_expected,
            Path::Subtree => &self.leaf_expected,
            Path::Sparse => &self.sparse_expected,
            Path::Orphan => &self.orphan_expected,
        }
    }

    pub(super) fn run(&self, path: Path, mut receive: impl FnMut(BytesView)) {
        static MEMORY: OnceLock<bytesbuf::mem::GlobalPool> = OnceLock::new();
        let memory = MEMORY.get_or_init(bytesbuf::mem::GlobalPool::new);
        let mut drain =
            |chunks: &mut dyn Iterator<Item = Result<BytesView, CanonicalizerError>>| {
                for chunk in chunks {
                    let chunk = chunk.unwrap();
                    assert!(chunk.len() <= 4096);
                    receive(chunk);
                }
            };
        match path {
            Path::Whole => drain(&mut self.engine.canonicalize(&self.doc, memory)),
            Path::Subtree => drain(&mut self.engine.canonicalize_subtree(
                NavigatorExt::node(&self.doc, self.leaf).expect("retained canonical subtree"),
                memory,
            )),
            Path::Dense | Path::Sparse | Path::Orphan => {
                let set = match path {
                    Path::Dense => &self.dense,
                    Path::Sparse => &self.sparse,
                    _ => &self.orphan,
                };
                drain(
                    &mut self
                        .engine
                        .canonicalize_subset(&self.doc, set.iter().copied(), memory),
                );
            }
            Path::Events => {
                let mut operation = self.engine.canonicalize_events(memory);
                for event in self.events.iter() {
                    drain(&mut operation.push(&event).unwrap());
                }
                operation.finish().unwrap();
            }
            Path::Bytes => {
                let mut operation = self.engine.canonicalize_bytes(memory);
                drain(&mut operation.push(self.xml.as_bytes()).unwrap());
                drain(&mut operation.finish().unwrap());
            }
        }
    }

    fn check(&self, path: Path) {
        let mut released = Vec::new();
        self.run(path, |mut chunk| {
            chunk.consume_all_slices(|slice| released.extend_from_slice(slice));
        });
        assert_eq!(released, self.expected(path), "{path:?} byte oracle");
        let mut retained = Vec::new();
        self.run(path, |chunk| retained.push(chunk));
        let mut actual = Vec::new();
        for mut chunk in retained {
            chunk.consume_all_slices(|slice| actual.extend_from_slice(slice));
        }
        assert_eq!(actual, released, "{path:?} retained views");
    }
}

macro_rules! measurement {
    ($visibility:vis $function:ident, $(#[$attribute:meta])*) => {
        $(#[$attribute])*
        // Gungraun cases pass an owned box and get it back, so its destruction stays outside the
        // measurement. Criterion and the memory probe pass a borrowed fixture.
        $visibility fn $function<Owner: core::borrow::Borrow<Fixture>>(
            fixture: Owner,
            path: Path,
            retain: bool,
        ) -> ((usize, Vec<BytesView>), Owner) {
    let mut retained = Vec::new();
    let mut size = 0;
    fixture.borrow().run(path, |chunk| {
        size += black_box(chunk.len());
        if retain {
            retained.push(chunk);
        }
    });
    (black_box((size, retained)), fixture)
}
    };
}

pub(super) use measurement;
measurement!(pub(super) measure, #[inline(never)]);

fn shapes() -> Vec<(String, Shape)> {
    let base = Shape::default();
    let mut shapes = Vec::new();
    for depth in [16, 32, 64] {
        shapes.push((format!("depth{depth}"), Shape { depth, ..base }));
    }
    for bindings in [0, 4, 32, 128] {
        shapes.push((format!("bindings{bindings}"), Shape { bindings, ..base }));
    }
    for shadow in [false, true] {
        shapes.push((format!("shadow{shadow}"), Shape { shadow, ..base }));
    }
    for inclusive in [0, 1, 16] {
        shapes.push((
            format!("inclusive{inclusive}"),
            Shape {
                bindings: 32,
                inclusive,
                ..base
            },
        ));
    }
    for attributes in [0, 4, 64, 256] {
        shapes.push((
            format!("attributes{attributes}"),
            Shape {
                attributes,
                bindings: 0,
                ..base
            },
        ));
    }
    for text in [0, 1, 16384] {
        shapes.push((
            format!("text{text}"),
            Shape {
                text,
                bindings: 0,
                attributes: 0,
                ..base
            },
        ));
    }
    shapes.push((
        "small_tokens64".into(),
        Shape {
            depth: 64,
            bindings: 0,
            attributes: 0,
            text: 0,
            ..base
        },
    ));
    shapes
}

fn checked_bytes(chunks: impl Iterator<Item = Result<BytesView, CanonicalizerError>>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for mut chunk in chunks.map(Result::unwrap) {
        assert!(chunk.len() <= 4096);
        chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
    }
    bytes
}

fn check_context_regressions() {
    let memory = bytesbuf::mem::GlobalPool::new();
    let engine = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build();
    for (base, expected) in [("c", "a/c"), ("b?x/../c", "a/b?x/../c")] {
        let doc = Document::parse(StringEventReader::from_str(
            &(format!(r#"<r xml:base="a/"><c xml:base="{base}"/></r>"#)),
        ))
        .unwrap();
        let root = doc.document_element().unwrap();
        let child = root
            .as_node()
            .child_elements()
            .map(ElementRef::as_node)
            .next()
            .unwrap();
        let selected = BTreeSet::from([child.handle()]);
        let expected = format!(r#"<c xml:base="{expected}"></c>"#);
        assert_eq!(
            checked_bytes(engine.canonicalize_subtree(child, &memory)),
            expected.as_bytes()
        );
        assert_eq!(
            checked_bytes(engine.canonicalize_subset(&doc, selected.iter().copied(), &memory)),
            expected.as_bytes()
        );
    }
    let mut doc =
        Document::parse(StringEventReader::from_str("<r><a><x/></a><b><y/></b></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let children: Vec<_> = NavigatorExt::node(&doc, root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .collect();
    let x = NavigatorExt::node(&doc, children[0])
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    doc.edit(children[0])
        .unwrap()
        .insert_before(children[1])
        .unwrap();
    doc.edit(children[1]).unwrap().append_child(x).unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let selected: BTreeSet<_> = doc
        .root()
        .as_node()
        .descendants()
        .map(NodeRef::handle)
        .collect();
    let xml = NavigatorExt::node(&doc, root)
        .unwrap()
        .as_element()
        .unwrap()
        .namespaces_in_scope()
        .into_iter()
        .find(|&node| node.as_node().namespace_node_name() == Some("xml"))
        .unwrap()
        .as_node()
        .handle();
    let mut full_walk = selected.clone();
    full_walk.insert(xml);
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        let engine = CanonicalizationEngine::builder().mode(mode).build();
        let expected = b"<r><b><y></y><x></x></b><a></a></r>";
        assert_eq!(checked_bytes(engine.canonicalize(&doc, &memory)), expected);
        for set in [&selected, &full_walk] {
            assert_eq!(
                checked_bytes(engine.canonicalize_subset(&doc, set.iter().copied(), &memory)),
                expected
            );
        }
    }
}

pub(super) fn memory_samples(filter: &str, mut run: impl FnMut(&str, &Fixture, Path, bool)) {
    check_context_regressions();
    for (name, shape) in shapes() {
        for exclusive in [false, true] {
            for materialized in [false, true] {
                let fixture = Fixture::new(shape, exclusive, materialized);
                for path in [
                    Path::Whole,
                    Path::Subtree,
                    Path::Dense,
                    Path::Sparse,
                    Path::Orphan,
                    Path::Events,
                    Path::Bytes,
                ] {
                    if materialized && matches!(path, Path::Events | Path::Bytes) {
                        continue;
                    }
                    for retain in [false, true] {
                        let label = format!(
                            "{name}/exclusive{exclusive}/axis{materialized}/{path:?}/retain{retain}"
                        );
                        if label.contains(filter) {
                            fixture.check(path);
                            run(&label, &fixture, path, retain);
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn fixture(name: &str, exclusive: bool, materialized: bool, path: Path) -> Fixture {
    static CHECKED: OnceLock<()> = OnceLock::new();
    CHECKED.get_or_init(check_context_regressions);
    let shape = shapes()
        .into_iter()
        .find(|(candidate, _)| candidate == name)
        .expect("known namespace shape")
        .1;
    let fixture = Fixture::new(shape, exclusive, materialized);
    fixture.check(path);
    fixture
}
