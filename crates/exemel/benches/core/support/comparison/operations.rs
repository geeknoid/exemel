#[cfg(feature = "xslt")]
#[path = "../../../../tests/xslt/support/collected.rs"]
pub(super) mod xslt_collected;
use super::dsig_crypto::VerifyManifestWithCrypto as _;
use core::fmt::Write as _;
use core::iter;
#[cfg(feature = "xslt")]
use xslt_collected::CollectTransform as _;

use std::collections::BTreeSet;

use crate::support::{corpus, scenario::Contender};
use base64::Engine as _;
use exemel::bench_reader;
use exemel::dom::Navigator;
use exemel::dom::{Document, NavigatorExt, NodeHandle, NodeRef, ReadOnlyDocument};
use exemel::dsig::{
    CanonicalizationMethod, DigestMethod, SignReference, SignatureMethod, SigningOptions,
    Verification,
};
use exemel::model::EventKind;
use exemel::xpath::XPath;
use exemel::xsd::{Schema, SchemaForStreaming};
use exemel::xslt::{Stylesheet, TransformationOptions};
use exemel::{stream::ReaderOptions, stream::adapters::StringEventReader};

use super::config::EnumerationVariety;
use super::fnv::{Fnv, fnv1a};
#[path = "../../../serialization/support/events.rs"]
mod event_fixture;
#[path = "../../../serialization/support/event_sequence.rs"]
mod event_sequence;
use base64::engine::general_purpose::STANDARD;
use event_fixture::{element, qualified, reborrow};
use event_sequence::EventSequence;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::c14n::CanonicalizerError;
use exemel::compile::CompilationStep;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::dom::ElementHandle;
use exemel::dsig;
use exemel::model::XmlName;
use exemel::stream::DtdPolicy;
use exemel::xsd;
use exemel::xslt;
use std::hint;

fn complete_without_references(step: CompilationStep<Schema, xsd::CompilationError>) -> Schema {
    match step {
        CompilationStep::Complete(schema) => schema,
        CompilationStep::Document(request) => {
            panic!(
                "benchmark schema has unexpected reference {:?}",
                request.location()
            )
        }
    }
}

/// Dispatch `stream_count` to the requested contender.
pub(in super::super) fn stream_count(who: Contender, doc: &str) -> u64 {
    match who {
        Contender::Exemel => stream_count_exemel(doc),
        Contender::QuickXml => stream_count_quick_xml(doc),
        Contender::XmlRs => stream_count_xml_rs(doc),
        Contender::Roxmltree | Contender::Xmltree => unreachable!("tree-only contender"),
    }
}

fn stream_count_exemel(doc: &str) -> u64 {
    bench_reader::raw_start_count(doc) as u64
}

/// Count start tags through the public `StringEventReader`.
pub(in super::super) fn stream_count_cooked(doc: &str) -> u64 {
    let mut reader = StringEventReader::from_str(doc);
    let mut n = 0;
    while let Some(event) = reader.next_event() {
        if matches!(event.unwrap().kind(), EventKind::StartElement { .. }) {
            n += 1;
        }
    }
    n
}

fn stream_count_quick_xml(doc: &str) -> u64 {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(doc);
    let mut n = 0;
    loop {
        match r.read_event() {
            Ok(Event::Start(_) | Event::Empty(_)) => n += 1,
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => panic!("quick-xml failed: {e}"),
        }
    }
    n
}

fn stream_count_xml_rs(doc: &str) -> u64 {
    use xml::reader::XmlEvent;
    let mut n = 0;
    for ev in xml::EventReader::from_str(doc) {
        match ev {
            Ok(XmlEvent::StartElement { .. }) => n += 1,
            Ok(XmlEvent::EndDocument) => break,
            Ok(_) => {}
            Err(e) => panic!("xml-rs failed: {e}"),
        }
    }
    n
}

/// Dispatch `stream_attributes` to the requested contender.
///
/// Every implementation *forces* the attribute-value decode and accumulates the resulting length,
/// so a crate that decodes lazily gets no credit for work it merely deferred.
pub(in super::super) fn stream_attributes(who: Contender, doc: &str) -> u64 {
    match who {
        Contender::Exemel => stream_attributes_exemel(doc),
        Contender::QuickXml => stream_attributes_quick_xml(doc),
        Contender::XmlRs => stream_attributes_xml_rs(doc),
        Contender::Roxmltree | Contender::Xmltree => unreachable!("tree-only contender"),
    }
}

fn stream_attributes_exemel(doc: &str) -> u64 {
    bench_reader::raw_attribute_value_bytes(doc, true) as u64
}

/// Total the normalized attribute values that the public `StringEventReader` reports.
///
/// The cooked reader reports namespace declarations separately, so they are excluded here too.
pub(in super::super) fn stream_attributes_cooked(doc: &str) -> u64 {
    let mut reader = StringEventReader::from_str(doc);
    let mut n = 0;
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement { attributes, .. } = event.unwrap().kind() {
            for attribute in attributes {
                n += attribute.value.len() as u64;
            }
        }
    }
    n
}

fn stream_attributes_quick_xml(doc: &str) -> u64 {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(doc);
    r.config_mut().enable_all_checks(false);
    let mut n = 0;
    loop {
        match r.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) => {
                let mut attributes = e.attributes();
                attributes.with_checks(false);
                for a in attributes {
                    let a = a.unwrap();
                    // Namespace declarations are excluded from this scenario on every side.
                    if a.key.as_ref() == "xmlns" || a.key.as_ref().starts_with("xmlns:") {
                        continue;
                    }
                    // Normalization forces the decode quick-xml would otherwise defer.
                    n += a
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .unwrap()
                        .len() as u64;
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(e) => panic!("quick-xml failed: {e}"),
        }
    }
    n
}

fn stream_attributes_xml_rs(doc: &str) -> u64 {
    use xml::reader::XmlEvent;
    let mut n = 0;
    for ev in xml::EventReader::from_str(doc) {
        match ev {
            Ok(XmlEvent::StartElement { attributes, .. }) => {
                for a in &attributes {
                    n += a.value.len() as u64;
                }
            }
            Ok(XmlEvent::EndDocument) => break,
            Ok(_) => {}
            Err(e) => panic!("xml-rs failed: {e}"),
        }
    }
    n
}

/// Dispatch `stream_namespaces` to the requested contender.
pub(in super::super) fn stream_namespaces(who: Contender, doc: &str) -> u64 {
    match who {
        Contender::Exemel => stream_namespaces_exemel(doc),
        Contender::QuickXml => stream_namespaces_quick_xml(doc),
        Contender::XmlRs => stream_namespaces_xml_rs(doc),
        Contender::Roxmltree | Contender::Xmltree => unreachable!("tree-only contender"),
    }
}

fn stream_namespaces_exemel(doc: &str) -> u64 {
    bench_reader::resolved_element_uri_bytes(doc) as u64
}

/// Total the element namespace URIs that the public `StringEventReader` resolves.
pub(in super::super) fn stream_namespaces_cooked(doc: &str) -> u64 {
    let mut reader = StringEventReader::from_str(doc);
    let mut n = 0;
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement { name, .. } = event.unwrap().kind() {
            n += name.namespace.map_or(0, |namespace| namespace.len() as u64);
        }
    }
    n
}

fn stream_namespaces_quick_xml(doc: &str) -> u64 {
    use quick_xml::events::Event;
    use quick_xml::name::ResolveResult;
    let mut r = quick_xml::NsReader::from_str(doc);
    let mut n = 0;
    loop {
        match r.read_resolved_event() {
            Ok((ns, Event::Start(_) | Event::Empty(_))) => {
                if let ResolveResult::Bound(ns) = ns {
                    n += ns.as_ref().len() as u64;
                }
            }
            Ok((_, Event::Eof)) => break,
            Ok(_) => {}
            Err(e) => panic!("quick-xml failed: {e}"),
        }
    }
    n
}

fn stream_namespaces_xml_rs(doc: &str) -> u64 {
    use xml::reader::XmlEvent;
    let mut n = 0;
    for ev in xml::EventReader::from_str(doc) {
        match ev {
            Ok(XmlEvent::StartElement { name, .. }) => {
                n += name.namespace.as_ref().map_or(0, |ns| ns.len() as u64);
            }
            Ok(XmlEvent::EndDocument) => break,
            Ok(_) => {}
            Err(e) => panic!("xml-rs failed: {e}"),
        }
    }
    n
}

pub(in super::super) fn build_tree_read_only(doc: &str) -> u64 {
    navigate_read_only(&ReadOnlyDocument::parse(StringEventReader::from_str(doc)).unwrap())
}

pub(in super::super) fn build_tree_mutable(doc: &str) -> u64 {
    navigate_exemel(&Document::parse(StringEventReader::from_str(doc)).unwrap())
}

pub(in super::super) fn build_tree_roxmltree(doc: &str) -> u64 {
    navigate_roxmltree(&roxmltree::Document::parse(doc).unwrap())
}

pub(in super::super) fn build_tree_xmltree(doc: &str) -> u64 {
    crate::support::xmltree::navigate(&crate::support::xmltree::parse(doc).unwrap())
}

pub(in super::super) fn navigate_read_only(doc: &ReadOnlyDocument) -> u64 {
    let mut n = 1;
    doc.root()
        .as_node()
        .for_each_descendant_with_attribute_count(|_, count| {
            n += 1;
            n += count as u64;
        });
    n
}

/// Walk every child-axis node in document order and count attached attributes.
pub(in super::super) fn navigate_exemel(doc: &Document) -> u64 {
    let mut n = 1;
    doc.root()
        .as_node()
        .for_each_descendant_with_attribute_count(|_, count| {
            n += 1;
            n += count as u64;
        });
    n
}

/// [`navigate_exemel`] through the generic `descendants()` and `attributes()` iterators that
/// application code writes, rather than the specialized counting visitor.
pub(in super::super) fn navigate_generic<S: Navigator>(root: NodeRef<'_, S>) -> u64 {
    let mut n = 1;
    for node in root.descendants() {
        n += 1;
        if let Some(element) = node.as_element() {
            n += element.attributes().count() as u64;
        }
    }
    n
}

/// The `roxmltree` equivalent of [`navigate_exemel`].
pub(in super::super) fn navigate_roxmltree(doc: &roxmltree::Document<'_>) -> u64 {
    let mut n = 0;
    for node in doc.descendants() {
        n += 1;
        n += node.attributes().len() as u64;
    }
    n
}

/// Serialize a pre-built tree back to XML text, returning the byte length.
pub(in super::super) fn serialize_exemel(doc: &Document) -> u64 {
    doc.to_xml_string().unwrap().len() as u64
}

/// Evaluate a pre-compiled `XPath` expression over a pre-built tree.
fn xpath_exemel(doc: &Document) -> u64 {
    let xp = compile_xpath_exemel();
    xp.select_nodes(doc.root().as_node()).unwrap().len() as u64
}

pub(in super::super) const XPATH_FORWARD: &str = "//item[@id]/name";
pub(in super::super) const XPATH_REVERSE: &str = "//desc/preceding-sibling::name";

/// Compile the forward-axis query used by the `xpath_query` scenario, with no evaluation.
pub(in super::super) fn compile_xpath_exemel() -> XPath {
    XPath::compile(XPATH_FORWARD).unwrap()
}

/// Compile the reverse-axis query used by the `xpath_query` scenario, with no evaluation.
///
/// The reverse axes are the ones with materially different traversal code — they are why a step
/// has to re-sort and de-duplicate its result into document order at all — and a report carrying
/// only forward-axis shapes cannot show what they cost. `preceding-sibling` over this corpus is a
/// realistic query (find the name alongside each description) that puts every one of the corpus's
/// records in the context node-set, so the per-step reverse walk and the document-order merge are
/// both on the measured path rather than being amortized away by a single context node.
pub(in super::super) fn compile_xpath_reverse_exemel() -> XPath {
    XPath::compile(XPATH_REVERSE).unwrap()
}

/// Evaluate an already-compiled query.
///
/// This is what the `xpath_query` scenario measures. The scenario's stated equivalence puts
/// compilation outside the measured region — a query is compiled once and evaluated repeatedly —
/// so the measurement has to actually do that rather than fold the compile in.
pub(in super::super) fn xpath_exemel_precompiled(xp: &XPath, doc: &Document) -> u64 {
    xp.select_nodes(doc.root().as_node()).unwrap().len() as u64
}

/// The number of records in the bounded-integer corpus below.
///
/// Large enough that per-value cost dominates schema compilation, small enough to keep the
/// tracking-allocator run quick.
const XSD_STRESS_COUNT: i64 = 2_000;

/// The number of records in the `xs:assert` corpus below.
///
/// Deliberately a quarter of [`XSD_STRESS_COUNT`]: per-element assertion cost is so much higher
/// than everything else in these suites that the full count would dominate the runtime of the
/// instruction-count run, which executes under Callgrind and twice per pull request. It still
/// swamps schema compilation by four orders of magnitude, which is all the shape needs to do.
const XSD_ASSERT_COUNT: usize = 500;

/// A schema and instance dominated by **bounded** integer types, and the values to match.
///
/// The `validate_schema` corpus uses `xs:nonNegativeInteger`, whose validation is a pure byte scan,
/// so it exercises none of the bounded types that carry a range check: `xs:int`, `xs:short`,
/// `xs:byte` and the unsigned family. Values are spread across each type's range rather than kept
/// small, so a representation that is cheap only for small magnitudes cannot flatter itself.
pub(in super::super) fn int_schema_corpus() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="samples"><xs:complexType><xs:sequence>
          <xs:element name="s" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="i" type="xs:int" use="required"/>
            <xs:attribute name="sh" type="xs:short" use="required"/>
            <xs:attribute name="b" type="xs:byte" use="required"/>
            <xs:attribute name="ui" type="xs:unsignedInt" use="required"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<samples>");
    for i in 0..XSD_STRESS_COUNT {
        let _ = write!(
            inst,
            "<s i=\"{}\" sh=\"{}\" b=\"{}\" ui=\"{}\"/>",
            i * 1_000 - 1_000_000,
            i % 32_000 - 16_000,
            i % 127 - 63,
            i * 2
        );
    }
    inst.push_str("</samples>");
    (schema, inst)
}

/// A schema whose repeated element carries an XSD 1.1 `xs:assert`, and a conforming instance.
///
/// The assertion's `XPath` is fixed at compile time but its subject is not, so this is the shape
/// that reveals whether the expression is compiled once per schema or once per element occurrence.
/// The `validate_schema` corpus contains no assertions at all, which is why its figure cannot move
/// on that question either way.
pub(in super::super) fn assert_schema_corpus() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="rows"><xs:complexType><xs:sequence>
          <xs:element name="r" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="lo" type="xs:int" use="required"/>
            <xs:attribute name="hi" type="xs:int" use="required"/>
            <xs:assert test="@lo &lt; @hi"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<rows>");
    for i in 0..XSD_ASSERT_COUNT {
        let _ = write!(inst, "<r lo=\"{i}\" hi=\"{}\"/>", i + 1);
    }
    inst.push_str("</rows>");
    (schema, inst)
}

/// The schema and conforming instance used by the `validate_schema` scenario.
pub(in super::super) fn schema_corpus() -> (String, String) {
    schema_corpus_n(2_000)
}

/// The schema-validation corpus at a caller-selected record count.
pub(in super::super) fn schema_corpus_n(records: usize) -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="items"><xs:complexType><xs:sequence>
          <xs:element name="item" maxOccurs="unbounded"><xs:complexType><xs:sequence>
            <xs:element name="name" type="xs:string"/>
            <xs:element name="desc" type="xs:string"/>
          </xs:sequence>
          <xs:attribute name="id" type="xs:nonNegativeInteger" use="required"/>
          <xs:attribute name="sku" type="xs:string" use="required"/>
          <xs:attribute name="qty" type="xs:nonNegativeInteger" use="required"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    (schema, corpus::records(records))
}

/// The `validate_schema` corpus for streaming validation, compiled for the streaming subset.
///
/// The subset has no `xs:nonNegativeInteger`, so `id` and `qty` restrict `xs:integer` to
/// non-negative values instead, which accepts the same records.
pub(in super::super) fn streaming_schema_corpus() -> (SchemaForStreaming, String) {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:simpleType name="count"><xs:restriction base="xs:integer">
          <xs:minInclusive value="0"/>
        </xs:restriction></xs:simpleType>
        <xs:element name="items"><xs:complexType><xs:sequence>
          <xs:element name="item" maxOccurs="unbounded"><xs:complexType><xs:sequence>
            <xs:element name="name" type="xs:string"/>
            <xs:element name="desc" type="xs:string"/>
          </xs:sequence>
          <xs:attribute name="id" type="count" use="required"/>
          <xs:attribute name="sku" type="xs:string" use="required"/>
          <xs:attribute name="qty" type="count" use="required"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    let compiled = SchemaForStreaming::compile(
        Document::parse(StringEventReader::from_str(schema))
            .expect("streaming schema XML must parse"),
    )
    .expect("streaming schema compiles")
    .into_result()
    .expect("streaming schema is in the streaming subset");
    (compiled, schema_corpus().1)
}

/// Validate document bytes against a streaming schema without building an instance tree.
pub(in super::super) fn validate_exemel_streaming(
    schema: &SchemaForStreaming,
    instance: &str,
) -> bool {
    let mut session = schema.byte_validator();
    session
        .push(instance.as_bytes())
        .expect("assessment continues");
    session
        .finish()
        .expect("assessment completed")
        .into_result()
        .is_ok()
}

/// Validate an instance against a schema, compiling the schema each time.
///
/// Kept for the *compile-and-validate* scenario. The recurring per-document cost is
/// [`validate_exemel_precompiled`]; conflating the two hides regressions in both directions, since
/// a per-document regression can shelter behind compile time dominating and vice versa.
pub(in super::super) fn validate_exemel(schema: &str, instance: &str) -> bool {
    Document::parse(StringEventReader::from_str(schema))
        .map_err(xsd::CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .is_ok_and(|compiled| {
            compiled
                .validate(
                    &Document::parse(StringEventReader::from_str(instance))
                        .expect("instance XML must parse"),
                )
                .expect("assessment completed")
                .into_result()
                .is_ok()
        })
}

/// Compile a schema, with no validation, so the one-time cost stays visible on its own.
pub(in super::super) fn compile_schema_exemel(schema: &str) -> bool {
    Document::parse(StringEventReader::from_str(schema))
        .map_err(xsd::CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .is_ok()
}

/// Validate an instance against an already-compiled schema: the cost a service that compiles once
/// and validates many documents actually pays per document.
pub(in super::super) fn validate_exemel_precompiled(schema: &Schema, instance: &str) -> bool {
    schema
        .validate(
            &Document::parse(StringEventReader::from_str(instance))
                .expect("instance XML must parse"),
        )
        .expect("assessment completed")
        .into_result()
        .is_ok()
}

/// The stylesheet and input used by the `transform_xslt` scenario.
pub(in super::super) fn xslt_corpus() -> (String, String) {
    xslt_corpus_n(2_000)
}

/// The transformation corpus at a caller-selected record count.
pub(in super::super) fn xslt_corpus_n(records: usize) -> (String, String) {
    let sheet = String::from(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><report><xsl:apply-templates select="items/item"/></report></xsl:template>
        <xsl:template match="item"><row sku="{@sku}"><xsl:value-of select="name"/></row></xsl:template>
        </xsl:stylesheet>"#,
    );
    (sheet, corpus::records(records))
}

/// A valid document with an internal DTD subset.
///
/// `filler_declarations` grows only the declaration tables; `items` controls only the validated
/// body. This lets the Callgrind pair expose declaration-lookup scaling without changing the
/// number of elements validated.
pub(in super::super) fn dtd_corpus(items: usize, filler_declarations: usize) -> String {
    let mut xml = String::from("<!DOCTYPE root [\n");
    xml.push_str("<!ELEMENT root (item)*>\n");
    xml.push_str("<!ELEMENT item (#PCDATA)>\n");
    xml.push_str(
        "<!ATTLIST item id ID #REQUIRED a CDATA #IMPLIED b CDATA #IMPLIED c CDATA #IMPLIED>\n",
    );
    for index in 0..filler_declarations {
        let _ = writeln!(xml, "<!ELEMENT filler{index} EMPTY>");
        let _ = writeln!(xml, "<!ATTLIST filler{index} fa CDATA #IMPLIED>");
    }
    xml.push_str("]>\n<root>");
    for index in 0..items {
        let _ = write!(
            xml,
            "<item id=\"i{index}\" a=\"1\" b=\"2\" c=\"3\">value {index}</item>"
        );
    }
    xml.push_str("</root>");
    xml
}

/// Parse and validate a document carrying its DTD internal subset.
pub(in super::super) fn validate_dtd_exemel(xml: &str) -> bool {
    let mut reader = StringEventReader::from_str_with_options(
        xml,
        &ReaderOptions::default().with_dtd(DtdPolicy::Validate),
    );
    while let Some(event) = reader.next_event() {
        if event.is_err() {
            return false;
        }
    }
    true
}

/// Apply a stylesheet to an input document, parsing and compiling the stylesheet each time.
///
/// Kept for the *compile-and-apply* scenario; [`transform_exemel_precompiled`] is the recurring
/// per-document cost.
pub(in super::super) fn transform_exemel(sheet: &str, input: &str) -> u64 {
    let sheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(sheet)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    sheet
        .collect_transform(&Document::parse(StringEventReader::from_str(input)).unwrap())
        .unwrap()
        .into_output()
        .len() as u64
}

/// Parse and compile a stylesheet, with no transform, so the one-time cost stays visible.
pub(in super::super) fn compile_stylesheet_exemel(sheet: &str) -> bool {
    Document::parse(StringEventReader::from_str(sheet))
        .map_err(xslt::CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .is_ok()
}

/// Apply an already-compiled stylesheet to an input document.
///
/// The source is parsed inside the timed region, because `Stylesheet::transform` consumes the
/// document it is given: the transform strips its whitespace nodes and appends result-tree
/// fragments and folded secondary trees into the same arena, so no source survives a transform to
/// be reused by the next one. A service that compiles one stylesheet and applies it to many
/// documents therefore parses each document it receives, and that is what this measures. Hoisting
/// a single parse out of the loop and handing the same tree over repeatedly is not a workload
/// anyone can run.
pub(in super::super) fn transform_exemel_precompiled(sheet: &Stylesheet, input: &str) -> u64 {
    transform_exemel_output(sheet, input).len() as u64
}

/// Apply an already-compiled stylesheet and return its serialized result.
pub(in super::super) fn transform_exemel_output(sheet: &Stylesheet, input: &str) -> String {
    let source = Document::parse(StringEventReader::from_str(input)).unwrap();
    sheet.collect_transform(&source).unwrap().into_output()
}

/// The canonicalization corpus: the shared `records` document, parsed by the caller.
///
/// Deliberately the same corpus the tree, `XPath`, and XSLT scenarios use, so a canonicalization
/// figure can be read against them rather than against a document only this scenario sees.
pub(in super::super) fn c14n_corpus() -> String {
    corpus::records(2_000)
}

/// A deeply nested, namespace-bearing corpus for the same scenario.
///
/// The `records` corpus is two levels deep and declares no prefixes, so it cannot distinguish an
/// algorithm that recomputes an element's in-scope namespaces by walking its ancestors from one
/// that carries them down the descent. Nesting one element per level makes the element count equal
/// the depth, which turns that difference into a difference of shape. Depth stays under the
/// reader's default `max_depth` of 512.
pub(in super::super) fn c14n_deep_ns_corpus() -> String {
    let mut s = String::from(r#"<root xmlns:a="urn:a" xmlns:b="urn:b" xmlns:c="urn:c">"#);
    for i in 0..64 {
        let _ = write!(s, r#"<a:n{i} b:id="{i}" c:k="v">"#);
    }
    s.push_str("leaf");
    for i in (0..64).rev() {
        let _ = write!(s, "</a:n{i}>");
    }
    s.push_str("</root>");
    s
}

/// Canonicalize a parsed document with C14N 1.0.
pub(in super::super) fn canonicalize_exemel(doc: &Document) -> u64 {
    canonicalized_len(
        CanonicalizationEngine::builder()
            .build()
            .canonicalize(doc, c14n_collected::memory()),
    )
}

fn canonicalized_len(
    chunks: impl Iterator<Item = Result<bytesbuf::BytesView, CanonicalizerError>>,
) -> u64 {
    chunks
        .map(|chunk| hint::black_box(chunk.unwrap()).len() as u64)
        .sum()
}

/// Canonicalize a parsed document with exclusive C14N.
///
/// Separate from [`canonicalize_exemel`] because only this mode computes the visibly-utilized
/// namespace set per element; folding the two together would average away the difference that
/// makes the deep corpus worth having.
pub(in super::super) fn canonicalize_exclusive_exemel(doc: &Document) -> u64 {
    canonicalized_len(
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build()
            .canonicalize(doc, c14n_collected::memory()),
    )
}

fn subset_node_set(mut doc: Document) -> (Document, BTreeSet<NodeHandle>) {
    use exemel::xpath::{Context, Value};

    doc.materialize_namespace_nodes().unwrap();
    let compiled = XPath::compile("(//. | //@* | //namespace::*)[position() > 1]").unwrap();
    let Value::Nodes(nodes) = compiled
        .evaluate_with(doc.root().as_node(), &Context::new())
        .unwrap()
    else {
        panic!("expected a node-set");
    };
    (doc, nodes.into_iter().collect())
}

/// The ordinary document-subset fixture used by the c14n instruction benchmark.
pub(in super::super) fn c14n_subset_corpus() -> (Document, BTreeSet<NodeHandle>) {
    let mut s = String::from(r#"<root xmlns:a="urn:a">"#);
    for i in 0..300 {
        let _ = write!(s, r#"<a:item id="{i}">value {i}</a:item>"#);
    }
    s.push_str("</root>");
    subset_node_set(Document::parse(StringEventReader::from_str(&s)).unwrap())
}

/// The deepest constant-node-count subset fixture used by the c14n depth benchmark.
pub(in super::super) fn c14n_deep_subset_corpus() -> (Document, BTreeSet<NodeHandle>) {
    const DEPTH: usize = 64;
    const WIDTH: usize = 8;

    let mut s = String::from(r#"<root xmlns:a="urn:a">"#);
    for w in 0..WIDTH {
        for d in 0..DEPTH {
            let _ = write!(s, r#"<a:e{w}_{d} id="{w}_{d}">"#);
        }
        s.push_str("leaf");
        for d in (0..DEPTH).rev() {
            let _ = write!(s, "</a:e{w}_{d}>");
        }
    }
    s.push_str("</root>");
    subset_node_set(Document::parse(StringEventReader::from_str(&s)).unwrap())
}

/// Canonicalize a selected document subset with C14N 1.0.
pub(in super::super) fn canonicalize_subset_exemel(
    doc: &Document,
    set: &BTreeSet<NodeHandle>,
) -> u64 {
    canonicalized_len(
        CanonicalizationEngine::builder()
            .build()
            .canonicalize_subset(doc, set.iter().copied(), c14n_collected::memory()),
    )
}

/// The signing corpus: a root carrying 200 independently-`id`'d children.
///
/// Each child is its own `ds:Reference`, so the per-reference cost — resolve, transform,
/// `canonicalize`, digest, encode — is what dominates, which is the part that scales with the
/// document rather than with the key.
pub(in super::super) fn sign_corpus() -> String {
    let mut s = String::from("<doc>");
    for i in 0..200 {
        let _ = write!(s, r#"<item id="i{i}">value {i}</item>"#);
    }
    s.push_str("</doc>");
    s
}

fn sign_options_without_placement() -> SigningOptions {
    SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(
            (0..200).map(|i| {
                SignReference::new(format!("#i{i}"), DigestMethod::from_uri("urn:test:dig"))
            }),
        )
}

fn sign_options(parent: NodeHandle) -> SigningOptions {
    sign_options_without_placement().with_signature_parent(parent)
}

pub(in super::super) struct SignInputs<'a> {
    document: &'a Document,
    options: SigningOptions,
}

pub(in super::super) fn sign_inputs(doc: &Document) -> SignInputs<'_> {
    let parent = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    SignInputs {
        document: doc,
        options: sign_options(parent),
    }
}

/// Produce an in-context `<Signature>` using prepared reference and placement options.
pub(in super::super) fn sign_exemel(input: SignInputs<'_>) -> u64 {
    super::dsig_crypto::drive(dsig::sign(input.document, input.options).unwrap(), &Fnv)
        .unwrap()
        .to_xml()
        .len() as u64
}

/// The signed document, built outside any measured region so verification can be timed alone.
pub(in super::super) fn signed_corpus() -> Document {
    let xml = sign_corpus();
    let src = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let parent = src
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let signature = super::dsig_crypto::sign(&src, &sign_options(parent), &Fnv).unwrap();
    let signed = xml.replace("</doc>", &format!("{signature}</doc>"));
    Document::parse(StringEventReader::from_str(&signed)).unwrap()
}

/// Verify every reference of an embedded signature.
pub(in super::super) fn verify_exemel(doc: &Document) -> bool {
    super::dsig_crypto::verify_first(doc, &Fnv)
        .unwrap()
        .is_valid()
}

fn append_destination() -> (Document, NodeHandle) {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<host xmlns="urn:destination" xmlns:p="urn:p" xmlns:q="urn:q"><parent/></host>"#,
    ))
    .unwrap();
    let host = doc.document_element().unwrap();
    let parent = host
        .as_node()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    (doc, parent)
}

/// A namespaced append destination whose parent inherits the bindings used by the replayed tree.
pub(in super::super) fn append_namespaced_destination() -> (Document, NodeHandle) {
    append_destination()
}

/// A wide namespace-heavy source tree for `Document::from_document`.
pub(in super::super) fn namespaced_width_document(width: usize) -> Document {
    let mut xml = String::from(r#"<root xmlns="urn:source" xmlns:p="urn:p" xmlns:q="urn:q">"#);
    for _ in 0..width {
        xml.push_str(r#"<p:item q:a="v"><leaf/></p:item>"#);
    }
    xml.push_str("</root>");
    Document::parse(StringEventReader::from_str(&xml)).unwrap()
}

/// A deep namespace-heavy source tree for `Document::from_document`.
pub(in super::super) fn namespaced_depth_document(depth: usize) -> Document {
    let mut xml = String::from(r#"<root xmlns="urn:source" xmlns:p="urn:p" xmlns:q="urn:q">"#);
    for _ in 0..depth {
        xml.push_str(r#"<p:item q:a="v">"#);
    }
    xml.push_str("<leaf/>");
    for _ in 0..depth {
        xml.push_str("</p:item>");
    }
    xml.push_str("</root>");
    {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(DocumentOptions::from(
            ReaderOptions::default().with_max_depth(depth.max(512) + 8),
        ));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                &xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap()
}

/// A wide namespace-heavy parsed fragment.
pub(in super::super) fn namespaced_width_fragment(width: usize) -> String {
    let mut xml = String::from(r#"<root xmlns:p="urn:p" xmlns:q="urn:q">"#);
    for _ in 0..width {
        xml.push_str(r#"<p:item q:a="v"><leaf/></p:item>"#);
    }
    xml.push_str("</root>");
    xml
}

/// A deep namespace-heavy parsed fragment.
pub(in super::super) fn namespaced_depth_fragment(depth: usize) -> String {
    let mut xml = String::from(r#"<root xmlns:p="urn:p" xmlns:q="urn:q">"#);
    for _ in 0..depth {
        xml.push_str(r#"<p:item q:a="v">"#);
    }
    xml.push_str("<leaf/>");
    for _ in 0..depth {
        xml.push_str("</p:item>");
    }
    xml.push_str("</root>");
    xml
}

/// Append wide namespace-heavy subtrees from events.
pub(in super::super) fn append_sink_namespaces_width(
    mut doc: Document,
    parent: NodeHandle,
    width: usize,
) -> usize {
    element!(
        item,
        item_end,
        qualified("item", "urn:p", "p"),
        &[(qualified("a", "urn:q", "q"), "v")],
        &[],
    );
    element!(
        leaf,
        leaf_end,
        XmlName {
            local: "leaf",
            namespace: Some("urn:destination"),
            prefix: None,
        },
        &[],
        &[],
    );
    let mut target = doc.edit(parent).unwrap();
    for _ in 0..width {
        target
            .append_events(EventSequence::new(
                [
                    reborrow(&item),
                    reborrow(&leaf),
                    reborrow(&leaf_end),
                    reborrow(&item_end),
                ]
                .into_iter(),
            ))
            .unwrap();
    }
    doc.resolve(parent).unwrap().descendants().count()
}

/// Append a deep namespace-heavy subtree from events.
pub(in super::super) fn append_sink_namespaces_depth(
    mut doc: Document,
    parent: NodeHandle,
    depth: usize,
) -> usize {
    element!(
        item,
        item_end,
        qualified("item", "urn:p", "p"),
        &[(qualified("a", "urn:q", "q"), "v")],
        &[],
    );
    element!(
        leaf,
        leaf_end,
        XmlName {
            local: "leaf",
            namespace: Some("urn:destination"),
            prefix: None,
        },
        &[],
        &[],
    );
    let events = iter::repeat_with(|| reborrow(&item))
        .take(depth)
        .chain(<[_; 2]>::from((leaf, leaf_end)))
        .chain(iter::repeat_with(|| reborrow(&item_end)).take(depth));
    doc.edit(parent)
        .unwrap()
        .append_events(EventSequence::new(events))
        .unwrap();
    doc.resolve(parent).unwrap().descendants().count()
}

/// Replay a navigator source into a new mutable document.
pub(in super::super) fn from_nav_namespaces(source: &Document) -> usize {
    let copy = Document::from_document(source).unwrap();
    copy.root().as_node().descendants().count()
}

/// Parse and append a namespace-heavy fragment under an inherited namespace scope.
pub(in super::super) fn append_parsed_namespaces(
    mut doc: Document,
    parent: NodeHandle,
    input: &str,
) -> usize {
    doc.edit(parent)
        .unwrap()
        .append_events(StringEventReader::from_str(input))
        .unwrap();
    doc.resolve(parent).unwrap().descendants().count()
}

/// The long Unicode attribute source used by every `xpath_strings` allocation row.
pub(in super::super) fn xpath_string_document() -> Document {
    let mut value = String::from("開始");
    for _ in 0..2_048 {
        value.push_str("日😀é");
    }
    value.push_str("分割");
    for _ in 0..2_048 {
        value.push_str("語🦀ß");
    }
    value.push_str("終了");
    Document::parse(StringEventReader::from_str(
        &(format!(r#"<root value="{value}"/>"#)),
    ))
    .unwrap()
}

/// Compile one `XPath` string-function expression outside the measured region.
pub(in super::super) fn compile_xpath_string(expr: &str) -> XPath {
    XPath::compile(expr).unwrap()
}

/// Evaluate an `XPath` string-search function.
pub(in super::super) fn xpath_string_boolean(xp: &XPath, doc: &Document) -> bool {
    xp.evaluate(doc.root().as_node()).unwrap().to_boolean()
}

/// Evaluate an `XPath` string-slicing function and consume its result.
pub(in super::super) fn xpath_string_length(xp: &XPath, doc: &Document) -> usize {
    xp.evaluate(doc.root().as_node())
        .unwrap()
        .into_string(doc)
        .len()
}

fn xslt_scale_source(n: usize) -> Document {
    let mut xml = String::from("<root>");
    for i in 0..n {
        let _ = write!(xml, "<item>{i}</item>");
    }
    xml.push_str("</root>");
    Document::parse(StringEventReader::from_str(&xml)).unwrap()
}

fn output_checksum(output: &str) -> u64 {
    output.bytes().fold(0_u64, |hash, byte| {
        hash.wrapping_mul(16_777_619).wrapping_add(u64::from(byte))
    })
}

const GENERATE_ID_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:value-of select="generate-id(.)"/><xsl:text>|</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

/// A compiled `generate-id()` transform and its record source.
pub(in super::super) fn generate_id_inputs(n: usize) -> (Stylesheet, Document) {
    (
        Document::parse(StringEventReader::from_str(GENERATE_ID_SHEET))
            .map_err(xslt::CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
        xslt_scale_source(n),
    )
}

/// Run the compiled `generate-id()` transform and hash every generated identifier.
pub(in super::super) fn generate_id_exemel(sheet: &Stylesheet, source: &Document) -> u64 {
    output_checksum(&sheet.collect_transform(source).unwrap().into_output())
}

const DOCUMENT_EXTERNAL_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:value-of select="document(concat('lookup', '.xml'))/lookup/value[@id='target']"/><xsl:text>|</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

const LOOKUP_DOCUMENT: &str = r#"<lookup>
  <value id="a">alpha</value><value id="b">beta</value><value id="c">gamma</value>
  <value id="d">delta</value><value id="target">found</value><value id="e">epsilon</value>
  <value id="f">zeta</value><value id="g">eta</value><value id="h">theta</value>
</lookup>"#;

fn lookup_resolver(uri: &str) -> Option<String> {
    (uri == "lookup.xml").then(|| LOOKUP_DOCUMENT.to_string())
}

/// A compiled repeated external-`document()` transform and its source.
pub(in super::super) fn external_document_inputs(n: usize) -> (Stylesheet, Document) {
    (
        Document::parse(StringEventReader::from_str(DOCUMENT_EXTERNAL_SHEET))
            .map_err(xslt::CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
        xslt_scale_source(n),
    )
}

/// Run the repeated external-`document()` transform.
pub(in super::super) fn external_document_exemel(sheet: &Stylesheet, source: &Document) -> String {
    let options = TransformationOptions::new();
    sheet
        .collect_transform_with_documents(source, &options, &lookup_resolver)
        .unwrap()
        .into_output()
}

/// Return the exact number of successful external lookup results, rejecting any other output.
pub(in super::super) fn external_document_match_count(output: &str) -> Option<usize> {
    let (chunks, remainder) = output.as_bytes().as_chunks::<{ b"found|".len() }>();
    let count = chunks
        .iter()
        .take_while(|chunk| *chunk == b"found|")
        .count();
    (remainder.is_empty() && count * b"found|".len() == output.len()).then_some(count)
}

fn self_document_sheet() -> String {
    let mut sheet = String::from(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:d="urn:data"><xsl:output method="text"/><xsl:variable name="empty" select="''"/>"#,
    );
    let _ = write!(
        sheet,
        r#"<xsl:template match="/"><xsl:value-of select="document($empty)/xsl:stylesheet/d:data[@id='target']"/></xsl:template>"#
    );
    for i in 0..256 {
        let id = if i == 192 { "target" } else { "filler" };
        let _ = write!(sheet, r#"<d:data id="{id}">{i:04}</d:data>"#);
    }
    sheet.push_str("</xsl:stylesheet>");
    sheet
}

/// A compiled dynamic empty-URI self-`document()` transform.
pub(in super::super) fn self_document_inputs() -> (Stylesheet, Document) {
    (
        Document::parse(StringEventReader::from_str(&(self_document_sheet())))
            .map_err(xslt::CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
        Document::parse(StringEventReader::from_str("<root/>")).unwrap(),
    )
}

/// Run the dynamic self-`document()` transform.
pub(in super::super) fn self_document_exemel(sheet: &Stylesheet, source: &Document) -> u64 {
    output_checksum(&sheet.collect_transform(source).unwrap().into_output())
}

const WHITESPACE_DEPTH_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:strip-space elements="*"/>
  <xsl:template match="/"><xsl:value-of select="count(//text())"/></xsl:template>
</xsl:stylesheet>"#;

/// A deep indented source with alternating `xml:space` preservation boundaries.
pub(in super::super) fn whitespace_depth_inputs(depth: usize) -> (Stylesheet, Document, usize) {
    let mut xml = String::from("<root>\n");
    let mut scopes = Vec::with_capacity(depth);
    let mut preserve = false;
    let mut expected = 0;
    for level in 0..depth {
        xml.push_str("<n");
        match level % 16 {
            0 => {
                xml.push_str(r#" xml:space="preserve""#);
                preserve = true;
            }
            8 => {
                xml.push_str(r#" xml:space="default""#);
                preserve = false;
            }
            _ => {}
        }
        xml.push_str(">\n");
        scopes.push(preserve);
        expected += usize::from(preserve);
    }
    for level in (0..depth).rev() {
        xml.push_str("</n>\n");
        let parent_preserves = level.checked_sub(1).is_some_and(|parent| scopes[parent]);
        expected += usize::from(parent_preserves);
    }
    xml.push_str("</root>");
    (
        Document::parse(StringEventReader::from_str(WHITESPACE_DEPTH_SHEET))
            .map_err(xslt::CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
        Document::parse(StringEventReader::from_str(&xml)).unwrap(),
        expected,
    )
}

/// Strip whitespace from the deep source and return the surviving text-node count.
pub(in super::super) fn whitespace_strip_exemel(sheet: &Stylesheet, source: &Document) -> usize {
    sheet
        .collect_transform(source)
        .unwrap()
        .into_output()
        .parse::<usize>()
        .unwrap()
}

fn dsig_element_with_id(doc: &Document, id: &str) -> NodeHandle {
    doc.root()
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

/// A signed document whose referenced subtree stays fixed while unrelated siblings grow.
pub(in super::super) fn dsig_unrelated_document(n: usize) -> Document {
    let mut xml = String::from(r#"<doc><target id="target"><value>fixed</value></target>"#);
    for i in 0..n {
        let _ = write!(xml, "<unrelated n=\"{i}\">noise {i}</unrelated>");
    }
    xml.push_str("</doc>");
    let source = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(vec![SignReference::new(
            "#target",
            DigestMethod::from_uri("urn:test:dig"),
        )])
        .with_signature_parent(
            source
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let signature = super::dsig_crypto::sign(&source, &options, &Fnv).unwrap();
    Document::parse(StringEventReader::from_str(
        &(xml.replace("</doc>", &format!("{signature}</doc>"))),
    ))
    .unwrap()
}

/// Verify the fixed referenced subtree in the unrelated-content document.
pub(in super::super) fn dsig_verify_document(doc: &Document) -> bool {
    super::dsig_crypto::verify_first(doc, &Fnv)
        .unwrap()
        .is_valid()
}

/// A verified signed manifest and its covered manifest node.
pub(in super::super) fn dsig_manifest_inputs(n: usize) -> (Document, Verification, NodeHandle) {
    let mut body = String::new();
    for i in 0..n {
        let _ = write!(body, "<payload id=\"p{i}\">value {i}</payload>");
    }

    let mut references = String::new();
    for i in 0..n {
        let _ = write!(
            references,
            "<ds:Reference URI=\"#p{i}\"><ds:DigestMethod Algorithm=\"urn:test:dig\"></ds:DigestMethod><ds:DigestValue></ds:DigestValue></ds:Reference>"
        );
    }
    let draft_xml = format!(
        "<doc xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{body}<ds:Manifest id=\"manifest\">{references}</ds:Manifest></doc>"
    );
    let draft = Document::parse(StringEventReader::from_str(&draft_xml)).unwrap();

    references.clear();
    for i in 0..n {
        let payload = dsig_element_with_id(&draft, &format!("p{i}"));
        let octets = (CanonicalizationEngine::builder().build())
            .collect_subtree(draft.resolve(payload).unwrap());
        let digest = STANDARD.encode(fnv1a(octets.as_bytes()));
        let _ = write!(
            references,
            "<ds:Reference URI=\"#p{i}\"><ds:DigestMethod Algorithm=\"urn:test:dig\"></ds:DigestMethod><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference>"
        );
    }
    let xml = format!(
        "<doc xmlns:ds=\"http://www.w3.org/2000/09/xmldsig#\">{body}<ds:Manifest id=\"manifest\">{references}</ds:Manifest></doc>"
    );
    let source = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(vec![SignReference::new(
            "#manifest",
            DigestMethod::from_uri("urn:test:dig"),
        )])
        .with_signature_parent(
            source
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let signature = super::dsig_crypto::sign(&source, &options, &Fnv).unwrap();
    let document = Document::parse(StringEventReader::from_str(
        &(xml.replace("</doc>", &format!("{signature}</doc>"))),
    ))
    .unwrap();
    let verification = super::dsig_crypto::verify_first(&document, &Fnv).unwrap();
    let manifest = dsig_element_with_id(&document, "manifest");
    (document, verification, manifest)
}

/// Verify every reference in a covered signed manifest and return the exact reference count.
pub(in super::super) fn dsig_verify_manifest(
    document: &Document,
    verification: &Verification,
    manifest: NodeHandle,
) -> usize {
    let result = verification
        .verify_manifest_with_crypto(document, manifest, &Fnv)
        .unwrap();
    assert!(result.all_matched(), "every manifest reference must match");
    result.references().len()
}

/// A precompiled XSD enumeration facet with roughly 300 conforming values.
pub(in super::super) fn xsd_enumeration_inputs(
    variety: EnumerationVariety,
    entries: usize,
) -> (Schema, String) {
    let mut schema = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    match variety {
        EnumerationVariety::Atomic => {
            schema.push_str(r#"<xs:simpleType name="Value"><xs:restriction base="xs:integer">"#);
            for i in 0..entries {
                let _ = write!(schema, r#"<xs:enumeration value="{i}"/>"#);
            }
            schema.push_str("</xs:restriction></xs:simpleType>");
        }
        EnumerationVariety::List => {
            schema.push_str(
                r#"<xs:simpleType name="BaseList"><xs:list itemType="xs:integer"/></xs:simpleType>
                   <xs:simpleType name="Value"><xs:restriction base="BaseList">"#,
            );
            for i in 0..entries {
                let _ = write!(schema, r#"<xs:enumeration value="{i} {}"/>"#, i + 1);
            }
            schema.push_str("</xs:restriction></xs:simpleType>");
        }
        EnumerationVariety::Union => {
            schema.push_str(
                r#"<xs:simpleType name="Word"><xs:restriction base="xs:token"><xs:pattern value="v[0-9]+"/></xs:restriction></xs:simpleType>
                   <xs:simpleType name="BaseUnion"><xs:union memberTypes="xs:integer Word"/></xs:simpleType>
                   <xs:simpleType name="Value"><xs:restriction base="BaseUnion">"#,
            );
            for i in 0..entries {
                let value = if i % 2 == 0 {
                    i.to_string()
                } else {
                    format!("v{i}")
                };
                let _ = write!(schema, r#"<xs:enumeration value="{value}"/>"#);
            }
            schema.push_str("</xs:restriction></xs:simpleType>");
        }
    }
    schema.push_str(
        r#"<xs:element name="rows"><xs:complexType><xs:sequence>
             <xs:element name="row" type="Value" maxOccurs="unbounded"/>
           </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut instance = String::from("<rows>");
    for i in 0..300 {
        let entry = i % entries;
        match variety {
            EnumerationVariety::Atomic => {
                let _ = write!(instance, "<row>+{entry:04}</row>");
            }
            EnumerationVariety::List => {
                let _ = write!(instance, "<row>+{entry:04} +{:04}</row>", entry + 1);
            }
            EnumerationVariety::Union => {
                let value = if entry.is_multiple_of(2) {
                    format!("+{entry:04}")
                } else {
                    format!("v{entry}")
                };
                let _ = write!(instance, "<row>{value}</row>");
            }
        }
    }
    instance.push_str("</rows>");
    (
        Document::parse(StringEventReader::from_str(&schema))
            .map_err(xsd::CompilationError::from)
            .and_then(Schema::compile)
            .map(complete_without_references)
            .unwrap(),
        instance,
    )
}

/// A precompiled flat or nested `xs:all` open-content schema.
pub(in super::super) fn xsd_open_content_inputs(nested: bool, rows: usize) -> (Schema, String) {
    let model = if nested {
        r#"<xs:group name="Pair"><xs:all>
             <xs:element name="a" type="xs:integer"/>
             <xs:element name="b" type="xs:string"/>
           </xs:all></xs:group>
           <xs:complexType name="Row">
             <xs:openContent mode="interleave"><xs:any processContents="skip"/></xs:openContent>
             <xs:all><xs:group ref="Pair"/><xs:element name="c" type="xs:integer"/></xs:all>
           </xs:complexType>"#
    } else {
        r#"<xs:complexType name="Row">
             <xs:openContent mode="interleave"><xs:any processContents="skip"/></xs:openContent>
             <xs:all>
               <xs:element name="a" type="xs:integer"/>
               <xs:element name="b" type="xs:string"/>
               <xs:element name="c" type="xs:integer"/>
             </xs:all>
           </xs:complexType>"#
    };
    let schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
           {model}
           <xs:element name="rows"><xs:complexType><xs:sequence>
             <xs:element name="row" type="Row" maxOccurs="unbounded"/>
           </xs:sequence></xs:complexType></xs:element></xs:schema>"#
    );
    let mut instance = String::from("<rows>");
    for i in 0..rows {
        let _ = write!(
            instance,
            "<row><a>{i}</a><open/><b>v{i}</b><tail/><c>{i}</c></row>"
        );
    }
    instance.push_str("</rows>");
    (
        Document::parse(StringEventReader::from_str(&schema))
            .map_err(xsd::CompilationError::from)
            .and_then(Schema::compile)
            .map(complete_without_references)
            .unwrap(),
        instance,
    )
}

/// A precompiled depth-`depth` two-member nested union and one rejecting value.
pub(in super::super) fn xsd_nested_union_inputs(depth: usize) -> (Schema, String) {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
           <xs:simpleType name="u0"><xs:restriction base="xs:int"/></xs:simpleType>"#,
    );
    for level in 1..=depth {
        let _ = write!(
            schema,
            r#"<xs:simpleType name="u{level}"><xs:union memberTypes="u{} u{}"/></xs:simpleType>"#,
            level - 1,
            level - 1
        );
    }
    let _ = write!(
        schema,
        r#"<xs:element name="v" type="u{depth}"/></xs:schema>"#
    );
    (
        Document::parse(StringEventReader::from_str(&schema))
            .map_err(xsd::CompilationError::from)
            .and_then(Schema::compile)
            .map(complete_without_references)
            .unwrap(),
        "<v>not-an-int</v>".to_string(),
    )
}

/// A precompiled simple type with `assertions` `XPath` assertions over `values` elements.
pub(in super::super) fn xsd_simple_assertion_inputs(
    values: usize,
    assertions: usize,
) -> (Schema, String) {
    let tests = ["$value &gt;= 0", "$value mod 2 = 0", "$value &lt; 1000000"];
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
           <xs:simpleType name="Checked"><xs:restriction base="xs:integer">"#,
    );
    for test in tests.iter().take(assertions) {
        let _ = write!(schema, r#"<xs:assertion test="{test}"/>"#);
    }
    schema.push_str(
        r#"</xs:restriction></xs:simpleType>
           <xs:element name="rows"><xs:complexType><xs:sequence>
             <xs:element name="row" type="Checked" maxOccurs="unbounded"/>
           </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut instance = String::from("<rows>");
    for i in 0..values {
        let _ = write!(instance, "<row>{}</row>", i * 2);
    }
    instance.push_str("</rows>");
    (
        Document::parse(StringEventReader::from_str(&schema))
            .map_err(xsd::CompilationError::from)
            .and_then(Schema::compile)
            .map(complete_without_references)
            .unwrap(),
        instance,
    )
}

/// Validate a control value that is valid as an integer but fails the even-number assertion.
pub(in super::super) fn xsd_simple_assertion_control_errors(schema: &Schema) -> Vec<String> {
    schema
        .validate(
            &Document::parse(StringEventReader::from_str("<rows><row>3</row></rows>"))
                .expect("instance XML must parse"),
        )
        .expect("assessment completed")
        .into_result()
        .expect_err("the odd control value must fail its simple-type assertion")
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// Validate a conforming precompiled XSD input.
pub(in super::super) fn xsd_validate_precompiled(schema: &Schema, instance: &str) -> bool {
    schema
        .validate(
            &Document::parse(StringEventReader::from_str(instance))
                .expect("instance XML must parse"),
        )
        .expect("assessment completed")
        .into_result()
        .is_ok()
}

/// Validate a deliberately rejecting precompiled XSD input.
pub(in super::super) fn xsd_reject_precompiled(schema: &Schema, instance: &str) -> bool {
    schema
        .validate(
            &Document::parse(StringEventReader::from_str(instance))
                .expect("instance XML must parse"),
        )
        .expect("assessment completed")
        .into_result()
        .is_err()
}

#[path = "../../../../tests/c14n/support/collected.rs"]
pub(crate) mod c14n_collected;
use c14n_collected::CollectCanonicalization as _;
