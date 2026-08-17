//! Code generation for `#[derive(FromXmlElement)]`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{DeriveInput, Error, Ident, Path};

use crate::container_attrs::ContainerAttrs;
use crate::dom_path::resolve_paths;
use crate::field_mapping::ReadParts;
use crate::field_mode::FieldMode;
use crate::field_spec::{
    FieldSpec, ParamUse, format_where_clause, helper_mod_ident, mapping_where_predicates,
    opt_str_tokens,
};
use crate::kind::Kind;
use crate::mapping_model::{Direction, MappingModel};
use crate::value_kind::ValueKind;
use syn::GenericParam;

struct FieldSlot {
    node: Ident,
    duplicate: Ident,
    attribute: Ident,
    attribute_duplicate: Ident,
}

fn from_xml_helper_module(module: &Ident) -> TokenStream {
    quote! {
        mod #module {
            extern crate alloc;
            pub(super) use alloc::string::String;
            pub(super) use alloc::vec::Vec;
        }
    }
}

pub(super) fn derive_from_xml_element_tokens(input: &DeriveInput) -> TokenStream {
    match expand_from_xml_parts(input).and_then(|parts| {
        crate::remote::augment_read(input, crate::enums::Mode::ReadElement, parts)
    }) {
        Ok(ts) => quote!(const _: () = { #ts };),
        Err(e) => e.to_compile_error(),
    }
}

fn accepts_attribute(spec: &FieldSpec<'_>) -> bool {
    spec.mode == FieldMode::Attribute
        || (spec.mode == FieldMode::Element
            && spec.value_kind == ValueKind::Scalar
            && spec.namespace.is_none()
            && spec.kind != Kind::Repeated)
}

fn gen_attribute_discovery(
    container: &ContainerAttrs,
    specs: &[FieldSpec<'_>],
    slots: &[FieldSlot],
) -> TokenStream {
    let fields: Vec<_> = specs
        .iter()
        .zip(slots)
        .filter(|(spec, _)| !spec.policy.skip_read && accepts_attribute(spec))
        .collect();
    if fields.is_empty() && !container.deny_unknown {
        return quote! {};
    }
    let storage = fields.iter().map(|(_, slot)| {
        let attribute = &slot.attribute;
        let duplicate = &slot.attribute_duplicate;
        quote! {
            let mut #attribute = ::core::option::Option::None;
            let mut #duplicate = false;
        }
    });
    let arms = fields.iter().map(|(spec, slot)| {
        let locals: Vec<_> = spec.names().collect();
        let namespace = opt_str_tokens(spec.namespace.as_deref());
        let attribute = &slot.attribute;
        let duplicate = &slot.attribute_duplicate;
        quote! {
            (#(#locals)|*, #namespace) => {
                let previous = #attribute.get_or_insert(node);
                if previous.local_name() != node.local_name() {
                    #duplicate = true;
                }
            }
        }
    });
    let unknown = container.deny_unknown.then(|| {
        quote! {
            if !is_expanded_name(node.as_node(), ::core::option::Option::Some("http://www.w3.org/2001/XMLSchema-instance"), "nil") {
                return ::core::result::Result::Err(error_for_node("unknown attribute", node.as_node()).into());
            }
        }
    });
    quote! {
        #(#storage)*
        for node in elem.attributes() {
            match (node.local_name(), node.namespace_uri()) {
                #(#arms)*
                _ => { #unknown }
            }
        }
    }
}

pub(super) fn gen_read_attribute(spec: &FieldSpec<'_>) -> TokenStream {
    let local = &spec.local;
    let inner = &spec.inner_ty;
    let parse = spec.policy.read_with.as_ref().map_or_else(
        || quote!(parse_scalar::<#inner>(&text, #local, context)?),
        |path| quote!(#path(&text).map_err(__custom_error)?),
    );
    match spec.kind {
        Kind::Scalar => quote! {
            {
                let text = __attribute
                    .ok_or_else(|| missing_field(#local))?;
                #parse
            }
        },
        Kind::Optional => quote! {
            match __attribute {
                ::core::option::Option::Some(text) => {
                    ::core::option::Option::Some(#parse)
                }
                ::core::option::Option::None => ::core::option::Option::None,
            }
        },
        Kind::Repeated => quote! {},
    }
}

pub(super) fn gen_read_text(spec: &FieldSpec<'_>) -> TokenStream {
    let inner = &spec.inner_ty;
    let local = &spec.local;
    let parse = spec.policy.read_with.as_ref().map_or_else(
        || quote!(parse_scalar::<#inner>(&text, #local, context)?),
        |path| quote!(#path(&text).map_err(__custom_error)?),
    );
    match spec.kind {
        Kind::Scalar => quote! {
            {
                let text = direct_text_cow(elem, context)?;
                #parse
            }
        },
        Kind::Optional => quote! {
            {
                let text = direct_text_cow(elem, context)?;
                if text.is_empty() {
                    ::core::option::Option::None
                } else {
                    ::core::option::Option::Some(#parse)
                }
            }
        },
        Kind::Repeated => quote! {},
    }
}

fn gen_read_element_scalar(spec: &FieldSpec<'_>, slot: &FieldSlot) -> TokenStream {
    let local = &spec.local;
    let inner = &spec.inner_ty;
    let node = &slot.node;
    let duplicate = &slot.duplicate;
    let attr_parse = spec.policy.read_with.as_ref().map_or_else(
        || quote!(parse_scalar::<#inner>(&attr, #local, context)?),
        |path| quote!(#path(&attr).map_err(__custom_error)?),
    );
    let text_parse = spec.policy.read_with.as_ref().map_or_else(
        || quote!(parse_scalar::<#inner>(&text, #local, context)),
        |path| quote!(#path(&text).map_err(__custom_error)),
    );
    let child_parse = spec.policy.read_with.as_ref().map_or_else(
        || quote!(read_scalar_element::<#inner, _>(child, #local, context)),
        |path| quote!(read_custom_scalar_element(child, context, |text| #path(text).map_err(__custom_error))));
    let missing_single = if spec.namespace.is_none() {
        quote! {
            match __attribute {
                ::core::option::Option::Some(attr) => #attr_parse,
                ::core::option::Option::None => return ::core::result::Result::Err(missing_field(#local).into()),
            }
        }
    } else {
        quote! {
            return ::core::result::Result::Err(missing_field(#local).into());
        }
    };
    let missing_optional = if spec.namespace.is_none() {
        quote! {
            match __attribute {
                ::core::option::Option::Some(attr) => {
                    ::core::option::Option::Some(#attr_parse)
                }
                ::core::option::Option::None => ::core::option::Option::None,
            }
        }
    } else {
        quote!(::core::option::Option::None)
    };
    match spec.kind {
        Kind::Scalar => quote! {
            {
                if #duplicate {
                    return ::core::result::Result::Err(duplicate_field(#local).into());
                }
                match #node {
                    ::core::option::Option::Some(child) => #child_parse?,
                    ::core::option::Option::None => { #missing_single }
                }
            }
        },
        Kind::Optional => quote! {
            {
                if #duplicate {
                    return ::core::result::Result::Err(duplicate_field(#local).into());
                }
                match #node {
                    ::core::option::Option::Some(child) => {
                        context.enter_element()?;
                        let value = (|| -> ::core::result::Result<_, _> {
                            if nil_with_context(child, context)? {
                                ::core::result::Result::Ok(::core::option::Option::None)
                            } else {
                                let text = string_value_cow(child, context)?;
                                #text_parse
                                    .map(::core::option::Option::Some)
                            }
                        })();
                        context.leave_element();
                        value?
                    }
                    ::core::option::Option::None => { #missing_optional }
                }
            }
        },
        Kind::Repeated => quote! {
            {
                let mut values = Vec::with_capacity(#node.len());
                for (index, child) in #node.into_iter().enumerate() {
                    context.collection_entries(index.saturating_add(1))
                        .map_err(|error| error.at_index(index))?;
                    values.push(#child_parse
                        .map_err(|error| error.at_index(index))?);
                }
                values
            }
        },
    }
}

fn gen_read_element_nested(
    spec: &FieldSpec<'_>,
    serialization: &Path,
    slot: &FieldSlot,
) -> TokenStream {
    let local = &spec.local;
    let inner = &spec.inner_ty;
    let node = &slot.node;
    let duplicate = &slot.duplicate;
    if let Some(adapter) = &spec.policy.adapter {
        return quote! {
            {
                if #duplicate { return ::core::result::Result::Err(duplicate_field(#local).into()); }
                let child = #node.ok_or_else(|| missing_field(#local))?;
                #adapter::from_element(child, context)?
            }
        };
    }
    match spec.kind {
        Kind::Scalar => quote! {
            {
                if #duplicate {
                    return ::core::result::Result::Err(duplicate_field(#local).into());
                }
                let child = #node.ok_or_else(|| missing_field(#local))?;
                <#inner as #serialization::FromXmlElement>::from_xml_element_with_context(child, context)?
            }
        },
        Kind::Optional => quote! {
            {
                if #duplicate {
                    return ::core::result::Result::Err(duplicate_field(#local).into());
                }
                match #node {
                    ::core::option::Option::Some(child) => {
                        <::core::option::Option<#inner> as #serialization::FromXmlElement>::from_xml_element_with_context(child, context)?
                    }
                    ::core::option::Option::None => ::core::option::Option::None,
                }
            }
        },
        Kind::Repeated => quote! {
            {
                let mut values = Vec::with_capacity(#node.len());
                for (index, child) in #node.into_iter().enumerate() {
                    context.collection_entries(index.saturating_add(1))
                        .map_err(|error| error.at_index(index))?;
                    values.push(
                        <#inner as #serialization::FromXmlElement>::from_xml_element_with_context(child, context)
                            .map_err(|error| error.at_index(index))?,
                    );
                }
                values
            }
        },
    }
}

fn gen_read_field(
    spec: &FieldSpec<'_>,
    serialization: &Path,
    slot: &FieldSlot,
    container: &ContainerAttrs,
) -> TokenStream {
    let ident = spec.ident;
    let field = spec.rust_name();
    let default = spec.default_value().or_else(|| {
        container
            .default
            .as_ref()
            .map(|_| quote!(__defaults.#ident))
    });
    if spec.policy.skip_read {
        return quote!(#ident: #default,);
    }
    let local = &spec.local;
    let attribute = accepts_attribute(spec);
    let stored_attribute = &slot.attribute;
    let duplicate_attribute = &slot.attribute_duplicate;
    let lookup = attribute.then(|| {
        quote! {
            if #duplicate_attribute {
                return ::core::result::Result::Err(duplicate_field(#local).into());
            }
            let __attribute = #stored_attribute.map(|node| node.as_node().string_value());
            if let ::core::option::Option::Some(text) = __attribute.as_deref() {
                context.limits().check(#serialization::Limit::ScalarBytes,text.len())?;
            }
        }
    });
    let value = match spec.mode {
        FieldMode::Attribute => gen_read_attribute(spec),
        FieldMode::Text => gen_read_text(spec),
        FieldMode::Element => match spec.value_kind {
            ValueKind::Scalar => gen_read_element_scalar(spec, slot),
            ValueKind::Nested => gen_read_element_nested(spec, serialization, slot),
        },
    };
    let node = &slot.node;
    let missing = match spec.mode {
        FieldMode::Attribute => quote!(__attribute.is_none()),
        FieldMode::Text => quote!(direct_text_cow(elem, context)?.is_empty()),
        FieldMode::Element if spec.kind == Kind::Repeated => quote!(#node.is_empty()),
        FieldMode::Element if attribute => quote!(#node.is_none() && __attribute.is_none()),
        FieldMode::Element => quote!(#node.is_none()),
    };
    let value = default.map_or_else(
        || value.clone(),
        |default| quote!(if #missing { #default } else { #value }),
    );
    let collision = (attribute && spec.mode == FieldMode::Element).then(|| quote! {
        if #node.is_some() && __attribute.is_some() { return ::core::result::Result::Err(duplicate_field(#local).into()); }
    });
    let custom_error = spec
        .policy
        .read_with
        .as_ref()
        .map(|_| quote!(let __custom_error = #serialization::Error::custom;));
    quote! {
        #ident: (|| -> ::core::result::Result<_, #serialization::Error> {
            #lookup
            #collision
            #custom_error
            ::core::result::Result::Ok(#value)
        })().map_err(|error| error.at_field(#field))?,
    }
}

fn field_slots(specs: &[FieldSpec<'_>]) -> Vec<FieldSlot> {
    specs
        .iter()
        .enumerate()
        .map(|(index, _)| FieldSlot {
            node: format_ident!("__exemel_child_{index}"),
            duplicate: format_ident!("__exemel_child_{index}_duplicate"),
            attribute: format_ident!("__exemel_attribute_{index}"),
            attribute_duplicate: format_ident!("__exemel_attribute_{index}_duplicate"),
        })
        .collect()
}

fn gen_child_discovery(
    container: &ContainerAttrs,
    specs: &[FieldSpec<'_>],
    slots: &[FieldSlot],
) -> TokenStream {
    let element_fields: Vec<_> = specs
        .iter()
        .zip(slots)
        .filter(|(spec, _)| spec.mode == FieldMode::Element && !spec.policy.skip_read)
        .collect();
    if element_fields.is_empty() {
        return if container.deny_unknown {
            quote! {
                for child in elem.as_node().child_elements() {
                    return ::core::result::Result::Err(error_for_node("unknown element", child.as_node()).into());
                }
            }
        } else {
            quote! {}
        };
    }

    let storage: Vec<_> = element_fields
        .iter()
        .map(|(spec, slot)| {
            let node = &slot.node;
            match spec.kind {
                Kind::Repeated => quote! {
                    let mut #node: Vec<_> = Vec::new();
                },
                Kind::Scalar | Kind::Optional => {
                    let duplicate = &slot.duplicate;
                    quote! {
                        let mut #node: ::core::option::Option<_> =
                            ::core::option::Option::None;
                        let mut #duplicate = false;
                    }
                }
            }
        })
        .collect();
    let arms: Vec<_> = element_fields
        .iter()
        .map(|(spec, slot)| {
            let locals: Vec<_> = spec.names().collect();
            let field = spec.rust_name();
            let namespace = opt_str_tokens(spec.namespace.as_deref());
            let node = &slot.node;
            let store = match spec.kind {
                Kind::Repeated => quote! {
                    context.collection_entries(#node.len().saturating_add(1))
                        .map_err(|error| error.at_index(#node.len()).at_field(#field))?;
                    #node.push(child);
                },
                Kind::Scalar | Kind::Optional => {
                    let duplicate = &slot.duplicate;
                    quote! {
                        if #node.is_some() {
                            #duplicate = true;
                        } else {
                            #node = ::core::option::Option::Some(child);
                        }
                    }
                }
            };
            quote! {
                (#(#locals)|*, #namespace) => {
                    #store
                }
            }
        })
        .collect();
    let unknown = if container.deny_unknown {
        quote! {
            return ::core::result::Result::Err(error_for_node("unknown element", child.as_node()).into());
        }
    } else {
        quote! {}
    };

    quote! {
        #(#storage)*
        for child in elem.as_node().child_elements() {
            match (child.local_name(), child.namespace_uri()) {
                #(#arms)*
                _ => {
                    #unknown
                }
            }
        }
    }
}

pub(super) fn expand_from_xml(input: &DeriveInput) -> Result<TokenStream, Error> {
    expand_from_xml_parts(input).map(|parts| parts.tokens)
}

#[expect(
    clippy::too_many_lines,
    reason = "the generated reader template keeps field discovery and scoped context together"
)]
pub(super) fn expand_from_xml_parts(input: &DeriveInput) -> Result<ReadParts, Error> {
    if let Some(parts) = crate::flatten::expand_read_element(input)? {
        return Ok(parts);
    }
    if let Some(parts) = crate::conversions::expand_read(input, crate::enums::Mode::ReadElement)? {
        return Ok(parts);
    }
    if let Some(parts) = crate::enums::expand_read_element(input)? {
        return Ok(parts);
    }
    let model = MappingModel::analyze(input, "FromXmlElement", Direction::Read)?;
    if let Some(parts) = crate::delegation::from_element(&model) {
        return Ok(parts);
    }
    let input = model.ty.input;
    let name = &input.ident;
    let container = model.container;
    let specs = model.fields;
    let module = helper_mod_ident("from_xml", name);
    let helper_module = from_xml_helper_module(&module);
    let (serialization, dom, _) = resolve_paths(container.crate_path.as_ref());
    let slots = field_slots(&specs);
    let attribute_discovery = gen_attribute_discovery(&container, &specs, &slots);
    let field_attribute_discovery =
        gen_attribute_discovery(&ContainerAttrs::default(), &specs, &slots);
    let child_discovery = gen_child_discovery(&container, &specs, &slots);
    let field_discovery = gen_child_discovery(&ContainerAttrs::default(), &specs, &slots);
    let inits: Vec<TokenStream> = specs
        .iter()
        .zip(&slots)
        .map(|(spec, slot)| gen_read_field(spec, &serialization, slot, &container))
        .collect();
    let root_local = opt_str_tokens(container.rename.as_deref());
    let root_namespace = opt_str_tokens(container.namespace.as_deref());
    let mut from_bounds: Vec<TokenStream> = model
        .param_uses
        .into_iter()
        .map(|(param, use_kind)| {
            let ident = format_ident!("{param}");
            match use_kind {
                ParamUse::Scalar => quote!(#ident: #serialization::FromXmlValue),
                ParamUse::Nested => quote!(#ident: #serialization::FromXmlElement),
            }
        })
        .collect();
    from_bounds.extend(crate::field_spec::composite_bounds(
        input,
        &specs,
        &quote!(#serialization::FromXmlValue),
        &quote!(#serialization::FromXmlElement),
        true,
    ));
    let where_predicates = mapping_where_predicates(input, &from_bounds, true);
    let augmented_where = format_where_clause(&where_predicates);
    let defaults = container.default.as_ref().map(|path| {
        let value = path.as_ref().map_or_else(
            || quote!(::core::default::Default::default()),
            |path| quote!(#path()),
        );
        quote!(let __defaults: Self = #value;)
    });
    let (impl_generics, ty_generics, _where_clause) = input.generics.split_for_impl();
    let mut source_name = String::from("__ExemelSource");
    // #[gamma::skip(cond.negate, iter.any_to_all, literal.bool_flip, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
    while input.generics.params.iter().any(|param| match param {
        // #[gamma::skip(relational.eq_to_ne, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
        GenericParam::Type(param) => param.ident == source_name,
        GenericParam::Const(param) => param.ident == source_name,
        GenericParam::Lifetime(_) => false,
    }) {
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "A name collision must produce a new candidate before the next comparison.")]
        source_name.push('_');
    }
    let source = format_ident!("{source_name}");
    let reader_helpers = quote! {
        #[allow(
            unused_imports,
            reason = "generated reader imports Vec only when repeated fields are present"
        )]
        use #module::Vec;
        // The non-generic helpers live once per crate in the runtime crate (a glob import so
        // unused ones raise no warning); only the generic `parse_scalar` stays inline.
        use #serialization::derive_support::dom::*;

        fn parse_scalar<T: #serialization::FromXmlValue>(text: &str, local: &str, context: &#serialization::Context) -> ::core::result::Result<T, #serialization::Error> {
            context.limits().check(#serialization::Limit::ScalarBytes, text.len())?;
            T::parse_xml_value(text).map_err(|error| #serialization::Error::invalid_value(local, error))
        }

        fn read_scalar_element<T: #serialization::FromXmlValue, S: #dom::Navigator + ?Sized>(
            elem: #dom::ElementRef<'_, S>, local: &str, context: &mut #serialization::Context,
        ) -> ::core::result::Result<T, #serialization::Error> {
            context.enter_element()?;
            let result = (|| {
                reject_nil_with_context(elem, context)?;
                let text = string_value_cow(elem, context)?;
                parse_scalar::<T>(&text, local, context)
            })();
            context.leave_element();
            result
        }

        fn read_custom_scalar_element<T, S: #dom::Navigator + ?Sized>(
            elem: #dom::ElementRef<'_, S>, context: &mut #serialization::Context,
            parse: impl FnOnce(&str) -> ::core::result::Result<T, #serialization::Error>,
        ) -> ::core::result::Result<T, #serialization::Error> {
            context.enter_element()?;
            let result = (|| {
                reject_nil_with_context(elem, context)?;
                let text = string_value_cow(elem, context)?;
                parse(&text)
            })();
            context.leave_element();
            result
        }
    };

    let field_impl =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "MappingModel::analyze already validated the container and named-field attributes for Direction::Read on the same input, so impl_fields cannot fail here.")]
        crate::field_mapping::impl_fields(
            input,
            crate::enums::Mode::ReadElement,
            &serialization,
            &augmented_where,
            &quote! {
                fn read_fields<#source: #dom::Navigator + ?Sized>(
                    elem: #dom::ElementRef<'_, #source>,
                    context: &mut #serialization::Context,
                    _reserved: &[#serialization::derive_support::field_routing::FieldName],
                ) -> ::core::result::Result<Self, #serialization::Error> {
                    #reader_helpers
                    #field_attribute_discovery
                    #field_discovery
                    #defaults
                    ::core::result::Result::Ok(Self { #(#inits)* })
                }
            },
        )?;

    let read_body = if container.deny_unknown {
        quote! {
            #reader_helpers
            context.enter_element()?;
            let result = (|| {
                reject_nil_with_context(elem, context)?;
                #attribute_discovery
                #child_discovery
                #defaults
                ::core::result::Result::Ok(Self { #(#inits)* })
            })();
            context.leave_element();
            result
        }
    } else {
        quote! {
            use #serialization::derive_support::dom::reject_nil_with_context;
            context.enter_element()?;
            let result = (|| {
                reject_nil_with_context(elem, context)?;
                <Self as #serialization::derive_support::field_routing::FromXmlElementFields>::read_fields(
                    elem, context, &[],
                )
            })();
            context.leave_element();
            result
        }
    };

    let tokens = quote! {
        #helper_module

        impl #impl_generics #serialization::FromXmlElement for #name #ty_generics #augmented_where {
            const ROOT_LOCAL: ::core::option::Option<&'static str> = #root_local;
            const ROOT_NAMESPACE: ::core::option::Option<&'static str> = #root_namespace;

            fn from_xml_element_with_context<#source: #dom::Navigator + ?Sized>(
                elem: #dom::ElementRef<'_, #source>,
                context: &mut #serialization::Context,
            ) -> ::core::result::Result<Self, #serialization::Error> {
                #read_body
            }
        }

        #field_impl
    };
    Ok(ReadParts {
        where_predicates,
        tokens,
    })
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::assertions_on_result_states,
        clippy::needless_raw_string_hashes,
        reason = "test code"
    )]

    use syn::{DeriveInput, parse_str};

    use super::expand_from_xml;
    use syn::Data;
    use syn::Fields;
    use syn::File;
    use syn::ImplItem;
    use syn::Item;

    fn di(src: &str) -> DeriveInput {
        parse_str(src).unwrap()
    }

    #[test]
    fn attribute_discovery_does_not_admit_skipped_scalar_fields() {
        let input = di("struct Record { value: u32 }");
        let Data::Struct(data) = &input.data else {
            unreachable!()
        };
        let mut specs = crate::field_spec::field_specs_direction(
            &input,
            match &data.fields {
                Fields::Named(fields) => &fields.named,
                _ => unreachable!(),
            },
            crate::mapping_model::Direction::Read,
        )
        .expect("scalar mapping");
        let slots = super::field_slots(&specs);
        let container = crate::container_attrs::ContainerAttrs::default();
        assert!(!super::gen_attribute_discovery(&container, &specs, &slots).is_empty());
        specs[0].policy.skip_read = true;
        assert!(super::gen_attribute_discovery(&container, &specs, &slots).is_empty());
    }

    #[test]
    fn from_xml_expands_deny_unknown_and_nested() {
        let input = di(
            r#"#[xml(deny_unknown)] struct S { #[xml(attribute)] id: u32, child: Child, item: Vec<String> }"#,
        );
        let ts = expand_from_xml(&input).unwrap().to_string();
        assert!(ts.contains("unknown attribute"));
        assert!(ts.contains("from_xml_element"));
    }

    #[test]
    fn source_parameter_does_not_shadow_struct_parameters() {
        let input = di(
            "struct Generic<__ExemelSource, const __ExemelSource_: usize> { value: __ExemelSource }",
        );
        let ts = expand_from_xml(&input).unwrap().to_string();
        assert!(ts.contains("fn from_xml_element_with_context < __ExemelSource__ :"));
    }

    #[test]
    fn from_xml_fuses_element_discovery_into_one_dispatch() {
        let input = di(r#"struct S {
                scalar: String,
                optional: Option<u32>,
                repeated: Vec<u32>,
                #[xml(nested)] child: Child
            }"#);
        let expanded = expand_from_xml(&input).unwrap();
        let file: File = syn::parse2(expanded.clone()).unwrap();
        let readers: Vec<_> = file
            .items
            .iter()
            .filter_map(|item| {
                let Item::Impl(item) = item else {
                    return None;
                };
                item.items.iter().find_map(|member| {
                    let ImplItem::Fn(method) = member else {
                        return None;
                    };
                    (method.sig.ident == "from_xml_element_with_context"
                        || method.sig.ident == "read_fields")
                        .then(|| quote::quote!(#method).to_string())
                })
            })
            .collect();
        assert_eq!(readers.len(), 2);
        for reader in readers {
            if reader.contains("fn read_fields") {
                assert_eq!(reader.matches("child_elements").count(), 1, "{reader}");
            } else {
                assert_eq!(reader.matches("child_elements").count(), 0, "{reader}");
                assert!(reader.contains("FromXmlElementFields"), "{reader}");
                assert!(reader.contains("read_fields"), "{reader}");
            }
        }
        let ts = expanded.to_string();
        assert!(
            ts.contains("match (child . local_name () , child . namespace_uri ())"),
            "generated reader must dispatch each child by expanded name: {ts}"
        );
        assert!(
            ts.contains("duplicate_field"),
            "single-value duplicate errors must remain deferred until field initialization: {ts}"
        );
    }

    #[test]
    fn from_xml_accepts_enum_and_tuple_struct() {
        assert!(expand_from_xml(&di("enum E { A }")).is_ok());
        assert!(expand_from_xml(&di("struct T(u32, u32);")).is_ok());
    }

    #[test]
    fn from_xml_rejects_non_round_trippable_text_and_borrowed_fields() {
        let optional_text = di(r#"struct S { #[xml(text)] body: Option<String> }"#);
        assert!(crate::to_xml::expand_to_xml(&optional_text).is_err());
        assert!(expand_from_xml(&optional_text).is_err());

        let borrowed = di(r#"struct S<'a> { value: &'a str }"#);
        assert!(crate::to_xml::expand_to_xml(&borrowed).is_ok());
        assert!(expand_from_xml(&borrowed).is_err());
    }

    #[test]
    fn from_xml_codegen_distinguishes_unknown_checks_scalar_fallbacks_and_root_parts() {
        let legacy = di(r#"
            #[xml(deny_unknown, rename = "Root")]
            struct Legacy {
                value: String,
                legacy_optional: Option<String>,
                #[xml(namespace = "urn:ns")]
                namespaced_required: String,
                #[xml(namespace = "urn:ns")]
                namespaced_optional: Option<String>,
                child: Child,
            }
        "#);
        let tokens = expand_from_xml(&legacy).unwrap().to_string();
        assert!(
            tokens.contains("unknown attribute"),
            "deny_unknown emits attribute validation: {tokens}"
        );
        assert!(
            tokens.contains("unknown element"),
            "deny_unknown emits element validation: {tokens}"
        );
        let attribute_check = tokens
            .split("for child in elem . as_node () . child_elements")
            .next()
            .expect("generated unknown-attribute loop precedes child loop");
        assert!(
            attribute_check.contains("(\"value\" , :: core :: option :: Option :: None)"),
            "an unnamespaced scalar child retains its legacy attribute fallback: {tokens}"
        );
        assert!(
            attribute_check.contains("(\"legacy_optional\" , :: core :: option :: Option :: None)"),
            "an unnamespaced optional child retains its legacy attribute fallback: {tokens}"
        );
        assert!(
            !attribute_check.contains("(\"namespaced_required\" ,"),
            "a namespaced child must not use an unnamespaced attribute fallback: {tokens}"
        );
        assert!(
            !attribute_check.contains("(\"namespaced_optional\" ,"),
            "a namespaced optional child must not use an unnamespaced attribute fallback: {tokens}"
        );
        assert!(
            !attribute_check.contains("(\"child\" ,"),
            "only scalar unnamespaced elements are accepted as legacy attributes: {tokens}"
        );
        assert!(
            tokens.contains("const ROOT_LOCAL")
                && tokens.contains("Some (\"Root\")")
                && tokens.contains("const ROOT_NAMESPACE : :: core :: option :: Option < & 'static str > = :: core :: option :: Option :: None")
                && !tokens.contains("fn from_xml ("),
            "root requirements use the shared store-independent reader: {tokens}"
        );

        let no_fields = di(r#"#[xml(deny_unknown)] struct Empty {}"#);
        let empty_tokens = expand_from_xml(&no_fields).unwrap().to_string();
        assert!(
            empty_tokens.matches("unknown attribute").count() == 1
                && !empty_tokens.contains("__exemel_attribute_")
                && empty_tokens
                    .contains("for child in elem . as_node () . child_elements () { return"),
            "empty deny_unknown maps neither attributes nor child elements: {empty_tokens}"
        );
    }
}
