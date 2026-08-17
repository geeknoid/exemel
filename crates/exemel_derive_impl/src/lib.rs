//! Code generation for the `exemel_derive` proc-macro crate.
//!
//! [`expand_derive_to_xml_element`] and [`expand_derive_from_xml_element`] generate document mappings.
//! [`expand_derive_to_xml_events`] and [`expand_derive_from_xml_events`] generate event mappings.
//!
//! This crate holds all attribute parsing and token generation for `#[derive(ToXmlElement)]` and
//! `#[derive(FromXmlElement)]` as ordinary `proc_macro2::TokenStream -> proc_macro2::TokenStream`
//! functions, so it can be unit-tested directly (a `proc-macro = true` crate cannot expose
//! `#[test]`-able functions that operate on `proc_macro::TokenStream`, since that type only
//! exists inside an active macro expansion). `exemel_derive` itself is a thin shim that converts
//! between `proc_macro::TokenStream` and `proc_macro2::TokenStream` and delegates here.
//!
//! This crate is an internal implementation detail of `exemel_derive` — it is not meant to be
//! depended on directly and offers no semver stability guarantees of its own.
//!
//! The four owned derives share type and mapping analysis. Named structs keep field-based mappings.
//! Unit structs delegate to `()`. One-field tuple structs, and single-field named structs marked
//! `#[xml(transparent)]`, delegate to their inner mapping without adding an XML element.
//! Transparent fields reject XML field attributes and container `deny_unknown`; those policies
//! belong on the inner mapping. Container names and namespaces still apply to document roots.
//! Other tuple structs map their fields to ordered `item` children, with no field-count ceiling.
//! Enums support external, internal, adjacent, and untagged layouts.
//! Borrowed input derives support named-field structs and newtypes, but not derived flattened mappings.
//!
//! ```
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use quote::quote;
//!
//! let generated = exemel_derive_impl::expand_derive_to_xml_element(quote! {
//!     struct Point {
//!         #[xml(attribute)]
//!         x: i32,
//!         y: i32,
//!     }
//! })
//! .to_string();
//!
//! assert!(generated.contains("to_xml"));
//! # Ok(())
//! # }
//! ```
#![forbid(unsafe_code)]

use proc_macro2::TokenStream;
use syn::{DeriveInput, parse2};

mod attrs;
mod borrowed;
mod container_attrs;
mod conversions;
mod delegation;
mod dom_path;
mod enums;
mod field_mapping;
mod field_mode;
mod field_spec;
mod flatten;
mod from_xml;
mod from_xml_events;
mod kind;
mod mapping_model;
mod mapping_shape;
mod naming;
mod positional;
mod remote;
mod to_xml;
mod to_xml_events;
mod type_model;
mod value_kind;
mod xml_attrs;
mod xml_name;

/// Entry point for `#[derive(ToXmlElement)]`.
///
/// Parses `input` as a `DeriveInput`, expands it into the `to_xml` implementation, and returns a
/// `compile_error!` token stream if `input` is not a supported struct or enum (or otherwise fails
/// to expand). Called by the `exemel_derive` proc-macro crate, which converts to and from
/// `proc_macro::TokenStream` at its boundary.
#[must_use]
#[doc(hidden)]
pub fn expand_derive_to_xml_element(input: TokenStream) -> TokenStream {
    match parse2::<DeriveInput>(input) {
        Ok(input) => to_xml::derive_to_xml_element_tokens(&input),
        Err(e) => e.to_compile_error(),
    }
}

/// Entry point for event-based `#[derive(ToXmlEvents)]`.
#[must_use]
#[doc(hidden)]
pub fn expand_derive_to_xml_events(input: TokenStream) -> TokenStream {
    match parse2::<DeriveInput>(input) {
        Ok(input) => to_xml_events::derive_to_xml_events_tokens(&input),
        Err(error) => error.to_compile_error(),
    }
}

/// Entry point for `#[derive(FromXmlElement)]`.
///
/// Parses `input` as a `DeriveInput`, expands it into the `from_xml` implementation, and returns
/// a `compile_error!` token stream if `input` is not a supported struct or enum (or otherwise
/// fails to expand). Called by the `exemel_derive` proc-macro crate, which converts to and from
/// `proc_macro::TokenStream` at its boundary.
#[must_use]
#[doc(hidden)]
pub fn expand_derive_from_xml_element(input: TokenStream) -> TokenStream {
    match parse2::<DeriveInput>(input) {
        Ok(input) => from_xml::derive_from_xml_element_tokens(&input),
        Err(e) => e.to_compile_error(),
    }
}

/// Entry point for event-based `#[derive(FromXmlEvents)]`.
#[must_use]
#[doc(hidden)]
pub fn expand_derive_from_xml_events(input: TokenStream) -> TokenStream {
    match parse2::<DeriveInput>(input) {
        Ok(input) => from_xml_events::derive_from_xml_events_tokens(&input),
        Err(error) => error.to_compile_error(),
    }
}

/// Entry point for lifetime-aware element decoding.
#[must_use]
#[doc(hidden)]
pub fn expand_derive_from_xml_element_borrowed(input: TokenStream) -> TokenStream {
    parse2::<DeriveInput>(input)
        .and_then(|input| borrowed::expand(&input, false))
        .unwrap_or_else(|error| error.to_compile_error())
}

/// Entry point for lifetime-aware event decoding.
#[must_use]
#[doc(hidden)]
pub fn expand_derive_from_xml_events_borrowed(input: TokenStream) -> TokenStream {
    parse2::<DeriveInput>(input)
        .and_then(|input| borrowed::expand(&input, true))
        .unwrap_or_else(|error| error.to_compile_error())
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::assertions_on_result_states,
        clippy::needless_raw_string_hashes,
        reason = "test code"
    )]

    use syn::{DeriveInput, Ident, Type, parse_str};

    use crate::attrs::parse_container_attrs;
    use crate::field_mode::FieldMode;
    use crate::field_spec::FieldSpec;
    use crate::from_xml::{
        derive_from_xml_element_tokens, expand_from_xml, gen_read_attribute, gen_read_text,
    };
    use crate::kind::Kind;
    use crate::to_xml::{
        derive_to_xml_element_tokens, expand_to_xml, gen_write_attribute, gen_write_text,
    };
    use crate::value_kind::ValueKind;

    fn di(src: &str) -> DeriveInput {
        parse_str(src).unwrap()
    }

    #[test]
    fn derive_token_helpers_render_expansion_errors() {
        assert!(
            derive_to_xml_element_tokens(&di("union E { a: u32 }"))
                .to_string()
                .contains("compile_error")
        );
        assert!(
            derive_from_xml_element_tokens(&di("union T { a: u32, b: u32 }"))
                .to_string()
                .contains("compile_error")
        );
    }

    #[test]
    fn container_rename_namespace_and_prefix_are_parsed() {
        let input = di(
            r#"#[xml(rename = "Root", namespace = "urn:c", prefix = "c")] struct S { name: String }"#,
        );
        let to = expand_to_xml(&input).unwrap().to_string();
        assert!(to.contains("to_xml"));
        assert!(to.contains("Root"));
        assert!(to.contains("urn:c"));
        assert!(to.contains('c'));
        let from = expand_from_xml(&input).unwrap().to_string();
        assert!(from.contains("const ROOT_LOCAL"));
        assert!(from.contains("Some (\"Root\")"));
        assert!(from.contains("const ROOT_NAMESPACE"));
        assert!(from.contains("Some (\"urn:c\")"));
        assert!(!from.contains("parse_document"));
    }

    #[test]
    fn container_and_field_reject_unknown_attributes() {
        // Container attributes are validated during `FromXmlElement` expansion.
        assert!(expand_from_xml(&di("#[xml(bogus)] struct S { a: u32 }")).is_err());
        // Field attributes are validated for both directions.
        assert!(expand_to_xml(&di("struct S { #[xml(bogus)] a: u32 }")).is_err());
        assert!(expand_from_xml(&di("struct S { #[xml(bogus)] a: u32 }")).is_err());
    }

    #[test]
    fn field_nested_and_scalar_attributes() {
        // An explicitly `nested` child and an explicitly `scalar` field both expand.
        let input = di(r#"struct S { #[xml(nested)] child: Child, #[xml(scalar)] code: Wrapper }"#);
        assert!(expand_to_xml(&input).is_ok());
        assert!(expand_from_xml(&input).is_ok());
    }

    #[test]
    fn field_cannot_be_both_nested_and_scalar() {
        let input = di("struct S { #[xml(nested, scalar)] x: T }");
        assert!(expand_to_xml(&input).is_err());
        assert!(expand_from_xml(&input).is_err());
    }

    #[test]
    fn namespaced_optional_and_repeated_children_expand() {
        let input = di(r#"struct S {
                #[xml(namespace = "urn:x", prefix = "x")] one: String,
                #[xml(namespace = "urn:x", prefix = "x")] maybe: Option<String>,
                #[xml(namespace = "urn:x", prefix = "x")] many: Vec<String>
            }"#);
        assert!(expand_to_xml(&input).is_ok());
        assert!(expand_from_xml(&input).is_ok());
    }

    #[test]
    fn expand_covers_field_modes_and_errors() {
        // Optional/Repeated attribute+element, numeric scalar, duplicate namespaces.
        let ok = di(r#"struct S {
            #[xml(attribute)] a: u32,
            #[xml(attribute)] b: Option<String>,
            c: Option<u32>,
            d: Vec<String>,
            e: i64,
            #[xml(namespace = "urn:x", prefix = "x")] f: String,
            #[xml(namespace = "urn:x", prefix = "x")] g: String
        }"#);
        assert!(expand_to_xml(&ok).is_ok());
        assert!(expand_from_xml(&ok).is_ok());

        // Text field cannot be renamed or namespaced.
        let bad_text = di(r#"struct S { #[xml(text, rename = "t")] body: String }"#);
        assert!(expand_to_xml(&bad_text).is_err());

        // Attributes cannot be Vec<T>.
        let bad_vec_attr = di(r#"struct S { #[xml(attribute)] a: Vec<u8> }"#);
        assert!(expand_to_xml(&bad_vec_attr).is_err());

        let tuple = di(r#"struct S(u32, u32);"#);
        assert!(expand_to_xml(&tuple).is_ok());
        assert!(expand_from_xml(&tuple).is_ok());

        let en = di(r#"enum E { A, B }"#);
        assert!(expand_to_xml(&en).is_ok());
        assert!(expand_from_xml(&en).is_ok());
    }

    #[test]
    fn expand_covers_more_field_modes_and_names() {
        // Non-alphanumeric struct-name char routes through the identifier sanitizer.
        let underscore = di(r#"struct My_Struct { a: u32 }"#);
        assert!(expand_to_xml(&underscore).is_ok());

        // Namespace URI containing a quote exercises attribute escaping in codegen.
        let quoted_ns =
            di("struct S { #[xml(namespace = \"urn:a\\\"b\", prefix = \"p\")] name: String }");
        let to = expand_to_xml(&quoted_ns).unwrap().to_string();
        assert!(to.contains("&quot;"), "{to}");

        // Namespace without a prefix emits a default xmlns declaration.
        let default_ns = di(r#"struct S { #[xml(namespace = "urn:d")] name: String }"#);
        assert!(expand_to_xml(&default_ns).is_ok());

        // Optional/repeated non-scalar namespaced children.
        let mixed = di(r#"struct S {
            #[xml(namespace = "urn:x", prefix = "x")] maybe: Option<Child>,
            #[xml(namespace = "urn:x", prefix = "x")] many: Vec<Child>
        }"#);
        assert!(expand_to_xml(&mixed).is_ok());
        assert!(expand_from_xml(&mixed).is_ok());

        // deny_unknown with only element fields (no attribute predicates).
        let only_children =
            di(r#"#[xml(deny_unknown)] struct S { child: Child, items: Vec<String> }"#);
        assert!(expand_from_xml(&only_children).is_ok());

        // deny_unknown with only attribute fields (no child predicates).
        let only_attrs = di(
            r#"#[xml(deny_unknown)] struct S { #[xml(attribute)] a: u32, #[xml(attribute)] b: Option<String> }"#,
        );
        assert!(expand_from_xml(&only_attrs).is_ok());
    }

    #[test]
    fn prefix_without_namespace_is_rejected() {
        let container_prefix = di(r#"#[xml(prefix = "p")] struct S { value: String }"#);
        assert!(parse_container_attrs(&container_prefix.attrs).is_err());

        let field_prefix = di(r#"struct S { #[xml(prefix = "p")] value: String }"#);
        assert!(expand_to_xml(&field_prefix).is_err());
        assert!(expand_from_xml(&field_prefix).is_err());
    }

    #[test]
    fn text_field_cannot_be_renamed_or_namespaced() {
        // Each of rename / namespace / prefix on a text field is independently an error (the guard
        // is a logical OR of the three, not an AND).
        assert!(
            expand_to_xml(&di(
                r#"struct S { #[xml(text, rename = "x")] body: String }"#
            ))
            .is_err()
        );
        assert!(
            expand_to_xml(&di(
                r#"struct S { #[xml(text, namespace = "urn:x", prefix = "p")] body: String }"#
            ))
            .is_err()
        );
        // namespace alone (no prefix) is still an error — each part of the OR guard is independent.
        assert!(
            expand_to_xml(&di(
                r#"struct S { #[xml(text, namespace = "urn:x")] body: String }"#
            ))
            .is_err()
        );
        // A plain text field remains valid.
        assert!(expand_to_xml(&di(r#"struct S { #[xml(text)] body: String }"#)).is_ok());
    }

    #[test]
    fn element_field_may_reuse_container_prefix_for_a_different_namespace() {
        // Only a same-prefix ATTRIBUTE in a different namespace conflicts with the container; an
        // element field reusing the prefix for another namespace is allowed.
        let ok = di(
            r#"#[xml(namespace = "urn:c", prefix = "p")] struct S { #[xml(prefix = "p", namespace = "urn:other", rename = "x")] x: String }"#,
        );
        assert!(
            expand_to_xml(&ok).is_ok(),
            "element reuse of prefix must be allowed"
        );
        // A same-prefix attribute in a different namespace is the actual conflict and must error.
        let bad = di(
            r#"#[xml(namespace = "urn:c", prefix = "p")] struct S { #[xml(attribute, prefix = "p", namespace = "urn:other", rename = "x")] x: u32 }"#,
        );
        assert!(
            expand_to_xml(&bad).is_err(),
            "attribute prefix conflict must error"
        );
    }

    #[test]
    fn expand_rejects_conflicting_and_invalid_field_modes() {
        // A field cannot be both an attribute and text.
        let attr_text = di(r#"struct S { #[xml(attribute, text)] x: String }"#);
        assert!(expand_to_xml(&attr_text).is_err());
        assert!(expand_from_xml(&attr_text).is_err());

        // A text field cannot be a Vec<T>.
        let text_vec = di(r#"struct S { #[xml(text)] x: Vec<String> }"#);
        assert!(expand_to_xml(&text_vec).is_err());
        assert!(expand_from_xml(&text_vec).is_err());

        // Only one text field is supported.
        let two_text = di(r#"struct S { #[xml(text)] a: String, #[xml(text)] b: String }"#);
        assert!(expand_to_xml(&two_text).is_err());
        assert!(expand_from_xml(&two_text).is_err());

        // Two fields cannot bind to the same XML element or attribute mapping.
        let duplicate_element = di(r#"struct S { a: String, #[xml(rename = "a")] b: String }"#);
        assert!(expand_to_xml(&duplicate_element).is_err());
        assert!(expand_from_xml(&duplicate_element).is_err());

        let duplicate_repeated =
            di(r#"struct S { a: Vec<String>, #[xml(rename = "a")] b: String }"#);
        assert!(expand_to_xml(&duplicate_repeated).is_err());
        assert!(expand_from_xml(&duplicate_repeated).is_err());

        let duplicate_attribute = di(r#"struct S {
                #[xml(attribute, rename = "id")] a: u32,
                #[xml(attribute, rename = "id")] b: u32
            }"#);
        assert!(expand_to_xml(&duplicate_attribute).is_err());
        assert!(expand_from_xml(&duplicate_attribute).is_err());

        // One namespace prefix cannot be bound to two attribute namespaces on the same element.
        let prefix_conflict = di(r#"struct S {
                #[xml(attribute, namespace = "urn:a", prefix = "p")] a: u32,
                #[xml(attribute, namespace = "urn:b", prefix = "p")] b: u32
            }"#);
        assert!(expand_to_xml(&prefix_conflict).is_err());
        assert!(expand_from_xml(&prefix_conflict).is_err());
    }

    #[test]
    fn expand_covers_non_path_types_control_char_ns_and_attr_dedup() {
        // A tuple-typed scalar field routes through the non-path arm of the scalar classifier.
        let tuple_scalar = di(r#"struct S { #[xml(scalar)] pt: (u32, u32) }"#);
        assert!(expand_to_xml(&tuple_scalar).is_ok());
        assert!(expand_from_xml(&tuple_scalar).is_ok());

        // An unannotated element field with a non-path type is classified via `is_known_scalar`.
        let tuple_elem = di(r#"struct S { pt: (u32, u32) }"#);
        assert!(expand_to_xml(&tuple_elem).is_ok());
        assert!(expand_from_xml(&tuple_elem).is_ok());

        // Control characters in a namespace URI exercise the tab/newline/CR escapes.
        let ctrl_ns =
            di("struct S { #[xml(namespace = \"a\\tb\\nc\\rd\", prefix = \"p\")] name: String }");
        let to = expand_to_xml(&ctrl_ns).unwrap().to_string();
        assert!(
            to.contains("&#9;") && to.contains("&#10;") && to.contains("&#13;"),
            "{to}"
        );

        // Two attributes sharing one prefix/namespace declare it once (dedup path).
        let dup_ns = di(r#"struct S {
            #[xml(attribute, namespace = "urn:x", prefix = "x")] a: u32,
            #[xml(attribute, namespace = "urn:x", prefix = "x")] b: u32
        }"#);
        assert!(expand_to_xml(&dup_ns).is_ok());
    }

    #[test]
    fn container_prefix_conflict_with_attribute_namespace_is_rejected() {
        let input = di(r#"#[xml(namespace = "urn:container", prefix = "p")]
            struct S {
                #[xml(attribute, namespace = "urn:attr", prefix = "p")]
                id: u32
            }"#);
        assert!(expand_to_xml(&input).is_err());
        assert!(expand_from_xml(&input).is_ok());
    }

    #[test]
    fn codegen_helpers_cover_validation_unreachable_kind_arms() {
        let ident: Ident = parse_str("field").unwrap();
        let inner_ty: Type = parse_str("String").unwrap();

        let repeated_attr = FieldSpec {
            ident: &ident,
            kind: Kind::Repeated,
            inner_ty: inner_ty.clone(),
            mode: FieldMode::Attribute,
            value_kind: ValueKind::Scalar,
            local: "field".into(),
            namespace: None,
            write_prefix: None,
            policy: crate::xml_attrs::XmlAttrs::default(),
        };
        let repeated_attr_write = gen_write_attribute(
            &repeated_attr,
            &parse_str("helper").unwrap(),
            &parse_str("exemel::serialization").unwrap(),
        )
        .to_string();
        assert!(repeated_attr_write.contains("PhantomData"));
        assert!(gen_read_attribute(&repeated_attr).is_empty());

        let repeated_text = FieldSpec {
            ident: &ident,
            kind: Kind::Repeated,
            inner_ty: inner_ty.clone(),
            mode: FieldMode::Text,
            value_kind: ValueKind::Scalar,
            local: "field".into(),
            namespace: None,
            write_prefix: None,
            policy: crate::xml_attrs::XmlAttrs::default(),
        };
        assert!(
            gen_write_text(&repeated_text, &parse_str("exemel::serialization").unwrap()).is_empty()
        );
        assert!(gen_read_text(&repeated_text).is_empty());

        let optional_text = FieldSpec {
            ident: &ident,
            kind: Kind::Optional,
            inner_ty,
            mode: FieldMode::Text,
            value_kind: ValueKind::Scalar,
            local: "field".into(),
            namespace: None,
            write_prefix: None,
            policy: crate::xml_attrs::XmlAttrs::default(),
        };
        assert!(!gen_read_text(&optional_text).is_empty());
        let optional_text_write =
            gen_write_text(&optional_text, &parse_str("exemel::serialization").unwrap())
                .to_string();
        assert!(
            optional_text_write.contains("Option :: Some (value) = & self . field"),
            "{optional_text_write}"
        );
    }
}
