use crate::attrs::parse_container_attrs;
use crate::dom_path::resolve_paths;
use crate::enums::Mode;
use crate::field_mapping::{ReadParts, WriteElementParts, WriteEventsParts};
use crate::field_spec::{
    format_where_clause, helper_mod_ident, mapping_where_predicates, opt_str_tokens,
};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::Ident;
use syn::Lifetime;
use syn::Path;
use syn::{DeriveInput, Error, Type};

struct ConversionContext {
    serialization: Path,
    dom: Path,
    root: Path,
    module: Ident,
    constants: TokenStream,
    prefix: TokenStream,
    target: Type,
    output_target: Type,
    target_trait: TokenStream,
    convert: TokenStream,
    where_predicates: Vec<TokenStream>,
    where_clause: TokenStream,
    lifetime: Lifetime,
    source: Ident,
}

fn prepare(input: &DeriveInput, mode: Mode) -> Result<Option<ConversionContext>, Error> {
    let attrs = parse_container_attrs(&input.attrs)?;
    if attrs.from.is_some() && attrs.try_from.is_some() {
        return Err(Error::new_spanned(
            input,
            "from and try_from cannot be combined",
        ));
    }
    let read = matches!(mode, Mode::ReadElement | Mode::ReadEvents);
    let Some(target) = (if read {
        attrs.from.as_ref().or(attrs.try_from.as_ref())
    } else {
        attrs.into.as_ref()
    })
    .cloned() else {
        return Ok(None);
    };
    let (serialization, dom, root) = resolve_paths(attrs.crate_path.as_ref());
    let name = &input.ident;
    let source = crate::delegation::source_parameter(input);
    let module = helper_mod_ident(
        if matches!(mode, Mode::WriteElement) {
            "convert_element"
        } else {
            "convert_events"
        },
        name,
    );
    let (_, ty_generics, _) = input.generics.split_for_impl();
    let local = opt_str_tokens(
        (if read {
            &attrs.read_name
        } else {
            &attrs.write_name
        })
        .as_deref()
        .or(attrs.rename.as_deref()),
    );
    let ns = opt_str_tokens(attrs.namespace.as_deref());
    let prefix = opt_str_tokens(attrs.prefix.as_deref());
    let mut bounds = Vec::new();
    let lifetime = crate::delegation::borrow_lifetime(input);
    let mut output_target = target.clone();
    if let Type::Reference(reference) = &mut output_target
        && reference.lifetime.is_none()
    {
        reference.lifetime = Some(lifetime.clone());
    }
    let convert = if read && attrs.try_from.is_some() {
        bounds.push(quote!(#name #ty_generics: ::core::convert::TryFrom<#target>));
        bounds.push(quote!(<#name #ty_generics as ::core::convert::TryFrom<#target>>::Error: ::core::error::Error + ::core::marker::Send + ::core::marker::Sync + 'static));
        quote!(<#name #ty_generics as ::core::convert::TryFrom<#target>>::try_from(value).map_err(#serialization::Error::custom))
    } else {
        if read {
            bounds.push(quote!(#name #ty_generics: ::core::convert::From<#target>));
        }
        quote!(::core::result::Result::Ok(<#name #ty_generics as ::core::convert::From<#target>>::from(value)))
    };
    let target_trait = match mode {
        Mode::ReadElement => quote!(#serialization::FromXmlElement),
        Mode::ReadEvents => quote!(#serialization::FromXmlEvents),
        Mode::WriteElement => quote!(#serialization::ToXmlElement),
        Mode::WriteEvents => quote!(#serialization::IntoXmlEvents),
    };
    let constants = quote! {
        const ROOT_LOCAL: ::core::option::Option<&'static str> = #local;
        const ROOT_NAMESPACE: ::core::option::Option<&'static str> = #ns;
        const IS_OPTION: ::core::primitive::bool = <#target as #target_trait>::IS_OPTION;
    };
    if read {
        bounds.push(quote!(#target: #target_trait));
    } else {
        bounds.push(quote!(for<#lifetime> &#lifetime #name #ty_generics: ::core::convert::Into<#output_target>));
        bounds.push(quote!(for<#lifetime> #output_target: #target_trait));
    }
    let where_predicates = mapping_where_predicates(input, &bounds, read);
    let where_clause = format_where_clause(&where_predicates);
    Ok(Some(ConversionContext {
        serialization,
        dom,
        root,
        module,
        constants,
        prefix,
        target,
        output_target,
        target_trait,
        convert,
        where_predicates,
        where_clause,
        lifetime,
        source,
    }))
}

pub(super) fn expand_read(input: &DeriveInput, mode: Mode) -> Result<Option<ReadParts>, Error> {
    let Some(ctx) = prepare(input, mode)? else {
        return Ok(None);
    };
    let name = &input.ident;
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let ConversionContext {
        serialization,
        dom,
        root,
        constants,
        target,
        target_trait,
        convert,
        where_predicates,
        where_clause,
        source,
        ..
    } = ctx;
    let tokens = if matches!(mode, Mode::ReadElement) {
        quote! {
            impl #impl_generics #serialization::FromXmlElement for #name #ty_generics #where_clause {
                #constants
                fn from_xml_element_with_context<#source: #dom::Navigator + ?Sized>(elem: #dom::ElementRef<'_,#source>, context: &mut #serialization::Context) -> ::core::result::Result<Self,#serialization::Error> {
                    let value = <#target as #target_trait>::from_xml_element_with_context(elem, context)?;
                    #convert
                }
            }
        }
    } else {
        quote! {
            impl #impl_generics #serialization::FromXmlEvents for #name #ty_generics #where_clause {
                #constants
                fn element_state() -> impl #serialization::ElementState<Self> {
                    let mut state = <#target as #target_trait>::element_state();
                    #serialization::PublicState::new(move |event: &#root::model::XmlEvent<'_, '_>, context: &mut #serialization::Context| {
                        #serialization::ElementState::push_event(&mut state, event, context)?
                            .map(|value| #convert).transpose()
                    })
                }
            }
        }
    };
    Ok(Some(ReadParts {
        where_predicates,
        tokens,
    }))
}

pub(super) fn expand_write_element(
    input: &DeriveInput,
) -> Result<Option<WriteElementParts>, Error> {
    let Some(ctx) = prepare(input, Mode::WriteElement)? else {
        return Ok(None);
    };
    let name = &input.ident;
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let ConversionContext {
        serialization,
        dom,
        root,
        module,
        constants,
        prefix,
        target,
        where_predicates,
        where_clause,
        lifetime,
        ..
    } = ctx;
    let helpers = quote!(mod #module { extern crate alloc; pub(super) use alloc::string::String; });
    let write_body = quote!({
        let value: #target = ::core::convert::Into::into(self);
        #serialization::ToXmlElement::write_xml_element_with_context(&value, name, out, context)
    });
    let append_body = quote!({
        let value: #target = ::core::convert::Into::into(self);
        #serialization::ToXmlElement::append_xml_element_with_context(&value, parent, name, context)
    });
    let tokens = quote! {
        #helpers
        impl #impl_generics #serialization::ToXmlElement for #name #ty_generics #where_clause {
            #constants
            const ROOT_PREFIX: ::core::option::Option<&'static str> = #prefix;
            fn write_xml_element_with_context(&self, name: #root::model::XmlName<'_>, out: &mut #module::String, context: &mut #serialization::Context) -> ::core::result::Result<(),#serialization::Error> #write_body
            fn append_xml_element_with_context<#lifetime>(&self, parent: &#lifetime mut #dom::NodeMut<'_>, name: #root::model::XmlName<'_>, context: &mut #serialization::Context) -> ::core::result::Result<#dom::ElementMut<#lifetime>,#serialization::Error> #append_body
        }
    };
    Ok(Some(WriteElementParts {
        helpers,
        where_predicates,
        write_body,
        append_body,
        field_bodies: None,
        tokens,
    }))
}

pub(super) fn expand_write_events(input: &DeriveInput) -> Result<Option<WriteEventsParts>, Error> {
    let Some(ctx) = prepare(input, Mode::WriteEvents)? else {
        return Ok(None);
    };
    let name = &input.ident;
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let ConversionContext {
        serialization,
        root,
        module,
        constants,
        prefix,
        output_target,
        where_predicates,
        where_clause,
        lifetime,
        ..
    } = ctx;
    let helpers = quote!(mod #module { extern crate alloc; pub(super) use alloc::string::String; });
    let source_name_param = format_ident!("name");
    let source_body = quote!({
        let mut source = ::core::option::Option::None;
        #serialization::PublicSource::new(move |__events: &mut #serialization::EventContext<'_>| {
            if source.is_none() {
                let context = __events.context();
                context.limits().check(#serialization::Limit::Depth, context.depth().saturating_add(1))?;
                let value: #output_target = ::core::convert::Into::into(self);
                source = ::core::option::Option::Some(#serialization::IntoXmlEvents::into_element_source(value, #source_name_param));
            }
            match source.as_mut() {
                ::core::option::Option::Some(source) => #serialization::EventSource::next_event(source, __events),
                ::core::option::Option::None => ::core::result::Result::Ok(::core::option::Option::None),
            }
        })
    });
    let tokens = quote! {
        #helpers
        impl #impl_generics #serialization::ToXmlEvents for #name #ty_generics #where_clause {
            #constants
            const ROOT_PREFIX: ::core::option::Option<&'static str> = #prefix;
            fn element_source<#lifetime>(&#lifetime self, #source_name_param: #root::model::XmlName<#lifetime>) -> impl #serialization::EventSource + #lifetime #source_body
        }
    };
    Ok(Some(WriteEventsParts {
        helpers,
        where_predicates,
        source_name_param,
        source_body,
        tokens,
    }))
}
