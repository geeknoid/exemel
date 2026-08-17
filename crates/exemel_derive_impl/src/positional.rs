//! Ordered tuple-struct mappings, independent of ordinary tuple arity.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Field, Index, punctuated::Punctuated, token::Comma};

use crate::delegation::{
    borrow_lifetime, element_paths, event_paths, root_constants, source_parameter,
};
use crate::field_mapping::{ReadParts, WriteElementParts, WriteEventsParts};
use crate::field_spec::{format_where_clause, helper_mod_ident, mapping_where_predicates};
use crate::mapping_model::MappingModel;
use crate::mapping_shape::MappingShape;

fn fields<'a>(model: &MappingModel<'a>) -> Option<&'a Punctuated<Field, Comma>> {
    if let MappingShape::Tuple(fields) = model.shape {
        Some(fields)
    } else {
        None
    }
}

fn bound_predicates(
    model: &MappingModel<'_>,
    fields: &Punctuated<Field, Comma>,
    target: &TokenStream,
) -> Vec<TokenStream> {
    let bounds = if model.ty.input.generics.type_params().next().is_some() {
        fields
            .iter()
            .map(|field| {
                let ty = &field.ty;
                quote!(#ty: #target)
            })
            .collect()
    } else {
        Vec::new()
    };
    mapping_where_predicates(
        model.ty.input,
        &bounds,
        target.to_string().contains("FromXml"),
    )
}

pub(super) fn from_element(model: &MappingModel<'_>) -> Option<ReadParts> {
    let fields = fields(model)?;
    let input = model.ty.input;
    let name = &input.ident;
    let (serialization, dom, _) = element_paths(model);
    let support = quote!(#serialization::derive_support::ordered);
    let target = quote!(#serialization::FromXmlElement);
    let where_predicates = bound_predicates(model, fields, &target);
    let bounds = format_where_clause(&where_predicates);
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let constants = root_constants(model, false);
    let source = source_parameter(input);
    let length = fields.len();
    let values = fields.iter().enumerate().map(|(index, field)| {
        let ty = &field.ty;
        quote!({
            #support::check_item(#index, context)?;
            <#ty as #target>::from_xml_element_with_context(
            children.next().ok_or_else(|| #support::length_error(#index))?, context,
        ).map_err(|error| error.at_index(#index))?
        })
    });
    Some(ReadParts {
        where_predicates,
        tokens: quote! {
            impl #impl_generics #target for #name #ty_generics #bounds {
                #constants
                fn from_xml_element_with_context<#source: #dom::Navigator + ?Sized>(
                    elem: #dom::ElementRef<'_, #source>,
                    context: &mut #serialization::Context,
                ) -> ::core::result::Result<Self, #serialization::Error> {
                    #support::dom::read(elem, #length, context, |elem, context| {
                        #[allow(unused_mut, unused_variables, reason = "zero-field tuple structs")]
                        let mut children = elem.as_node().children().filter_map(|node| node.as_element());
                        ::core::result::Result::Ok(Self(#(#values),*))
                    })
                }
            }
        },
    })
}

pub(super) fn to_element(model: &MappingModel<'_>) -> Option<WriteElementParts> {
    let fields = fields(model)?;
    let input = model.ty.input;
    let name = &input.ident;
    let (serialization, dom, root) = element_paths(model);
    let support = quote!(#serialization::derive_support::ordered);
    let target = quote!(#serialization::ToXmlElement);
    let where_predicates = bound_predicates(model, fields, &target);
    let bounds = format_where_clause(&where_predicates);
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let constants = root_constants(model, true);
    let lifetime = borrow_lifetime(input);
    let module = helper_mod_ident("ordered_to_element", name);
    let append = fields.iter().enumerate().map(|(index, field)| {
        let member = Index::from(index);
        let ty = &field.ty;
        quote! {
            #support::check_item(#index, context)?;
            <#ty as #target>::append_xml_element_with_context(
                &self.#member, &mut elem.as_node_mut(), #support::ITEM, context,
            ).map_err(|error| error.at_index(#index))?;
        }
    });
    let write = fields.iter().enumerate().map(|(index, field)| {
        let member = Index::from(index);
        let ty = &field.ty;
        quote! {
            #support::check_item(#index, context)?;
            <#ty as #target>::write_xml_element_with_context(
                &self.#member, #support::ITEM, out, context,
            ).map_err(|error| error.at_index(#index))?;
        }
    });
    let helpers = quote! {
        mod #module {
            extern crate alloc;
            pub(super) use alloc::string::String;
        }
    };
    let append_body = quote!({
        #support::dom::append(parent, name, context, |elem, context| {
            #(#append)*
            ::core::result::Result::Ok(())
        })
    });
    let write_body = quote!({
        #support::dom::write(name, out, context, |out, context| {
            #(#write)*
            ::core::result::Result::Ok(())
        })
    });
    let tokens = quote! {
        #helpers
        impl #impl_generics #target for #name #ty_generics #bounds {
            #constants
            fn append_xml_element_with_context<#lifetime>(
                &self, parent: &#lifetime mut #dom::NodeMut<'_>, name: #root::model::XmlName<'_>,
                context: &mut #serialization::Context,
            ) -> ::core::result::Result<#dom::ElementMut<#lifetime>, #serialization::Error> #append_body
            fn write_xml_element_with_context(
                &self, name: #root::model::XmlName<'_>, out: &mut #module::String,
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
    let fields = fields(model)?;
    let input = model.ty.input;
    let name = &input.ident;
    let (serialization, root) = event_paths(model);
    let support = quote!(#serialization::derive_support::ordered);
    let target = quote!(#serialization::FromXmlEvents);
    let where_predicates = bound_predicates(model, fields, &target);
    let bounds = format_where_clause(&where_predicates);
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let constants = root_constants(model, false);
    let length = fields.len();
    let values: Vec<_> = (0..length)
        .map(|index| format_ident!("__value_{index}"))
        .collect();
    let states: Vec<_> = (0..length)
        .map(|index| format_ident!("__state_{index}"))
        .collect();
    let arms = fields.iter().enumerate().map(|(index, field)| {
        let ty = &field.ty;
        let value = &values[index];
        let state = &states[index];
        quote! {
            #index => {
                let active = #state.get_or_insert_with(<#ty as #target>::element_state);
                if let ::core::option::Option::Some(value) =
                    #serialization::ElementState::push_event(active, event, context)
                        .map_err(|error| error.at_index(#index))?
                {
                    #value = ::core::option::Option::Some(value);
                    #state = ::core::option::Option::None;
                    __index += 1;
                }
                ::core::result::Result::Ok(::core::option::Option::None)
            }
        }
    });
    let constructed = values
        .iter()
        .enumerate()
        .map(|(index, value)| quote!(#value.take().ok_or_else(|| #support::length_error(#index))?));
    Some(ReadParts {
        where_predicates,
        tokens: quote! {
            impl #impl_generics #target for #name #ty_generics #bounds {
                #constants
                fn element_state() -> impl #serialization::ElementState<Self> {
                    #(let mut #values = ::core::option::Option::None;)*
                    #(let mut #states = ::core::option::Option::None;)*
                    let mut __index = 0usize;
                    #support::state(#length,
                        #serialization::PublicState::new(move |event: &#root::model::XmlEvent<'_, '_>, context: &mut #serialization::Context| {
                            match __index {
                                #(#arms)*
                                _ => ::core::result::Result::Ok(::core::option::Option::Some(Self(#(#constructed),*))),
                            }
                        })
                    )
                }
            }
        },
    })
}

pub(super) fn to_events(model: &MappingModel<'_>) -> Option<WriteEventsParts> {
    let fields = fields(model)?;
    let input = model.ty.input;
    let name = &input.ident;
    let (serialization, root) = event_paths(model);
    let support = quote!(#serialization::derive_support::ordered);
    let target = quote!(#serialization::ToXmlEvents);
    let where_predicates = bound_predicates(model, fields, &target);
    let bounds = format_where_clause(&where_predicates);
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let constants = root_constants(model, true);
    let lifetime = borrow_lifetime(input);
    let module = helper_mod_ident("ordered_to_events", name);
    let states: Vec<_> = (0..fields.len())
        .map(|index| format_ident!("__source_{index}"))
        .collect();
    let arms = fields.iter().enumerate().map(|(index, field)| {
        let member = Index::from(index);
        let state = &states[index];
        let ty = &field.ty;
        quote! {
            #index => {
                if #state.is_none() {
                    #support::check_item(#index, __events.context())?;
                    #state = ::core::option::Option::Some(
                        <#ty as #target>::element_source(&self.#member, #support::ITEM)
                    );
                }
                if let ::core::option::Option::Some(active) = &mut #state
                    && let ::core::option::Option::Some(event) =
                        #serialization::EventSource::next_event(active, __events)
                            .map_err(|error| error.at_index(#index))?
                {
                    return ::core::result::Result::Ok(::core::option::Option::Some(event));
                }
                #state = ::core::option::Option::None;
                __index += 1;
            }
        }
    });
    let helpers = quote! {
        mod #module {
            extern crate alloc;
            pub(super) use alloc::string::String;
        }
    };
    let source_name_param = format_ident!("name");
    let source_body = quote!({
        #(let mut #states = ::core::option::Option::None;)*
        let mut __index = 0usize;
        #support::source(#source_name_param,
            #serialization::PublicSource::new(move |__events: &mut #serialization::EventContext<'_>| {
                loop {
                    match __index {
                        #(#arms)*
                        _ => return ::core::result::Result::Ok(::core::option::Option::None),
                    }
                }
            })
        )
    });
    let tokens = quote! {
        #helpers
        impl #impl_generics #target for #name #ty_generics #bounds {
            #constants
            fn element_source<#lifetime>(
                &#lifetime self, #source_name_param: #root::model::XmlName<#lifetime>,
            ) -> impl #serialization::EventSource + #lifetime #source_body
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
