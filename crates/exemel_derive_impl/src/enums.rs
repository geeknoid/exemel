use ahash::AHashSet;
use proc_macro2::{Group, TokenStream, TokenTree};
use quote::{ToTokens, format_ident, quote};
use syn::{Data, DeriveInput, Error, Field, Fields, Ident, Path};

use crate::attrs::{parse_container_attrs, parse_field_attrs};
use crate::container_attrs::ContainerAttrs;
use crate::dom_path::resolve_paths;
use crate::field_mapping::{ReadParts, WriteElementParts, WriteEventsParts};
use crate::field_spec::{
    format_where_clause, helper_mod_ident, ident_xml_name, mapping_where_predicates, opt_str_tokens,
};
use syn::DataStruct;
use syn::Expr;
use syn::GenericArgument;
use syn::GenericParam;
use syn::Lifetime;
use syn::Meta;
use syn::PathArguments;
use syn::ReturnType;
use syn::Type;
use syn::TypeParamBound;
use syn::TypePath;
use syn::punctuated::Punctuated;
use syn::token;

#[derive(Clone, Copy)]
pub(super) enum Mode {
    ReadElement,
    WriteElement,
    ReadEvents,
    WriteEvents,
}

impl Mode {
    fn read(self) -> bool {
        matches!(self, Self::ReadElement | Self::ReadEvents)
    }
    fn label(self) -> &'static str {
        match self {
            Self::ReadElement => "enum_read",
            Self::WriteElement => "enum_write",
            Self::ReadEvents => "enum_events_read",
            Self::WriteEvents => "enum_events_write",
        }
    }
    fn trait_ident(self) -> &'static str {
        match self {
            Self::ReadElement => "FromXmlElement",
            Self::WriteElement => "ToXmlElement",
            Self::ReadEvents => "FromXmlEvents",
            Self::WriteEvents => "ToXmlEvents",
        }
    }
}

fn replace_self_in_path_arguments(args: &mut PathArguments, replacement: &TypePath) {
    match args {
        PathArguments::None => {}
        PathArguments::AngleBracketed(angle) => {
            for arg in &mut angle.args {
                match arg {
                    GenericArgument::Type(ty) => replace_self_in_type(ty, replacement),
                    GenericArgument::AssocType(assoc) => {
                        if let Some(generics) = &mut assoc.generics {
                            for arg in &mut generics.args {
                                if let GenericArgument::Type(ty) = arg {
                                    replace_self_in_type(ty, replacement);
                                }
                            }
                        }
                        replace_self_in_type(&mut assoc.ty, replacement);
                    }
                    GenericArgument::Constraint(constraint) => {
                        replace_self_in_bounds(&mut constraint.bounds, replacement);
                    }
                    _ => {}
                }
            }
        }
        PathArguments::Parenthesized(paren) => {
            for input in &mut paren.inputs {
                replace_self_in_type(&mut input.ty, replacement);
            }
            if let ReturnType::Type(_, output) = &mut paren.output {
                replace_self_in_type(output, replacement);
            }
        }
    }
}

fn replace_self_in_bounds(
    bounds: &mut Punctuated<TypeParamBound, token::Plus>,
    replacement: &TypePath,
) {
    for bound in bounds {
        if let TypeParamBound::Trait(trait_bound) = bound {
            for segment in &mut trait_bound.path.segments {
                replace_self_in_path_arguments(&mut segment.arguments, replacement);
            }
        }
    }
}

fn replace_self_in_type(ty: &mut Type, replacement: &TypePath) {
    match ty {
        Type::Path(type_path) => {
            if let Some(qself) = &mut type_path.qself {
                replace_self_in_type(&mut qself.ty, replacement);
            }
            for segment in &mut type_path.path.segments {
                replace_self_in_path_arguments(&mut segment.arguments, replacement);
            }
            if type_path.qself.is_none()
                && type_path.path.leading_colon.is_none()
                && type_path
                    .path
                    .segments
                    .first()
                    .is_some_and(|seg| seg.ident == "Self" && seg.arguments.is_empty())
            {
                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "segments is non-empty here so len() == 0 is always false, taking the else branch which produces the identical path for len() == 1 when qself is None")]
                let is_single_segment = type_path.path.segments.len() == 1;
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "single-segment fast path avoiding Vec allocation; the else branch produces the identical TypePath for len() == 1 when qself is None")]
                if is_single_segment {
                    *type_path = replacement.clone();
                } else {
                    let rest: Vec<_> = type_path.path.segments.iter().skip(1).cloned().collect();
                    let mut new_path = replacement.path.clone();
                    for seg in rest {
                        new_path.segments.push(seg);
                    }
                    type_path.path = new_path;
                }
            }
        }
        Type::Array(array) => replace_self_in_type(&mut array.elem, replacement),
        Type::FnPtr(fn_ptr) => {
            for input in &mut fn_ptr.inputs {
                replace_self_in_type(&mut input.ty, replacement);
            }
            if let ReturnType::Type(_, output) = &mut fn_ptr.output {
                replace_self_in_type(output, replacement);
            }
        }
        Type::Group(group) => replace_self_in_type(&mut group.elem, replacement),
        Type::ImplTrait(impl_trait) => {
            replace_self_in_bounds(&mut impl_trait.bounds, replacement);
        }
        Type::Paren(paren) => replace_self_in_type(&mut paren.elem, replacement),
        Type::Ptr(ptr) => replace_self_in_type(&mut ptr.elem, replacement),
        Type::Reference(reference) => replace_self_in_type(&mut reference.elem, replacement),
        Type::Slice(slice) => replace_self_in_type(&mut slice.elem, replacement),
        Type::TraitObject(trait_object) => {
            replace_self_in_bounds(&mut trait_object.bounds, replacement);
        }
        Type::Tuple(tuple) => {
            for elem in &mut tuple.elems {
                replace_self_in_type(elem, replacement);
            }
        }
        _ => {}
    }
}

pub(super) fn replace_self_in_fields<'a>(
    fields: impl IntoIterator<Item = &'a mut Field>,
    input: &DeriveInput,
) {
    let name = &input.ident;
    let (_, ty_generics, _) = input.generics.split_for_impl();
    let replacement: TypePath = syn::parse_quote!(#name #ty_generics);
    for field in fields {
        replace_self_in_type(&mut field.ty, &replacement);
    }
}

fn mentions_word(tokens: &TokenStream, word: &str) -> bool {
    tokens
        .to_string()
        .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
        .any(|part| part == word)
}

struct PreparedEnum<'a> {
    input: &'a DeriveInput,
    container: ContainerAttrs,
    serialization: Path,
    dom: Path,
    root: Path,
    support: TokenStream,
    module: Ident,
    content_token: TokenStream,
    root_not_entered: usize,
    constants: TokenStream,
    root_prefix: TokenStream,
    where_predicates: Vec<TokenStream>,
    where_clause: TokenStream,
    source_parameter: Ident,
    borrow_lifetime: Lifetime,
    helpers: TokenStream,
    outer_helpers: TokenStream,
    arms: Vec<TokenStream>,
    append_arms: Vec<TokenStream>,
    states: Vec<TokenStream>,
    starts: Vec<TokenStream>,
    steps: Vec<TokenStream>,
    candidates: Vec<TokenStream>,
    fallback: Option<TokenStream>,
}

fn finish_read(prepared: PreparedEnum<'_>, implementation: &TokenStream) -> ReadParts {
    let PreparedEnum {
        module,
        where_predicates,
        helpers,
        ..
    } = prepared;
    ReadParts {
        where_predicates,
        tokens: quote! {
            #[allow(non_snake_case, non_camel_case_types, unused_imports, reason = "generated enum payloads")]
            const _: () = {
                mod #module {
                    extern crate alloc;
                    pub(super) use alloc::{string::String, vec::Vec};
                }
                #helpers
                #implementation
            };
        },
    }
}

pub(super) fn expand_read_element(input: &DeriveInput) -> Result<Option<ReadParts>, Error> {
    let Some(prepared) = prepare_enum(input, Mode::ReadElement)? else {
        return Ok(None);
    };
    let name = &prepared.input.ident;
    let (impl_generics, ty_generics, _) = prepared.input.generics.split_for_impl();
    let tag = prepared.container.tag.as_deref();
    let content = prepared.container.content.as_deref();
    let child_tag = prepared.container.child_tag;
    let late_tag = prepared.container.late_tag;
    let deny_unknown = prepared.container.deny_unknown;
    let serialization = &prepared.serialization;
    let dom = &prepared.dom;
    let support = &prepared.support;
    let module = &prepared.module;
    let content_token = &prepared.content_token;
    let root_not_entered = prepared.root_not_entered;
    let constants = &prepared.constants;
    let where_clause = &prepared.where_clause;
    let source_parameter = &prepared.source_parameter;
    let arms = &prepared.arms;
    let candidates = &prepared.candidates;
    let unknown_name = if tag.is_some() {
        quote!(discriminator.as_str())
    } else {
        quote!(child.local_name())
    };
    let unknown = prepared.fallback.as_ref().map_or_else(
        || quote!(::core::result::Result::Err(#serialization::Error::UnknownVariant(#module::String::from(#unknown_name)))),
        |value| quote!(::core::result::Result::Ok(#value)),
    );
    let read = if prepared.container.untagged {
        quote! {
            let _buffer = <#serialization::BufferedElement as #serialization::FromXmlElement>::from_xml_element_with_context(elem, context)?;
            let mut failures = #module::Vec::new();
            #(#candidates)*
            ::core::result::Result::Err(#serialization::Error::NoMatchingVariant(failures))
        }
    } else if let Some(tag) = tag {
        quote! {
            if #late_tag { let _buffer = <#serialization::BufferedElement as #serialization::FromXmlElement>::from_xml_element_with_context(elem, context)?; }
            let discriminator = #serialization::derive_support::tagged::dom::discriminator(elem, #tag, #child_tag, #late_tag, context.depth().saturating_add(#root_not_entered), context)?;
            let child = #serialization::derive_support::tagged::dom::payload(elem, #tag, #content_token, #child_tag, #deny_unknown, context)?;
            match (discriminator.as_str(), ::core::option::Option::<&str>::None) { #(#arms)* _ => #unknown }
        }
    } else {
        quote!(#support::read_with_policy(elem, context, #deny_unknown, |child, context| match (child.local_name(), child.namespace_uri()) { #(#arms)* _ => #unknown }))
    };
    let read = if
    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The earlier incompatible-tag validation rejects every content configuration without a tag.")]
    tag.is_some() && content.is_some() {
        quote! {
            context.enter_element()?;
            let result = (|| { #read })();
            context.leave_element();
            result
        }
    } else {
        read
    };
    let implementation = quote! {
        impl #impl_generics #serialization::FromXmlElement for #name #ty_generics #where_clause {
            #constants
            fn from_xml_element_with_context<#source_parameter: #dom::Navigator + ?Sized>(elem: #dom::ElementRef<'_, #source_parameter>, context: &mut #serialization::Context) -> ::core::result::Result<Self, #serialization::Error> {
                #read
            }
        }
    };
    Ok(Some(finish_read(prepared, &implementation)))
}

pub(super) fn expand_read_events(input: &DeriveInput) -> Result<Option<ReadParts>, Error> {
    let Some(prepared) = prepare_enum(input, Mode::ReadEvents)? else {
        return Ok(None);
    };
    let name = &prepared.input.ident;
    let (impl_generics, ty_generics, _) = prepared.input.generics.split_for_impl();
    let tag = prepared.container.tag.as_deref();
    let child_tag = prepared.container.child_tag;
    let late_tag = prepared.container.late_tag;
    let deny_unknown = prepared.container.deny_unknown;
    let serialization = &prepared.serialization;
    let root = &prepared.root;
    let support = &prepared.support;
    let module = &prepared.module;
    let content_token = &prepared.content_token;
    let constants = &prepared.constants;
    let where_clause = &prepared.where_clause;
    let states = &prepared.states;
    let starts = &prepared.starts;
    let steps = &prepared.steps;
    let candidates = &prepared.candidates;
    let unknown_name = if tag.is_some() {
        quote!(__tag)
    } else {
        quote!(expanded.local)
    };
    let unknown = prepared.fallback.as_ref().map_or_else(
        || quote!(return ::core::result::Result::Err(#serialization::Error::UnknownVariant(#module::String::from(#unknown_name)));),
        |value| quote!(__fallback = #support::discard(::core::option::Option::Some(#value)); __fallback_active = true;),
    );
    let signature_tag = tag.map(|_| quote!(__tag: &str,));
    let expanded = tag.is_none().then(|| {
        quote!(let #root::model::EventKind::StartElement { name: expanded, .. } = event.kind() else { return ::core::result::Result::Err(#serialization::Error::mapping("expected enum variant")); };)
    });
    let payload = quote! {
        move |#signature_tag event: &#root::model::XmlEvent<'_, '_>, context: &mut #serialization::Context| {
            if __selected == ::core::primitive::usize::MAX && !__fallback_active {
                #expanded
                #(#starts)* { #unknown }
            }
            match __selected { #(#steps,)* _ => {
                if __fallback_active {
                    #serialization::ElementState::push_event(&mut __fallback, event, context)
                } else { ::core::result::Result::Err(#serialization::Error::mapping("unknown enum variant")) }
            }}
        }
    };
    let state = if prepared.container.untagged {
        quote! {
            let mut capture = <#serialization::BufferedElement as #serialization::FromXmlEvents>::element_state();
            #serialization::PublicState::new(move |event: &#root::model::XmlEvent<'_, '_>, context: &mut #serialization::Context| {
                let ::core::option::Option::Some(buffer) = #serialization::ElementState::push_event(&mut capture, event, context)? else { return ::core::result::Result::Ok(::core::option::Option::None); };
                let mut failures = #module::Vec::new();
                #(#candidates)*
                ::core::result::Result::Err(#serialization::Error::NoMatchingVariant(failures))
            })
        }
    } else if let Some(tag) = tag {
        if late_tag {
            quote!(#serialization::derive_support::tagged::late_state(#tag, #content_token, #deny_unknown, #payload))
        } else {
            quote!(#serialization::derive_support::tagged::state(#tag, #content_token, #child_tag, ::core::option::Option::None, #deny_unknown, #payload))
        }
    } else {
        quote!(#support::state_with_policy(#serialization::PublicState::new(#payload), #deny_unknown))
    };
    let declarations = (!prepared.container.untagged).then(|| {
        quote! {
            #(#states)*
            let mut __fallback = #support::discard::<Self>(::core::option::Option::None);
            let mut __fallback_active = false;
            let mut __selected = ::core::primitive::usize::MAX;
        }
    });
    let implementation = quote! {
        impl #impl_generics #serialization::FromXmlEvents for #name #ty_generics #where_clause {
            #constants
            fn element_state() -> impl #serialization::ElementState<Self> {
                #declarations
                #state
            }
        }
    };
    Ok(Some(finish_read(prepared, &implementation)))
}

pub(super) fn expand_write_element(
    input: &DeriveInput,
) -> Result<Option<WriteElementParts>, Error> {
    let Some(prepared) = prepare_enum(input, Mode::WriteElement)? else {
        return Ok(None);
    };
    let name = &prepared.input.ident;
    let (impl_generics, ty_generics, _) = prepared.input.generics.split_for_impl();
    let PreparedEnum {
        container,
        serialization,
        dom,
        root,
        module,
        constants,
        root_prefix,
        where_predicates,
        where_clause,
        borrow_lifetime,
        outer_helpers,
        arms,
        append_arms,
        ..
    } = prepared;
    let write = if container.tag.is_some() || container.untagged {
        quote!(match self { #(#arms,)* })
    } else {
        quote!(#serialization::derive_support::ordered::dom::write(name, out, context, |out, context| match self { #(#arms,)* }))
    };
    let append = if container.tag.is_some() || container.untagged {
        quote!(match self { #(#append_arms,)* })
    } else {
        quote!(#serialization::derive_support::ordered::dom::append(parent, name, context, |elem, context| match self { #(#append_arms,)* }))
    };
    let write_body = quote!({
        let __outer_name = name;
        #write
    });
    let append_body = quote!({
        let __outer_name = name;
        #append
    });
    let implementation = quote! {
        impl #impl_generics #serialization::ToXmlElement for #name #ty_generics #where_clause {
            #constants
            const ROOT_PREFIX: ::core::option::Option<&'static str> = #root_prefix;
            fn write_xml_element_with_context(&self, name: #root::model::XmlName<'_>, out: &mut #module::String, context: &mut #serialization::Context) -> ::core::result::Result<(), #serialization::Error> #write_body
            fn append_xml_element_with_context<#borrow_lifetime>(&self, parent: &#borrow_lifetime mut #dom::NodeMut<'_>, name: #root::model::XmlName<'_>, context: &mut #serialization::Context) -> ::core::result::Result<#dom::ElementMut<#borrow_lifetime>, #serialization::Error> #append_body
        }
    };
    let helper_block = quote! {
        #outer_helpers
        mod #module {
            extern crate alloc;
            pub(super) use alloc::{string::String, vec::Vec};
        }
    };
    let tokens = quote! {
        #[allow(non_snake_case, non_camel_case_types, unused_imports, reason = "generated enum payloads")]
        const _: () = {
            #helper_block
            #implementation
        };
    };
    Ok(Some(WriteElementParts {
        helpers: helper_block,
        where_predicates,
        append_body,
        write_body,
        field_bodies: None,
        tokens,
    }))
}

pub(super) fn expand_write_events(input: &DeriveInput) -> Result<Option<WriteEventsParts>, Error> {
    let Some(prepared) = prepare_enum(input, Mode::WriteEvents)? else {
        return Ok(None);
    };
    let name = &prepared.input.ident;
    let (impl_generics, ty_generics, _) = prepared.input.generics.split_for_impl();
    let PreparedEnum {
        container,
        serialization,
        root,
        module,
        constants,
        root_prefix,
        where_predicates,
        where_clause,
        borrow_lifetime,
        outer_helpers,
        arms,
        ..
    } = prepared;
    let source = if container.tag.is_some() || container.untagged {
        quote!(match self { #(#arms,)* })
    } else {
        quote!(#serialization::derive_support::ordered::source(name, match self { #(#arms,)* }))
    };
    let source_name_param = format_ident!("name");
    let source_body = quote!({
        let __outer_name = #source_name_param;
        #source
    });
    let implementation = quote! {
        impl #impl_generics #serialization::ToXmlEvents for #name #ty_generics #where_clause {
            #constants
            const ROOT_PREFIX: ::core::option::Option<&'static str> = #root_prefix;
            fn element_source<#borrow_lifetime>(&#borrow_lifetime self, #source_name_param: #root::model::XmlName<#borrow_lifetime>) -> impl #serialization::EventSource + #borrow_lifetime #source_body
        }
    };
    let helper_block = quote! {
        #outer_helpers
        mod #module {
            extern crate alloc;
            pub(super) use alloc::{string::String, vec::Vec};
        }
    };
    let tokens = quote! {
        #[allow(non_snake_case, non_camel_case_types, unused_imports, reason = "generated enum payloads")]
        const _: () = {
            #helper_block
            #implementation
        };
    };
    Ok(Some(WriteEventsParts {
        helpers: helper_block,
        where_predicates,
        source_name_param,
        source_body,
        tokens,
    }))
}

#[cfg(test)]
pub(super) fn expand(input: &DeriveInput, mode: Mode) -> Result<Option<TokenStream>, Error> {
    Ok(match mode {
        Mode::ReadElement => expand_read_element(input)?.map(|parts| parts.tokens),
        Mode::ReadEvents => expand_read_events(input)?.map(|parts| parts.tokens),
        Mode::WriteElement => expand_write_element(input)?.map(|parts| parts.tokens),
        Mode::WriteEvents => expand_write_events(input)?.map(|parts| parts.tokens),
    })
}

fn replace_access(tokens: TokenStream, fields: &[(String, Ident)]) -> TokenStream {
    let tokens: Vec<_> = tokens.into_iter().collect();
    let mut output = TokenStream::new();
    let mut i = 0;
    while i < tokens.len() {
        if i + 2 < tokens.len()
            && matches!(&tokens[i], TokenTree::Ident(ident) if ident == "self")
            && matches!(&tokens[i + 1], TokenTree::Punct(punct) if punct.as_char() == '.')
        {
            let member = tokens[i + 2].to_string();
            let binding = fields
                .iter()
                .find(|(name, _)| name == &member)
                .map(|(_, binding)| binding);
            if let Some(binding) = binding {
                output.extend(quote!((*#binding)));
                // #[gamma::skip(literal.int_to_zero, stmt.delete_assign, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
                i += 3;
                continue;
            }
        }
        output.extend([match &tokens[i] {
            TokenTree::Group(group) => {
                let mut new = Group::new(group.delimiter(), replace_access(group.stream(), fields));
                new.set_span(group.span());
                TokenTree::Group(new)
            }
            token => token.clone(),
        }]);
        // #[gamma::skip(literal.int_decrement, stmt.delete_assign, tag = "outofmem", reason = "Without advancing, the loop copies the same token into the output indefinitely.")]
        i += 1;
    }
    output
}

fn either(source: TokenStream, index: usize, total: usize, support: &TokenStream) -> TokenStream {
    let mut result = if index + 1 < total {
        quote!(#support::Either::Left(#source))
    } else {
        source
    };
    for _ in 0..index {
        result = quote!(#support::Either::Right(#result));
    }
    result
}

#[expect(
    clippy::too_many_lines,
    reason = "variant payload templates share names, patterns, and dispatch"
)]
fn prepare_enum(input: &DeriveInput, mode: Mode) -> Result<Option<PreparedEnum<'_>>, Error> {
    let Data::Enum(data) = &input.data else {
        return Ok(None);
    };
    let container = parse_container_attrs(&input.attrs)?;
    if (container.content.is_some() || container.child_tag) && container.tag.is_none()
        || container.late_tag && !container.child_tag
        || container.untagged && container.tag.is_some()
    {
        return Err(Error::new_spanned(
            input,
            "incompatible enum tag configuration",
        ));
    }
    if container.tag.is_some() && container.tag == container.content {
        return Err(Error::new_spanned(
            input,
            "enum tag and content names must differ",
        ));
    }
    if container.transparent {
        return Err(Error::new_spanned(input, "enums cannot be transparent"));
    }
    if data.variants.is_empty() {
        return Err(Error::new_spanned(
            input,
            "XML enums require at least one variant",
        ));
    }
    let (serialization, dom, root) = resolve_paths(container.crate_path.as_ref());
    let support = quote!(#serialization::derive_support::enum_support);
    let tag = container.tag.as_deref();
    if tag == Some("xmlns") && !container.child_tag {
        return Err(Error::new_spanned(
            input,
            "the unprefixed `xmlns` attribute is reserved for namespace declarations",
        ));
    }
    let content = container.content.as_deref();
    let content_token = opt_str_tokens(content);
    let child_tag = container.child_tag;
    let root_not_entered = usize::from(content.is_none());
    let mut candidates = Vec::new();
    let name = &input.ident;
    let source_parameter = crate::delegation::source_parameter(input);
    let borrow_lifetime = crate::delegation::borrow_lifetime(input);
    let module = helper_mod_ident(mode.label(), name);
    let mut helpers = TokenStream::new();
    let mut outer_helpers = TokenStream::new();
    let mut arms = Vec::new();
    let mut append_arms = Vec::new();
    let mut states = Vec::new();
    let mut starts = Vec::new();
    let mut steps = Vec::new();
    let mut bounds = Vec::new();
    let mut needs_static = false;
    let mut seen = AHashSet::new();
    let mut fallback = None;
    for (index, variant) in data.variants.iter().enumerate() {
        let variant_name = &variant.ident;
        let mut attrs = variant.attrs.clone();
        let mut other = false;
        for attr in &mut attrs {
            if attr.path().is_ident("xml") {
                let mut kept = Vec::<Meta>::new();
                attr.parse_nested_meta(|meta| {
                    if meta.path.is_ident("other") {
                        other = true;
                        return Ok(());
                    }
                    let path = &meta.path;
                    let rest = if meta.input.peek(syn::Token![=]) {
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The immediately preceding peek equals succeeds on the same unmodified parse buffer.")]
                        let _: syn::Token![=] = meta.input.parse()?;
                        let expr: Expr = meta.input.parse()?;
                        quote!(= #expr)
                    } else if meta.input.peek(token::Paren) {
                        let content;
                        syn::parenthesized!(content in meta.input);
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Parsing TokenStream consumes arbitrary existing balanced token trees without a grammar error; the parenthesized buffer is already valid token storage.")]
                        let tokens: TokenStream = content.parse()?;
                        quote!((#tokens))
                    } else {
                        quote!()
                    };
                    kept.push(syn::parse2(quote!(#path #rest))?);
                    Ok(())
                })?;
                *attr = syn::parse_quote!(#[xml(#(#kept),*)]);
            }
        }
        let attrs = parse_field_attrs(&attrs)?;
        if other {
            if !matches!(variant.fields, Fields::Unit) || fallback.is_some() {
                return Err(Error::new_spanned(
                    variant,
                    "exactly one unit variant may use xml(other)",
                ));
            }
            if !attrs.skip_read {
                fallback = Some(quote!(Self::#variant_name));
            }
        }
        let local = (if mode.read() {
            attrs.read_name
        } else {
            attrs.write_name
        })
        .or(attrs.rename)
        .unwrap_or_else(|| {
            container.rename_all.as_ref().map_or_else(
                || variant_name.to_string().trim_start_matches("r#").to_owned(),
                |rule| {
                    crate::naming::rename(&variant_name.to_string(), rule)
                        .expect("validated convention")
                },
            )
        });
        let ns = opt_str_tokens(attrs.namespace.as_deref());
        let prefix = opt_str_tokens(attrs.prefix.as_deref());
        let mut locals = vec![local.clone()];
        if mode.read() {
            locals.extend(attrs.aliases);
        }
        for local in &locals {
            if !seen.insert((local.clone(), attrs.namespace.clone())) {
                return Err(Error::new_spanned(
                    variant,
                    "duplicate XML variant name or alias",
                ));
            }
        }
        let skipped = if mode.read() {
            attrs.skip_read
        } else {
            attrs.skip_write
        };
        if container.untagged
            && (attrs.non_replayable
                || variant.fields.iter().any(|field| {
                    parse_field_attrs(&field.attrs).is_ok_and(|attrs| attrs.non_replayable)
                }))
        {
            return Err(Error::new_spanned(
                variant,
                "untagged variants cannot use non-replayable adapters",
            ));
        }
        if tag.is_some() && content.is_none() {
            if child_tag && !matches!(variant.fields, Fields::Named(_) | Fields::Unit) {
                return Err(Error::new_spanned(
                    variant,
                    "internal child tags require named or unit payloads; use adjacent content for other shapes",
                ));
            }
            for field in &variant.fields {
                let field_attrs = parse_field_attrs(&field.attrs)?;
                let local = (if mode.read() {
                    field_attrs.read_name.as_ref()
                } else {
                    field_attrs.write_name.as_ref()
                })
                .or(field_attrs.rename.as_ref())
                .cloned()
                .or_else(|| field.ident.as_ref().map(ident_xml_name));
                if field_attrs.namespace.is_none()
                    && (local.as_deref() == tag
                        || (mode.read()
                            && field_attrs
                                .aliases
                                .iter()
                                .any(|alias| Some(alias.as_str()) == tag)))
                    && field_attrs.attribute != child_tag
                {
                    return Err(Error::new_spanned(
                        field,
                        "enum tag collides with payload field",
                    ));
                }
            }
        }
        let members: Vec<_> = variant
            .fields
            .iter()
            .enumerate()
            .map(|(i, f)| {
                f.ident
                    .clone()
                    .unwrap_or_else(|| format_ident!("__value_{i}"))
            })
            .collect();
        let bindings: Vec<_> = members
            .iter()
            .enumerate()
            .map(|(i, _)| format_ident!("__exemel_variant_{index}_field_{i}"))
            .collect();
        let access_bindings: Vec<_> = variant
            .fields
            .iter()
            .enumerate()
            .zip(&bindings)
            .map(|((i, field), binding)| {
                (
                    field
                        .ident
                        .as_ref()
                        .map_or_else(|| i.to_string(), ToString::to_string),
                    binding.clone(),
                )
            })
            .collect();
        let pattern = match &variant.fields {
            Fields::Unit => quote!(Self::#variant_name),
            Fields::Named(_) => quote!(Self::#variant_name { #(#members: #bindings),* }),
            Fields::Unnamed(_) => quote!(Self::#variant_name(#(#bindings),*)),
        };
        if skipped {
            let pattern = match &variant.fields {
                Fields::Unit => quote!(Self::#variant_name),
                Fields::Named(_) => quote!(Self::#variant_name { .. }),
                Fields::Unnamed(_) => quote!(Self::#variant_name(..)),
            };
            let error =
                quote!(#serialization::Error::mapping("skipped enum variant").at_variant(#local));
            if mode.read() {
                let tag_locals: Vec<_> = locals
                    .iter()
                    .map(|name| {
                        attrs
                            .namespace
                            .as_ref()
                            .map_or_else(|| name.clone(), |ns| format!("{{{ns}}}{name}"))
                    })
                    .collect();
                if tag.is_some() {
                    arms.push(quote!((#(#tag_locals)|*, ::core::option::Option::None) => ::core::result::Result::Err(#error),));
                    starts.push(quote!(if #(__tag == #tag_locals)||* { return ::core::result::Result::Err(#error); } else));
                } else {
                    arms.push(quote!((#(#locals)|*, #ns) => ::core::result::Result::Err(#error),));
                    starts.push(quote!(if #(#serialization::derive_support::borrowed_events::matches_name(expanded, #ns, #locals))||* { return ::core::result::Result::Err(#error); } else));
                }
            } else if matches!(mode, Mode::WriteElement) {
                arms.push(quote!(#pattern => ::core::result::Result::Err(#error)));
                append_arms.push(quote!(#pattern => ::core::result::Result::Err(#error)));
            } else {
                let source = quote!(#serialization::PublicSource::new(move |_: &mut #serialization::EventContext<'_>| -> ::core::result::Result<::core::option::Option<#serialization::GeneratedEvent>,#serialization::Error> {
                    ::core::result::Result::Err(#error)
                }));
                let source = either(source, index, data.variants.len(), &support);
                arms.push(quote!(#pattern => #source));
            }
            continue;
        }
        let payload_name = format_ident!("__ExemelPayload_{}_{}", module, index);
        let mut payload: DeriveInput = syn::parse_quote!(struct #payload_name;);
        payload.generics = input.generics.clone();
        let mut payload_fields = variant.fields.clone();
        replace_self_in_fields(&mut payload_fields, input);
        let field_types = payload_fields.iter().map(|field| &field.ty);
        let field_tokens = quote!(#(#field_types)*).to_string();
        let is_recursive = field_tokens
            .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
            .any(|word| input.ident == word);
        payload.generics.params = payload
            .generics
            .params
            .into_iter()
            .filter(|param| {
                let ident = match param {
                    GenericParam::Type(p) => &p.ident,
                    GenericParam::Const(p) => &p.ident,
                    GenericParam::Lifetime(p) => &p.lifetime.ident,
                };
                field_tokens
                    .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                    .any(|part| ident == part)
            })
            .collect();
        let removed_names: Vec<_> = input
            .generics
            .params
            .iter()
            .filter_map(|parameter| {
                let ident = match parameter {
                    GenericParam::Type(p) => &p.ident,
                    GenericParam::Const(p) => &p.ident,
                    GenericParam::Lifetime(p) => &p.lifetime.ident,
                };
                (!field_tokens
                    .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                    .any(|word| ident == word))
                .then(|| ident.to_string())
            })
            .collect();
        for parameter in &mut payload.generics.params {
            if let GenericParam::Type(parameter) = parameter {
                parameter.bounds = parameter
                    .bounds
                    .clone()
                    .into_iter()
                    .filter(|bound| {
                        !bound
                            .to_token_stream()
                            .to_string()
                            .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                            .any(|word| removed_names.iter().any(|name| name == word))
                    })
                    .collect();
            }
        }
        if let Some(clause) = &mut payload.generics.where_clause {
            clause.predicates = clause
                .predicates
                .clone()
                .into_iter()
                .filter(|predicate| {
                    let tokens = predicate.to_token_stream().to_string();
                    !tokens
                        .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                        .any(|word| removed_names.iter().any(|name| name == word))
                })
                .collect();
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "syn renders an empty WhereClause as no tokens; retaining Some(empty) cannot change payload analysis or output.")]
            clause.predicates.is_empty() {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "syn renders an empty WhereClause as no tokens; retaining Some(empty) cannot change payload analysis or output.")]
                payload.generics.where_clause = None;
            }
        }
        if mode.read()
            && content.is_none()
            && let Some(tag) = tag
            && let Fields::Named(fields) = &mut payload_fields
        {
            let mut discriminator = format_ident!("__exemel_discriminator");
            // #[gamma::skip(cond.negate, relational.eq_to_ne, tag = "timeout", reason = "This mutation exceeds the test time limit.")]
            while fields
                .named
                .iter()
                .any(|field| field.ident.as_ref() == Some(&discriminator))
            {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "A field name collision must produce a new discriminator before the next comparison.")]
                discriminator = format_ident!("{discriminator}_");
            }
            let attribute = if child_tag {
                quote!(nested,)
            } else {
                quote!(attribute,)
            };
            fields.named.push(syn::parse_quote!(#[xml(#attribute rename = #tag)] #discriminator: ::core::option::Option<#module::String>));
        }
        payload.data = Data::Struct(DataStruct {
            struct_token: token::Struct::default(),
            fields: payload_fields.clone(),
            semi_token:
                // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Payload DataStruct is analyzed for fields but never rendered; explicit definition templates supply their own semicolons.")]
                Some(token::Semi::default()),
        });
        if let Some(path) = &container.crate_path {
            let path = path.to_token_stream().to_string();
            payload.attrs.push(syn::parse_quote!(#[xml(crate = #path)]));
        }
        if container.deny_unknown
            && !matches!(&variant.fields, Fields::Unnamed(fields) if fields.unnamed.len() == 1)
        {
            payload.attrs.push(syn::parse_quote!(#[xml(deny_unknown)]));
        }
        let (payload_impl, payload_ty, payload_where) = payload.generics.split_for_impl();
        let payload_path = if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Write modes never emit helper_type or value_pattern; they inline payload method bodies and collect bounds from the payload generator instead.")]
        mode.read() {
            quote!(#payload_name)
        } else {
            quote!(#module::#payload_name)
        };
        let helper_type = quote!(#payload_path #payload_ty);
        let value_pattern = match &variant.fields {
            Fields::Unit => quote!(#payload_path),
            Fields::Named(_) => quote!(#payload_path { #(#members: #bindings,)* .. }),
            Fields::Unnamed(_) => quote!(#payload_path(#(#bindings),*)),
        };
        let construct = pattern.clone();
        let mut struct_fields = payload_fields;
        for field in &mut struct_fields {
            field.attrs.retain(|attr| !attr.path().is_ident("xml"));
        }
        let definition = match &variant.fields {
            Fields::Unit => quote!(struct #payload_name;),
            Fields::Named(_) => {
                quote!(struct #payload_name #payload_impl #payload_where #struct_fields)
            }
            Fields::Unnamed(_) => {
                quote!(struct #payload_name #payload_impl #struct_fields #payload_where;)
            }
        };
        if mode.read() {
            let (trait_name, parts) = if matches!(mode, Mode::ReadElement) {
                (
                    quote!(#serialization::FromXmlElement),
                    crate::from_xml::expand_from_xml_parts(&payload)?,
                )
            } else {
                (
                    quote!(#serialization::FromXmlEvents),
                    crate::from_xml_events::expand_parts(&payload)?,
                )
            };
            if input.generics.type_params().next().is_some() {
                if is_recursive {
                    let enum_word = input.ident.to_string();
                    let trait_word = mode.trait_ident();
                    for predicate in parts.where_predicates {
                        if mentions_word(&predicate, &enum_word)
                            && mentions_word(&predicate, trait_word)
                        {
                            if matches!(mode, Mode::ReadEvents) && mentions_word(&predicate, "Box")
                            {
                                needs_static = true;
                            }
                        } else {
                            bounds.push(predicate);
                        }
                    }
                } else {
                    bounds.push(quote!(#helper_type: #trait_name));
                }
            }
            let implementation = parts.tokens;
            helpers.extend(quote!(#definition #implementation));
            let decode = if let Some(tag) = tag
                && content.is_none()
                && matches!(variant.fields, Fields::Unit)
            {
                quote!(#serialization::derive_support::tagged::dom::unit(child, #tag, #child_tag, context).map(|()| #construct))
            } else {
                let read = if let Some(tag) = tag
                    && content.is_none()
                    && matches!(variant.fields, Fields::Unnamed(_))
                {
                    quote!(#serialization::derive_support::tagged::dom::read_unnamed::<#helper_type>(child, #tag, context))
                } else {
                    quote!(<#helper_type as #trait_name>::from_xml_element_with_context(child, context))
                };
                quote!(#read.map(|#value_pattern| #construct).map_err(|error| error.at_variant(#local)))
            };
            let tag_locals: Vec<_> = locals
                .iter()
                .map(|name| {
                    attrs
                        .namespace
                        .as_ref()
                        .map_or_else(|| name.clone(), |ns| format!("{{{ns}}}{name}"))
                })
                .collect();
            if tag.is_some() {
                arms.push(quote!((#(#tag_locals)|*, ::core::option::Option::None) => #decode,));
            } else {
                arms.push(quote!((#(#locals)|*, #ns) => #decode,));
            }
            candidates.push(if matches!(mode, Mode::ReadElement) {
                quote! {
                    context.variant_trial()?;
                    match <#helper_type as #trait_name>::from_xml_element_with_context(elem, context) {
                        ::core::result::Result::Ok(#value_pattern) => return ::core::result::Result::Ok(#construct),
                        ::core::result::Result::Err(error) => {
                            if error.category() == #root::ErrorCategory::ResourceLimit { return ::core::result::Result::Err(error); }
                            #serialization::Context::retain_variant_failure(&mut failures, error.at_variant(#local));
                        }
                    }
                }
            } else {
                quote! {
                    context.variant_trial()?;
                    match buffer.decode_with_context::<#helper_type>(context) {
                        ::core::result::Result::Ok(#value_pattern) => return ::core::result::Result::Ok(::core::option::Option::Some(#construct)),
                        ::core::result::Result::Err(error) => {
                            if error.category() == #root::ErrorCategory::ResourceLimit { return ::core::result::Result::Err(error); }
                            #serialization::Context::retain_variant_failure(&mut failures, error.at_variant(#local));
                        }
                    }
                }
            });
            let state = format_ident!("__state_{index}");
            states.push(quote!(let mut #state = ::core::option::Option::None;));
            let begin = quote!(#state = ::core::option::Option::Some(<#helper_type as #trait_name>::element_state()););
            let predicate = if tag.is_some() {
                quote!(#(__tag == #tag_locals)||*)
            } else {
                quote!(#(#serialization::derive_support::borrowed_events::matches_name(expanded, #ns, #locals))||*)
            };
            starts.push(quote!(if #predicate {
                #begin
                __selected = #index;
            } else));
            steps.push(quote!(#index => {
                let state = #state.as_mut().ok_or_else(|| #serialization::Error::mapping("missing enum state"))?;
                #serialization::ElementState::push_event(state, event, context)
                    .map(|value| value.map(|#value_pattern| #construct))
                    .map_err(|error| error.at_variant(#local))
            }));
        } else {
            let selected_name = if container.untagged || (tag.is_some() && content.is_none()) {
                quote!(__outer_name)
            } else if let Some(content) = content {
                quote!(#root::model::XmlName::new(#content))
            } else {
                quote!(#root::model::XmlName { local: #local, namespace: #ns, prefix: #prefix })
            };
            let tag_value = attrs
                .namespace
                .as_ref()
                .map_or_else(|| local.clone(), |ns| format!("{{{ns}}}{local}"));
            if matches!(mode, Mode::WriteElement) {
                let parts = crate::to_xml::expand_to_xml_parts(&payload)?;
                outer_helpers.extend(parts.helpers);
                let enum_word = input.ident.to_string();
                let trait_word = mode.trait_ident();
                for predicate in parts.where_predicates {
                    if !(mentions_word(&predicate, &enum_word)
                        && mentions_word(&predicate, trait_word))
                    {
                        bounds.push(predicate);
                    }
                }
                let write = replace_access(parts.write_body, &access_bindings);
                let append = replace_access(parts.append_body, &access_bindings);
                let plain_write = quote! {
                    let name = #selected_name;
                    (|| #write)().map_err(|error: #serialization::Error| error.at_variant(#local))
                };
                let write = if let Some(tag) = tag {
                    let payload = if content.is_some() {
                        quote!(#serialization::derive_support::ordered::dom::write(__outer_name, out, context, |out, context| { #plain_write }))
                    } else {
                        quote!({ #plain_write })
                    };
                    quote!(#serialization::derive_support::tagged::dom::write(__outer_name, out, #tag, #tag_value, #child_tag, context, |out, context| #payload))
                } else {
                    plain_write
                };
                arms.push(quote!(#pattern => { #write }));
                let plain_append = quote! {
                    let name = #selected_name;
                    let parent = &mut elem.as_node_mut();
                    let result = #append;
                    result.map(|_| ()).map_err(|error: #serialization::Error| error.at_variant(#local))
                };
                let append = if let Some(tag) = tag {
                    let payload = if content.is_some() {
                        quote!(#serialization::derive_support::ordered::dom::append(parent, __outer_name, context, |elem, context| { #plain_append }))
                    } else {
                        quote!({ let name = __outer_name; #append })
                    };
                    quote! {
                        let result: ::core::result::Result<_, #serialization::Error> = #payload;
                        let mut elem = result?;
                        #serialization::derive_support::tagged::dom::mark(&mut elem, #tag, #tag_value, #child_tag, context)?;
                        ::core::result::Result::Ok(elem)
                    }
                } else if container.untagged {
                    quote!({ let name = __outer_name; #append })
                } else {
                    plain_append
                };
                append_arms.push(quote!(#pattern => { #append }));
            } else {
                let parts = crate::to_xml_events::expand_parts(&payload)?;
                outer_helpers.extend(parts.helpers);
                let enum_word = input.ident.to_string();
                let trait_word = mode.trait_ident();
                for predicate in parts.where_predicates {
                    if !(mentions_word(&predicate, &enum_word)
                        && mentions_word(&predicate, trait_word))
                    {
                        bounds.push(predicate);
                    }
                }
                let source_name_param = parts.source_name_param;
                let write = replace_access(parts.source_body, &access_bindings);
                let source = quote!({
                    let #source_name_param = #selected_name;
                    let mut source = #write;
                    #serialization::PublicSource::new(move |__events: &mut #serialization::EventContext<'_>| {
                        #serialization::EventSource::next_event(&mut source, __events)
                            .map_err(|error| error.at_variant(#local))
                    })
                });
                let source = if let Some(tag) = tag {
                    let source = if content.is_some() {
                        quote!(#serialization::derive_support::ordered::source(__outer_name, #source))
                    } else {
                        source
                    };
                    quote!(#serialization::derive_support::tagged::source(#source, #tag, #tag_value, #child_tag))
                } else {
                    source
                };
                let source = either(source, index, data.variants.len(), &support);
                arms.push(quote!(#pattern => #source));
            }
        }
    }
    let (_, ty_generics, _) = input.generics.split_for_impl();
    if needs_static {
        bounds.push(quote!(#name #ty_generics: 'static));
    }
    let where_predicates = mapping_where_predicates(input, &bounds, mode.read());
    let where_clause = format_where_clause(&where_predicates);
    let root_local = opt_str_tokens(
        (if mode.read() {
            &container.read_name
        } else {
            &container.write_name
        })
        .as_deref()
        .or(container.rename.as_deref()),
    );
    let root_ns = opt_str_tokens(container.namespace.as_deref());
    let root_prefix = opt_str_tokens(container.prefix.as_deref());
    let constants = quote!(const ROOT_LOCAL: ::core::option::Option<&'static str> = #root_local; const ROOT_NAMESPACE: ::core::option::Option<&'static str> = #root_ns;);
    Ok(Some(PreparedEnum {
        input,
        container,
        serialization,
        dom,
        root,
        support,
        module,
        content_token,
        root_not_entered,
        constants,
        root_prefix,
        where_predicates,
        where_clause,
        source_parameter,
        borrow_lifetime,
        helpers,
        outer_helpers,
        arms,
        append_arms,
        states,
        starts,
        steps,
        candidates,
        fallback,
    }))
}

#[cfg(test)]
mod tests {
    use super::{Mode, either, replace_access};
    use proc_macro2::TokenStream;
    use proc_macro2::TokenTree;
    use quote::quote;
    use syn::DeriveInput;

    fn read(input: &DeriveInput) -> String {
        super::expand(input, Mode::ReadElement)
            .expect("valid enum mapping")
            .expect("enum input")
            .to_string()
    }

    #[test]
    fn write_enum_expands_payloads_into_isolated_const_block_without_leaking_helpers() {
        let input: DeriveInput = syn::parse_quote! {
            enum Choice {
                Value { field: u32 },
            }
        };
        for mode in [Mode::WriteElement, Mode::WriteEvents] {
            let expanded = super::expand(&input, mode)
                .expect("valid enum write mapping")
                .expect("enum input")
                .to_string();
            assert!(
                expanded.contains("const _ : () ="),
                "write enum must isolate helper modules: {expanded}"
            );
            assert!(
                !expanded.contains("use super :: *"),
                "write enum must not emit unused wildcard super imports: {expanded}"
            );
        }
    }

    #[test]
    fn a_read_skipped_fallback_reports_unknown_variants() {
        let skipped = read(&syn::parse_quote! {
            enum Choice { Known, #[xml(other, skip_read)] Unknown }
        });
        let fallback = read(&syn::parse_quote! {
            enum Choice { Known, #[xml(other)] Unknown }
        });
        assert!(skipped.contains("UnknownVariant"), "{skipped}");
        assert!(!fallback.contains("UnknownVariant"), "{fallback}");

        let replacement: syn::TypePath = syn::parse_quote!(Choice);
        let mut trait_fn: syn::Type = syn::parse_quote!(dyn Fn(Self));
        super::replace_self_in_type(&mut trait_fn, &replacement);
        assert_eq!(quote!(#trait_fn).to_string(), "dyn Fn (Choice)");
        let mut fn_ptr: syn::Type = syn::parse_quote!(fn(Self));
        super::replace_self_in_type(&mut fn_ptr, &replacement);
        assert_eq!(quote!(#fn_ptr).to_string(), "fn (Choice)");
    }

    #[test]
    fn malformed_enum_attributes_keep_their_parse_errors() {
        for (input, message) in [
            (
                quote!(
                    #[xml(tag)]
                    enum Choice {
                        Value,
                    }
                ),
                "expected `=`",
            ),
            (
                quote!(
                    enum Choice {
                        #[xml(rename =)]
                        Value,
                    }
                ),
                "expected an expression",
            ),
            (
                quote!(
                    enum Choice {
                        #[xml(rename(read))]
                        Value,
                    }
                ),
                "expected `=`",
            ),
            (
                quote!(
                    enum Choice {
                        #[xml(type = "x")]
                        Value,
                    }
                ),
                "expected identifier",
            ),
            (
                quote!(
                    #[xml(tag = "kind")]
                    enum Choice {
                        Value {
                            #[xml(attribute, alias = "bad name")]
                            value: String,
                        },
                    }
                ),
                "not a valid XML local name",
            ),
        ] {
            let input = syn::parse2(input).expect("attributes are syntactically valid tokens");
            let error = super::expand(&input, Mode::ReadElement)
                .expect_err("invalid XML options must fail expansion");
            assert!(error.to_string().contains(message), "{error}");
        }
    }

    #[test]
    fn enum_payload_replay_checks_every_field_without_rejecting_tagged_variants() {
        let untagged = syn::parse_quote! {
            #[xml(untagged)]
            enum Choice {
                Value { first: String, #[xml(non_replayable)] second: u32 },
            }
        };
        let error = super::expand(&untagged, Mode::ReadEvents)
            .expect_err("one non-replayable field is enough to reject an untagged variant");
        assert_eq!(
            error.to_string(),
            "untagged variants cannot use non-replayable adapters"
        );
        let tagged = syn::parse_quote! {
            #[xml(tag = "kind", content = "payload")]
            enum Choice {
                Value { first: String, #[xml(non_replayable)] second: u32 },
            }
        };
        let output = super::expand(&tagged, Mode::ReadEvents)
            .expect("tagged variants never need replay")
            .expect("enum input");
        assert!(output.to_string().contains("tagged :: state"));
    }

    #[test]
    fn payload_where_clauses_keep_predicates_for_used_parameters() {
        let expanded = read(&syn::parse_quote! {
            enum Choice<T_item: Into<U_item> + Clone, U_item, V_item>
            where
                T_item: Send,
                T_item: From<V_item>,
                U_item: Copy,
                V_item: Sync,
            {
                Value(Option<T_item>),
                Other(U_item),
                Third(V_item),
            }
        });
        assert!(
            expanded.contains("_0 < T_item : Clone > (Option < T_item >) where T_item : Send ;"),
            "{expanded}"
        );
        assert!(
            expanded.contains("_1 < U_item > (U_item) where U_item : Copy"),
            "{expanded}"
        );
        assert!(
            expanded.contains("_2 < V_item > (V_item) where V_item : Sync"),
            "{expanded}"
        );
    }

    #[test]
    fn payload_access_replacement_is_recursive_and_preserves_unbound_members() {
        let tokens = replace_access(
            quote!({
                call(self.value, [self.0, self.other]);
                self
            }),
            &[
                (String::from("value"), syn::parse_quote!(named)),
                (String::from("0"), syn::parse_quote!(positional)),
            ],
        );
        assert_eq!(
            tokens.to_string(),
            quote!({
                call((*named), [(*positional), self.other]);
                self
            })
            .to_string()
        );
    }

    #[test]
    fn payload_access_requires_a_complete_self_member_expression() {
        let fields = [(String::from("field"), syn::parse_quote!(binding))];
        for (input, expected) in [
            (quote!(self.field), quote!((*binding))),
            (
                quote!(first; second; third; self.field),
                quote!(first; second; third; (*binding)),
            ),
            (quote!(other.field), quote!(other.field)),
            (quote!(self + field), quote!(self + field)),
            (quote!(self), quote!(self)),
            (quote!(self.), quote!(self.)),
        ] {
            assert_eq!(
                replace_access(input, &fields).to_string(),
                expected.to_string()
            );
        }
    }

    #[test]
    fn payload_access_rewrite_preserves_delimiter_spans() {
        let input: TokenStream = "prefix (self.field)".parse().expect("valid tokens");
        let output = replace_access(
            input.clone(),
            &[(String::from("field"), syn::parse_quote!(binding))],
        );
        let span = |tokens: TokenStream| {
            let Some(TokenTree::Group(group)) = tokens.into_iter().nth(1) else {
                unreachable!("expected the parenthesized expression");
            };
            (group.span_open().start(), group.span_close().end())
        };
        assert_eq!(span(output), span(input));
    }

    #[test]
    fn payload_helpers_strip_xml_options_but_keep_other_field_attributes() {
        let expanded = read(&syn::parse_quote! {
            enum Choice {
                Payload {
                    #[allow(dead_code)]
                    #[xml(rename = "value")]
                    field: u32,
                },
            }
        });
        assert!(expanded.contains("# [allow (dead_code)]"), "{expanded}");
        assert!(!expanded.contains("# [xml"), "{expanded}");
    }

    #[test]
    fn event_sources_use_distinct_nested_alternatives() {
        let support = quote!(support);
        for (index, expected) in [
            (0, quote!(support::Either::Left(source))),
            (
                1,
                quote!(support::Either::Right(support::Either::Left(source))),
            ),
            (
                2,
                quote!(support::Either::Right(support::Either::Right(source))),
            ),
        ] {
            assert_eq!(
                either(quote!(source), index, 3, &support).to_string(),
                expected.to_string()
            );
        }
    }

    #[test]
    fn replace_self_rewrites_every_supported_type_form() {
        use super::{replace_self_in_type, token};
        use quote::ToTokens as _;
        use syn::{Type, TypeGroup, TypePath};

        let replacement: TypePath = syn::parse_quote!(Tree<T>);
        let rewrite = |mut ty: Type| {
            replace_self_in_type(&mut ty, &replacement);
            ty.to_token_stream().to_string()
        };

        for (input, expected) in [
            (
                syn::parse_quote!(Foo<Item = Self>),
                syn::parse_quote!(Foo<Item = Tree<T>>),
            ),
            (
                syn::parse_quote!(Foo<Item<'a, Self> = Self>),
                syn::parse_quote!(Foo<Item<'a, Tree<T>> = Tree<T>>),
            ),
            (
                syn::parse_quote!(Foo<Item: Trait<Self> + 'static>),
                syn::parse_quote!(Foo<Item: Trait<Tree<T>> + 'static>),
            ),
            (
                syn::parse_quote!(dyn Fn(Self) -> Self),
                syn::parse_quote!(dyn Fn(Tree<T>) -> Tree<T>),
            ),
            (
                syn::parse_quote!(<Self as Trait>::Assoc),
                syn::parse_quote!(<Tree<T> as Trait>::Assoc),
            ),
            (
                syn::parse_quote!(<Foo as Self>::Assoc),
                syn::parse_quote!(<Foo as Self>::Assoc),
            ),
            (
                syn::parse_quote!(Self::Assoc),
                syn::parse_quote!(Tree<T>::Assoc),
            ),
            (
                syn::parse_quote!(fn(Self) -> Self),
                syn::parse_quote!(fn(Tree<T>) -> Tree<T>),
            ),
            (
                Type::Group(TypeGroup {
                    attrs: Vec::new(),
                    group_token: token::Group::default(),
                    elem: Box::new(syn::parse_quote!(Self)),
                }),
                Type::Group(TypeGroup {
                    attrs: Vec::new(),
                    group_token: token::Group::default(),
                    elem: Box::new(syn::parse_quote!(Tree<T>)),
                }),
            ),
            (
                syn::parse_quote!(impl Trait<Self>),
                syn::parse_quote!(impl Trait<Tree<T>>),
            ),
            (syn::parse_quote!((Self)), syn::parse_quote!((Tree<T>))),
            (
                syn::parse_quote!(*const Self),
                syn::parse_quote!(*const Tree<T>),
            ),
            (syn::parse_quote!([Self]), syn::parse_quote!([Tree<T>])),
            (
                syn::parse_quote!([Self; 2]),
                syn::parse_quote!([Tree<T>; 2]),
            ),
            (syn::parse_quote!(&'a Self), syn::parse_quote!(&'a Tree<T>)),
            (
                syn::parse_quote!(<Foo>::Self),
                syn::parse_quote!(<Foo>::Self),
            ),
            (syn::parse_quote!(::Self), syn::parse_quote!(::Self)),
            (syn::parse_quote!(Self<u8>), syn::parse_quote!(Self<u8>)),
            (
                syn::parse_quote!((Self, u32)),
                syn::parse_quote!((Tree<T>, u32)),
            ),
            (syn::parse_quote!(!), syn::parse_quote!(!)),
        ] {
            let expected: Type = expected;
            assert_eq!(rewrite(input), expected.to_token_stream().to_string());
        }
    }

    #[test]
    fn mentions_word_treats_underscores_as_identifier_characters() {
        assert!(super::mentions_word(
            &quote!(Tree_Node<T>: FromXmlElement),
            "Tree_Node"
        ));
        assert!(!super::mentions_word(
            &quote!(Tree_Node<T>: FromXmlElement),
            "Tree"
        ));
        assert!(!super::mentions_word(
            &quote!(Tree_Node<T>: FromXmlElement),
            "Node"
        ));
    }

    #[test]
    fn xmlns_child_tag_is_allowed() {
        let input: syn::DeriveInput = syn::parse_quote! {
            #[xml(tag = "xmlns", tag_child)]
            enum Choice {
                Unit,
            }
        };
        let output = super::expand(&input, Mode::ReadElement)
            .expect("child element named xmlns is allowed")
            .expect("enum input");
        assert!(output.to_string().contains("\"xmlns\""), "{output}");
    }

    #[test]
    fn recursive_generic_enum_filters_only_self_trait_bounds_across_all_modes() {
        let input: syn::DeriveInput = syn::parse_quote! {
            enum Generic_Tree<T> {
                Leaf(T),
                Branch {
                    child: Child<T>,
                    #[xml(scalar)]
                    summary: Wrapper<Self>,
                    next: Box<Self>,
                },
            }
        };
        for (mode, elem_trait, value_trait, expect_static) in [
            (Mode::ReadElement, "FromXmlElement", "FromXmlValue", false),
            (Mode::ReadEvents, "FromXmlEvents", "FromXmlValue", true),
            (Mode::WriteElement, "ToXmlElement", "ToXmlValue", false),
            (Mode::WriteEvents, "ToXmlEvents", "ToXmlValue", false),
        ] {
            let prepared = super::prepare_enum(&input, mode)
                .expect("generic recursive enum prepares")
                .expect("enum input");
            let predicates: Vec<String> = prepared
                .where_predicates
                .iter()
                .map(ToString::to_string)
                .collect();
            let child_bound = format!("Child < T > : :: exemel :: serialization :: {elem_trait}");
            let summary_bound = format!(
                "Wrapper < Generic_Tree < T > > : :: exemel :: serialization :: {value_trait}"
            );
            let recursive_bound =
                format!("Box < Generic_Tree < T > > : :: exemel :: serialization :: {elem_trait}");
            let static_bound = "Generic_Tree < T > : 'static";

            let mode_label = mode.label();
            assert!(
                predicates.contains(&child_bound),
                "mode {mode_label} missing {child_bound} in {predicates:?}"
            );
            assert!(
                predicates.contains(&summary_bound),
                "mode {mode_label} missing {summary_bound} in {predicates:?}"
            );
            assert!(
                !predicates.contains(&recursive_bound),
                "mode {mode_label} unexpectedly retained {recursive_bound} in {predicates:?}"
            );
            assert_eq!(
                predicates.iter().any(|p| p == static_bound),
                expect_static,
                "mode {mode_label} static bound mismatch in {predicates:?}"
            );
        }

        let non_boxed_recursive: syn::DeriveInput = syn::parse_quote! {
            enum ListTree<T> {
                Node { value: T, children: Vec<Self> },
            }
        };
        let prepared = super::prepare_enum(&non_boxed_recursive, Mode::ReadEvents)
            .expect("non-boxed recursive enum prepares")
            .expect("enum input");
        let predicates: Vec<String> = prepared
            .where_predicates
            .iter()
            .map(ToString::to_string)
            .collect();
        assert!(
            !predicates.iter().any(|p| p == "ListTree < T > : 'static"),
            "non-boxed recursive enum must not add 'static bound: {predicates:?}"
        );
    }

    #[test]
    fn recursive_generic_enum_retains_non_recursive_payload_bounds() {
        let input: syn::DeriveInput = syn::parse_quote! {
            enum GenericTree<T> {
                Leaf(T),
                Branch { value: T, next: Box<Self> },
            }
        };
        for (mode, expected_bound) in [
            (Mode::ReadElement, "FromXmlElement"),
            (Mode::ReadEvents, "FromXmlEvents"),
        ] {
            let expanded = super::expand(&input, mode)
                .expect("generic recursive enum expands")
                .expect("enum input")
                .to_string();
            assert!(
                expanded.contains(&format!(
                    "T : :: exemel :: serialization :: {expected_bound}"
                )),
                "{expanded}"
            );
            assert!(
                expanded.contains("T : :: exemel :: serialization :: FromXmlValue"),
                "{expanded}"
            );
            if matches!(mode, Mode::ReadEvents) {
                assert!(
                    expanded.contains("GenericTree < T > : 'static"),
                    "{expanded}"
                );
            }
        }
    }
}
