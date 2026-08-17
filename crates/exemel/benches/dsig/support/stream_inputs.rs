use super::stream_caller::{Caller, Trace};
use bytesbuf::mem::GlobalPool;
use exemel::bench_reader::Corpus;
use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
use exemel::dom::Document;
use exemel::dom::ElementRef;
use exemel::dsig::{
    self, CanonicalizationMethod, DigestMethod, SignReference, Signature, SignatureForStreaming,
    SignatureMethod, SigningOptions, StreamVerification,
};
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::stream::adapters::StringEventReader;
use std::collections::BTreeMap;
use std::fmt::Write as _;

pub(crate) enum Outcome {
    Signed(Signature, Trace),
    Verified(StreamVerification, Trace),
}

pub(crate) struct StreamInputs {
    xml: String,
    events: Corpus<'static>,
    options: SigningOptions,
    metadata: SignatureForStreaming,
    signature: String,
    canonical: Vec<Vec<u8>>,
    spans: Vec<(u64, u64)>,
    start_order: Vec<usize>,
    verify: bool,
    bytes: bool,
}

impl StreamInputs {
    #[expect(
        clippy::too_many_lines,
        reason = "prepare independent canonical bytes, signatures, and event spans outside collection"
    )]
    pub(crate) fn new(records: usize, detail: &str) -> Self {
        let parts: Vec<_> = detail.split('-').collect();
        assert_eq!(parts.len(), 7);
        assert!(matches!(parts[0], "events" | "bytes"));
        assert!(matches!(parts[1], "sign" | "verify"));
        let split = parts[2]
            .find(|character: char| character.is_ascii_digit())
            .unwrap();
        let (kind, count) = parts[2].split_at(split);
        let references: usize = count.parse().unwrap();
        let depth: usize = parts[3].strip_prefix('d').unwrap().parse().unwrap();
        let namespaces: usize = parts[4].strip_prefix('n').unwrap().parse().unwrap();
        let attributes: usize = parts[5].strip_prefix('a').unwrap().parse().unwrap();
        let text_bytes: usize = parts[6].strip_prefix('t').unwrap().parse().unwrap();
        assert!(references > 0 && references <= 64 && records >= references);
        let mut xml = String::from("<root Id='root' xml:lang='en'");
        for index in 0..namespaces {
            write!(xml, " xmlns:p{index:03}='urn:study:{index}'").unwrap();
        }
        xml.push('>');
        xml.push_str(&"<level>".repeat(depth.saturating_sub(1)));
        if kind == "nested" {
            for index in 0..references {
                write!(xml, "<target Id='n{index}'>").unwrap();
            }
        }
        let mut text = "a&<\r\u{e9}!".repeat(text_bytes.div_ceil(7));
        while text.len() > text_bytes {
            text.pop();
        }
        let text = text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('\r', "&#xD;");
        for record in 0..records {
            write!(xml, "<item Id='i{record}'").unwrap();
            for attribute in (0..attributes).rev() {
                write!(xml, " a{attribute:03}='v&amp;&quot;&#xD;'").unwrap();
            }
            write!(xml, ">{text}</item>").unwrap();
        }
        if kind == "nested" {
            xml.push_str(&"</target>".repeat(references));
        }
        xml.push_str(&"</level>".repeat(depth.saturating_sub(1)));
        xml.push_str("</root>");
        let uris: Vec<_> = (0..references)
            .map(|index| match kind {
                "whole" => String::new(),
                "target" => "#root".into(),
                "disjoint" => format!("#i{index}"),
                "nested" => format!("#n{index}"),
                _ => panic!("unknown signature selection"),
            })
            .collect();
        let options = SigningOptions::new(
            CanonicalizationMethod::Exclusive,
            SignatureMethod::RsaSha256,
        )
        .with_detached_signature()
        .with_references(uris.iter().map(|uri| {
            SignReference::new(uri, DigestMethod::Sha256)
                .with_canonicalization_method(CanonicalizationMethod::Exclusive)
        }));
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let memory = GlobalPool::new();
        let engine = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build();
        let canonical = uris
            .iter()
            .map(|uri| {
                let mut bytes = Vec::new();
                if uri.is_empty() {
                    for chunk in engine.canonicalize(&document, &memory) {
                        chunk
                            .unwrap()
                            .consume_all_slices(|part| bytes.extend_from_slice(part));
                    }
                } else {
                    let node = document
                        .root()
                        .as_node()
                        .descendants()
                        .find(|node| {
                            node.as_element()
                                .into_iter()
                                .flat_map(ElementRef::attributes)
                                .any(|attribute| {
                                    attribute.local_name() == "Id" && attribute.value() == uri[1..]
                                })
                        })
                        .unwrap();
                    for chunk in engine.canonicalize_subtree(node, &memory) {
                        chunk
                            .unwrap()
                            .consume_all_slices(|part| bytes.extend_from_slice(part));
                    }
                }
                bytes
            })
            .collect::<Vec<_>>();
        let mut caller = Caller::new(None, references);
        let signature = caller
            .drive(dsig::sign(&document, options.clone()).unwrap())
            .to_xml();
        let metadata = SignatureForStreaming::compile(
            Document::parse(StringEventReader::from_str(&signature)).unwrap(),
        )
        .unwrap();
        let events = Corpus::parse_owned(&xml).unwrap();
        let mut selections = BTreeMap::new();
        let mut stack = Vec::new();
        let mut position = 0u64;
        let mut record = |event: &XmlEvent<'_, '_>| {
            position += 1;
            match event.kind() {
                EventKind::StartElement { attributes, .. } => {
                    let id = attributes
                        .iter()
                        .find(|attribute| attribute.name.local == "Id")
                        .map(|attribute| attribute.value.to_owned());
                    if let Some(id) = &id {
                        selections.insert(id.clone(), (position, 0));
                    }
                    stack.push(id);
                }
                EventKind::EndElement { .. } => {
                    if let Some(id) = stack.pop().unwrap() {
                        selections.get_mut(&id).unwrap().1 = position;
                    }
                }
                _ => {}
            }
        };
        for event in events.iter() {
            record(&event);
        }
        let spans: Vec<_> = uris
            .iter()
            .map(|uri| {
                if uri.is_empty() {
                    (1, position)
                } else {
                    selections[&uri[1..]]
                }
            })
            .collect();
        let mut start_order: Vec<_> = (0..references).collect();
        start_order.sort_by_key(|&index| (spans[index].0, index));
        Self {
            xml,
            events,
            options,
            metadata,
            signature,
            canonical,
            spans,
            start_order,
            verify: parts[1] == "verify",
            bytes: parts[0] == "bytes",
        }
    }

    pub(crate) fn preflight(&self) {
        self.check(self.execute(Some(&self.canonical), None));
    }

    pub(crate) fn run(&self) -> Outcome {
        self.execute(None, None)
    }

    pub(crate) fn signing_options(&self) -> SigningOptions {
        self.options.clone()
    }

    pub(crate) fn run_with_options(&self, options: SigningOptions) -> Outcome {
        self.execute(None, Some(options))
    }

    fn execute(&self, expected: Option<&[Vec<u8>]>, options: Option<SigningOptions>) -> Outcome {
        let memory = GlobalPool::new();
        let mut caller = Caller::new(expected, self.canonical.len());
        if self.verify {
            let verdict = if self.bytes {
                let mut verifier = caller.drive(self.metadata.verify_bytes(&memory).unwrap());
                caller.drive(verifier.push(self.xml.as_bytes()).unwrap());
                caller.drive(verifier.finish().unwrap())
            } else {
                let mut verifier = caller.drive(self.metadata.verify_events(&memory).unwrap());
                for event in self.events.iter() {
                    caller.drive(verifier.push(&event).unwrap());
                }
                caller.drive(verifier.finish().unwrap())
            };
            Outcome::Verified(verdict, caller.trace)
        } else {
            let options = options.unwrap_or_else(|| self.options.clone());
            let signature = if self.bytes {
                let mut signer = dsig::sign_bytes(options, &memory).unwrap();
                caller.drive(signer.push(self.xml.as_bytes()).unwrap());
                caller.drive(signer.finish().unwrap())
            } else {
                let mut signer = dsig::sign_events(options, &memory).unwrap();
                for event in self.events.iter() {
                    caller.drive(signer.push(&event).unwrap());
                }
                caller.drive(signer.finish().unwrap())
            };
            Outcome::Signed(signature, caller.trace)
        }
    }

    pub(crate) fn check(&self, outcome: Outcome) {
        let trace = match outcome {
            Outcome::Signed(signature, trace) => {
                assert_eq!(signature.to_xml(), self.signature);
                trace
            }
            Outcome::Verified(verdict, trace) => {
                assert!(verdict.is_valid());
                let actual: Vec<_> = verdict
                    .references()
                    .iter()
                    .map(|reference| {
                        (
                            reference.uri(),
                            reference.start_event(),
                            reference.end_event(),
                        )
                    })
                    .collect();
                let expected: Vec<_> = self
                    .options
                    .references()
                    .iter()
                    .zip(&self.spans)
                    .map(|(reference, &(start, end))| (reference.uri(), start, end))
                    .collect();
                if self.bytes {
                    assert_eq!(actual.len(), expected.len());
                    for (actual, expected) in actual.iter().zip(&expected) {
                        assert_eq!(actual.0, expected.0);
                        assert!(actual.1 > 0 && actual.2 >= actual.1);
                    }
                    for (left, expected_left) in actual.iter().zip(&expected) {
                        for (right, expected_right) in actual.iter().zip(&expected) {
                            assert_eq!(
                                left.1.cmp(&right.1),
                                expected_left.1.cmp(&expected_right.1)
                            );
                            assert_eq!(
                                left.2.cmp(&right.2),
                                expected_left.2.cmp(&expected_right.2)
                            );
                            assert_eq!(left.2 < right.1, expected_left.2 < expected_right.1);
                        }
                    }
                } else {
                    assert_eq!(actual, expected);
                }
                trace
            }
        };
        assert_eq!(trace.starts, self.start_order);
        assert_eq!(trace.finishes, self.canonical.len());
        for (index, bytes) in self.canonical.iter().enumerate() {
            assert_eq!(trace.bytes[index], bytes.len());
        }
        assert!(trace.updates > 0);
    }
}
