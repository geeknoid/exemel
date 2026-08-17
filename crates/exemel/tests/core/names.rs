//! Borrowed qualified and expanded names.
#![expect(clippy::unwrap_used, reason = "test code")]

use exemel::model::XmlName;
use exemel::model::{ExpandedName, QName};
use exemel::serialization::OwnedName;

#[test]
fn interrupted_campaign_name_formatting_propagates_each_sink_failure() {
    use std::fmt::{self, Write};

    struct Limited {
        remaining: usize,
    }

    impl Write for Limited {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.remaining = self.remaining.checked_sub(s.len()).ok_or(fmt::Error)?;
            Ok(())
        }
    }

    for (name, expected) in [
        (
            &QName::prefixed("prefix", "local") as &dyn fmt::Display,
            "prefix:local",
        ),
        (
            &ExpandedName::new(Some("urn:namespace"), "local"),
            "{urn:namespace}local",
        ),
    ] {
        for remaining in 0..expected.len() {
            assert!(write!(Limited { remaining }, "{name}").is_err());
        }
        write!(
            Limited {
                remaining: expected.len()
            },
            "{name}"
        )
        .expect("an exact budget formats the entire name");
    }
}

#[test]
fn borrowed_names_display_and_compare_across_sources() {
    let prefix = String::from("p");
    let local = String::from("item");
    let namespace = String::from("urn:items");
    assert_eq!(QName::local(&local).to_string(), "item");
    assert_eq!(QName::prefixed(&prefix, &local).to_string(), "p:item");
    assert_eq!(
        ExpandedName::new(Some(&namespace), &local).to_string(),
        "{urn:items}item"
    );
    assert_eq!(ExpandedName::local(&local).to_string(), "item");
    let qualified = XmlName {
        local: &local,
        namespace: Some(&namespace),
        prefix: Some(&prefix),
    };
    assert_eq!(qualified.to_string(), "p:item");
    assert_eq!(OwnedName::new(qualified).to_string(), "p:item");
    assert_eq!(
        ExpandedName::new(Some(&namespace), &local),
        ExpandedName::new(Some("urn:items"), "item")
    );
    assert_ne!(
        ExpandedName::new(Some(&namespace), &local),
        ExpandedName::local("item")
    );
}

#[test]
fn name_views_preserve_borrows_and_distinct_equality() {
    use exemel::model::{ExpandedName, QName, XmlName};

    let local = String::from("item");
    let namespace = String::from("urn:items");
    let prefix = String::from("p");
    let name = XmlName {
        local: &local,
        namespace: Some(&namespace),
        prefix: Some(&prefix),
    };
    let lexical = name.qname();
    let expanded = name.expanded_name();
    assert_eq!(lexical, QName::prefixed(&prefix, &local));
    assert_eq!(expanded, ExpandedName::new(Some(&namespace), &local));
    assert_eq!(lexical.local.as_ptr(), local.as_ptr());
    assert_eq!(lexical.prefix.unwrap().as_ptr(), prefix.as_ptr());
    assert_eq!(expanded.local.as_ptr(), local.as_ptr());
    assert_eq!(expanded.namespace.unwrap().as_ptr(), namespace.as_ptr());

    let other_prefix = XmlName {
        prefix: Some("q"),
        ..name
    };
    assert_ne!(name, other_prefix);
    assert_ne!(name.qname(), other_prefix.qname());
    assert_eq!(name.expanded_name(), other_prefix.expanded_name());

    let other_namespace = XmlName {
        namespace: Some("urn:other"),
        ..name
    };
    assert_ne!(name, other_namespace);
    assert_eq!(name.qname(), other_namespace.qname());
    assert_ne!(name.expanded_name(), other_namespace.expanded_name());

    let plain = XmlName::new(&local);
    assert_eq!(plain.qname(), QName::local(&local));
    assert_eq!(plain.expanded_name(), ExpandedName::local(&local));
}

#[test]
fn expanded_names_convert_without_a_prefix_or_copying() {
    use exemel::model::{ExpandedName, QName, XmlName};

    let local = String::from("item");
    let namespace = String::from("urn:items");
    for namespace in [None, Some(""), Some(namespace.as_str())] {
        let expanded = ExpandedName::new(namespace, &local);
        let name: XmlName<'_> = expanded.into();
        assert_eq!(name.expanded_name(), expanded);
        assert_eq!(name.qname(), QName::local(&local));
        assert_eq!(name.local.as_ptr(), local.as_ptr());
        assert_eq!(name.namespace.map(str::as_ptr), namespace.map(str::as_ptr));
    }
}

#[test]
fn name_validation_preserves_xml_name_colon_rules_without_streaming() {
    use exemel::model::is_valid_name;

    for name in ["local", "ns:local", ":leading", "trailing:", "a:b:c", "é"] {
        assert!(is_valid_name(name), "{name}");
    }
    for name in ["", "7value", "bad name"] {
        assert!(!is_valid_name(name), "{name}");
    }
    assert!(is_valid_name(String::from("owned")));
}

#[test]
fn name_matching_ignores_prefixes_but_checks_local_names_and_namespaces() {
    use exemel::model::XmlName;

    for prefix in [None, Some("p"), Some("other")] {
        let name = XmlName {
            local: "item",
            namespace: Some("urn:items"),
            prefix,
        };
        assert!(name.matches(Some("urn:items"), "item"));
        assert!(!name.matches(Some("urn:items"), "other"));
        assert!(!name.matches(Some("urn:other"), "item"));
        assert!(!name.matches(None, "item"));
    }
    let name = XmlName::new("item");
    assert!(name.matches(None, "item"));
    assert!(!name.matches(Some(""), "item"));
}

#[test]
fn independently_allocated_names_compare_by_string_value() {
    use exemel::model::XmlName;

    let left = String::from("a");
    let right = String::from("a");
    assert_ne!(left.as_ptr(), right.as_ptr());
    assert_eq!(XmlName::new(&left), XmlName::new(&right));
}

#[test]
fn lexical_display_and_semantic_equality() {
    assert_eq!(QName::local("item").to_string(), "item");
    assert_eq!(QName::prefixed("p", "item").to_string(), "p:item");
    let namespace = String::from("urn:items");
    let local = String::from("item");
    assert_eq!(
        ExpandedName::new(Some(&namespace), &local),
        ExpandedName::new(Some("urn:items"), "item")
    );
}
