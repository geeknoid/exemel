use crate::attrs::{parse_container_attrs, parse_field_attrs};
use crate::dom_path::resolve_paths;
use crate::field_mode::FieldMode;
use crate::field_spec::{field_specs_direction, helper_mod_ident, opt_str_tokens};
use crate::kind::Kind;
use crate::mapping_model::Direction;
use crate::value_kind::ValueKind;
use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident, quote};
use syn::Generics;
use syn::Lifetime;
use syn::{Data, DeriveInput, Error, Fields, Type};

fn override_bounds(
    input: &DeriveInput,
    generics: &mut Generics,
    lifetime: &Lifetime,
) -> Result<(), Error> {
    if parse_container_attrs(&input.attrs)?.read_bound.is_some() {
        let tokens = crate::field_spec::mapping_where_clause(input, &[], true);
        generics.where_clause = if tokens.is_empty() {
            None
        } else {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "mapping_where_clause renders previously parsed predicates separated by commas; a nonempty result is valid WhereClause syntax.")]
            Some(syn::parse2(tokens)?)
        };
        for parameter in input.generics.lifetimes() {
            let original = &parameter.lifetime;
            generics
                .make_where_clause()
                .predicates
                .push(syn::parse_quote!(#lifetime: #original));
        }
    }
    Ok(())
}

fn text_value(
    ty: &Type,
    value: &TokenStream,
    serialization: &TokenStream,
) -> Result<TokenStream, Error> {
    let tokens = ty.to_token_stream().to_string();
    if let Type::Reference(reference) = ty {
        let convert = if matches!(&*reference.elem, Type::Slice(_)) {
            quote!(text.as_bytes())
        } else {
            quote!(text)
        };
        Ok(quote!(match #value {
            __Cow::Borrowed(text) => #convert,
            __Cow::Owned(_) => return ::core::result::Result::Err(#serialization::Error::mapping("source text requires owned storage; use Cow")),
        }))
    } else if tokens.contains("Cow") {
        if tokens.contains('[') {
            Ok(quote!(match #value {
                __Cow::Borrowed(text) => __Cow::Borrowed(text.as_bytes()),
                __Cow::Owned(text) => __Cow::Owned(text.into_bytes()),
            }))
        } else {
            Ok(value.clone())
        }
    } else {
        Err(Error::new_spanned(
            ty,
            "borrowed attributes/text require &str, &[u8], or Cow",
        ))
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "borrowed field states share lifetime and slot construction"
)]
pub(super) fn expand(input: &DeriveInput, events: bool) -> Result<TokenStream, Error> {
    let container = parse_container_attrs(&input.attrs)?;
    let Data::Struct(data) = &input.data else {
        return Err(Error::new_spanned(
            input,
            "borrowed derives require a struct",
        ));
    };
    let name = &input.ident;
    let source = crate::delegation::source_parameter(input);
    let (serialization, dom, root) = resolve_paths(container.crate_path.as_ref());
    let ser = quote!(#serialization);
    let module = helper_mod_ident(
        if events {
            "borrowed_events"
        } else {
            "borrowed_element"
        },
        name,
    );
    let de = crate::delegation::borrow_lifetime(input);
    let mut state_name = String::from("__exemel_state");
    // #[gamma::skip(cond.negate, iter.any_to_all, relational.eq_to_ne, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
    while input
        .generics
        .lifetimes()
        .any(|parameter| parameter.lifetime.ident == state_name)
    {
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "A name collision must produce a new candidate before the next comparison.")]
        state_name.push('_');
    }
    let state_lifetime = Lifetime::new(&format!("'{state_name}"), input.ident.span());
    let mut generics = input.generics.clone();
    generics.params.insert(0, syn::parse_quote!(#de));
    for lt in input.generics.lifetimes() {
        let lifetime = &lt.lifetime;
        generics
            .make_where_clause()
            .predicates
            .push(syn::parse_quote!(#de: #lifetime));
    }
    let (_, ty_generics, _) = input.generics.split_for_impl();
    let local = opt_str_tokens(
        container
            .read_name
            .as_deref()
            .or(container.rename.as_deref()),
    );
    let ns = opt_str_tokens(container.namespace.as_deref());
    let constants = quote!(const ROOT_LOCAL: ::core::option::Option<&'static str> = #local; const ROOT_NAMESPACE: ::core::option::Option<&'static str> = #ns;);
    let transparent = match &data.fields {
        Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
            Some((&fields.unnamed[0], quote!(Self(value))))
        }
        Fields::Named(fields) if container.transparent && fields.named.len() == 1 => {
            let field = &fields.named[0];
            let ident = &field.ident;
            Some((field, quote!(Self { #ident: value })))
        }
        _ => None,
    };
    if let Some((field, construct)) = transparent {
        let ty = &field.ty;
        let attrs = parse_field_attrs(&field.attrs)?;
        let borrowed = attrs.borrow || crate::field_spec::type_contains_reference(ty);
        let target = if events {
            if borrowed {
                quote!(#serialization::FromXmlEventsBorrowed<#de>)
            } else {
                quote!(#serialization::FromXmlEvents)
            }
        } else if borrowed {
            quote!(#serialization::FromXmlElementBorrowed<#de>)
        } else {
            quote!(#serialization::FromXmlElement)
        };
        if !ty
            .to_token_stream()
            .to_string()
            .split(|character: char| !character.is_alphanumeric() && character != '_')
            .any(|word| name == word)
        {
            generics
                .make_where_clause()
                .predicates
                .push(syn::parse_quote!(#ty: #target));
        }
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "expand already parsed these unchanged container and field options; override_bounds only reparses those options and their valid rendered predicates.")]
        override_bounds(input, &mut generics, &de)?;
        let (impl_generics, _, where_clause) = generics.split_for_impl();
        return Ok(if events {
            let state = if borrowed {
                quote!(<#ty as #target>::borrowed_element_state())
            } else {
                quote!(<#ty as #target>::element_state())
            };
            let push = if borrowed {
                quote!(#serialization::BorrowedElementState::push)
            } else {
                quote!(#serialization::ElementState::push_event)
            };
            quote! {
                impl #impl_generics #serialization::FromXmlEventsBorrowed<#de> for #name #ty_generics #where_clause {
                    #constants
                    const IS_OPTION: bool = <#ty as #target>::IS_OPTION;
                    fn borrowed_element_state<#state_lifetime>() -> impl #serialization::BorrowedElementState<#de,Self> + #state_lifetime where Self:#state_lifetime,#de:#state_lifetime {
                        let mut state = #state;
                        #serialization::PublicBorrowedState::new(move |event: &#root::model::XmlEvent<'_, #de>, context: &mut #serialization::Context| {
                            #push(&mut state, event, context).map(|value| value.map(|value| #construct))
                        })
                    }
                }
            }
        } else {
            let decode = if borrowed {
                quote!(<#ty as #target>::from_xml_element_borrowed_with_context(elem, context))
            } else {
                quote!(<#ty as #target>::from_xml_element_with_context(elem, context))
            };
            quote! {
                impl #impl_generics #serialization::FromXmlElementBorrowed<#de> for #name #ty_generics #where_clause {
                    const IS_OPTION: bool = <#ty as #target>::IS_OPTION;
                    fn from_xml_element_borrowed_with_context<#source: #dom::Navigator + ?Sized + #de>(elem: #dom::ElementRef<#de,#source>, context: &mut #serialization::Context) -> ::core::result::Result<Self,#serialization::Error> {
                        #decode.map(|value| #construct)
                    }
                }
            }
        });
    }
    let Fields::Named(fields) = &data.fields else {
        return Err(Error::new_spanned(
            input,
            "borrowed derives require named fields or a newtype",
        ));
    };
    let specs = field_specs_direction(input, &fields.named, Direction::Read)?;
    if let Some(spec) = specs
        .iter()
        .find(|spec| spec.policy.flatten || spec.policy.catch_all.is_some())
    {
        return Err(Error::new_spanned(
            spec.ident,
            "borrowed flattening requires a manual borrowed mapping",
        ));
    }
    let mut declarations = Vec::new();
    let mut initializers = Vec::new();
    let mut attribute_reads = Vec::new();
    let mut dom_reads = Vec::new();
    let mut starts = Vec::new();
    let mut steps = Vec::new();
    let mut text_reads = Vec::new();
    let mut known_attributes = Vec::new();
    let mut dom_known_attributes = Vec::new();
    let mut known_children = Vec::new();
    let support = quote!(#serialization::derive_support);
    for (index, spec) in specs.iter().enumerate() {
        let ident = spec.ident;
        let field = spec.rust_name();
        let ty = &spec.inner_ty;
        let local = &spec.local;
        let ns = opt_str_tokens(spec.namespace.as_deref());
        let locals: Vec<_> = spec.names().collect();
        let slot = format_ident!("__slot_{index}");
        let state = format_ident!("__state_{index}");
        let seen = format_ident!("__seen_{index}");
        let default = spec.default_value().or_else(|| {
            container
                .default
                .as_ref()
                .map(|_| quote!(__defaults.#ident))
        });
        if matches!(spec.policy.default, Some(None)) {
            let field_ty = &fields.named[index].ty;
            generics
                .make_where_clause()
                .predicates
                .push(syn::parse_quote!(#field_ty: ::core::default::Default));
        }
        if spec.policy.skip_read {
            initializers.push(quote!(#ident: #default,));
            dom_reads.push(quote!(#ident: #default,));
            continue;
        }
        let borrowed = spec.policy.borrow;
        if borrowed && (spec.policy.read_with.is_some() || spec.policy.adapter.is_some()) {
            return Err(Error::new_spanned(
                ty,
                "xml(borrow) uses borrowed mapping traits, not owned read hooks",
            ));
        }
        if !borrowed && crate::field_spec::type_contains_reference(ty) {
            return Err(Error::new_spanned(
                ty,
                "borrowed fields require xml(borrow)",
            ));
        }
        let extract = if let Some(default) = &default
            && spec.kind != Kind::Scalar
            && spec.mode == FieldMode::Element
        {
            quote!(if #seen { ::core::mem::take(&mut #slot) } else { #default })
        } else if spec.kind == Kind::Repeated {
            quote!(::core::mem::take(&mut #slot))
        } else if spec.kind == Kind::Optional {
            default.as_ref().map_or_else(
                || quote!(#slot.take()),
                |default| quote!(#slot.take().or_else(|| #default)),
            )
        } else if let Some(default) = &default {
            quote!(#slot.take().unwrap_or_else(|| #default))
        } else {
            quote!(#slot.take().ok_or_else(|| #serialization::Error::MissingField(#module::String::from(#local)).at_field(#field))?)
        };
        initializers.push(quote!(#ident: #extract,));
        if spec.kind == Kind::Repeated {
            declarations.push(quote!(let mut #slot = #module::Vec::<#ty>::new();));
        } else {
            declarations.push(quote!(let mut #slot = ::core::option::Option::<#ty>::None;));
        }
        if spec.mode != FieldMode::Element {
            let convert = if borrowed {
                text_value(ty, &quote!(__value), &ser)?
            } else if let Some(hook) = &spec.policy.read_with {
                quote!(#hook(__value.as_ref()).map_err(|error| #serialization::Error::custom(error).at_field(#field))?)
            } else {
                quote!(<#ty as #serialization::FromXmlValue>::parse_xml_value(__value.as_ref()).map_err(|error| #serialization::Error::invalid_value(#local,error))?)
            };
            if !borrowed && spec.policy.read_with.is_none() {
                generics
                    .make_where_clause()
                    .predicates
                    .push(syn::parse_quote!(#ty: #serialization::FromXmlValue));
            }
            if spec.mode == FieldMode::Attribute {
                let assign = quote!(#slot = ::core::option::Option::Some(#convert););
                known_attributes.push(
                    quote!(#(#support::borrowed_events::matches_name(attr.name, #ns, #locals))||*),
                );
                dom_known_attributes.push(
                    quote!((#(attr.local_name() == #locals)||*) && attr.namespace_uri() == #ns),
                );
                attribute_reads.push(quote! {
                    for attr in attributes {
                        if #(#support::borrowed_events::matches_name(attr.name, #ns, #locals))||* {
                            if #slot.is_some() { return ::core::result::Result::Err(#serialization::Error::DuplicateField(#module::String::from(#local)).at_field(#field)); }
                            context.limits().check(#serialization::Limit::ScalarBytes, attr.value.len())?;
                            let __value = event.attribute_cow(attr.name.namespace, attr.name.local).expect("attribute was found");
                            #assign
                        }
                    }
                });
                let missing = if let Some(default) = &default {
                    quote!(#default)
                } else if spec.kind == Kind::Optional {
                    quote!(::core::option::Option::None)
                } else {
                    quote!(return ::core::result::Result::Err(#serialization::Error::MissingField(#module::String::from(#local)).at_field(#field)))
                };
                let convert = if spec.kind == Kind::Optional {
                    quote!(::core::option::Option::Some(#convert))
                } else {
                    convert
                };
                dom_reads.push(quote!(#ident: {
                    let mut __attribute = ::core::option::Option::None;
                    #(if let ::core::option::Option::Some(value) = #support::dom::find_attr(elem, #ns, #locals) {
                        if __attribute.replace(value).is_some() { return ::core::result::Result::Err(#serialization::Error::DuplicateField(#module::String::from(#local)).at_field(#field)); }
                    })*
                    if let ::core::option::Option::Some(__value) = __attribute {
                        context.limits().check(#serialization::Limit::ScalarBytes,__value.len())?;
                        #convert
                    } else { #missing }
                },));
            } else {
                let text = format_ident!("__text_{index}");
                declarations.push(quote!(let mut #text: __Cow<#de,str> = __Cow::Borrowed("");));
                text_reads.push(quote! {
                    if !text.is_empty() {
                        context.limits().check(#serialization::Limit::ScalarBytes,#text.len().saturating_add(text.len()))?;
                        if #text.is_empty() {
                            #text = event.text_cow().expect("text event was matched");
                        } else { #text.to_mut().push_str(text); }
                    }
                });
                initializers.pop();
                let convert = default.as_ref().map_or_else(
                    || convert.clone(),
                    |default| quote!(if __value.is_empty() { #default } else { #convert }),
                );
                initializers.push(quote!(#ident: { let __value = ::core::mem::replace(&mut #text,__Cow::Borrowed("")); #convert },));
                dom_reads.push(quote!(#ident: { let __value = #support::dom::direct_text_cow(elem,context)?; #convert },));
            }
            continue;
        }
        let mapped = if spec.kind == Kind::Optional {
            quote!(::core::option::Option<#ty>)
        } else {
            quote!(#ty)
        };
        let target = if events {
            if borrowed {
                quote!(#serialization::FromXmlEventsBorrowed<#de>)
            } else {
                quote!(#serialization::FromXmlEvents)
            }
        } else if borrowed {
            quote!(#serialization::FromXmlElementBorrowed<#de>)
        } else {
            quote!(#serialization::FromXmlElement)
        };
        let scalar = !borrowed && spec.value_kind == ValueKind::Scalar;
        let scalar_ty = if spec.policy.read_with.is_some() {
            quote!(#module::String)
        } else {
            quote!(#ty)
        };
        let mapped = if scalar {
            if spec.kind == Kind::Optional {
                quote!(::core::option::Option<#serialization::Scalar<#scalar_ty>>)
            } else {
                quote!(#serialization::Scalar<#scalar_ty>)
            }
        } else {
            mapped
        };
        if spec.policy.adapter.is_none()
            && !ty
                .to_token_stream()
                .to_string()
                .split(|character: char| !character.is_alphanumeric() && character != '_')
                .any(|word| name == word)
        {
            generics
                .make_where_clause()
                .predicates
                .push(syn::parse_quote!(#mapped: #target));
        }
        let decode = if let Some(adapter) = &spec.policy.adapter {
            quote!(#adapter::from_element(child,context))
        } else if borrowed {
            quote!(<#mapped as #target>::from_xml_element_borrowed_with_context(child,context))
        } else {
            quote!(<#mapped as #target>::from_xml_element_with_context(child,context))
        };
        let unwrap = if scalar && let Some(hook) = &spec.policy.read_with {
            if spec.kind == Kind::Optional {
                quote!(let value = value.map(|value| #hook(&value.into_inner()).map_err(#serialization::Error::custom)).transpose()?;)
            } else {
                quote!(let value = #hook(&value.into_inner()).map_err(#serialization::Error::custom)?;)
            }
        } else if scalar && spec.kind == Kind::Optional {
            quote!(let value = value.map(#serialization::Scalar::into_inner);)
        } else if scalar {
            quote!(let value = value.into_inner();)
        } else {
            quote!()
        };
        let assign = if spec.kind == Kind::Repeated {
            quote!(context.collection_entries(#slot.len().saturating_add(1))?; #slot.push(value);)
        } else if spec.kind == Kind::Optional {
            quote!(#slot = value;)
        } else {
            quote!(#slot = ::core::option::Option::Some(value);)
        };
        let state_fn = if let Some(adapter) = &spec.policy.adapter {
            quote!(#adapter::element_state())
        } else if borrowed {
            quote!(<#mapped as #target>::borrowed_element_state())
        } else {
            quote!(<#mapped as #target>::element_state())
        };
        let push = if borrowed {
            quote!(#serialization::BorrowedElementState::push)
        } else {
            quote!(#serialization::ElementState::push_event)
        };
        declarations
            .push(quote!(let mut #state = ::core::option::Option::None; let mut #seen = false;));
        let fallback = if scalar && spec.namespace.is_none() && spec.kind != Kind::Repeated {
            if spec.policy.read_with.is_none() {
                generics
                    .make_where_clause()
                    .predicates
                    .push(syn::parse_quote!(#ty: #serialization::FromXmlValue));
            }
            known_attributes.push(quote!(#(#support::borrowed_events::matches_name(attr.name, ::core::option::Option::None, #locals))||*));
            dom_known_attributes.push(
                quote!((#(attr.local_name() == #locals)||*) && attr.namespace_uri().is_none()),
            );
            let parse = spec.policy.read_with.as_ref().map_or_else(
                || quote!(<#ty as #serialization::FromXmlValue>::parse_xml_value(__value.as_ref()).map_err(|error| #serialization::Error::invalid_value(#local,error).at_field(#field))?),
                |hook| quote!(#hook(__value.as_ref()).map_err(|error| #serialization::Error::custom(error).at_field(#field))?));
            attribute_reads.push(quote! {
                for attr in attributes {
                    if #(#support::borrowed_events::matches_name(attr.name, ::core::option::Option::None, #locals))||* {
                        if #seen { return ::core::result::Result::Err(#serialization::Error::DuplicateField(#module::String::from(#local)).at_field(#field)); }
                        context.limits().check(#serialization::Limit::ScalarBytes, attr.value.len())?;
                        let __value = attr.value;
                        #slot = ::core::option::Option::Some(#parse);
                        #seen = true;
                    }
                }
            });
            quote! {
                #(if let ::core::option::Option::Some(__value) = #support::dom::find_attr(elem, ::core::option::Option::None, #locals) {
                    if #seen { return ::core::result::Result::Err(#serialization::Error::DuplicateField(#module::String::from(#local)).at_field(#field)); }
                    context.limits().check(#serialization::Limit::ScalarBytes,__value.len())?;
                    #slot = ::core::option::Option::Some(#parse);
                    #seen = true;
                })*
            }
        } else {
            quote!()
        };
        let error_path = if spec.kind == Kind::Repeated {
            quote!(error.at_index(#slot.len()).at_field(#field))
        } else {
            quote!(error.at_field(#field))
        };
        let duplicate = (spec.kind != Kind::Repeated).then(|| quote!(if #seen { return ::core::result::Result::Err(#serialization::Error::DuplicateField(#module::String::from(#local)).at_field(#field)); }));
        let check_entry = (spec.kind == Kind::Repeated).then(|| {
            quote!(context.collection_entries(#slot.len().saturating_add(1)).map_err(|error| #error_path)?;)
        });
        starts.push(
            quote!(if #(#support::borrowed_events::matches_name(expanded, #ns, #locals))||* {
            #duplicate
            #check_entry
            #seen = true;
            #state = ::core::option::Option::Some(#state_fn);
            __active = #index;
        } else),
        );
        steps.push(quote!(#index => {
            if let ::core::option::Option::Some(state) = #state.as_mut() {
                let __done = (|| -> ::core::result::Result<::core::primitive::bool, #serialization::Error> {
                    if let ::core::option::Option::Some(value) = #push(state, event, context)? {
                        #unwrap
                        #assign
                        return ::core::result::Result::Ok(true);
                    }
                    ::core::result::Result::Ok(false)
                })()
                .map_err(|error| #error_path)?;
                if __done {
                    #state = ::core::option::Option::None;
                }
            }
        }));
        known_children
            .push(quote!((#(child.local_name() == #locals)||*) && child.namespace_uri() == #ns));
        let dom_slot = if spec.kind == Kind::Repeated {
            quote!(let mut #slot = #module::Vec::<#ty>::new();)
        } else {
            quote!(let mut #slot = ::core::option::Option::<#ty>::None;)
        };
        dom_reads.push(quote!(#ident: {
            #dom_slot
            let mut #seen = false;
            #fallback
            for child in elem.as_node().child_elements() {
                if (#(child.local_name() == #locals)||*) && child.namespace_uri() == #ns {
                    #duplicate
                    #check_entry
                    #seen = true;
                    (|| -> ::core::result::Result<(), #serialization::Error> {
                        let value = #decode?;
                        #unwrap
                        #assign
                        ::core::result::Result::Ok(())
                    })()
                    .map_err(|error| #error_path)?;
                }
            }
            #extract
        },));
    }
    let defaults = container.default.as_ref().map(|path| {
        let value = path.as_ref().map_or_else(
            || quote!(::core::default::Default::default()),
            |path| quote!(#path()),
        );
        quote!(let __defaults: Self = #value;)
    });
    if matches!(container.default, Some(None)) {
        generics
            .make_where_clause()
            .predicates
            .push(syn::parse_quote!(#name #ty_generics: ::core::default::Default));
    }
    let unknown = container.deny_unknown.then(|| quote!(return ::core::result::Result::Err(#serialization::Error::UnknownField(#module::String::from(expanded.local)));));
    let unknown_attrs = container.deny_unknown.then(|| {
        let known = if known_attributes.is_empty() { quote!(false) } else { quote!(#(#known_attributes)||*) };
        quote!(for attr in attributes { if !(#known) && !#support::borrowed_events::matches_name(attr.name, ::core::option::Option::Some("http://www.w3.org/2001/XMLSchema-instance"), "nil") { return ::core::result::Result::Err(#serialization::Error::UnknownField(#module::String::from(attr.name.local))); } })
    });
    let dom_unknown = container.deny_unknown.then(|| {
        let known = if known_children.is_empty() { quote!(false) } else { quote!(#(#known_children)||*) };
        let known_attrs = if dom_known_attributes.is_empty() { quote!(false) } else { quote!(#(#dom_known_attributes)||*) };
        quote! {
            for attr in elem.attributes() { if !(#known_attrs) && !(attr.local_name() == "nil" && attr.namespace_uri() == ::core::option::Option::Some("http://www.w3.org/2001/XMLSchema-instance")) { return ::core::result::Result::Err(#serialization::Error::UnknownField(#module::String::from(attr.local_name()))); } }
            for child in elem.as_node().child_elements() { if !(#known) { return ::core::result::Result::Err(#serialization::Error::UnknownField(#module::String::from(child.local_name()))); } }
        }
    });
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "expand already parsed these unchanged container and field options; override_bounds only reparses those options and their valid rendered predicates.")]
    override_bounds(input, &mut generics, &de)?;
    let (impl_generics, _, where_clause) = generics.split_for_impl();
    let implementation = if events {
        quote! {
            impl #impl_generics #serialization::FromXmlEventsBorrowed<#de> for #name #ty_generics #where_clause {
                #constants
                fn borrowed_element_state<#state_lifetime>() -> impl #serialization::BorrowedElementState<#de,Self> + #state_lifetime where Self:#state_lifetime,#de:#state_lifetime {
                    use #module::Cow as __Cow;
                    #(#declarations)*
                    let mut __depth = 0usize;
                    let mut __active = ::core::primitive::usize::MAX;
                    #serialization::PublicBorrowedState::new(move |event: &#root::model::XmlEvent<'_, #de>, context: &mut #serialization::Context| {
                        if __depth == 0 {
                            #support::borrowed_events::reject_nil(event)?;
                            let #root::model::EventKind::StartElement { attributes, .. } = event.kind() else { return ::core::result::Result::Err(#serialization::Error::mapping("expected borrowed root")); };
                            #unknown_attrs
                            #(#attribute_reads)*
                            __depth = 1;
                            return ::core::result::Result::Ok(::core::option::Option::None);
                        }
                        if __depth == 1 {
                            match event.kind() {
                                #root::model::EventKind::EndElement { .. } => { #defaults return ::core::result::Result::Ok(::core::option::Option::Some(Self { #(#initializers)* })); }
                                #root::model::EventKind::Text(text) | #root::model::EventKind::CData(text) => { #(#text_reads)* }
                                #root::model::EventKind::EntityReference(_) => {
                                    return ::core::result::Result::Err(#serialization::Error::mapping("unexpanded entity reference"));
                                }
                                #root::model::EventKind::StartElement { name: expanded, .. } => { __active = ::core::primitive::usize::MAX; #(#starts)* { #unknown } }
                                _ => {}
                            }
                        }
                        if __depth > 1 || matches!(event.kind(),#root::model::EventKind::StartElement { .. }) { match __active { #(#steps,)* _ => {} } }
                        match event.kind() { #root::model::EventKind::StartElement { .. } => __depth += 1, #root::model::EventKind::EndElement { .. } => __depth -= 1, _ => {} }
                        ::core::result::Result::Ok(::core::option::Option::None)
                    })
                }
            }
        }
    } else {
        quote! {
            impl #impl_generics #serialization::FromXmlElementBorrowed<#de> for #name #ty_generics #where_clause {
                fn from_xml_element_borrowed_with_context<#source: #dom::Navigator + ?Sized + #de>(elem: #dom::ElementRef<#de,#source>, context: &mut #serialization::Context) -> ::core::result::Result<Self,#serialization::Error> {
                    use #module::Cow as __Cow;
                    context.enter_element()?;
                    let result = (|| {
                        #support::dom::reject_nil_with_context(elem,context)?;
                        #dom_unknown
                        #defaults
                        ::core::result::Result::Ok(Self { #(#dom_reads)* })
                    })();
                    context.leave_element();
                    result
                }
            }
        }
    };
    Ok(quote! {
        const _: () = {
            mod #module { extern crate alloc; pub(super) use alloc::{borrow::Cow, string::String, vec::Vec}; }
            #implementation
        };
    })
}

#[cfg(test)]
mod bound_tests {
    use super::override_bounds;
    use quote::ToTokens as _;
    use syn::DeriveInput;

    #[test]
    fn borrowed_bound_override_returns_parser_errors_and_retains_lifetime_constraints() {
        let invalid: DeriveInput = syn::parse_quote! {
            #[xml(bound(read = 7))]
            struct Record<'a> { value: &'a str }
        };
        let lifetime = syn::parse_quote!('__input);
        let error = override_bounds(&invalid, &mut invalid.generics.clone(), &lifetime)
            .expect_err("malformed override is an error, not a panic");
        assert_eq!(error.to_string(), "expected string literal");
        for shape in [
            "struct Record<'a, T>(&'a T);",
            "struct Record<'a, T> { value: &'a T }",
        ] {
            let input: DeriveInput =
                syn::parse_str(&format!("#[xml(bound(read = \"T: Clone\"))] {shape}"))
                    .expect("valid borrowed schema");
            let mut generics = input.generics.clone();
            override_bounds(&input, &mut generics, &lifetime).expect("valid override");
            let clause = generics.where_clause.expect("override clause");
            assert_eq!(
                clause.to_token_stream().to_string(),
                quote::quote!(where T: Clone, '__input: 'a).to_string()
            );
        }
    }
}
