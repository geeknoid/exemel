//! Generated serialization contracts, resource checks, and error paths.

use exemel_derive_impl::{
    expand_derive_from_xml_element, expand_derive_from_xml_element_borrowed,
    expand_derive_from_xml_events, expand_derive_from_xml_events_borrowed,
    expand_derive_to_xml_element, expand_derive_to_xml_events,
};
use proc_macro2::TokenStream;
use quote::{ToTokens as _, quote};
use std::collections::BTreeSet;
use std::slice;

#[test]
fn positional_output_mappings_accept_borrowed_fields() {
    for input in [
        quote!(
            struct Newtype<'a>(&'a str);
        ),
        quote!(
            struct Pair<'a>(&'a str, u32);
        ),
    ] {
        for expand in [expand_derive_to_xml_element, expand_derive_to_xml_events] {
            let output = expand(input.clone());
            assert!(!output.to_string().contains("compile_error"), "{output}");
            syn::parse2::<syn::File>(output).expect("valid generated output mapping");
        }
    }
}

fn input() -> TokenStream {
    quote! {
        #[xml(deny_unknown, rename = "Root", namespace = "urn:root", prefix = "r")]
        struct Record<T> where T: Clone {
            #[xml(attribute, rename = "id")]
            rust_id: T,
            #[xml(text)]
            body: String,
            #[xml(rename = "entry")]
            values: Vec<String>,
            #[xml(nested, rename = "payload")]
            nested: Vec<T>,
            #[xml(rename = "kind")]
            r#type: Option<String>,
        }
    }
}

fn compact(tokens: TokenStream) -> String {
    let text = tokens.to_string();
    assert!(
        syn::parse2::<syn::File>(tokens).is_ok(),
        "invalid generated syntax: {text}"
    );
    text.split_whitespace().collect()
}

fn collect_const_items<'a>(items: &'a [syn::Item], out: &mut Vec<&'a syn::Item>) {
    for item in items {
        if let syn::Item::Const(konst) = item
            && konst.ident == "_"
            && let syn::Expr::Block(block) = &*konst.expr
        {
            for stmt in &block.block.stmts {
                if let syn::Stmt::Item(inner) = stmt {
                    collect_const_items(slice::from_ref(inner), out);
                }
            }
        } else {
            out.push(item);
        }
    }
}

fn expanded_items(file: &syn::File) -> Vec<&syn::Item> {
    assert!(
        file.items
            .iter()
            .all(|item| matches!(item, syn::Item::Const(konst) if konst.ident == "_")),
        "all derive outputs must be isolated inside `const _: () = {{ ... }};`"
    );
    let mut items = Vec::new();
    collect_const_items(&file.items, &mut items);
    items
}

#[test]
fn conversion_bounds_cover_generic_targets_and_do_not_leak_between_directions() {
    for (expand, trait_name) in [
        (
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
            "FromXmlElement",
        ),
        (expand_derive_from_xml_events, "FromXmlEvents"),
    ] {
        for (option, conversion) in [
            (quote!(from = "Wire<T>"), "From"),
            (quote!(try_from = "Wire<T>"), "TryFrom"),
        ] {
            let output = compact(expand(quote! {
                #[xml(#option)]
                struct Record<T> where T: Clone { value: T }
            }));
            let (_, bounds) = output
                .split_once("forRecord<T>where")
                .expect("generic implementation");
            let (bounds, _) = bounds.split_once('{').expect("where clause");
            for expected in [
                String::from("T:Clone"),
                format!("Record<T>:::core::convert::{conversion}<Wire<T>>"),
                format!("Wire<T>:::exemel::serialization::{trait_name}"),
            ] {
                assert!(bounds.contains(&expected), "missing {expected}: {bounds}");
            }
            assert_eq!(
                bounds.contains("::core::error::Error"),
                conversion == "TryFrom",
                "{bounds}"
            );
            if conversion == "TryFrom" {
                assert!(
                    bounds.contains("::core::marker::Send+::core::marker::Sync+'static"),
                    "{bounds}"
                );
            }
        }
    }
    for expand in [expand_derive_to_xml_element, expand_derive_to_xml_events] {
        let output = compact(expand(quote! {
            #[xml(into = "Wire<T>")]
            struct Record<T> { value: T }
        }));
        assert!(
            output.contains("::core::convert::Into<Wire<T>>"),
            "{output}"
        );
        assert!(!output.contains("::core::convert::From<"), "{output}");
        assert!(!output.contains("::core::convert::TryFrom<"), "{output}");
        assert!(
            !output.contains("Wire<T>:::exemel::serialization::FromXml"),
            "{output}"
        );
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "check all remote mapping signatures and bodies against one shared contract matrix"
)]
fn remote_adapters_expose_all_mapping_methods_with_remote_receivers_and_results() {
    for (read, events, expand, expected_names) in [
        (
            true,
            false,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
            &["from_element"][..],
        ),
        (
            true,
            true,
            expand_derive_from_xml_events,
            &["element_state"][..],
        ),
        (
            false,
            false,
            expand_derive_to_xml_element,
            &["write_element", "append_element"][..],
        ),
        (
            false,
            true,
            expand_derive_to_xml_events,
            &["element_source"][..],
        ),
    ] {
        let output = expand(quote! {
            #[xml(remote = "Remote<T>")]
            pub struct Record<T> {
                #[xml(getter = "Remote::value")] value: T,
            }
        });
        let file = syn::parse2::<syn::File>(output).expect("remote adapter syntax");
        let adapter = expanded_items(&file)
            .into_iter()
            .find_map(|item| match item {
                syn::Item::Impl(item) if item.trait_.is_none() => Some(item),
                _ => None,
            })
            .expect("inherent remote adapter");
        let bounds = adapter.generics.where_clause.to_token_stream().to_string();
        let bounds: String = bounds.split_whitespace().collect();
        assert_eq!(
            bounds.contains("Remote<T>:::core::convert::TryFrom<Record<T>>"),
            read,
            "{bounds}"
        );
        assert_eq!(bounds.contains("::core::error::Error"), read, "{bounds}");
        let methods: Vec<_> = adapter
            .items
            .iter()
            .filter_map(|item| match item {
                syn::ImplItem::Fn(method) => Some(method),
                _ => None,
            })
            .collect();
        assert_eq!(methods.len(), expected_names.len());
        for expected in expected_names {
            let method = methods
                .iter()
                .find(|method| method.sig.ident == *expected)
                .expect(expected);
            assert!(matches!(method.vis, syn::Visibility::Public(_)));
            let signature: String = method
                .sig
                .to_token_stream()
                .to_string()
                .split_whitespace()
                .collect();
            let body: String = method
                .block
                .to_token_stream()
                .to_string()
                .split_whitespace()
                .collect();
            if read {
                assert!(
                    signature.contains(if events {
                        "ElementState<Remote<T>>"
                    } else {
                        "Result<Remote<T>,::exemel::serialization::Error>"
                    }),
                    "{signature}"
                );
                assert!(
                    body.contains("<Remote<T>as::core::convert::TryFrom<Self>>::try_from(value)"),
                    "{body}"
                );
                assert!(
                    body.contains(".map_err(::exemel::serialization::Error::custom)"),
                    "{body}"
                );
                assert!(
                    body.contains(if events {
                        "::exemel::serialization::PublicState::new"
                    } else {
                        "::from_xml_element_with_context(elem,context)?"
                    }),
                    "{body}"
                );
            } else {
                assert!(method.sig.receiver().is_none());
                assert!(signature.contains("__exemel_remote_value:&"), "{signature}");
                assert!(signature.contains("Remote<T>"), "{signature}");
                assert!(
                    body.contains("Remote::value(__exemel_remote_value)"),
                    "{body}"
                );
                assert!(!body.contains("self.value"), "{body}");
            }
        }
    }
}

#[test]
fn generated_helper_families_use_only_the_support_namespace() {
    for input in [
        quote!(
            struct Pair(u32, String);
        ),
        quote!(
            enum Choice {
                First(u32),
                Second(String),
            }
        ),
        quote!(
            #[xml(tag = "kind")]
            enum Tagged {
                First(u32),
                Second(String),
            }
        ),
        quote!(
            struct Flat {
                #[xml(flatten)]
                fields: Header,
            }
        ),
    ] {
        for expand in [
            expand_derive_from_xml_element,
            expand_derive_to_xml_element,
            expand_derive_from_xml_events,
            expand_derive_to_xml_events,
        ] {
            let tokens = compact(expand(input.clone()));
            assert!(!tokens.contains("compile_error"), "{tokens}");
            for family in [
                "ordered",
                "field_events",
                "field_routing",
                "enum_support",
                "tagged",
            ] {
                assert!(
                    !tokens.contains(&format!("::serialization::{family}::")),
                    "{tokens}"
                );
            }
            assert!(
                tokens.contains("::serialization::derive_support::"),
                "{tokens}"
            );
        }
    }
}

#[test]
fn optional_text_writers_reject_ambiguous_absence_before_generation() {
    let input = quote! {
        struct OptionalText {
            #[xml(text)]
            value: Option<String>,
        }
    };
    for expand in [expand_derive_to_xml_element, expand_derive_to_xml_events] {
        let tokens = expand(input.clone()).to_string();
        assert!(tokens.contains("compile_error"), "{tokens}");
        assert!(
            tokens.contains(
                "optional xml text fields cannot distinguish absent text from empty text"
            ),
            "{tokens}"
        );
    }
}

#[test]
fn scalar_bounds_and_calls_use_the_resolved_serialization_module() {
    for (expand, scalar_trait, events) in [
        (
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
            "FromXmlValue",
            false,
        ),
        (expand_derive_from_xml_events, "FromXmlValue", true),
        (expand_derive_to_xml_element, "ToXmlValue", false),
        (expand_derive_to_xml_events, "ToXmlValue", true),
        (
            expand_derive_from_xml_element_borrowed,
            "FromXmlValue",
            false,
        ),
        (expand_derive_from_xml_events_borrowed, "FromXmlValue", true),
    ] {
        for (attribute, dom_path, event_path) in [
            (
                quote!(),
                "::exemel::serialization",
                "::exemel::serialization",
            ),
            (
                quote!(#[xml(crate = "crate::facade")]),
                "crate::facade::serialization",
                "crate::facade::serialization",
            ),
            (
                quote!(#[xml(crate = "crate::aliases")]),
                "crate::aliases::serialization",
                "crate::aliases::serialization",
            ),
            (
                quote!(#[xml(crate = "my_exemel")]),
                "my_exemel::serialization",
                "my_exemel::serialization",
            ),
        ] {
            let tokens = compact(expand(quote! {
                #attribute
                struct Scalar<T> {
                    #[xml(attribute)]
                    attribute: T,
                    #[xml(text)]
                    text: T,
                    values: Vec<T>,
                }
            }));
            assert!(!tokens.contains("compile_error"), "{tokens}");
            let path = if events { event_path } else { dom_path };
            let expected = format!("T:{path}::{scalar_trait}");
            assert!(tokens.contains(&expected), "missing {expected}: {tokens}");
            let call = if scalar_trait == "ToXmlValue" {
                format!("{path}::ToXmlValue::xml_value")
            } else {
                String::from("parse_xml_value")
            };
            assert!(tokens.contains(&call), "missing {call}: {tokens}");
            assert!(!tokens.contains("::exemel::FromXmlValue"), "{tokens}");
            assert!(!tokens.contains("::exemel::ToXmlValue"), "{tokens}");
            assert!(!tokens.contains("crate::aliases::FromXmlValue"), "{tokens}");
            assert!(!tokens.contains("crate::aliases::ToXmlValue"), "{tokens}");
        }
    }
}

#[test]
fn all_generators_use_serialization_errors_and_rust_field_paths() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        let tokens = compact(expand(input()));
        for expected in [
            "::exemel::serialization::Error",
            "at_field(\"rust_id\")",
            "at_field(\"values\")",
            "at_field(\"nested\")",
            "at_field(\"type\")",
            "at_index(",
            "constROOT_LOCAL:",
            "constROOT_NAMESPACE:",
        ] {
            assert!(tokens.contains(expected), "missing {expected}: {tokens}");
        }
        for obsolete in [
            "at_field(\"id\")",
            "at_field(\"entry\")",
            "at_field(\"payload\")",
            "at_field(\"kind\")",
            "::exemel::dom::FromXmlError",
            "::exemel::dom::NodeAccessError",
            "::exemel::stream::StreamReadError",
            "::exemel::stream::EncodeError",
            "::exemel::stream::ElementState",
            "::exemel::stream::EventSource",
        ] {
            assert!(
                !tokens.contains(obsolete),
                "unexpected {obsolete}: {tokens}"
            );
        }
    }
}

#[test]
fn dom_input_shares_context_and_checks_before_collecting_children() {
    let tokens = compact(expand_derive_from_xml_element(input()));
    for expected in [
        "fnfrom_xml_element_with_context<",
        "context:&mut::exemel::serialization::Context",
        "FromXmlElement>::from_xml_element_with_context(child,context)",
        "direct_text_cow(elem,context)?",
        "string_value_cow(elem,context)?",
        "context.limits().check(::exemel::serialization::Limit::ScalarBytes,text.len())?",
        "Error::invalid_value(local,error)",
        "context.collection_entries(__exemel_child_2.len().saturating_add(1))",
        "error.at_index(__exemel_child_2.len()).at_field(\"values\")",
        "})();context.leave_element();result",
    ] {
        assert!(tokens.contains(expected), "missing {expected}: {tokens}");
    }
    let check = tokens.find("context.collection_entries(__exemel_child_2");
    let push = tokens.find("__exemel_child_2.push(child)");
    assert!(matches!((check, push), (Some(check), Some(push)) if check < push));
    assert_eq!(
        tokens.matches("context.enter_element()?").count(),
        tokens.matches("context.leave_element()").count()
    );
}

#[test]
fn dom_output_keeps_direct_writes_and_balanced_element_scopes() {
    let tokens = compact(expand_derive_to_xml_element(input()));
    for expected in [
        "fnto_xml_document(&self,root:::exemel::model::XmlName<'_>)",
        "fnto_xml_element_string(&self,root:::exemel::model::XmlName<'_>)",
        "ROOT_NAMESPACE.or(root.namespace)",
        "ROOT_PREFIX.or(root.prefix)",
        "fnappend_xml_element_with_context<",
        "fnwrite_xml_element_with_context(",
        "ToXmlElement::append_xml_element_with_context(",
        "ToXmlElement::write_xml_element_with_context(",
        "context.format(",
        "context.write_text(",
        "context.write_attribute(",
        "context.collection_entries(index.saturating_add(1))",
        "out.push_str(ifcontext.has_default_namespace(){\"<entryxmlns=\\\"\\\">\"}else{\"<entry>\"})",
        "let__previous_default_namespace=context.has_default_namespace();",
        "ifprefix.is_none(){context.replace_default_namespace(namespace.is_some());}",
        "})();context.replace_default_namespace(__previous_default_namespace);context.leave_element();result",
        "constROOT_PREFIX:",
    ] {
        assert!(tokens.contains(expected), "missing {expected}: {tokens}");
    }
    assert!(!tokens.contains("ToString::to_string"));
    assert!(!tokens.contains("TextEscapeWriter"));
    assert!(!tokens.contains("AttrEscapeWriter"));
    assert!(!tokens.contains("borrowed_text"));
    assert_eq!(
        tokens.matches("context.enter_element()?").count(),
        tokens.matches("context.leave_element()").count()
    );
}

#[test]
fn dom_writer_routes_attributes_before_content_in_both_entry_points() {
    let tokens = compact(expand_derive_to_xml_element(quote! {
        struct Record {
            #[xml(namespace = "urn:child", prefix = "c")] child: u32,
            #[xml(text, write_with = "format_body")] body: Text,
            #[xml(attribute, namespace = "urn:attributes", prefix = "a")] id: u32,
            #[xml(attribute, namespace = "urn:attributes", prefix = "a")] code: Option<u32>,
        }
    }));
    let (_, append) = tokens
        .split_once("fnappend_xml_element_with_context")
        .expect("DOM append");
    let (append, writer) = append
        .split_once("fnto_xml_element_string")
        .expect("DOM string output");
    let (_, writer) = writer
        .split_once("fnwrite_xml_element_with_context")
        .expect("DOM write");
    let (writer, _) = writer
        .split_once("constNAMES")
        .expect("end of main mapping");
    for (name, body) in [("append", append), ("write", writer)] {
        for field in ["id", "code", "child", "body"] {
            assert_eq!(
                body.matches(&format!("self.{field}")).count(),
                1,
                "{name}: {body}"
            );
        }
        let attr = body.find("self.code").expect("attribute");
        let child = body.find("self.child").expect("child");
        let text = body.find("self.body").expect("text");
        assert!(attr < child && child < text, "{name}: {body}");
        assert!(body.contains("format_body("), "{name}: {body}");
    }
    assert_eq!(
        writer.matches(r#"esc_attr("urn:attributes",out)"#).count(),
        1,
        "{writer}"
    );
    assert!(!writer.contains(r#"esc_attr("urn:child",out)"#), "{writer}");
    assert!(
        writer.contains(
            "context.write_attribute(&::exemel::serialization::ToXmlValue::xml_value(&self.id),out)"
        ),
        "{writer}"
    );
    assert!(
        writer.contains("iflet::core::option::Option::Some(value)=&self.code"),
        "{writer}"
    );
    assert!(
        writer.contains(
            "context.write_attribute(&::exemel::serialization::ToXmlValue::xml_value(value),out)"
        ),
        "{writer}"
    );
    assert!(
        !writer.contains("ifcontext.has_default_namespace()"),
        "{writer}"
    );
    assert!(
        writer.contains(
            "context.write_text(&::exemel::serialization::ToXmlValue::xml_value(&self.child),out)"
        ),
        "{writer}"
    );
    assert!(
        writer.contains("context.write_text(&format_body(&self.body)"),
        "{writer}"
    );
}

#[test]
fn dom_append_distinguishes_optional_nested_mappings_from_scalar_values() {
    let tokens = compact(expand_derive_to_xml_element(quote! {
        struct Record {
            #[xml(nested)] complex: Option<Child>,
            scalar: Option<u32>,
        }
    }));
    let (_, append) = tokens
        .split_once("fnappend_xml_element_with_context")
        .expect("DOM append");
    let (append, writer) = append
        .split_once("fnto_xml_element_string")
        .expect("end of DOM append");
    let (nested, scalar) = append
        .split_once(r#".at_field("complex"))?;"#)
        .expect("nested field scope");
    assert!(
        nested.contains("ifself.complex.is_some(){letvalue=&self.complex;"),
        "{nested}"
    );
    assert!(
        nested.contains("ToXmlElement::append_xml_element_with_context(value,"),
        "{nested}"
    );
    assert!(
        scalar.contains("iflet::core::option::Option::Some(value)=&self.scalar"),
        "{scalar}"
    );
    assert!(
        scalar.contains("elem.append_element_ns(child_namespace,child_prefix,\"scalar\")"),
        "{scalar}"
    );
    assert!(
        !scalar.contains("ToXmlElement::append_xml_element_with_context"),
        "{scalar}"
    );
    assert!(
        writer.contains(
            "context.write_text(&::exemel::serialization::ToXmlValue::xml_value(value),out)"
        ),
        "{writer}"
    );
}

#[test]
fn event_input_checks_scalar_buffers_and_passes_context_to_nested_states() {
    let tokens = compact(expand_derive_from_xml_events(input()));
    for expected in [
        "->impl::exemel::serialization::ElementState<Self>",
        "ElementState::push_event(state,event,context)",
        "context:&mut::exemel::serialization::Context",
        "__scalar.len().saturating_add(text.len())",
        "__field_1.len().saturating_add(text.len())",
        "context.collection_entries(__field_2.len().saturating_add(1))",
        "error.at_index(__field_2.len()).at_field(\"values\")",
        "Error::UnknownField",
        "attr.name.local",
    ] {
        assert!(tokens.contains(expected), "missing {expected}: {tokens}");
    }
    let check = tokens.find("__scalar.len().saturating_add");
    let push = tokens.find("__scalar.push_str");
    assert!(matches!((check, push), (Some(check), Some(push)) if check < push));
}

#[test]
fn event_output_checks_entries_before_producing_values() {
    let tokens = compact(expand_derive_to_xml_events(input()));
    for expected in [
        "->impl::exemel::serialization::EventSource",
        "EventSource::next_event(state,__events)",
        "__events:&mut::exemel::serialization::EventContext<'_>",
        "context.collection_entries(__index.saturating_add(1))",
        "Error>{letcontext=__events.context();context.collection_entries",
        "error.at_index(__entry_index).at_field(\"values\")",
        "derive_support::borrowed_events::format(",
        "__events.text(",
    ] {
        assert!(tokens.contains(expected), "missing {expected}: {tokens}");
    }
    assert!(!tokens.contains("stream::derive_support"));
    assert!(tokens.contains("self.values.get(__index)"));
    assert!(!tokens.contains("forvaluein&self.values"));
}

#[test]
fn delegated_shapes_use_inner_mapping_bounds_and_keep_root_metadata() {
    let input = quote! {
        #[xml(transparent, rename = "Root", namespace = "urn:root", prefix = "r")]
        struct Wrapper<T> where T: Clone { r#type: Box<T> }
    };
    for (expand, target) in [
        (
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
            "FromXmlElement",
        ),
        (expand_derive_from_xml_events, "FromXmlEvents"),
        (expand_derive_to_xml_element, "ToXmlElement"),
        (expand_derive_to_xml_events, "ToXmlEvents"),
    ] {
        let tokens = compact(expand(input.clone()));
        for expected in [
            format!("Box<T>:::exemel::serialization::{target}"),
            format!(
                "constIS_OPTION:::core::primitive::bool=<Box<T>as::exemel::serialization::{target}>::IS_OPTION;"
            ),
            String::from("T:Clone"),
            String::from("at_field(\"type\")"),
            String::from(
                "constROOT_LOCAL:::core::option::Option<&'staticstr>=::core::option::Option::Some(\"Root\")",
            ),
            String::from(
                "constROOT_NAMESPACE:::core::option::Option<&'staticstr>=::core::option::Option::Some(\"urn:root\")",
            ),
        ] {
            assert!(tokens.contains(&expected), "missing {expected}: {tokens}");
        }
        assert!(!tokens.contains("T:::exemel::serialization::FromXmlValue"));
        assert!(!tokens.contains("T:::exemel::serialization::ToXmlValue"));
        assert!(!tokens.contains("context.enter_element()"));
        let writes = target.starts_with("ToXml");
        assert_eq!(tokens.contains("constROOT_PREFIX"), writes, "{tokens}");
        if writes {
            assert!(tokens.contains(r#"Option::Some("r")"#), "{tokens}");
        }
    }
}

#[test]
fn recursive_delegation_omits_circular_bounds_but_retains_directional_overrides() {
    let concrete = quote!(
        struct Chain(Box<Chain>);
    );
    let generic = quote! {
        #[xml(bound(read = "T: ReadBound", write = "T: WriteBound"))]
        struct Wrapper<T>(Box<T>);
    };
    for (read, expand) in [
        (
            true,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
        (false, expand_derive_to_xml_element),
        (false, expand_derive_to_xml_events),
    ] {
        let tokens = compact(expand(concrete.clone()));
        assert!(!tokens.contains("forChainwhere"), "{tokens}");
        let tokens = compact(expand(generic.clone()));
        assert_eq!(tokens.contains("T:ReadBound"), read, "{tokens}");
        assert_eq!(tokens.contains("T:WriteBound"), !read, "{tokens}");
        assert!(
            !tokens.contains("Box<T>:::exemel::serialization"),
            "{tokens}"
        );
    }
}

#[test]
fn positional_mappings_keep_generic_bounds_and_error_indices() {
    for (expand, trait_name, route) in [
        (
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
            "FromXmlElement",
            "::ordered::dom::read(elem,2usize,",
        ),
        (
            expand_derive_from_xml_events,
            "FromXmlEvents",
            "::ordered::state(2usize,",
        ),
        (
            expand_derive_to_xml_element,
            "ToXmlElement",
            "::ordered::dom::write(name,out,",
        ),
        (
            expand_derive_to_xml_events,
            "ToXmlEvents",
            "::ordered::source(name,",
        ),
    ] {
        let tokens = compact(expand(quote! {
            struct Record<T>(T, Child<T>);
        }));
        assert!(tokens.contains(route), "{tokens}");
        for ty in ["T", "Child<T>"] {
            assert!(
                tokens.contains(&format!("{ty}:::exemel::serialization::{trait_name}")),
                "{tokens}"
            );
        }
        assert!(tokens.contains("error.at_index(0usize)"), "{tokens}");
        assert!(tokens.contains("error.at_index(1usize)"), "{tokens}");
    }
}

#[test]
fn unit_and_newtype_expansions_delegate_without_field_xml_scaffolding() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
        expand_derive_to_xml_element,
        expand_derive_to_xml_events,
    ] {
        let unit = compact(expand(quote!(
            struct Unit;
        )));
        assert!(unit.contains("<()as::exemel::serialization::"), "{unit}");
        assert!(
            unit.contains("constIS_OPTION:::core::primitive::bool=<()as"),
            "{unit}"
        );
        assert!(!unit.contains("at_index("));
        let newtype = compact(expand(quote!(
            struct Newtype<T>(T);
        )));
        assert!(
            newtype.contains("<Tas::exemel::serialization::"),
            "{newtype}"
        );
        assert!(newtype.contains("at_index(0)"), "{newtype}");
        assert!(
            newtype.contains("constIS_OPTION:::core::primitive::bool=<Tas"),
            "{newtype}"
        );
        assert!(!newtype.contains("context.enter_element()"));
    }
}

#[test]
fn directional_names_and_aliases_do_not_leak_between_read_and_write() {
    for (read, expand) in [
        (
            true,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
        (false, expand_derive_to_xml_element),
        (false, expand_derive_to_xml_events),
    ] {
        let tokens = compact(expand(quote! {
            #[xml(rename(deserialize = "Incoming", serialize = "Outgoing"))]
            struct Record {
                #[xml(rename(read = "incoming", write = "outgoing"), alias = "legacy")]
                value: String,
            }
        }));
        let (root, field, absent_root, absent_field) = if read {
            ("Incoming", "incoming", "Outgoing", "outgoing")
        } else {
            ("Outgoing", "outgoing", "Incoming", "incoming")
        };
        assert!(tokens.contains(&format!("Some(\"{root}\")")), "{tokens}");
        assert!(tokens.contains(&format!("\"{field}\"")), "{tokens}");
        assert!(!tokens.contains(&format!("\"{absent_root}\"")), "{tokens}");
        assert!(!tokens.contains(&format!("\"{absent_field}\"")), "{tokens}");
        assert_eq!(tokens.contains("\"legacy\""), read, "{tokens}");
    }
}

#[test]
fn rename_conventions_split_acronyms_and_preserve_explicit_names() {
    for (rule, expected) in [
        ("lowercase", "httpresponse_code"),
        ("UPPERCASE", "HTTPRESPONSE_CODE"),
        ("snake_case", "http_response_code"),
        ("SCREAMING_SNAKE_CASE", "HTTP_RESPONSE_CODE"),
        ("kebab-case", "http-response-code"),
        ("SCREAMING-KEBAB-CASE", "HTTP-RESPONSE-CODE"),
        ("PascalCase", "HttpResponseCode"),
        ("camelCase", "httpResponseCode"),
    ] {
        for expand in [
            expand_derive_from_xml_element,
            expand_derive_from_xml_events,
            expand_derive_to_xml_element,
            expand_derive_to_xml_events,
        ] {
            let tokens = compact(expand(quote! {
                #[xml(rename_all = #rule)]
                struct Record {
                    HTTPResponse_code: String,
                    #[xml(rename = "pinned")]
                    unchanged: String,
                }
            }));
            assert!(tokens.contains(&format!("\"{expected}\"")), "{tokens}");
            assert!(tokens.contains("\"pinned\""), "{tokens}");
        }
    }
}

#[test]
fn default_factories_and_scalar_hooks_keep_presence_checks() {
    for (events, expand) in [
        (
            false,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
    ] {
        let tokens = compact(expand(quote! {
            #[xml(default = "defaults")]
            struct Record {
                #[xml(text, read_with = "parse_text", default = "empty_text")]
                body: String,
                #[xml(attribute, default = "default_attribute")]
                attribute: Option<String>,
                #[xml(default = "default_child")]
                child: Option<u32>,
            }
        }));
        for expected in [
            "defaults()",
            "empty_text()",
            "default_attribute()",
            "default_child()",
        ] {
            assert!(tokens.contains(expected), "missing {expected}: {tokens}");
        }
        if events {
            assert!(tokens.contains("parse_text(text)"), "{tokens}");
            assert!(
                tokens.contains("iftext.is_empty(){empty_text()}"),
                "{tokens}"
            );
            assert!(tokens.contains("if__field_1.is_some()"), "{tokens}");
            assert!(
                tokens.contains("if__seen_2||__field_2.is_some()"),
                "{tokens}"
            );
        } else {
            assert!(tokens.contains("parse_text(&text)"), "{tokens}");
        }
    }
}

#[test]
fn event_writer_advances_through_content_without_counting_skipped_fields_or_attributes() {
    let tokens = compact(expand_derive_to_xml_events(quote! {
        struct Record {
            #[xml(skip_write)] ignored: Ignored,
            #[xml(attribute)] id: u32,
            first: u32,
            #[xml(attribute)] optional_id: Option<u32>,
            last: Vec<u32>,
        }
    }));
    let (_, stages) = tokens.split_once("match__stage{").expect("event stages");
    let (header, content) = stages
        .split_once("return__events.start(__name,__attrs)")
        .expect("root start event");
    assert!(header.contains("letvalue=&self.id;"), "{header}");
    assert!(
        header.contains("iflet::core::option::Option::Some(value)=&self.optional_id"),
        "{header}"
    );
    assert!(!tokens.contains("self.ignored"), "{tokens}");
    let (first, rest) = content
        .split_once("2usize=>{iflet::core::option::Option::Some(value)")
        .expect("second content stage");
    assert!(
        first.contains("1usize=>{iflet::core::option::Option::Some(value)"),
        "{first}"
    );
    assert!(first.contains("self.first"), "{first}");
    assert!(first.contains("__stage=2usize;__index=0;"), "{first}");
    let (last, end) = rest
        .split_once("3usize=>{__stage=4usize;")
        .expect("root end stage");
    assert!(last.contains("self.last.get(__index)"), "{last}");
    assert!(last.contains("__stage=3usize;__index=0;"), "{last}");
    assert!(end.starts_with("return__events.end(__name)"), "{end}");
}

#[test]
fn readers_reserve_legacy_attributes_only_for_eligible_scalars() {
    let fields = quote! {
        #[xml(skip_read, default = "empty")] ignored: Ignored,
        #[xml(attribute)] id: u32,
        #[xml(alias = "old")] count: Option<u32>,
        several: Vec<u32>,
        #[xml(namespace = "urn:qualified")] qualified: u32,
        #[xml(nested)] child: Child,
        #[xml(text)] body: String,
    };
    let tokens = compact(expand_derive_from_xml_events(
        quote!(struct Record { #fields }),
    ));
    assert!(tokens.contains("ignored:empty()"), "{tokens}");
    assert_eq!(tokens.matches("ignored:").count(), 1, "{tokens}");
    assert!(!tokens.contains(r#""ignored""#), "{tokens}");
    let legacy_arm = |name| {
        format!(
            r#"None,"{name}")=>{{iflet::core::option::Option::Some((_,previous))=__attribute_values"#
        )
    };
    for name in ["id", "count", "old"] {
        assert!(tokens.contains(&legacy_arm(name)), "{name}: {tokens}");
    }
    for name in ["ignored", "several", "qualified", "child", "body"] {
        assert!(!tokens.contains(&legacy_arm(name)), "{name}: {tokens}");
    }
    assert!(
        !tokens.contains(r#"Some("urn:qualified"),"qualified")=>{iflet"#),
        "{tokens}"
    );
    let dom = compact(expand_derive_from_xml_element(quote!(
        #[xml(deny_unknown)] struct Record { #fields }
    )));
    let (_, check) = dom
        .split_once("fornodeinelem.attributes(){")
        .expect("strict attribute check");
    assert!(!dom.contains(r#""ignored""#), "{dom}");
    let (known, _) = check
        .split_once(r#""unknownattribute""#)
        .expect("attribute error");
    for arm in [
        r#"("id",::core::option::Option::None)=>"#,
        r#"("count"|"old",::core::option::Option::None)=>"#,
    ] {
        assert!(known.contains(arm), "{known}");
    }
    assert!(!dom.contains("find_attr(elem,"), "{dom}");
    for name in ["ignored", "several", "qualified", "child", "body"] {
        assert!(!known.contains(&format!("\"{name}\"")), "{known}");
        assert!(
            !dom.contains(&format!(
                r#"find_attr(elem,::core::option::Option::None,"{name}""#
            )),
            "{name}: {dom}"
        );
    }
    let required = compact(expand_derive_from_xml_element(quote!(
        struct Record {
            value: u32,
        }
    )));
    assert!(
        required.contains(r#"Option::Some(attr)=>parse_scalar::<u32>(&attr,"value",context)?"#),
        "{required}"
    );
    let lenient = compact(expand_derive_from_xml_element(
        quote!(struct Record { #fields }),
    ));
    assert!(!lenient.contains(r#""unknownattribute""#), "{lenient}");
    assert!(!lenient.contains(r#""unknownelement""#), "{lenient}");
}

#[test]
fn dom_field_reader_uses_the_caller_scope_and_reserved_names_signature() {
    let tokens = compact(expand_derive_from_xml_element(quote! {
        #[xml(deny_unknown)]
        struct Record { value: u32 }
    }));
    let (element, fields) = tokens.split_once("fnread_fields<").expect("field reader");
    let (signature, body) = fields.split_once('{').expect("reader body");
    assert!(
        signature.contains(
            "_reserved:&[::exemel::serialization::derive_support::field_routing::FieldName]"
        ),
        "{signature}"
    );
    assert!(element.contains(r#""unknownelement""#), "{element}");
    assert!(!body.contains(r#""unknownelement""#), "{body}");
    assert_eq!(
        element.matches("context.enter_element()?").count(),
        body.matches("context.enter_element()?").count() + 1,
        "{tokens}"
    );
}

#[test]
fn conditional_attributes_use_the_skip_predicate_before_event_emission() {
    let tokens = compact(expand_derive_to_xml_events(quote! {
        struct Record {
            #[xml(attribute, skip_serializing_if = "is_empty")]
            value: String,
        }
    }));
    let skip = tokens
        .find("if!is_empty(&self.value)")
        .expect("skip predicate");
    let emit = tokens[skip..]
        .find("__attrs.push(")
        .expect("attribute emission");
    assert!(emit > 0, "{tokens}");
}

#[test]
#[expect(
    clippy::literal_string_with_formatting_args,
    reason = "expected strings are normalized generated Rust struct expressions"
)]
fn borrowed_transparent_mappings_choose_owned_or_borrowed_inner_traits() {
    for (events, expand) in [
        (
            false,
            expand_derive_from_xml_element_borrowed as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events_borrowed),
    ] {
        for (input, borrowed, construct) in [
            (
                quote!(
                    struct Wrapper<T>(T);
                ),
                false,
                "Self(value)",
            ),
            (
                quote!(
                    struct Wrapper<'a>(#[xml(borrow)] Cow<'a, str>);
                ),
                true,
                "Self(value)",
            ),
            (
                quote!(
                    #[xml(transparent)]
                    struct Wrapper<'a> {
                        #[xml(borrow)]
                        value: Cow<'a, str>,
                    }
                ),
                true,
                "Self{value:value}",
            ),
            (
                quote!(
                    #[xml(transparent)]
                    struct Wrapper<'a> {
                        value: &'a str,
                    }
                ),
                true,
                "Self{value:value}",
            ),
            (
                quote!(
                    struct Wrapper(Box<Wrapper>);
                ),
                false,
                "Self(value)",
            ),
        ] {
            let tokens = compact(expand(input));
            let target = match (events, borrowed) {
                (true, true) => "FromXmlEventsBorrowed<'__exemel_borrow>",
                (true, false) => "FromXmlEvents",
                (false, true) => "FromXmlElementBorrowed<'__exemel_borrow>",
                (false, false) => "FromXmlElement",
            };
            assert!(
                tokens.contains(&format!("as::exemel::serialization::{target}>::")),
                "{tokens}"
            );
            assert!(tokens.contains(construct), "{tokens}");
            if events {
                let (state, push) = if borrowed {
                    ("borrowed_element_state", "BorrowedElementState::push")
                } else {
                    ("element_state", "ElementState::push_event")
                };
                assert!(tokens.contains(&format!(">::{state}();")), "{tokens}");
                assert!(tokens.contains(push), "{tokens}");
            } else {
                let decode = if borrowed {
                    "from_xml_element_borrowed_with_context(elem,context)"
                } else {
                    "from_xml_element_with_context(elem,context)"
                };
                assert!(tokens.contains(decode), "{tokens}");
            }
            assert!(!tokens.contains("Box<Wrapper>:"), "{tokens}");
        }
    }
}

#[test]
fn borrowed_text_distinguishes_references_cows_and_byte_storage() {
    for expand in [
        expand_derive_from_xml_element_borrowed,
        expand_derive_from_xml_events_borrowed,
    ] {
        for (ty, expected, rejects_owned) in [
            (quote!(&'a str), "__Cow::Borrowed(text)=>text,", true),
            (
                quote!(&'a [u8]),
                "__Cow::Borrowed(text)=>text.as_bytes(),",
                true,
            ),
            (quote!(Cow<'a, str>), ";__value},", false),
            (
                quote!(Cow<'a, [u8]>),
                "__Cow::Owned(text)=>__Cow::Owned(text.into_bytes())",
                false,
            ),
        ] {
            let tokens = compact(expand(quote! {
                struct Record<'a> {
                    #[xml(text, borrow)]
                    value: #ty,
                }
            }));
            assert!(tokens.contains(expected), "missing {expected}: {tokens}");
            assert_eq!(
                tokens.contains("sourcetextrequiresownedstorage;useCow"),
                rejects_owned,
                "{tokens}"
            );
        }
    }
}

#[test]
fn borrowed_bounds_override_inference_but_preserve_user_lifetime_constraints() {
    for expand in [
        expand_derive_from_xml_element_borrowed,
        expand_derive_from_xml_events_borrowed,
    ] {
        let tokens = compact(expand(quote! {
            #[xml(bound(deserialize = "T: Custom"))]
            struct Record<'a, '__exemel_state, '__exemel_borrow, T, const N: usize>
            where T: Clone {
                #[xml(borrow)]
                value: Cow<'a,str>,
                data: T,
            }
        }));
        for expected in [
            "T:Clone",
            "T:Custom",
            "'__exemel_borrow_:'a",
            "'__exemel_borrow_:'__exemel_state",
            "'__exemel_borrow_:'__exemel_borrow",
            "constN:usize",
        ] {
            assert!(tokens.contains(expected), "missing {expected}: {tokens}");
        }
        assert!(
            !tokens.contains("T:::exemel::serialization::FromXmlValue"),
            "{tokens}"
        );
        assert!(!tokens.contains("Scalar<T>:"), "{tokens}");
        let empty = compact(expand(quote! {
            #[xml(bound(read = ""))]
            struct Wrapper<T>(T);
        }));
        assert!(empty.contains("forWrapper<T>{"), "{empty}");
    }
    let events = compact(expand_derive_from_xml_events_borrowed(quote! {
        struct Record<'__exemel_state, '__exemel_state_> {
            #[xml(borrow)] value: Cow<'__exemel_state,str>,
            #[xml(borrow)] other: Cow<'__exemel_state_,str>,
        }
    }));
    assert!(
        events.contains("borrowed_element_state<'__exemel_state__>"),
        "{events}"
    );
}

#[test]
fn borrowed_readers_can_share_a_type_without_redeclaring_helper_modules() {
    let input = quote! {
        struct Record<'a> {
            #[xml(borrow)]
            value: &'a str,
        }
    };
    let modules = [
        expand_derive_from_xml_element_borrowed,
        expand_derive_from_xml_events_borrowed,
    ]
    .map(|expand| {
        let output = expand(input.clone());
        let file = syn::parse2::<syn::File>(output).expect("reader syntax");
        expanded_items(&file)
            .into_iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) => Some(module.ident.clone()),
                _ => None,
            })
            .expect("borrowed reader helper module")
    });
    assert_ne!(modules[0], modules[1]);
}

#[test]
fn borrowed_named_mappings_keep_defaults_hooks_and_adapter_state() {
    for (events, expand) in [
        (
            false,
            expand_derive_from_xml_element_borrowed as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events_borrowed),
    ] {
        let tokens = compact(expand(quote! {
            #[xml(default = "defaults", deny_unknown)]
            struct Record<'a> {
                #[xml(skip)] ignored: usize,
                #[xml(attribute, borrow, default)] name: Cow<'a,str>,
                #[xml(text, default = "empty", read_with = "read_text")] body: String,
                #[xml(default = "optional", read_with = "parse_optional")] optional: Option<u32>,
                #[xml(read_with = "parse_required")] required: u32,
                #[xml(adapter = "Adapter")] adapted: Adapted,
                #[xml(borrow)] nested: Cow<'a,str>,
                #[xml(default)] many: Vec<u32>,
                #[xml(attribute, borrow, default = "optional_attribute")]
                optional_name: Option<Cow<'a,str>>,
            }
        }));
        for expected in [
            "defaults()",
            "ignored:__defaults.ignored",
            "Cow<'a,str>: ::core::default::Default",
            "parse_optional",
            "parse_required",
            "value.map(|value|parse_optional(&value.into_inner())",
            "letvalue=parse_required(&value.into_inner())",
            "if__seen_3{::core::mem::take(&mut__slot_3)}else{optional()}",
            "optional_attribute()",
            "read_text",
            "if__seen_7",
            "Error::UnknownField(",
        ] {
            let expected: String = expected.split_whitespace().collect();
            assert!(tokens.contains(&expected), "missing {expected}: {tokens}");
        }
        for expected in if events {
            [
                "String::from(attr.name.local)",
                "String::from(expanded.local)",
            ]
        } else {
            [
                "String::from(attr.local_name())",
                "String::from(child.local_name())",
            ]
        } {
            assert!(tokens.contains(expected), "missing {expected}: {tokens}");
        }
        assert!(
            tokens.contains(if events {
                "Adapter::element_state()"
            } else {
                "Adapter::from_element(child,context)"
            }),
            "{tokens}"
        );
        if events {
            assert!(
                tokens.contains("optional_name:__slot_8.take().or_else(||optional_attribute())"),
                "{tokens}"
            );
        }
        assert!(
            tokens.contains("FromXmlElementBorrowed<'__exemel_borrow>")
                || tokens.contains("FromXmlEventsBorrowed<'__exemel_borrow>"),
            "{tokens}"
        );
        assert!(
            !tokens.contains("Adapted:::exemel::serialization::"),
            "{tokens}"
        );
    }
    let defaults = compact(expand_derive_from_xml_events_borrowed(quote! {
        #[xml(default)]
        struct Record { value: u32 }
    }));
    assert!(
        defaults.contains("Record:::core::default::Default"),
        "{defaults}"
    );
    assert!(
        defaults.contains("let__defaults:Self=::core::default::Default::default()"),
        "{defaults}"
    );
}

#[test]
fn borrowed_transparent_bounds_distinguish_recursive_types_from_similar_names() {
    for (expand, target) in [
        (
            expand_derive_from_xml_element_borrowed as fn(TokenStream) -> TokenStream,
            "FromXmlElement",
        ),
        (expand_derive_from_xml_events_borrowed, "FromXmlEvents"),
    ] {
        let recursive = compact(expand(quote! {
            struct Linked_Record(Option<Box<Linked_Record>>);
        }));
        assert!(
            recursive.contains(&format!(
                "<Option<Box<Linked_Record>>as::exemel::serialization::{target}>"
            )),
            "{recursive}"
        );
        assert!(
            !recursive.contains("whereOption<Box<Linked_Record>>:"),
            "{recursive}"
        );

        let distinct = compact(expand(quote! {
            struct Linked(Linked_Inner);
        }));
        assert!(
            distinct.contains(&format!(
                "whereLinked_Inner:::exemel::serialization::{target}"
            )),
            "{distinct}"
        );

        let named = compact(expand(quote! {
            #[xml(transparent)]
            struct Record { first: u32, second: u32 }
        }));
        assert!(named.contains(r#""first""#), "{named}");
        assert!(named.contains(r#""second""#), "{named}");
    }
}

#[test]
fn borrowed_scalar_attributes_keep_optional_and_required_reads_distinct() {
    let fields = quote! {
        #[xml(deny_unknown)]
        struct Record<'a> {
            #[xml(attribute, borrow, alias = "old")] optional: Option<&'a str>,
            #[xml(attribute, read_with = "custom")] value: Custom,
            #[xml(attribute)] count: u32,
            #[xml(text, borrow)] body: Cow<'a, str>,
        }
    };
    let dom = compact(expand_derive_from_xml_element_borrowed(fields.clone()));
    let events = compact(expand_derive_from_xml_events_borrowed(fields));
    for tokens in [&dom, &events] {
        assert!(
            tokens.contains("u32:::exemel::serialization::FromXmlValue"),
            "{tokens}"
        );
        assert!(
            !tokens.contains("Custom:::exemel::serialization::FromXmlValue"),
            "{tokens}"
        );
        assert!(
            !tokens.contains("&'astr:::exemel::serialization::FromXmlValue"),
            "{tokens}"
        );
        assert!(tokens.contains(r#""old""#), "{tokens}");
        assert!(tokens.contains("MissingField"), "{tokens}");
    }
    assert!(
        dom.contains(r#"attr.local_name()=="optional"||attr.local_name()=="old""#),
        "{dom}"
    );
    let (_, strict) = events
        .split_once("forattrinattributes{if!(")
        .expect("strict attribute check");
    let (known, _) = strict
        .split_once("Error::UnknownField(")
        .expect("unknown attribute error");
    for name in ["optional", "old", "value", "count"] {
        assert!(
            known.contains(&format!(
                r#"matches_name(attr.name,::core::option::Option::None,"{name}")"#
            )),
            "{known}"
        );
    }
    assert!(events.contains("optional:__slot_0.take()"), "{events}");
    assert!(events.contains("letmut__text_3:__Cow"), "{events}");
    assert!(
        events.contains("__text_3.len().saturating_add(text.len())"),
        "{events}"
    );
    assert_eq!(events.matches("body:").count(), 1, "{events}");
}

#[test]
fn borrowed_reader_keeps_plain_optional_and_repeated_slots_distinct() {
    let input = quote! {
        struct Record<'a> {
            #[xml(attribute, borrow)] required: &'a str,
            #[xml(attribute, borrow)] optional: Option<&'a str>,
            single: Child,
            maybe: Option<Child>,
            many: Vec<Child>,
            #[xml(text, borrow)] body: Cow<'a, str>,
        }
    };
    let tokens = compact(expand_derive_from_xml_events_borrowed(input.clone()));
    assert!(tokens.contains("impl<'__exemel_borrow,'a>"), "{tokens}");
    assert!(tokens.contains("'__exemel_borrow:'a"), "{tokens}");
    for (index, ty) in [(0, "&'astr"), (1, "&'astr"), (2, "Child"), (3, "Child")] {
        assert!(
            tokens.contains(&format!(
                "letmut__slot_{index}=::core::option::Option::<{ty}>::None"
            )),
            "{tokens}"
        );
    }
    for expected in [
        "letmut__slot_4=",
        "::Vec::<Child>::new()",
        "single:__slot_2.take().ok_or_else(",
        "maybe:__slot_3.take()",
        "many:::core::mem::take(&mut__slot_4)",
        "__slot_3=value;",
        "__slot_4.push(value)",
        "__state_2=::core::option::Option::Some(<Childas::exemel::serialization::FromXmlEvents>::element_state())",
        "__state_3=::core::option::Option::Some(<::core::option::Option<Child>as::exemel::serialization::FromXmlEvents>::element_state())",
        r#"matches_name(attr.name,::core::option::Option::None,"required")"#,
        r#"matches_name(attr.name,::core::option::Option::None,"optional")"#,
    ] {
        assert!(tokens.contains(expected), "missing {expected}: {tokens}");
    }
    assert!(!tokens.contains("letmut__state_5"), "{tokens}");
    assert!(
        !tokens.contains("&'astr:::core::default::Default"),
        "{tokens}"
    );
    let dom = compact(expand_derive_from_xml_element_borrowed(input));
    let (_, values) = dom
        .split_once("::core::result::Result::Ok(Self{")
        .expect("DOM values");
    let (required, values) = values.split_once("optional:").expect("optional attribute");
    let (optional, elements) = values.split_once("single:").expect("element fields");
    assert!(required.contains("MissingField("), "{required}");
    assert!(!required.contains("Some(match__value"), "{required}");
    assert!(optional.contains("Some(match__value"), "{optional}");
    assert!(!optional.contains("MissingField"), "{optional}");
    assert!(
        elements
            .contains("as::exemel::serialization::FromXmlElement>::from_xml_element_with_context"),
        "{elements}"
    );
    assert!(
        !elements.contains("::exemel::serialization::FromXmlEvents"),
        "{elements}"
    );
}

#[test]
fn borrowed_deny_unknown_handles_empty_known_name_sets() {
    for expand in [
        expand_derive_from_xml_element_borrowed,
        expand_derive_from_xml_events_borrowed,
    ] {
        for fields in [
            quote!(),
            quote!(#[xml(text)] text: String),
            quote!(#[xml(nested)] child: Child),
        ] {
            let tokens = compact(expand(quote! {
                #[xml(deny_unknown)] struct Record { #fields }
            }));
            assert_eq!(
                tokens.matches("Error::UnknownField(").count(),
                2,
                "{tokens}"
            );
            assert!(
                tokens.contains("String::from(attr.name.local)")
                    || tokens.contains("String::from(attr.local_name())"),
                "{tokens}"
            );
            assert!(
                tokens.contains("String::from(expanded.local)")
                    || tokens.contains("String::from(child.local_name())"),
                "{tokens}"
            );
            assert!(
                tokens.contains("http://www.w3.org/2001/XMLSchema-instance"),
                "{tokens}"
            );
        }
    }
}

#[test]
fn generated_source_parameters_avoid_type_and_const_parameter_names() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_element_borrowed,
    ] {
        let tokens = compact(expand(quote! {
            struct Record<'a, __ExemelSource, const __ExemelSource_: usize> {
                #[xml(skip)] marker: PhantomData<&'a __ExemelSource>,
                value: u32,
            }
        }));
        assert!(tokens.contains("__ExemelSource__:"), "{tokens}");
    }
}

#[test]
fn enum_payload_generics_drop_dependencies_on_removed_parameters() {
    for (read, expand) in [
        (
            true,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
        (false, expand_derive_to_xml_element),
        (false, expand_derive_to_xml_events),
    ] {
        let tokens = compact(expand(quote! {
            enum Choice<'a, T_Value: Relation<U_Value, V_Value>, U_Value, V_Value, const N: usize>
            where T_Value: Relation<U_Value, V_Value> {
                Retained { #[xml(nested)] value: Holder<'a,T_Value,N> },
                Discarded(U_Value, V_Value),
            }
        }));
        if read {
            assert!(tokens.contains("<'a,T_Value,constN:usize>{"), "{tokens}");
        }
        assert!(
            tokens.contains("Choice<'a,T_Value,U_Value,V_Value,N>"),
            "{tokens}"
        );
        assert!(
            tokens.contains("T_Value:Relation<U_Value,V_Value>"),
            "{tokens}"
        );
        assert!(
            !tokens.contains("<'a,T_Value:Relation<U_Value,V_Value>,constN:usize>"),
            "{tokens}"
        );
    }
}

#[test]
fn enum_payloads_use_directional_bounds_and_only_adopt_valid_unknown_field_checks() {
    let input = quote! {
        #[xml(deny_unknown)]
        enum Choice<T> {
            Named { #[xml(nested)] child: T },
            Newtype(T),
        }
    };
    for (events, expand) in [
        (
            false,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
    ] {
        let tokens = compact(expand(input.clone()));
        assert!(!tokens.contains("compile_error"), "{tokens}");
        let (_, outer) = tokens
            .split_once("forChoice<T>where")
            .expect("outer enum bounds");
        let (bounds, _) = outer.split_once('{').expect("bounds before implementation");
        let target = if events {
            "FromXmlEvents"
        } else {
            "FromXmlElement"
        };
        assert_eq!(
            bounds
                .matches(&format!(":::exemel::serialization::{target}"))
                .count(),
            2,
            "{bounds}"
        );
        assert!(tokens.contains("constDENY_UNKNOWN:bool=true"), "{tokens}");
    }

    for (events, expand) in [
        (
            false,
            expand_derive_to_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_to_xml_events),
    ] {
        let tokens = compact(expand(input.clone()));
        let (_, outer) = tokens
            .split_once("forChoice<T>where")
            .expect("outer enum bounds");
        let (bounds, _) = outer.split_once('{').expect("bounds before implementation");
        let target = if events {
            "ToXmlEvents"
        } else {
            "ToXmlElement"
        };
        assert!(
            bounds.contains(&format!("T:::exemel::serialization::{target}")),
            "{bounds}"
        );
    }

    let permissive = compact(expand_derive_from_xml_element(quote! {
        enum Choice { Named { field: u32 } }
    }));
    assert!(!permissive.contains("unknownattribute"), "{permissive}");
    assert!(!permissive.contains("unknownelement"), "{permissive}");
}

#[test]
fn enum_directional_names_skips_and_fallbacks_keep_variant_paths() {
    for (read, expand) in [
        (
            true,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
        (false, expand_derive_to_xml_element),
        (false, expand_derive_to_xml_events),
    ] {
        for tag in [quote!(), quote!(tag = "kind",)] {
            let tokens = compact(expand(quote! {
                #[xml(#tag rename_all = "kebab-case")]
                enum Choice {
                    #[xml(rename(read = "incoming", write = "outgoing"), alias = "old")]
                    SomeValue { value: String },
                    #[xml(skip, namespace = "urn:skipped")]
                    Named { value: String },
                    #[xml(skip)] Tuple(u32),
                    #[xml(skip)] Unit,
                    #[xml(other)] Unknown,
                }
            }));
            assert!(
                tokens.contains(if read { "\"incoming\"" } else { "\"outgoing\"" }),
                "{tokens}"
            );
            assert_eq!(tokens.contains("\"old\""), read, "{tokens}");
            assert!(tokens.contains("skippedenumvariant"), "{tokens}");
            assert!(tokens.contains("at_variant("), "{tokens}");
            assert!(tokens.contains("Self::Unknown"), "{tokens}");
            if !tag.is_empty() && read {
                assert!(tokens.contains("\"{urn:skipped}named\""), "{tokens}");
            }
        }
    }
}

#[test]
fn directional_enum_skips_leave_other_variants_and_writer_entry_points_usable() {
    let input = quote! {
        enum Choice {
            #[xml(skip_read)] WriteOnly { data: u32 },
            #[xml(skip_write)] ReadOnly(u32),
            Shared { data: String },
        }
    };
    for (name, output, skipped, accepted) in [
        (
            "DOM reader",
            expand_derive_from_xml_element(input.clone()),
            "WriteOnly",
            "ReadOnly",
        ),
        (
            "event reader",
            expand_derive_from_xml_events(input.clone()),
            "WriteOnly",
            "ReadOnly",
        ),
        (
            "DOM writer",
            expand_derive_to_xml_element(input.clone()),
            "ReadOnly",
            "WriteOnly",
        ),
        (
            "event writer",
            expand_derive_to_xml_events(input),
            "ReadOnly",
            "WriteOnly",
        ),
    ] {
        let output = compact(output);
        assert!(
            output.contains(&format!(
                r#"mapping("skippedenumvariant").at_variant("{skipped}")"#
            )),
            "{name}: {output}"
        );
        assert!(
            !output.contains(&format!(
                r#"mapping("skippedenumvariant").at_variant("{accepted}")"#
            )),
            "{name}: {output}"
        );
        assert!(output.contains("Self::Shared{"), "{name}: {output}");
        let skipped_count = output.matches("skippedenumvariant").count();
        assert_eq!(
            skipped_count,
            if name == "DOM writer" { 2 } else { 1 },
            "{name}: {output}"
        );
        if name.ends_with("writer") {
            assert_eq!(output.matches("Self::ReadOnly(").count(), skipped_count);
        }
        if name == "event writer" {
            assert!(
                output
                    .contains("PublicSource::new(move|_:&mut::exemel::serialization::EventContext"),
                "{output}"
            );
        }
    }
}

#[test]
fn enum_layouts_select_matching_reader_and_writer_protocols() {
    for (options, tagged, expected) in [
        (
            quote!(),
            true,
            [
                "::enum_support::read_with_policy(",
                "::enum_support::state_with_policy(",
                "::ordered::dom::write(",
                "::ordered::source(",
            ],
        ),
        (
            quote!(tag = "kind"),
            true,
            [
                r#"::tagged::dom::payload(elem,"kind",::core::option::Option::None,false,true,context)"#,
                r#"::tagged::state("kind",::core::option::Option::None,false,"#,
                "::tagged::dom::write(",
                "::tagged::source(",
            ],
        ),
        (
            quote!(tag = "kind", content = "body", tag_child, late_tag),
            true,
            [
                r#"::tagged::dom::payload(elem,"kind",::core::option::Option::Some("body"),true,true,context)"#,
                r#"::tagged::late_state("kind",::core::option::Option::Some("body"),true,"#,
                "::tagged::dom::write(",
                "::tagged::source(",
            ],
        ),
        (
            quote!(untagged),
            false,
            [
                "::Error::NoMatchingVariant(failures)",
                "::Error::NoMatchingVariant(failures)",
                "matchself{",
                "matchself{",
            ],
        ),
    ] {
        let input = quote! {
            #[xml(deny_unknown, crate = "crate::facade",
                  rename(read = "from", write = "to"), #options)]
            enum Choice {
                r#type { value: u32 },
                Other { text: String },
            }
        };
        for ((expand, path, mapping), expected) in [
            (
                expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
                "crate::facade::serialization",
                "FromXmlElement",
            ),
            (
                expand_derive_from_xml_events,
                "crate::facade::serialization",
                "FromXmlEvents",
            ),
            (
                expand_derive_to_xml_element,
                "crate::facade::serialization",
                "ToXmlElement",
            ),
            (
                expand_derive_to_xml_events,
                "crate::facade::serialization",
                "ToXmlEvents",
            ),
        ]
        .into_iter()
        .zip(expected)
        {
            let expansion = expand(input.clone());
            let file = syn::parse2::<syn::File>(expansion.clone()).expect("enum expansion syntax");
            let output = compact(expansion);
            assert!(output.contains(expected), "missing {expected}: {output}");
            assert_enum_mapping_shape(&file, &output, path, mapping, options.is_empty());
            if tagged {
                assert!(output.contains("\"type\""), "{output}");
                assert!(!output.contains("\"r#type\""), "{output}");
            } else if mapping == "ToXmlElement" {
                assert!(
                    !output.contains("letparent=&mutelem.as_node_mut();"),
                    "{output}"
                );
            }
        }
    }
}

fn assert_enum_mapping_shape(
    file: &syn::File,
    output: &str,
    path: &str,
    mapping: &str,
    external: bool,
) {
    let (_, mapping_impl) = output
        .split_once(&format!("impl{path}::{mapping}forChoice"))
        .expect("enum mapping implementation");
    assert!(mapping_impl.starts_with('{'), "{mapping_impl}");
    let writing = mapping.starts_with("To");
    let root = if writing { "to" } else { "from" };
    assert!(
        mapping_impl.contains(&format!(
            r#"ROOT_LOCAL:::core::option::Option<&'staticstr>=::core::option::Option::Some("{root}")"#
        )),
        "{mapping_impl}"
    );
    assert!(
        !file
            .items
            .iter()
            .any(|item| matches!(item, syn::Item::Impl(_) | syn::Item::Mod(_))),
        "top-level expansion must be isolated inside `const _: () = {{ ... }};`: {output}"
    );
    assert!(
        expanded_items(file)
            .into_iter()
            .any(|item| matches!(item, syn::Item::Impl(_))),
        "{output}"
    );
    if writing {
        let expected_matches = match (external, mapping) {
            (true, _) => 0,
            (false, "ToXmlElement") => 2,
            (false, _) => 1,
        };
        assert_eq!(
            mapping_impl
                .matches("let__outer_name=name;matchself{")
                .count(),
            expected_matches,
            "{mapping_impl}"
        );
        if external && mapping == "ToXmlElement" {
            assert!(
                mapping_impl.contains("letparent=&mutelem.as_node_mut();"),
                "{mapping_impl}"
            );
        }
        if external {
            assert!(
                mapping_impl.contains(r#"XmlName{local:"type","#),
                "{mapping_impl}"
            );
        }
    } else {
        let payloads = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Const(item) => match &*item.expr {
                    syn::Expr::Block(block) => Some(&block.block.stmts),
                    _ => None,
                },
                _ => None,
            })
            .expect("reader payload scope");
        for item in payloads {
            if let syn::Stmt::Item(syn::Item::Struct(payload)) = item {
                let name = &payload.ident;
                assert!(
                    mapping_impl.contains(&format!("<{name}as"))
                        || mapping_impl.contains(&format!("decode_with_context::<{name}>")),
                    "{mapping_impl}"
                );
            }
        }
    }
}

#[test]
fn enum_discriminator_dispatch_preserves_namespaces_and_payload_boundaries() {
    for (options, wrapped, tag_child) in [
        (quote!(tag = "kind"), false, false),
        (quote!(tag = "kind", content = "body"), true, false),
        (quote!(tag = "kind", tag_child), false, true),
        (
            quote!(tag = "kind", content = "body", tag_child),
            true,
            true,
        ),
    ] {
        let input = quote! {
            #[xml(#options)]
            enum Choice {
                #[xml(rename = "entry", alias = "legacy", namespace = "urn:variant")]
                Named { value: u32 },
                Unit,
            }
        };
        let uri = "urn:variant";
        let entry = format!("{{{uri}}}entry");
        let alias = format!("{{{uri}}}legacy");
        let dom = compact(expand_derive_from_xml_element(input.clone()));
        let events = compact(expand_derive_from_xml_events(input.clone()));
        assert!(
            dom.contains(&format!(
                r#"("{entry}"|"{alias}",::core::option::Option::None)=>"#
            )),
            "{dom}"
        );
        assert!(
            dom.contains("String::from(discriminator.as_str())"),
            "{dom}"
        );
        let (_, reader) = dom
            .split_once("::FromXmlElementforChoice")
            .expect("enum reader");
        assert_eq!(
            reader.contains("context.leave_element();"),
            wrapped,
            "{reader}"
        );
        assert!(
            reader.contains(if wrapped {
                "context.depth().saturating_add(0usize)"
            } else {
                "context.depth().saturating_add(1usize)"
            }),
            "{reader}"
        );
        assert_eq!(dom.contains("::tagged::dom::unit("), !wrapped, "{dom}");
        let (_, attributes) = dom
            .split_once("fornodeinelem.attributes(){")
            .expect("payload attribute discovery");
        let (attributes, _) = attributes
            .split_once("forchildinelem.as_node().child_elements(){")
            .expect("payload child discovery");
        assert_eq!(
            attributes.contains(r#"("kind",::core::option::Option::None)=>"#),
            !wrapped && !tag_child,
            "{dom}"
        );
        assert_eq!(
            dom.contains(r#"("kind",::core::option::Option::None)=>"#),
            !wrapped,
            "{dom}"
        );
        assert!(
            events.contains(&format!(r#"__tag=="{entry}"||__tag=="{alias}""#)),
            "{events}"
        );
        assert!(events.contains("String::from(__tag)"), "{events}");
        assert!(events.contains("letmut__state_0="), "{events}");
        assert!(events.contains("letmut__state_1="), "{events}");
        assert!(!events.contains("expectedenumvariant"), "{events}");

        let writer = compact(expand_derive_to_xml_element(input.clone()));
        let source = compact(expand_derive_to_xml_events(input));
        assert_enum_discriminator_writers(&writer, &source, &entry, &alias, wrapped, tag_child);
    }
}

fn assert_enum_discriminator_writers(
    writer: &str,
    source: &str,
    entry: &str,
    alias: &str,
    wrapped: bool,
    tag_child: bool,
) {
    assert!(
        writer.contains(&format!(r#""kind","{entry}",{tag_child},context"#)),
        "{writer}"
    );
    assert!(
        source.contains(&format!(r#""kind","{entry}",{tag_child})"#)),
        "{source}"
    );
    for (output, call) in [
        (writer, "::ordered::dom::append("),
        (writer, "::ordered::dom::write("),
        (source, "::ordered::source(__outer_name,"),
        (writer, r#"letname=::exemel::model::XmlName::new("body")"#),
    ] {
        assert_eq!(output.contains(call), wrapped, "{output}");
    }
    assert_eq!(
        writer.contains("letname=__outer_name;"),
        !wrapped,
        "{writer}"
    );
    assert_eq!(
        source.contains("let__name=__outer_name;"),
        !wrapped,
        "{source}"
    );
    for output in [writer, source] {
        assert!(!output.contains(alias), "{output}");
        assert!(!output.contains("__exemel_discriminator"), "{output}");
    }
}

#[test]
fn enum_discriminator_collision_checks_respect_namespace_and_payload_scope() {
    for (options, field) in [
        (
            quote!(tag = "kind"),
            quote!(#[xml(attribute, namespace = "urn:payload", prefix = "p")] kind: u32),
        ),
        (
            quote!(tag = "kind", tag_child),
            quote!(#[xml(namespace = "urn:payload", prefix = "p")] kind: u32),
        ),
        (
            quote!(tag = "kind", tag_child),
            quote!(#[xml(attribute)] kind: u32),
        ),
        (
            quote!(tag = "kind", content = "body"),
            quote!(#[xml(attribute)] kind: u32),
        ),
        (
            quote!(tag = "kind", content = "body", tag_child),
            quote!(kind: u32),
        ),
    ] {
        let input = quote! {
            #[xml(#options)]
            enum Choice { Value { #field } }
        };
        for expand in [
            expand_derive_from_xml_element,
            expand_derive_from_xml_events,
            expand_derive_to_xml_element,
            expand_derive_to_xml_events,
        ] {
            let output = compact(expand(input.clone()));
            assert!(output.contains("forChoice{"), "{input}: {output}");
        }
    }
}

#[test]
fn external_enum_dispatch_preserves_expanded_names_and_reports_unknown_local_names() {
    let input = quote! {
        enum Choice {
            #[xml(namespace = "urn:variant", alias = "legacy")]
            Entry { value: u32 },
            #[xml(namespace = "urn:variant", skip_read)]
            Unavailable,
            Empty,
        }
    };
    let dom = compact(expand_derive_from_xml_element(input.clone()));
    let events = compact(expand_derive_from_xml_events(input));
    assert!(
        dom.contains(r#"("Entry"|"legacy",::core::option::Option::Some("urn:variant"))=>"#),
        "{dom}"
    );
    assert!(dom.contains("String::from(child.local_name())"), "{dom}");
    assert!(
        dom.contains(r#"("Unavailable",::core::option::Option::Some("urn:variant"))=>"#),
        "{dom}"
    );
    for local in ["Entry", "legacy", "Unavailable"] {
        assert!(
            events.contains(&format!(
                r#"matches_name(expanded,::core::option::Option::Some("urn:variant"),"{local}")"#
            )),
            "{events}"
        );
    }
    assert!(events.contains("String::from(expanded.local)"), "{events}");
    assert!(events.contains("expectedenumvariant"), "{events}");
}

#[test]
fn enum_writers_emit_the_payload_helpers_they_reference() {
    let input = quote! {
        enum Choice {
            First { value: u32 },
            Second { value: String },
        }
    };
    let mut declared = BTreeSet::new();
    for expand in [expand_derive_to_xml_element, expand_derive_to_xml_events] {
        let output = expand(input.clone());
        let file = syn::parse2::<syn::File>(output.clone()).expect("writer syntax");
        let modules = expanded_items(&file)
            .into_iter()
            .filter_map(|item| match item {
                syn::Item::Mod(module) => Some(module.ident.to_string()),
                _ => None,
            })
            .collect::<Vec<_>>();
        for module in &modules {
            assert!(
                declared.insert(module.clone()),
                "duplicate helper: {module}"
            );
        }
        let tokens = compact(output);
        let referenced_helpers = modules
            .iter()
            .filter(|module| {
                tokens.contains(&format!("use{module}::String"))
                    || tokens.contains(&format!("{module}::Vec::new()"))
            })
            .count();
        assert_eq!(referenced_helpers, 2, "{modules:?}: {tokens}");
    }
}

#[test]
fn untagged_enum_readers_replay_every_variant_without_swallowing_limits() {
    let input = quote! {
        #[xml(untagged)]
        enum Choice {
            First { number: u32 },
            Second { text: String },
        }
    };
    let dom = compact(expand_derive_from_xml_element(input.clone()));
    let events = compact(expand_derive_from_xml_events(input.clone()));
    assert!(!dom.contains("buffer.decode_with_context"), "{dom}");
    assert!(
        dom.contains(">::from_xml_element_with_context(elem,context){"),
        "{dom}"
    );
    assert_eq!(
        events.matches("buffer.decode_with_context::<").count(),
        2,
        "{events}"
    );
    assert!(!events.contains("letmut__selected"), "{events}");
    for output in [&dom, &events] {
        let first = output
            .find(r#"Context::retain_variant_failure(&mutfailures,error.at_variant("First"))"#)
            .expect("first candidate");
        let second = output
            .find(r#"Context::retain_variant_failure(&mutfailures,error.at_variant("Second"))"#)
            .expect("second candidate");
        let trials: Vec<_> = output
            .match_indices("context.variant_trial()?;match")
            .map(|(index, _)| index)
            .collect();
        let guards: Vec<_> = output
            .match_indices("ErrorCategory::ResourceLimit{return")
            .map(|(index, _)| index)
            .collect();
        assert_eq!(trials.len(), 2, "{output}");
        assert_eq!(guards.len(), 2, "{output}");
        assert!(
            trials[0] < guards[0]
                && guards[0] < first
                && first < trials[1]
                && trials[1] < guards[1]
                && guards[1] < second,
            "{output}"
        );
        assert!(!output.contains("failures.push("), "{output}");
    }

    let writer = compact(expand_derive_to_xml_element(input.clone()));
    let source = compact(expand_derive_to_xml_events(input));
    assert_eq!(
        writer.matches("letname=__outer_name;").count(),
        4,
        "{writer}"
    );
    assert_eq!(
        source.matches("let__name=__outer_name;").count(),
        2,
        "{source}"
    );
    assert!(!writer.contains("::ordered::dom::append("), "{writer}");
    assert!(!source.contains("::ordered::source("), "{source}");
}

#[test]
fn conversion_expansions_keep_directional_traits_facade_paths_and_borrows() {
    for (expand, path, expected) in [
        (
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
            "crate::facade::serialization",
            "ascrate::facade::serialization::FromXmlElement>::from_xml_element_with_context(elem,context)",
        ),
        (
            expand_derive_from_xml_events,
            "crate::facade::serialization",
            "ascrate::facade::serialization::FromXmlEvents>::element_state()",
        ),
    ] {
        for (conversion, expected_trait) in [
            (quote!(from = "Wire"), "::core::convert::From<Wire>"),
            (quote!(try_from = "Wire"), "::core::convert::TryFrom<Wire>"),
        ] {
            let output = compact(expand(quote! {
                #[xml(#conversion, into = "&Wire", rename(read = "incoming", write = "outgoing"),
                      crate = "crate::facade")]
                struct Record;
            }));
            assert!(output.contains(expected), "{output}");
            assert!(output.contains(expected_trait), "{output}");
            assert_eq!(
                output.contains(&format!(".map_err({path}::Error::custom)")),
                expected_trait.contains("TryFrom"),
                "{output}"
            );
            assert!(output.contains("\"incoming\""), "{output}");
            assert!(!output.contains("\"outgoing\""), "{output}");
        }
    }

    for (expand, path, target_trait) in [
        (
            expand_derive_to_xml_element as fn(TokenStream) -> TokenStream,
            "crate::facade::serialization",
            "ToXmlElement",
        ),
        (
            expand_derive_to_xml_events,
            "crate::facade::serialization",
            "IntoXmlEvents",
        ),
    ] {
        let output = compact(expand(quote! {
            #[xml(try_from = "Wire", into = "&'static Wire",
                  rename(read = "incoming", write = "outgoing"), crate = "crate::facade")]
            struct Record;
        }));
        assert!(
            output.contains(&format!("&'staticWire:{path}::{target_trait}")),
            "{output}"
        );
        assert!(
            output.contains("::core::convert::Into<&'staticWire>"),
            "{output}"
        );
        assert!(!output.contains("TryFrom"), "{output}");
        assert!(output.contains("\"outgoing\""), "{output}");
        assert!(!output.contains("\"incoming\""), "{output}");
    }
}

#[test]
fn borrowed_conversion_targets_use_a_bound_lifetime_and_distinct_write_helpers() {
    let input = quote! {
        #[xml(into = "&Wire")]
        struct Record;
    };
    let element = expand_derive_to_xml_element(input.clone());
    let events = expand_derive_to_xml_events(input);
    for (tokens, trait_name) in [(&element, "ToXmlElement"), (&events, "IntoXmlEvents")] {
        let output = compact(tokens.clone());
        assert!(
            output.contains("::core::convert::Into<&'__exemel_borrowWire>"),
            "{output}"
        );
        assert!(
            output.contains(&format!(
                "for<'__exemel_borrow>&'__exemel_borrowWire:::exemel::serialization::{trait_name}"
            )),
            "{output}"
        );
    }

    let helper = |tokens| {
        let file = syn::parse2::<syn::File>(tokens).expect("generated conversion implementation");
        expanded_items(&file)
            .into_iter()
            .find_map(|item| match item {
                syn::Item::Mod(module) => Some(module.ident.clone()),
                _ => None,
            })
            .expect("write conversion helper")
    };
    assert_ne!(helper(element), helper(events));
}

#[test]
fn directional_bounds_replace_inferred_bounds_without_losing_existing_predicates() {
    for (read, expand, target) in [
        (
            true,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
            "FromXmlElement",
        ),
        (true, expand_derive_from_xml_events, "FromXmlEvents"),
        (false, expand_derive_to_xml_element, "ToXmlElement"),
        (false, expand_derive_to_xml_events, "ToXmlEvents"),
    ] {
        let tokens = compact(expand(quote! {
            #[xml(bound(read = "T: ReadCustom", serialize = "T: WriteCustom"))]
            struct Record<T> where T: Clone { value: T }
        }));
        assert!(tokens.contains("T:Clone"), "{tokens}");
        assert!(
            tokens.contains(if read {
                "T:ReadCustom"
            } else {
                "T:WriteCustom"
            }),
            "{tokens}"
        );
        assert!(
            !tokens.contains(if read {
                "T:WriteCustom"
            } else {
                "T:ReadCustom"
            }),
            "{tokens}"
        );
        assert!(
            tokens.contains(if read {
                "forRecord<T>whereT:Clone,T:ReadCustom{"
            } else {
                "forRecord<T>whereT:Clone,T:WriteCustom{"
            }),
            "{tokens}"
        );
        let nested = compact(expand(quote! {
            struct Record<T> {
                #[xml(nested, skip_write)] input: Child<T>,
                #[xml(nested, skip_read)] output: Other<T>,
            }
        }));
        let (active, skipped) = if read {
            ("Child", "Other")
        } else {
            ("Other", "Child")
        };
        assert!(
            nested.contains(&format!(
                "forRecord<T>where{active}<T>:::exemel::serialization::{target}"
            )),
            "{nested}"
        );
        assert!(
            !nested.contains(&format!("{skipped}<T>:::exemel::serialization::{target}")),
            "{nested}"
        );
    }
}

#[test]
fn directional_skips_only_remove_the_selected_mapping_direction() {
    for (read, expand) in [
        (
            true,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
        (false, expand_derive_to_xml_element),
        (false, expand_derive_to_xml_events),
    ] {
        let tokens = compact(expand(quote! {
            struct Record {
                #[xml(skip_deserializing, rename = "writeOnly")] write_only: u32,
                #[xml(skip_serializing, rename = "readOnly")] read_only: u32,
            }
        }));
        assert_eq!(tokens.contains("\"readOnly\""), read, "{tokens}");
        assert_eq!(tokens.contains("\"writeOnly\""), !read, "{tokens}");
        if read {
            assert!(
                tokens.contains("write_only:::core::default::Default::default()"),
                "{tokens}"
            );
        }
    }
}

#[test]
fn internal_tag_helpers_avoid_discriminator_field_collisions() {
    for expand in [
        expand_derive_from_xml_element,
        expand_derive_from_xml_events,
    ] {
        let tokens = compact(expand(quote! {
            #[xml(tag = "kind", deny_unknown, crate = "crate")]
            enum Choice {
                Named {
                    __exemel_discriminator: String,
                    #[xml(nested)] __exemel_discriminator_: Child,
                },
                Unit,
            }
        }));
        assert!(tokens.contains("__exemel_discriminator__:"), "{tokens}");
        assert!(tokens.contains("crate::serialization::"), "{tokens}");
        assert!(tokens.contains("Unit"), "{tokens}");
    }
}

#[test]
fn flattened_helpers_preserve_defaults_generics_and_capture_categories() {
    for (read, expand) in [
        (
            true,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
        (false, expand_derive_to_xml_element),
        (false, expand_derive_to_xml_events),
    ] {
        for (defaults, uses_factory) in [
            (quote!(default), false),
            (quote!(default = "defaults"), true),
        ] {
            let tokens = compact(expand(quote! {
                #[xml(#defaults, rename_all = "camelCase", crate = "crate")]
                struct Record<'a,T,const N:usize> {
                    #[xml(skip)] __exemel_marker: PhantomData<&'a T>,
                    regular_value: u32,
                    #[xml(flatten, default = "header_default")] header: Header<T>,
                    #[xml(flatten, default)] extra: Extra,
                    #[xml(flatten, skip)] ignored: Ignored,
                    #[xml(catch_all = "attributes")] attributes: Attributes,
                    #[xml(catch_all = "children")] children: Children,
                    #[xml(catch_all = "text")] text: Text,
                }
            }));
            assert!(tokens.contains("\"regularValue\""), "{tokens}");
            for (ty, kind) in [
                ("Attributes", "Attribute"),
                ("Children", "Element"),
                ("Text", "Text"),
            ] {
                let marker = format!("validate_capture(<{ty}as");
                let capture = tokens.split_once(&marker).expect("capture validation").1;
                let capture = capture.split_once(';').expect("capture statement").0;
                assert!(
                    capture.ends_with(&format!("::FieldKind::{kind})")),
                    "{capture}"
                );
            }
            if read {
                assert!(tokens.contains("__exemel_marker_"), "{tokens}");
                assert!(
                    tokens.contains("PhantomData<fn()->(&'a(),*constT,)>"),
                    "{tokens}"
                );
                assert!(tokens.contains("header_default()"), "{tokens}");
                assert!(tokens.contains("regular.attributes"), "{tokens}");
                assert!(tokens.contains("letvalue:Record<'a,T,N>="), "{tokens}");
                assert!(
                    tokens.contains("attributes:__defaults.attributes"),
                    "{tokens}"
                );
                let (_, defaults) = tokens
                    .split_once("::core::default::Defaultfor")
                    .expect("generated helper default");
                let (bounds, _) = defaults.split_once('{').expect("default implementation");
                assert_eq!(
                    bounds.contains("Record<'a,T,N>:::core::default::Default"),
                    !uses_factory,
                    "{bounds}"
                );
                assert_eq!(tokens.contains("=defaults();"), uses_factory, "{tokens}");
            }
        }
    }
}

#[test]
fn flattened_mappings_implement_the_matching_field_routing_trait() {
    let input = quote! {
        struct Record {
            regular: u32,
            #[xml(flatten)] other: Other,
        }
    };
    for (expand, trait_name) in [
        (
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
            "FromXmlElementFields",
        ),
        (expand_derive_from_xml_events, "FromXmlEventsFields"),
        (expand_derive_to_xml_element, "ToXmlElementFields"),
        (expand_derive_to_xml_events, "ToXmlEventsFields"),
    ] {
        let tokens = compact(expand(input.clone()));
        assert!(
            tokens.contains(&format!("::field_routing::{trait_name}forRecord")),
            "{tokens}"
        );
        assert!(tokens.contains(&format!("<Otheras::exemel::serialization::derive_support::field_routing::{trait_name}>::NAMES")), "{tokens}");
    }
}

#[test]
fn flattened_fields_route_only_the_enabled_direction() {
    for (read, expand) in [
        (
            true,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
        (false, expand_derive_to_xml_element),
        (false, expand_derive_to_xml_events),
    ] {
        let output = expand(quote! {
            #[xml(crate = "crate::facade")]
            pub struct Record {
                #[doc = "Not part of the generated helper."]
                pub regular: u32,
                #[xml(flatten, skip_write)]
                pub input: InputOnly,
                #[xml(flatten, skip_read)]
                pub output: OutputOnly,
            }
        });
        let tokens = compact(output.clone());
        assert_eq!(
            tokens.contains("::FieldName::Flatten(<InputOnlyas"),
            read,
            "{tokens}"
        );
        assert_eq!(
            tokens.contains("::FieldName::Flatten(<OutputOnlyas"),
            !read,
            "{tokens}"
        );
        assert!(!tokens.contains("::exemel::"), "{tokens}");
        if read {
            let file = syn::parse2::<syn::File>(output).expect("valid generated items");
            let helper = expanded_items(&file)
                .into_iter()
                .find_map(|item| match item {
                    syn::Item::Struct(item) => Some(item),
                    _ => None,
                })
                .expect("read helper struct");
            assert!(helper.attrs.is_empty());
            let regular = helper
                .fields
                .iter()
                .find(|field| field.ident.as_ref().is_some_and(|ident| ident == "regular"))
                .expect("ordinary field");
            assert!(regular.attrs.is_empty());
            assert!(matches!(regular.vis, syn::Visibility::Inherited));
            assert!(
                !helper
                    .fields
                    .iter()
                    .any(|field| { field.ident.as_ref().is_some_and(|ident| ident == "input") })
            );
        }
    }
}

#[test]
fn non_xml_attributes_preserve_enum_names_and_flattened_generic_bounds() {
    for (read, expand) in [
        (
            true,
            expand_derive_from_xml_element as fn(TokenStream) -> TokenStream,
        ),
        (true, expand_derive_from_xml_events),
        (false, expand_derive_to_xml_element),
        (false, expand_derive_to_xml_events),
    ] {
        let variant = compact(expand(quote! {
            enum Choice {
                #[doc = "Variant metadata is not an XML mapping."]
                #[xml(rename = "entry")]
                Value(u32),
            }
        }));
        assert!(variant.contains("\"entry\""), "{variant}");
        assert!(variant.contains("Self::Value("), "{variant}");
        let flattened = compact(expand(quote! {
            struct Record<T> {
                #[doc = "Field metadata is not an XML mapping."]
                #[xml(rename = "payload")]
                value: T,
                #[xml(flatten)]
                inner: Inner,
            }
        }));
        assert!(flattened.contains("\"payload\""), "{flattened}");
        if !read {
            assert!(
                flattened.contains("forRecord<T>whereT:::exemel::serialization::ToXmlValue,"),
                "{flattened}"
            );
        }
    }
}

#[test]
fn documented_attribute_aliases_expand_like_their_canonical_spellings() {
    fn container(options: &TokenStream) -> TokenStream {
        quote! {
            #[xml(#options)]
            struct Record<T> where T: Clone { value: T }
        }
    }
    fn field(options: &TokenStream) -> TokenStream {
        quote! {
            struct Record { #[xml(#options)] value: Option<String>, other: u32 }
        }
    }
    fn variant(options: &TokenStream) -> TokenStream {
        quote! {
            enum Choice { #[xml(#options)] First { value: String }, Second(u32) }
        }
    }
    let pairs = [
        (
            container as fn(&TokenStream) -> TokenStream,
            quote!(bound(
                deserialize = "T: ReadCustom",
                write = "T: WriteCustom"
            )),
            quote!(bound(read = "T: ReadCustom", write = "T: WriteCustom")),
        ),
        (
            container,
            quote!(bound(read = "T: ReadCustom", serialize = "T: WriteCustom")),
            quote!(bound(read = "T: ReadCustom", write = "T: WriteCustom")),
        ),
        (
            container,
            quote!(rename(deserialize = "Incoming", write = "Outgoing")),
            quote!(rename(read = "Incoming", write = "Outgoing")),
        ),
        (
            container,
            quote!(rename(read = "Incoming", serialize = "Outgoing")),
            quote!(rename(read = "Incoming", write = "Outgoing")),
        ),
        (
            container,
            quote!(crate_path = "crate::serialization"),
            quote!(crate = "crate::serialization"),
        ),
        (
            field,
            quote!(rename(deserialize = "incoming", write = "outgoing")),
            quote!(rename(read = "incoming", write = "outgoing")),
        ),
        (
            field,
            quote!(rename(read = "incoming", serialize = "outgoing")),
            quote!(rename(read = "incoming", write = "outgoing")),
        ),
        (field, quote!(skip_deserializing), quote!(skip_read)),
        (field, quote!(skip_serializing), quote!(skip_write)),
        (
            field,
            quote!(skip_serializing_if = "Option::is_none"),
            quote!(skip_if = "Option::is_none"),
        ),
        (
            field,
            quote!(deserialize_with = "codec::parse"),
            quote!(read_with = "codec::parse"),
        ),
        (
            field,
            quote!(serialize_with = "codec::format"),
            quote!(write_with = "codec::format"),
        ),
        (
            variant,
            quote!(rename(deserialize = "incoming", write = "outgoing")),
            quote!(rename(read = "incoming", write = "outgoing")),
        ),
        (
            variant,
            quote!(rename(read = "incoming", serialize = "outgoing")),
            quote!(rename(read = "incoming", write = "outgoing")),
        ),
    ];
    for (shape, alias, canonical) in pairs {
        for expand in [
            expand_derive_from_xml_element,
            expand_derive_from_xml_events,
            expand_derive_to_xml_element,
            expand_derive_to_xml_events,
        ] {
            let expected = compact(expand(shape(&canonical)));
            assert!(!expected.contains("compile_error"), "{expected}");
            assert_eq!(
                compact(expand(shape(&alias))),
                expected,
                "`{alias}` must expand like `{canonical}`"
            );
        }
    }
}
