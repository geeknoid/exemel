//! Adapters for capability competitors used by both benchmark suites.

#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "benchmark adapters use trusted fixtures"
)]
#![allow(
    dead_code,
    reason = "several targets compile this module, and not every target triggers the lint"
)]

use std::rc::Rc;
use std::sync::Arc;

use fastxml::schema::{Schema as FastSchema, Validator as FastValidator};
use fastxml::xpath::{Expr as FastXPath, XPathEvaluator};
use fastxml::{Parser as FastParser, XmlDocument};
use sxd_document::Package;
use sxd_xpath::{Context as SxdContext, Factory as SxdFactory, XPath as SxdXPath};
use xrust::item::{Item as XrustItem, Node, SequenceTrait};
use xrust::parser::ParseError;
use xrust::parser::xml::parse as xrust_parse_xml;
use xrust::transform::Transform as XrustTransform;
use xrust::transform::context::{Context as XrustContext, ContextBuilder, StaticContextBuilder};
use xrust::transform::external::External;
use xrust::trees::smite::RNode;
use xrust::xdmerror::{Error as XrustError, ErrorKind as XrustErrorKind};

fn reject_external_xrust(_: &External) -> Result<Vec<XrustItem<RNode>>, XrustError> {
    Err(XrustError::new(
        XrustErrorKind::NotImplemented,
        "external resources are not supported by this benchmark",
    ))
}

pub(super) fn compile_xsd_fastxml(schema: &str) -> Arc<FastSchema> {
    Arc::new(FastSchema::from_xsd(schema).unwrap())
}

pub(super) fn validate_xsd_fastxml(schema: &Arc<FastSchema>, instance: &str) -> bool {
    FastValidator::from(instance)
        .schema(Arc::clone(schema))
        .run()
        .unwrap()
        .is_valid()
}

pub(super) fn validate_dtd_oxixml(xml: &str) -> bool {
    oxixml_dtd::validate_str(xml).unwrap().is_valid()
}

pub(super) fn parse_xpath_fastxml(expression: &str) -> FastXPath {
    fastxml::xpath::parse_xpath(expression).unwrap()
}

pub(super) fn parse_document_fastxml(xml: &str) -> XmlDocument {
    FastParser::from(xml).parse().unwrap()
}

pub(super) fn evaluate_xpath_fastxml(document: &XmlDocument, expression: &FastXPath) -> usize {
    XPathEvaluator::new(document)
        .evaluate_expr(expression)
        .unwrap()
        .into_nodes()
        .len()
}

pub(super) fn parse_document_sxd(xml: &str) -> Package {
    sxd_document::parser::parse(xml).unwrap()
}

pub(super) fn compile_xpath_sxd(expression: &str) -> SxdXPath {
    SxdFactory::new()
        .build(expression)
        .unwrap()
        .expect("benchmark XPath is not empty")
}

pub(super) fn evaluate_xpath_sxd(package: &Package, expression: &SxdXPath) -> usize {
    let value = expression
        .evaluate(&SxdContext::new(), package.as_document().root())
        .unwrap();
    match value {
        sxd_xpath::Value::Nodeset(nodes) => nodes.size(),
        other => panic!("benchmark XPath returned {other:?}, expected a node-set"),
    }
}

pub(super) fn parse_document_xrust(xml: &str) -> RNode {
    let document = RNode::new_document();
    xrust_parse_xml(
        Rc::clone(&document),
        xml,
        Some(|_: &_| {
            Err(ParseError::MissingNameSpace {
                prefix: None,
                nsuri: None,
                message: None,
            })
        }),
    )
    .unwrap();
    document
}

pub(super) fn compile_xpath_xrust(expression: &str) -> XrustTransform<RNode> {
    xrust::parser::xpath::parse(expression, None, None).unwrap()
}

pub(super) fn evaluate_xpath_xrust(document: &RNode, expression: &XrustTransform<RNode>) -> usize {
    let context = ContextBuilder::new()
        .context(vec![XrustItem::Node(Rc::clone(document))])
        .build();
    let mut static_context = StaticContextBuilder::new()
        .message(|_| Ok(()))
        .external(reject_external_xrust)
        .parser(|xml| Ok(parse_document_xrust(xml)))
        .build();
    context
        .dispatch(&mut static_context, expression)
        .unwrap()
        .len()
}

pub(super) fn compile_xslt_xrust(stylesheet: &str) -> XrustContext<RNode> {
    xrust::xslt::from_document(
        parse_document_xrust(stylesheet),
        None,
        |xml| Ok(parse_document_xrust(xml)),
        reject_external_xrust,
    )
    .unwrap()
}

pub(super) fn transform_xslt_xrust(stylesheet: &XrustContext<RNode>, source: &str) -> usize {
    transform_xslt_xrust_output(stylesheet, source).len()
}

pub(super) fn transform_xslt_xrust_output(
    stylesheet: &XrustContext<RNode>,
    source: &str,
) -> String {
    let mut context = stylesheet.clone();
    context.context(vec![XrustItem::Node(parse_document_xrust(source))], 0);
    context.result_document(RNode::new_document());
    let mut static_context = StaticContextBuilder::new()
        .message(|_| Ok(()))
        .external(reject_external_xrust)
        .parser(|xml| Ok(parse_document_xrust(xml)))
        .build();
    context.evaluate(&mut static_context).unwrap().to_xml()
}
