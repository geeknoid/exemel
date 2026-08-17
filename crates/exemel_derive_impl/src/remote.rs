use crate::attrs::{parse_container_attrs, parse_field_attrs};
use crate::dom_path::resolve_paths;
use crate::enums::Mode;
use crate::field_mapping::{ReadParts, WriteElementParts, WriteEventsParts};
use crate::field_spec::{format_where_clause, helper_mod_ident};
use proc_macro2::{Group, TokenStream, TokenTree};
use quote::quote;
use syn::Data;
use syn::Path;
use syn::Type;
use syn::{DeriveInput, Error};

fn access(tokens: TokenStream, getters: &[(String, Path)]) -> TokenStream {
    let tokens: Vec<_> = tokens.into_iter().collect();
    let mut result = TokenStream::new();
    let mut index = 0;
    while index < tokens.len() {
        if tokens[index].to_string() == "self"
            && tokens
                .get(index + 1)
                .is_none_or(|token| token.to_string() != ":")
        {
            if tokens
                .get(index + 1)
                .is_some_and(|token| token.to_string() == ".")
                && let Some(member) = tokens.get(index + 2)
                && let Some((_, getter)) =
                    getters.iter().find(|(name, _)| name == &member.to_string())
            {
                result.extend(quote!((*#getter(__exemel_remote_value))));
                // #[gamma::skip(assign.add_to_mul, stmt.delete_assign, literal.int_to_zero, tag = "outofmem", reason = "The token cursor stops advancing and repeatedly appends the same getter expansion.")]
                index += 3;
                continue;
            }
            result.extend(quote!(__exemel_remote_value));
        } else if let TokenTree::Group(group) = &tokens[index] {
            let mut mapped = Group::new(group.delimiter(), access(group.stream(), getters));
            mapped.set_span(group.span());
            result.extend([TokenTree::Group(mapped)]);
        } else {
            result.extend([tokens[index].clone()]);
        }
        // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "outofmem", reason = "The token cursor stops advancing and repeatedly appends the same token.")]
        index += 1;
    }
    result
}

struct RemoteContext {
    remote: Type,
    serialization: Path,
    dom: Path,
    root: Path,
    getters: Vec<(String, Path)>,
}

fn prepare_remote(input: &DeriveInput) -> Result<Option<RemoteContext>, Error> {
    let attrs = parse_container_attrs(&input.attrs)?;
    let Some(remote) = attrs.remote else {
        return Ok(None);
    };
    let Data::Struct(data) = &input.data else {
        return Err(Error::new_spanned(
            input,
            "remote adapters require a local struct schema",
        ));
    };
    let mut getters = Vec::new();
    for (index, field) in data.fields.iter().enumerate() {
        let field_attrs = parse_field_attrs(&field.attrs)?;
        if field_attrs.flatten || field_attrs.catch_all.is_some() {
            return Err(Error::new_spanned(
                field,
                "remote adapters cannot use flatten or catch_all fields",
            ));
        }
        if let Some(getter) = field_attrs.getter {
            getters.push((
                field
                    .ident
                    .as_ref()
                    .map_or_else(|| index.to_string(), ToString::to_string),
                getter,
            ));
        }
    }
    let (serialization, dom, root) = resolve_paths(attrs.crate_path.as_ref());
    Ok(Some(RemoteContext {
        remote,
        serialization,
        dom,
        root,
        getters,
    }))
}

pub(super) fn augment_read(
    input: &DeriveInput,
    mode: Mode,
    parts: ReadParts,
) -> Result<TokenStream, Error> {
    let Some(ctx) = prepare_remote(input)? else {
        return Ok(parts.tokens);
    };
    let ReadParts {
        mut where_predicates,
        tokens,
    } = parts;
    let RemoteContext {
        remote,
        serialization,
        dom,
        root,
        ..
    } = ctx;
    let name = &input.ident;
    let vis = &input.vis;
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    where_predicates.push(quote!(#remote: ::core::convert::TryFrom<#name #ty_generics>));
    where_predicates.push(quote!(
        <#remote as ::core::convert::TryFrom<#name #ty_generics>>::Error:
            ::core::error::Error + ::core::marker::Send + ::core::marker::Sync + 'static
    ));
    let where_clause = format_where_clause(&where_predicates);
    let method = if matches!(mode, Mode::ReadElement) {
        let source = crate::delegation::source_parameter(input);
        quote! {
            #vis fn from_element<#source: #dom::Navigator + ?Sized>(
                elem: #dom::ElementRef<'_, #source>,
                context: &mut #serialization::Context,
            ) -> ::core::result::Result<#remote, #serialization::Error> {
                let value = <Self as #serialization::FromXmlElement>::from_xml_element_with_context(elem, context)?;
                <#remote as ::core::convert::TryFrom<Self>>::try_from(value)
                    .map_err(#serialization::Error::custom)
            }
        }
    } else {
        quote! {
            #vis fn element_state() -> impl #serialization::ElementState<#remote> {
                let mut state = <Self as #serialization::FromXmlEvents>::element_state();
                #serialization::PublicState::new(move |event: &#root::model::XmlEvent<'_, '_>, context: &mut #serialization::Context| {
                    #serialization::ElementState::push_event(&mut state, event, context)?
                        .map(|value| <#remote as ::core::convert::TryFrom<Self>>::try_from(value).map_err(#serialization::Error::custom))
                        .transpose()
                })
            }
        }
    };
    Ok(quote! {
        #tokens
        impl #impl_generics #name #ty_generics #where_clause {
            #method
        }
    })
}

pub(super) fn augment_write_element(
    input: &DeriveInput,
    parts: WriteElementParts,
) -> Result<TokenStream, Error> {
    let Some(ctx) = prepare_remote(input)? else {
        return Ok(parts.tokens);
    };
    let WriteElementParts {
        where_predicates,
        append_body,
        write_body,
        tokens,
        ..
    } = parts;
    let RemoteContext {
        remote,
        serialization,
        dom,
        root,
        getters,
    } = ctx;
    let name = &input.ident;
    let vis = &input.vis;
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let where_clause = format_where_clause(&where_predicates);
    let lifetime = crate::delegation::borrow_lifetime(input);
    let module = helper_mod_ident("remote_write_element", name);
    let append_body = access(append_body, &getters);
    let write_body = access(write_body, &getters);
    Ok(quote! {
        #tokens
        mod #module {
            extern crate alloc;
            pub(super) use alloc::string::String;
        }
        impl #impl_generics #name #ty_generics #where_clause {
            #vis fn append_element<#lifetime>(
                __exemel_remote_value: &#remote,
                parent: &#lifetime mut #dom::NodeMut<'_>,
                name: #root::model::XmlName<'_>,
                context: &mut #serialization::Context,
            ) -> ::core::result::Result<#dom::ElementMut<#lifetime>, #serialization::Error> #append_body

            #vis fn write_element(
                __exemel_remote_value: &#remote,
                name: #root::model::XmlName<'_>,
                out: &mut #module::String,
                context: &mut #serialization::Context,
            ) -> ::core::result::Result<(), #serialization::Error> #write_body
        }
    })
}

pub(super) fn augment_write_events(
    input: &DeriveInput,
    parts: WriteEventsParts,
) -> Result<TokenStream, Error> {
    let Some(ctx) = prepare_remote(input)? else {
        return Ok(parts.tokens);
    };
    let WriteEventsParts {
        where_predicates,
        source_name_param,
        source_body,
        tokens,
        ..
    } = parts;
    let RemoteContext {
        remote,
        serialization,
        root,
        getters,
        ..
    } = ctx;
    let name = &input.ident;
    let vis = &input.vis;
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let where_clause = format_where_clause(&where_predicates);
    let lifetime = crate::delegation::borrow_lifetime(input);
    let source_body = access(source_body, &getters);
    Ok(quote! {
        #tokens
        impl #impl_generics #name #ty_generics #where_clause {
            #vis fn element_source<#lifetime>(
                __exemel_remote_value: &#lifetime #remote,
                #source_name_param: #root::model::XmlName<#lifetime>,
            ) -> impl #serialization::EventSource + #lifetime #source_body
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{access, augment_read, augment_write_element};
    use crate::enums::Mode;
    use crate::field_mapping::{ReadParts, WriteElementParts};
    use proc_macro2::TokenStream;
    use proc_macro2::TokenTree;
    use quote::quote;

    #[test]
    fn remote_augmentation_propagates_field_and_container_errors() {
        let bad_field = syn::parse_quote! {
            #[xml(remote = "Remote")]
            struct Local { #[xml(getter)] value: u32 }
        };
        let error = augment_write_element(
            &bad_field,
            WriteElementParts {
                helpers: quote!(),
                where_predicates: Vec::new(),
                append_body: quote!({}),
                write_body: quote!({}),
                field_bodies: None,
                tokens: quote!(),
            },
        )
        .expect_err("invalid field options must return their parse error");
        assert_eq!(error.to_string(), "expected `=`");
    }

    #[test]
    fn remote_access_rewrites_only_value_receivers_and_configured_members() {
        let getters = [
            ("private".to_owned(), syn::parse_quote!(Remote::private)),
            ("0".to_owned(), syn::parse_quote!(Remote::first)),
        ];
        let actual = access(
            quote! {
                self::inspect(self);
                f(self.private, self.visible, other.private);
                (self.0, [self.private], { self }, self: &Remote)
            },
            &getters,
        );
        assert_eq!(
            actual.to_string(),
            quote! {
                self::inspect(__exemel_remote_value);
                f((*Remote::private(__exemel_remote_value)), __exemel_remote_value.visible, other.private);
                ((*Remote::first(__exemel_remote_value)), [(*Remote::private(__exemel_remote_value))], { __exemel_remote_value }, self: &Remote)
            }
            .to_string()
        );
        assert!(access(quote!(), &getters).is_empty());
    }

    #[test]
    fn remote_access_preserves_span_of_rewritten_groups() {
        let input: TokenStream = "prefix [self.private]".parse().expect("valid tokens");
        let getters = [("private".to_owned(), syn::parse_quote!(Remote::private))];
        let span = |tokens: TokenStream| {
            let Some(TokenTree::Group(group)) = tokens.into_iter().nth(1) else {
                unreachable!("expected the bracketed expression");
            };
            (group.span_open().start(), group.span_close().end())
        };
        assert_eq!(span(access(input.clone(), &getters)), span(input));
    }

    #[test]
    fn remote_augmentation_returns_invalid_container_options() {
        let input = syn::parse_quote! {
            #[xml(remote = 7)]
            struct Local { value: u32 }
        };
        let error = augment_read(
            &input,
            Mode::ReadElement,
            ReadParts {
                where_predicates: Vec::new(),
                tokens: quote!(),
            },
        )
        .expect_err("the remote path must be a string");
        assert_eq!(error.to_string(), "expected string literal");
    }
}
