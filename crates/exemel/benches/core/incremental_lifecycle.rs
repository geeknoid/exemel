//! Small cancellation/retention controls and a separate rendering-only ladder.

use super::{Sample, alloc, measure};
use crate::fixture::indexed;
use bytesbuf::mem::GlobalPool;
use exemel::schematron::{
    Schematron, SchematronForStreaming, SvrlSerializer, ValidationItem, ValidationMessage,
};
use exemel::xsd::SchemaForStreaming;
use exemel::xslt::{Stylesheet, StylesheetForStreaming, TransformationItem};
use std::fmt::Write as _;
use std::time::Instant;

#[path = "../support/svrl_fixture.rs"]
mod svrl_fixture;
use exemel::Error;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use svrl_fixture::{FOOTER, HEADER, finding_fixture, rendered_fragment};

fn cancelled(error: Error) {
    assert!(
        error
            .context()
            .is_some_and(|context| context.contains("cancel"))
    );
    drop(error);
}

fn next<T>(
    sample: &mut Sample<'_>,
    items: &mut impl Iterator<Item = exemel::Result<T>>,
) -> Option<T> {
    let start = Instant::now();
    let item = items.next();
    sample.next_ns.push(start.elapsed().as_nanos());
    sample.sample_paused();
    item.map(|item| {
        sample
            .first_ns
            .get_or_insert_with(|| sample.start.elapsed().as_nanos());
        item.unwrap()
    })
}

fn rendering_oracle(xml: &str, records: usize) {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut findings = 0;
    let mut texts = 0;
    loop {
        match reader.read_event().unwrap() {
            quick_xml::events::Event::Start(element)
                if element.local_name().as_ref() == "failed-assert" =>
            {
                let id = element
                    .attributes()
                    .map(Result::unwrap)
                    .find(|attr| attr.key.as_ref() == "id")
                    .unwrap();
                assert_eq!(
                    id.value.as_ref(),
                    if findings % 2 == 0 { "first" } else { "second" }
                );
                findings += 1;
            }
            quick_xml::events::Event::Text(text) => {
                assert_eq!(
                    text.as_ref(),
                    if texts % 2 == 0 { "first" } else { "second" }
                );
                texts += 1;
            }
            quick_xml::events::Event::Eof => break,
            _ => {}
        }
    }
    assert_eq!((findings, texts), (records, records));
}

pub(super) fn rendering(records: usize) {
    let messages = finding_fixture();
    let fragments = [rendered_fragment("first"), rendered_fragment("second")];
    let mut expected = String::from(HEADER);
    for index in 0..records {
        expected.push_str(&fragments[index % 2]);
    }
    expected.push_str(FOOTER);
    rendering_oracle(&expected, records);
    for name in [
        "svrl/rendering-only-repeated-two-findings",
        "svrl/rendering-only-repeated-two-findings/same-process-repeat",
    ] {
        measure(name, 4, expected.as_bytes(), records, false, |sample| {
            let memory = GlobalPool::new();
            let mut serializer = SvrlSerializer::new(&memory);
            for index in 0..records {
                let start = Instant::now();
                let chunks = serializer.push(&messages[index % 2]).unwrap();
                sample.push_ns.push(start.elapsed().as_nanos());
                sample.chunks(chunks);
                sample.messages += 1;
            }
            sample.chunks(serializer.finish().unwrap());
            assert_eq!(sample.messages, records);
        });
    }
}

fn xsd_cancel(records: usize, xml: &str) {
    let schema = SchemaForStreaming::compile(Document::parse(StringEventReader::from_str("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType><xs:sequence><xs:element name='item' maxOccurs='unbounded'><xs:complexType><xs:attribute name='id' type='xs:int'/></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:key name='k'><xs:selector xpath='item'/><xs:field xpath='@id'/></xs:key></xs:element></xs:schema>")).unwrap()).unwrap().into_result().unwrap();
    measure(
        "xsd/paused-cancelled",
        xml.len(),
        &[],
        records,
        false,
        |sample| {
            let mut session = schema.byte_validator();
            let start = Instant::now();
            session.push(&xml.as_bytes()[..xml.len() - 4]).unwrap();
            sample.push_ns.push(start.elapsed().as_nanos());
            sample.sample_paused();
            drop(session);
            sample.live_after_cancel = alloc::snapshot().live;
            assert_eq!(sample.live_after_cancel, 0);
        },
    );
}

fn schematron_lifecycle(records: usize, xml: &str) {
    let schema = SchematronForStreaming::compile(Document::parse(StringEventReader::from_str("<schema><pattern><rule context='item'><assert test='false()'>finding</assert></rule></pattern></schema>")).unwrap()).unwrap().into_result().unwrap();
    let expected_locations: Vec<_> = (1..=records).map(|index| {
        format!("/*[local-name()='r'][namespace-uri()=''][1]/*[local-name()='item'][namespace-uri()=''][{index}]")
    }).collect();
    let mut retained = Vec::with_capacity(records);
    measure(
        "schematron/messages-retained",
        xml.len(),
        &[],
        records,
        false,
        |sample| {
            let mut session = schema.byte_validator();
            let start = Instant::now();
            let messages = session.push(xml.as_bytes()).unwrap();
            sample.push_ns.push(start.elapsed().as_nanos());
            sample.drain(messages, |sample, message| {
                assert_eq!(message.text(), "finding");
                assert_eq!(message.location(), expected_locations[sample.messages]);
                sample.retained_message_text_bytes += message.text().len();
                sample.messages += 1;
                retained.push(message);
            });
            sample.drain(session.finish().unwrap(), |_, _| {
                panic!("unexpected final finding")
            });
            assert_eq!(sample.messages, records);
            sample.excluded_caller_message_slots_bytes =
                retained.capacity() * size_of::<ValidationMessage>();
            sample.live_retained_messages = alloc::snapshot().live;
            for (message, expected) in retained.iter().zip(&expected_locations) {
                assert_eq!(message.text(), "finding");
                assert_eq!(message.location(), expected);
            }
            retained.clear();
            sample.live_after_message_release = alloc::snapshot().live;
            assert_eq!(sample.live_after_message_release, 0);
        },
    );
    measure(
        "schematron/paused-cancelled",
        xml.len(),
        &[],
        records,
        false,
        |sample| {
            let mut session = schema.byte_validator();
            let start = Instant::now();
            let mut messages = session.push(xml.as_bytes()).unwrap();
            sample.push_ns.push(start.elapsed().as_nanos());
            let message = next(sample, &mut messages).unwrap();
            assert_eq!(message.text(), "finding");
            assert_eq!(message.location(), expected_locations[0]);
            sample.messages = 1;
            drop(message);
            drop(messages);
            cancelled(
                session
                    .finish()
                    .expect_err("dropping a finding iterator must cancel validation"),
            );
            sample.live_after_cancel = alloc::snapshot().live;
            assert_eq!(sample.live_after_cancel, 0);
        },
    );
}

fn prefix_before_message(schema: &StylesheetForStreaming, xml: &str, expected: &[u8]) -> Vec<u8> {
    let memory = GlobalPool::new();
    let mut session = schema.transform_bytes(&memory).unwrap();
    let mut output = Vec::new();
    for item in session.push(xml.as_bytes()).unwrap() {
        match item.unwrap() {
            TransformationItem::Output(mut bytes) => {
                bytes.consume_all_slices(|bytes| output.extend_from_slice(bytes));
            }
            TransformationItem::Message(message) => {
                assert_eq!(message, "0");
                break;
            }
            TransformationItem::Document(_) => panic!("unexpected request"),
        }
    }
    assert_eq!(output, expected[..output.len()]);
    output
}

fn xslt_lifecycle(records: usize, xml: &str) {
    let schema = StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str("<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:output method='xml' omit-xml-declaration='yes'/><xsl:template match='/'><out><xsl:apply-templates select='r/item'/></out></xsl:template><xsl:template match='item'><xsl:message><xsl:value-of select='@id'/></xsl:message><entry><xsl:value-of select='@id'/></entry></xsl:template></xsl:stylesheet>")).unwrap()).unwrap().into_result().unwrap();
    let expected = format!(
        "<out>{}</out>",
        indexed(records, |out, i| write!(out, "<entry>{i}</entry>"))
    );
    let prefix = prefix_before_message(&schema, xml, expected.as_bytes());
    let mut retained = Vec::with_capacity(records);
    measure(
        "xslt/messages-retained",
        xml.len(),
        expected.as_bytes(),
        records,
        false,
        |sample| {
            sample.excluded_caller_message_slots_bytes = retained.capacity() * size_of::<String>();
            let memory = GlobalPool::new();
            let mut session = schema.transform_bytes(&memory).unwrap();
            let start = Instant::now();
            let items = session.push(xml.as_bytes()).unwrap();
            sample.push_ns.push(start.elapsed().as_nanos());
            sample.drain(items, |sample, item| match item {
                TransformationItem::Output(bytes) => sample.chunk(bytes),
                TransformationItem::Message(message) => {
                    assert_eq!(message, sample.expected_messages[sample.messages]);
                    sample.retained_message_text_bytes += message.len();
                    sample.messages += 1;
                    retained.push(message);
                }
                TransformationItem::Document(_) => panic!("unexpected request"),
            });
            sample.transform(session.finish().unwrap());
            assert_eq!(sample.messages, records);
            drop(memory);
            sample.live_retained_messages = alloc::snapshot().live;
            assert_eq!(retained, sample.expected_messages);
            retained.clear();
            sample.live_after_message_release = alloc::snapshot().live;
            assert_eq!(sample.live_after_message_release, 0);
        },
    );
    measure(
        "xslt/paused-cancelled",
        xml.len(),
        &prefix,
        records,
        false,
        |sample| {
            let memory = GlobalPool::new();
            let mut session = schema.transform_bytes(&memory).unwrap();
            let start = Instant::now();
            let mut items = session.push(xml.as_bytes()).unwrap();
            sample.push_ns.push(start.elapsed().as_nanos());
            loop {
                match next(sample, &mut items).unwrap() {
                    TransformationItem::Output(bytes) => sample.chunk(bytes),
                    TransformationItem::Message(message) => {
                        assert_eq!(message, "0");
                        sample.messages = 1;
                        break;
                    }
                    TransformationItem::Document(_) => panic!("unexpected request"),
                }
            }
            drop(items);
            cancelled(
                session
                    .finish()
                    .expect_err("dropping an item iterator must cancel transformation"),
            );
            sample.live_after_cancel = alloc::snapshot().live;
        },
    );
}

fn svrl_cancel() {
    let messages = finding_fixture();
    let expected = format!("{HEADER}{}", rendered_fragment("first"));
    measure(
        "svrl/paused-cancelled",
        4,
        expected.as_bytes(),
        1,
        false,
        |sample| {
            let memory = GlobalPool::new();
            let mut serializer = SvrlSerializer::new(&memory);
            let start = Instant::now();
            let mut chunks = serializer.push(&messages[0]).unwrap();
            sample.push_ns.push(start.elapsed().as_nanos());
            let chunk = next(sample, &mut chunks).unwrap();
            sample.chunk(chunk);
            drop(chunks);
            cancelled(
                serializer
                    .finish()
                    .expect_err("dropping a chunk iterator must cancel serialization"),
            );
            sample.live_after_cancel = alloc::snapshot().live;
        },
    );
}

fn requests(cancel: bool) {
    let input = "<r><ref>a.xml</ref><ref>b.xml</ref></r>";
    let document = Document::parse(StringEventReader::from_str(input)).unwrap();
    let schema = Schematron::compile(Document::parse(StringEventReader::from_str("<schema><pattern documents='/r/ref'><rule context='a'><report test='true()'><value-of select='@v'/></report></rule></pattern></schema>")).unwrap()).unwrap().into_result().unwrap();
    measure(
        &format!("schematron/requests/cancel={cancel}"),
        input.len(),
        &[],
        2,
        false,
        |sample| {
            let mut items = schema.validate(&document);
            while let Some(item) = next(sample, &mut items) {
                match item {
                    ValidationItem::Document(request) => {
                        assert_eq!(request.location(), ["a.xml", "b.xml"][sample.requests]);
                        sample.live_while_request =
                            sample.live_while_request.max(alloc::snapshot().live);
                        sample.requests += 1;
                        if cancel {
                            drop(request);
                            break;
                        }
                        let source = ["<a v='A'/>", "<a v='B'/>"][sample.requests - 1];
                        let auxiliary =
                            Document::parse(StringEventReader::from_str(source)).unwrap();
                        let start = Instant::now();
                        request.provide(auxiliary).unwrap();
                        sample.resume_ns.push(start.elapsed().as_nanos());
                    }
                    ValidationItem::Message(message) => {
                        assert_eq!(message.text(), ["A", "B"][sample.messages]);
                        sample.messages += 1;
                    }
                }
            }
            drop(items);
            assert_eq!(
                (sample.requests, sample.messages),
                if cancel { (1, 0) } else { (2, 2) }
            );
            sample.live_after_cancel = alloc::snapshot().live;
            assert_eq!(sample.live_after_cancel, 0);
        },
    );
    let sheet = Stylesheet::compile(Document::parse(StringEventReader::from_str("<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:output method='text'/><xsl:template match='/'><xsl:value-of select=\"document('a.xml')/a/@v\"/><xsl:value-of select=\"document('b.xml')/a/@v\"/></xsl:template></xsl:stylesheet>")).unwrap()).unwrap().into_result().unwrap();
    measure(
        &format!("xslt/requests/cancel={cancel}"),
        input.len(),
        if cancel { b"" } else { b"AB" },
        2,
        false,
        |sample| {
            let memory = GlobalPool::new();
            let mut items = sheet.transform(&document, &memory);
            while let Some(item) = next(sample, &mut items) {
                match item {
                    TransformationItem::Document(request) => {
                        assert_eq!(request.location(), ["a.xml", "b.xml"][sample.requests]);
                        sample.live_while_request =
                            sample.live_while_request.max(alloc::snapshot().live);
                        sample.requests += 1;
                        if cancel {
                            drop(request);
                            break;
                        }
                        let source = ["<a v='A'/>", "<a v='B'/>"][sample.requests - 1];
                        let auxiliary =
                            Document::parse(StringEventReader::from_str(source)).unwrap();
                        let start = Instant::now();
                        request.provide(auxiliary).unwrap();
                        sample.resume_ns.push(start.elapsed().as_nanos());
                    }
                    TransformationItem::Output(bytes) => sample.chunk(bytes),
                    TransformationItem::Message(_) => panic!("unexpected message"),
                }
            }
            drop(items);
            assert_eq!(sample.requests, if cancel { 1 } else { 2 });
            sample.live_after_cancel = alloc::snapshot().live;
        },
    );
}

pub(super) fn run(records: usize) {
    let xml = format!(
        "<r>{}</r>",
        indexed(records, |xml, i| write!(xml, "<item id='{i}'/>"))
    );
    xsd_cancel(records, &xml);
    schematron_lifecycle(records, &xml);
    xslt_lifecycle(records, &xml);
    svrl_cancel();
    requests(false);
    requests(true);
}
