//! Unit and transparent implementations delegate one element to the inner mapping.

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::{DeriveInput, GenericParam, Ident, Lifetime, Member, Path};

use crate::dom_path::resolve_paths;
use crate::field_mapping::{ReadParts, WriteElementParts, WriteEventsParts};
use crate::field_spec::{
    format_where_clause, helper_mod_ident, mapping_where_predicates, opt_str_tokens,
};
use crate::mapping_model::MappingModel;
use crate::mapping_shape::MappingShape;

struct Delegation {
    inner: TokenStream,
    value: TokenStream,
    pattern: TokenStream,
    construct: TokenStream,
    error_map: TokenStream,
}

impl Delegation {
    fn new(model: &MappingModel<'_>) -> Option<Self> {
        match &model.shape {
            MappingShape::Named | MappingShape::Tuple(_) => None,
            MappingShape::Unit => Some(Self {
                inner: quote!(()),
                value: quote!(&()),
                pattern: quote!(()),
                construct: quote!(Self),
                error_map: quote!(),
            }),
            MappingShape::Transparent { field, member } => {
                let inner = &field.ty;
                let (construct, error_map) = match member {
                    Member::Named(ident) => {
                        let name = ident.to_string();
                        let name = name.trim_start_matches("r#");
                        (
                            quote!(Self { #ident: value }),
                            quote!(.map_err(|error| error.at_field(#name))),
                        )
                    }
                    Member::Unnamed(_) => (
                        quote!(Self(value)),
                        quote!(.map_err(|error| error.at_index(0))),
                    ),
                };
                Some(Self {
                    inner: quote!(#inner),
                    value: quote!(&self.#member),
                    pattern: quote!(value),
                    construct,
                    error_map,
                })
            }
        }
    }

    fn where_predicates(&self, input: &DeriveInput, target: &TokenStream) -> Vec<TokenStream> {
        // Concrete recursive payloads must not add a circular trait predicate.
        let bounds = if input.generics.type_params().next().is_some() {
            let inner = &self.inner;
            vec![quote!(#inner: #target)]
        } else {
            Vec::new()
        };
        let read = target.to_string().contains("FromXml");
        mapping_where_predicates(input, &bounds, read)
    }
}

pub(super) fn root_constants(model: &MappingModel<'_>, output: bool) -> TokenStream {
    let local = opt_str_tokens(model.container.rename.as_deref());
    let namespace = opt_str_tokens(model.container.namespace.as_deref());
    let prefix = opt_str_tokens(model.container.prefix.as_deref());
    let prefix = output.then(|| {
        quote! {
            const ROOT_PREFIX: ::core::option::Option<&'static str> = #prefix;
        }
    });
    quote! {
        const ROOT_LOCAL: ::core::option::Option<&'static str> = #local;
        const ROOT_NAMESPACE: ::core::option::Option<&'static str> = #namespace;
        #prefix
    }
}

pub(super) fn element_paths(model: &MappingModel<'_>) -> (Path, Path, Path) {
    resolve_paths(model.container.crate_path.as_ref())
}

pub(super) fn event_paths(model: &MappingModel<'_>) -> (Path, Path) {
    let (serialization, _, root) = element_paths(model);
    (serialization, root)
}

pub(super) fn source_parameter(input: &DeriveInput) -> Ident {
    let mut name = String::from("__ExemelSource");
    // #[gamma::skip(cond.negate, literal.bool_flip, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
    // #[gamma::skip(iter.any_to_all, tag = "outofmem", reason = "For a type with no generic parameters, all is always true and the loop grows the name without bound.")]
    while input.generics.params.iter().any(|param| match param {
        GenericParam::Type(param) => param.ident == name,
        GenericParam::Const(param) => param.ident == name,
        GenericParam::Lifetime(_) => false,
    }) {
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "A name collision must produce a new candidate before the next comparison.")]
        name.push('_');
    }
    format_ident!("{name}")
}

pub(super) fn borrow_lifetime(input: &DeriveInput) -> Lifetime {
    let mut name = String::from("__exemel_borrow");
    // #[gamma::skip(relational.eq_to_ne, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
    while input
        .generics
        .lifetimes()
        .any(|param| param.lifetime.ident == name)
    {
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "A name collision must produce a new candidate before the next comparison.")]
        name.push('_');
    }
    Lifetime::new(&format!("'{name}"), Span::call_site())
}

pub(super) fn from_element(model: &MappingModel<'_>) -> Option<ReadParts> {
    if let Some(parts) = crate::positional::from_element(model) {
        return Some(parts);
    }
    let delegation = Delegation::new(model)?;
    let input = model.ty.input;
    let name = &input.ident;
    let (serialization, dom, _) = element_paths(model);
    let target = quote!(#serialization::FromXmlElement);
    let where_predicates = delegation.where_predicates(input, &target);
    let where_clause = format_where_clause(&where_predicates);
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let constants = root_constants(model, false);
    let source = source_parameter(input);
    let Delegation {
        inner,
        pattern,
        construct,
        error_map,
        ..
    } = delegation;
    Some(ReadParts {
        where_predicates,
        tokens: quote! {
            impl #impl_generics #target for #name #ty_generics #where_clause {
                #constants
                const IS_OPTION: ::core::primitive::bool = <#inner as #target>::IS_OPTION;
                fn from_xml_element_with_context<#source: #dom::Navigator + ?Sized>(
                    elem: #dom::ElementRef<'_, #source>,
                    context: &mut #serialization::Context,
                ) -> ::core::result::Result<Self, #serialization::Error> {
                    <#inner as #target>::from_xml_element_with_context(elem, context)
                        .map(|#pattern| #construct)
                        #error_map
                }
            }
        },
    })
}

pub(super) fn to_element(model: &MappingModel<'_>) -> Option<WriteElementParts> {
    if let Some(parts) = crate::positional::to_element(model) {
        return Some(parts);
    }
    let delegation = Delegation::new(model)?;
    let input = model.ty.input;
    let name = &input.ident;
    let (serialization, dom, root) = element_paths(model);
    let target = quote!(#serialization::ToXmlElement);
    let where_predicates = delegation.where_predicates(input, &target);
    let where_clause = format_where_clause(&where_predicates);
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let constants = root_constants(model, true);
    let lifetime = borrow_lifetime(input);
    let module = helper_mod_ident("delegate_to_element", name);
    let Delegation {
        inner,
        value,
        error_map,
        ..
    } = delegation;
    let helpers = quote! {
        mod #module {
            extern crate alloc;
            pub(super) use alloc::string::String;
        }
    };
    let append_body = quote!({
        <#inner as #target>::append_xml_element_with_context(#value, parent, name, context)
            #error_map
    });
    let write_body = quote!({
        <#inner as #target>::write_xml_element_with_context(#value, name, out, context)
            #error_map
    });
    let tokens = quote! {
        #helpers
        impl #impl_generics #target for #name #ty_generics #where_clause {
            #constants
            const IS_OPTION: ::core::primitive::bool = <#inner as #target>::IS_OPTION;
            fn append_xml_element_with_context<#lifetime>(
                &self,
                parent: &#lifetime mut #dom::NodeMut<'_>,
                name: #root::model::XmlName<'_>,
                context: &mut #serialization::Context,
            ) -> ::core::result::Result<#dom::ElementMut<#lifetime>, #serialization::Error> #append_body
            fn write_xml_element_with_context(
                &self,
                name: #root::model::XmlName<'_>,
                out: &mut #module::String,
                context: &mut #serialization::Context,
            ) -> ::core::result::Result<(), #serialization::Error> #write_body
        }
    };
    Some(WriteElementParts {
        helpers,
        where_predicates,
        write_body,
        append_body,
        field_bodies: None,
        tokens,
    })
}

pub(super) fn from_events(model: &MappingModel<'_>) -> Option<ReadParts> {
    if let Some(parts) = crate::positional::from_events(model) {
        return Some(parts);
    }
    let delegation = Delegation::new(model)?;
    let input = model.ty.input;
    let name = &input.ident;
    let (serialization, root) = event_paths(model);
    let target = quote!(#serialization::FromXmlEvents);
    let where_predicates = delegation.where_predicates(input, &target);
    let where_clause = format_where_clause(&where_predicates);
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let constants = root_constants(model, false);
    let Delegation {
        inner,
        pattern,
        construct,
        error_map,
        ..
    } = delegation;
    Some(ReadParts {
        where_predicates,
        tokens: quote! {
            impl #impl_generics #target for #name #ty_generics #where_clause {
                #constants
                const IS_OPTION: ::core::primitive::bool = <#inner as #target>::IS_OPTION;
                fn element_state() -> impl #serialization::ElementState<Self> {
                    let mut state = <#inner as #target>::element_state();
                    #serialization::PublicState::new(move |event: &#root::model::XmlEvent<'_, '_>, context: &mut #serialization::Context| {
                        #serialization::ElementState::push_event(&mut state, event, context)
                            .map(|value| value.map(|#pattern| #construct))
                            #error_map
                    })
                }
            }
        },
    })
}

pub(super) fn to_events(model: &MappingModel<'_>) -> Option<WriteEventsParts> {
    if let Some(parts) = crate::positional::to_events(model) {
        return Some(parts);
    }
    let delegation = Delegation::new(model)?;
    let input = model.ty.input;
    let name = &input.ident;
    let (serialization, root) = event_paths(model);
    let target = quote!(#serialization::ToXmlEvents);
    let where_predicates = delegation.where_predicates(input, &target);
    let where_clause = format_where_clause(&where_predicates);
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let constants = root_constants(model, true);
    let lifetime = borrow_lifetime(input);
    let module = helper_mod_ident("delegate_to_events", name);
    let Delegation {
        inner,
        value,
        error_map,
        ..
    } = delegation;
    let helpers = quote! {
        mod #module {
            extern crate alloc;
            pub(super) use alloc::string::String;
        }
    };
    let source_name_param = format_ident!("name");
    let source_body = quote!({
        let mut source = ::core::option::Option::None;
        #serialization::PublicSource::new(move |__events: &mut #serialization::EventContext<'_>| {
            (|| {
                if source.is_none() {
                    let context = __events.context();
                    context.limits().check(#serialization::Limit::Depth, context.depth().saturating_add(1))?;
                    source = ::core::option::Option::Some(<#inner as #target>::element_source(#value, #source_name_param));
                }
                if let ::core::option::Option::Some(source) = source.as_mut() {
                    #serialization::EventSource::next_event(source, __events)
                } else {
                    ::core::result::Result::Ok(::core::option::Option::None)
                }
            })() #error_map
        })
    });
    let tokens = quote! {
        #helpers
        impl #impl_generics #target for #name #ty_generics #where_clause {
            #constants
            const IS_OPTION: ::core::primitive::bool = <#inner as #target>::IS_OPTION;
            fn element_source<#lifetime>(&#lifetime self, #source_name_param: #root::model::XmlName<#lifetime>)
                -> impl #serialization::EventSource + #lifetime #source_body
        }
    };
    Some(WriteEventsParts {
        helpers,
        where_predicates,
        source_name_param,
        source_body,
        tokens,
    })
}
