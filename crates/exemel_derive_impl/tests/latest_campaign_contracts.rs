//! Error propagation and direction-specific generated mapping contracts.

use exemel_derive_impl::{
    expand_derive_from_xml_element, expand_derive_from_xml_element_borrowed,
    expand_derive_from_xml_events, expand_derive_from_xml_events_borrowed,
    expand_derive_to_xml_element, expand_derive_to_xml_events,
};
use proc_macro2::TokenStream;
use quote::{ToTokens as _, quote};

fn expansion(expand: fn(TokenStream) -> TokenStream, input: TokenStream) -> syn::File {
    let output = expand(input);
    assert!(!output.to_string().contains("compile_error"), "{output}");
    syn::parse2(output).expect("valid generated mapping syntax")
}

#[test]
fn missing_and_non_string_field_hooks_are_compile_errors_not_panics() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
        expand_derive_from_xml_element_borrowed,
        expand_derive_from_xml_events_borrowed,
    ] {
        for (option, expected) in [
            (quote!(read_with), "expected `=`"),
            (quote!(read_with = 7), "expected string literal"),
        ] {
            let output = expand(quote!(
                struct Record {
                    #[xml(#option)]
                    value: u32,
                }
            ));
            let error: syn::ItemMacro = syn::parse2(output).expect("one compile_error invocation");
            assert_eq!(
                error.mac.path.segments.last().expect("macro path").ident,
                "compile_error"
            );
            let message: syn::LitStr = syn::parse2(error.mac.tokens).expect("diagnostic literal");
            assert_eq!(message.value(), expected);
        }
    }
}

#[test]
fn missing_and_non_string_field_namespaces_are_compile_errors_not_panics() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
        expand_derive_from_xml_element_borrowed,
        expand_derive_from_xml_events_borrowed,
    ] {
        for (option, expected) in [
            (quote!(namespace), "expected `=`"),
            (quote!(namespace = 7), "expected string literal"),
        ] {
            let output = expand(quote!(
                struct Record {
                    #[xml(#option)]
                    value: u32,
                }
            ));
            let error: syn::ItemMacro = syn::parse2(output).expect("one compile_error invocation");
            assert_eq!(
                error.mac.path.segments.last().expect("macro path").ident,
                "compile_error"
            );
            let message: syn::LitStr = syn::parse2(error.mac.tokens).expect("diagnostic literal");
            assert_eq!(message.value(), expected);
        }
    }
}

#[test]
fn flattened_writers_ignore_read_defaults_and_keep_helpers_private_and_qualified() {
    for expand in [expand_derive_to_xml_element, expand_derive_to_xml_events] {
        let schema = quote! {
            pub struct Record<T> {
                pub value: Wrapper<T>,
                #[xml(flatten)] pub header: T,
            }
        };
        let ordinary = expansion(expand, schema.clone());
        let defaulted = expansion(expand, quote!(#[xml(default = "record_default")] #schema));
        assert_eq!(
            ordinary.to_token_stream().to_string(),
            defaulted.to_token_stream().to_string()
        );
        let inner_items: Vec<&syn::Item> = ordinary
            .items
            .iter()
            .flat_map(|item| match item {
                syn::Item::Const(konst) if konst.ident == "_" => match &*konst.expr {
                    syn::Expr::Block(block) => block
                        .block
                        .stmts
                        .iter()
                        .filter_map(|stmt| match stmt {
                            syn::Stmt::Item(inner) => Some(inner),
                            _ => None,
                        })
                        .collect::<Vec<_>>(),
                    _ => Vec::new(),
                },
                other => vec![other],
            })
            .collect();
        let module = inner_items
            .iter()
            .copied()
            .find_map(|item| match item {
                syn::Item::Mod(module) if module.ident.to_string().contains("flatten") => {
                    Some(module)
                }
                _ => None,
            })
            .expect("private writer helper module");
        assert!(matches!(module.vis, syn::Visibility::Inherited));
        assert!(
            module
                .content
                .as_ref()
                .expect("inline helper module")
                .1
                .iter()
                .all(|item| !matches!(item, syn::Item::Struct(_))),
            "writer payloads inline method bodies, not unused helper struct definitions"
        );
        let output = ordinary.to_token_stream().to_string();
        assert!(!output.contains("FromXml"), "{output}");
        assert!(output.contains("Wrapper < T > :"), "{output}");
        for item in &inner_items {
            if let syn::Item::Impl(item) = item
                && let Some(clause) = &item.generics.where_clause
            {
                for predicate in &clause.predicates {
                    if let syn::WherePredicate::Type(predicate) = predicate
                        && predicate.bounded_ty.to_token_stream().to_string() == "T"
                    {
                        for bound in &predicate.bounds {
                            if let syn::TypeParamBound::Trait(bound) = bound {
                                let trait_name =
                                    &bound.path.segments.last().expect("trait path").ident;
                                assert!(
                                    trait_name != "ToXmlElement" && trait_name != "ToXmlEvents",
                                    "the inner parameter needs field routing, not a leaked element bound: {output}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn enum_payloads_remove_empty_filtered_where_clauses_without_losing_outer_bounds() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        let file = expansion(
            expand,
            quote! {
                enum Choice<T, U> where T: Clone, U: Copy {
                    Empty,
                    Value(T),
                    Other(U),
                }
            },
        );
        let text = file.to_token_stream().to_string();
        assert!(
            text.contains("T : Clone") && text.contains("U : Copy"),
            "{text}"
        );
        for module in file.items.iter().filter_map(|item| match item {
            syn::Item::Mod(module) => module.content.as_ref(),
            _ => None,
        }) {
            for item in &module.1 {
                if let syn::Item::Struct(payload) = item
                    && payload.ident.to_string().ends_with("_0")
                {
                    assert!(
                        payload.generics.where_clause.is_none(),
                        "unit payload has no type bounds"
                    );
                }
            }
        }
    }
    let empty: syn::WhereClause = syn::parse_str("where").expect("empty parsed where clause");
    assert!(
        empty.to_token_stream().is_empty(),
        "syn omits empty clauses when rendering"
    );
}

#[test]
fn invalid_text_and_prefix_policies_are_rejected_before_event_generation() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        for (input, expected) in [
            (
                quote!(
                    struct Record {
                        #[xml(namespace = "urn:prefix", prefix)]
                        value: u32,
                    }
                ),
                "expected `=`",
            ),
            (
                quote!(
                    struct Record {
                        #[xml(namespace = "urn:prefix", prefix = 7)]
                        value: u32,
                    }
                ),
                "expected string literal",
            ),
            (
                quote!(
                    struct Record {
                        #[xml(text)]
                        value: Vec<String>,
                    }
                ),
                "xml text cannot be Vec<T>",
            ),
            (
                quote!(
                    struct Record {
                        #[xml(text, prefix = "p")]
                        value: String,
                    }
                ),
                "`xml(prefix = ...)` requires `namespace = ...`",
            ),
            (
                quote!(
                    struct Record {
                        #[xml(text, namespace = "urn:text")]
                        value: String,
                    }
                ),
                "xml text fields cannot be renamed or namespaced",
            ),
            (
                quote!(
                    struct Record {
                        #[xml(attribute, namespace = "urn:a", prefix = "p")]
                        a: String,
                        #[xml(attribute, namespace = "urn:b", prefix = "p")]
                        b: String,
                    }
                ),
                "is already used for a different namespace",
            ),
        ] {
            let output = expand(input);
            let error: syn::ItemMacro = syn::parse2(output).expect("one diagnostic invocation");
            assert_eq!(
                error.mac.path.segments.last().expect("macro path").ident,
                "compile_error"
            );
            let message: syn::LitStr = syn::parse2(error.mac.tokens).expect("diagnostic literal");
            assert!(message.value().contains(expected), "{}", message.value());
        }
    }
}
