//! Incremental, push-based mapping generation.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{DeriveInput, Error};

use crate::dom_path::resolve_paths;
use crate::field_mapping::ReadParts;
use crate::field_mode::FieldMode;
use crate::field_spec::{
    ParamUse, format_where_clause, helper_mod_ident, mapping_where_predicates, opt_str_tokens,
};
use crate::kind::Kind;
use crate::mapping_model::{Direction, MappingModel};
use crate::value_kind::ValueKind;

pub(super) fn derive_from_xml_events_tokens(input: &DeriveInput) -> TokenStream {
    match expand_parts(input)
        .and_then(|parts| crate::remote::augment_read(input, crate::enums::Mode::ReadEvents, parts))
    {
        Ok(ts) => quote!(const _: () = { #ts };),
        Err(error) => error.to_compile_error(),
    }
}

pub(super) fn expand(input: &DeriveInput) -> Result<TokenStream, Error> {
    expand_parts(input).map(|parts| parts.tokens)
}

#[expect(
    clippy::too_many_lines,
    reason = "one generated incremental mapping state"
)]
pub(super) fn expand_parts(input: &DeriveInput) -> Result<ReadParts, Error> {
    if let Some(parts) = crate::flatten::expand_read_events(input)? {
        return Ok(parts);
    }
    if let Some(parts) = crate::conversions::expand_read(input, crate::enums::Mode::ReadEvents)? {
        return Ok(parts);
    }
    if let Some(parts) = crate::enums::expand_read_events(input)? {
        return Ok(parts);
    }
    let model = MappingModel::analyze(input, "FromXmlEvents", Direction::Read)?;
    if let Some(parts) = crate::delegation::from_events(&model) {
        return Ok(parts);
    }
    let input = model.ty.input;
    let name = &input.ident;
    let container = model.container;
    let specs = model.fields;
    let (serialization, _, root) = resolve_paths(container.crate_path.as_ref());
    let support = quote!(#serialization::derive_support::borrowed_events);
    let module = helper_mod_ident("from_xml_events", name);
    let root_local = opt_str_tokens(container.rename.as_deref());
    let root_ns = opt_str_tokens(container.namespace.as_deref());
    let mut states = Vec::new();
    let mut attrs = Vec::new();
    let mut starts = Vec::new();
    let mut active = Vec::new();
    let mut inits = Vec::new();
    let mut texts = Vec::new();
    let mut attribute_cases = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        let slot = format_ident!("__field_{i}");
        let nested = format_ident!("__nested_{i}");
        let fallback = format_ident!("__fallback_{i}");
        let seen = format_ident!("__seen_{i}");
        let ident = spec.ident;
        let default = spec.default_value().or_else(|| {
            container
                .default
                .as_ref()
                .map(|_| quote!(__defaults.#ident))
        });
        if spec.policy.skip_read {
            inits.push(quote!(#ident: #default,));
            continue;
        }
        let field = spec.rust_name();
        let inner = &spec.inner_ty;
        let local = &spec.local;
        let ns = opt_str_tokens(spec.namespace.as_deref());
        let locals: Vec<_> = spec.names().collect();
        let convert = spec.policy.read_with.as_ref().map_or_else(
            || quote!(<#inner as #serialization::FromXmlValue>::parse_xml_value(text).map_err(|error| #support::parse_error(#local, error))),
            |path| quote!(#path(text).map_err(#serialization::Error::custom)));
        let parse = quote!({
            context.limits().check(#serialization::Limit::ScalarBytes, text.len())?;
            #convert?
        });
        let fallback_enabled = spec.mode == FieldMode::Element
            && spec.value_kind == ValueKind::Scalar
            && spec.kind != Kind::Repeated
            && spec.namespace.is_none();
        let optional_element = spec.mode == FieldMode::Element && spec.kind == Kind::Optional;
        let attribute_lookup = quote! {
            if __attribute_duplicates[#i] {
                return ::core::result::Result::Err(#support::duplicate_field(#local));
            }
            let __attribute = __attribute_values[#i].map(|(text, _)| text);
        };
        if optional_element {
            states.push(quote!(let mut #seen = false;));
        }
        if spec.mode == FieldMode::Attribute || fallback_enabled {
            for (alias_index, alias) in locals.iter().enumerate() {
                attribute_cases.push(quote! {
                    (#ns, #alias) => {
                        if let ::core::option::Option::Some((_, previous)) = __attribute_values[#i] {
                            __attribute_duplicates[#i] |= previous != #alias_index;
                        } else {
                            __attribute_values[#i] = ::core::option::Option::Some((attr.value, #alias_index));
                        }
                    }
                });
            }
        }
        if spec.mode == FieldMode::Text {
            states.push(quote!(let mut #slot = #module::String::new();));
            texts.push(quote! {
                context.limits().check(#serialization::Limit::ScalarBytes, #slot.len().saturating_add(text.len()))
                    .map_err(|error| error.at_field(#field))?;
                #slot.push_str(text);
            });
            let parse = default.map_or_else(
                || quote!(#parse),
                |default| quote!(if text.is_empty() { #default } else { #parse }),
            );
            inits.push(quote! {
                #ident: (|| -> ::core::result::Result<_, #serialization::Error> {
                    let text = #slot.as_str();
                    ::core::result::Result::Ok(#parse)
                })().map_err(|error| error.at_field(#field))?,
            });
            continue;
        }
        if spec.kind == Kind::Repeated {
            states.push(quote!(let mut #slot: #module::Vec<#inner> = #module::Vec::new();));
            let value = default.map_or_else(|| quote!(::core::mem::take(&mut #slot)), |default| quote!(if #slot.is_empty() { #default } else { ::core::mem::take(&mut #slot) }));
            inits.push(quote!(#ident: #value,));
        } else {
            states.push(quote!(let mut #slot: ::core::option::Option<#inner> = ::core::option::Option::None;));
            let fallback_parse = if fallback_enabled {
                states.push(quote!(let mut #fallback: ::core::option::Option<#module::String> = ::core::option::Option::None;));
                attrs.push(quote! {
                    #attribute_lookup
                    if let ::core::option::Option::Some(text) = __attribute {
                        context.limits().check(#serialization::Limit::ScalarBytes, text.len())
                            .map_err(|error| error.at_field(#field))?;
                        #fallback = ::core::option::Option::Some(#module::String::from(text));
                    }
                });
                let absent = if optional_element {
                    quote!(!#seen)
                } else {
                    quote!(#slot.is_none())
                };
                quote! {
                    if !(#absent) && #fallback.is_some() {
                        return ::core::result::Result::Err(#support::duplicate_field(#local));
                    }
                    if #absent {
                        if let ::core::option::Option::Some(text) = #fallback.as_deref() {
                            #slot = ::core::option::Option::Some(#parse);
                        }
                    }
                }
            } else {
                quote!()
            };
            let extract = if spec.kind == Kind::Scalar {
                default.map_or_else(|| quote!(#slot.take().ok_or_else(|| #support::missing_field(#local))),
                    |default| quote!(::core::result::Result::Ok(#slot.take().unwrap_or_else(|| #default))))
            } else if let Some(default) = default {
                let present = if optional_element {
                    quote!(#seen || #slot.is_some())
                } else {
                    quote!(#slot.is_some())
                };
                quote!(::core::result::Result::Ok(if #present { #slot.take() } else { #default }))
            } else {
                quote!(::core::result::Result::Ok(#slot.take()))
            };
            inits.push(quote! {
                #ident: (|| -> ::core::result::Result<_, #serialization::Error> {
                    #fallback_parse
                    #extract
                })().map_err(|error| error.at_field(#field))?,
            });
        }
        if spec.mode == FieldMode::Attribute {
            attrs.push(quote! {
                (|| -> ::core::result::Result<(), #serialization::Error> {
                #attribute_lookup
                if let ::core::option::Option::Some(text) = __attribute {
                    #slot = ::core::option::Option::Some(#parse);
                }
                ::core::result::Result::Ok(())
                })().map_err(|error| error.at_field(#field))?;
            });
            continue;
        }
        let assign = if spec.kind == Kind::Repeated {
            quote! {
                context.collection_entries(#slot.len().saturating_add(1))?;
                #slot.push(value);
            }
        } else if optional_element && spec.value_kind == ValueKind::Nested {
            quote!(#slot = value;)
        } else {
            quote! {
                if #slot.replace(value).is_some() {
                    return ::core::result::Result::Err(#support::duplicate_field(#local));
                }
            }
        };
        let begin;
        let step = if spec.value_kind == ValueKind::Nested {
            states.push(quote!(let mut #nested = ::core::option::Option::None;));
            let mapped = if optional_element {
                quote!(::core::option::Option<#inner>)
            } else {
                quote!(#inner)
            };
            begin = spec.policy.adapter.as_ref().map_or_else(
                || quote!(#nested = ::core::option::Option::Some(<#mapped as #serialization::FromXmlEvents>::element_state());),
                |adapter| quote!(#nested = ::core::option::Option::Some(#adapter::element_state());));
            quote! {
                if let ::core::option::Option::Some(state) = #nested.as_mut() {
                    if let ::core::option::Option::Some(value) = #serialization::ElementState::push_event(state, event, context)? {
                        #assign
                        #nested = ::core::option::Option::None;
                    }
                }
            }
        } else {
            let nil_check = if optional_element {
                quote!(__nil = #support::nil(event)?;)
            } else {
                quote! {
                    #support::reject_nil(event)?;
                    __nil = false;
                }
            };
            begin = quote! {
                #nil_check
                __scalar.clear();
            };
            quote! {
                match event.kind() {
                    #root::model::EventKind::StartElement { .. } if __nil && __depth > 1 => {
                        return ::core::result::Result::Err(#serialization::Error::mapping("nil element cannot contain child elements"));
                    }
                    #root::model::EventKind::Text(text) | #root::model::EventKind::CData(text) => {
                        if __nil && !text.is_empty() {
                            return ::core::result::Result::Err(#serialization::Error::mapping("nil element cannot contain text"));
                        }
                        context.limits().check(#serialization::Limit::ScalarBytes, __scalar.len().saturating_add(text.len()))?;
                        __scalar.push_str(text);
                    }
                    #root::model::EventKind::EntityReference(_) => {
                        return ::core::result::Result::Err(#serialization::Error::mapping("unexpanded entity reference in scalar value"));
                    }
                    #root::model::EventKind::EndElement { .. } if __depth == 2 => {
                        if !__nil {
                            let text = __scalar.as_str();
                            let value = #parse;
                            #assign
                        }
                        __scalar.clear();
                    }
                    _ => {}
                }
            }
        };
        let check_count = (spec.kind == Kind::Repeated).then(|| {
            quote! {
                context.collection_entries(#slot.len().saturating_add(1))
                    .map_err(|error| error.at_index(#slot.len()).at_field(#field))?;
            }
        });
        let check_seen = optional_element.then(|| {
            quote! {
                if #seen {
                    return ::core::result::Result::Err(#support::duplicate_field(#local));
                }
                #seen = true;
            }
        });
        let error_path = if spec.kind == Kind::Repeated {
            quote!(error.at_index(#slot.len()).at_field(#field))
        } else {
            quote!(error.at_field(#field))
        };
        starts.push(quote! {
            (#ns, #(#locals)|*) => {
                #check_count
                __active = #i;
                (|| -> ::core::result::Result<(), #serialization::Error> {
                    #check_seen
                    #begin
                    ::core::result::Result::Ok(())
                })().map_err(|error| #error_path)?;
            },
        });
        active.push(quote! {
            #i => {
                (|| -> ::core::result::Result<(), #serialization::Error> {
                    #step
                    ::core::result::Result::Ok(())
                })().map_err(|error| #error_path)?;
            },
        });
    }
    let unknown_capture = container.deny_unknown.then(|| quote! {
        if __unknown_attribute.is_none()
            && !#support::matches_name(attr.name, ::core::option::Option::Some("http://www.w3.org/2001/XMLSchema-instance"), "nil")
        {
            __unknown_attribute = ::core::option::Option::Some(attr.name.local);
        }
    });
    let unknown_attr = container.deny_unknown.then(|| {
        quote! {
            if __exemel_deny {
                if let ::core::option::Option::Some(local) = __unknown_attribute {
                    return ::core::result::Result::Err(#serialization::Error::UnknownField(
                        #module::String::from(local),
                    ));
                }
            }
        }
    });
    let attribute_count = specs.len();
    let attribute_arrays = (!attribute_cases.is_empty()).then(|| quote! {
        let mut __attribute_values = [::core::option::Option::<(&str, usize)>::None; #attribute_count];
        let mut __attribute_duplicates = [false; #attribute_count];
    });
    let unknown_declaration = container.deny_unknown.then(|| {
        quote! {
            let mut __unknown_attribute = ::core::option::Option::<&str>::None;
        }
    });
    let attribute_preparation =
        (!attribute_cases.is_empty() || container.deny_unknown).then(|| {
            quote! {
                #attribute_arrays
                #unknown_declaration
                for attr in attributes {
                    match (attr.name.namespace, attr.name.local) {
                        #(#attribute_cases,)*
                        _ => { #unknown_capture }
                    }
                }
            }
        });
    let unknown_child = if container.deny_unknown {
        quote! {
            if __exemel_deny {
                return ::core::result::Result::Err(#serialization::Error::UnknownField(
                    #module::String::from(expanded.local),
                ));
            } else {
                __active = ::core::primitive::usize::MAX;
            }
        }
    } else {
        quote!(__active = ::core::primitive::usize::MAX;)
    };
    let mut bounds: Vec<_> = model
        .param_uses
        .into_iter()
        .map(|(param, kind)| {
            let ident = format_ident!("{param}");
            match kind {
                ParamUse::Scalar => quote!(#ident: #serialization::FromXmlValue),
                ParamUse::Nested => quote!(#ident: #serialization::FromXmlEvents),
            }
        })
        .collect();
    bounds.extend(crate::field_spec::composite_bounds(
        input,
        &specs,
        &quote!(#serialization::FromXmlValue),
        &quote!(#serialization::FromXmlEvents),
        true,
    ));
    let where_predicates = mapping_where_predicates(input, &bounds, true);
    let where_clause = format_where_clause(&where_predicates);
    let defaults = container.default.as_ref().map(|path| {
        let value = path.as_ref().map_or_else(
            || quote!(::core::default::Default::default()),
            |path| quote!(#path()),
        );
        quote!(let __defaults: Self = #value;)
    });
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let state_body = quote! {
        #(#states)*
        let mut __depth = 0usize;
        let mut __active = ::core::primitive::usize::MAX;
        let mut __scalar = #module::String::new();
        let mut __nil = false;
        #serialization::PublicState::new(move |event: &#root::model::XmlEvent<'_, '_>, context: &mut #serialization::Context| -> ::core::result::Result<::core::option::Option<Self>, #serialization::Error> {
            if __depth == 0 {
                let #root::model::EventKind::StartElement { attributes, .. } = event.kind() else {
                    return ::core::result::Result::Err(#serialization::Error::mapping("expected an XML element"));
                };
                #support::reject_nil(event)?;
                #attribute_preparation
                #unknown_attr
                #(#attrs)*
                __depth = 1;
                return ::core::result::Result::Ok(::core::option::Option::None);
            }
            if __depth == 1 {
                match event.kind() {
                    #root::model::EventKind::EndElement { .. } => {
                        #defaults
                        return ::core::result::Result::Ok(::core::option::Option::Some(Self { #(#inits)* }));
                    }
                    #root::model::EventKind::Text(text) | #root::model::EventKind::CData(text) => { #(#texts)* }
                    #root::model::EventKind::EntityReference(_) => {
                        return ::core::result::Result::Err(#serialization::Error::mapping("unexpanded entity reference"));
                    }
                    #root::model::EventKind::StartElement { name: expanded, .. } => {
                        match (expanded.namespace, expanded.local) {
                            #(#starts)*
                            _ => { #unknown_child }
                        }
                    }
                    _ => {}
                }
            }
            if __depth > 1 || matches!(event.kind(), #root::model::EventKind::StartElement { .. }) {
                match __active { #(#active)* _ => {} }
            }
            match event.kind() {
                #root::model::EventKind::StartElement { .. } => __depth += 1,
                #root::model::EventKind::EndElement { .. } => __depth -= 1,
                _ => {}
            }
            ::core::result::Result::Ok(::core::option::Option::None)
        })
    };
    let (element_state_body, fields_state_body, shared_helper) = if container.deny_unknown {
        (
            quote!({ Self::__exemel_from_xml_events_state(true) }),
            quote!({ Self::__exemel_from_xml_events_state(false) }),
            quote! {
                impl #impl_generics #name #ty_generics #where_clause {
                    fn __exemel_from_xml_events_state(
                        __exemel_deny: ::core::primitive::bool,
                    ) -> impl #serialization::ElementState<Self> {
                        #state_body
                    }
                }
            },
        )
    } else {
        (
            quote!({ #state_body }),
            quote!({ <Self as #serialization::FromXmlEvents>::element_state() }),
            quote!(),
        )
    };
    let field_impl =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "MappingModel::analyze already validated the container and named-field attributes for Direction::Read on the same input, so impl_fields cannot fail here.")]
        crate::field_mapping::impl_fields(
            input,
            crate::enums::Mode::ReadEvents,
            &serialization,
            &where_clause,
            &quote! {
                fn fields_state() -> impl #serialization::ElementState<Self> #fields_state_body
            },
        )?;
    let tokens = quote! {
        mod #module {
            extern crate alloc;
            #[allow(
                unused_imports,
                reason = "generated event reader imports String and Vec regardless of which field kinds are present"
            )]
            pub(super) use alloc::{string::String, vec::Vec};
        }
        impl #impl_generics #serialization::FromXmlEvents for #name #ty_generics #where_clause {
            const ROOT_LOCAL: ::core::option::Option<&'static str> = #root_local;
            const ROOT_NAMESPACE: ::core::option::Option<&'static str> = #root_ns;
            fn element_state() -> impl #serialization::ElementState<Self> #element_state_body
        }
        #shared_helper
        #field_impl
    };
    Ok(ReadParts {
        where_predicates,
        tokens,
    })
}
