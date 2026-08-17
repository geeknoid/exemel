//! Shared adversarial inputs, contender adapters, and equivalence oracles.

#![expect(
    dead_code,
    clippy::cast_possible_truncation,
    clippy::needless_pass_by_value,
    clippy::panic,
    clippy::unwrap_used,
    reason = "benchmark fixtures use deterministic trusted inputs"
)]

use base64::Engine as _;

use base64::engine::general_purpose::STANDARD;

use core::fmt::Write as _;

use std::collections::BTreeSet;

use std::sync::Arc;

#[cfg(feature = "xslt")]
use work::CollectTransform as _;

use exemel::bench_reader;

use exemel::dom::{ElementRef, Navigator, NodeRef};

use exemel::model::{EventKind, NodeKind};

use exemel::schematron::Schematron;

use exemel::xpath::{Value, XPath};

use exemel::xsd::Schema;

use exemel::xslt::Stylesheet;

use exemel::{
    stream::adapters::StringEventReader,
    stream::{DtdPolicy, ReaderOptions},
};

use fastxml::XmlDocument;

use fastxml::schema::Schema as FastSchema;

use fastxml::xpath::Expr as FastXPath;

use sxd_document::Package;

use sxd_xpath::XPath as SxdXPath;

use xrust::transform::Transform as XrustTransform;

use xrust::transform::context::Context as XrustContext;

use xrust::trees::smite::RNode;

use {exemel::dom::Document, exemel::dom::NodeHandle, exemel::serialization::FromXmlElement};

#[path = "contenders.rs"]
mod capabilities;

#[path = "comparison.rs"]
mod work;

use self::work::{Fnv as WorstCrypto, fnv1a};
use exemel::bench_simd;
use exemel::bench_simd::scalar;
use exemel::bench_writer;
use exemel::c14n::CanonicalizationEngine;
use exemel::compile::CompilationStep;
use exemel::dom::ElementHandle;
use exemel::dom::ReadOnlyDocument;
use exemel::dsig::CanonicalizationMethod;
use exemel::dsig::Verification;
use exemel::schematron;
use exemel::uri;
use exemel::xsd;
use exemel::xslt;
use proc_macro2::TokenStream;

const WRITER_CHILDREN: usize = 200;

const READER_ITEMS: usize = 64;

const NAMESPACE_CHILDREN: usize = 256;

const DERIVE_CHILDREN: usize = 1_024;

const XSLT_NUMBER_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" omit-xml-declaration="yes"/>
  <xsl:template match="/"><out><xsl:for-each select="//tail"><n><xsl:number/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

const XPATH_REVERSE: &str = "//tail/preceding-sibling::item";

fn hash_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn checksum_text(text: &str) -> u64 {
    hash_bytes(0xcbf2_9ce4_8422_2325, text.as_bytes())
}

// ---- exemel-core ---------------------------------------------------------------------------

pub(crate) fn core_bases(size: usize) -> Vec<String> {
    let bases: Vec<String> = (0..size)
        .map(|index| format!("segment{index:04}"))
        .collect();
    let expected = bases.join("/");
    assert_eq!(
        uri::combine_bases(&bases).as_deref(),
        Some(expected.as_str()),
        "the all-relative chain must retain every segment in order"
    );
    bases
}

pub(crate) fn core_combine_bases(bases: &[String]) -> String {
    uri::combine_bases(bases).expect("a non-empty base chain has an effective URI")
}

// ---- exemel-simd ---------------------------------------------------------------------------

pub(crate) fn simd_full_miss() -> Vec<u8> {
    let haystack = vec![b'a'; 64 * 1024];
    assert_eq!(bench_simd::find_byte(&haystack, b'/'), None);
    assert_eq!(scalar::find_byte(&haystack, b'/'), None);
    assert_eq!(bench_simd::find_byte2(&haystack, b'<', b'&'), None);
    assert_eq!(scalar::find_byte2(&haystack, b'<', b'&'), None);
    assert_eq!(bench_simd::find_byte3(&haystack, b'<', b'&', b']'), None);
    assert_eq!(scalar::find_byte3(&haystack, b'<', b'&', b']'), None);
    assert_eq!(bench_simd::first_attr_escape(&haystack), None);
    assert_eq!(scalar::first_attr_escape(&haystack), None);
    haystack
}

pub(crate) fn simd_find_byte(haystack: &[u8]) -> Option<usize> {
    bench_simd::find_byte(haystack, b'/')
}

pub(crate) fn scalar_find_byte(haystack: &[u8]) -> Option<usize> {
    scalar::find_byte(haystack, b'/')
}

pub(crate) fn simd_find_byte2(haystack: &[u8]) -> Option<usize> {
    bench_simd::find_byte2(haystack, b'<', b'&')
}

pub(crate) fn scalar_find_byte2(haystack: &[u8]) -> Option<usize> {
    scalar::find_byte2(haystack, b'<', b'&')
}

pub(crate) fn simd_find_byte3(haystack: &[u8]) -> Option<usize> {
    bench_simd::find_byte3(haystack, b'<', b'&', b']')
}

pub(crate) fn scalar_find_byte3(haystack: &[u8]) -> Option<usize> {
    scalar::find_byte3(haystack, b'<', b'&', b']')
}

pub(crate) fn simd_first_attr_escape(haystack: &[u8]) -> Option<usize> {
    bench_simd::first_attr_escape(haystack)
}

pub(crate) fn scalar_first_attr_escape(haystack: &[u8]) -> Option<usize> {
    scalar::first_attr_escape(haystack)
}

// ---- exemel-reader -------------------------------------------------------------------------

pub(crate) struct DtdCase {
    xml: String,
}

fn dtd_document(defaults: usize) -> String {
    let mut xml = String::from("<!DOCTYPE root [\n<!ELEMENT root (item)*>\n");
    xml.push_str("<!ELEMENT item (#PCDATA)>\n");
    for index in 0..defaults {
        writeln!(
            xml,
            "<!ATTLIST item d{index:04} CDATA \"default-{index:04}\">"
        )
        .unwrap();
        writeln!(xml, "<!ELEMENT filler{index:04} EMPTY>").unwrap();
    }
    xml.push_str("]><root>");
    for index in 0..READER_ITEMS {
        write!(xml, "<item>value-{index}</item>").unwrap();
    }
    xml.push_str("</root>");
    xml
}

fn dtd_event_oracle(xml: &str) -> (usize, usize) {
    let mut reader = StringEventReader::from_str_with_options(
        xml,
        &ReaderOptions::default().with_dtd(DtdPolicy::Validate),
    );
    let mut elements = 0;
    let mut attributes = 0;
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement {
            attributes: attrs, ..
        } = event.unwrap().kind()
        {
            elements += 1;
            attributes += attrs.len();
        }
    }
    (elements, attributes)
}

pub(crate) fn dtd_case(defaults: usize) -> DtdCase {
    let xml = dtd_document(defaults);
    assert!(
        work::validate_dtd_exemel(&xml),
        "Exemel must accept the valid generated DTD"
    );
    assert!(
        capabilities::validate_dtd_oxixml(&xml),
        "oxixml-dtd must accept the same valid generated DTD"
    );
    assert_eq!(
        dtd_event_oracle(&xml),
        (READER_ITEMS + 1, READER_ITEMS * defaults),
        "all default attributes must be applied to every item"
    );
    DtdCase { xml }
}

pub(crate) fn dtd_exemel(case: &DtdCase) -> bool {
    work::validate_dtd_exemel(&case.xml)
}

pub(crate) fn dtd_oxixml(case: &DtdCase) -> bool {
    capabilities::validate_dtd_oxixml(&case.xml)
}

pub(crate) struct NamespaceCase {
    xml: String,
    expected_attributes: u64,
    expected_namespace_bytes: u64,
}

pub(crate) fn namespace_case(bindings: usize) -> NamespaceCase {
    let mut xml = String::from("<root");
    for index in 0..bindings {
        write!(xml, " xmlns:p{index}=\"urn:p{index}\"").unwrap();
    }
    xml.push('>');
    for _ in 0..NAMESPACE_CHILDREN {
        xml.push_str(r#"<p0:item p0:id="v"/>"#);
    }
    xml.push_str("</root>");

    let case = NamespaceCase {
        xml,
        expected_attributes: NAMESPACE_CHILDREN as u64,
        expected_namespace_bytes: (NAMESPACE_CHILDREN * "urn:p0".len()) as u64,
    };
    for contender in [
        crate::support::scenario::Contender::Exemel,
        crate::support::scenario::Contender::QuickXml,
        crate::support::scenario::Contender::XmlRs,
    ] {
        assert_eq!(
            work::stream_attributes(contender, &case.xml),
            case.expected_attributes,
            "{contender:?} must decode every non-namespace attribute"
        );
        assert_eq!(
            match contender {
                crate::support::scenario::Contender::QuickXml => {
                    reader_namespaces_quick_xml(&case)
                }
                _ => work::stream_namespaces(contender, &case.xml),
            },
            case.expected_namespace_bytes,
            "{contender:?} must resolve every oldest-prefix element"
        );
    }
    let expected_resolved_attribute_bytes =
        (NAMESPACE_CHILDREN * ("urn:p0".len() + "v".len())) as u64;
    assert_eq!(
        reader_attributes_exemel(&case),
        expected_resolved_attribute_bytes
    );
    assert_eq!(
        reader_attributes_exemel_cooked(&case),
        expected_resolved_attribute_bytes
    );
    assert_eq!(
        reader_namespaces_exemel_cooked(&case),
        case.expected_namespace_bytes
    );
    assert_eq!(
        reader_attributes_quick_xml(&case),
        expected_resolved_attribute_bytes
    );
    assert_eq!(
        reader_attributes_xml_rs(&case),
        expected_resolved_attribute_bytes
    );
    case
}

pub(crate) fn reader_attributes_exemel(case: &NamespaceCase) -> u64 {
    bench_reader::resolved_attribute_uri_and_value_bytes(&case.xml)
}

/// Total attribute namespace URIs and values through the public `StringEventReader`.
pub(crate) fn reader_attributes_exemel_cooked(case: &NamespaceCase) -> u64 {
    let mut reader = StringEventReader::from_str(&case.xml);
    let mut bytes = 0;
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement { attributes, .. } = event.unwrap().kind() {
            for attribute in attributes {
                bytes += attribute.name.namespace.map_or(0, |uri| uri.len() as u64);
                bytes += attribute.value.len() as u64;
            }
        }
    }
    bytes
}

pub(crate) fn reader_attributes_quick_xml(case: &NamespaceCase) -> u64 {
    use quick_xml::events::Event;
    use quick_xml::name::ResolveResult;

    let mut reader = quick_xml::NsReader::from_str(&case.xml);
    reader.resolver_mut().set_max_namespace_bindings(usize::MAX);
    let mut bytes = 0;
    loop {
        match reader.read_event() {
            Ok(Event::Start(element) | Event::Empty(element)) => {
                let mut attributes = element.attributes();
                attributes.with_checks(false);
                for attribute in attributes {
                    let attribute = attribute.unwrap();
                    if attribute.key.as_ref() == "xmlns"
                        || attribute.key.as_ref().starts_with("xmlns:")
                    {
                        continue;
                    }
                    let (namespace, _) = reader.resolver_mut().resolve_attribute(attribute.key);
                    if let ResolveResult::Bound(namespace) = namespace {
                        bytes += namespace.as_ref().len() as u64;
                    }
                    bytes += attribute
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .unwrap()
                        .len() as u64;
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => panic!("quick-xml failed: {error}"),
        }
    }
    bytes
}

pub(crate) fn reader_attributes_xml_rs(case: &NamespaceCase) -> u64 {
    use xml::reader::XmlEvent;

    let mut bytes = 0;
    for event in xml::EventReader::from_str(&case.xml) {
        match event {
            Ok(XmlEvent::StartElement { attributes, .. }) => {
                for attribute in attributes {
                    bytes += attribute
                        .name
                        .namespace
                        .as_ref()
                        .map_or(0, |uri| uri.len() as u64);
                    bytes += attribute.value.len() as u64;
                }
            }
            Ok(XmlEvent::EndDocument) => break,
            Ok(_) => {}
            Err(error) => panic!("xml-rs failed: {error}"),
        }
    }
    bytes
}

pub(crate) fn reader_namespaces_exemel(case: &NamespaceCase) -> u64 {
    work::stream_namespaces(crate::support::scenario::Contender::Exemel, &case.xml)
}

pub(crate) fn reader_namespaces_exemel_cooked(case: &NamespaceCase) -> u64 {
    work::stream_namespaces_cooked(&case.xml)
}

pub(crate) fn reader_namespaces_quick_xml(case: &NamespaceCase) -> u64 {
    use quick_xml::events::Event;
    use quick_xml::name::ResolveResult;

    let mut reader = quick_xml::NsReader::from_str(&case.xml);
    // The workload intentionally exceeds quick-xml's defensive in-scope binding default. Raising the
    // documented limit preserves the exact valid input instead of weakening Exemel's workload.
    reader.resolver_mut().set_max_namespace_bindings(usize::MAX);
    let mut namespace_bytes = 0;
    loop {
        match reader.read_resolved_event() {
            Ok((ResolveResult::Bound(namespace), Event::Start(_) | Event::Empty(_))) => {
                namespace_bytes += namespace.as_ref().len() as u64;
            }
            Ok((_, Event::Eof)) => break,
            Ok(_) => {}
            Err(error) => panic!("quick-xml failed: {error}"),
        }
    }
    namespace_bytes
}

pub(crate) fn reader_namespaces_xml_rs(case: &NamespaceCase) -> u64 {
    work::stream_namespaces(crate::support::scenario::Contender::XmlRs, &case.xml)
}

// ---- exemel-writer -------------------------------------------------------------------------

pub(crate) struct WriterCase {
    prefixes: Vec<String>,
    uris: Vec<String>,
}

pub(crate) fn writer_case(bindings: usize) -> WriterCase {
    let case = WriterCase {
        prefixes: (0..bindings).map(|index| format!("p{index}")).collect(),
        uris: (0..bindings)
            .map(|index| format!("urn:binding:{index}"))
            .collect(),
    };
    let exemel = writer_exemel(&case);
    let quick_xml = writer_quick_xml(&case);
    let xml_rs = writer_xml_rs(&case);
    let expected = writer_output_oracle(&exemel);
    assert_eq!(writer_output_oracle(&quick_xml), expected);
    assert_eq!(writer_output_oracle(&xml_rs), expected);
    case
}

fn writer_output_oracle(xml: &str) -> (usize, usize, u64) {
    let document = roxmltree::Document::parse(xml).unwrap();
    let root = document.root_element();
    assert_eq!(root.tag_name().name(), "root");
    let mut elements = 1;
    let mut attributes = 0;
    let mut checksum = 0_u64;
    for (index, child) in root
        .children()
        .filter(roxmltree::Node::is_element)
        .enumerate()
    {
        assert_eq!(child.tag_name().namespace(), Some("urn:binding:0"));
        assert_eq!(child.tag_name().name(), "item");
        let id = child.attribute(("urn:binding:0", "id")).unwrap();
        assert_eq!(id, index.to_string());
        elements += 1;
        attributes += 1;
        checksum = hash_bytes(checksum, id.as_bytes());
    }
    assert_eq!(elements, WRITER_CHILDREN + 1);
    assert_eq!(attributes, WRITER_CHILDREN);
    (elements, attributes, checksum)
}

pub(crate) fn writer_exemel(case: &WriterCase) -> String {
    let namespaces: Vec<_> = case
        .prefixes
        .iter()
        .zip(&case.uris)
        .map(|(prefix, uri)| (Some(prefix.as_str()), uri.as_str()))
        .collect();
    String::from_utf8(
        bench_writer::namespaced_elements(&case.prefixes[0], &namespaces, WRITER_CHILDREN).unwrap(),
    )
    .unwrap()
}

pub(crate) fn writer_quick_xml(case: &WriterCase) -> String {
    use quick_xml::events::{BytesEnd, BytesStart, Event};

    let mut writer = quick_xml::Writer::new(Vec::new());
    let mut root = BytesStart::new("root");
    let declarations: Vec<String> = case
        .prefixes
        .iter()
        .map(|prefix| format!("xmlns:{prefix}"))
        .collect();
    for ((name, uri), _) in declarations.iter().zip(&case.uris).zip(&case.prefixes) {
        root.push_attribute((name.as_str(), uri.as_str()));
    }
    writer.write_event(Event::Start(root)).unwrap();
    let element_name = format!("{}:item", case.prefixes[0]);
    let attribute_name = format!("{}:id", case.prefixes[0]);
    for index in 0..WRITER_CHILDREN {
        let value = index.to_string();
        let mut item = BytesStart::new(element_name.as_str());
        item.push_attribute((attribute_name.as_str(), value.as_str()));
        writer.write_event(Event::Start(item)).unwrap();
        writer
            .write_event(Event::End(BytesEnd::new(element_name.as_str())))
            .unwrap();
    }
    writer
        .write_event(Event::End(BytesEnd::new("root")))
        .unwrap();
    String::from_utf8(writer.into_inner()).unwrap()
}

pub(crate) fn writer_xml_rs(case: &WriterCase) -> String {
    use xml::name::Name;
    use xml::writer::{EmitterConfig, XmlEvent as WriterEvent};

    let mut writer = EmitterConfig::new()
        .write_document_declaration(false)
        .create_writer(Vec::new());
    let mut root = WriterEvent::start_element("root");
    for (prefix, uri) in case.prefixes.iter().zip(&case.uris) {
        root = root.ns(prefix, uri);
    }
    writer.write(root).unwrap();
    let element = Name::qualified("item", &case.uris[0], Some(&case.prefixes[0]));
    let attribute = Name::qualified("id", &case.uris[0], Some(&case.prefixes[0]));
    for index in 0..WRITER_CHILDREN {
        let value = index.to_string();
        writer
            .write(WriterEvent::start_element(element).attr(attribute, &value))
            .unwrap();
        writer.write(WriterEvent::end_element()).unwrap();
    }
    writer.write(WriterEvent::end_element()).unwrap();
    String::from_utf8(writer.into_inner()).unwrap()
}

// ---- exemel-dom ----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub(crate) enum DomShape {
    WideOwned,
    DeepOwned,
}

impl DomShape {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::WideOwned => "wide-owned",
            Self::DeepOwned => "deep-owned",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DomOracle {
    nodes: usize,
    attributes: usize,
    checksum: u64,
}

fn dom_xml(shape: DomShape, size: usize) -> String {
    let mut xml = String::from("<root>");
    match shape {
        DomShape::WideOwned => {
            for index in 0..size {
                write!(
                    xml,
                    r#"<node{index} key="key-{index}" value="value-{index}">text-{index}</node{index}>"#
                )
                .unwrap();
            }
        }
        DomShape::DeepOwned => {
            for index in 0..size {
                write!(xml, r#"<node{index} key="key-{index}">"#).unwrap();
            }
            xml.push_str("deep-leaf");
            for index in (0..size).rev() {
                write!(xml, "</node{index}>").unwrap();
            }
        }
    }
    xml.push_str("</root>");
    xml
}

fn kind_tag(kind: NodeKind) -> u8 {
    match kind {
        NodeKind::Document => 0,
        NodeKind::Element => 1,
        NodeKind::Attribute => 2,
        NodeKind::Text => 3,
        NodeKind::CData => 4,
        NodeKind::Comment => 5,
        NodeKind::ProcessingInstruction => 6,
        NodeKind::DocumentType => 7,
        NodeKind::Namespace => 8,
    }
}

fn update_nav_node<N: Navigator>(node: NodeRef<'_, N>, oracle: &mut DomOracle) {
    let kind = node.kind();
    oracle.nodes += 1;
    oracle.checksum = hash_bytes(oracle.checksum, &[kind_tag(kind)]);
    if let Some(name) = node.expanded_name() {
        if let Some(namespace) = name.namespace {
            oracle.checksum = hash_bytes(oracle.checksum, namespace.as_bytes());
        }
        oracle.checksum = hash_bytes(oracle.checksum, name.local.as_bytes());
    }
    if matches!(
        kind,
        NodeKind::Text | NodeKind::CData | NodeKind::Comment | NodeKind::ProcessingInstruction
    ) {
        oracle.checksum = hash_bytes(oracle.checksum, node.string_value().as_bytes());
    }
    for attribute in node
        .as_element()
        .into_iter()
        .flat_map(ElementRef::attributes)
    {
        let current = attribute.as_node();
        oracle.attributes += 1;
        if let Some(name) = current.expanded_name() {
            if let Some(namespace) = name.namespace {
                oracle.checksum = hash_bytes(oracle.checksum, namespace.as_bytes());
            }
            oracle.checksum = hash_bytes(oracle.checksum, name.local.as_bytes());
        }
        oracle.checksum = hash_bytes(oracle.checksum, current.string_value().as_bytes());
    }
    for child in node.children() {
        update_nav_node(child, oracle);
    }
}

fn nav_oracle<N: Navigator>(root: NodeRef<'_, N>) -> DomOracle {
    let mut oracle = DomOracle {
        nodes: 0,
        attributes: 0,
        checksum: 0xcbf2_9ce4_8422_2325,
    };
    update_nav_node(root, &mut oracle);
    oracle
}

fn roxmltree_oracle(document: &roxmltree::Document<'_>) -> DomOracle {
    let mut oracle = DomOracle {
        nodes: 0,
        attributes: 0,
        checksum: 0xcbf2_9ce4_8422_2325,
    };
    for node in document.descendants() {
        oracle.nodes += 1;
        let tag = match node.node_type() {
            roxmltree::NodeType::Root => kind_tag(NodeKind::Document),
            roxmltree::NodeType::Element => kind_tag(NodeKind::Element),
            roxmltree::NodeType::PI => kind_tag(NodeKind::ProcessingInstruction),
            roxmltree::NodeType::Comment => kind_tag(NodeKind::Comment),
            roxmltree::NodeType::Text => kind_tag(NodeKind::Text),
        };
        oracle.checksum = hash_bytes(oracle.checksum, &[tag]);
        if node.is_element() {
            let name = node.tag_name();
            if let Some(namespace) = name.namespace() {
                oracle.checksum = hash_bytes(oracle.checksum, namespace.as_bytes());
            }
            oracle.checksum = hash_bytes(oracle.checksum, name.name().as_bytes());
            for attribute in node.attributes() {
                oracle.attributes += 1;
                if let Some(namespace) = attribute.namespace() {
                    oracle.checksum = hash_bytes(oracle.checksum, namespace.as_bytes());
                }
                oracle.checksum = hash_bytes(oracle.checksum, attribute.name().as_bytes());
                oracle.checksum = hash_bytes(oracle.checksum, attribute.value().as_bytes());
            }
        } else if let Some(text) = node.text() {
            oracle.checksum = hash_bytes(oracle.checksum, text.as_bytes());
        }
    }
    oracle
}

pub(crate) struct DomCase {
    xml: String,
}

pub(crate) fn dom_case(shape: DomShape, size: usize) -> DomCase {
    let xml = dom_xml(shape, size);
    let mutable = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
    let roxmltree = roxmltree::Document::parse(&xml).unwrap();
    let expected = nav_oracle(mutable.root().as_node());
    assert_eq!(nav_oracle(read_only.root().as_node()), expected);
    assert_eq!(roxmltree_oracle(&roxmltree), expected);
    let expected_nodes = match shape {
        DomShape::WideOwned => 2 + size * 2,
        DomShape::DeepOwned => 3 + size,
    };
    let expected_attributes = match shape {
        DomShape::WideOwned => size * 2,
        DomShape::DeepOwned => size,
    };
    assert_eq!(expected.nodes, expected_nodes);
    assert_eq!(expected.attributes, expected_attributes);
    DomCase { xml }
}

pub(crate) fn dom_mutable(case: &DomCase) -> u64 {
    let document = Document::parse(StringEventReader::from_str(&case.xml)).unwrap();
    let oracle = nav_oracle(document.root().as_node());
    oracle.checksum ^ ((oracle.nodes as u64) << 32) ^ oracle.attributes as u64
}

pub(crate) fn dom_read_only(case: &DomCase) -> u64 {
    let document = ReadOnlyDocument::parse(StringEventReader::from_str(&case.xml)).unwrap();
    let oracle = nav_oracle(document.root().as_node());
    oracle.checksum ^ ((oracle.nodes as u64) << 32) ^ oracle.attributes as u64
}

pub(crate) fn dom_roxmltree(case: &DomCase) -> u64 {
    let document = roxmltree::Document::parse(&case.xml).unwrap();
    let oracle = roxmltree_oracle(&document);
    oracle.checksum ^ ((oracle.nodes as u64) << 32) ^ oracle.attributes as u64
}

// ---- exemel_derive -------------------------------------------------------------------------

trait DerivedOracle {
    fn oracle(&self) -> u64;
}

macro_rules! derived_projection {
    ($name:ident; $($field:ident),+ $(,)?) => {
        #[derive(FromXmlElement)]
        struct $name {
            $($field: Vec<u32>,)+
        }

        impl DerivedOracle for $name {
            fn oracle(&self) -> u64 {
                let fields = [$(&self.$field[..],)+];
                derived_checksum(&fields)
            }
        }
    };
}

derived_projection!(Derived1; f00);

derived_projection!(Derived8;
    f00, f01, f02, f03, f04, f05, f06, f07
);

derived_projection!(Derived32;
    f00, f01, f02, f03, f04, f05, f06, f07,
    f08, f09, f10, f11, f12, f13, f14, f15,
    f16, f17, f18, f19, f20, f21, f22, f23,
    f24, f25, f26, f27, f28, f29, f30, f31
);

derived_projection!(Derived64;
    f00, f01, f02, f03, f04, f05, f06, f07,
    f08, f09, f10, f11, f12, f13, f14, f15,
    f16, f17, f18, f19, f20, f21, f22, f23,
    f24, f25, f26, f27, f28, f29, f30, f31,
    f32, f33, f34, f35, f36, f37, f38, f39,
    f40, f41, f42, f43, f44, f45, f46, f47,
    f48, f49, f50, f51, f52, f53, f54, f55,
    f56, f57, f58, f59, f60, f61, f62, f63
);

pub(crate) struct DeriveCase {
    xml: String,
    fields: usize,
    expected: u64,
}

fn derived_checksum(fields: &[&[u32]]) -> u64 {
    let mut checksum = 0xcbf2_9ce4_8422_2325_u64;
    for (field_index, values) in fields.iter().enumerate() {
        checksum = checksum
            .wrapping_mul(0x100_0000_01b3)
            .wrapping_add(field_index as u64);
        for value in *values {
            checksum = checksum
                .wrapping_mul(0x100_0000_01b3)
                .wrapping_add(u64::from(*value));
        }
    }
    checksum
}

pub(crate) fn derive_case(fields: usize) -> DeriveCase {
    assert!(matches!(fields, 1 | 8 | 32 | 64));
    let mut xml = String::from("<scale>");
    let mut expected_fields = vec![Vec::new(); fields];
    for child in 0..DERIVE_CHILDREN {
        let field = child % fields;
        writeln!(xml, "<f{field:02}>{child}</f{field:02}>").unwrap();
        expected_fields[field].push(child as u32);
    }
    xml.push_str("</scale>");
    let expected_slices: Vec<&[u32]> = expected_fields.iter().map(Vec::as_slice).collect();
    let case = DeriveCase {
        xml,
        fields,
        expected: derived_checksum(&expected_slices),
    };
    assert_eq!(derive_from_xml_element(&case), case.expected);
    case
}

pub(crate) fn derive_from_xml_element(case: &DeriveCase) -> u64 {
    match case.fields {
        1 => Derived1::from_xml(&case.xml).unwrap().oracle(),
        8 => Derived8::from_xml(&case.xml).unwrap().oracle(),
        32 => Derived32::from_xml(&case.xml).unwrap().oracle(),
        64 => Derived64::from_xml(&case.xml).unwrap().oracle(),
        _ => unreachable!("derive field count is validated by the fixture"),
    }
}

// ---- exemel_derive_impl --------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct DeriveExpansionCase {
    source: TokenStream,
    last_field: String,
}

pub(crate) fn derive_expansion_case(fields: usize) -> DeriveExpansionCase {
    assert!(matches!(fields, 8 | 32 | 64));
    let mut source = String::from(
        "#[xml(rename = \"wide\", namespace = \"urn:root\", prefix = \"r\")] struct Wide {",
    );
    for index in 0..fields {
        write!(
            source,
            "#[xml(namespace = \"urn:field:{index}\", prefix = \"p{index}\")] f{index:02}: Vec<String>,"
        )
        .unwrap();
    }
    source.push('}');
    let case = DeriveExpansionCase {
        source: source.parse().unwrap(),
        last_field: format!("f{:02}", fields - 1),
    };
    let expanded = derive_expand(case.clone()).to_string();
    assert!(expanded.contains("from_xml"));
    assert!(expanded.contains(&case.last_field));
    assert!(!expanded.contains("compile_error"));
    case
}

pub(crate) fn derive_expand(case: DeriveExpansionCase) -> TokenStream {
    exemel_derive_impl::expand_derive_from_xml_element(case.source)
}

// ---- exemel::xpath -------------------------------------------------------------------------

fn xpath_source(size: usize) -> String {
    let mut xml = String::from("<root>");
    for index in 0..size {
        write!(xml, "<item id=\"{index}\"/>").unwrap();
    }
    for index in 0..size {
        write!(xml, "<tail id=\"{index}\"/>").unwrap();
    }
    xml.push_str("</root>");
    xml
}

fn assert_xpath_oracles(size: usize) {
    let source = xpath_source(size);

    let exemel_document = Document::parse(StringEventReader::from_str(&source)).unwrap();
    let exemel_expression = XPath::compile(XPATH_REVERSE).unwrap();
    assert_eq!(
        exemel_expression
            .select_nodes(exemel_document.root().as_node())
            .unwrap()
            .len(),
        size
    );

    let fastxml_document = capabilities::parse_document_fastxml(&source);
    let fastxml_expression = capabilities::parse_xpath_fastxml(XPATH_REVERSE);
    assert_eq!(
        capabilities::evaluate_xpath_fastxml(&fastxml_document, &fastxml_expression),
        size
    );

    let xrust_document = capabilities::parse_document_xrust(&source);
    let xrust_expression = capabilities::compile_xpath_xrust(XPATH_REVERSE);
    assert_eq!(
        capabilities::evaluate_xpath_xrust(&xrust_document, &xrust_expression),
        size
    );

    let sxd_document = capabilities::parse_document_sxd(&source);
    let sxd_expression = capabilities::compile_xpath_sxd(XPATH_REVERSE);
    assert_eq!(
        capabilities::evaluate_xpath_sxd(&sxd_document, &sxd_expression),
        size
    );
}

pub(crate) struct XPathExemelCase {
    document: Document,
    expression: XPath,
}

pub(crate) struct XPathFastxmlCase {
    document: XmlDocument,
    expression: FastXPath,
}

pub(crate) struct XPathXrustCase {
    document: RNode,
    expression: XrustTransform<RNode>,
}

pub(crate) struct XPathSxdCase {
    document: Package,
    expression: SxdXPath,
}

pub(crate) fn xpath_exemel_case(size: usize) -> XPathExemelCase {
    assert_xpath_oracles(size);
    XPathExemelCase {
        document: Document::parse(StringEventReader::from_str(&(xpath_source(size)))).unwrap(),
        expression: XPath::compile(XPATH_REVERSE).unwrap(),
    }
}

pub(crate) fn xpath_fastxml_case(size: usize) -> XPathFastxmlCase {
    assert_xpath_oracles(size);
    let source = xpath_source(size);
    XPathFastxmlCase {
        document: capabilities::parse_document_fastxml(&source),
        expression: capabilities::parse_xpath_fastxml(XPATH_REVERSE),
    }
}

pub(crate) fn xpath_xrust_case(size: usize) -> XPathXrustCase {
    assert_xpath_oracles(size);
    let source = xpath_source(size);
    XPathXrustCase {
        document: capabilities::parse_document_xrust(&source),
        expression: capabilities::compile_xpath_xrust(XPATH_REVERSE),
    }
}

pub(crate) fn xpath_sxd_case(size: usize) -> XPathSxdCase {
    assert_xpath_oracles(size);
    let source = xpath_source(size);
    XPathSxdCase {
        document: capabilities::parse_document_sxd(&source),
        expression: capabilities::compile_xpath_sxd(XPATH_REVERSE),
    }
}

pub(crate) fn xpath_exemel(case: &XPathExemelCase) -> usize {
    case.expression
        .select_nodes(case.document.root().as_node())
        .unwrap()
        .len()
}

pub(crate) fn xpath_fastxml(case: &XPathFastxmlCase) -> usize {
    capabilities::evaluate_xpath_fastxml(&case.document, &case.expression)
}

pub(crate) fn xpath_xrust(case: &XPathXrustCase) -> usize {
    capabilities::evaluate_xpath_xrust(&case.document, &case.expression)
}

pub(crate) fn xpath_sxd(case: &XPathSxdCase) -> usize {
    capabilities::evaluate_xpath_sxd(&case.document, &case.expression)
}

// ---- exemel-xslt ---------------------------------------------------------------------------

fn xslt_number_source(depth: usize) -> String {
    let mut xml = String::from("<root>");
    for _ in 0..depth {
        xml.push_str("<branch>");
    }
    xml.push_str("<leaf/>");
    for _ in 0..depth {
        xml.push_str("<tail/></branch>");
    }
    xml.push_str("</root>");
    xml
}

fn xslt_number_oracle(output: &str, depth: usize) -> u64 {
    let document = roxmltree::Document::parse(output).unwrap();
    let values: Vec<u64> = document
        .descendants()
        .filter(|node| node.has_tag_name("n"))
        .map(|node| node.text().unwrap().parse::<u64>().unwrap())
        .collect();
    assert_eq!(values.len(), depth);
    assert!(values.iter().all(|value| *value == 1));
    values.into_iter().sum()
}

fn assert_xslt_oracles(depth: usize) {
    let source = xslt_number_source(depth);
    let exemel = Document::parse(StringEventReader::from_str(XSLT_NUMBER_SHEET))
        .map_err(xslt::CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap();
    let xrust = capabilities::compile_xslt_xrust(XSLT_NUMBER_SHEET);
    let exemel_output = work::transform_exemel_output(&exemel, &source);
    let xrust_output = capabilities::transform_xslt_xrust_output(&xrust, &source);
    assert_eq!(xslt_number_oracle(&exemel_output, depth), depth as u64);
    assert_eq!(xslt_number_oracle(&xrust_output, depth), depth as u64);
}

pub(crate) struct XsltExemelCase {
    stylesheet: Stylesheet,
    source: String,
}

pub(crate) struct XsltXrustCase {
    stylesheet: XrustContext<RNode>,
    source: String,
}

pub(crate) fn xslt_exemel_case(depth: usize) -> XsltExemelCase {
    assert_xslt_oracles(depth);
    XsltExemelCase {
        stylesheet: Document::parse(StringEventReader::from_str(XSLT_NUMBER_SHEET))
            .map_err(xslt::CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
        source: xslt_number_source(depth),
    }
}

pub(crate) fn xslt_xrust_case(depth: usize) -> XsltXrustCase {
    assert_xslt_oracles(depth);
    XsltXrustCase {
        stylesheet: capabilities::compile_xslt_xrust(XSLT_NUMBER_SHEET),
        source: xslt_number_source(depth),
    }
}

pub(crate) fn xslt_exemel(case: &XsltExemelCase) -> String {
    work::transform_exemel_output(&case.stylesheet, &case.source)
}

pub(crate) fn xslt_xrust(case: &XsltXrustCase) -> String {
    capabilities::transform_xslt_xrust_output(&case.stylesheet, &case.source)
}

// ---- exemel::xsd ----------------------------------------------------------------------------

fn xsd_pattern_schema() -> String {
    String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="codes"><xs:complexType><xs:sequence>
          <xs:element name="code" maxOccurs="unbounded"><xs:simpleType>
            <xs:restriction base="xs:string">
              <xs:pattern value="[A-Z]{8}-[0-9]{8}-[a-z]{32}"/>
            </xs:restriction>
          </xs:simpleType></xs:element>
        </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
    )
}

fn xsd_pattern_instance(values: usize) -> String {
    let mut xml = String::from("<codes>");
    for index in 0..values {
        writeln!(
            xml,
            "<code>ABCDEFGH-{index:08}-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx</code>"
        )
        .unwrap();
    }
    xml.push_str("</codes>");
    xml
}

fn xsd_pattern_invalid() -> &'static str {
    "<codes><code>ABCDEFGH-00000000-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx!</code></codes>"
}

fn assert_xsd_oracles(exemel: &Schema, fastxml: &Arc<FastSchema>, instance: &str) {
    assert!(work::validate_exemel_precompiled(exemel, instance));
    assert!(capabilities::validate_xsd_fastxml(fastxml, instance));
    assert!(!work::validate_exemel_precompiled(
        exemel,
        xsd_pattern_invalid()
    ));
    assert!(!capabilities::validate_xsd_fastxml(
        fastxml,
        xsd_pattern_invalid()
    ));
}

pub(crate) struct XsdExemelCase {
    schema: Schema,
    instance: String,
}

pub(crate) struct XsdFastxmlCase {
    schema: Arc<FastSchema>,
    instance: String,
}

pub(crate) fn xsd_exemel_case(values: usize) -> XsdExemelCase {
    let schema_text = xsd_pattern_schema();
    let instance = xsd_pattern_instance(values);
    let step = Document::parse(StringEventReader::from_str(&schema_text))
        .map_err(xsd::CompilationError::from)
        .and_then(Schema::compile)
        .unwrap();
    let CompilationStep::Complete(exemel) = step else {
        panic!("benchmark schema has no references");
    };
    let fastxml = capabilities::compile_xsd_fastxml(&schema_text);
    assert_xsd_oracles(&exemel, &fastxml, &instance);
    XsdExemelCase {
        schema: exemel,
        instance,
    }
}

pub(crate) fn xsd_fastxml_case(values: usize) -> XsdFastxmlCase {
    let schema_text = xsd_pattern_schema();
    let instance = xsd_pattern_instance(values);
    let step = Document::parse(StringEventReader::from_str(&schema_text))
        .map_err(xsd::CompilationError::from)
        .and_then(Schema::compile)
        .unwrap();
    let CompilationStep::Complete(exemel) = step else {
        panic!("benchmark schema has no references");
    };
    let fastxml = capabilities::compile_xsd_fastxml(&schema_text);
    assert_xsd_oracles(&exemel, &fastxml, &instance);
    XsdFastxmlCase {
        schema: fastxml,
        instance,
    }
}

pub(crate) fn xsd_exemel(case: &XsdExemelCase) -> bool {
    work::validate_exemel_precompiled(&case.schema, &case.instance)
}

pub(crate) fn xsd_fastxml(case: &XsdFastxmlCase) -> bool {
    capabilities::validate_xsd_fastxml(&case.schema, &case.instance)
}

pub(crate) struct XsdAssertionCase {
    schema: Schema,
    instance: String,
}

pub(crate) fn xsd_assertion_case(values: usize) -> XsdAssertionCase {
    let (schema, instance) = work::xsd_simple_assertion_inputs(values, 3);
    assert!(work::xsd_validate_precompiled(&schema, &instance));
    assert!(
        !work::xsd_simple_assertion_control_errors(&schema).is_empty(),
        "the assertion control value must be rejected"
    );
    XsdAssertionCase { schema, instance }
}

pub(crate) fn xsd_assertions(case: &XsdAssertionCase) -> bool {
    work::xsd_validate_precompiled(&case.schema, &case.instance)
}

// ---- exemel-schematron --------------------------------------------------------------------

fn schematron_schema(rules: usize) -> String {
    let mut schema = String::from(
        r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
        <let name="all" value="//item"/>"#,
    );
    for index in 0..rules {
        write!(schema, r#"<let name="v{index}" value="{index}"/>"#).unwrap();
    }
    schema.push_str("<pattern>");
    for index in 0..rules {
        write!(
            schema,
            r#"<rule context="item[@bucket='{index}']"><let name="local" value="@price"/><report id="r{index}" test="$local &gt;= $v{index} and count($all) = 256">observed item</report></rule>"#
        )
        .unwrap();
    }
    schema.push_str("</pattern></schema>");
    schema
}

fn schematron_source(rules: usize) -> String {
    let mut xml = String::from("<catalog>");
    for index in 0..256 {
        write!(
            xml,
            r#"<item bucket="{}" price="{index}"><title>item-{index}</title></item>"#,
            index % rules
        )
        .unwrap();
    }
    xml.push_str("</catalog>");
    xml
}

pub(crate) struct SchematronCase {
    schema: Schematron,
    source: Document,
}

fn raw_schematron_case(rules: usize) -> SchematronCase {
    SchematronCase {
        schema: Document::parse(StringEventReader::from_str(&(schematron_schema(rules))))
            .map_err(schematron::CompilationError::from)
            .and_then(compile_schematron)
            .unwrap(),
        source: Document::parse(StringEventReader::from_str(&(schematron_source(rules)))).unwrap(),
    }
}

pub(crate) fn schematron_case(rules: usize) -> SchematronCase {
    let oracle = raw_schematron_case(rules);
    let report = oracle.schema.collect_validation(&oracle.source).unwrap();
    assert!(report.is_valid());
    assert_eq!(report.messages().len(), 256);
    let mut counts = vec![0; rules];
    for message in report.messages() {
        let id = message.id().unwrap();
        let index: usize = id.strip_prefix('r').unwrap().parse().unwrap();
        counts[index] += 1;
    }
    assert!(
        counts
            .iter()
            .all(|count| *count == 256_usize.div_ceil(rules))
    );
    raw_schematron_case(rules)
}

pub(crate) fn schematron_run(case: SchematronCase) -> u64 {
    let report = case.schema.collect_validation(&case.source).unwrap();
    report.messages().fold(0_u64, |checksum, message| {
        hash_bytes(checksum, message.id().unwrap().as_bytes())
    })
}

// ---- exemel::c14n --------------------------------------------------------------------------

pub(crate) struct C14nCase {
    document: Document,
    selected: BTreeSet<NodeHandle>,
    expected_checksum: u64,
}

fn raw_c14n_case(depth: usize) -> (Document, BTreeSet<NodeHandle>) {
    let mut xml = String::from(r#"<root xmlns:a="urn:a" xmlns:b="urn:b">"#);
    for index in 0..depth {
        write!(xml, r#"<a:n{index} b:id="{index}" local="value-{index}">"#).unwrap();
    }
    xml.push_str("leaf");
    for index in (0..depth).rev() {
        write!(xml, "</a:n{index}>").unwrap();
    }
    xml.push_str("</root>");
    let mut document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    document.materialize_namespace_nodes().unwrap();
    let expression = XPath::compile("(//. | //@* | //namespace::*)[position() > 1]").unwrap();
    let Value::Nodes(nodes) = expression.evaluate(document.root().as_node()).unwrap() else {
        panic!("the canonicalization selector must return a node-set");
    };
    (document, nodes.into_iter().collect())
}

pub(crate) fn c14n_case(depth: usize) -> C14nCase {
    let (document, selected) = raw_c14n_case(depth);
    let output = (CanonicalizationEngine::builder().build()).collect_subset(&document, &selected);
    assert!(output.contains("leaf"));
    assert_eq!(
        output.matches("<a:n").count(),
        depth,
        "the selected subset must retain every nested element"
    );
    C14nCase {
        document,
        selected,
        expected_checksum: checksum_text(&output),
    }
}

pub(crate) fn c14n_run(case: &C14nCase) -> u64 {
    let output =
        (CanonicalizationEngine::builder().build()).collect_subset(&case.document, &case.selected);
    let checksum = checksum_text(&output);
    assert_eq!(checksum, case.expected_checksum);
    checksum
}

pub(crate) struct ManifestCase {
    document: Document,
    verification: Verification,
    manifest: NodeHandle,
    expected: usize,
}

pub(crate) fn manifest_case(references: usize) -> ManifestCase {
    let (document, verification, manifest) = work::dsig_manifest_inputs(references);
    let case = ManifestCase {
        document,
        verification,
        manifest,
        expected: references,
    };
    assert_eq!(manifest_run(&case), references);
    case
}

pub(crate) fn manifest_run(case: &ManifestCase) -> usize {
    let count = work::dsig_verify_manifest(&case.document, &case.verification, case.manifest);
    assert_eq!(count, case.expected);
    count
}

fn element_with_id(document: &Document, id: &str) -> NodeHandle {
    document
        .root()
        .as_node()
        .descendants()
        .filter_map(NodeRef::as_element)
        .find(|element| {
            element.attribute("id").as_deref() == Some(id)
                || element.attribute("Id").as_deref() == Some(id)
        })
        .unwrap()
        .as_node()
        .handle()
}

fn repeated_xpath_document(reference_count: usize) -> Document {
    const DSIG_NS: &str = "http://www.w3.org/2000/09/xmldsig#";
    const TRANSFORM_XPATH: &str = "http://www.w3.org/TR/1999/REC-xpath-19991116";
    let transformed = br"<target><value>fixed</value></target>";
    let digest = STANDARD.encode(fnv1a(transformed));
    let expression = "self::* or self::text()";
    let mut targets = String::new();
    let mut references = String::new();
    for index in 0..reference_count {
        write!(
            targets,
            r#"<target Id="target-{index}"><value>fixed</value></target>"#
        )
        .unwrap();
        write!(
            references,
            r##"<ds:Reference URI="#target-{index}"><ds:Transforms>
              <ds:Transform Algorithm="{}"><ds:XPath>{expression}</ds:XPath></ds:Transform>
              <ds:Transform Algorithm="{}"/>
            </ds:Transforms><ds:DigestMethod Algorithm="urn:test:dig"/>
            <ds:DigestValue>{digest}</ds:DigestValue></ds:Reference>"##,
            TRANSFORM_XPATH,
            CanonicalizationMethod::C14n10.as_str()
        )
        .unwrap();
    }
    let draft = format!(
        r#"<doc>{targets}<ds:Signature xmlns:ds="{}"><ds:SignedInfo>
          <ds:CanonicalizationMethod Algorithm="{}"/>
          <ds:SignatureMethod Algorithm="urn:test:sig"/>
          {references}
        </ds:SignedInfo><ds:SignatureValue>@@SIGNATURE@@</ds:SignatureValue></ds:Signature></doc>"#,
        DSIG_NS,
        CanonicalizationMethod::C14n10.as_str()
    );
    let unsigned = Document::parse(StringEventReader::from_str(&draft)).unwrap();
    let signed_info = unsigned
        .root()
        .as_node()
        .descendants()
        .find(|node| {
            node.namespace_uri() == Some(DSIG_NS) && node.local_name() == Some("SignedInfo")
        })
        .unwrap();
    let octets = (CanonicalizationEngine::builder().build()).collect_subtree(signed_info);
    let signature = STANDARD.encode(fnv1a(octets.as_bytes()));
    Document::parse(StringEventReader::from_str(
        &(draft.replace("@@SIGNATURE@@", &signature)),
    ))
    .unwrap()
}

pub(crate) struct SignatureXPathCase {
    document: Document,
    expected: usize,
}

pub(crate) fn signature_xpath_case(references: usize) -> SignatureXPathCase {
    let case = SignatureXPathCase {
        document: repeated_xpath_document(references),
        expected: references,
    };
    assert_eq!(signature_xpath_run(&case), references);
    case
}

pub(crate) fn signature_xpath_run(case: &SignatureXPathCase) -> usize {
    let verification = self::work::dsig_crypto::verify_first(&case.document, &WorstCrypto).unwrap();
    assert!(verification.is_valid());
    let count = verification.references().len();
    assert_eq!(count, case.expected);
    count
}

// ---- exemel facade -------------------------------------------------------------------------

const FACADE_STYLESHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" omit-xml-declaration="yes"/>
  <xsl:template match="/"><report Id="report"><xsl:for-each select="/orders/order">
    <entry id="{@id}" total="{@total}"><xsl:value-of select="customer"/></entry>
  </xsl:for-each></report></xsl:template>
</xsl:stylesheet>"#;

pub(crate) struct FacadeCase {
    source: String,
    stylesheet: Stylesheet,
    query: XPath,
    expected_rows: usize,
}

fn raw_facade_case(rows: usize) -> FacadeCase {
    let mut source = String::from("<orders>");
    for index in 0..rows {
        write!(
            source,
            r#"<order id="{index}" total="{}.25"><customer>customer-{index}</customer></order>"#,
            index * 1_000
        )
        .unwrap();
    }
    source.push_str("</orders>");
    FacadeCase {
        source,
        stylesheet: Document::parse(StringEventReader::from_str(FACADE_STYLESHEET))
            .map_err(xslt::CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
        query: XPath::compile("//entry").unwrap(),
        expected_rows: rows,
    }
}

pub(crate) fn facade_case(rows: usize) -> FacadeCase {
    let oracle = raw_facade_case(rows);
    assert_eq!(facade_run(&oracle), ((rows as u64) << 32) | 1);
    raw_facade_case(rows)
}

pub(crate) fn facade_run(case: &FacadeCase) -> u64 {
    use self::work::dsig_crypto::{sign, verify_first};
    use exemel::dsig::{DigestMethod, SignReference, SignatureMethod, SigningOptions};

    let source = Document::parse(StringEventReader::from_str(&case.source)).unwrap();
    let transformed_xml = case
        .stylesheet
        .collect_transform(&source)
        .unwrap()
        .into_output();
    let transformed = Document::parse(StringEventReader::from_str(&transformed_xml)).unwrap();
    let rows = case
        .query
        .select_nodes(transformed.root().as_node())
        .unwrap()
        .len();
    assert_eq!(rows, case.expected_rows);

    let report = transformed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:worst-case:signature"))
        .with_references(vec![
            SignReference::new("#report", DigestMethod::from_uri("urn:worst-case:digest"))
                .with_enveloped(true),
        ])
        .with_signature_parent(report);
    let signature = sign(&transformed, &options, &WorstCrypto).unwrap();
    let close = transformed_xml.rfind("</report>").unwrap();
    let mut signed_xml = String::with_capacity(transformed_xml.len() + signature.len());
    signed_xml.push_str(&transformed_xml[..close]);
    signed_xml.push_str(&signature);
    signed_xml.push_str(&transformed_xml[close..]);
    let signed = Document::parse(StringEventReader::from_str(&signed_xml)).unwrap();
    let verification = verify_first(&signed, &WorstCrypto).unwrap();
    assert!(verification.is_valid());
    assert!(
        verification.covers(
            signed
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        )
    );
    ((rows as u64) << 32) | verification.references().len() as u64
}

fn compile_schematron(doc: Document) -> Result<Schematron, schematron::CompilationError> {
    match Schematron::compile(doc)? {
        CompilationStep::Complete(schema) => Ok(schema),
        CompilationStep::Document(request) => {
            panic!(
                "benchmark schema has unexpected reference {:?}",
                request.location()
            )
        }
    }
}

use work::c14n_collected::CollectCanonicalization as _;

use work::schematron_collected::CollectValidation as _;
