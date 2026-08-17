use crate::XmlName;
use crate::serialization::*;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
#[cfg(feature = "readwrite-dom")]
use alloc::vec;
use alloc::vec::Vec;
#[cfg(feature = "readwrite-dom")]
use core::iter;
use core::mem;

macro_rules! parse {
    ($xml:expr, $doc:ident, $root:ident) => {
        let $doc = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str($xml),
        )
        .expect("well-formed fixture");
        let $root = $doc.document_element().expect("root");
    };
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn zero_campaign_dom_capacity_failures_reach_each_nested_append_operation() {
    use alloc::collections::BTreeMap;

    fn fail(value: &impl ToXmlElement, quota: usize) -> crate::dom::Document {
        let mut document = crate::dom::Document::new().expect("document");
        document.limit_campaign_nodes(quota);
        let mut context = Context::new(Limits::default());
        let error = value
            .append_xml_element_with_context(
                &mut document.root_mut().into_node(),
                XmlName::new("root"),
                &mut context,
            )
            .expect_err("the specified nested allocation exceeds the node quota");
        assert!(matches!(error.cause(), Error::Node(_)), "{error}");
        assert_eq!(context.depth(), 0);
        document
    }

    let map = AttributeMap::new(BTreeMap::from([("key", "value")]));
    let document = fail(&map, 3);
    let root = document.document_element().expect("map root was admitted");
    assert!(root.as_node().child_elements().next().is_none());
    let document = fail(&map, 4);
    let entry = document
        .document_element()
        .expect("map root")
        .as_node()
        .child_elements()
        .next()
        .expect("entry was admitted before its key attribute");
    assert_eq!(entry.local_name(), "entry");
    assert_eq!(entry.attributes().count(), 0);

    let document = fail(&Scalar::new("value"), 3);
    assert!(
        document
            .document_element()
            .expect("scalar root was admitted before set_text")
            .as_node()
            .first_child()
            .is_none()
    );

    for content in [
        Content::Text(String::from("text")),
        Content::CData(String::from("cdata")),
    ] {
        let document = fail(&MixedContent::<()>::new(vec![content]), 3);
        assert!(
            document
                .document_element()
                .expect("mixed root was admitted before the character-data append")
                .as_node()
                .first_child()
                .is_none()
        );
    }
    let buffered = BufferedElement::from_xml_str("<r/>").expect("captured root");
    let document = fail(&buffered, 2);
    assert!(document.document_element().is_none());

    let mut document = crate::dom::Document::new().expect("document");
    document.limit_campaign_nodes(4);
    BufferedElement::from_xml_str("<r></r>")
        .expect("captured empty element")
        .append_xml_element_with_context(
            &mut document.root_mut().into_node(),
            XmlName::new("root"),
            &mut Context::new(Limits::default()),
        )
        .expect("the root itself fits without character data");
    for xml in ["<r>text</r>", "<r><![CDATA[cdata]]></r>"] {
        let buffered = BufferedElement::from_xml_str(xml).expect("captured element");
        fail(&buffered, 4);
    }
}

#[cfg(all(feature = "readwrite-dom", feature = "std"))]
#[test]
fn zero_campaign_document_conversion_propagates_identity_exhaustion() {
    let error = crate::dom::DocTag::with_identity_exhausted(|| {
        1_u8.to_xml_document_with_limits(XmlName::new("root"), Limits::default())
    })
    .expect_err("creating the document must return identity exhaustion");
    assert!(
        matches!(
            error.cause(),
            Error::Node(crate::dom::NodeAccessError::CapacityExceeded {
                resource: "document identity",
            })
        ),
        "{error:?}",
    );
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn zero_campaign_attribute_entries_pass_their_cleared_namespace_to_nested_writers() {
    use alloc::collections::BTreeMap;

    struct Value(&'static str);

    impl ToXmlElement for Value {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut crate::dom::NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<crate::dom::ElementMut<'a>, Error> {
            self.0
                .append_xml_element_with_context(parent, name, context)
        }

        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            assert!(!context.has_default_namespace());
            self.0.write_xml_element_with_context(name, out, context)
        }
    }

    for namespace in [None, Some("urn:map")] {
        let value = AttributeMap::new(BTreeMap::from([("a", Value("a")), ("b", Value("b"))]));
        let mut context = Context::new(Limits::default());
        context.replace_default_namespace(true);
        let mut out = String::new();
        value
            .write_xml_element_with_context(
                XmlName {
                    local: "map",
                    namespace,
                    prefix: None,
                },
                &mut out,
                &mut context,
            )
            .expect("nested values inherit the entry namespace, not the map namespace");
        assert!(context.has_default_namespace());
        assert_eq!(context.depth(), 0);
        parse!(&out, document, root);
        assert_eq!(root.namespace_uri(), namespace);
        assert_eq!(root.as_node().child_elements().count(), 2);
        for entry in root.as_node().child_elements() {
            assert_eq!(entry.namespace_uri(), None);
            assert_eq!(
                entry.as_node().string_value(),
                entry.attribute("key").expect("entry key"),
            );
        }
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn zero_campaign_tag_marking_propagates_text_and_attribute_allocation_failures() {
    use crate::serialization::tagged::dom;

    for (child, quota) in [(true, 4), (false, 3)] {
        let mut document = crate::dom::Document::new().expect("document");
        let root = document.append_element("root").expect("root").handle();
        document.limit_campaign_nodes(quota);
        let mut root = document.edit_element(root).expect("root");
        let error = dom::mark(
            &mut root,
            "kind",
            "value",
            child,
            &mut Context::new(Limits::default()),
        )
        .expect_err("the tag text or attribute cannot fit");
        assert!(matches!(error.cause(), Error::Node(_)), "{error}");
        if child {
            let tag = root
                .as_ref()
                .as_node()
                .child_elements()
                .next()
                .expect("the tag element was admitted before its text");
            assert_eq!(tag.local_name(), "kind");
            assert!(tag.as_node().first_child().is_none());
        } else {
            assert_eq!(root.as_ref().attributes().count(), 0);
        }
    }
}

#[test]
fn campaign_unit_dom_distinguishes_nil_other_attributes_text_and_comments_and_restores_depth() {
    for (xml, expected) in [
        ("<v/>", Ok(())),
        ("<v><![CDATA[]]></v>", Ok(())),
        ("<v><!--nonempty--><?p data?></v>", Ok(())),
        (
            "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='false'/>",
            Ok(()),
        ),
        (
            "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:other='false'/>",
            Err("unit requires an empty element"),
        ),
        ("<v nil='false'/>", Err("unit requires an empty element")),
        ("<v> </v>", Err("unit requires an empty element")),
        ("<v><child/></v>", Err("unit requires an empty element")),
        (
            "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'/>",
            Err("null is not allowed for a required value"),
        ),
    ] {
        parse!(xml, doc, root);
        let mut context = Context::new(Limits::default());
        context.enter_element().expect("ancestor");
        let result = <()>::from_xml_element_with_context(root, &mut context);
        assert_eq!(context.depth(), 1, "{xml}");
        assert_eq!(
            result.map_err(|error| error.to_string()),
            expected.map_err(String::from),
            "{xml}"
        );
    }
    parse!("<v/>", doc, root);
    <()>::from_xml_element_with_context(root, &mut Context::new(Limits::default().with_depth(0)))
        .expect_err("root exceeds depth");
}

#[test]
fn campaign_enum_dom_policy_and_structure_errors_are_exact_and_bounded() {
    use crate::serialization::enum_support;
    for (xml, expected) in [
        ("<v/>", "missing enum variant"),
        ("<v> x <chosen/></v>", "unexpected enum text"),
        ("<v><a/><b/></v>", "expected exactly one enum variant child"),
    ] {
        parse!(xml, doc, root);
        assert_eq!(
            enum_support::read_with_policy(
                root,
                &mut Context::new(Limits::default()),
                true,
                |_, _| Ok(())
            )
            .expect_err("invalid enum wrapper")
            .to_string(),
            expected
        );
    }
    parse!(
        "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:other='false'><chosen/></v>",
        doc,
        root
    );
    assert!(
        matches!(enum_support::read_with_policy(root, &mut Context::new(Limits::default()), true, |_, _| Ok(())),
        Err(Error::UnknownField(name)) if name == "other")
    );
    parse!("<v> <chosen/></v>", doc, root);
    enum_support::read_with_policy(
        root,
        &mut Context::new(Limits::default().with_scalar_bytes(0)),
        false,
        |_, _| Ok(()),
    )
    .expect_err("whitespace still consumes scalar budget");
}

#[test]
fn campaign_dom_scalar_and_nil_rejections_preserve_their_diagnostics() {
    use crate::serialization::derive_support::dom;
    for xml in ["<v><child/></v>", "<v>text<child/></v>"] {
        parse!(xml, doc, root);
        assert_eq!(
            String::from_xml_element_with_context(root, &mut Context::new(Limits::default()))
                .expect_err("scalar child")
                .to_string(),
            "scalar element contains child elements"
        );
        assert_eq!(
            String::from_xml_element_borrowed_with_context(
                root,
                &mut Context::new(Limits::default())
            )
            .expect_err("borrowed scalar child")
            .to_string(),
            "scalar element contains child elements"
        );
    }
    for xml in [
        "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'> </v>",
        "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'><child/></v>",
    ] {
        parse!(xml, doc, root);
        assert_eq!(
            dom::nil_with_context(root, &Context::new(Limits::default()))
                .expect_err("nil has content")
                .to_string(),
            "null element contains value content"
        );
    }
    parse!(
        "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'/>",
        doc,
        root
    );
    String::from_xml_element_borrowed_with_context(root, &mut Context::new(Limits::default()))
        .expect_err("required borrowed scalar rejects nil");
}

#[test]
fn campaign_descendant_text_visits_inner_siblings_before_ancestor_siblings() {
    parse!(
        "<v><a><b>first</b><c>second</c></a><d>last</d></v>",
        doc,
        root
    );
    let text = crate::serialization::derive_support::dom::string_value_cow(
        root,
        &Context::new(Limits::default()),
    )
    .expect("all descendant text");
    assert_eq!(text, "firstsecondlast");
}

#[test]
fn campaign_dom_sequence_and_map_entries_reject_namespaced_names_and_mixed_whitespace() {
    use crate::serialization::{map, sequence};
    for (xml, expected) in [
        (
            "<v><item xmlns='urn:other'/></v>",
            "[0]: unexpected sequence item name",
        ),
        ("<v> x </v>", "[0]: unexpected sequence content"),
    ] {
        parse!(xml, doc, root);
        assert_eq!(
            sequence::element::read::<Vec<String>, _>(
                root,
                XmlName::new("item"),
                &mut Context::new(Limits::default())
            )
            .expect_err("invalid sequence")
            .to_string(),
            expected
        );
    }
    parse!("<v/>", doc, root);
    sequence::element::read::<Vec<String>, _>(
        root,
        XmlName::new("item"),
        &mut Context::new(Limits::default().with_depth(0)),
    )
    .expect_err("sequence root depth");
    for (xml, expected) in [
        (
            "<entry><other/></entry>",
            "map entry requires key and value children",
        ),
        (
            "<entry><key xmlns='urn:other'/></entry>",
            "map entry requires key and value children",
        ),
        ("<entry> x </entry>", "unexpected map entry content"),
    ] {
        parse!(xml, doc, root);
        assert_eq!(
            map::element::children(root, &mut Context::new(Limits::default()))
                .expect_err("invalid map entry")
                .to_string(),
            expected
        );
    }
}

#[test]
fn campaign_tagged_dom_discriminator_and_unit_payloads_check_each_field_category() {
    use crate::serialization::tagged::dom;
    for (xml, expected) in [
        (
            "<v><kind>a</kind><kind>b</kind></v>",
            "duplicate field 'kind'",
        ),
        (
            "<v><kind><nested/></kind></v>",
            "enum tag must contain only text",
        ),
    ] {
        parse!(xml, doc, root);
        assert_eq!(
            dom::discriminator(
                root,
                "kind",
                true,
                true,
                0,
                &Context::new(Limits::default())
            )
            .expect_err("invalid discriminator")
            .to_string(),
            expected
        );
    }
    for (xml, child, accepted) in [
        ("<v kind='a'/>", false, true),
        ("<v><kind>a</kind></v>", true, true),
        ("<v xmlns:p='urn:p'><p:kind>a</p:kind></v>", true, false),
        ("<v kind='a' other='x'/>", false, false),
        ("<v xmlns:p='urn:p' p:kind='a'/>", false, false),
        ("<v kind='a'/>", true, false),
        ("<v><kind>a</kind></v>", false, false),
        ("<v><other/></v>", true, false),
        ("<v> </v>", true, false),
    ] {
        parse!(xml, doc, root);
        let mut context = Context::new(Limits::default());
        context.enter_element().expect("ancestor");
        let result = dom::unit(root, "kind", child, &mut context);
        assert_eq!(context.depth(), 1);
        assert_eq!(result.is_ok(), accepted, "{xml}");
        if !accepted {
            assert_eq!(
                result.expect_err("invalid unit payload").to_string(),
                "unit requires empty tagged payload"
            );
        }
    }
    parse!("<v> </v>", doc, root);
    dom::unit(
        root,
        "kind",
        true,
        &mut Context::new(Limits::default().with_scalar_bytes(0)),
    )
    .expect_err("direct unit text is bounded");
}

#[test]
fn campaign_map_dom_entry_depth_and_nil_are_checked_before_payload_fields() {
    parse!(
        "<v><entry><key>a</key><value>b</value></entry></v>",
        doc,
        root
    );
    BTreeMap::<String, String>::from_xml_element_with_context(
        root,
        &mut Context::new(Limits::default().with_depth(1)),
    )
    .expect_err("map entry exceeds depth");
    parse!(
        "<v><entry xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'/></v>",
        doc,
        root
    );
    AttributeMap::<BTreeMap<String, String>>::from_xml_element_with_context(
        root,
        &mut Context::new(Limits::default()),
    )
    .expect_err("attribute map entry rejects nil");
}

#[test]
fn campaign_borrowed_dom_sequences_propagate_root_depth_errors() {
    parse!("<v/>", doc, root);
    Vec::<String>::from_xml_element_borrowed_with_context(
        root,
        &mut Context::new(Limits::default().with_depth(0)),
    )
    .expect_err("borrowed sequence depth");
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_nil_dom_append_formats_the_nil_value_under_the_scalar_limit() {
    let mut doc = crate::dom::Document::new().expect("document");
    None::<String>
        .append_xml_element_with_context(
            &mut doc.root_mut().into_node(),
            XmlName::new("v"),
            &mut Context::new(Limits::default().with_scalar_bytes(3)),
        )
        .expect_err("four-byte nil text exceeds scalar limit");
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_nil_writer_declares_xsi_even_when_the_root_uses_another_prefix_for_xsi_namespace() {
    let mut out = String::new();
    None::<String>
        .write_xml_element_with_context(
            XmlName {
                local: "v",
                namespace: Some("http://www.w3.org/2001/XMLSchema-instance"),
                prefix: Some("p"),
            },
            &mut out,
            &mut Context::new(Limits::default()),
        )
        .expect("nil output");
    assert!(
        out.contains(" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\""),
        "{out}"
    );
    parse!(&out, doc, root);
    assert_eq!(
        root.attribute_ns(Some("http://www.w3.org/2001/XMLSchema-instance"), "nil")
            .as_deref(),
        Some("true")
    );
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_prefixed_roots_do_not_activate_an_unrelated_default_namespace() {
    let name = XmlName {
        local: "v",
        namespace: Some("urn:p"),
        prefix: Some("p"),
    };
    let mut context = Context::new(Limits::default());
    assert!(!context.replace_element_namespace(name));
    assert!(!context.has_default_namespace());
    let mut out = String::new();
    vec![String::from("x")]
        .write_xml_element_with_context(name, &mut out, &mut context)
        .expect("prefixed sequence");
    parse!(&out, doc, root);
    assert_eq!(root.namespace_uri(), Some("urn:p"));
    let item = root.as_node().child_elements().next().expect("item");
    assert_eq!(item.local_name(), "item");
    assert_eq!(item.namespace_uri(), None);
    assert_eq!(item.as_node().string_value(), "x");
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_dom_writers_validate_names_depth_and_restore_context_after_success() {
    use alloc::collections::BTreeMap;
    fn check(value: &impl ToXmlElement) {
        for (name, maximum) in [(XmlName::new("not:a:name"), 8), (XmlName::new("v"), 0)] {
            let mut context = Context::new(Limits::default().with_depth(maximum));
            value
                .write_xml_element_with_context(name, &mut String::new(), &mut context)
                .expect_err("invalid name or exhausted depth");
            assert_eq!(context.depth(), 0);
            let mut doc = crate::dom::Document::new().expect("document");
            value
                .append_xml_element_with_context(
                    &mut doc.root_mut().into_node(),
                    name,
                    &mut context,
                )
                .expect_err("invalid appended name or exhausted depth");
            assert_eq!(context.depth(), 0);
        }
        let namespaced = XmlName {
            local: "v",
            namespace: Some("urn:long"),
            prefix: Some("p"),
        };
        value
            .write_xml_element_with_context(
                namespaced,
                &mut String::new(),
                &mut Context::new(Limits::default().with_scalar_bytes(0)),
            )
            .expect_err("namespace output exceeds scalar budget");
        let mut context = Context::new(Limits::default());
        context.enter_element().expect("ancestor");
        let mut text = String::new();
        value
            .write_xml_element_with_context(XmlName::new("v"), &mut text, &mut context)
            .expect("write");
        assert_eq!(context.depth(), 1);
        let mut doc = crate::dom::Document::new().expect("document");
        value
            .append_xml_element_with_context(
                &mut doc.root_mut().into_node(),
                XmlName::new("v"),
                &mut context,
            )
            .expect("append");
        assert_eq!(context.depth(), 1);
    }
    check(&());
    check(&String::from("text"));
    check(&None::<String>);
    check(&vec![String::from("item")]);
    check(&(String::from("one"), String::from("two")));
    check(&BTreeMap::from([(
        String::from("key"),
        String::from("value"),
    )]));
    check(&AttributeMap::new(BTreeMap::from([(
        String::from("key"),
        String::from("value"),
    )])));
    check(&MixedContent::<String>::new(vec![Content::Text(
        String::from("text"),
    )]));
    check(&Hex(vec![0xab_u8]));
    check(&crate::serialization::map::Entry {
        key: String::from("alpha"),
        value: String::from("one"),
    });
    check(&BufferedElement::from_xml_str("<v>text</v>").expect("captured value"));
    crate::serialization::sequence::element::write_with(
        iter::empty::<()>(),
        XmlName::new("v"),
        XmlName::new("bad:name"),
        &mut String::new(),
        &mut Context::new(Limits::default()),
        |(), _, _, _| Ok(()),
    )
    .expect_err("invalid sequence item name");
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_default_dom_backend_preserves_mapping_visible_metadata() {
    use crate::dom::{ElementRef, Navigator, NavigatorExt as _};
    use crate::stream::{ReaderOptions, adapters::StringEventReader};

    #[derive(Debug, PartialEq, Eq)]
    struct Metadata {
        declaration: Option<crate::Declaration>,
        base_uri: Option<String>,
        unparsed: Option<String>,
        id_element: Option<String>,
        declared_ids: Vec<(Option<String>, String)>,
        nodes: Vec<(crate::NodeKind, Option<String>, String, Option<String>)>,
    }

    impl FromXmlElement for Metadata {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            _context: &mut Context,
        ) -> Result<Self, Error> {
            let doc = elem.as_node().document();
            let mut declared_ids = Vec::new();
            doc.for_each_declared_id_attribute(&mut |name| {
                declared_ids.push((name.namespace.map(String::from), String::from(name.local)));
            });
            Ok(Self {
                declaration: doc.declaration().cloned(),
                base_uri: doc.base_uri().map(String::from),
                unparsed: doc.unparsed_entity_uri("logo").map(String::from),
                id_element: doc
                    .element_by_id("item42")
                    .map(|elem| String::from(elem.local_name())),
                declared_ids,
                nodes: doc
                    .root()
                    .descendants()
                    .map(|node| {
                        (
                            node.kind(),
                            node.namespace_uri().map(String::from),
                            node.string_value().into_owned(),
                            node.entity_origin().map(String::from),
                        )
                    })
                    .collect(),
            })
        }
    }

    let fixtures = [
        "<r a='value'>text<child/></r>",
        "<p:r xmlns:p='urn:r' p:a='value'><child xmlns='urn:c'/></p:r>",
        "<?xml version='1.0' standalone='yes'?><!DOCTYPE r [\
            <!ELEMENT r (#PCDATA)>\
            <!ATTLIST r code ID #IMPLIED>\
            <!ENTITY word 'expanded'>\
            <!NOTATION gif SYSTEM 'image/gif'>\
            <!ENTITY logo SYSTEM 'logo.gif' NDATA gif>\
        ]><r code='item42'>&word;</r>",
    ];
    for (index, xml) in fixtures.into_iter().enumerate() {
        let actual = Metadata::from_xml_with_reader_options(
            xml,
            &ReaderOptions::default(),
            Limits::default(),
        )
        .expect("default backend");
        let generic = crate::dom::Document::parse(StringEventReader::from_str_with_options(
            xml,
            &ReaderOptions::default(),
        ))
        .expect("generic backend");
        let expected =
            Metadata::from_xml_element(generic.document_element().expect("root")).expect("mapping");
        assert_eq!(actual, expected);
        assert_eq!(actual.base_uri, None);
        assert!(actual.nodes.iter().all(|node| node.3.is_none()));
        if index == 2 {
            assert_eq!(actual.id_element.as_deref(), Some("r"));
            assert_eq!(actual.unparsed.as_deref(), Some("logo.gif"));
            assert_eq!(
                actual
                    .declaration
                    .as_ref()
                    .and_then(|declaration| declaration.standalone),
                Some(true)
            );
        }
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_nil_dom_propagates_element_and_attribute_capacity_errors() {
    for node_limit in [2, 3] {
        let mut doc = crate::dom::Document::new().expect("document");
        doc.limit_campaign_nodes(node_limit);
        let mut context = Context::new(Limits::default());
        let error = Option::<String>::None
            .append_xml_element_with_context(
                &mut doc.root_mut().into_node(),
                XmlName::new("v"),
                &mut context,
            )
            .expect_err("bounded DOM must report capacity, not panic");
        assert!(matches!(
            error,
            Error::Node(crate::dom::NodeAccessError::CapacityExceeded { .. })
        ));
        assert_eq!(context.depth(), 0);
        assert_eq!(doc.document_element().is_some(), node_limit == 3);
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_buffer_dom_append_preserves_adjacent_character_node_boundaries() {
    let mut source = crate::dom::Document::new().expect("source");
    let cdata = source.create_cdata("left").expect("CDATA").handle();
    {
        let mut root = source.append_element("v").expect("root");
        root.append_child(cdata).expect("append CDATA");
        root.append_text("right").expect("text")
    };
    let captured = BufferedElement::from_xml_element(source.document_element().expect("root"))
        .expect("capture");
    let mut target = crate::dom::Document::new().expect("target");
    captured
        .append_xml_element_with_context(
            &mut target.root_mut().into_node(),
            XmlName::new("copy"),
            &mut Context::new(Limits::default()),
        )
        .expect("append");
    let children: Vec<_> = target
        .document_element()
        .expect("copy")
        .as_node()
        .children()
        .map(|child| (child.kind(), child.string_value().into_owned()))
        .collect();
    assert_eq!(
        children,
        vec![
            (crate::NodeKind::CData, String::from("left")),
            (crate::NodeKind::Text, String::from("right"))
        ]
    );
}

#[test]
fn campaign_buffer_dom_preflights_preserve_the_first_limit_error() {
    let fixtures = [
        (
            String::from("<r/>"),
            Limits::default().with_depth(0).with_buffered_bytes(0),
            Limit::Depth,
        ),
        (
            format!("<r><c a='{}'/></r>", "x".repeat(8192)),
            Limits::default().with_depth(1).with_buffered_bytes(4096),
            Limit::Depth,
        ),
        (
            format!("<r a='{}'/>", "x".repeat(8192)),
            Limits::default()
                .with_buffered_bytes(4096)
                .with_scalar_bytes(1),
            Limit::BufferedBytes,
        ),
        (
            format!("<r a='xx' xmlns:p='{}'/>", "u".repeat(8192)),
            Limits::default()
                .with_buffered_bytes(4096)
                .with_scalar_bytes(1),
            Limit::BufferedBytes,
        ),
        (
            format!("<r>{}<c a='{}'/></r>", "x".repeat(4096), "y".repeat(4097)),
            Limits::default()
                .with_buffered_bytes(7000)
                .with_scalar_bytes(4096),
            Limit::BufferedBytes,
        ),
    ];
    for (xml, limits, expected) in fixtures {
        parse!(&xml, doc, root);
        let mut context = Context::new(limits);
        assert!(
            matches!(
                BufferedElement::from_xml_element_with_context(root, &mut context),
                Err(Error::LimitExceeded { limit, .. }) if limit == expected
            ),
            "expected {expected:?}"
        );
        assert_eq!(context.depth(), 0);
    }
}

#[test]
fn campaign_buffer_dom_exact_namespace_preflight_does_not_mask_scalar_error() {
    parse!("<r xmlns='urn:r' a='xx'/>", doc, root);
    let captured = BufferedElement::from_xml_element(root).expect("reference capture");
    let name = captured.name();
    let end_bytes = mem::size_of::<crate::XmlEvent<'static>>()
        + name.local.len()
        + name.prefix.map_or(0, str::len)
        + name.namespace.map_or(0, str::len);
    let limits = Limits::default()
        .with_buffered_bytes(captured.buffered_bytes() - end_bytes)
        .with_scalar_bytes(1);
    let mut context = Context::new(limits);
    assert!(matches!(
        BufferedElement::from_xml_element_with_context(root, &mut context),
        Err(Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            ..
        })
    ));
    assert_eq!(context.depth(), 0);
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_buffer_dom_depth_checks_only_element_opens_and_bounds_text_on_output() {
    for xml in ["<v/>", "<v>text</v>"] {
        parse!(xml, doc, root);
        let buffer = BufferedElement::from_xml_element_with_context(
            root,
            &mut Context::new(Limits::default().with_depth(1)),
        )
        .expect("one element level");
        assert_eq!(buffer.name().local, "v");
        assert!(matches!(
            buffer.events().next().expect("root event").kind(),
            crate::model::EventKind::StartElement { empty: false, .. }
        ));
    }
    parse!("<v><a/></v>", doc, root);
    BufferedElement::from_xml_element_with_context(
        root,
        &mut Context::new(Limits::default().with_depth(1)),
    )
    .expect_err("nested child depth");
    parse!("<v id='attribute' xmlns:p='urn:p'/>", doc, root);
    let captured = BufferedElement::from_xml_element(root).expect("namespaced buffer");
    let event = captured.events().next().expect("start");
    let crate::model::EventKind::StartElement { namespaces, .. } = event.kind() else {
        unreachable!()
    };
    assert!(
        namespaces
            .iter()
            .any(|binding| binding.prefix == Some("p") && binding.uri == "urn:p")
    );
    BufferedElement::from_xml_element_with_context(
        root,
        &mut Context::new(Limits::default().with_buffered_bytes(
            mem::size_of::<crate::Interner>() + mem::size_of::<crate::XmlEvent<'static>>() + 1,
        )),
    )
    .expect_err("attribute storage preflight");
    let value = BufferedElement::from_xml_str("<v>ab<![CDATA[cd]]></v>").expect("buffer");
    let limits = Limits::default().with_scalar_bytes(3);
    value
        .write_xml_element_with_context(
            XmlName::new("v"),
            &mut String::new(),
            &mut Context::new(limits),
        )
        .expect_err("cumulative direct text output");
    let mut doc = crate::dom::Document::new().expect("document");
    value
        .append_xml_element_with_context(
            &mut doc.root_mut().into_node(),
            XmlName::new("v"),
            &mut Context::new(limits),
        )
        .expect_err("cumulative appended text");
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_captured_fields_dom_enforce_each_output_boundary() {
    use crate::serialization::field_routing::ToXmlElementFields as _;
    let attributes = UnknownAttributes(vec![(
        OwnedName::new(XmlName::new("id")),
        String::from("abc"),
    )]);
    let children = UnknownChildren(vec![
        BufferedElement::from_xml_str("<a/>").expect("first child"),
        BufferedElement::from_xml_str("<b/>").expect("second child"),
    ]);
    for (maximum, accepted) in [(0, false), (1, true)] {
        let limits = Limits::default().with_collection_entries(maximum);
        assert_eq!(
            attributes
                .write_attributes(&mut String::new(), &mut Context::new(limits))
                .is_ok(),
            accepted
        );
        let mut doc = crate::dom::Document::new().expect("document");
        let mut parent = doc.root_mut();
        let mut root = parent.append_element("v").expect("root");
        assert_eq!(
            attributes
                .append_attributes(&mut root, &mut Context::new(limits))
                .is_ok(),
            accepted
        );
    }
    let scalar_limit = Limits::default().with_scalar_bytes(2);
    let mut doc = crate::dom::Document::new().expect("document");
    let mut parent = doc.root_mut();
    let mut root = parent.append_element("v").expect("root");
    attributes
        .append_attributes(&mut root, &mut Context::new(scalar_limit))
        .expect_err("attribute scalar limit");
    for (maximum, accepted) in [(1, false), (2, true)] {
        let limits = Limits::default().with_collection_entries(maximum);
        assert_eq!(
            children
                .write_content(&mut String::new(), &mut Context::new(limits))
                .is_ok(),
            accepted
        );
        assert_eq!(
            children
                .append_content(&mut root, &mut Context::new(limits))
                .is_ok(),
            accepted
        );
    }
    children
        .write_content(
            &mut String::new(),
            &mut Context::new(Limits::default().with_depth(0)),
        )
        .expect_err("child write error");
    let invalid = UnknownAttributes(vec![(
        OwnedName::new(XmlName::new("bad:name")),
        String::from("value"),
    )]);
    invalid
        .write_attributes(&mut String::new(), &mut Context::new(Limits::default()))
        .expect_err("invalid attribute");
    let text = UnknownText(String::from("abc"));
    text.append_content(&mut root, &mut Context::new(scalar_limit))
        .expect_err("text scalar limit");
    text.append_content(
        &mut root,
        &mut Context::new(Limits::default().with_scalar_bytes(3)),
    )
    .expect("exact text scalar limit");
    let invalid_text = UnknownText(String::from("\u{1}"));
    invalid_text
        .write_content(&mut String::new(), &mut Context::new(Limits::default()))
        .expect_err("invalid text");
    let mut full = crate::dom::Document::new().expect("bounded document");
    let root = full.append_element("v").expect("root").handle();
    full.limit_campaign_nodes(3);
    let mut root = full.edit_element(root).expect("existing root");
    attributes
        .append_attributes(&mut root, &mut Context::new(Limits::default()))
        .expect_err("appended attribute propagates DOM capacity");
    text.append_content(&mut root, &mut Context::new(Limits::default()))
        .expect_err("appended text propagates DOM capacity");
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_map_writers_restore_inherited_default_namespace_and_keep_keys() {
    use alloc::collections::BTreeMap;
    fn check(value: &impl ToXmlElement) -> String {
        let mut context = Context::new(Limits::default());
        context.replace_default_namespace(true);
        let mut out = String::new();
        value
            .write_xml_element_with_context(XmlName::new("v"), &mut out, &mut context)
            .expect("write map");
        assert!(context.has_default_namespace());
        out
    }
    let value = BTreeMap::from([(String::from("alpha"), String::from("one"))]);
    let out = check(&value);
    parse!(&out, parsed, root);
    let entry = root.as_node().child_elements().next().expect("entry");
    let key = entry
        .as_node()
        .child_elements()
        .find(|child| child.local_name() == "key")
        .expect("key element");
    assert_eq!(key.namespace_uri(), None);
    assert_eq!(key.as_node().string_value(), "alpha");
    let out = check(&AttributeMap::new(value.clone()));
    assert!(out.contains("key=\"alpha\""), "{out}");
    let mut doc = crate::dom::Document::new().expect("document");
    let mut root = doc.root_mut().into_node();
    let attr = AttributeMap::new(value);
    let appended = attr
        .append_xml_element_with_context(
            &mut root,
            XmlName::new("v"),
            &mut Context::new(Limits::default()),
        )
        .expect("append attribute map");
    let entry = appended
        .as_ref()
        .as_node()
        .child_elements()
        .next()
        .expect("entry");
    assert_eq!(entry.attribute("key").expect("key attribute"), "alpha");
}

#[test]
fn campaign_mixed_dom_counts_children_misc_and_all_direct_text_bytes() {
    for (xml, scalar, entries, accepted) in [
        ("<v><item>x</item></v>", 1, 0, false),
        ("<v><item>x</item></v>", 1, 1, true),
        ("<v><!--abc--></v>", 3, 0, false),
        ("<v><!--abc--></v>", 2, 1, false),
        ("<v><!--abc--></v>", 3, 1, true),
        ("<v><?p ab?></v>", 3, 0, false),
        ("<v><?p ab?></v>", 3, 1, true),
        ("<v>ab<!--x-->cd</v>", 3, 8, false),
        ("<v>ab<![CDATA[cd]]></v>", 3, 8, false),
        ("<v>ab<![CDATA[cd]]></v>", 4, 8, true),
    ] {
        parse!(xml, doc, root);
        let limits = Limits::default()
            .with_scalar_bytes(scalar)
            .with_collection_entries(entries);
        assert_eq!(
            MixedContent::<String, PreserveContent>::from_xml_element_with_context(
                root,
                &mut Context::new(limits)
            )
            .is_ok(),
            accepted,
            "{xml}, scalar={scalar}, entries={entries}"
        );
    }
    parse!(
        "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'/>",
        doc,
        root
    );
    MixedContent::<String>::from_xml_element_with_context(
        root,
        &mut Context::new(Limits::default()),
    )
    .expect_err("mixed content rejects nil");
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_mixed_dom_output_bounds_collection_entries_and_preserves_error_indices() {
    let value = MixedContent::<String>::new(vec![
        Content::Text(String::from("a")),
        Content::Element {
            name: OwnedName::new(XmlName::new("child")),
            value: String::from("b"),
        },
    ]);
    for (maximum, accepted) in [(1, false), (2, true)] {
        let mut context = Context::new(Limits::default().with_collection_entries(maximum));
        let result = value.write_xml_element_with_context(
            XmlName::new("v"),
            &mut String::new(),
            &mut context,
        );
        assert_eq!(result.is_ok(), accepted);
        if let Err(error) = result {
            assert!(error.to_string().starts_with("[1]: "));
        }
    }
    let invalid = MixedContent::<String>::new(vec![
        Content::Text(String::from("a")),
        Content::Element {
            name: OwnedName::new(XmlName::new("bad:name")),
            value: String::new(),
        },
    ]);
    let error = invalid
        .write_xml_element_with_context(
            XmlName::new("v"),
            &mut String::new(),
            &mut Context::new(Limits::default()),
        )
        .expect_err("bad child name");
    assert!(error.to_string().starts_with("[1]: "));
    let carriage_return = MixedContent::<String>::new(vec![Content::CData(String::from("\r"))]);
    carriage_return
        .write_xml_element_with_context(
            XmlName::new("v"),
            &mut String::new(),
            &mut Context::new(Limits::default()),
        )
        .expect_err("cdata cannot preserve carriage return");
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_tag_marking_enforces_scalar_depth_and_dom_name_failures() {
    use crate::serialization::tagged::dom;
    for (maximum, accepted) in [(1, false), (2, true), (3, true)] {
        let mut doc = crate::dom::Document::new().expect("document");
        let mut parent = doc.root_mut();
        let mut root = parent.append_element("v").expect("root");
        assert_eq!(
            dom::mark(
                &mut root,
                "kind",
                "a",
                true,
                &mut Context::new(Limits::default().with_depth(maximum))
            )
            .is_ok(),
            accepted
        );
    }
    let mut doc = crate::dom::Document::new().expect("document");
    let mut parent = doc.root_mut();
    let mut root = parent.append_element("v").expect("root");
    dom::mark(
        &mut root,
        "kind",
        "ab",
        true,
        &mut Context::new(Limits::default().with_scalar_bytes(1)),
    )
    .expect_err("tag scalar limit");
    let mut full = crate::dom::Document::new().expect("bounded document");
    let handle = full.append_element("v").expect("root").handle();
    full.limit_campaign_nodes(3);
    let mut root = full.edit_element(handle).expect("root");
    dom::mark(
        &mut root,
        "kind",
        "a",
        true,
        &mut Context::new(Limits::default()),
    )
    .expect_err("child tag propagates DOM capacity");
}

#[test]
fn borrowed_nested_options_enforce_exact_structure_nil_and_depth_errors() {
    for (xml, expected) in [
        ("<v/>", "nested option requires one 'some' element"),
        (
            "<v><some/><some/></v>",
            "nested option requires exactly one 'some' element",
        ),
        (
            "<v><some xmlns='urn:other'/></v>",
            "nested option requires exactly one 'some' element",
        ),
        ("<v> x <some/></v>", "unexpected text in nested option"),
    ] {
        parse!(xml, doc, root);
        let error = Option::<Option<String>>::from_xml_element_borrowed_with_context(
            root,
            &mut Context::new(Limits::default()),
        )
        .expect_err("bad nested option");
        assert_eq!(error.to_string(), expected);
    }
    for xml in [
        "<v/>",
        "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='yes'/>",
    ] {
        parse!(xml, doc, root);
        Option::<Option<String>>::from_xml_element_borrowed_with_context(
            root,
            &mut Context::new(Limits::default().with_depth(0)),
        )
        .expect_err("nested option exceeds depth");
    }
}

#[test]
fn enum_and_ordered_dom_helpers_propagate_admission_and_policy_errors() {
    use crate::serialization::{enum_support, ordered};
    for xml in [
        "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'/>",
        "<v><item/></v>",
    ] {
        parse!(xml, doc, root);
        enum_support::read_with_policy(
            root,
            &mut Context::new(Limits::default().with_depth(0)),
            false,
            |_, _| Ok(()),
        )
        .expect_err("enum exceeds depth");
        ordered::dom::read(
            root,
            1,
            &mut Context::new(Limits::default().with_depth(0)),
            |_, _| Ok(()),
        )
        .expect_err("ordered fields exceed depth");
    }
    parse!("<v extension='yes'><item/></v>", doc, root);
    enum_support::read_with_policy(root, &mut Context::new(Limits::default()), false, |_, _| {
        Ok(())
    })
    .expect("permissive enum fields");
    for (xml, message) in [
        ("<v><other/></v>", "[0]: unexpected ordered item name"),
        ("<v> x <item/></v>", "[0]: unexpected ordered content"),
    ] {
        parse!(xml, doc, root);
        assert_eq!(
            ordered::dom::read(root, 1, &mut Context::new(Limits::default()), |_, _| Ok(()))
                .expect_err("ordered content")
                .to_string(),
            message
        );
    }
    parse!("<v><item/></v>", doc, root);
    ordered::dom::read(
        root,
        1,
        &mut Context::new(Limits::default().with_collection_entries(0)),
        |_, _| Ok(()),
    )
    .expect_err("ordered fields exceed entry limit");
}

#[test]
fn strict_field_validation_and_presence_distinguish_nil_namespaces_and_empty_text() {
    use crate::serialization::field_events::present_element;
    use crate::serialization::field_routing::{FieldKind, FieldName, validate_element};
    for (xml, accepted) in [
        ("<v nil='false'/>", false),
        (
            "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:other='false'/>",
            false,
        ),
        (
            "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='false'/>",
            true,
        ),
    ] {
        parse!(xml, doc, root);
        assert_eq!(
            validate_element(root, &[], true, &mut Context::new(Limits::default())).is_ok(),
            accepted
        );
        validate_element(root, &[], false, &mut Context::new(Limits::default()))
            .expect("permissive fields");
    }
    for (xml, own, expected) in [
        (
            "<v a='x'/>",
            &[FieldName::Name(FieldKind::Attribute, "a", None)][..],
            true,
        ),
        (
            "<v><a/></v>",
            &[FieldName::Name(FieldKind::Element, "a", None)][..],
            true,
        ),
        (
            "<v/>",
            &[FieldName::Name(FieldKind::Text, "", None)][..],
            false,
        ),
        (
            "<v><![CDATA[]]></v>",
            &[FieldName::Name(FieldKind::Text, "", None)][..],
            false,
        ),
        (
            "<v><!--comment--></v>",
            &[FieldName::Name(FieldKind::Text, "", None)][..],
            false,
        ),
        (
            "<v>x</v>",
            &[FieldName::Name(FieldKind::Text, "", None)][..],
            true,
        ),
    ] {
        parse!(xml, doc, root);
        if xml.contains("<![CDATA[]]>") {
            assert!(
                root.as_node()
                    .children()
                    .any(|node| node.kind() == crate::NodeKind::CData
                        && node.string_value().is_empty()),
                "fixture must reach the empty-character-node branch"
            );
        }
        assert_eq!(present_element(root, own, &[]), expected);
    }
}

#[test]
fn adjacent_payload_and_discriminator_helpers_observe_namespace_and_text_boundaries() {
    use crate::serialization::tagged::dom;
    for (xml, child, accepted) in [
        ("<v kind='chosen'><data/></v>", false, true),
        (
            "<v xmlns:p='urn:p' p:kind='chosen'><data/></v>",
            false,
            false,
        ),
        ("<v kind='chosen'><data/></v>", true, false),
        (
            "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:other='false'><data/></v>",
            true,
            false,
        ),
        ("<v nil='false'><data/></v>", true, false),
        ("<v><kind/><data/></v>", false, false),
        ("<v><kind xmlns='urn:p'/><data/></v>", true, false),
        ("<v><data xmlns='urn:p'/></v>", true, false),
    ] {
        parse!(xml, doc, root);
        assert_eq!(
            dom::payload(
                root,
                "kind",
                Some("data"),
                child,
                true,
                &Context::new(Limits::default())
            )
            .is_ok(),
            accepted,
            "{xml}"
        );
    }
    for (xml, message) in [
        ("<v> x <data/></v>", "unexpected adjacent enum text"),
        (
            "<v><data/><data/></v>",
            "expected exactly one adjacent payload",
        ),
    ] {
        parse!(xml, doc, root);
        assert_eq!(
            dom::payload(
                root,
                "kind",
                Some("data"),
                true,
                false,
                &Context::new(Limits::default())
            )
            .expect_err("invalid payload")
            .to_string(),
            message
        );
    }
    parse!("<v> x <data/></v>", doc, root);
    dom::payload(
        root,
        "kind",
        Some("data"),
        true,
        false,
        &Context::new(Limits::default().with_scalar_bytes(0)),
    )
    .expect_err("payload exceeds text budget");
}

#[test]
fn discriminator_and_unit_helpers_enforce_text_and_depth_boundaries() {
    use crate::serialization::tagged::dom;
    parse!("<v kind='value'/>", doc, root);
    dom::discriminator(
        root,
        "kind",
        false,
        false,
        0,
        &Context::new(Limits::default().with_scalar_bytes(4)),
    )
    .expect_err("discriminator exceeds text budget");
    for xml in [
        "<v> x <kind>chosen</kind></v>",
        "<v><data/><kind>chosen</kind></v>",
    ] {
        parse!(xml, doc, root);
        assert_eq!(
            dom::discriminator(
                root,
                "kind",
                true,
                false,
                0,
                &Context::new(Limits::default())
            )
            .expect_err("tag follows payload")
            .to_string(),
            "enum tag must precede payload"
        );
    }
    for xml in [
        "<v/>",
        "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'/>",
    ] {
        parse!(xml, doc, root);
        dom::unit(
            root,
            "kind",
            true,
            &mut Context::new(Limits::default().with_depth(0)),
        )
        .expect_err("unit fields exceed depth");
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn optional_dom_writes_account_for_the_four_nil_bytes_and_name_admission() {
    for (maximum, expected) in [(3, false), (4, true)] {
        let mut output = String::new();
        let result = None::<String>.write_xml_element_with_context(
            XmlName::new("v"),
            &mut output,
            &mut Context::new(Limits::default().with_scalar_bytes(maximum)),
        );
        assert_eq!(result.is_ok(), expected);
    }
    for (name, limits) in [
        (XmlName::new("not:a:name"), Limits::default()),
        (XmlName::new("v"), Limits::default().with_depth(0)),
        (
            XmlName {
                local: "v",
                prefix: Some("p"),
                namespace: Some("urn:long"),
            },
            Limits::default().with_scalar_bytes(4),
        ),
    ] {
        None::<String>
            .write_xml_element_with_context(name, &mut String::new(), &mut Context::new(limits))
            .expect_err("nil output rejects invalid name or exhausted budget");
    }
    parse!("<v><some/></v>", doc, root);
    Option::<Option<String>>::from_xml_element_with_context(
        root,
        &mut Context::new(Limits::default().with_depth(0)),
    )
    .expect_err("nested option exceeds depth");
    parse!("<v/>", doc, root);
    MixedContent::<String>::from_xml_element_with_context(
        root,
        &mut Context::new(Limits::default().with_depth(0)),
    )
    .expect_err("mixed content exceeds depth");
    BufferedElement::from_xml_element_with_context(
        root,
        &mut Context::new(Limits::default().with_depth(0)),
    )
    .expect_err("buffered element exceeds depth");
}
