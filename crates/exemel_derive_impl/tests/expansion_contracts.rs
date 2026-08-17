//! Complete generated mappings, including declarations, bounds, and routing code.

use exemel_derive_impl::{
    expand_derive_from_xml_element, expand_derive_from_xml_element_borrowed,
    expand_derive_from_xml_events, expand_derive_from_xml_events_borrowed,
    expand_derive_to_xml_element, expand_derive_to_xml_events,
};
use proc_macro2::TokenStream;
use quote::quote;
use std::env;
use std::fs;
use std::path::Path;

type Expander = (&'static str, fn(TokenStream) -> TokenStream);

#[expect(
    clippy::too_many_lines,
    reason = "keep the complete mapping fixture table together for expansion contract coverage"
)]
fn cases() -> Vec<(&'static str, TokenStream, bool)> {
    vec![
        (
            "named_fields",
            quote! {
                #[xml(deny_unknown, rename(read = "input", write = "output"), namespace = "urn:root", prefix = "r")]
                struct Record<T, U, V> where T: Clone {
                    #[xml(attribute, alias = "old-id")] id: T,
                    #[xml(attribute)] optional_id: Option<u32>,
                    #[xml(text)] text: String,
                    value: U,
                    optional: Option<U>,
                    repeated: Vec<U>,
                    #[xml(nested)] child: V,
                    #[xml(nested)] optional_child: Option<V>,
                    #[xml(nested)] children: Vec<V>,
                    #[xml(namespace = "urn:value", prefix = "v")] qualified: String,
                    #[xml(skip)] ignored: usize,
                }
            },
            false,
        ),
        (
            "field_policies",
            quote! {
                #[xml(default = "defaults", rename_all = "camelCase")]
                struct Record<T, U> {
                    #[xml(skip)] ignored: T,
                    #[xml(skip_read)] output_only: T,
                    #[xml(skip_write, default)] input_only: T,
                    #[xml(attribute, read_with = "parse_attribute", write_with = "format_attribute")] attribute: U,
                    #[xml(read_with = "parse_value", write_with = "format_value", skip_if = "omit")] value: U,
                    #[xml(read_with = "parse_optional", write_with = "format_optional")] optional: Option<U>,
                    #[xml(text, read_with = "parse_text", write_with = "format_text")] text: String,
                    #[xml(default)] default_value: u32,
                    #[xml(default = "default_optional")] default_optional: Option<u32>,
                    #[xml(default)] repeated: Vec<u32>,
                }
            },
            false,
        ),
        (
            "generic_roles",
            quote! {
                struct Record<T_Value, T_Child, T_Skip, T_Hook, T_Adapter> {
                    #[xml(attribute)] value: T_Value,
                    #[xml(nested)] child: T_Child,
                    #[xml(skip)] ignored: T_Skip,
                    #[xml(with = "hook")] hooked: T_Hook,
                    #[xml(adapter = "Adapter")] adapted: T_Adapter,
                }
            },
            false,
        ),
        (
            "empty_strict",
            quote! { #[xml(deny_unknown)] struct Empty {} },
            false,
        ),
        ("positional", quote! { struct Pair<T, U>(T, U); }, false),
        ("newtype", quote! { struct Wrapper<T>(T); }, false),
        ("unit", quote! { struct Unit; }, false),
        (
            "concrete_positional",
            quote! { #[xml(default)] struct Pair(u32, String); },
            false,
        ),
        (
            "namespaces_and_defaults",
            quote! {
                struct Record<T, U> {
                    #[xml(namespace = "urn:value", default)] optional: Option<String>,
                    #[xml(attribute, namespace = "urn:first", prefix = "p")] first: String,
                    #[xml(attribute, namespace = "urn:second", prefix = "q")] second: String,
                    #[xml(text)] text: String,
                    #[xml(skip_read, default = "default_skipped")] skipped: T,
                    #[xml(scalar)] composite: Wrapper<U>,
                }
            },
            false,
        ),
        (
            "lifetime_hygiene",
            quote! {
                struct Record<'__exemel_parent> {
                    #[xml(skip)] marker: PhantomData<&'__exemel_parent ()>,
                    value: u32,
                }
            },
            false,
        ),
        (
            "borrowed_output",
            quote! {
                struct Record<'a> {
                    #[xml(skip_read)] value: &'a str,
                }
            },
            false,
        ),
        (
            "external_enum",
            quote! {
                #[xml(deny_unknown, bound(read = "T: ReadBound", write = "T: WriteBound"))]
                enum Choice<T> {
                    #[xml(rename(read = "incoming", write = "outgoing"), alias = "legacy", namespace = "urn:variant")]
                    Named { value: T },
                    Pair(T, u32),
                    Unit,
                    #[xml(skip_read)] Output(T),
                    #[xml(skip_write)] Input(T),
                    #[xml(other)] Other,
                }
            },
            false,
        ),
        (
            "internal_enum",
            quote! {
                #[xml(tag = "kind")]
                enum Choice<T> {
                    Named { #[xml(attribute, alias = "legacy")] value: T },
                    Unit,
                }
            },
            false,
        ),
        (
            "enum_payload_bounds",
            quote! {
                #[xml(crate = "crate::facade")]
                enum Choice<T, U> where T: Clone, U: Clone {
                    First { value: T },
                    Second(U),
                    Unit,
                }
            },
            false,
        ),
        (
            "adjacent_enum",
            quote! {
                #[xml(tag = "kind", content = "body", tag_child, late_tag, deny_unknown)]
                enum Choice<T> { Named { value: T }, Pair(T, u32), Unit }
            },
            false,
        ),
        (
            "untagged_enum",
            quote! {
                #[xml(untagged)]
                enum Choice<T> { Named { value: T }, Pair(T, u32), Unit }
            },
            false,
        ),
        (
            "conversion",
            quote! {
                #[xml(try_from = "Wire<T>", into = "&Wire<T>", namespace = "urn:root", prefix = "r")]
                struct Record<T> where T: Clone { value: T }
            },
            false,
        ),
        (
            "infallible_conversion",
            quote! {
                #[xml(from = "Wire<T>", into = "Wire<T>")]
                struct Record<T> { value: T }
            },
            false,
        ),
        (
            "remote",
            quote! {
                #[xml(remote = "Remote<T>", crate = "crate::facade")]
                pub struct Record<T> {
                    #[xml(attribute, getter = "Remote::id")] id: u32,
                    #[xml(getter = "Remote::value")] value: T,
                }
            },
            false,
        ),
        (
            "flatten",
            quote! {
                #[xml(default, deny_unknown, crate = "crate::facade",
                    rename(read = "incoming", write = "outgoing"))]
                pub struct Record<T> {
                    pub regular: T,
                    #[xml(flatten, default = "header_default")] pub header: Header,
                    #[xml(flatten, default, skip_if = "omit_extra")] pub extra: Extra,
                    #[xml(flatten, skip_read)] pub output_only: Output,
                    #[xml(flatten, skip_write)] pub input_only: Input,
                    #[xml(catch_all = "attributes")] pub attributes: Attributes,
                    #[xml(catch_all = "children")] pub children: Children,
                    #[xml(catch_all = "text")] pub text: Text,
                }
            },
            false,
        ),
        (
            "flatten_only",
            quote! {
                struct Record {
                    #[xml(flatten)] first: First,
                    #[xml(flatten)] second: Second,
                }
            },
            false,
        ),
        (
            "borrowed_fields",
            quote! {
                #[xml(deny_unknown)]
                struct Record<'a, T_Value, T_Child> {
                    #[xml(attribute, borrow, alias = "legacy")] required: &'a str,
                    #[xml(attribute, borrow)] optional: Option<&'a str>,
                    #[xml(attribute, read_with = "parse_attribute")] hooked: Hooked,
                    #[xml(attribute)] attribute: u32,
                    #[xml(text, borrow)] text: Cow<'a, str>,
                    scalar: T_Value,
                    optional_scalar: Option<u32>,
                    repeated_scalar: Vec<u32>,
                    child: T_Child,
                    optional_child: Option<Child>,
                    children: Vec<Child>,
                    #[xml(borrow)] borrowed_child: Borrowed<'a>,
                    #[xml(borrow, scalar)] borrowed_scalar: Custom<'a>,
                    #[xml(adapter = "Adapter")] adapted: Adapted,
                    #[xml(namespace = "urn:value")] qualified: u32,
                }
            },
            true,
        ),
        (
            "borrowed_defaults",
            quote! {
                #[xml(default)]
                struct Record<'a> {
                    #[xml(attribute, borrow, default = "default_name")] name: Option<Cow<'a, str>>,
                    #[xml(text, read_with = "parse_text")] text: String,
                    #[xml(read_with = "parse_value")] value: Custom,
                    #[xml(read_with = "parse_optional")] optional: Option<Custom>,
                    #[xml(borrow, default)] child: Borrowed<'a>,
                    #[xml(default)] children: Vec<Child>,
                    #[xml(skip)] ignored: usize,
                }
            },
            true,
        ),
        (
            "borrowed_recursive",
            quote! {
                struct Linked_Record<'a> {
                    #[xml(borrow)] next: Option<Box<Linked_Record<'a>>>,
                    #[xml(borrow)] other: Linked_Inner<'a>,
                    #[xml(text, borrow)] text: &'a str,
                }
            },
            true,
        ),
        (
            "borrowed_empty",
            quote! { #[xml(deny_unknown)] struct Empty {} },
            true,
        ),
    ]
}

fn expansion_contract(input: &TokenStream, borrowed: bool) -> TokenStream {
    let expanders: &[Expander] = if borrowed {
        &[
            ("from_element", expand_derive_from_xml_element_borrowed),
            ("from_events", expand_derive_from_xml_events_borrowed),
        ]
    } else {
        &[
            ("from_element", expand_derive_from_xml_element),
            ("from_events", expand_derive_from_xml_events),
            ("to_element", expand_derive_to_xml_element),
            ("to_events", expand_derive_to_xml_events),
        ]
    };
    let mut result = TokenStream::new();
    for (name, expand) in expanders {
        let output = expand(input.clone());
        assert!(
            !output.to_string().contains("compile_error"),
            "{name}: {output}"
        );
        syn::parse2::<syn::File>(output.clone()).expect("valid generated Rust");
        let name = syn::Ident::new(name, proc_macro2::Span::call_site());
        result.extend(quote!(mod #name { #output }));
    }
    result
}

#[test]
fn complete_expansions_preserve_mapping_contracts() {
    for (name, input, borrowed) in cases() {
        let actual = expansion_contract(&input, borrowed);
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/expansions")
            .join(format!("{name}.tokens"));
        if env::var_os("EXEMEL_EXPANSIONS_BLESS").is_some() {
            fs::write(&path, format!("{actual}\n")).expect("write expansion contract");
        }
        let expected = fs::read_to_string(path).expect("checked-in expansion contract");
        let expected: TokenStream = expected.parse().expect("valid expected tokens");
        assert_eq!(actual.to_string(), expected.to_string(), "{name}");
    }
}
