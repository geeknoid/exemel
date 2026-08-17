#![expect(clippy::unwrap_used, reason = "test code")]
//! Tests for OASIS XML Catalog resolution (`exemel::Catalog`).

use exemel::Catalog;
use std::collections::BTreeMap;

use exemel::Error;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::stream::ReaderOptions;
use std::fmt::Write as _;
use std::io;
use std::iter;

#[test]
fn standard_api_catalog_rules_rebuild_indexes_and_preserve_nested_resolution() {
    use exemel::CatalogEntry;

    let fallback = iter::once(CatalogEntry::Uri(
        "urn:fallback".into(),
        "https://cache.test/fallback".into(),
    ))
    .collect::<Catalog>();
    let mut catalog: Catalog = (0..32)
        .map(|index| {
            CatalogEntry::System(
                format!("urn:system:{index}"),
                format!("https://cache.test/{index}"),
            )
        })
        .collect();
    catalog.extend([
        CatalogEntry::RewriteSystem("https://source.test/".into(), "https://mirror.test/".into()),
        CatalogEntry::RewriteSystem(
            "https://source.test/deep/".into(),
            "https://deep.test/".into(),
        ),
        CatalogEntry::Next(fallback),
    ]);
    assert_eq!(catalog.iter().len(), 35);
    let borrowed: Vec<_> = (&catalog).into_iter().collect();
    assert!(matches!(borrowed.last(), Some(CatalogEntry::Next(_))));
    let mut iter = catalog.iter();
    iter.next();
    assert_eq!(iter.clone().count(), 34);
    let rebuilt: Catalog = catalog.into_iter().collect();
    assert_eq!(
        rebuilt.resolve_system("urn:system:31").as_deref(),
        Some("https://cache.test/31")
    );
    assert_eq!(
        rebuilt
            .resolve_system("https://source.test/deep/a")
            .as_deref(),
        Some("https://deep.test/a")
    );
    assert_eq!(
        rebuilt.resolve_uri("urn:fallback").as_deref(),
        Some("https://cache.test/fallback")
    );
}

fn assert_generated_catalog(seed: &[u8]) {
    let mut source = String::from("<catalog xml:base='https://cache.test/root/'>");
    let mut expected = BTreeMap::new();
    let count = seed.len().min(16);
    for (index, value) in seed.iter().take(count).enumerate() {
        let key = format!("urn:item:{index}:{value}");
        let target = format!("cache/{value}/doc{index}.xsd?part=a&next=b");
        let escaped = target.replace('&', "&amp;");
        let prefix = "p/".repeat(index);
        write!(source, "<system systemId='{key}' uri='{escaped}'/><uri name='{key}' uri='{escaped}'/><rewriteSystem systemIdStartString='https://service.test/{prefix}' rewritePrefix='https://mirror.test/r{index}/'/>").unwrap();
        expected.insert(key, format!("https://cache.test/root/{target}"));
    }
    source.push_str("</catalog>");
    let mut requests = 0;
    let catalog = Catalog::parse(&source, |_| {
        requests += 1;
        Ok(None)
    })
    .unwrap();
    assert_eq!(requests, 0);
    for (key, target) in expected {
        assert_eq!(
            catalog.resolve_system(&key).as_deref(),
            Some(target.as_str())
        );
        assert_eq!(catalog.resolve_uri(&key).as_deref(), Some(target.as_str()));
    }
    if count > 0 {
        let prefix = "p/".repeat(count - 1);
        let key = format!("https://service.test/{prefix}tail.xml");
        let expected = format!("https://mirror.test/r{}/tail.xml", count - 1);
        assert_eq!(
            catalog.resolve_system(&key).as_deref(),
            Some(expected.as_str())
        );
    }
    assert_eq!(catalog.resolve_system("urn:missing"), None);
    assert_eq!(catalog.resolve_uri("urn:missing"), None);
}

#[test]
fn generated_catalogs_preserve_exact_entries_and_longest_prefixes() {
    for seed in [
        include_str!("data/catalog/corpus/scoped-entries.xml"),
        include_str!("data/catalog/corpus/longest-prefix.xml"),
    ] {
        Catalog::parse(seed, |_| Ok(None)).expect("catalog seed must parse");
        assert_generated_catalog(seed.as_bytes());
    }
    bolero::check!()
        .with_type::<Vec<u8>>()
        .for_each(|seed: &Vec<u8>| {
            assert_generated_catalog(seed);
        });
}

const CATALOG: &str = r#"<?xml version="1.0"?>
<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
  <public publicId="-//W3C//DTD XHTML 1.0 Strict//EN" uri="dtd/xhtml1-strict.dtd"/>
  <system systemId="http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd" uri="dtd/xhtml1-strict.dtd"/>
  <rewriteSystem systemIdStartString="http://example.com/schemas/" rewritePrefix="/local/schemas/"/>
  <systemSuffix systemIdSuffix=".dtd" uri="fallback.dtd"/>
  <uri name="urn:example:doc" uri="local-doc.xml"/>
  <rewriteURI uriStartString="http://cdn.example.com/" rewritePrefix="/mirror/"/>
  <group xml:base="http://base.example.org/root/">
    <uri name="urn:example:based" uri="sub/based.xml"/>
  </group>
</catalog>"#;

#[test]
fn rewrites_refuse_dot_segments_and_backslashes_without_changing_normal_suffixes() {
    let catalog = Catalog::parse(
        r#"<catalog>
          <rewriteSystem systemIdStartString="http://example.test/" rewritePrefix="/local/"/>
          <rewriteURI uriStartString="http://example.test/" rewritePrefix="/local/"/>
        </catalog>"#,
        |_| Ok(None),
    )
    .unwrap();
    for suffix in [
        "../x",
        "./x",
        "a/../x",
        "%2e%2e/x",
        "%2E./x",
        ".%2e/x",
        "%2e%2e%2fx",
        "a\\..\\x",
        "a%5c..%5cx",
        ".",
        "..",
    ] {
        let key = format!("http://example.test/{suffix}");
        assert_eq!(catalog.resolve_system(&key), None, "{key}");
        assert_eq!(catalog.resolve_uri(&key), None, "{key}");
    }
    for suffix in [
        "x.xsd",
        "nested/x.xsd",
        ".hidden/x.xsd",
        ".../x.xsd",
        "x%41.xsd",
        "x?part=../y",
    ] {
        let key = format!("http://example.test/{suffix}");
        let expected = format!("/local/{suffix}");
        assert_eq!(
            catalog.resolve_system(&key).as_deref(),
            Some(expected.as_str())
        );
        assert_eq!(
            catalog.resolve_uri(&key).as_deref(),
            Some(expected.as_str())
        );
    }
}

#[test]
fn rewrites_match_start_strings_only_at_component_boundaries() {
    let catalog = Catalog::parse(
        r#"<catalog>
          <rewriteSystem systemIdStartString="http://example.org" rewritePrefix="http://mirror.internal"/>
          <rewriteURI uriStartString="http://example.org" rewritePrefix="http://mirror.internal"/>
          <rewriteSystem systemIdStartString="/srv/dtds" rewritePrefix="/mirror/dtds"/>
          <rewriteURI uriStartString="/srv/dtds" rewritePrefix="/mirror/dtds"/>
          <rewriteSystem systemIdStartString="/srv/" rewritePrefix="/fallback/"/>
          <rewriteURI uriStartString="/srv/" rewritePrefix="/fallback/"/>
          <rewriteSystem systemIdStartString="urn:x:" rewritePrefix="http://open.internal"/>
          <rewriteURI uriStartString="urn:x:" rewritePrefix="http://open.internal"/>
        </catalog>"#,
        |_| Ok(None),
    )
    .unwrap();
    for (key, expected) in [
        ("http://example.org@attacker.test/x", None),
        ("http://example.org.attacker.test/x", None),
        ("urn:x:@attacker.test/x", None),
        ("urn:x:.attacker.test/p", None),
        ("urn:x::8443/p", None),
        ("urn:x:-private/secret", None),
        (
            "/srv/dtds-private/x.dtd",
            Some("/fallback/dtds-private/x.dtd"),
        ),
        ("http://example.org", Some("http://mirror.internal")),
        (
            "http://example.org/x.dtd",
            Some("http://mirror.internal/x.dtd"),
        ),
        ("http://example.org?x", Some("http://mirror.internal?x")),
        ("/srv/dtds/x.dtd", Some("/mirror/dtds/x.dtd")),
        ("urn:x:/a@b", Some("http://open.internal/a@b")),
        ("urn:x:", Some("http://open.internal")),
        ("urn:x:?q", Some("http://open.internal?q")),
    ] {
        assert_eq!(catalog.resolve_system(key).as_deref(), expected, "{key}");
        assert_eq!(catalog.resolve_uri(key).as_deref(), expected, "{key}");
    }
}

#[test]
fn entry_bases_and_loaded_catalog_locations_anchor_relative_targets_and_catalogs() {
    let mut calls = Vec::new();
    let catalog = Catalog::parse(
        r#"<catalog xml:base="https://example.test/cat/main.xml">
          <system xml:base="dtd/" systemId="urn:direct" uri="x.dtd"/>
          <uri name="urn:network" uri="//cdn.test/x.dtd"/>
          <delegateURI xml:base="delegates/" uriStartString="urn:child:" catalog="child.xml"/>
        </catalog>"#,
        |href| {
            calls.push(href.to_string());
            Ok(match href {
                "https://example.test/cat/delegates/child.xml" => Some(
                    r#"<catalog><nextCatalog catalog="../deep/leaf.xml"/></catalog>"#.to_string()
                ),
                "https://example.test/cat/deep/leaf.xml" => Some(
                    r#"<catalog><uri xml:base="../assets/" name="urn:child:record" uri="schema.xsd"/></catalog>"#.to_string()
                ),
                _ => None,
            })
        },
    ).unwrap();
    assert_eq!(
        catalog.resolve_system("urn:direct").as_deref(),
        Some("https://example.test/cat/dtd/x.dtd")
    );
    assert_eq!(
        catalog.resolve_uri("urn:network").as_deref(),
        Some("https://cdn.test/x.dtd")
    );
    assert_eq!(
        catalog.resolve_uri("urn:child:record").as_deref(),
        Some("https://example.test/cat/assets/schema.xsd")
    );
    assert_eq!(
        calls,
        [
            "https://example.test/cat/delegates/child.xml",
            "https://example.test/cat/deep/leaf.xml"
        ]
    );
}

#[test]
fn catalog_normalization_applies_to_both_sides_of_every_matching_kind() {
    let catalog = Catalog::parse(
        r#"<catalog>
          <public publicId=" -//EX//DTD   Demo//EN " uri="public.xml"/>
          <system systemId="urn:&#xE9;" uri="name with spaces.xml"/>
          <uri name="urn:uri:&#xE9;" uri="r&#xE9;sum&#xE9;.xml"/>
          <rewriteSystem systemIdStartString="http://example.test/a b/" rewritePrefix="/system/"/>
          <rewriteURI uriStartString="urn:rewrite:&#xE9;:" rewritePrefix="/uri/"/>
          <systemSuffix systemIdSuffix=" &#xE9;.dtd" uri="system-suffix.xml"/>
          <uriSuffix uriSuffix="&#xE9;.xsd" uri="uri-suffix.xml"/>
          <delegatePublic publicIdStartString=" -//DELEGATE//DTD  " catalog="public.xml"/>
          <delegateSystem systemIdStartString="urn:system:&#xE9;:" catalog="system.xml"/>
          <delegateURI uriStartString="urn:delegate:&#xE9;:" catalog="uri.xml"/>
        </catalog>"#,
        |href| Ok(Some(match href {
            "public.xml" => r#"<catalog><public publicId="-//DELEGATE//DTD Demo//EN" uri="delegated-public.xml"/></catalog>"#,
            "system.xml" => r#"<catalog><system systemId="urn:system:%C3%A9:doc" uri="delegated-system.xml"/></catalog>"#,
            "uri.xml" => r#"<catalog><uri name="urn:delegate:%C3%A9:doc" uri="delegated-uri.xml"/></catalog>"#,
            _ => return Ok(None),
        }.to_string())),
    ).unwrap();
    assert_eq!(
        catalog
            .resolve_public("  -//EX//DTD\t  Demo//EN \n")
            .as_deref(),
        Some("public.xml")
    );
    assert_eq!(catalog.resolve_public("-//EX//DTD\u{a0}Demo//EN"), None);
    assert_eq!(
        catalog.resolve_system("urn:%C3%A9").as_deref(),
        Some("name%20with%20spaces.xml")
    );
    assert_eq!(
        catalog.resolve_uri("urn:uri:%C3%A9").as_deref(),
        Some("r%C3%A9sum%C3%A9.xml")
    );
    assert_eq!(
        catalog
            .resolve_system("http://example.test/a%20b/x")
            .as_deref(),
        Some("/system/x")
    );
    assert_eq!(
        catalog.resolve_uri("urn:rewrite:%C3%A9:x").as_deref(),
        Some("/uri/x")
    );
    assert_eq!(
        catalog.resolve_system("urn:item%20%C3%A9.dtd").as_deref(),
        Some("system-suffix.xml")
    );
    assert_eq!(
        catalog.resolve_uri("urn:item%C3%A9.xsd").as_deref(),
        Some("uri-suffix.xml")
    );
    assert_eq!(
        catalog
            .resolve_public("-//DELEGATE//DTD  Demo//EN")
            .as_deref(),
        Some("delegated-public.xml")
    );
    assert_eq!(
        catalog.resolve_system("urn:system:\u{e9}:doc").as_deref(),
        Some("delegated-system.xml")
    );
    assert_eq!(
        catalog.resolve_uri("urn:delegate:\u{e9}:doc").as_deref(),
        Some("delegated-uri.xml")
    );
}

#[test]
fn mutable_loader_can_consume_cached_catalogs() {
    let mut cache = BTreeMap::from([(
        "cached.xml",
        String::from(r#"<catalog><uri name="urn:cached" uri="local.xml"/></catalog>"#),
    )]);
    let mut calls = Vec::new();
    let mut loader = |href: &str| {
        calls.push(href.to_string());
        Ok(cache.remove(href))
    };
    let catalog = Catalog::parse(
        r#"<catalog><nextCatalog catalog="cached.xml"/><nextCatalog catalog="missing.xml"/></catalog>"#,
        &mut loader,
    )
    .unwrap();
    assert_eq!(
        catalog.resolve_uri("urn:cached").as_deref(),
        Some("local.xml")
    );
    assert!(cache.is_empty());
    assert_eq!(calls, ["cached.xml", "missing.xml"]);
}

#[test]
fn loader_errors_propagate_through_every_reference_kind_and_nested_catalog() {
    use std::error::Error as _;

    for reference in [
        r#"<nextCatalog catalog="child.xml"/>"#,
        r#"<delegateSystem systemIdStartString="urn:" catalog="child.xml"/>"#,
        r#"<delegatePublic publicIdStartString="urn:" catalog="child.xml"/>"#,
        r#"<delegateURI uriStartString="urn:" catalog="child.xml"/>"#,
    ] {
        for nested in [false, true] {
            let failure = Error::invalid_name(Position::START)
                .with_context("catalog loader rejected the resource")
                .with_source(io::Error::other("loader cause"));
            let mut calls = Vec::new();
            let result = Catalog::parse(format!("<catalog>{reference}</catalog>"), |href| {
                calls.push(href.to_string());
                if nested && href == "child.xml" {
                    Ok(Some(
                        r#"<catalog><nextCatalog catalog="nested.xml"/></catalog>"#.to_string(),
                    ))
                } else {
                    Err(failure.clone())
                }
            });
            let error = result.unwrap_err();
            assert_eq!(error, failure);
            assert_eq!(error.source().unwrap().to_string(), "loader cause");
            assert_eq!(calls.len(), if nested { 2 } else { 1 });
        }
    }
}

#[test]
fn malformed_catalogs_are_skipped_but_parser_resource_limits_propagate() {
    let malformed = Catalog::parse(
        r#"<catalog><nextCatalog catalog="bad.xml"/><uri name="urn:local" uri="kept"/></catalog>"#,
        |_| Ok(Some("<catalog><broken>".to_string())),
    )
    .unwrap();
    assert_eq!(malformed.resolve_uri("urn:local").as_deref(), Some("kept"));

    let depth = ReaderOptions::default().max_depth() + 1;
    let deep = format!(
        "{}{}",
        "<catalog>".repeat(depth),
        "</catalog>".repeat(depth)
    );
    let error = Catalog::parse(
        r#"<catalog><nextCatalog catalog="deep.xml"/></catalog>"#,
        |_| Ok(Some(deep.clone())),
    )
    .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
}

#[test]
fn resolves_exact_public_and_system() {
    let cat = Catalog::parse(CATALOG, |_| Ok(None)).unwrap();
    assert_eq!(
        cat.resolve_public("-//W3C//DTD XHTML 1.0 Strict//EN")
            .as_deref(),
        Some("dtd/xhtml1-strict.dtd")
    );
    assert_eq!(
        cat.resolve_system("http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd")
            .as_deref(),
        Some("dtd/xhtml1-strict.dtd")
    );
}

#[test]
fn indexed_exact_matches_preserve_the_first_duplicate_for_each_identifier_kind() {
    let mut xml = String::from(r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">"#);
    for i in 0..32 {
        for (tag, key) in [
            ("system", "systemId"),
            ("public", "publicId"),
            ("uri", "name"),
        ] {
            write!(xml, r#"<{tag} {key}="id{i}" uri="first{i}"/>"#)
                .expect("writing to a String cannot fail");
        }
    }
    for (tag, key) in [
        ("system", "systemId"),
        ("public", "publicId"),
        ("uri", "name"),
    ] {
        write!(xml, r#"<{tag} {key}="id31" uri="duplicate"/>"#)
            .expect("writing to a String cannot fail");
    }
    xml.push_str("</catalog>");
    let cat = Catalog::parse(xml, |_| Ok(None)).unwrap();
    assert_eq!(cat.resolve_system("id31").as_deref(), Some("first31"));
    assert_eq!(cat.resolve_public("id31").as_deref(), Some("first31"));
    assert_eq!(cat.resolve_uri("id31").as_deref(), Some("first31"));
    assert_eq!(cat.resolve_system("missing"), None);
}

#[test]
fn rewrite_system_prefix_beats_suffix() {
    let cat = Catalog::parse(CATALOG, |_| Ok(None)).unwrap();
    // The rewriteSystem prefix applies (and wins over the `.dtd` suffix rule).
    assert_eq!(
        cat.resolve_system("http://example.com/schemas/order.dtd")
            .as_deref(),
        Some("/local/schemas/order.dtd")
    );
}

#[test]
fn system_suffix_matches_when_no_exact_or_rewrite() {
    let cat = Catalog::parse(CATALOG, |_| Ok(None)).unwrap();
    assert_eq!(
        cat.resolve_system("http://other.example.net/thing.dtd")
            .as_deref(),
        Some("fallback.dtd")
    );
}

#[test]
fn resolves_uri_exact_and_rewrite() {
    let cat = Catalog::parse(CATALOG, |_| Ok(None)).unwrap();
    assert_eq!(
        cat.resolve_uri("urn:example:doc").as_deref(),
        Some("local-doc.xml")
    );
    assert_eq!(
        cat.resolve_uri("http://cdn.example.com/img/a.png")
            .as_deref(),
        Some("/mirror/img/a.png")
    );
}

#[test]
fn applies_xml_base_to_relative_uri() {
    let cat = Catalog::parse(CATALOG, |_| Ok(None)).unwrap();
    assert_eq!(
        cat.resolve_uri("urn:example:based").as_deref(),
        Some("http://base.example.org/root/sub/based.xml")
    );
}

#[test]
fn absent_root_base_preserves_an_empty_target_uri() {
    let catalog = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <uri name="urn:empty" uri=""/>
    </catalog>"#;
    let cat = Catalog::parse(catalog, |_| Ok(None)).unwrap();
    assert_eq!(cat.resolve_uri("urn:empty").as_deref(), Some(""));
}

#[test]
fn applies_xml_base_to_relative_rewrite_prefixes() {
    let catalog = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <group xml:base="http://base.example.org/root/">
        <rewriteSystem systemIdStartString="urn:sys:" rewritePrefix="sys/"/>
        <rewriteURI uriStartString="urn:uri:" rewritePrefix="uri/"/>
      </group>
    </catalog>"#;
    let cat = Catalog::parse(catalog, |_| Ok(None)).unwrap();
    assert_eq!(
        cat.resolve_system("urn:sys:doc.dtd").as_deref(),
        Some("http://base.example.org/root/sys/doc.dtd")
    );
    assert_eq!(
        cat.resolve_uri("urn:uri:doc.xml").as_deref(),
        Some("http://base.example.org/root/uri/doc.xml")
    );
}

#[test]
fn xml_base_resolution_removes_dot_segments() {
    let catalog = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <group xml:base="http://base.example.org/catalogs/main.xml">
        <uri name="urn:example:up" uri="../resources/doc.xml"/>
      </group>
    </catalog>"#;
    let cat = Catalog::parse(catalog, |_| Ok(None)).unwrap();
    assert_eq!(
        cat.resolve_uri("urn:example:up").as_deref(),
        Some("http://base.example.org/resources/doc.xml")
    );
}

#[test]
fn unmatched_identifiers_return_none() {
    let cat = Catalog::parse(CATALOG, |_| Ok(None)).unwrap();
    assert_eq!(cat.resolve_public("-//nope//EN"), None);
    assert_eq!(cat.resolve_uri("urn:unknown"), None);
    assert_eq!(cat.resolve_system("http://nothing/here.txt"), None);
}

#[test]
fn next_catalog_falls_through_to_a_loaded_catalog() {
    let main = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <system systemId="local.dtd" uri="here.dtd"/>
      <nextCatalog catalog="more.xml"/>
    </catalog>"#;
    let more = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <system systemId="remote.dtd" uri="there.dtd"/>
    </catalog>"#;
    let resolver = |href: &str| (href == "more.xml").then(|| more.to_string());
    let cat = Catalog::parse(main, |href| Ok(resolver(href))).unwrap();
    assert_eq!(cat.resolve_system("local.dtd").as_deref(), Some("here.dtd"));
    // Falls through to the next catalog for an id this one doesn't have.
    assert_eq!(
        cat.resolve_system("remote.dtd").as_deref(),
        Some("there.dtd")
    );
    assert_eq!(cat.resolve_system("unknown.dtd"), None);
    // Without a resolver the nextCatalog is not followed.
    let bare = Catalog::parse(main, |_| Ok(None)).unwrap();
    assert_eq!(bare.resolve_system("remote.dtd"), None);
}

#[test]
fn delegate_system_is_authoritative_for_matching_prefix() {
    let main = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <delegateSystem systemIdStartString="http://ex.com/a/" catalog="a.xml"/>
    </catalog>"#;
    let sub = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <system systemId="http://ex.com/a/doc.dtd" uri="local/a-doc.dtd"/>
    </catalog>"#;
    let resolver = |href: &str| (href == "a.xml").then(|| sub.to_string());
    let cat = Catalog::parse(main, |href| Ok(resolver(href))).unwrap();
    assert_eq!(
        cat.resolve_system("http://ex.com/a/doc.dtd").as_deref(),
        Some("local/a-doc.dtd")
    );
    // A prefix match that the delegate catalog does not contain resolves to nothing.
    assert_eq!(cat.resolve_system("http://ex.com/a/other.dtd"), None);
    // A non-matching prefix is unaffected.
    assert_eq!(cat.resolve_system("http://ex.com/b/doc.dtd"), None);
}

#[test]
fn delegates_match_start_strings_only_at_component_boundaries() {
    let main = r#"<catalog>
      <delegateSystem systemIdStartString="http://a.com" catalog="delegate.xml"/>
      <delegateURI uriStartString="http://a.com" catalog="delegate.xml"/>
      <nextCatalog catalog="next.xml"/>
    </catalog>"#;
    let delegate = r#"<catalog>
      <system systemId="http://a.com/x.dtd" uri="delegated"/>
      <uri name="http://a.com/x.dtd" uri="delegated"/>
    </catalog>"#;
    let next = r#"<catalog>
      <system systemId="http://a.com.evil/x.dtd" uri="next"/>
      <uri name="http://a.com.evil/x.dtd" uri="next"/>
    </catalog>"#;
    let catalog = Catalog::parse(main, |href| {
        Ok(match href {
            "delegate.xml" => Some(delegate.to_string()),
            "next.xml" => Some(next.to_string()),
            _ => None,
        })
    })
    .unwrap();
    for (key, expected) in [
        ("http://a.com/x.dtd", Some("delegated")),
        ("http://a.com.evil/x.dtd", Some("next")),
    ] {
        assert_eq!(catalog.resolve_system(key).as_deref(), expected, "{key}");
        assert_eq!(catalog.resolve_uri(key).as_deref(), expected, "{key}");
    }
}

#[test]
fn matching_delegates_do_not_fall_through_to_next_catalogs() {
    for (entry, key_attribute, mapping) in [
        ("delegateSystem", "systemIdStartString", "system systemId"),
        ("delegatePublic", "publicIdStartString", "public publicId"),
        ("delegateURI", "uriStartString", "uri name"),
    ] {
        let main = format!(
            "<catalog><{entry} {key_attribute}='urn:owned:' catalog='delegate.xml'/>\
             <nextCatalog catalog='next.xml'/></catalog>"
        );
        let next = format!(
            "<catalog><{mapping}='urn:owned:item' uri='wrong'/>\
             <{mapping}='urn:other:item' uri='fallback'/></catalog>"
        );
        let catalog = Catalog::parse(&main, |href| {
            Ok(match href {
                "delegate.xml" => Some("<catalog/>".into()),
                "next.xml" => Some(next.clone()),
                _ => None,
            })
        })
        .unwrap();
        let resolve = |key| match entry {
            "delegateSystem" => catalog.resolve_system(key),
            "delegatePublic" => catalog.resolve_public(key),
            _ => catalog.resolve_uri(key),
        };
        assert_eq!(resolve("urn:owned:item"), None, "{entry}");
        assert_eq!(
            resolve("urn:other:item").as_deref(),
            Some("fallback"),
            "{entry}"
        );
    }
}

#[test]
fn longest_matching_delegate_prefix_wins() {
    let main = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <delegateSystem systemIdStartString="urn:" catalog="broad.xml"/>
      <delegateSystem systemIdStartString="urn:specific:" catalog="specific.xml"/>
    </catalog>"#;
    let broad = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <system systemId="urn:specific:item" uri="wrong"/>
    </catalog>"#;
    let specific = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <system systemId="urn:specific:item" uri="right"/>
    </catalog>"#;
    let resolver = |href: &str| match href {
        "broad.xml" => Some(broad.to_string()),
        "specific.xml" => Some(specific.to_string()),
        _ => None,
    };
    let cat = Catalog::parse(main, |href| Ok(resolver(href))).unwrap();
    assert_eq!(
        cat.resolve_system("urn:specific:item").as_deref(),
        Some("right")
    );
}

#[test]
fn equal_length_delegates_preserve_document_order() {
    let main = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <delegateURI uriStartString="urn:x:" catalog="first.xml"/>
      <delegateURI uriStartString="urn:x:" catalog="second.xml"/>
    </catalog>"#;
    let resolver = |href: &str| {
        let uri = match href {
            "first.xml" => "first",
            "second.xml" => "second",
            _ => return None,
        };
        Some(format!(
            r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"><uri name="urn:x:item" uri="{uri}"/></catalog>"#
        ))
    };
    let cat = Catalog::parse(main, |href| Ok(resolver(href))).unwrap();
    assert_eq!(cat.resolve_uri("urn:x:item").as_deref(), Some("first"));
}

#[test]
fn empty_delegate_prefix_is_a_valid_lowest_priority_match() {
    let main = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <delegateSystem systemIdStartString="" catalog="catch-all.xml"/>
    </catalog>"#;
    let sub = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <system systemId="anything" uri="fallback"/>
    </catalog>"#;
    let resolver = |href: &str| (href == "catch-all.xml").then(|| sub.to_string());
    let cat = Catalog::parse(main, |href| Ok(resolver(href))).unwrap();
    assert_eq!(cat.resolve_system("anything").as_deref(), Some("fallback"));
}

#[test]
fn resolves_uri_suffix_delegates_next_catalogs_and_skips_non_catalog_children() {
    let main = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"
                         xmlns:other="urn:other"
                         xml:base="http://example.test/cat/main.xml">
      <other:uri name="ignored" uri="ignored.xml"/>
      <uriSuffix uriSuffix=".rng" uri="/absolute/schema.rng"/>
      <delegatePublic publicIdStartString="-//EXAMPLE//" catalog="sub-public.xml"/>
      <delegateURI uriStartString="urn:sub:" catalog="sub-uri.xml"/>
      <nextCatalog catalog="next.xml"/>
      <mystery name="ignored" uri="ignored.xml"/>
    </catalog>"#;
    let sub_public = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <public publicId="-//EXAMPLE//DTD Demo//EN" uri="public.dtd"/>
    </catalog>"#;
    let sub_uri = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <uri name="urn:sub:doc" uri="sub/doc.xml"/>
    </catalog>"#;
    let next = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <uri name="urn:next" uri="next.xml"/>
    </catalog>"#;
    let resolver = |href: &str| match href {
        "http://example.test/cat/sub-public.xml" => Some(sub_public.to_string()),
        "http://example.test/cat/sub-uri.xml" => Some(sub_uri.to_string()),
        "http://example.test/cat/next.xml" => Some(next.to_string()),
        _ => None,
    };
    let cat = Catalog::parse(main, |href| Ok(resolver(href))).unwrap();
    assert_eq!(
        cat.resolve_uri("http://elsewhere/schema.rng").as_deref(),
        Some("http://example.test/absolute/schema.rng")
    );
    assert_eq!(
        cat.resolve_public("-//EXAMPLE//DTD Demo//EN").as_deref(),
        Some("http://example.test/cat/public.dtd")
    );
    assert_eq!(
        cat.resolve_uri("urn:sub:doc").as_deref(),
        Some("http://example.test/cat/sub/doc.xml")
    );
    assert_eq!(
        cat.resolve_uri("urn:next").as_deref(),
        Some("http://example.test/cat/next.xml")
    );
    assert_eq!(cat.resolve_uri("ignored"), None);
}

#[test]
fn skips_unloadable_malformed_or_incomplete_entries() {
    let main = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <system systemId="missing-uri"/>
      <uri uri="missing-name.xml"/>
      <delegateSystem systemIdStartString="urn:bad:" catalog="bad.xml"/>
      <delegateURI catalog="missing-start.xml"/>
      <nextCatalog catalog="missing.xml"/>
      <nextCatalog catalog="bad.xml"/>
    </catalog>"#;
    let resolver = |href: &str| (href == "bad.xml").then(|| "<catalog><broken>".to_string());
    let cat = Catalog::parse(main, |href| Ok(resolver(href))).unwrap();
    assert_eq!(cat.resolve_system("missing-uri"), None);
    assert_eq!(cat.resolve_uri("missing-name.xml"), None);
    assert_eq!(cat.resolve_system("urn:bad:thing"), None);
}

#[test]
fn absolute_scheme_references_and_depth_limit() {
    let absolute = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"
                             xml:base="http://base.example/catalog.xml">
      <uri name="urn:absolute" uri="git+ssh://host/path.xml"/>
      <nextCatalog catalog="loop.xml"/>
    </catalog>"#;
    let resolver =
        |href: &str| (href == "http://base.example/loop.xml").then(|| absolute.to_string());
    let cat = Catalog::parse(absolute, |href| Ok(resolver(href))).unwrap();
    assert_eq!(
        cat.resolve_uri("urn:absolute").as_deref(),
        Some("git+ssh://host/path.xml")
    );
    assert_eq!(cat.resolve_uri("urn:missing"), None);
}

/// A `nextCatalog` chain of 18 distinct hrefs (no cycle) exceeds `MAX_CATALOG_DEPTH` (16): the
/// 17th catalog in the chain (the deepest one actually loaded) still resolves its own entry, but
/// its attempt to load the 18th is refused by the depth budget before the resolver even runs.
#[test]
fn next_catalog_chain_stops_at_depth_limit() {
    const DEPTH: usize = 18;
    let catalogs: Vec<String> = (1..=DEPTH)
        .map(|level| {
            format!(
                r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"
                         xml:base="http://base.example/level{level}/">
                  <uri name="urn:level{level}" uri="entry.xml"/>
                  <nextCatalog catalog="next.xml"/>
                </catalog>"#
            )
        })
        .collect();
    let resolver = |href: &str| {
        for (level, catalog) in catalogs.iter().enumerate().take(DEPTH).skip(1) {
            let expected = format!("http://base.example/level{level}/next.xml");
            if href == expected {
                return Some(catalog.clone());
            }
        }
        None
    };
    let cat = Catalog::parse(&catalogs[0], |href| Ok(resolver(href))).unwrap();
    assert_eq!(
        cat.resolve_uri("urn:level17").as_deref(),
        Some("http://base.example/level17/entry.xml"),
        "the 17th chained catalog is still within the depth budget"
    );
    assert_eq!(
        cat.resolve_uri("urn:level18"),
        None,
        "the 18th chained catalog exceeds MAX_CATALOG_DEPTH and is never loaded"
    );
}

#[test]
fn catalog_uris_are_normalized_and_checked_for_control_characters_before_resolver() {
    let main = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <nextCatalog catalog="HTTPS://TRUSTED.EXAMPLE/catalogs/%2e%2e/secret.xml"/>
      <nextCatalog catalog="https://trusted.example/catalogs/../sibling.xml"/>
      <delegateURI uriStartString="urn:x:" catalog="HTTPS://TRUSTED.EXAMPLE/dir/./%73ub.xml"/>
    </catalog>"#;
    let mut seen = Vec::new();
    let _ = Catalog::parse(main, |href| {
        seen.push(href.to_string());
        Ok(None)
    })
    .unwrap();
    assert_eq!(
        seen,
        [
            "https://trusted.example/secret.xml",
            "https://trusted.example/sibling.xml",
            "https://trusted.example/dir/sub.xml",
        ]
    );

    // Control characters in @catalog or xml:base must fail before the resolver runs.
    for catalog in [
        r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"><nextCatalog catalog="https://trusted.example/a&#x0A;b.xml"/></catalog>"#,
        r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog" xml:base="https://trusted.example/a&#x09;/"><nextCatalog catalog="b.xml"/></catalog>"#,
        "<catalog xmlns=\"urn:oasis:names:tc:entity:xmlns:xml:catalog\"><nextCatalog catalog=\"https://trusted.example/a\u{202E}b.xml\"/></catalog>",
    ] {
        let mut called = false;
        let error = Catalog::parse(catalog, |_| {
            called = true;
            Ok(None)
        })
        .unwrap_err();
        assert!(!called);
        assert!(error.to_string().contains("control characters"), "{error}");
    }

    // Aliased cycles (case, percent-encoded unreserved chars, dot-segments) must break immediately.
    let cycle_a = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <nextCatalog catalog="HTTPS://TRUSTED.EXAMPLE/sub/%2e%2e/%61.xml"/>
    </catalog>"#;
    let root = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <nextCatalog catalog="https://trusted.example/a.xml"/>
    </catalog>"#;
    let mut loads = 0usize;
    Catalog::parse(root, |href| {
        assert_eq!(href, "https://trusted.example/a.xml");
        loads += 1;
        Ok(Some(cycle_a.to_string()))
    })
    .unwrap();
    assert_eq!(loads, 1);
}

#[test]
fn equal_length_prefix_and_suffix_ties_keep_document_order() {
    let main = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
      <rewriteSystem systemIdStartString="urn:tied:" rewritePrefix="file:///first-sys/"/>
      <rewriteSystem systemIdStartString="urn:tied:" rewritePrefix="file:///second-sys/"/>
      <rewriteURI uriStartString="urn:tied:" rewritePrefix="file:///first-uri/"/>
      <rewriteURI uriStartString="urn:tied:" rewritePrefix="file:///second-uri/"/>
      <systemSuffix systemIdSuffix=".dtd" uri="file:///first.dtd"/>
      <systemSuffix systemIdSuffix=".dtd" uri="file:///second.dtd"/>
      <uriSuffix uriSuffix=".xsd" uri="file:///first.xsd"/>
      <uriSuffix uriSuffix=".xsd" uri="file:///second.xsd"/>
      <delegateSystem systemIdStartString="urn:del:" catalog="first-sys.xml"/>
      <delegateSystem systemIdStartString="urn:del:" catalog="second-sys.xml"/>
      <delegateURI uriStartString="urn:del:" catalog="first-uri.xml"/>
      <delegateURI uriStartString="urn:del:" catalog="second-uri.xml"/>
    </catalog>"#;
    let catalog = Catalog::parse(main, |href| {
        Ok(match href {
            "first-sys.xml" => Some(
                r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
                  <system systemId="urn:del:doc" uri="file:///del-first-sys"/>
                </catalog>"#
                    .to_string(),
            ),
            "second-sys.xml" => Some(
                r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
                  <system systemId="urn:del:doc" uri="file:///del-second-sys"/>
                </catalog>"#
                    .to_string(),
            ),
            "first-uri.xml" => Some(
                r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
                  <uri name="urn:del:doc" uri="file:///del-first-uri"/>
                </catalog>"#
                    .to_string(),
            ),
            "second-uri.xml" => Some(
                r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
                  <uri name="urn:del:doc" uri="file:///del-second-uri"/>
                </catalog>"#
                    .to_string(),
            ),
            _ => None,
        })
    })
    .unwrap();
    assert_eq!(
        catalog.resolve_system("urn:tied:item").as_deref(),
        Some("file:///first-sys/item")
    );
    assert_eq!(
        catalog.resolve_uri("urn:tied:item").as_deref(),
        Some("file:///first-uri/item")
    );
    assert_eq!(
        catalog.resolve_system("urn:other:file.dtd").as_deref(),
        Some("file:///first.dtd")
    );
    assert_eq!(
        catalog.resolve_uri("urn:other:file.xsd").as_deref(),
        Some("file:///first.xsd")
    );
    assert_eq!(
        catalog.resolve_system("urn:del:doc").as_deref(),
        Some("file:///del-first-sys")
    );
    assert_eq!(
        catalog.resolve_uri("urn:del:doc").as_deref(),
        Some("file:///del-first-uri")
    );
}

#[test]
fn catalog_entries_support_is_empty_extend_iteration_equality_and_hashing() {
    use exemel::CatalogEntry;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash as _, Hasher as _};

    assert!(Catalog::new().is_empty());

    let sub: Catalog =
        iter::once(CatalogEntry::System("urn:sub:sys".into(), "sub.dtd".into())).collect();
    assert!(!sub.is_empty());

    let entries = vec![
        CatalogEntry::System("urn:sys:1".into(), "sys.dtd".into()),
        CatalogEntry::Public("-//EX//DTD//EN".into(), "pub.dtd".into()),
        CatalogEntry::Uri("urn:uri:1".into(), "uri.xml".into()),
        CatalogEntry::RewriteSystem("urn:rsys:".into(), "local/sys/".into()),
        CatalogEntry::RewriteUri("urn:ruri:".into(), "local/uri/".into()),
        CatalogEntry::SystemSuffix(".sdtd".into(), "suffix.dtd".into()),
        CatalogEntry::UriSuffix(".sxml".into(), "suffix.xml".into()),
        CatalogEntry::DelegateSystem("urn:dsys:".into(), sub.clone()),
        CatalogEntry::DelegatePublic("-//DEL//".into(), sub.clone()),
        CatalogEntry::DelegateUri("urn:duri:".into(), sub.clone()),
        CatalogEntry::Next(sub.clone()),
    ];

    let from_iter: Catalog = entries.clone().into_iter().collect();
    let mut extended = Catalog::new();
    extended.extend(entries.clone());

    assert_eq!(from_iter, extended);
    assert_ne!(from_iter, Catalog::new());

    let hash_of = |value: &Catalog| {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    };
    assert_eq!(hash_of(&from_iter), hash_of(&extended));

    let expected_borrowed = vec![
        CatalogEntry::System("urn:sys:1", "sys.dtd"),
        CatalogEntry::Public("-//EX//DTD//EN", "pub.dtd"),
        CatalogEntry::Uri("urn:uri:1", "uri.xml"),
        CatalogEntry::RewriteSystem("urn:rsys:", "local/sys/"),
        CatalogEntry::RewriteUri("urn:ruri:", "local/uri/"),
        CatalogEntry::SystemSuffix(".sdtd", "suffix.dtd"),
        CatalogEntry::UriSuffix(".sxml", "suffix.xml"),
        CatalogEntry::DelegateSystem("urn:dsys:", &sub),
        CatalogEntry::DelegatePublic("-//DEL//", &sub),
        CatalogEntry::DelegateUri("urn:duri:", &sub),
        CatalogEntry::Next(&sub),
    ];
    let borrowed: Vec<_> = from_iter.iter().collect();
    let owned: Vec<_> = extended.into_iter().collect();
    assert_eq!(borrowed, expected_borrowed);
    assert_eq!(owned, entries);
}

#[test]
fn indexed_suffix_miss_and_distinct_length_rewrite_fallback_resolve_cleanly() {
    use exemel::CatalogEntry;

    // 64 equal-length suffixes build a PatternIndex; verify both a hit and a miss.
    let suffix_catalog: Catalog = (0..64)
        .map(|i| CatalogEntry::SystemSuffix(format!(".s{i:03}"), format!("file:///s{i}.dtd")))
        .collect();
    assert_eq!(
        suffix_catalog
            .resolve_system("http://example.test/doc.s017")
            .as_deref(),
        Some("file:///s17.dtd")
    );
    assert_eq!(
        suffix_catalog.resolve_system("http://example.test/unmatched.xml"),
        None
    );

    // 64 rewrite prefixes with 64 distinct lengths exceed PatternIndex's grouping threshold and
    // fall back to linear matching.
    let linear_catalog: Catalog = (0..64)
        .map(|i| {
            let start = format!("http://example.test/{}/", "a".repeat(i + 1));
            CatalogEntry::RewriteSystem(start, format!("file:///m{i}/"))
        })
        .collect();
    assert_eq!(
        linear_catalog
            .resolve_system("http://example.test/aaaa/doc.dtd")
            .as_deref(),
        Some("file:///m3/doc.dtd")
    );
    assert_eq!(
        linear_catalog.resolve_system("http://other.test/doc.dtd"),
        None
    );
}
