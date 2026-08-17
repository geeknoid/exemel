//! Lazy borrowed event generator expansion.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{DeriveInput, Error};

use crate::dom_path::resolve_paths;
use crate::field_mapping::WriteEventsParts;
use crate::field_mode::FieldMode;
use crate::field_spec::{
    ParamUse, format_where_clause, helper_mod_ident, mapping_where_predicates, opt_str_tokens,
};
use crate::kind::Kind;
use crate::mapping_model::{Direction, MappingModel};
use crate::value_kind::ValueKind;
use proc_macro2::Span;
use syn::Lifetime;

pub(super) fn derive_to_xml_events_tokens(input: &DeriveInput) -> TokenStream {
    match expand_parts(input).and_then(|parts| crate::remote::augment_write_events(input, parts)) {
        Ok(ts) => quote!(const _: () = { #ts };),
        Err(error) => error.to_compile_error(),
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one generated lazy event state machine"
)]
pub(super) fn expand_parts(input: &DeriveInput) -> Result<WriteEventsParts, Error> {
    if let Some(parts) = crate::flatten::expand_write_events(input)? {
        return Ok(parts);
    }
    if let Some(parts) = crate::conversions::expand_write_events(input)? {
        return Ok(parts);
    }
    if let Some(parts) = crate::enums::expand_write_events(input)? {
        return Ok(parts);
    }
    let model = MappingModel::analyze(input, "ToXmlEvents", Direction::Write)?;
    if let Some(parts) = crate::delegation::to_events(&model) {
        return Ok(parts);
    }
    let input = model.ty.input;
    let name = &input.ident;
    let container = model.container;
    let specs = model.fields;
    let (serialization, _, root) = resolve_paths(container.crate_path.as_ref());
    let support = quote!(#serialization::derive_support::borrowed_events);
    let module = helper_mod_ident("to_xml_events", name);
    let mut attrs = Vec::new();
    let mut states = Vec::new();
    let mut arms = Vec::new();
    let mut direct_states = Vec::new();
    let mut direct_content = Vec::new();
    let mut stage = 1usize;
    for (i, spec) in specs.iter().enumerate() {
        if spec.policy.skip_write {
            continue;
        }
        let ident = spec.ident;
        let field = spec.rust_name();
        let local = &spec.local;
        let ns = opt_str_tokens(spec.namespace.as_deref());
        let prefix = opt_str_tokens(spec.write_prefix.as_deref());
        let xml_name =
            quote!(#root::model::XmlName { local: #local, namespace: #ns, prefix: #prefix });
        let display = spec.policy.write_with.as_ref().map_or_else(
            || quote!(#serialization::ToXmlValue::xml_value(value)),
            |path| quote!(#path(value).map_err(#serialization::Error::custom)?),
        );
        let format = quote!((|| -> ::core::result::Result<_, #serialization::Error> {
            #support::format(&#display, context)
        })().map_err(|error| error.at_field(#field))?);
        if spec.mode == FieldMode::Attribute {
            let add = quote!(__attrs.push((#xml_name, #format)););
            let add = if spec.kind == Kind::Optional {
                quote!(if let ::core::option::Option::Some(value) = &self.#ident { #add })
            } else {
                quote!(let value = &self.#ident; #add)
            };
            attrs.push(spec.policy.skip_if.as_ref().map_or_else(
                || add.clone(),
                |path| quote!(if !#path(&self.#ident) { #add }),
            ));
            continue;
        }
        let nested = format_ident!("__nested_{i}");
        let next_stage = stage + 1;
        let select = match spec.kind {
            Kind::Scalar => {
                quote!(::core::option::Option::Some(&self.#ident).filter(|_| __index == 0))
            }
            Kind::Optional if spec.value_kind == ValueKind::Nested => {
                quote!(::core::option::Option::Some(&self.#ident).filter(|value| __index == 0 && value.is_some()))
            }
            Kind::Optional => quote!(self.#ident.as_ref().filter(|_| __index == 0)),
            Kind::Repeated => quote!(self.#ident.get(__index)),
        };
        let select = if let Some(path) = &spec.policy.skip_if {
            let omitted = format_ident!("__omitted_{i}");
            states.push(quote!(let #omitted = #path(&self.#ident);));
            direct_states.push(quote!(let #omitted = #path(&self.#ident);));
            quote!((#select).filter(|_| !#omitted))
        } else {
            select
        };
        let direct_write = if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Active text and attribute fields are classified Scalar; Nested is assigned only to element fields, and skipped fields were excluded above.")]
        spec.value_kind == ValueKind::Nested
            && spec.mode == FieldMode::Element
        {
            spec.policy.adapter.as_ref().map_or_else(
                || quote!(#serialization::ToXmlEvents::write_direct(value, #xml_name, __writer)?;),
                |adapter| quote!(__writer.write_source(#adapter::element_source(value, #xml_name))?;),
            )
        } else if spec.mode == FieldMode::Text {
            quote!(__writer.text(&#display)?;)
        } else {
            quote! {
                __writer.start(#xml_name, #module::Vec::new())?;
                __writer.text(&#display)?;
                __writer.end(#xml_name)?;
            }
        };
        let direct_depth = (spec.mode != FieldMode::Text).then(|| quote! {
            let context = __writer.context();
            context.limits().check(#serialization::Limit::Depth, context.depth().saturating_add(1))?;
        });
        let direct_entry = quote! {
            #direct_depth
            #direct_write
        };
        let direct_field = match spec.kind {
            Kind::Scalar => quote! {
                let value = &self.#ident;
                #direct_entry
            },
            Kind::Optional if spec.value_kind == ValueKind::Nested => quote! {
                if self.#ident.is_some() {
                    let value = &self.#ident;
                    #direct_entry
                }
            },
            Kind::Optional => quote! {
                if let ::core::option::Option::Some(value) = self.#ident.as_ref() {
                    #direct_entry
                }
            },
            Kind::Repeated => quote! {
                for (__entry_index, value) in self.#ident.iter().enumerate() {
                    (|| -> ::core::result::Result<(), #serialization::Error> {
                        __writer.context().collection_entries(__entry_index.saturating_add(1))?;
                        #direct_entry
                        ::core::result::Result::Ok(())
                    })().map_err(|error| __writer.index_error(error, __entry_index))?;
                }
            },
        };
        let direct_field = if spec.policy.skip_if.is_some() {
            let omitted = format_ident!("__omitted_{i}");
            quote!(if !#omitted { #direct_field })
        } else {
            direct_field
        };
        direct_content.push(quote! {
            (|| -> ::core::result::Result<(), #serialization::Error> {
                #direct_field
                ::core::result::Result::Ok(())
            })().map_err(|error| __writer.field_error(error, #field))?;
        });
        let emit = if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Active text and attribute fields are classified Scalar; Nested is assigned only to element fields, and skipped fields were excluded above.")]
        spec.value_kind == ValueKind::Nested && spec.mode == FieldMode::Element {
            states.push(quote!(let mut #nested = ::core::option::Option::None;));
            let create = spec.policy.adapter.as_ref().map_or_else(
                || quote!(#serialization::ToXmlEvents::element_source(value, #xml_name)),
                |adapter| quote!(#adapter::element_source(value, #xml_name)),
            );
            quote! {
                if #nested.is_none() {
                    context.limits().check(#serialization::Limit::Depth, context.depth().saturating_add(1))?;
                    #nested = ::core::option::Option::Some(#create);
                }
                if let ::core::option::Option::Some(state) = #nested.as_mut() {
                    if let ::core::option::Option::Some(event) = #serialization::EventSource::next_event(state, __events)? {
                        return ::core::result::Result::Ok(::core::option::Option::Some(event));
                    }
                }
                #nested = ::core::option::Option::None;
                __index += 1;
            }
        } else if spec.mode == FieldMode::Text {
            quote! {
                __index += 1;
                return __events.text(&#display).map(::core::option::Option::Some);
            }
        } else {
            quote! {
                match __part {
                    0 => {
                        context.limits().check(#serialization::Limit::Depth, context.depth().saturating_add(1))?;
                        __part = 1;
                        return __events.start(#xml_name, #module::Vec::new()).map(::core::option::Option::Some);
                    }
                    1 => {
                        __part = 2;
                        return __events.text(&#display).map(::core::option::Option::Some);
                    }
                    _ => {
                        __part = 0;
                        __index += 1;
                        return __events.end(#xml_name).map(::core::option::Option::Some);
                    }
                }
            }
        };
        let check_count = (spec.kind == Kind::Repeated).then(|| {
            quote! {
                context.collection_entries(__index.saturating_add(1))?;
            }
        });
        let error_path = if spec.kind == Kind::Repeated {
            quote!(error.at_index(__entry_index).at_field(#field))
        } else {
            quote!(error.at_field(#field))
        };
        let exhausted = (
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Active text and attribute fields are classified Scalar; Nested is assigned only to element fields, and skipped fields were excluded above.")]
            spec.value_kind == ValueKind::Nested && spec.mode == FieldMode::Element
        )
            .then(|| quote!(::core::result::Result::Ok(::core::option::Option::None)));
        let context = (
            // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "Field validation rejects every repeated text field before event generation; a repeated field necessarily has non-Text mode.")]
            spec.mode != FieldMode::Text || spec.kind == Kind::Repeated
        )
            .then(|| quote!(let context = __events.context();));
        arms.push(quote! {
            #stage => {
                if let ::core::option::Option::Some(value) = #select {
                    let __entry_index = __index;
                    let event = (|| -> ::core::result::Result<::core::option::Option<#serialization::GeneratedEvent>, #serialization::Error> {
                        #context
                        #check_count
                        #emit
                        #exhausted
                    })().map_err(|error| #error_path)?;
                    if event.is_some() {
                        return ::core::result::Result::Ok(event);
                    }
                } else {
                    __stage = #next_stage;
                    __index = 0;
                }
            }
        });
        stage += 1;
    }
    let end_stage = stage;
    let done_stage = stage + 1;
    let root_local = opt_str_tokens(container.rename.as_deref());
    let root_ns = opt_str_tokens(container.namespace.as_deref());
    let root_prefix = opt_str_tokens(container.prefix.as_deref());
    let mut bounds: Vec<_> = model
        .param_uses
        .into_iter()
        .map(|(param, kind)| {
            let ident = format_ident!("{param}");
            match kind {
                ParamUse::Scalar => quote!(#ident: #serialization::ToXmlValue),
                ParamUse::Nested => quote!(#ident: #serialization::ToXmlEvents),
            }
        })
        .collect();
    bounds.extend(crate::field_spec::composite_bounds(
        input,
        &specs,
        &quote!(#serialization::ToXmlValue),
        &quote!(#serialization::ToXmlEvents),
        false,
    ));
    let where_predicates = mapping_where_predicates(input, &bounds, false);
    let where_clause = format_where_clause(&where_predicates);
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let lifetime = (0..=input.generics.lifetimes().count())
        .map(|i| Lifetime::new(&format!("'__exemel_events_{i}"), Span::call_site()))
        .find(|candidate| input.generics.lifetimes().all(|p| p.lifetime != *candidate))
        .expect("a fresh lifetime exists");
    let helpers = quote! {
        mod #module {
            extern crate alloc;
            pub(super) use alloc::{string::String, vec::Vec};
        }
    };
    let source_name_param = format_ident!("__name");
    let source_body = quote!({
        let mut __stage = 0usize;
        let mut __index = 0usize;
        let mut __part = 0usize;
        #(#states)*
        #serialization::PublicSource::new(move |__events: &mut #serialization::EventContext<'_>| -> ::core::result::Result<::core::option::Option<#serialization::GeneratedEvent>, #serialization::Error> {
            loop {
                match __stage {
                    0 => {
                        let context = __events.context();
                        context.limits().check(#serialization::Limit::Depth, context.depth().saturating_add(1))?;
                        __stage = 1;
                        let mut __attrs = #module::Vec::new();
                        #(#attrs)*
                        return __events.start(#source_name_param, __attrs).map(::core::option::Option::Some);
                    }
                    #(#arms)*
                    #end_stage => {
                        __stage = #done_stage;
                        return __events.end(#source_name_param).map(::core::option::Option::Some);
                    }
                    _ => return ::core::result::Result::Ok(::core::option::Option::None),
                }
            }
        })
    });
    let field_impl =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "MappingModel::analyze already validated the container and named-field attributes for Direction::Write on the same input, so impl_fields cannot fail here.")]
        crate::field_mapping::impl_fields(
            input,
            crate::enums::Mode::WriteEvents,
            &serialization,
            &where_clause,
            &quote! {
                fn fields_source<#lifetime>(&#lifetime self, #source_name_param: #root::model::XmlName<#lifetime>)
                    -> impl #serialization::EventSource + #lifetime
                {
                    <Self as #serialization::ToXmlEvents>::element_source(self, #source_name_param)
                }
            },
        )?;
    let tokens = quote! {
        #helpers
        impl #impl_generics #serialization::ToXmlEvents for #name #ty_generics #where_clause {
            const ROOT_LOCAL: ::core::option::Option<&'static str> = #root_local;
            const ROOT_NAMESPACE: ::core::option::Option<&'static str> = #root_ns;
            const ROOT_PREFIX: ::core::option::Option<&'static str> = #root_prefix;
            fn element_source<#lifetime>(&#lifetime self, #source_name_param: #root::model::XmlName<#lifetime>)
                -> impl #serialization::EventSource + #lifetime #source_body
            fn write_direct(
                &self,
                #source_name_param: #root::model::XmlName<'_>,
                __writer: &mut #serialization::DirectWriter<'_>,
            ) -> ::core::result::Result<(), #serialization::Error> {
                #(#direct_states)*
                let __attrs = {
                    let context = __writer.context();
                    context.limits().check(#serialization::Limit::Depth, context.depth().saturating_add(1))?;
                    let mut __attrs = #module::Vec::new();
                    #(#attrs)*
                    __attrs
                };
                __writer.start(#source_name_param, __attrs)?;
                #(#direct_content)*
                __writer.end(#source_name_param)
            }
        }
        #field_impl
    };
    Ok(WriteEventsParts {
        helpers,
        where_predicates,
        source_name_param,
        source_body,
        tokens,
    })
}
