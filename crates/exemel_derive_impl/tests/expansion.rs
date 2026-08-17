//! Public expansion entry-point tests.

#![expect(clippy::panic, reason = "test assertions")]

use exemel_derive_impl::{
    expand_derive_from_xml_element, expand_derive_from_xml_events, expand_derive_to_xml_element,
    expand_derive_to_xml_events,
};
use quote::quote;

fn assert_expansion_contract(input: &proc_macro2::TokenStream) {
    let source: syn::DeriveInput = syn::parse2(input.clone()).expect("generated derive input");
    let name = &source.ident;
    let (_, generics, _) = source.generics.split_for_impl();
    let target: String = quote! { for #name #generics }
        .to_string()
        .split_whitespace()
        .collect();
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        let output = expand(input.clone());
        assert!(
            !output.to_string().contains("compile_error"),
            "supported input failed: {input}\n{output}",
        );
        let output = compact(output);
        assert!(
            output.contains(&target),
            "expansion must implement the input type: {input}"
        );
    }
}

#[test]
fn generated_structs_and_enums_preserve_expansion_contracts() {
    for seed in [
        include_str!("data/corpus/collection.rs"),
        include_str!("data/corpus/variants.rs"),
    ] {
        assert_expansion_contract(&seed.parse().expect("derive seed must tokenize"));
    }
    bolero::check!().with_type::<(bool, Vec<u8>)>().for_each(
        |(is_enum, seed): &(bool, Vec<u8>)| {
            let fields: Vec<_> = seed
                .iter()
                .take(8)
                .enumerate()
                .map(|(index, byte)| {
                    let name = quote::format_ident!("field_{index}");
                    if *is_enum {
                        match byte % 3 {
                            0 => quote! { #name },
                            1 => quote! { #name(String) },
                            _ => quote! { #name { value: bool } },
                        }
                    } else {
                        match byte % 3 {
                            0 => quote! { #name: String },
                            1 => quote! { #[xml(attribute)] #name: Option<u32> },
                            _ => quote! { #name: Vec<String> },
                        }
                    }
                })
                .collect();
            let input = if *is_enum {
                quote! { enum Generated<T> { Payload(T), #(#fields,)* } }
            } else {
                quote! { struct Generated<T> { payload: T, #(#fields,)* } }
            };
            assert_expansion_contract(&input);
        },
    );
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "callers hand ownership of freshly generated expansion streams to this normalizer"
)]
fn compact(tokens: proc_macro2::TokenStream) -> String {
    syn::parse2::<syn::File>(tokens.clone())
        .unwrap_or_else(|error| panic!("expansion must remain valid Rust syntax: {error}"));
    tokens.to_string().split_whitespace().collect()
}

/// The public entry points are what `exemel_derive` calls, so they need coverage independent of
/// private expansion helpers.
#[test]
fn public_entry_points_expand_a_struct() {
    let input = quote! {
        struct Item {
            #[xml(attribute)]
            id: u32,
            #[xml(text)]
            body: String,
            tags: Vec<String>,
        }
    };

    let to = expand_derive_to_xml_element(input.clone()).to_string();
    assert!(to.contains("impl"), "expected an impl block, got: {to}");
    assert!(to.contains("to_xml"), "expected a to_xml method, got: {to}");

    let from = expand_derive_from_xml_element(input).to_string();
    assert!(
        from.contains("from_xml"),
        "expected a from_xml method, got: {from}"
    );
}

/// A parse failure must return `compile_error!` tokens instead of panicking.
#[test]
fn public_entry_points_report_bad_input_as_a_compile_error() {
    let garbage = quote! { this is not a struct };

    for tokens in [
        expand_derive_to_xml_element(garbage.clone()).to_string(),
        expand_derive_from_xml_element(garbage.clone()).to_string(),
        expand_derive_to_xml_events(garbage.clone()).to_string(),
        expand_derive_from_xml_events(garbage).to_string(),
    ] {
        assert!(
            tokens.contains("compile_error"),
            "expected compile_error! tokens, got: {tokens}"
        );
    }
}

#[test]
fn stream_expansions_cover_optional_attributes_and_generic_nested_fields() {
    let input = quote! {
        #[xml(deny_unknown)]
        struct StreamGeneric<T> {
            #[xml(attribute)]
            optional: Option<u32>,
            #[xml(attribute, namespace = "urn:a", prefix = "a")]
            first: T,
            #[xml(attribute, namespace = "urn:a", prefix = "a")]
            second: T,
            #[xml(text)]
            body: String,
            #[xml(nested)]
            nested: T,
            values: Vec<String>,
        }
    };
    let to = compact(expand_derive_to_xml_events(input.clone()));
    assert!(!to.contains("compile_error"), "{to}");
    assert!(to.contains("T:::exemel::serialization::ToXmlValue"), "{to}");
    assert!(
        to.contains("T:::exemel::serialization::ToXmlEvents"),
        "{to}"
    );
    assert!(
        to.contains("->impl::exemel::serialization::EventSource"),
        "{to}"
    );
    assert!(
        !to.contains("::sink::") && !to.contains("::utils::"),
        "{to}"
    );
    assert!(
        to.contains("::exemel::serialization::GeneratedEvent"),
        "{to}"
    );
    assert!(to.contains("::exemel::model::XmlName"), "{to}");
    assert!(!to.contains("Interner"), "{to}");
    assert!(!to.contains("::exemel::XmlEvent"), "{to}");
    assert!(!to.contains("model::XmlEvent"), "{to}");

    let from = compact(expand_derive_from_xml_events(input));
    assert!(!from.contains("compile_error"), "{from}");
    assert!(
        from.contains("T:::exemel::serialization::FromXmlValue"),
        "{from}"
    );
    assert!(
        from.contains("T:::exemel::serialization::FromXmlEvents"),
        "{from}"
    );
    assert!(
        from.contains("->impl::exemel::serialization::ElementState<Self>"),
        "{from}"
    );
    assert!(
        !from.contains("EventReader") && !from.contains("::utils::"),
        "{from}"
    );
    assert!(
        from.contains("::exemel::model::EventKind::StartElement"),
        "{from}"
    );
    assert!(!from.contains("::exemel::XmlEvent"), "{from}");
    assert!(!from.contains("Interner"), "{from}");
    assert!(from.contains("Error::UnknownField"), "{from}");
}

#[test]
fn event_overrides_resolve_scalar_traits_in_sibling_serialization() {
    let aliased = compact(expand_derive_to_xml_events(quote! {
        #[xml(crate = "crate::aliases")]
        struct Aliased<T> {
            value: T,
        }
    }));
    assert!(
        aliased.contains("crate::aliases::serialization::ToXmlEvents"),
        "{aliased}"
    );
    assert!(
        aliased.contains("T:crate::aliases::serialization::ToXmlValue"),
        "{aliased}"
    );
    assert!(
        aliased.contains("crate::aliases::serialization::EventSource"),
        "{aliased}"
    );
    assert!(
        aliased.contains("crate::aliases::serialization::GeneratedEvent"),
        "{aliased}"
    );
    assert!(!aliased.contains("crate::aliases::XmlEvent"), "{aliased}");
    assert!(
        aliased.contains("crate::aliases::model::XmlName"),
        "{aliased}"
    );
    assert!(!aliased.contains("Interner"), "{aliased}");

    let aliased = compact(expand_derive_from_xml_events(quote! {
        #[xml(crate = "crate::aliases")]
        struct Aliased<T> {
            value: T,
        }
    }));
    assert!(
        aliased.contains("crate::aliases::serialization::FromXmlEvents"),
        "{aliased}"
    );
    assert!(
        aliased.contains("T:crate::aliases::serialization::FromXmlValue"),
        "{aliased}"
    );
    assert!(
        aliased.contains("crate::aliases::model::XmlEvent"),
        "{aliased}"
    );
    assert!(!aliased.contains("crate::aliases::XmlEvent"), "{aliased}");
}
