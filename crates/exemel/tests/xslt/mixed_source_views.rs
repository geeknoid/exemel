#![expect(clippy::unwrap_used, reason = "nonempty source fixtures")]

use crate::xslt_collected::CollectTransform as _;
use exemel::dom::{
    Document, Navigator, NodeAccessError, NodeHandle, NodeProvider, NodeRef, SourceDocument,
};
use exemel::stream::adapters::StringEventReader;
use exemel::{model::ExpandedName, model::NodeKind, model::QName};
use std::borrow::Cow;
use std::cmp::Ordering;

struct MixedSource {
    first: Document,
    second: Document,
    first_element: NodeHandle,
    second_element: NodeHandle,
}

impl MixedSource {
    fn backing(
        &self,
        handle: NodeHandle,
    ) -> Result<NodeRef<'_, dyn Navigator + '_>, NodeAccessError> {
        Navigator::resolve(&self.first, handle)
            .or_else(|_| Navigator::resolve(&self.second, handle))
    }
}

macro_rules! value {
    ($($name:ident -> $result:ty;)*) => {$(
        fn $name(&self, node: NodeHandle) -> Result<$result, NodeAccessError> {
            Ok(self.backing(node)?.$name())
        }
    )*};
}

macro_rules! empty_link {
    ($($name:ident;)*) => {$(
        fn $name(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
            self.backing(node)?;
            Ok(None)
        }
    )*};
}

impl NodeProvider for MixedSource {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        for document in [&self.first, &self.second] {
            visitor(document.root().as_node().handle());
            for node in document.root().as_node().descendants() {
                visitor(node.handle());
            }
        }
    }
    fn root_handle(&self) -> NodeHandle {
        self.first.root().as_node().handle()
    }
    fn parent(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.backing(node)?;
        Ok((node == self.first_element || node == self.second_element).then(|| self.root_handle()))
    }
    fn first_child(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.backing(node)?;
        Ok((node == self.root_handle()).then_some(self.first_element))
    }
    fn next_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.backing(node)?;
        Ok((node == self.first_element).then_some(self.second_element))
    }
    fn prev_sibling(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
        self.backing(node)?;
        Ok((node == self.second_element).then_some(self.first_element))
    }
    empty_link! {
        first_attribute;
        next_attribute;
        first_namespace;
        next_namespace;
    }
    fn document_order(&self, a: NodeHandle, b: NodeHandle) -> Result<Ordering, NodeAccessError> {
        self.backing(a)?;
        self.backing(b)?;
        let rank = |node| {
            if node == self.root_handle() {
                0
            } else if node == self.first_element {
                1
            } else if node == self.second_element {
                2
            } else {
                3
            }
        };
        Ok(rank(a).cmp(&rank(b)))
    }
    value! {
        kind -> NodeKind;
        expanded_name -> Option<ExpandedName<'_>>;
        qname -> Option<QName<'_>>;
        string_value -> Cow<'_, str>;
        pi_target -> Option<&str>;
        namespace_node_name -> Option<&str>;
        namespace_binding -> Option<(Option<&str>, &str)>;
    }
}

#[test]
fn numbering_distinguishes_siblings_from_different_handle_domains() -> exemel::Result<()> {
    let first = Document::parse(StringEventReader::from_str("<a/>"))?;
    let second = Document::parse(StringEventReader::from_str("<a/>"))?;
    let first_element = first.root().as_node().first_child().unwrap().handle();
    let second_element = second.root().as_node().first_child().unwrap().handle();
    assert_ne!(first_element, second_element);
    assert_eq!(
        first.resolve(first_element).unwrap().qname(),
        second.resolve(second_element).unwrap().qname()
    );
    let source = SourceDocument::new(MixedSource {
        first,
        second,
        first_element,
        second_element,
    })?;
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output omit-xml-declaration="yes"/>
          <xsl:template match="/"><out><xsl:for-each select="a"><xsl:number/></xsl:for-each></out></xsl:template>
        </xsl:stylesheet>"#,
    )?;
    assert_eq!(
        sheet.collect_transform(&source)?.into_output(),
        "<out>12</out>"
    );
    Ok(())
}
