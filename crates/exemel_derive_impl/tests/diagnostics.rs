//! Every diagnostic the derive macros can emit, asserted by the text a user actually sees.
//!
//! The failure tests these replace asserted `.is_err()` or `.contains("compile_error")`. Both pass
//! for any error whatsoever, so a message could degrade from "unknown xml attribute `bogus`" to
//! "error" and nothing would notice — and the message *is* the feature. A derive macro that
//! rejects input without saying why is barely better than one that miscompiles it.
//!
//! Two things are checked for each case. First, that the expansion is a genuine `compile_error!`
//! invocation carrying a string literal, which is what makes it the compile error the user sees
//! rather than merely a `Result::Err` inside the crate. Second, that the literal still contains
//! the text that identifies *which* rule was broken.
//!
//! There are no pinned `.stderr` fixtures. CI builds this workspace on both the MSRV and stable,
//! and rustc's rendering of a `compile_error!` — its underlines, notes, and span arrows — differs
//! between them, so fixtures would fail on toolchain movement rather than on a real regression.
//! Extracting the literal is the part of that output this crate is responsible for, and it is
//! compared here.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "diagnostic-message tests"
)]

use exemel_derive_impl::{
    expand_derive_from_xml_element, expand_derive_from_xml_element_borrowed,
    expand_derive_from_xml_events, expand_derive_from_xml_events_borrowed,
    expand_derive_to_xml_element, expand_derive_to_xml_events,
};
use proc_macro2::TokenStream;

/// Which derive an input is run through.
/// A named expansion entry point, so the dispatch table below has a type worth reading.
type Expander = (&'static str, fn(TokenStream) -> TokenStream);

#[test]
fn xmlns_attribute_diagnostics_are_compile_errors_for_all_field_readers_and_writers() {
    let expected = "the unprefixed `xmlns` attribute is reserved for namespace declarations";
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_element_borrowed,
        expand_derive_from_xml_events,
        expand_derive_from_xml_events_borrowed,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        assert_eq!(
            message(expand, "struct Bad { #[xml(attribute)] xmlns: String }"),
            expected
        );
    }
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        assert_eq!(
            message(expand, "#[xml(tag = \"xmlns\")] enum Bad { A }"),
            expected
        );
    }
}

/// The message inside the `compile_error! { "..." }` the expansion produced.
///
/// Panics if the expansion succeeded, or produced something other than a `compile_error!`
/// invocation with a string literal — because in either case the user does not get the diagnostic
/// this crate believes it is emitting.
fn message(expand: fn(TokenStream) -> TokenStream, src: &str) -> String {
    diagnostic(expand, src).1
}

fn diagnostic(expand: fn(TokenStream) -> TokenStream, src: &str) -> (proc_macro2::Span, String) {
    let tokens = expand(src.parse::<TokenStream>().expect("test input parses"));
    let item: syn::ItemMacro = syn::parse2(tokens).unwrap_or_else(|err| panic!("{src}: {err}"));
    let name = &item.mac.path.segments.last().unwrap().ident;
    assert_eq!(name, "compile_error", "expansion for {src:?}");
    let text: syn::LitStr = syn::parse2(item.mac.tokens).unwrap();
    (name.span(), text.value())
}

#[track_caller]
fn assert_diagnostic_at(
    expand: fn(TokenStream) -> TokenStream,
    src: &str,
    marker: &str,
    expected: &str,
) {
    let (span, actual) = diagnostic(expand, src);
    assert_eq!(actual, expected, "{src}");
    let start = span.start();
    let line = src.lines().nth(start.line - 1).unwrap();
    assert!(
        line[start.column..].starts_with(marker),
        "{src}: {start:?}, expected {marker}"
    );
}

#[test]
fn namespace_binding_diagnostics_explain_reserved_prefix_and_empty_uri() {
    let expand = expand_derive_to_xml_element;
    let xmlns =
        "the `http://www.w3.org/2000/xmlns/` namespace is reserved for namespace declarations";
    for (option, field_mode, marker, expected) in [
        (
            r#"namespace = """#,
            "",
            r#""""#,
            "`namespace` must not be empty; omit it for a name in no namespace",
        ),
        (
            r#"namespace = "http://www.w3.org/2000/xmlns/""#,
            "attribute, ",
            r#""http://www.w3.org/2000/xmlns/""#,
            xmlns,
        ),
        (
            r#"namespace = "urn:test", prefix = "xmlns""#,
            "",
            r#""xmlns""#,
            "the `xmlns` prefix is reserved for namespace declarations",
        ),
        (
            r#"namespace = "urn:test", prefix = "xml""#,
            "attribute, ",
            r#""xml""#,
            "the `xml` prefix can be bound only to `http://www.w3.org/XML/1998/namespace`",
        ),
    ] {
        assert_diagnostic_at(
            expand,
            &format!("#[xml({option})] struct Record {{ value: u32 }}"),
            marker,
            expected,
        );
        assert_diagnostic_at(
            expand,
            &format!("struct Record {{ #[xml({field_mode}{option})] value: u32 }}"),
            marker,
            expected,
        );
    }
    assert_diagnostic_at(
        expand,
        r#"#[xml(namespace = "http://www.w3.org/XML/1998/namespace")] struct Record { value: u32 }"#,
        r#""http://www.w3.org/XML/1998/namespace""#,
        r#"`http://www.w3.org/XML/1998/namespace` requires `prefix = "xml"`"#,
    );
    assert_diagnostic_at(
        expand,
        r#"struct Record { #[xml(namespace = "http://www.w3.org/XML/1998/namespace", prefix = "x")] value: u32 }"#,
        r#""x""#,
        "`http://www.w3.org/XML/1998/namespace` can be bound only to the `xml` prefix",
    );
    assert_diagnostic_at(
        expand,
        r#"enum Record { #[xml(namespace = "http://www.w3.org/2000/xmlns/")] Value(u32) }"#,
        r#""http://www.w3.org/2000/xmlns/""#,
        xmlns,
    );
}

#[test]
fn invalid_ncname_diagnostics_point_to_the_offending_literal() {
    for (input, literal, ch) in [
        (
            r#"#[xml(rename = "\u{80}")] struct Record { value: u32 }"#,
            r#""\u{80}""#,
            '\u{80}',
        ),
        (
            r#"struct Record { #[xml(rename = "\u{300}")] value: u32 }"#,
            r#""\u{300}""#,
            '\u{300}',
        ),
        (
            r#"#[xml(namespace = "urn:test", prefix = "\u{F0000}")] struct Record { value: u32 }"#,
            r#""\u{F0000}""#,
            '\u{F0000}',
        ),
    ] {
        assert_diagnostic_at(
            expand_derive_to_xml_element,
            input,
            literal,
            &format!("`{ch}` is not a valid XML local name or namespace prefix (NCName)"),
        );
    }
}

#[test]
fn malformed_xml_options_report_the_rule_and_source_location() {
    let expand = expand_derive_to_xml_element;
    let namespace = "`xml(prefix = ...)` requires `namespace = ...`";
    for (input, marker, expected) in [
        (
            "struct Record { #[xml(attribut)] id: u32 }",
            "attribut)",
            "unsupported field xml attribute `attribut`; expected one of `attribute`, `text`, `rename`, `namespace`, `prefix`, `nested`, `scalar`",
        ),
        (
            r#"struct Record { #[xml(prefix = "p")] id: u32 }"#,
            "#[xml",
            namespace,
        ),
        (
            r#"#[xml(prefix = "p")] struct Record { id: u32 }"#,
            r#""p""#,
            namespace,
        ),
        (
            "struct Record { #[xml(attribute, text)] id: u32 }",
            "#[xml",
            "xml field cannot be both attribute and text",
        ),
    ] {
        assert_diagnostic_at(expand, input, marker, expected);
    }
}

#[test]
fn remote_adapters_reject_flatten_and_catch_all_fields() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        for field in [
            "#[xml(flatten)] fields: Fields",
            "#[xml(catch_all = \"attributes\")] fields: Attributes",
            "#[xml(catch_all = \"children\")] fields: Children",
            "#[xml(catch_all = \"text\")] fields: Text",
        ] {
            assert_eq!(
                message(
                    expand,
                    &format!("#[xml(remote = \"Remote\")] struct Schema {{ {field} }}")
                ),
                "remote adapters cannot use flatten or catch_all fields"
            );
        }
    }
}

#[test]
fn internal_enum_tags_reject_raw_identifier_payload_collisions() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        assert_eq!(
            message(
                expand,
                r#"#[xml(tag = "type")] enum Record { Value { #[xml(attribute)] r#type: String } }"#
            ),
            "enum tag collides with payload field"
        );
    }
}

#[test]
fn directional_options_reject_unknown_directions_with_exact_diagnostics() {
    for (option, expected) in [
        (
            r#"bound(sideways = "T: Clone")"#,
            "expected read or write bound",
        ),
        (
            r#"rename(sideways = "value")"#,
            "expected read or write name",
        ),
    ] {
        for expand in [
            expand_derive_from_xml_element,
            expand_derive_from_xml_events,
            expand_derive_to_xml_element,
            expand_derive_to_xml_events,
        ] {
            assert_eq!(
                message(
                    expand,
                    &format!("#[xml({option})] struct Record<T> {{ value: T }}")
                ),
                expected
            );
        }
    }

    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        assert_eq!(
            message(
                expand,
                r#"struct Record { #[xml(rename(sideways = "value"))] value: String }"#
            ),
            "expected read or write name"
        );
        assert_eq!(
            message(
                expand,
                r#"struct Record { #[xml(catch_all = "everything")] value: String }"#
            ),
            "catch_all requires attributes, children, or text"
        );
        assert_eq!(
            message(
                expand,
                r#"#[xml(from = "Wire", try_from = "Other")] struct Record { value: String }"#
            ),
            "from and try_from cannot be combined"
        );
    }
}

#[test]
fn unsupported_rename_conventions_report_the_exact_diagnostic() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
        expand_derive_from_xml_element_borrowed,
        expand_derive_from_xml_events_borrowed,
    ] {
        assert_eq!(
            message(
                expand,
                r#"#[xml(rename_all = "Title Case")] struct Record { value: String }"#
            ),
            "unsupported rename_all convention"
        );
    }
}

#[test]
fn adapters_reject_non_element_modes_and_scalar_hooks() {
    for option in [
        "attribute",
        "text",
        "scalar",
        r#"read_with = "read""#,
        r#"write_with = "write""#,
    ] {
        for expand in [
            expand_derive_from_xml_element,
            expand_derive_from_xml_events,
            expand_derive_to_xml_element,
            expand_derive_to_xml_events,
        ] {
            assert_eq!(
                message(
                    expand,
                    &format!(
                        r#"struct Record {{ #[xml(adapter = "Adapter", {option})] value: String }}"#
                    )
                ),
                "an incremental adapter requires an element field and cannot be combined with scalar hooks"
            );
        }
    }
}

#[test]
fn scalar_attribute_fallback_collisions_name_the_original_field() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
    ] {
        for field in [
            r#"#[xml(rename = "id")] value: u32"#,
            r#"#[xml(alias = "id")] value: u32"#,
        ] {
            assert_eq!(
                message(
                    expand,
                    &format!("struct Record {{ #[xml(attribute)] id: String, {field} }}")
                ),
                "attribute fallback `id` also belongs to field `id`"
            );
        }
    }
}

#[test]
fn borrowed_derives_reject_unsupported_shapes_and_incompatible_field_policies() {
    for expand in [
        expand_derive_from_xml_element_borrowed,
        expand_derive_from_xml_events_borrowed,
    ] {
        for (src, expected) in [
            (
                "#[xml(namespace = 7)] struct Record { value: u32 }",
                "expected string literal",
            ),
            (
                "struct Record(#[xml(rename = 7)] u32);",
                "expected string literal",
            ),
            (
                "struct Record { #[xml(attribute)] values: Vec<u32> }",
                "xml attributes cannot be Vec<T>",
            ),
            ("enum Record { Value }", "borrowed derives require a struct"),
            (
                "union Record { value: u32 }",
                "borrowed derives require a struct",
            ),
            (
                "struct Record;",
                "borrowed derives require named fields or a newtype",
            ),
            (
                "struct Record(u32,u32);",
                "borrowed derives require named fields or a newtype",
            ),
            (
                "struct Record { #[xml(flatten)] value: Child }",
                "borrowed flattening requires a manual borrowed mapping",
            ),
            (
                r#"struct Record { #[xml(catch_all = "children")] value: Children }"#,
                "borrowed flattening requires a manual borrowed mapping",
            ),
            (
                "struct Record<'a> { value: &'a str }",
                "borrowed fields require xml(borrow)",
            ),
            (
                r#"struct Record<'a> { #[xml(borrow, read_with = "read")] value: Cow<'a,str> }"#,
                "xml(borrow) uses borrowed mapping traits, not owned read hooks",
            ),
            (
                r#"struct Record<'a> { #[xml(borrow, adapter = "Adapter")] value: Cow<'a,str> }"#,
                "xml(borrow) uses borrowed mapping traits, not owned read hooks",
            ),
            (
                "struct Record { #[xml(attribute, borrow)] value: String }",
                "borrowed attributes/text require &str, &[u8], or Cow",
            ),
        ] {
            assert_eq!(message(expand, src), expected, "{src}");
        }
    }
}

#[test]
fn enums_reject_ambiguous_tag_layouts_and_invalid_fallbacks() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        for (src, expected) in [
            (
                r#"#[xml(content = "payload")] enum Choice { Unit }"#,
                "incompatible enum tag configuration",
            ),
            (
                "#[xml(tag_child)] enum Choice { Unit }",
                "incompatible enum tag configuration",
            ),
            (
                r#"#[xml(tag = "kind", late_tag)] enum Choice { Unit }"#,
                "incompatible enum tag configuration",
            ),
            (
                r#"#[xml(tag = "kind", untagged)] enum Choice { Unit }"#,
                "incompatible enum tag configuration",
            ),
            (
                "#[xml(namespace = \"urn:bad\\u{0000}\")] enum Choice { Unit }",
                "`namespace` must contain only legal XML 1.0 characters",
            ),
            (
                "#[xml(namespace = \"urn:bad\\u{000B}\")] enum Choice { Unit }",
                "`namespace` must contain only legal XML 1.0 characters",
            ),
            (
                r#"#[xml(tag = "kind", content = "kind")] enum Choice { Unit }"#,
                "enum tag and content names must differ",
            ),
            (
                "#[xml(transparent)] enum Choice { Unit }",
                "enums cannot be transparent",
            ),
            ("enum Choice {}", "XML enums require at least one variant"),
            (
                "enum Choice { #[xml(other)] Value(u32) }",
                "exactly one unit variant may use xml(other)",
            ),
            (
                "enum Choice { #[xml(other)] First, #[xml(other)] Second }",
                "exactly one unit variant may use xml(other)",
            ),
            (
                r#"enum Choice { #[xml(rename = "same")] First, #[xml(rename = "same")] Second }"#,
                "duplicate XML variant name or alias",
            ),
            (
                "enum Choice { Value(#[xml(attribute)] u32) }",
                "transparent fields cannot have xml mapping attributes; configure the inner type or use serialization::Scalar<T>",
            ),
            (
                r#"#[xml(tag = "kind")] enum Choice { Value { #[xml(attribute)] kind: u32 } }"#,
                "enum tag collides with payload field",
            ),
            (
                r#"#[xml(tag = "kind", tag_child)] enum Choice { Value { kind: u32 } }"#,
                "enum tag collides with payload field",
            ),
            (
                "#[xml(untagged)] enum Choice { Value { count: u32, #[xml(non_replayable)] value: u32 } }",
                "untagged variants cannot use non-replayable adapters",
            ),
            (
                r#"#[xml(remote = "Remote")] enum Choice { Unit }"#,
                "remote adapters require a local struct schema",
            ),
        ] {
            assert_eq!(message(expand, src), expected, "{src}");
        }
        for (src, marker, expected) in [
            (
                r#"#[xml(tag = "kind", tag_child)] enum Choice { Pair(u32, u32) }"#,
                "Pair",
                "internal child tags require named or unit payloads; use adjacent content for other shapes",
            ),
            (
                r#"#[xml(tag = "kind")] enum Choice { Value { #[xml(attribute, rename = "kind")] code: String } }"#,
                "#[xml(attribute",
                "enum tag collides with payload field",
            ),
            (
                "#[xml(untagged)] enum Choice { #[xml(non_replayable)] Value(u32) }",
                "#[xml(non_replayable",
                "untagged variants cannot use non-replayable adapters",
            ),
        ] {
            assert_diagnostic_at(expand, src, marker, expected);
        }
    }
}

#[test]
fn malformed_enum_variant_options_report_the_original_error() {
    for (src, expected) in [
        (
            "enum Choice { #[xml(rename =)] Unit }",
            "unexpected end of input, expected an expression",
        ),
        ("enum Choice { #[xml(other = true)] Unit }", "expected `,`"),
        (
            "enum Choice { #[xml(rename = 42)] Unit }",
            "expected string literal",
        ),
    ] {
        assert_eq!(message(expand_derive_from_xml_element, src), expected);
    }
}

#[test]
fn internal_enum_tags_reject_read_alias_collisions_but_allow_output_names() {
    for (tag, field) in [
        (
            r#"#[xml(tag = "kind")]"#,
            r#"#[xml(attribute, alias = "legacy", alias = "kind")] value: u32"#,
        ),
        (
            r#"#[xml(tag = "kind", tag_child)]"#,
            r#"#[xml(alias = "legacy", alias = "kind")] value: u32"#,
        ),
    ] {
        let src = format!("{tag} enum Choice {{ Value {{ {field} }} }}");
        for expand in [
            expand_derive_from_xml_element,
            expand_derive_from_xml_events,
        ] {
            assert_eq!(
                message(expand, &src),
                "enum tag collides with payload field"
            );
        }
        for expand in [expand_derive_to_xml_element, expand_derive_to_xml_events] {
            let tokens = expand(src.parse().unwrap());
            assert!(!tokens.to_string().contains("compile_error"), "{src}");
            assert!(syn::parse2::<syn::File>(tokens).is_ok(), "{src}");
        }
    }
}

#[test]
fn variant_payload_errors_and_directional_tag_collisions_are_reported() {
    let input = r#"#[xml(tag = "kind")]
        enum Choice {
            Named { #[xml(attribute, rename(read = "read_value", write = "kind"))] value: u32 }
        }"#;
    let alias = r#"enum Choice {
        #[xml(alias = "Second")]
        First,
        Second,
    }"#;
    for (read, expand) in [
        (
            true,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
        (false, expand_derive_to_xml_element),
        (false, expand_derive_to_xml_events),
    ] {
        if read {
            let tokens = expand(input.parse().unwrap());
            assert!(!tokens.to_string().contains("compile_error"));
            assert_eq!(
                message(expand, alias),
                "duplicate XML variant name or alias"
            );
        } else {
            assert_eq!(
                message(expand, input),
                "enum tag collides with payload field"
            );
            let tokens = expand(alias.parse().unwrap());
            assert!(!tokens.to_string().contains("compile_error"));
        }
        assert_eq!(
            message(
                expand,
                "enum Choice { Named { #[xml(attribute)] values: Vec<u32> } }"
            ),
            "xml attributes cannot be Vec<T>"
        );
    }
}

#[test]
fn flattened_mappings_reject_conflicting_names_adapters_and_duplicate_captures() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        assert_eq!(
            message(
                expand,
                "#[xml(transparent)] struct Record { #[xml(flatten)] value: Child }"
            ),
            "flattened structs cannot be transparent"
        );
        for option in [
            "attribute",
            "text",
            r#"rename = "value""#,
            r#"namespace = "urn:x""#,
            r#"prefix = "p""#,
            r#"alias = "old""#,
            r#"adapter = "Adapter""#,
            r#"read_with = "read""#,
            r#"write_with = "write""#,
        ] {
            assert_eq!(
                message(
                    expand,
                    &format!("struct Record {{ #[xml(flatten, {option})] value: Child }}")
                ),
                "flatten and catch_all fields use their contained mapping names, not field names or adapters"
            );
        }
        for category in ["attributes", "text"] {
            assert_diagnostic_at(
                expand,
                &format!(
                    "struct Record {{ #[xml(catch_all = \"{category}\")] first: Capture,\n    #[xml(catch_all = \"{category}\")] second: Capture }}"
                ),
                &format!("#[xml(catch_all = \"{category}\")] second"),
                "only one catch-all field is allowed per XML category",
            );
        }
    }
}

/// Assert that every owned derive rejects `src` with a message containing `expected`.
#[track_caller]
fn assert_rejected(src: &str, expected: &str) {
    let expanders: [Expander; 4] = [
        ("ToXmlElement", expand_derive_to_xml_element),
        ("FromXmlElement", expand_derive_from_xml_element),
        ("ToXmlEvents", expand_derive_to_xml_events),
        ("FromXmlEvents", expand_derive_from_xml_events),
    ];
    for (name, expand) in expanders {
        let got = message(expand, src);
        assert!(
            got.contains(expected),
            "{name} on {src:?}\n  expected a message containing {expected:?}\n  got {got:?}"
        );
    }
}

#[test]
fn all_generators_reject_analyzed_but_unsupported_shapes() {
    let expanders: &[Expander] = &[
        ("ToXmlElement", expand_derive_to_xml_element),
        ("FromXmlElement", expand_derive_from_xml_element),
        ("ToXmlEvents", expand_derive_to_xml_events),
        ("FromXmlEvents", expand_derive_from_xml_events),
    ];
    for (name, expand) in expanders {
        assert_eq!(
            message(*expand, "union U { a: u32, b: f32 }"),
            format!("{name} requires a struct")
        );
    }
}

#[test]
fn shared_analysis_preserves_direction_specific_validation() {
    let inputs = [
        (
            "struct S<'a> { a: &'a str }",
            true,
            "FromXmlElement cannot derive borrowed field types; use an owned type such as String",
        ),
        (
            r#"#[xml(namespace = "urn:root", prefix = "p")]
               struct S { #[xml(attribute, namespace = "urn:attr", prefix = "p")] a: u32 }"#,
            false,
            "attribute namespace prefix `p` conflicts with the container namespace prefix",
        ),
    ];
    for (src, read_rejected, expected) in inputs {
        for (read, expand) in [
            (
                true,
                expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
            ),
            (true, expand_derive_from_xml_events),
            (false, expand_derive_to_xml_element),
            (false, expand_derive_to_xml_events),
        ] {
            if read == read_rejected {
                assert!(message(expand, src).contains(expected));
            } else {
                let tokens = expand(src.parse().unwrap()).to_string();
                assert!(!tokens.contains("compile_error"), "{tokens}");
            }
        }
    }
}

#[test]
fn validation_order_is_shared_without_changing_existing_diagnostics() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        let tokens = expand(
            "#[xml(bogus)] struct S { #[xml(attribute, text)] a: String }"
                .parse()
                .unwrap(),
        );
        assert!(tokens.to_string().contains("bogus"));
        assert_eq!(
            message(expand, "struct S { #[xml(attribute, text)] a: Vec<u8> }"),
            "xml field cannot be both attribute and text"
        );
    }
}

#[test]
fn optional_unwrapped_collections_require_a_mapped_newtype() {
    for field in [
        "value: Option<Vec<String>>",
        "value: core::option::Option<alloc::vec::Vec<u32>>",
        "#[xml(nested)] value: Option<Vec<T>>",
        "#[xml(scalar)] value: Option<Vec<T>>",
    ] {
        assert_rejected(
            &format!("struct S<T> {{ {field} }}"),
            "optional Vec fields cannot distinguish absent from empty collections; wrap the Vec in a mapped newtype",
        );
    }
}

#[test]
fn xsi_nil_is_reserved_only_as_an_attribute_by_expanded_name() {
    let expected = "the xsi:nil attribute is reserved for optional values; use Option<T> instead";
    for field in [
        r#"#[xml(attribute, namespace = "http://www.w3.org/2001/XMLSchema-instance")] nil: bool"#,
        r#"#[xml(attribute, namespace = "http://www.w3.org/2001/XMLSchema-instance", rename = "nil", prefix = "n")] value: Option<bool>"#,
    ] {
        assert_rejected(&format!("struct S {{ {field} }}"), expected);
        for expand in [
            expand_derive_from_xml_element_borrowed,
            expand_derive_from_xml_events_borrowed,
        ] {
            assert_eq!(
                message(expand, &format!("struct S {{ {field} }}")),
                expected
            );
        }
    }
    for field in [
        r#"#[xml(attribute, namespace = "http://www.w3.org/2001/XMLSchema-instance", alias = "nil")] flag: bool"#,
        r#"#[xml(attribute, namespace = "http://www.w3.org/2001/XMLSchema-instance", prefix = "xsi", alias = "nil")] flag: bool"#,
        r#"#[xml(attribute, namespace = "http://www.w3.org/2001/XMLSchema-instance", prefix = "n", alias = "nil")] flag: Option<bool>"#,
        r#"#[xml(attribute, namespace = "http://www.w3.org/2001/XMLSchema-instance", rename(read = "nil", write = "flag"))] flag: bool"#,
    ] {
        for expand in [
            expand_derive_from_xml_element,
            expand_derive_from_xml_events,
            expand_derive_from_xml_element_borrowed,
            expand_derive_from_xml_events_borrowed,
        ] {
            assert_eq!(
                message(expand, &format!("struct S {{ {field} }}")),
                expected
            );
        }
    }
    for field in [
        r#"#[xml(namespace = "http://www.w3.org/2001/XMLSchema-instance", rename = "nil")] value: bool"#,
        r#"#[xml(attribute, namespace = "urn:other", prefix = "xsi", rename = "nil")] value: bool"#,
        r#"#[xml(attribute, namespace = "urn:other", prefix = "xsi", alias = "nil")] value: bool"#,
        "#[xml(attribute)] nil: bool",
        r#"#[xml(attribute, namespace = "http://www.w3.org/2001/XMLSchema-instance", rename = "type")] value: String"#,
    ] {
        for expand in [
            expand_derive_from_xml_element,
            expand_derive_from_xml_events,
            expand_derive_from_xml_element_borrowed,
            expand_derive_from_xml_events_borrowed,
            expand_derive_to_xml_element,
            expand_derive_to_xml_events,
        ] {
            let tokens = expand(format!("struct S {{ {field} }}").parse().unwrap()).to_string();
            assert!(!tokens.contains("compile_error"), "{tokens}");
        }
    }
}

#[test]
fn transparent_mappings_reject_conflicting_policies() {
    for src in [
        "#[xml(transparent)] struct Unit;",
        "#[xml(transparent)] struct Empty {}",
        "#[xml(transparent)] struct Many { first: u32, second: u32 }",
    ] {
        assert_rejected(src, "`xml(transparent)` requires exactly one field");
    }
    for src in [
        "#[xml(transparent, deny_unknown)] struct Named { value: u32 }",
        "#[xml(deny_unknown)] struct Newtype(u32);",
    ] {
        assert_rejected(
            src,
            "`xml(deny_unknown)` cannot be combined with a transparent mapping",
        );
    }
    for src in [
        "#[xml(transparent)] struct Named { #[xml(attribute)] value: u32 }",
        "struct Newtype(#[xml(text)] u32);",
        "#[xml(transparent)] struct Named { #[xml(rename = \"inner\")] value: u32 }",
        "struct Newtype(#[xml(scalar)] Custom);",
        "struct Newtype(#[xml(bogus)] Custom);",
    ] {
        assert_rejected(src, "transparent fields cannot have xml mapping attributes");
    }
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
    ] {
        assert!(message(expand, "struct Borrowed<'a>(&'a str);").contains("borrowed field types"));
    }
}

#[test]
fn non_structs_are_rejected_by_name() {
    assert_diagnostic_at(
        expand_derive_to_xml_element,
        "union E { a: u32 }",
        "E",
        "ToXmlElement requires a struct",
    );
    assert_diagnostic_at(
        expand_derive_from_xml_element,
        "union E { a: u32 }",
        "E",
        "FromXmlElement requires a struct",
    );
}

#[test]
fn positional_fields_reject_named_mapping_policies() {
    assert_diagnostic_at(
        expand_derive_to_xml_element,
        "struct T(#[xml(attribute)] u32, String);",
        "#[xml",
        "ordered tuple fields cannot have xml mapping attributes; configure the inner type or use serialization::Scalar<T>",
    );
    assert_diagnostic_at(
        expand_derive_from_xml_element,
        "#[xml(transparent)] struct EmptyTuple();",
        "EmptyTuple",
        "`xml(transparent)` requires exactly one field",
    );
    for src in [
        "struct T(#[xml(attribute)] u32, u32);",
        "struct T(u32, #[xml(rename = \"other\")] String);",
        "struct T(#[xml(scalar)] Custom, u32);",
    ] {
        assert_rejected(
            src,
            "ordered tuple fields cannot have xml mapping attributes",
        );
    }
    for src in [
        "#[xml(transparent)] struct T(u32, u32);",
        "#[xml(transparent)] struct T();",
    ] {
        assert_rejected(src, "`xml(transparent)` requires exactly one field");
    }
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
    ] {
        assert!(message(expand, "struct T<'a>(&'a str, u32);").contains("borrowed field types"));
    }
}

#[test]
fn positional_generators_accept_all_declared_field_counts() {
    for count in [0, 1, 2, 16, 17, 64] {
        let fields = vec!["u32"; count].join(",");
        let src = format!("struct T({fields});");
        for expand in [
            expand_derive_from_xml_element,
            expand_derive_from_xml_events,
            expand_derive_to_xml_element,
            expand_derive_to_xml_events,
        ] {
            let tokens = expand(src.parse().unwrap()).to_string();
            assert!(!tokens.contains("compile_error"), "{tokens}");
            syn::parse_file(&tokens).unwrap();
        }
    }
}

#[test]
fn contradictory_field_attributes_name_the_pair_that_conflicts() {
    assert_rejected(
        "struct S { #[xml(attribute, text)] a: String }",
        "xml field cannot be both attribute and text",
    );
    assert_rejected(
        "struct S { #[xml(nested, scalar)] a: Child }",
        "xml field cannot be both nested and scalar",
    );
}

#[test]
fn cardinality_rules_name_the_shape_that_is_unsupported() {
    assert_rejected(
        "struct S { #[xml(attribute)] a: Vec<String> }",
        "xml attributes cannot be Vec<T>",
    );
    assert_rejected(
        "struct S { #[xml(text)] a: Vec<String> }",
        "xml text cannot be Vec<T>",
    );
    assert_rejected(
        "struct S { #[xml(text)] a: String, #[xml(text)] b: String }",
        "only one xml text field is supported",
    );
    for source in [
        "struct S { #[xml(text)] a: Option<String> }",
        "struct S { #[xml(text)] a: core::option::Option<u32> }",
        "struct S<T> { #[xml(text)] a: Option<T> }",
    ] {
        assert_rejected(
            source,
            "optional xml text fields cannot distinguish absent text from empty text; use an optional child element instead",
        );
    }
}

#[test]
fn naming_and_namespace_rules_name_the_offending_value() {
    assert_rejected(
        r#"struct S { #[xml(prefix = "p")] a: String }"#,
        "`xml(prefix = ...)` requires `namespace = ...`",
    );
    assert_rejected(
        r#"struct S { #[xml(text, rename = "x")] a: String }"#,
        "xml text fields cannot be renamed or namespaced",
    );
    assert_rejected(
        r#"struct S { #[xml(rename = "not a name")] a: String }"#,
        "is not a valid XML local name or namespace prefix (NCName)",
    );
}

/// A duplicate mapping and a prefix collision must both name the *other* field involved. A message
/// that says only "duplicate" leaves the user searching a large struct by hand, which is precisely
/// the degradation an `is_err()` assertion cannot detect.
#[test]
fn collision_diagnostics_name_the_other_field_involved() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
    ] {
        assert_diagnostic_at(
            expand,
            "struct Record { one: u32,\n#[xml(alias = \"one\")] two: u32 }",
            "#[xml",
            "duplicate xml element mapping `one` also used by field `one`",
        );
    }

    let got = message(
        expand_derive_to_xml_element,
        r#"struct S { #[xml(rename = "x")] a: String, #[xml(rename = "x")] b: String }"#,
    );
    assert!(got.contains("duplicate xml"), "{got}");
    assert!(
        got.contains('a'),
        "the message must name the field already using the mapping: {got}"
    );

    let got = message(
        expand_derive_to_xml_element,
        r#"struct S {
            #[xml(attribute, prefix = "p", namespace = "urn:one")] a: String,
            #[xml(attribute, prefix = "p", namespace = "urn:two")] b: String
        }"#,
    );
    assert!(
        got.contains("already used for a different namespace"),
        "{got}"
    );
    assert!(got.contains('a'), "the message must name the field: {got}");
}

#[test]
fn an_unknown_attribute_is_reported_rather_than_ignored() {
    // Silently ignoring an unknown key is the dangerous failure here: a misspelt `#[xml(attr)]`
    // would compile and serialize as a child element.
    for src in [
        "#[xml(bogus)] struct S { a: u32 }",
        "struct S { #[xml(bogus)] a: u32 }",
    ] {
        let got = message(expand_derive_from_xml_element, src);
        assert!(
            got.contains("bogus"),
            "the message must name the attribute that was not understood: {got}"
        );
    }
}

#[test]
fn a_borrowed_field_type_is_rejected_with_the_remedy() {
    let got = message(
        expand_derive_from_xml_element,
        "struct S<'a> { a: &'a str }",
    );
    assert!(got.contains("borrowed"), "{got}");
    assert!(
        got.contains("String"),
        "the message must suggest the owned type to use instead: {got}"
    );
}

/// Every diagnostic must survive the round trip through `syn`'s span machinery as a single string
/// literal. A message built by `format!` that ends up spanning several tokens renders as something
/// the user cannot read, and none of the assertions above would notice.
#[test]
fn every_diagnostic_is_a_single_string_literal() {
    for src in [
        "union E { a: u32 }",
        "struct T(#[xml(attribute)] u32, u32);",
        "struct S { #[xml(attribute, text)] a: String }",
        "struct S { #[xml(attribute)] a: Vec<String> }",
        r#"struct S { #[xml(rename = "not a name")] a: String }"#,
        "#[xml(bogus)] struct S { a: u32 }",
    ] {
        let tokens = expand_derive_from_xml_element(src.parse().unwrap()).to_string();
        assert_eq!(
            tokens.matches('"').count(),
            2,
            "the diagnostic for {src:?} is not one string literal: {tokens}"
        );
    }
}
