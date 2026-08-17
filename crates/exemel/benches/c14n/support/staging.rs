#[cfg(not(feature = "internal-bench"))]
use crate::reader::bench_corpus::Corpus;
use std::iter;

use bytesbuf::BytesView;
use bytesbuf::mem::GlobalPool;
#[cfg(feature = "internal-bench")]
use exemel::bench_reader::Corpus;
use exemel::c14n::CanonicalizerError;
use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
use exemel::dom::{Document, NodeHandle};
use exemel::stream::adapters::StringEventReader;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::num::NonZeroUsize;

pub(crate) struct Fixture {
    doc: Document,
    selected: BTreeSet<NodeHandle>,
    engine: CanonicalizationEngine,
    events: Corpus<'static>,
    path: String,
    pub(crate) expected: Vec<u8>,
    pub(crate) after_wide: usize,
    pub(crate) after_narrow: usize,
    pub(crate) retain: bool,
    limit: usize,
}

impl Fixture {
    #[expect(
        clippy::too_many_lines,
        reason = "shared canonicalization benchmark fixtures"
    )]
    pub(crate) fn new(case: &str, width: usize, records: usize) -> Self {
        let (family, path) = case.rsplit_once('-').expect("C14N staging path");
        assert!(matches!(
            path,
            "tree" | "subtree" | "dense" | "sparse" | "events"
        ));
        assert!(matches!(
            family,
            "p16-attrs"
                | "p16-ns"
                | "p16-mixed"
                | "p16-wide"
                | "p16-chunks"
                | "p16-retain"
                | "p16-inclusive10"
                | "p16-inclusive11"
        ));
        let limit = if family == "p16-chunks" { 3 } else { 4096 };
        let mode = match family {
            "p16-inclusive10" => CanonicalizationMode::InclusiveXml10,
            "p16-inclusive11" => CanonicalizationMode::InclusiveXml11,
            _ => CanonicalizationMode::Exclusive,
        };
        let prefixes: Vec<_> = (0..width).map(|i| format!("p{i}")).collect();
        let engine = CanonicalizationEngine::builder()
            .mode(mode)
            .comments(true)
            .inclusive_prefixes(&prefixes)
            .output_chunk_size(NonZeroUsize::new(limit).unwrap())
            .build();
        let mut xml = String::from("<?before x?><r>");
        let mut expected = String::from("<?before x?>\n<r>");
        let mut after_wide = 0;
        let mut after_narrow = 0;
        for record in 0..records {
            let count = if family == "p16-wide" && record > 0 {
                1
            } else {
                width
            };
            let namespaces = if family == "p16-attrs" { 0 } else { count };
            let attributes = if family == "p16-ns" { 0 } else { count };
            let name = if namespaces == 0 { "n" } else { "p0:n" };
            let mut input = format!("<{name}");
            let mut output = format!("<{name}");
            let mut bindings: Vec<_> = (0..namespaces)
                .map(|i| (format!("p{i}"), format!("urn:{record}:{i}")))
                .collect();
            for (prefix, uri) in bindings.iter().rev() {
                write!(input, " xmlns:{prefix}='{uri}'").unwrap();
            }
            bindings.sort();
            for (prefix, uri) in bindings {
                write!(output, " xmlns:{prefix}=\"{uri}\"").unwrap();
            }
            for i in (0..attributes).rev() {
                write!(input, " a{i:04}='v&amp;&quot;&#x9;&#xD;'").unwrap();
            }
            for i in 0..attributes {
                write!(output, " a{i:04}=\"v&amp;&quot;&#x9;&#xD;\"").unwrap();
            }
            write!(input, ">t&lt;&amp;&#xD;<!--c--><?pi data?></{name}>").unwrap();
            write!(output, ">t&lt;&amp;&#xD;<!--c--><?pi data?></{name}>").unwrap();
            write!(xml, "<s>{input}</s>").unwrap();
            if path != "sparse" {
                write!(expected, "<s>{output}</s>").unwrap();
            } else if record % 2 == 0 {
                expected.push_str(&output);
            }
            if record == 0 {
                after_wide = expected.len();
            } else if after_narrow == 0 && (path != "sparse" || record % 2 == 0) {
                after_narrow = expected.len();
            }
        }
        xml.push_str("</r><?after?>");
        expected.push_str("</r>\n<?after?>");
        if path == "subtree" {
            expected.drain(.."<?before x?>\n".len());
            expected.truncate(expected.len() - "\n<?after?>".len());
            after_wide = after_wide.saturating_sub("<?before x?>\n".len());
            after_narrow = after_narrow.saturating_sub("<?before x?>\n".len());
        }
        let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let mut selected = BTreeSet::new();
        if path == "sparse" {
            let root = doc.document_element().unwrap().as_node();
            selected.insert(root.handle());
            for node in doc.root().as_node().children() {
                if !node.is_element() {
                    selected.insert(node.handle());
                }
            }
            for (index, node) in root
                .descendants()
                .filter(|node| node.as_element().is_some_and(|e| e.local_name() == "n"))
                .enumerate()
            {
                if index % 2 == 0 {
                    for child in iter::once(node).chain(node.descendants()) {
                        selected.insert(child.handle());
                        if let Some(element) = child.as_element() {
                            selected.extend(element.attributes().map(|a| a.as_node().handle()));
                            selected.extend(
                                element.namespaces_in_scope().map(|n| n.as_node().handle()),
                            );
                        }
                    }
                }
            }
        } else {
            for node in doc.root().as_node().descendants() {
                selected.insert(node.handle());
                if let Some(element) = node.as_element() {
                    selected.extend(element.attributes().map(|a| a.as_node().handle()));
                    selected.extend(element.namespaces_in_scope().map(|n| n.as_node().handle()));
                }
            }
        }
        let events = Corpus::parse_owned(&xml).unwrap();
        Self {
            doc,
            selected,
            engine,
            events,
            path: path.to_owned(),
            expected: expected.into_bytes(),
            after_wide,
            after_narrow,
            retain: family == "p16-retain",
            limit,
        }
    }

    pub(crate) fn visit(&self, memory: &GlobalPool, mut receive: impl FnMut(BytesView)) {
        let mut drain =
            |operation: &mut dyn Iterator<Item = Result<BytesView, CanonicalizerError>>| {
                for chunk in operation {
                    let chunk = chunk.unwrap();
                    assert!(chunk.len() <= self.limit);
                    receive(chunk);
                }
            };
        match self.path.as_str() {
            "tree" => drain(&mut self.engine.canonicalize(&self.doc, memory)),
            "subtree" => drain(
                &mut self
                    .engine
                    .canonicalize_subtree(self.doc.document_element().unwrap().as_node(), memory),
            ),
            "dense" | "sparse" => drain(&mut self.engine.canonicalize_subset(
                &self.doc,
                self.selected.iter().copied(),
                memory,
            )),
            "events" => {
                let mut session = self.engine.canonicalize_events(memory);
                for event in self.events.iter() {
                    drain(&mut session.push(&event).unwrap());
                }
                session.finish().unwrap();
            }
            _ => unreachable!("checked staging path"),
        }
    }

    pub(crate) fn check(&self, memory: &GlobalPool) {
        debug_assert!(self.after_wide <= self.expected.len());
        debug_assert!(self.after_narrow <= self.expected.len());
        let mut actual = Vec::new();
        let mut retained = Vec::new();
        self.visit(memory, |mut chunk| {
            if self.retain {
                retained.push(chunk);
            } else {
                chunk.consume_all_slices(|bytes| actual.extend_from_slice(bytes));
            }
        });
        for mut chunk in retained {
            chunk.consume_all_slices(|bytes| actual.extend_from_slice(bytes));
        }
        assert_eq!(actual, self.expected);
    }
}
