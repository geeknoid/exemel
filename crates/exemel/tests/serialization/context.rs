//! Mapping context formatting and namespace restoration.
#![cfg(all(feature = "readwrite-dom", feature = "derive"))]
#![expect(clippy::unwrap_used, reason = "contract assertions")]

use core::fmt;
use std::collections::BTreeMap;

use exemel::model::XmlName;
use exemel::serialization::{
    AttributeMap, Context, Error, FromXmlElement, Limit, Limits, ToXmlElement,
};

use crate::support::assert_limit;
use exemel::dom::Document;

#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement)]
struct NamespaceChild {
    value: u32,
}

#[test]
fn builtin_wrapper_namespaces_scope_derived_children_and_restore_context() {
    fn check<T: FromXmlElement + ToXmlElement + fmt::Debug + PartialEq>(value: &T) {
        let name = XmlName {
            local: "root",
            namespace: Some("urn:root"),
            prefix: None,
        };
        let mut context = Context::new(Limits::default());
        let mut output = String::new();
        value
            .write_xml_element_with_context(name, &mut output, &mut context)
            .unwrap();
        assert_eq!(&T::from_xml(&output).unwrap(), value, "{output}");
        assert_eq!(context.depth(), 0);
        assert!(!context.has_default_namespace());

        let mut doc = Document::new().unwrap();
        assert_limit(
            &value
                .append_xml_element_with_limits(
                    &mut doc.root_mut().into_node(),
                    name,
                    Limits::default().with_depth(1),
                )
                .unwrap_err(),
            Limit::Depth,
        );

        let mut context = Context::new(Limits::default().with_depth(1));
        output.clear();
        assert_limit(
            &value
                .write_xml_element_with_context(name, &mut output, &mut context)
                .unwrap_err(),
            Limit::Depth,
        );
        assert_eq!(context.depth(), 0);
        assert!(!context.has_default_namespace());
    }

    check(&vec![NamespaceChild { value: 7 }]);
    check(&(NamespaceChild { value: 7 },));
    check(&Some(Some(NamespaceChild { value: 7 })));
    check(&BTreeMap::from([(1u32, NamespaceChild { value: 7 })]));
    check(&AttributeMap::new(BTreeMap::from([(
        1u32,
        NamespaceChild { value: 7 },
    )])));
}

#[test]
fn scalar_format_replaces_buffers_while_escaped_writers_append() {
    struct PartialFailure;
    impl fmt::Display for PartialFailure {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("partial")?;
            Err(fmt::Error)
        }
    }
    let context = Context::new(Limits::default());
    let mut out = String::from("discarded");
    context.format(&"<&", &mut out).unwrap();
    assert_eq!(out, "<&");
    context.write_text(&"<&", &mut out).unwrap();
    assert_eq!(out, "<&&lt;&amp;");
    context.write_attribute(&"\"", &mut out).unwrap();
    assert_eq!(out, "<&&lt;&amp;&quot;");
    assert!(matches!(
        context.format(&PartialFailure, &mut out),
        Err(Error::Format(_))
    ));
    assert_eq!(out, "partial");
}

#[test]
fn formatting_keeps_the_first_failure_when_display_ignores_writer_errors() {
    struct IgnoresFailure;
    impl fmt::Display for IgnoresFailure {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            let _ = f.write_str("\0");
            let _ = f.write_str("must not be appended");
            Ok(())
        }
    }
    let context = Context::new(Limits::default());
    for escaped in [false, true] {
        let mut output = String::from("prefix");
        let result = if escaped {
            context.write_attribute(&IgnoresFailure, &mut output)
        } else {
            context.write_text(&IgnoresFailure, &mut output)
        };
        assert!(
            matches!(result, Err(Error::Mapping(message)) if message.contains("XML-forbidden"))
        );
        assert_eq!(output, "prefix");
    }
    let mut output = String::from("discarded");
    assert!(matches!(
        context.format(&IgnoresFailure, &mut output),
        Err(Error::Mapping(_))
    ));
    assert_eq!(output, "");
}
