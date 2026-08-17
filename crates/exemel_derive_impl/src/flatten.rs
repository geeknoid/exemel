use crate::attrs::{parse_container_attrs, parse_field_attrs};
use crate::container_attrs::ContainerAttrs;
use crate::dom_path::resolve_paths;
use crate::enums::Mode;
use crate::field_mapping::{
    ReadParts, WriteElementFieldBodies, WriteElementParts, WriteEventsParts,
};
use crate::field_spec::{
    format_where_clause, helper_mod_ident, mapping_where_predicates, opt_str_tokens,
};
use crate::xml_attrs::XmlAttrs;
use ahash::AHashSet;
use proc_macro2::TokenStream;
use quote::{ToTokens, format_ident, quote};
use syn::Attribute;
use syn::DataStruct;
use syn::Field;
use syn::FieldsNamed;
use syn::GenericParam;
use syn::Ident;
use syn::Lifetime;
use syn::Meta;
use syn::Visibility;
use syn::punctuated::Punctuated;
use syn::token;
use syn::{Data, DeriveInput, Error, Fields, Path};

fn named_struct(named: Punctuated<Field, syn::Token![,]>) -> Data {
    Data::Struct(DataStruct {
        struct_token: token::Struct::default(),
        fields: Fields::Named(FieldsNamed {
            brace_token: token::Brace::default(),
            named,
        }),
        semi_token: None,
    })
}

struct PreparedFlatten<'a, H> {
    input: &'a DeriveInput,
    container: ContainerAttrs,
    module: Ident,
    regular_idents: Vec<&'a Ident>,
    routed: Vec<(&'a Field, XmlAttrs)>,
    helper_default: TokenStream,
    definition: DeriveInput,
    generated: H,
    serialization: Path,
    dom: Path,
    root: Path,
    support: TokenStream,
    field_trait: TokenStream,
    helper_type: TokenStream,
    sets: Vec<TokenStream>,
    capture_checks: Vec<TokenStream>,
    where_predicates: Vec<TokenStream>,
    clause: TokenStream,
    deny: TokenStream,
    names: TokenStream,
    all_names: TokenStream,
    constants: TokenStream,
    output_constants: TokenStream,
    source: Ident,
    lifetime: Lifetime,
    assert_names: Option<TokenStream>,
}

impl<H> PreparedFlatten<'_, H> {
    fn field_default(&self, field: &Field, policy: &XmlAttrs) -> Option<TokenStream> {
        let ident = &field.ident;
        policy
            .default
            .as_ref()
            .map(|factory| {
                factory.as_ref().map_or_else(
                    || quote!(::core::default::Default::default()),
                    |factory| quote!(#factory()),
                )
            })
            .or_else(|| {
                self.container
                    .default
                    .as_ref()
                    .map(|_| quote!(regular.#ident))
            })
    }
}

pub(super) fn expand_read_element(input: &DeriveInput) -> Result<Option<ReadParts>, Error> {
    let Some(prepared) = prepare_flatten(
        input,
        Mode::ReadElement,
        crate::from_xml::expand_from_xml,
        |_, helper_type, field_trait| vec![quote!(#helper_type:#field_trait)],
    )?
    else {
        return Ok(None);
    };
    let name = &prepared.input.ident;
    let (impl_generics, ty_generics, _) = prepared.input.generics.split_for_impl();
    let regular_idents = &prepared.regular_idents;
    let definition = &prepared.definition;
    let helper_default = &prepared.helper_default;
    let generated = &prepared.generated;
    let serialization = &prepared.serialization;
    let dom = &prepared.dom;
    let support = &prepared.support;
    let field_trait = &prepared.field_trait;
    let helper_type = &prepared.helper_type;
    let clause = &prepared.clause;
    let deny = &prepared.deny;
    let names = &prepared.names;
    let constants = &prepared.constants;
    let source = &prepared.source;
    let assert_names = &prepared.assert_names;
    let helper_module = quote!(#definition #helper_default #generated);
    let reads = prepared.routed.iter().map(|(field, policy)| {
        let ident = &field.ident;
        let ty = &field.ty;
        let label = ident.as_ref().expect("named").to_string();
        let decode = quote!(<#ty as #field_trait>::read_fields(elem,context,reserved).map_err(|error|error.at_field(#label))?);
        let value = prepared.field_default(field, policy).map_or_else(
            || decode.clone(),
            |default| quote!(if #serialization::derive_support::field_events::present_element(elem,<#ty as #field_trait>::NAMES,reserved) {#decode} else {#default}),
        );
        quote!(#ident:#value,)
    });
    let mapping = quote! {
        impl #impl_generics #field_trait for #name #ty_generics #clause {
            #names
            fn read_fields<#source:#dom::Navigator+?Sized>(elem:#dom::ElementRef<'_,#source>,context:&mut #serialization::Context,reserved:&[#support::FieldName])->::core::result::Result<Self,#serialization::Error> {
                let regular=<#helper_type as #field_trait>::read_fields(elem,context,reserved)?;
                ::core::result::Result::Ok(Self {#(#regular_idents:regular.#regular_idents,)* #(#reads)*})
            }
        }
        impl #impl_generics #serialization::FromXmlElement for #name #ty_generics #clause {
            #constants
            fn from_xml_element_with_context<#source:#dom::Navigator+?Sized>(elem:#dom::ElementRef<'_,#source>,context:&mut #serialization::Context)->::core::result::Result<Self,#serialization::Error> {
                context.enter_element()?;
                let result=(|| {
                    #serialization::derive_support::dom::reject_nil_with_context(elem,context)?;
                    #support::validate_element(elem,<Self as #field_trait>::NAMES,#deny,context)?;
                    <Self as #field_trait>::read_fields(elem,context,<Self as #field_trait>::NAMES)
                })();
                context.leave_element();result
            }
        }
    };
    let output = quote!(#helper_module #mapping #assert_names);
    Ok(Some(ReadParts {
        where_predicates: prepared.where_predicates,
        tokens: quote! {
            #[allow(non_camel_case_types, reason = "generated flatten helper")]
            const _: () = { #output };
        },
    }))
}

pub(super) fn expand_read_events(input: &DeriveInput) -> Result<Option<ReadParts>, Error> {
    let Some(prepared) = prepare_flatten(
        input,
        Mode::ReadEvents,
        crate::from_xml_events::expand,
        |_, helper_type, field_trait| vec![quote!(#helper_type:#field_trait)],
    )?
    else {
        return Ok(None);
    };
    let name = &prepared.input.ident;
    let (impl_generics, ty_generics, _) = prepared.input.generics.split_for_impl();
    let regular_idents = &prepared.regular_idents;
    let definition = &prepared.definition;
    let helper_default = &prepared.helper_default;
    let generated = &prepared.generated;
    let serialization = &prepared.serialization;
    let root = &prepared.root;
    let field_trait = &prepared.field_trait;
    let helper_type = &prepared.helper_type;
    let sets = &prepared.sets;
    let clause = &prepared.clause;
    let deny = &prepared.deny;
    let names = &prepared.names;
    let constants = &prepared.constants;
    let assert_names = &prepared.assert_names;
    let helper_module = quote!(#definition #helper_default #generated);
    let count = sets.len();
    let mut states = vec![
        quote!(let mut __state_0=<#helper_type as #field_trait>::fields_state();let mut __value_0=::core::option::Option::None;),
    ];
    let mut steps = vec![
        quote!(0=>{if let ::core::option::Option::Some(value)=#serialization::ElementState::push_event(&mut __state_0,event,context)? {__value_0=::core::option::Option::Some(value);}}),
    ];
    let mut presence_checks = Vec::new();
    let mut fields = Vec::new();
    for (index, (field, policy)) in prepared.routed.iter().enumerate() {
        let index = index + 1;
        let state = format_ident!("__state_{index}");
        let value = format_ident!("__value_{index}");
        let touched = format_ident!("__touched_{index}");
        let ident = &field.ident;
        let ty = &field.ty;
        let label = ident.as_ref().expect("named").to_string();
        let default = prepared.field_default(field, policy);
        let skip = default.is_some();
        states.push(quote!(let mut #state=<#ty as #field_trait>::fields_state();let mut #value=::core::option::Option::None;));
        presence_checks.push(quote!(let #touched=router.touched(#index);));
        steps.push(quote!(#index=>{if !(finishing && !#touched && #skip) {if let ::core::option::Option::Some(value)=#serialization::ElementState::push_event(&mut #state,event,context).map_err(|error|error.at_field(#label))? {#value=::core::option::Option::Some(value);}}}));
        let required = quote!(#value.take().ok_or_else(||#serialization::Error::mapping("flattened field did not finish").at_field(#label))?);
        let read = default.map_or_else(
            || required.clone(),
            |default| quote!(if router.touched(#index) {#required} else {#default}),
        );
        fields.push(quote!(#ident:#read,));
    }
    let body = quote! {
        #(#states)*
        let mut router=#serialization::derive_support::field_events::Router::<#count>::new([#(#sets),*],__deny);
        #serialization::PublicState::new(move |event:&#root::model::XmlEvent<'_, '_>,context:&mut #serialization::Context| {
            let finishing=router.finishing(event);#(#presence_checks)*
            let done=router.push(event,context,|index,event,context| {
                match index {#(#steps,)* _=>{}}
                ::core::result::Result::Ok(())
            })?;
            if done {
                let regular=__value_0.take().ok_or_else(||#serialization::Error::mapping("flattened regular fields did not finish"))?;
                ::core::result::Result::Ok(::core::option::Option::Some(Self {#(#regular_idents:regular.#regular_idents,)*#(#fields)*}))
            } else {::core::result::Result::Ok(::core::option::Option::None)}
        })
    };
    let mapping = quote! {
        impl #impl_generics #field_trait for #name #ty_generics #clause {
            #names
            fn fields_state()->impl #serialization::ElementState<Self> {
                Self::__exemel_flatten_from_xml_events_state(false)
            }
        }
        impl #impl_generics #serialization::FromXmlEvents for #name #ty_generics #clause {
            #constants
            fn element_state()->impl #serialization::ElementState<Self> {
                let _=<Self as #field_trait>::NAMES;
                Self::__exemel_flatten_from_xml_events_state(#deny)
            }
        }
        impl #impl_generics #name #ty_generics #clause {
            fn __exemel_flatten_from_xml_events_state(__deny: ::core::primitive::bool)
                -> impl #serialization::ElementState<Self> {#body}
        }
    };
    let output = quote!(#helper_module #mapping #assert_names);
    Ok(Some(ReadParts {
        where_predicates: prepared.where_predicates,
        tokens: quote! {
            #[allow(non_camel_case_types, reason = "generated flatten helper")]
            const _: () = { #output };
        },
    }))
}

#[expect(
    clippy::too_many_lines,
    reason = "DOM flattened writer keeps attributes, content, and prefix validation together"
)]
pub(super) fn expand_write_element(
    input: &DeriveInput,
) -> Result<Option<WriteElementParts>, Error> {
    let Some(prepared) = prepare_flatten(
        input,
        Mode::WriteElement,
        crate::to_xml::expand_to_xml_parts,
        |parts, _, _| parts.where_predicates.clone(),
    )?
    else {
        return Ok(None);
    };
    let name = &prepared.input.ident;
    let (impl_generics, ty_generics, _) = prepared.input.generics.split_for_impl();
    let PreparedFlatten {
        module,
        routed,
        generated: regular_parts,
        serialization,
        dom,
        root,
        support,
        field_trait,
        capture_checks,
        where_predicates,
        clause,
        names,
        all_names,
        output_constants,
        lifetime,
        assert_names,
        ..
    } = prepared;
    let inner_helpers = regular_parts.helpers;
    let helper_module = quote!(#inner_helpers mod #module {extern crate alloc;pub(super) use alloc::string::String;});
    let regular_fields = regular_parts
        .field_bodies
        .expect("a named helper DOM writer always emits per-category field bodies");
    let regular_attributes = regular_fields.write_attributes;
    let regular_content = regular_fields.write_content;
    let regular_append_attributes = regular_fields.append_attributes;
    let regular_append_content = regular_fields.append_content;
    let mut write_attributes = Vec::new();
    let mut write_content = Vec::new();
    let mut append_attributes = Vec::new();
    let mut append_content = Vec::new();
    let mut validations = Vec::new();
    for (field, policy) in &routed {
        let ident = &field.ident;
        let ty = &field.ty;
        let label = ident.as_ref().expect("named").to_string();
        let include = policy.skip_if.as_ref().map_or_else(
            || quote!(true),
            |predicate| quote!(!#predicate(&self.#ident)),
        );
        write_attributes.push(quote!(if #include {<#ty as #field_trait>::write_attributes(&self.#ident,out,context).map_err(|error|error.at_field(#label))?;}));
        write_content.push(quote!(if #include {<#ty as #field_trait>::write_content(&self.#ident,out,context).map_err(|error|error.at_field(#label))?;}));
        append_attributes.push(quote!(if #include {<#ty as #field_trait>::append_attributes(&self.#ident,elem,context).map_err(|error|error.at_field(#label))?;}));
        append_content.push(quote!(if #include {<#ty as #field_trait>::append_content(&self.#ident,elem,context).map_err(|error|error.at_field(#label))?;}));
        validations.push(quote!(if #include {<#ty as #field_trait>::validate_fields(&self.#ident,reserved).map_err(|error|error.at_field(#label))?;}));
    }
    let write_attributes_body = quote!({
        (||->::core::result::Result<(),#serialization::Error>#regular_attributes)()?;
        #(#write_attributes)*
        ::core::result::Result::Ok(())
    });
    let write_content_body = quote!({
        (||->::core::result::Result<(),#serialization::Error>#regular_content)()?;
        #(#write_content)*
        ::core::result::Result::Ok(())
    });
    let append_attributes_body = quote!({
        (||->::core::result::Result<(),#serialization::Error>#regular_append_attributes)()?;
        #(#append_attributes)*
        ::core::result::Result::Ok(())
    });
    let append_content_body = quote!({
        (||->::core::result::Result<(),#serialization::Error>#regular_append_content)()?;
        #(#append_content)*
        ::core::result::Result::Ok(())
    });
    let append_body = quote!({
        const {#support::validate_static(#all_names);#(#capture_checks)*}
        let reserved:&[#support::FieldName]=#all_names;#(#validations)*
        context.enter_element()?;
        let result=(|context:&mut #serialization::Context| {let parent=parent;let mut elem=parent.append_element_ns(name.namespace,name.prefix,name.local)?;
            {let elem=&mut elem;(||->::core::result::Result<(),#serialization::Error>#regular_append_attributes)()?;#(#append_attributes)*}
            #serialization::derive_support::field_events::validate_dom_prefixes(elem.as_ref())?;
            {let elem=&mut elem;(||->::core::result::Result<(),#serialization::Error>#regular_append_content)()?;#(#append_content)*}
            ::core::result::Result::Ok(elem)
        })(context);context.leave_element();result
    });
    let write_body = quote!({
        use #serialization::derive_support::dom::{write_name,esc_attr};
        #serialization::derive_support::borrowed_events::validate_name(name)?;
        const {#support::validate_static(#all_names);#(#capture_checks)*}
        let reserved:&[#support::FieldName]=#all_names;#(#validations)*
        context.enter_element()?;
        let __previous_default_namespace=context.has_default_namespace();
        if name.prefix.is_none(){context.replace_default_namespace(name.namespace.is_some());}
        let result=(|| {
            let start=out.len();out.push('<');write_name(name.local,name.prefix,out);
            if let ::core::option::Option::Some(namespace)=name.namespace {
                out.push_str(" xmlns");if let ::core::option::Option::Some(prefix)=name.prefix {out.push(':');out.push_str(prefix);}
                out.push_str("=\"");esc_attr(namespace,out);out.push('"');
            } else {out.push_str(" xmlns=\"\"");}
            (||->::core::result::Result<(),#serialization::Error>#regular_attributes)()?;#(#write_attributes)*
            #serialization::derive_support::field_events::finish_header(out,start)?;
            out.push('>');(||->::core::result::Result<(),#serialization::Error>#regular_content)()?;#(#write_content)*
            out.push_str("</");write_name(name.local,name.prefix,out);out.push('>');
            ::core::result::Result::Ok(())
        })();context.replace_default_namespace(__previous_default_namespace);context.leave_element();result
    });
    let mapping = quote! {
        impl #impl_generics #field_trait for #name #ty_generics #clause {
            #names
            fn validate_fields(&self,reserved:&[#support::FieldName])->::core::result::Result<(),#serialization::Error> {#(#validations)* ::core::result::Result::Ok(())}
            fn write_attributes(&self,out:&mut #module::String,context:&mut #serialization::Context)->::core::result::Result<(),#serialization::Error> #write_attributes_body
            fn write_content(&self,out:&mut #module::String,context:&mut #serialization::Context)->::core::result::Result<(),#serialization::Error> #write_content_body
            fn append_attributes(&self,elem:&mut #dom::ElementMut<'_>,context:&mut #serialization::Context)->::core::result::Result<(),#serialization::Error> #append_attributes_body
            fn append_content(&self,elem:&mut #dom::ElementMut<'_>,context:&mut #serialization::Context)->::core::result::Result<(),#serialization::Error> #append_content_body
        }
        impl #impl_generics #serialization::ToXmlElement for #name #ty_generics #clause {
            #output_constants
            fn append_xml_element_with_context<#lifetime>(&self,parent:&#lifetime mut #dom::NodeMut<'_>,name:#root::model::XmlName<'_>,context:&mut #serialization::Context)->::core::result::Result<#dom::ElementMut<#lifetime>,#serialization::Error> #append_body
            fn write_xml_element_with_context(&self,name:#root::model::XmlName<'_>,out:&mut #module::String,context:&mut #serialization::Context)->::core::result::Result<(),#serialization::Error> #write_body
        }
    };
    let tokens = quote!(#helper_module #mapping #assert_names);
    Ok(Some(WriteElementParts {
        helpers: helper_module,
        where_predicates,
        append_body,
        write_body,
        field_bodies:
            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "No caller reads field_bodies from flatten::expand_write_element; prepare_flatten strips flatten fields before calling to_xml::expand_to_xml_parts.")]
            Some(WriteElementFieldBodies {
                write_attributes: write_attributes_body,
                write_content: write_content_body,
                append_attributes: append_attributes_body,
                append_content: append_content_body,
            }),
        tokens,
    }))
}

pub(super) fn expand_write_events(input: &DeriveInput) -> Result<Option<WriteEventsParts>, Error> {
    let Some(prepared) = prepare_flatten(
        input,
        Mode::WriteEvents,
        crate::to_xml_events::expand_parts,
        |parts, _, _| parts.where_predicates.clone(),
    )?
    else {
        return Ok(None);
    };
    let name = &prepared.input.ident;
    let (impl_generics, ty_generics, _) = prepared.input.generics.split_for_impl();
    let PreparedFlatten {
        module,
        routed,
        generated: regular_parts,
        serialization,
        root,
        support,
        field_trait,
        sets,
        capture_checks,
        where_predicates,
        clause,
        names,
        all_names,
        output_constants,
        lifetime,
        assert_names,
        ..
    } = prepared;
    let inner_helpers = regular_parts.helpers;
    let helper_module = quote!(#inner_helpers mod #module {extern crate alloc;pub(super) use alloc::string::String;});
    let normal_body = regular_parts.source_body;
    let normal_name = regular_parts.source_name_param;
    let source_name_param = format_ident!("__name");
    let mut declarations =
        vec![quote!(let #normal_name=#source_name_param;let mut __source_0=#normal_body;)];
    let mut next =
        vec![quote!(0=>#serialization::EventSource::next_event(&mut __source_0,__events))];
    let mut validations = Vec::new();
    for (index, (field, policy)) in routed.iter().enumerate() {
        let index = index + 1;
        let state = format_ident!("__source_{index}");
        let ident = &field.ident;
        let ty = &field.ty;
        let label = ident.as_ref().expect("named").to_string();
        let include = policy.skip_if.as_ref().map_or_else(
            || quote!(true),
            |predicate| quote!(!#predicate(&self.#ident)),
        );
        let included = format_ident!("__include_{index}");
        declarations.push(quote!(
            let #included=#include;
            let mut #state=if #included {
                #serialization::derive_support::enum_support::Either::Left(<#ty as #field_trait>::fields_source(&self.#ident,#source_name_param))
            } else {
                #serialization::derive_support::enum_support::Either::Right(#serialization::ToXmlEvents::element_source(&(),#source_name_param))
            };
        ));
        next.push(quote!(#index=>#serialization::EventSource::next_event(&mut #state,__events).map_err(|error|error.at_field(#label))));
        validations.push(quote!(if #include {<#ty as #field_trait>::validate_fields(&self.#ident,reserved).map_err(|error|error.at_field(#label))?;}));
    }
    let source_body = quote!({
        const {#support::validate_static(#all_names);#(#capture_checks)*}
        #(#declarations)*
        #serialization::derive_support::field_events::source([#(#sets),*],move |index,__events| {
            match index {#(#next,)* _=>::core::result::Result::Ok(::core::option::Option::None)}
        })
    });
    let mapping = quote! {
        impl #impl_generics #field_trait for #name #ty_generics #clause {
            #names
            fn validate_fields(&self,reserved:&[#support::FieldName])->::core::result::Result<(),#serialization::Error> {#(#validations)* ::core::result::Result::Ok(())}
            fn fields_source<#lifetime>(&#lifetime self,#source_name_param:#root::model::XmlName<#lifetime>)->impl #serialization::EventSource+#lifetime {
                <Self as #serialization::ToXmlEvents>::element_source(self, #source_name_param)
            }
        }
        impl #impl_generics #serialization::ToXmlEvents for #name #ty_generics #clause {
            #output_constants
            fn element_source<#lifetime>(&#lifetime self,#source_name_param:#root::model::XmlName<#lifetime>)->impl #serialization::EventSource+#lifetime #source_body
        }
    };
    let tokens = quote!(#helper_module #mapping #assert_names);
    Ok(Some(WriteEventsParts {
        helpers: helper_module,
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

fn strip_helper_routing(attribute: &mut Attribute) -> Result<(), Error> {
    // #[gamma::skip(cond.always_false, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
    if attribute.path().is_ident(
        // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
        "xml",
    ) {
        let options =
            attribute.parse_args_with(Punctuated::<Meta, syn::Token![,]>::parse_terminated)?;
        let options = options.iter().filter(|option| {
            // #[gamma::skip(logical.and_remove_left, logical.and_to_or, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
            !option.path().is_ident(
                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
                "flatten",
            ) && !option.path().is_ident("catch_all")
        });
        // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
        *attribute = syn::parse_quote!(#[xml(#(#options),*)]);
    }
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "flattening shares one schema across four incremental mappings"
)]
fn prepare_flatten<H>(
    input: &DeriveInput,
    mode: Mode,
    expand_helper: impl FnOnce(&DeriveInput) -> Result<H, Error>,
    helper_bounds: impl FnOnce(&H, &TokenStream, &TokenStream) -> Vec<TokenStream>,
) -> Result<Option<PreparedFlatten<'_, H>>, Error> {
    let Data::Struct(data) = &input.data else {
        return Ok(None);
    };
    let Fields::Named(fields) = &data.fields else {
        return Ok(None);
    };
    let policies = fields
        .named
        .iter()
        .map(|field| parse_field_attrs(&field.attrs))
        .collect::<Result<Vec<_>, _>>()?;
    // #[gamma::skip(cond.always_false, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
    if !policies
        .iter()
        // #[gamma::skip(option.is_some_to_is_none, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
        .any(|policy| policy.flatten || policy.catch_all.is_some())
    {
        return Ok(None);
    }
    let read = matches!(mode, Mode::ReadElement | Mode::ReadEvents);
    let container = parse_container_attrs(&input.attrs)?;
    if container.transparent {
        return Err(Error::new_spanned(
            input,
            "flattened structs cannot be transparent",
        ));
    }
    let mut regular = Vec::new();
    let mut routed = Vec::new();
    let mut catches = AHashSet::new();
    for (field, policy) in fields.named.iter().zip(policies) {
        let skipped = if read {
            policy.skip_read
        } else {
            policy.skip_write
        };
        if (policy.flatten || policy.catch_all.is_some()) && !skipped {
            if policy.attribute
                || policy.text
                || policy.rename.is_some()
                || policy.namespace.is_some()
                || policy.prefix.is_some()
                || !policy.aliases.is_empty()
                || policy.adapter.is_some()
                || policy.read_with.is_some()
                || policy.write_with.is_some()
            {
                return Err(Error::new_spanned(
                    field,
                    "flatten and catch_all fields use their contained mapping names, not field names or adapters",
                ));
            }
            if let Some(category) = &policy.catch_all
                && !catches.insert(category.clone())
            {
                return Err(Error::new_spanned(
                    field,
                    "only one catch-all field is allowed per XML category",
                ));
            }
            routed.push((field, policy));
        } else {
            regular.push(field);
        }
    }
    let name = &input.ident;
    let module = helper_mod_ident(
        match mode {
            Mode::ReadElement => "flatten_read",
            Mode::ReadEvents => "flatten_events",
            Mode::WriteElement => "flatten_write",
            Mode::WriteEvents => "flatten_source",
        },
        name,
    );
    let helper_name = format_ident!("__ExemelFlattenFields_{module}");
    let mut helper: DeriveInput = syn::parse_quote!(struct #helper_name {});
    helper.generics = input.generics.clone();
    if let Some(path) = &container.crate_path {
        let value = path.to_token_stream().to_string();
        helper.attrs.push(syn::parse_quote!(#[xml(crate = #value)]));
    }
    if let Some(rule) = &container.rename_all {
        helper
            .attrs
            .push(syn::parse_quote!(#[xml(rename_all = #rule)]));
    }
    let mut marker = format_ident!("__exemel_marker");
    // #[gamma::skip(relational.eq_to_ne, tag = "timeout", reason = "This mutation exceeds the test time limit.")]
    while fields
        .named
        .iter()
        .any(|field| field.ident.as_ref() == Some(&marker))
    {
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "A name collision must produce a new candidate before the next comparison.")]
        marker = format_ident!("{marker}_");
    }
    let marker_types: Vec<_> = input
        .generics
        .params
        .iter()
        .filter_map(|param| match param {
            GenericParam::Type(param) => {
                let ty = &param.ident;
                Some(quote!(*const #ty))
            }
            GenericParam::Lifetime(param) => {
                let lt = &param.lifetime;
                Some(quote!(&#lt ()))
            }
            GenericParam::Const(_) => None,
        })
        .collect();
    let mut helper_fields = Punctuated::<Field, syn::Token![,]>::new();
    for field in &regular {
        let mut field = (*field).clone();
        for attribute in &mut field.attrs {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Every field option already passed parse_field_attrs; all supported options are valid Meta path, list, or string name-value syntax.")]
            strip_helper_routing(attribute)?;
        }
        helper_fields.push(field);
    }
    if read && container.default.is_some() {
        for (field, _) in &routed {
            let mut field = (*field).clone();
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "This mutation exceeds the test memory limit.")]
            field.attrs = vec![syn::parse_quote!(#[xml(skip)])];
            helper_fields.push(field);
        }
    }
    if read {
        crate::enums::replace_self_in_fields(&mut helper_fields, input);
    }
    helper_fields.push(syn::parse_quote!(#[xml(skip)] #marker: ::core::marker::PhantomData<fn() -> (#(#marker_types,)*)>));
    helper.data = named_struct(helper_fields.clone());
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    let regular_idents: Vec<_> = regular
        .iter()
        .map(|field| field.ident.as_ref().expect("named"))
        .collect();
    let helper_default = if read && let Some(factory) = &container.default {
        helper.attrs.push(syn::parse_quote!(#[xml(default)]));
        let value = factory.as_ref().map_or_else(
            || quote!(::core::default::Default::default()),
            |factory| quote!(#factory()),
        );
        let mut bounds = Vec::new();
        if factory.is_none() {
            bounds.push(quote!(#name #ty_generics: ::core::default::Default));
        }
        let clause = crate::field_spec::build_where_clause(input, &bounds);
        let all_idents = fields
            .named
            .iter()
            .map(|field| field.ident.as_ref().expect("named"));
        quote!(impl #impl_generics ::core::default::Default for #helper_name #ty_generics #clause {
            fn default()->Self {let value:#name #ty_generics = #value; Self {#(#all_idents:value.#all_idents,)* #marker: ::core::marker::PhantomData}}
        })
    } else {
        quote!()
    };
    let mut definition = helper.clone();
    definition.attrs.clear();
    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "definition clones helper, which was constructed from an unqualified private struct template and never received the input visibility.")]
    definition.vis = Visibility::Inherited;
    for field in &mut helper_fields {
        field.attrs.clear();
        field.vis = Visibility::Inherited;
    }
    definition.data = named_struct(helper_fields);
    let generated = expand_helper(&helper)?;
    let (serialization, dom, root) = resolve_paths(container.crate_path.as_ref());
    let support = quote!(#serialization::derive_support::field_routing);
    let field_trait_name = format_ident!("{}", crate::field_mapping::trait_name(mode));
    let field_trait = quote!(#support::#field_trait_name);
    let helper_type = if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "helper_type is emitted only in the read-only bounds, ReadElement body, and ReadEvents body. Its write-mode value is never consumed.")]
    read {
        quote!(#helper_name #ty_generics)
    } else {
        quote!(#module::#helper_name #ty_generics)
    };
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "expand_helper already validated the unchanged named helper and direction, including all field-name policies reused by names.")]
    let normal_names = crate::field_mapping::names(&helper, mode, &support)?;
    let mut sets = vec![normal_names.clone()];
    let mut declarations = vec![quote!(#support::FieldName::Flatten(#normal_names))];
    let mut bounds = helper_bounds(&generated, &helper_type, &field_trait);
    let mut capture_checks = Vec::new();
    for (field, policy) in &routed {
        let ty = &field.ty;
        bounds.push(quote!(#ty:#field_trait));
        sets.push(quote!(<#ty as #field_trait>::NAMES));
        declarations.push(quote!(#support::FieldName::Flatten(<#ty as #field_trait>::NAMES)));
        if let Some(category) = &policy.catch_all {
            let category = format_ident!(
                "{}",
                match category.as_str() {
                    "attributes" => "Attribute",
                    "children" => "Element",
                    _ => "Text",
                }
            );
            capture_checks.push(quote!(#support::validate_capture(<#ty as #field_trait>::NAMES,#support::FieldKind::#category);));
        }
    }
    let where_predicates = mapping_where_predicates(input, &bounds, read);
    let clause = format_where_clause(&where_predicates);
    let own_deny = container.deny_unknown;
    let routed_types = routed.iter().map(|(field, _)| &field.ty);
    let deny = quote!(#own_deny #(|| <#routed_types as #field_trait>::DENY_UNKNOWN)*);
    let strict = if read {
        quote!(const DENY_UNKNOWN:bool=#deny;)
    } else {
        quote!()
    };
    let names = quote! {
        #strict
        const NAMES:&'static [#support::FieldName] = {
            let names:&'static [#support::FieldName]=&[#(#declarations),*];
            #support::validate_static(names);
            #(#capture_checks)*
            names
        };
    };
    let all_names = quote!(&[#(#declarations),*]);
    let local = opt_str_tokens(
        (if read {
            container.read_name.as_deref()
        } else {
            container.write_name.as_deref()
        })
        .or(container.rename.as_deref()),
    );
    let namespace = opt_str_tokens(container.namespace.as_deref());
    let prefix = opt_str_tokens(container.prefix.as_deref());
    let constants = quote!(const ROOT_LOCAL: ::core::option::Option<&'static str>=#local;const ROOT_NAMESPACE: ::core::option::Option<&'static str>=#namespace;);
    let output_constants =
        quote!(#constants const ROOT_PREFIX: ::core::option::Option<&'static str>=#prefix;);
    let source = crate::delegation::source_parameter(input);
    let lifetime = crate::delegation::borrow_lifetime(input);
    let assert_names = input.generics.params.is_empty().then(|| {
        quote!(
            const _:()={#support::validate_static(#all_names);#(#capture_checks)*};
        )
    });
    Ok(Some(PreparedFlatten {
        input,
        container,
        module,
        regular_idents,
        routed,
        helper_default,
        definition,
        generated,
        serialization,
        dom,
        root,
        support,
        field_trait,
        helper_type,
        sets,
        capture_checks,
        where_predicates,
        clause,
        deny,
        names,
        all_names,
        constants,
        output_constants,
        source,
        lifetime,
        assert_names,
    }))
}

#[cfg(test)]
mod tests {
    use super::{Mode, expand, strip_helper_routing};
    use quote::quote;

    #[test]
    fn helper_routing_rejects_malformed_meta_instead_of_panicking() {
        for (mut attribute, message) in [
            (
                syn::parse_quote!(#[xml(default =)]),
                "unexpected end of input, expected an expression",
            ),
            (
                syn::parse_quote!(#[xml(flatten =)]),
                "unexpected end of input, expected an expression",
            ),
        ] {
            let error = strip_helper_routing(&mut attribute)
                .expect_err("routing requires complete meta syntax");
            assert_eq!(error.to_string(), message);
        }
    }

    #[test]
    fn skipped_helper_fields_keep_their_policy_without_recursing_into_routing() {
        for (mut attribute, expected) in [
            (
                syn::parse_quote!(#[xml(flatten, skip_read, default = "empty")]),
                quote!(#[xml(skip_read, default = "empty")]),
            ),
            (
                syn::parse_quote!(#[xml(catch_all = "children", skip_write)]),
                quote!(#[xml(skip_write)]),
            ),
            (syn::parse_quote!(#[cfg(test)]), quote!(#[cfg(test)])),
        ] {
            strip_helper_routing(&mut attribute).expect("valid helper attribute");
            assert_eq!(quote!(#attribute).to_string(), expected.to_string());
        }
    }

    #[test]
    fn flattened_expansion_returns_container_and_helper_errors() {
        let invalid_container = syn::parse_quote! {
            #[xml(namespace = 7)]
            struct Record { #[xml(flatten)] fields: Header }
        };
        let invalid_helper = syn::parse_quote! {
            struct Record {
                #[xml(attribute)] values: Vec<u32>,
                #[xml(flatten)] fields: Header,
            }
        };
        for mode in [
            Mode::ReadElement,
            Mode::ReadEvents,
            Mode::WriteElement,
            Mode::WriteEvents,
        ] {
            for (input, message) in [
                (&invalid_container, "expected string literal"),
                (&invalid_helper, "xml attributes cannot be Vec<T>"),
            ] {
                let error = expand(input, mode).expect_err("invalid flattened mapping");
                assert_eq!(error.to_string(), message);
            }
        }
    }
}
