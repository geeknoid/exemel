//! Code generation for `#[derive(ToXmlElement)]`.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{DeriveInput, Error, Ident, Path};

use crate::dom_path::resolve_paths;
use crate::field_mapping::{WriteElementFieldBodies, WriteElementParts};
use crate::field_mode::FieldMode;
use crate::field_spec::{
    FieldSpec, ParamUse, format_where_clause, helper_mod_ident, mapping_where_predicates,
    opt_str_tokens,
};
use crate::kind::Kind;
use crate::mapping_model::{Direction, MappingModel};
use crate::value_kind::ValueKind;
use syn::Lifetime;

/// Escape a string for an attribute-value context at codegen time (mirrors the generated
/// `esc_attr`), used to pre-flatten constant namespace declarations into tag literals.
fn cg_esc_attr(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            other => out.push(other),
        }
    }
    out
}

/// The flattened open and close tags for a scalar element field, with the constant
/// namespace declaration (if any) merged into the open tag.
fn scalar_element_tags(spec: &FieldSpec<'_>) -> (String, String) {
    let name = spec
        .write_prefix
        .as_deref()
        .map_or_else(|| spec.local.clone(), |p| format!("{p}:{}", spec.local));
    let open = if let Some(ns) = &spec.namespace {
        let decl = spec.write_prefix.as_deref().map_or_else(
            || format!("xmlns=\"{}\"", cg_esc_attr(ns)),
            |p| format!("xmlns:{p}=\"{}\"", cg_esc_attr(ns)),
        );
        format!("<{name} {decl}>")
    } else {
        format!("<{name}>")
    };
    (open, format!("</{name}>"))
}

/// The flattened attribute framing ` name="` for an attribute field.
fn attr_open(spec: &FieldSpec<'_>) -> String {
    let name = spec
        .write_prefix
        .as_deref()
        .map_or_else(|| spec.local.clone(), |p| format!("{p}:{}", spec.local));
    format!(" {name}=\"")
}

/// Emit code that writes a scalar `value` into `out`, escaping for the given context.
fn gen_scalar_value(
    value: &TokenStream,
    attr_ctx: bool,
    serialization: &Path,
    hook: Option<&Path>,
) -> TokenStream {
    let display = hook.map_or_else(
        || quote!(#serialization::ToXmlValue::xml_value(#value)),
        |path| quote!(#path(#value).map_err(__custom_error)?),
    );
    if attr_ctx {
        quote! { context.write_attribute(&#display, out)?; }
    } else {
        quote! { context.write_text(&#display, out)?; }
    }
}

fn to_xml_helper_module(module: &Ident) -> TokenStream {
    quote! {
        mod #module {
            extern crate alloc;
            pub(super) use alloc::string::String;
        }
    }
}

pub(super) fn gen_write_attribute(
    spec: &FieldSpec<'_>,
    module: &Ident,
    serialization: &Path,
) -> TokenStream {
    let ident = spec.ident;
    let open = attr_open(spec);
    match spec.kind {
        Kind::Scalar => {
            let value = gen_scalar_value(
                &quote!(&self.#ident),
                true,
                serialization,
                spec.policy.write_with.as_ref(),
            );
            quote! {
                out.push_str(#open);
                #value
                out.push('"');
            }
        }
        Kind::Optional => {
            let value = gen_scalar_value(
                &quote!(value),
                true,
                serialization,
                spec.policy.write_with.as_ref(),
            );
            quote! {
                if let ::core::option::Option::Some(value) = &self.#ident {
                    out.push_str(#open);
                    #value
                    out.push('"');
                }
            }
        }
        Kind::Repeated => quote! {
            let _ = ::core::marker::PhantomData::<#module::String>;
        },
    }
}

fn gen_write_element(spec: &FieldSpec<'_>, serialization: &Path, root: &Path) -> TokenStream {
    let ident = spec.ident;
    let local = &spec.local;
    let ns = opt_str_tokens(spec.namespace.as_deref());
    let prefix = opt_str_tokens(spec.write_prefix.as_deref());
    if let Some(adapter) = &spec.policy.adapter {
        return quote!(#adapter::write_element(&self.#ident, #root::model::XmlName { local: #local, namespace: #ns, prefix: #prefix }, out, context)?;);
    }
    if spec.value_kind == ValueKind::Scalar {
        // Keep constant framing and write scalar content directly into the caller's string.
        let (open, close) = scalar_element_tags(spec);
        let open = if spec.namespace.is_none() {
            let reset = format!("<{} xmlns=\"\">", spec.local);
            quote!(if context.has_default_namespace() { #reset } else { #open })
        } else {
            quote!(#open)
        };
        let write_self = gen_scalar_value(
            &quote!(&self.#ident),
            false,
            serialization,
            spec.policy.write_with.as_ref(),
        );
        let write_val = gen_scalar_value(
            &quote!(value),
            false,
            serialization,
            spec.policy.write_with.as_ref(),
        );
        let write_self = scalar_scope(
            &quote! {
                out.push_str(#open);
                #write_self
                out.push_str(#close);
            },
            serialization,
        );
        let write_val = scalar_scope(
            &quote! {
                out.push_str(#open);
                #write_val
                out.push_str(#close);
            },
            serialization,
        );
        return match spec.kind {
            Kind::Scalar => quote! {
                #write_self
            },
            Kind::Optional => quote! {
                if let ::core::option::Option::Some(value) = &self.#ident {
                    #write_val
                }
            },
            Kind::Repeated => quote! {
                for (index, value) in self.#ident.iter().enumerate() {
                    context.collection_entries(index.saturating_add(1))
                        .map_err(|error| error.at_index(index))?;
                    (|| -> ::core::result::Result<(), #serialization::Error> {
                        #write_val
                        ::core::result::Result::Ok(())
                    })().map_err(|error| error.at_index(index))?;
                }
            },
        };
    }
    match spec.kind {
        Kind::Scalar => quote! {
            #serialization::ToXmlElement::write_xml_element_with_context(&self.#ident, #root::model::XmlName { local: #local, namespace: #ns, prefix: #prefix }, out, context)?;
        },
        Kind::Optional => quote! {
            if self.#ident.is_some() {
                #serialization::ToXmlElement::write_xml_element_with_context(&self.#ident, #root::model::XmlName { local: #local, namespace: #ns, prefix: #prefix }, out, context)?;
            }
        },
        Kind::Repeated => quote! {
            for (index, value) in self.#ident.iter().enumerate() {
                context.collection_entries(index.saturating_add(1))
                    .map_err(|error| error.at_index(index))?;
                #serialization::ToXmlElement::write_xml_element_with_context(value, #root::model::XmlName { local: #local, namespace: #ns, prefix: #prefix }, out, context)
                    .map_err(|error| error.at_index(index))?;
            }
        },
    }
}

pub(super) fn gen_write_text(spec: &FieldSpec<'_>, serialization: &Path) -> TokenStream {
    let ident = spec.ident;
    match spec.kind {
        Kind::Scalar => gen_scalar_value(
            &quote!(&self.#ident),
            false,
            serialization,
            spec.policy.write_with.as_ref(),
        ),
        Kind::Optional => {
            let value = gen_scalar_value(
                &quote!(value),
                false,
                serialization,
                spec.policy.write_with.as_ref(),
            );
            quote! {
                if let ::core::option::Option::Some(value) = &self.#ident {
                    #value
                }
            }
        }
        Kind::Repeated => quote! {},
    }
}

fn scalar_scope(body: &TokenStream, serialization: &Path) -> TokenStream {
    quote! {
        context.enter_element()?;
        let result = (|| -> ::core::result::Result<(), #serialization::Error> {
            #body
            ::core::result::Result::Ok(())
        })();
        context.leave_element();
        result?;
    }
}

fn field_scope(body: &TokenStream, spec: &FieldSpec<'_>, serialization: &Path) -> TokenStream {
    let field = spec.rust_name();
    let ident = spec.ident;
    let body = spec.policy.skip_if.as_ref().map_or_else(
        || body.clone(),
        |path| quote!(if !#path(&self.#ident) { #body }),
    );
    let custom_error = spec
        .policy
        .write_with
        .as_ref()
        .map(|_| quote!(let __custom_error = #serialization::Error::custom;));
    quote! {
        (|| -> ::core::result::Result<(), #serialization::Error> {
            #custom_error
            #body
            ::core::result::Result::Ok(())
        })().map_err(|error| error.at_field(#field))?;
    }
}

fn dom_scalar(value: &TokenStream, serialization: &Path, hook: Option<&Path>) -> TokenStream {
    let display = hook.map_or_else(
        || quote!(#serialization::ToXmlValue::xml_value(#value)),
        |path| quote!(#path(#value).map_err(__custom_error)?),
    );
    quote! {
        let mut text = String::new();
        context.format(&#display, &mut text)?;
    }
}

fn gen_dom_field(spec: &FieldSpec<'_>, serialization: &Path, root: &Path) -> TokenStream {
    let ident = spec.ident;
    if let Some(adapter) = &spec.policy.adapter {
        let local = &spec.local;
        let ns = opt_str_tokens(spec.namespace.as_deref());
        let prefix = opt_str_tokens(spec.write_prefix.as_deref());
        return quote!(#adapter::append_element(&self.#ident, &mut elem.as_node_mut(), #root::model::XmlName { local: #local, namespace: #ns, prefix: #prefix }, context)?;);
    }
    let local = &spec.local;
    let ns = opt_str_tokens(spec.namespace.as_deref());
    let prefix = opt_str_tokens(spec.write_prefix.as_deref());
    match spec.mode {
        FieldMode::Attribute => {
            let set = |value| {
                let text = dom_scalar(&value, serialization, spec.policy.write_with.as_ref());
                quote! {
                    #text
                    elem.set_attribute_ns(#ns, #prefix, #local, &text)?;
                }
            };
            match spec.kind {
                Kind::Scalar => set(quote!(&self.#ident)),
                Kind::Optional => {
                    let set = set(quote!(value));
                    quote!(if let ::core::option::Option::Some(value) = &self.#ident { #set })
                }
                Kind::Repeated => quote! {},
            }
        }
        FieldMode::Text => {
            let append = |value| {
                let text = dom_scalar(&value, serialization, spec.policy.write_with.as_ref());
                quote! {
                    #text
                    elem.append_text(&text)?;
                }
            };
            match spec.kind {
                Kind::Scalar => append(quote!(&self.#ident)),
                Kind::Optional => {
                    let append = append(quote!(value));
                    quote!(if let ::core::option::Option::Some(value) = &self.#ident { #append })
                }
                Kind::Repeated => quote! {},
            }
        }
        FieldMode::Element => {
            let append = if spec.value_kind == ValueKind::Nested {
                quote! {
                    #serialization::ToXmlElement::append_xml_element_with_context(value, &mut elem.as_node_mut(), #root::model::XmlName { local: #local, namespace: #ns, prefix: #prefix }, context)?;
                }
            } else {
                let text = dom_scalar(
                    &quote!(value),
                    serialization,
                    spec.policy.write_with.as_ref(),
                );
                scalar_scope(
                    &quote! {
                        let child_namespace: ::core::option::Option<&str> = #ns;
                        let child_prefix: ::core::option::Option<&str> = #prefix;
                        let mut child = elem.append_element_ns(child_namespace, child_prefix, #local)?;
                        #text
                        child.append_text(&text)?;
                    },
                    serialization,
                )
            };
            match spec.kind {
                Kind::Scalar => quote! {
                    let value = &self.#ident;
                    #append
                },
                Kind::Optional => {
                    if spec.value_kind == ValueKind::Nested {
                        quote! {
                            if self.#ident.is_some() {
                                let value = &self.#ident;
                                #append
                            }
                        }
                    } else {
                        quote!(if let ::core::option::Option::Some(value) = &self.#ident { #append })
                    }
                }
                Kind::Repeated => quote! {
                    for (index, value) in self.#ident.iter().enumerate() {
                        context.collection_entries(index.saturating_add(1))
                            .map_err(|error| error.at_index(index))?;
                        (|| -> ::core::result::Result<(), #serialization::Error> {
                            #append
                            ::core::result::Result::Ok(())
                        })().map_err(|error| error.at_index(index))?;
                    }
                },
            }
        }
    }
}

fn gen_attr_ns_decls(specs: &[FieldSpec<'_>], serialization: &Path) -> Vec<TokenStream> {
    let mut seen = Vec::<(String, String)>::new();
    let mut decls = Vec::new();
    for spec in specs
        .iter()
        .filter(|spec| spec.mode == FieldMode::Attribute)
    {
        let (Some(ns), Some(prefix)) = (&spec.namespace, &spec.write_prefix) else {
            continue;
        };
        if seen.iter().any(|(p, u)|
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "MappingModel validates that each attribute prefix binds exactly one namespace URI before this generator receives the field specs.")]
            p == prefix && u == ns)
        {
            continue;
        }
        seen.push((prefix.clone(), ns.clone()));
        decls.push(quote! {
            if prefix == ::core::option::Option::Some(#prefix)
                && namespace != ::core::option::Option::Some(#ns)
            {
                return ::core::result::Result::Err(
                    #serialization::Error::mapping("conflicting namespace prefix")
                );
            }
            if namespace != ::core::option::Option::Some(#ns)
                || prefix != ::core::option::Option::Some(#prefix)
            {
                out.push_str(" xmlns:");
                out.push_str(#prefix);
                out.push_str("=\"");
                esc_attr(#ns, out);
                out.push('"');
            }
        });
    }
    decls
}

pub(super) fn derive_to_xml_element_tokens(input: &DeriveInput) -> TokenStream {
    match expand_to_xml_parts(input)
        .and_then(|parts| crate::remote::augment_write_element(input, parts))
    {
        Ok(ts) => quote!(const _: () = { #ts };),
        Err(e) => e.to_compile_error(),
    }
}

/// Slack for the scaffolding that surrounds the fields but is not attributable to any one of them:
/// the container's own open and close tags. Sized for a typical short element name rather than
/// computed, because the estimate is a hint and a long name costs one extra growth at worst.
const CONTAINER_SLACK: usize = 32;

/// Slack for one field's serialized *value*, over and above the markup around it whose length is
/// known exactly. Eight bytes covers a small integer, a bool, or a short string; longer values grow
/// the string on demand.
const VALUE_SLACK: usize = 8;

/// Slack for a field whose markup length is not known at expansion time — a repeated field, or one
/// serialized through a nested `ToXmlElement` impl. Both emit an unpredictable number of bytes, so this is
/// a flat guess at one small element's worth rather than an estimate of the whole.
const OPAQUE_FIELD_SLACK: usize = 16;

/// Estimate the output-string capacity to reserve up front (§12.6). A pure performance hint: any
/// value is correct because the string grows on demand, so the emitted XML is identical regardless
/// of the estimate.
fn estimate_capacity(specs: &[FieldSpec<'_>]) -> usize {
    let mut hint = CONTAINER_SLACK;
    for spec in specs {
        hint += match spec.mode {
            FieldMode::Attribute => attr_open(spec).len() + VALUE_SLACK,
            FieldMode::Element if spec.value_kind == ValueKind::Scalar => {
                let (open, close) = scalar_element_tags(spec);
                open.len() + close.len() + VALUE_SLACK
            }
            _ => OPAQUE_FIELD_SLACK,
        };
    }
    hint
}

#[cfg(test)]
pub(super) fn expand_to_xml(input: &DeriveInput) -> Result<TokenStream, Error> {
    expand_to_xml_parts(input).map(|parts| parts.tokens)
}

#[expect(
    clippy::too_many_lines,
    reason = "the generated writer template is clearer kept in one quote block"
)]
pub(super) fn expand_to_xml_parts(input: &DeriveInput) -> Result<WriteElementParts, Error> {
    if let Some(parts) = crate::flatten::expand_write_element(input)? {
        return Ok(parts);
    }
    if let Some(parts) = crate::conversions::expand_write_element(input)? {
        return Ok(parts);
    }
    if let Some(parts) = crate::enums::expand_write_element(input)? {
        return Ok(parts);
    }
    let model = MappingModel::analyze(input, "ToXmlElement", Direction::Write)?;
    if let Some(parts) = crate::delegation::to_element(&model) {
        return Ok(parts);
    }
    let input = model.ty.input;
    let name = &input.ident;
    let container = model.container;
    let specs: Vec<_> = model
        .fields
        .into_iter()
        .filter(|spec| !spec.policy.skip_write)
        .collect();
    let module = helper_mod_ident("to_xml", name);
    let (serialization, dom, root) = resolve_paths(container.crate_path.as_ref());
    let root_local = opt_str_tokens(container.rename.as_deref());
    let root_namespace = opt_str_tokens(container.namespace.as_deref());
    let root_prefix = if
    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Container parsing rejects prefixes without namespaces; when namespace is absent prefix is also absent and opt_str_tokens returns the same None tokens.")]
    container.namespace.is_some() {
        opt_str_tokens(container.prefix.as_deref())
    } else {
        quote!(::core::option::Option::None)
    };
    let attr_ns_decls = gen_attr_ns_decls(&specs, &serialization);
    let attr_writes: Vec<_> = specs
        .iter()
        .filter(|spec| spec.mode == FieldMode::Attribute)
        .map(|spec| {
            field_scope(
                &gen_write_attribute(spec, &module, &serialization),
                spec,
                &serialization,
            )
        })
        .collect();
    let content_writes: Vec<_> = specs
        .iter()
        .filter_map(|spec| match spec.mode {
            FieldMode::Element => Some(field_scope(
                &gen_write_element(spec, &serialization, &root),
                spec,
                &serialization,
            )),
            FieldMode::Text => Some(field_scope(
                &gen_write_text(spec, &serialization),
                spec,
                &serialization,
            )),
            FieldMode::Attribute => None,
        })
        .collect();
    let dom_attrs: Vec<_> = specs
        .iter()
        .filter(|spec| spec.mode == FieldMode::Attribute)
        .map(|spec| {
            field_scope(
                &gen_dom_field(spec, &serialization, &root),
                spec,
                &serialization,
            )
        })
        .collect();
    let dom_content: Vec<_> = specs
        .iter()
        .filter(|spec| spec.mode != FieldMode::Attribute)
        .map(|spec| {
            field_scope(
                &gen_dom_field(spec, &serialization, &root),
                spec,
                &serialization,
            )
        })
        .collect();
    let mut to_bounds: Vec<TokenStream> = model
        .param_uses
        .into_iter()
        .map(|(name, use_kind)| {
            let ident = format_ident!("{name}");
            match use_kind {
                ParamUse::Scalar => quote!(#ident: #serialization::ToXmlValue),
                ParamUse::Nested => quote!(#ident: #serialization::ToXmlElement),
            }
        })
        .collect();
    to_bounds.extend(crate::field_spec::composite_bounds(
        input,
        &specs,
        &quote!(#serialization::ToXmlValue),
        &quote!(#serialization::ToXmlElement),
        false,
    ));
    let where_predicates = mapping_where_predicates(input, &to_bounds, false);
    let augmented_where = format_where_clause(&where_predicates);
    let (impl_generics, ty_generics, _where_clause) = input.generics.split_for_impl();
    let helper_module = to_xml_helper_module(&module);
    let mut borrow_name = String::from("__exemel_parent");
    // #[gamma::skip(cond.negate, iter.any_to_all, relational.eq_to_ne, tag = "outofmem", reason = "This mutation exceeded the run's memory budget.")]
    while input
        .generics
        .lifetimes()
        .any(|param| param.lifetime.ident == borrow_name)
    {
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "The generated lifetime must change on every collision.")]
        borrow_name.push('_');
    }
    let parent_lifetime = Lifetime::new(&format!("'{borrow_name}"), name.span());

    // Length pre-sizing (§12.6): estimate the output size from the constant framing plus a
    // small per-field value allowance, so `to_xml_element_string` reserves once instead of re-growing.
    let capacity_hint = estimate_capacity(&specs);

    let append_body = quote!({
        #[allow(
            unused_imports,
            reason = "generated DOM writer imports String only when scalar fields are present"
        )]
        use #module::String;
        context.enter_element()?;
        let result = (|context: &mut #serialization::Context| {
            let parent = parent;
            let mut elem = parent.append_element_ns(name.namespace, name.prefix, name.local)?;
            #(#dom_attrs)*
            #(#dom_content)*
            ::core::result::Result::Ok(elem)
        })(context);
        context.leave_element();
        result
    });
    let write_body = quote!({
        // The non-generic helpers live once per crate in the runtime crate (a glob import so
        // unused ones raise no warning); the generic value writers below stay inline.
        use #serialization::derive_support::dom::*;
        #serialization::derive_support::borrowed_events::validate_name(name)?;
        let #root::model::XmlName { local, namespace, prefix } = name;

        context.enter_element()?;
        let __previous_default_namespace = context.has_default_namespace();
        if prefix.is_none() {
            context.replace_default_namespace(namespace.is_some());
        }
        let result = (|| {
            out.push('<');
            write_name(local, prefix, out);
            if let ::core::option::Option::Some(namespace) = namespace {
                match prefix {
                    ::core::option::Option::Some(prefix) => {
                        out.push_str(" xmlns:");
                        out.push_str(prefix);
                        out.push_str("=\"");
                    }
                    ::core::option::Option::None => out.push_str(" xmlns=\""),
                }
                esc_attr(namespace, out);
                out.push('"');
            } else if prefix.is_none() && __previous_default_namespace {
                out.push_str(" xmlns=\"\"");
            }
            #(#attr_ns_decls)*
            #(#attr_writes)*
            out.push('>');
            #(#content_writes)*
            out.push_str("</");
            write_name(local, prefix, out);
            out.push('>');
            ::core::result::Result::Ok(())
        })();
        context.replace_default_namespace(__previous_default_namespace);
        context.leave_element();
        result
    });
    let field_namespace_scope = (!attr_ns_decls.is_empty()).then(|| {
        quote!(
            let namespace: ::core::option::Option<&str>=::core::option::Option::None;
            let prefix: ::core::option::Option<&str>=::core::option::Option::None;
        )
    });
    let write_attributes = quote!({
        use #serialization::derive_support::dom::*;
        #field_namespace_scope
        #(#attr_ns_decls)* #(#attr_writes)*
        ::core::result::Result::Ok(())
    });
    let write_content = quote!({
        use #serialization::derive_support::dom::*;
        #(#content_writes)*
        ::core::result::Result::Ok(())
    });
    let append_attributes = quote!({
        #[allow(
            unused_imports,
            reason = "generated DOM attribute writer imports String only when scalar attributes are present"
        )]
        use #module::String;
        #(#dom_attrs)*
        ::core::result::Result::Ok(())
    });
    let append_content = quote!({
        #[allow(
            unused_imports,
            reason = "generated DOM content writer imports String only when scalar content is present"
        )]
        use #module::String;
        #(#dom_content)*
        ::core::result::Result::Ok(())
    });
    let field_impl =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "MappingModel::analyze already validated the container and named-field attributes for Direction::Write on the same input, so impl_fields cannot fail here.")]
        crate::field_mapping::impl_fields(
            input,
            crate::enums::Mode::WriteElement,
            &serialization,
            &augmented_where,
            &quote! {
                fn write_attributes(&self, out: &mut #module::String, context: &mut #serialization::Context) -> ::core::result::Result<(), #serialization::Error> #write_attributes
                fn write_content(&self, out: &mut #module::String, context: &mut #serialization::Context) -> ::core::result::Result<(), #serialization::Error> #write_content
                fn append_attributes(&self, elem: &mut #dom::ElementMut<'_>, context: &mut #serialization::Context) -> ::core::result::Result<(), #serialization::Error> #append_attributes
                fn append_content(&self, elem: &mut #dom::ElementMut<'_>, context: &mut #serialization::Context) -> ::core::result::Result<(), #serialization::Error> #append_content
            },
        )?;

    let tokens = quote! {
        #helper_module

        impl #impl_generics #serialization::ToXmlElement for #name #ty_generics #augmented_where {
            const ROOT_LOCAL: ::core::option::Option<&'static str> = #root_local;
            const ROOT_NAMESPACE: ::core::option::Option<&'static str> = #root_namespace;
            const ROOT_PREFIX: ::core::option::Option<&'static str> = #root_prefix;

            fn to_xml_document(&self, root: #root::model::XmlName<'_>)
                -> ::core::result::Result<#dom::Document, #serialization::Error> {
                let mut doc = #dom::Document::new()?;
                let local = match #root_local {
                    ::core::option::Option::Some(local) => local,
                    ::core::option::Option::None => root.local,
                };
                self.append_xml_element(&mut doc.root_mut().into_node(), #root::model::XmlName { local, namespace: <Self as #serialization::ToXmlElement>::ROOT_NAMESPACE.or(root.namespace), prefix: <Self as #serialization::ToXmlElement>::ROOT_PREFIX.or(root.prefix) })?;
                ::core::result::Result::Ok(doc)
            }

            fn append_xml_element_with_context<#parent_lifetime>(
                &self,
                parent: &#parent_lifetime mut #dom::NodeMut<'_>,
                name: #root::model::XmlName<'_>,
                context: &mut #serialization::Context,
            ) -> ::core::result::Result<#dom::ElementMut<#parent_lifetime>, #serialization::Error> #append_body

            fn to_xml_element_string(&self, root: #root::model::XmlName<'_>) -> ::core::result::Result<#module::String, #serialization::Error> {
                let mut out = #module::String::with_capacity(#capacity_hint);
                let __exemel_root_local = match #root_local {
                    ::core::option::Option::Some(local) => local,
                    ::core::option::Option::None => root.local,
                };
                self.write_xml_element(#root::model::XmlName { local: __exemel_root_local, namespace: <Self as #serialization::ToXmlElement>::ROOT_NAMESPACE.or(root.namespace), prefix: <Self as #serialization::ToXmlElement>::ROOT_PREFIX.or(root.prefix) }, &mut out)?;
                ::core::result::Result::Ok(out)
            }

            fn write_xml_element_with_context(
                &self,
                name: #root::model::XmlName<'_>,
                out: &mut #module::String,
                context: &mut #serialization::Context,
            ) -> ::core::result::Result<(), #serialization::Error> #write_body
        }

        #field_impl
    };
    Ok(WriteElementParts {
        helpers: helper_module,
        where_predicates,
        append_body,
        write_body,
        field_bodies: Some(WriteElementFieldBodies {
            write_attributes,
            write_content,
            append_attributes,
            append_content,
        }),
        tokens,
    })
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::assertions_on_result_states,
        reason = "test code"
    )]

    use quote::quote;
    use syn::{DeriveInput, Ident, Type, parse_str};

    use super::{cg_esc_attr, expand_to_xml, gen_dom_field, gen_scalar_value, scalar_element_tags};
    use crate::field_mode::FieldMode;
    use crate::field_spec::FieldSpec;
    use crate::kind::Kind;
    use crate::value_kind::ValueKind;

    fn di(src: &str) -> DeriveInput {
        parse_str(src).unwrap()
    }

    #[test]
    fn to_xml_expands_attributes_text_and_namespaces() {
        let input = di(
            r#"struct S { #[xml(attribute)] id: u32, #[xml(text)] text: String, #[xml(namespace = "urn:x", prefix = "x")] name: String }"#,
        );
        let ts = expand_to_xml(&input).unwrap().to_string();
        assert!(ts.contains("to_xml"));
        // Constant flattening: the text field escapes through `write_text`, and the
        // namespaced element's framing is flattened into a constant literal.
        assert!(ts.contains("write_text"));
        assert!(ts.contains("xmlns"));
    }

    #[test]
    fn dom_writers_cover_shapes_that_validation_rejects() {
        let ident: Ident = parse_str("field").unwrap();
        let spec = |kind, mode| FieldSpec {
            ident: &ident,
            kind,
            inner_ty: parse_str::<Type>("String").unwrap(),
            mode,
            value_kind: ValueKind::Scalar,
            local: "field".into(),
            namespace: None,
            write_prefix: None,
            policy: crate::xml_attrs::XmlAttrs::default(),
        };
        let serialization = parse_str("exemel::serialization").unwrap();
        let root = parse_str("exemel").unwrap();
        let dom = |kind, mode| gen_dom_field(&spec(kind, mode), &serialization, &root).to_string();
        assert_eq!(dom(Kind::Repeated, FieldMode::Attribute), "");
        assert_eq!(dom(Kind::Repeated, FieldMode::Text), "");
        let optional = dom(Kind::Optional, FieldMode::Text);
        assert!(
            optional.contains("Option :: Some (value) = & self . field"),
            "{optional}"
        );
        assert!(
            optional.contains("elem . append_text (& text)"),
            "{optional}"
        );
    }

    #[test]
    fn to_xml_accepts_enum_and_tuple_struct() {
        assert!(expand_to_xml(&di("enum E { A }")).is_ok());
        assert!(expand_to_xml(&di("struct T(u32, u32);")).is_ok());
    }

    #[test]
    fn special_characters_in_namespace_are_escaped_in_codegen() {
        let input =
            di(r#"struct S { #[xml(namespace = "urn:a&b<c>d", prefix = "p")] name: String }"#);
        let to = expand_to_xml(&input).unwrap().to_string();
        assert!(
            to.contains("&amp;"),
            "namespace should be attribute-escaped: {to}"
        );
    }

    #[test]
    fn attr_ns_decls_handles_unnamespaced_duplicates_shared_uris_and_following_prefixes() {
        let input = di(r#"struct S {
            #[xml(attribute)] plain: String,
            #[xml(attribute, namespace = "urn:a", prefix = "a")] a1: String,
            #[xml(attribute, namespace = "urn:a", prefix = "a")] a2: String,
            #[xml(attribute, namespace = "urn:a", prefix = "a2")] a3: String,
            #[xml(attribute, namespace = "urn:b", prefix = "b")] b1: String,
        }"#);
        let model = crate::mapping_model::MappingModel::analyze(
            &input,
            "ToXmlElement",
            crate::mapping_model::Direction::Write,
        )
        .unwrap();
        let serialization = parse_str("exemel::serialization").unwrap();
        let decls: Vec<String> = super::gen_attr_ns_decls(&model.fields, &serialization)
            .into_iter()
            .map(|tokens| tokens.to_string())
            .collect();
        assert_eq!(decls.len(), 3, "{decls:?}");
        assert!(decls[0].contains("\"a\"") && decls[0].contains("\"urn:a\""));
        assert!(decls[1].contains("\"a2\"") && decls[1].contains("\"urn:a\""));
        assert!(decls[2].contains("\"b\"") && decls[2].contains("\"urn:b\""));
    }

    #[test]
    fn codegen_attribute_escaping_is_exact_for_every_special_character() {
        assert_eq!(
            cg_esc_attr("a&<>\u{22}\t\n\rb"),
            "a&amp;&lt;&gt;&quot;&#9;&#10;&#13;b"
        );
        assert_eq!(cg_esc_attr("plain"), "plain");
    }

    #[test]
    fn scalar_codegen_contexts_are_exact() {
        let value = quote!(&self.value);
        let serialization = parse_str("exemel::serialization").unwrap();
        let text = gen_scalar_value(&value, false, &serialization, None).to_string();
        assert!(text.contains("context . write_text"), "{text}");
        assert!(
            text.contains("exemel :: serialization :: ToXmlValue :: xml_value"),
            "{text}"
        );
        assert!(!text.contains("write !"), "{text}");

        let attr = gen_scalar_value(&value, true, &serialization, None).to_string();
        assert!(attr.contains("context . write_attribute"), "{attr}");
    }

    #[test]
    fn optional_text_codegen_uses_text_escaping_not_attribute_escaping() {
        let ident = parse_str("text").unwrap();
        let spec = FieldSpec {
            ident: &ident,
            kind: Kind::Optional,
            inner_ty: parse_str("String").unwrap(),
            mode: FieldMode::Text,
            value_kind: ValueKind::Scalar,
            local: "text".to_owned(),
            namespace: None,
            write_prefix: None,
            policy: crate::xml_attrs::XmlAttrs::default(),
        };
        let output = super::gen_write_text(&spec, &parse_str("exemel::serialization").unwrap());
        let expected = quote! {
            if let ::core::option::Option::Some(value) = &self.text {
                context.write_text(&exemel::serialization::ToXmlValue::xml_value(value), out)?;
            }
        };
        assert_eq!(output.to_string(), expected.to_string());
    }

    #[test]
    fn scalar_element_tags_default_namespace_without_prefix() {
        // A namespaced scalar element field with no prefix emits a default `xmlns=`
        // declaration (the defensive branch not reachable through the public attribute
        // syntax, which always assigns a prefix).
        let ident: Ident = parse_str("field").unwrap();
        let inner_ty: Type = parse_str("String").unwrap();
        let spec = FieldSpec {
            policy: crate::xml_attrs::XmlAttrs::default(),
            ident: &ident,
            kind: Kind::Scalar,
            inner_ty,
            mode: FieldMode::Element,
            value_kind: ValueKind::Scalar,
            local: "field".into(),
            namespace: Some("urn:d".into()),
            write_prefix: None,
        };
        let (open, close) = scalar_element_tags(&spec);
        assert_eq!(open, r#"<field xmlns="urn:d">"#);
        assert_eq!(close, "</field>");
    }

    #[test]
    fn element_and_text_values_use_text_escaping_and_roots_keep_runtime_namespaces() {
        let input = di(r"
            struct Plain {
                element: String,
                optional_element: Option<String>,
                #[xml(text)]
                text: String,
                number: u32,
            }
        ");
        let tokens = expand_to_xml(&input).unwrap().to_string();
        assert!(
            tokens.matches("context . write_text").count() >= 3,
            "element and text strings use text escaping: {tokens}"
        );
        assert!(
            !tokens.contains("context . write_attribute (& self . element"),
            "element text must not use attribute escaping: {tokens}"
        );
        assert!(
            !tokens.contains("context . write_attribute (value"),
            "optional element text must not use attribute escaping: {tokens}"
        );
        assert!(
            tokens.contains("ROOT_NAMESPACE . or (root . namespace)")
                && tokens.contains("ROOT_PREFIX . or (root . prefix)"),
            "roots without overrides retain the supplied namespace and prefix: {tokens}"
        );
    }
}
