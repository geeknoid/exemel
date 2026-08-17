//! Derive helper type `FieldSpec`, and the logic that builds and validates it from a struct's
//! fields.

use ahash::{AHashMap as HashMap, AHashSet as HashSet};
use core::iter;

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::{DeriveInput, Error, Field, GenericArgument, Ident, LitStr, PathArguments, Type};

use crate::attrs::parse_field_attrs;
use crate::field_mode::FieldMode;
use crate::kind::Kind;
use crate::value_kind::ValueKind;
use syn::Data;
use syn::TypePath;

pub(super) struct FieldSpec<'a> {
    pub(super) ident: &'a Ident,
    pub(super) kind: Kind,
    pub(super) inner_ty: Type,
    pub(super) mode: FieldMode,
    pub(super) value_kind: ValueKind,
    pub(super) local: String,
    pub(super) namespace: Option<String>,
    pub(super) write_prefix: Option<String>,
    pub(super) policy: crate::xml_attrs::XmlAttrs,
}

impl FieldSpec<'_> {
    pub(super) fn rust_name(&self) -> String {
        ident_xml_name(self.ident)
    }

    pub(super) fn default_value(&self) -> Option<TokenStream> {
        self.policy.default.as_ref().map(|path| {
            path.as_ref().map_or_else(
                || quote!(::core::default::Default::default()),
                |path| quote!(#path()),
            )
        })
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        iter::once(self.local.as_str()).chain(self.policy.aliases.iter().map(String::as_str))
    }
}

fn is_primitive_name(name: &str) -> bool {
    matches!(
        name,
        "str"
            | "bool"
            | "char"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
    )
}

fn is_bare_or_qualified_std_path(
    p: &TypePath,
    roots: &[&str],
    module: &str,
    expected: &str,
) -> bool {
    if p.qself.is_some() {
        return false;
    }
    let segs: Vec<_> = p.path.segments.iter().collect();
    if p.path.leading_colon.is_none() && segs.len() == 1 {
        return segs[0].ident == expected;
    }
    segs.len() == 3
        && segs[0].arguments.is_empty()
        && segs[1].arguments.is_empty()
        && roots.iter().any(|root| segs[0].ident == *root)
        && segs[1].ident == module
        && segs[2].ident == expected
}

fn classify(ty: &Type) -> (Kind, Type) {
    if let Type::Path(p) = ty
        && let Some(seg) = p.path.segments.last()
    {
        let kind = if is_bare_or_qualified_std_path(p, &["core", "std"], "option", "Option") {
            Some(Kind::Optional)
        } else if is_bare_or_qualified_std_path(p, &["alloc", "std"], "vec", "Vec") {
            Some(Kind::Repeated)
        } else {
            None
        };
        if let Some(kind) = kind
            && let PathArguments::AngleBracketed(args) = &seg.arguments
            && let Some(GenericArgument::Type(inner)) = args.args.first()
        {
            return (kind, inner.clone());
        }
    }
    (Kind::Scalar, ty.clone())
}

pub(super) fn ident_xml_name(ident: &Ident) -> String {
    ident.to_string().trim_start_matches("r#").to_owned()
}

pub(super) fn helper_mod_ident(kind: &str, name: &Ident) -> Ident {
    let raw = name.to_string();
    let raw = raw.trim_start_matches("r#");
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in raw.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut cleaned = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            cleaned.push(ch.to_ascii_lowercase());
        } else {
            cleaned.push('_');
        }
    }
    format_ident!("__exemel_derive_{kind}_{cleaned}_{hash:x}")
}

fn is_known_scalar(ty: &Type, generic_type_params: &HashSet<&str>) -> bool {
    let Type::Path(p) = ty else {
        return matches!(ty, Type::Reference(reference) if is_known_scalar(&reference.elem, generic_type_params));
    };
    if p.qself.is_some() {
        return false;
    }
    if p.path.segments.is_empty() {
        return true;
    }
    let segs: Vec<_> = p.path.segments.iter().collect();
    if p.path.leading_colon.is_none() && segs.len() == 1 && segs[0].arguments.is_empty() {
        let name = segs[0].ident.to_string();
        return name == "String"
            || is_primitive_name(&name)
            || generic_type_params.contains(name.as_str());
    }
    if segs.len() == 3
        && segs[0].arguments.is_empty()
        && segs[1].arguments.is_empty()
        && segs[2].arguments.is_empty()
    {
        return ((segs[0].ident == "alloc" || segs[0].ident == "std")
            && segs[1].ident == "string"
            && segs[2].ident == "String")
            || ((segs[0].ident == "core" || segs[0].ident == "std")
                && segs[1].ident == "primitive"
                && is_primitive_name(&segs[2].ident.to_string()));
    }
    false
}

pub(super) fn generic_type_params(input: &DeriveInput) -> Vec<String> {
    input
        .generics
        .type_params()
        .map(|param| param.ident.to_string())
        .collect()
}

/// If `ty` is exactly one of the container's generic type parameters, return its name.
fn simple_type_name(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else {
        return None;
    };
    if p.qself.is_some()
        || p.path.leading_colon.is_some()
        || p.path.segments.len() != 1
        || !p.path.segments[0].arguments.is_empty()
    {
        return None;
    }
    Some(p.path.segments[0].ident.to_string())
}

#[cfg(test)]
fn generic_param_name(ty: &Type, generics: &[String]) -> Option<String> {
    let name = simple_type_name(ty)?;
    generics.contains(&name).then_some(name)
}

fn known_generic_param_name(ty: &Type, generics: &HashSet<&str>) -> Option<String> {
    let name = simple_type_name(ty)?;
    generics.contains(name.as_str()).then_some(name)
}

/// The kind of trait bound a generic type parameter needs, based on how it is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ParamUse {
    /// Used in a scalar position (`ToXmlValue` to write, `FromXmlValue` to read).
    Scalar,
    /// Used in a nested position (`ToXmlElement`/`FromXmlElement`).
    Nested,
}

/// Classify how each generic type parameter is used across the fields, so the right `where` bound
/// can be emitted. A parameter used in both scalar and nested positions gets both bounds.
pub(super) fn param_uses(specs: &[FieldSpec<'_>], generics: &[String]) -> Vec<(String, ParamUse)> {
    let generic_names: HashSet<&str> = generics.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    let mut uses = Vec::new();
    for spec in specs {
        let mut ty = spec.inner_ty.clone();
        if spec.value_kind == ValueKind::Nested {
            while let (Kind::Optional, inner) = classify(&ty) {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The loop must unwrap one optional layer before classifying the type again.")]
                ty = inner;
            }
        }
        if let Some(name) = known_generic_param_name(&ty, &generic_names) {
            let use_kind = if spec.value_kind == ValueKind::Nested {
                ParamUse::Nested
            } else {
                ParamUse::Scalar
            };
            if seen.insert((name.clone(), use_kind)) {
                uses.push((name, use_kind));
            }
        }
    }
    uses
}

/// Build a `where` clause combining the container's own predicates with `extra` predicates
/// (each already a full `T: Bound` token stream). Empty when there are none.
pub(super) fn build_where_clause(input: &DeriveInput, extra: &[TokenStream]) -> TokenStream {
    let mut preds: Vec<TokenStream> = Vec::new();
    if let Some(existing) = &input.generics.where_clause {
        for pred in &existing.predicates {
            preds.push(quote!(#pred));
        }
    }
    preds.extend(extra.iter().cloned());
    if preds.is_empty() {
        quote!()
    } else {
        quote!(where #(#preds),*)
    }
}

pub(super) fn composite_bounds(
    input: &DeriveInput,
    specs: &[FieldSpec<'_>],
    scalar: &TokenStream,
    nested: &TokenStream,
    read: bool,
) -> Vec<TokenStream> {
    let parameters = generic_type_params(input);
    specs
        .iter()
        .filter_map(|spec| {
            if spec.policy.adapter.is_some()
                || (read && (spec.policy.skip_read || spec.policy.read_with.is_some()))
                || (!read && (spec.policy.skip_write || spec.policy.write_with.is_some()))
            {
                return None;
            }
            let ty = &spec.inner_ty;
            let tokens = quote!(#ty).to_string();
            let words: Vec<_> = tokens
                .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .collect();
            if words.iter().any(|word| input.ident == *word)
                || !parameters
                    .iter()
                    .any(|parameter| words.contains(&parameter.as_str()))
            {
                return None;
            }
            let target = if spec.value_kind == ValueKind::Nested {
                nested
            } else {
                scalar
            };
            Some(quote!(#ty: #target))
        })
        .collect()
}

#[cfg(test)]
pub(super) fn named_fields<'a>(
    input: &'a DeriveInput,
    derive: &str,
) -> Result<&'a Punctuated<Field, Comma>, Error> {
    crate::type_model::TypeModel::analyze(input).named_fields(derive)
}

fn field_mode_name(mode: FieldMode) -> &'static str {
    match mode {
        FieldMode::Element => "element",
        FieldMode::Attribute => "attribute",
        FieldMode::Text => "text",
    }
}

#[cfg(test)]
fn field_specs<'a>(
    input: &'a DeriveInput,
    fields: &'a Punctuated<Field, Comma>,
) -> Result<Vec<FieldSpec<'a>>, Error> {
    field_specs_direction(input, fields, crate::mapping_model::Direction::Write)
}

#[expect(
    clippy::too_many_lines,
    reason = "shared field policies and collision validation"
)]
pub(super) fn field_specs_direction<'a>(
    input: &'a DeriveInput,
    fields: &'a Punctuated<Field, Comma>,
    direction: crate::mapping_model::Direction,
) -> Result<Vec<FieldSpec<'a>>, Error> {
    let container = crate::attrs::parse_container_attrs(&input.attrs)?;
    let generics = generic_type_params(input);
    let generic_names: HashSet<&str> = generics.iter().map(String::as_str).collect();
    let mut specs: Vec<FieldSpec<'a>> = Vec::new();
    let mut mappings: HashMap<(FieldMode, String, Option<String>), &Ident> = HashMap::new();
    let mut attribute_prefixes: HashMap<String, (String, &Ident)> = HashMap::new();
    let mut text_seen = false;
    for (index, field) in fields.iter().enumerate() {
        let Some(ident) = field.ident.as_ref() else {
            return Err(Error::new_spanned(
                field,
                "xml derives require named fields",
            ));
        };
        let mut attrs = parse_field_attrs(&field.attrs)?;
        let read = matches!(direction, crate::mapping_model::Direction::Read);
        if let Some(name) = if read {
            &attrs.read_name
        } else {
            &attrs.write_name
        } {
            attrs.rename = Some(name.clone());
        }
        if attrs.rename.is_none()
            && !attrs.text
            && let Some(rule) = &container.rename_all
        {
            attrs.rename = Some(
                crate::naming::rename(&ident_xml_name(ident), rule)
                    .expect("parse_container_attrs validated the rename_all convention"),
            );
        }
        if !read {
            attrs.aliases.clear();
        }
        if attrs.skip_read && attrs.default.is_none() && container.default.is_none() {
            attrs.default = Some(None);
        }
        let skipped = if read {
            attrs.skip_read
        } else {
            attrs.skip_write
        };
        if skipped {
            specs.push(FieldSpec {
                ident,
                kind: Kind::Scalar,
                inner_ty: field.ty.clone(),
                mode: FieldMode::Element,
                value_kind: ValueKind::Nested,
                local: ident_xml_name(ident),
                namespace: None,
                write_prefix: None,
                policy: attrs,
            });
            continue;
        }
        if attrs.prefix.is_some() && attrs.namespace.is_none() {
            return Err(Error::new_spanned(
                field,
                "`xml(prefix = ...)` requires `namespace = ...`",
            ));
        }
        if attrs.attribute && attrs.text {
            return Err(Error::new_spanned(
                field,
                "xml field cannot be both attribute and text",
            ));
        }
        if attrs.nested && attrs.scalar {
            return Err(Error::new_spanned(
                field,
                "xml field cannot be both nested and scalar",
            ));
        }
        let (kind, inner_ty) = if attrs.adapter.is_some() {
            (Kind::Scalar, field.ty.clone())
        } else {
            classify(&field.ty)
        };
        if kind == Kind::Optional && classify(&inner_ty).0 == Kind::Repeated {
            return Err(Error::new_spanned(
                field,
                "optional Vec fields cannot distinguish absent from empty collections; wrap the Vec in a mapped newtype",
            ));
        }
        let mode = if attrs.attribute {
            FieldMode::Attribute
        } else if attrs.text {
            FieldMode::Text
        } else {
            FieldMode::Element
        };
        if mode == FieldMode::Attribute && kind == Kind::Repeated {
            return Err(Error::new_spanned(field, "xml attributes cannot be Vec<T>"));
        }
        if mode == FieldMode::Text {
            if kind == Kind::Repeated {
                return Err(Error::new_spanned(field, "xml text cannot be Vec<T>"));
            }
            let renamed_or_namespaced = attrs.rename.is_some() || attrs.namespace.is_some();
            if
            // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "A prefix without a namespace was rejected above; every remaining prefix has a namespace and therefore renamed_or_namespaced is already true.")]
            renamed_or_namespaced || attrs.prefix.is_some() {
                return Err(Error::new_spanned(
                    field,
                    "xml text fields cannot be renamed or namespaced",
                ));
            }
            if text_seen {
                return Err(Error::new_spanned(
                    field,
                    "only one xml text field is supported",
                ));
            }
            if kind == Kind::Optional {
                return Err(Error::new_spanned(
                    ident,
                    "optional xml text fields cannot distinguish absent text from empty text; use an optional child element instead",
                ));
            }
            text_seen = true;
        }
        let local = attrs
            .rename
            .clone()
            .unwrap_or_else(|| ident_xml_name(ident));
        if mode == FieldMode::Attribute
            && attrs.namespace.is_none()
            && iter::once(&local)
                .chain(&attrs.aliases)
                .any(|name| name == "xmlns")
        {
            return Err(Error::new_spanned(
                field,
                "the unprefixed `xmlns` attribute is reserved for namespace declarations",
            ));
        }
        if mode == FieldMode::Attribute
            && attrs.namespace.as_deref() == Some("http://www.w3.org/2001/XMLSchema-instance")
            && iter::once(&local)
                .chain(&attrs.aliases)
                .any(|name| name == "nil")
        {
            return Err(Error::new_spanned(
                field,
                "the xsi:nil attribute is reserved for optional values; use Option<T> instead",
            ));
        }
        for mapped_name in iter::once(&local).chain(&attrs.aliases) {
            let mapping = (mode, mapped_name.clone(), attrs.namespace.clone());
            if let Some(previous) = mappings.get(&mapping) {
                return Err(Error::new_spanned(
                    field,
                    format!(
                        "duplicate xml {} mapping `{}` also used by field `{}`",
                        field_mode_name(mode),
                        mapped_name,
                        previous
                    ),
                ));
            }
            mappings.insert(mapping, ident);
        }
        let value_kind = if attrs.adapter.is_some() {
            if mode != FieldMode::Element
                || attrs.scalar
                || attrs.read_with.is_some()
                || attrs.write_with.is_some()
            {
                return Err(Error::new_spanned(
                    field,
                    "an incremental adapter requires an element field and cannot be combined with scalar hooks",
                ));
            }
            ValueKind::Nested
        } else if mode != FieldMode::Element
            || attrs.scalar
            || (read && attrs.read_with.is_some())
            || (!read && attrs.write_with.is_some())
        {
            ValueKind::Scalar
        } else if attrs.nested || !is_known_scalar(&inner_ty, &generic_names) {
            ValueKind::Nested
        } else {
            ValueKind::Scalar
        };
        let write_prefix = attrs
            .namespace
            .as_ref()
            .map(|_ns| attrs.prefix.clone().unwrap_or_else(|| format!("ns{index}")));
        if read
            && mode == FieldMode::Element
            && value_kind == ValueKind::Scalar
            && kind != Kind::Repeated
            && attrs.namespace.is_none()
        {
            for name in iter::once(&local).chain(&attrs.aliases) {
                if let Some(previous) =
                    mappings.insert((FieldMode::Attribute, name.clone(), None), ident)
                {
                    return Err(Error::new_spanned(
                        field,
                        format!("attribute fallback `{name}` also belongs to field `{previous}`"),
                    ));
                }
            }
        }
        if mode == FieldMode::Attribute
            && let (Some(namespace), Some(prefix)) = (&attrs.namespace, &write_prefix)
            && let Some((previous_namespace, previous)) = attribute_prefixes.get(prefix)
            && previous_namespace != namespace
        {
            return Err(Error::new_spanned(
                field,
                format!(
                    "attribute namespace prefix `{prefix}` is already used for a different namespace by field `{previous}`"
                ),
            ));
        }
        if mode == FieldMode::Attribute
            && let (Some(namespace), Some(prefix)) = (&attrs.namespace, &write_prefix)
        {
            attribute_prefixes
                .entry(prefix.clone())
                .or_insert_with(|| (namespace.clone(), ident));
        }
        specs.push(FieldSpec {
            ident,
            kind,
            inner_ty,
            mode,
            value_kind,
            local,
            namespace: attrs.namespace.clone(),
            write_prefix,
            policy: attrs,
        });
    }
    Ok(specs)
}

pub(super) fn type_contains_reference(ty: &Type) -> bool {
    match ty {
        Type::Reference(_) => true,
        Type::Path(path) => path.path.segments.iter().any(|segment| {
            if let PathArguments::AngleBracketed(args) = &segment.arguments {
                args.args.iter().any(|arg| {
                    if let GenericArgument::Type(inner) = arg {
                        type_contains_reference(inner)
                    } else {
                        false
                    }
                })
            } else {
                false
            }
        }),
        _ => false,
    }
}

pub(super) fn validate_from_xml_specs(specs: &[FieldSpec<'_>]) -> Result<(), Error> {
    for spec in specs {
        if !spec.policy.skip_read && type_contains_reference(&spec.inner_ty) {
            return Err(Error::new_spanned(
                spec.ident,
                "FromXmlElement cannot derive borrowed field types; use an owned type such as String",
            ));
        }
    }
    Ok(())
}

pub(super) fn format_where_clause(predicates: &[TokenStream]) -> TokenStream {
    if predicates.is_empty() {
        quote!()
    } else {
        quote!(where #(#predicates),*)
    }
}

pub(super) fn mapping_where_predicates(
    input: &DeriveInput,
    extra: &[TokenStream],
    read: bool,
) -> Vec<TokenStream> {
    let container = crate::attrs::parse_container_attrs(&input.attrs).expect("validated container");
    let overrides = if read {
        container.read_bound
    } else {
        container.write_bound
    };
    let mut bounds: Vec<_> = overrides.map_or_else(
        || extra.to_vec(),
        |items| items.iter().map(|item| quote!(#item)).collect(),
    );
    if read {
        if matches!(container.default, Some(None)) {
            let name = &input.ident;
            let (_, generics, _) = input.generics.split_for_impl();
            bounds.push(quote!(#name #generics: ::core::default::Default));
        }
        if let Data::Struct(data) = &input.data {
            for field in &data.fields {
                let attrs = parse_field_attrs(&field.attrs).expect("validated field");
                if matches!(attrs.default, Some(None))
                    || (attrs.skip_read && attrs.default.is_none() && container.default.is_none())
                {
                    let ty = &field.ty;
                    bounds.push(quote!(#ty: ::core::default::Default));
                }
            }
        }
    }
    let mut preds = Vec::new();
    if let Some(existing) = &input.generics.where_clause {
        for pred in &existing.predicates {
            preds.push(quote!(#pred));
        }
    }
    preds.extend(bounds);
    preds
}

pub(super) fn mapping_where_clause(
    input: &DeriveInput,
    extra: &[TokenStream],
    read: bool,
) -> TokenStream {
    format_where_clause(&mapping_where_predicates(input, extra, read))
}

pub(super) fn validate_container_attribute_prefixes(
    container: &crate::container_attrs::ContainerAttrs,
    specs: &[FieldSpec<'_>],
) -> Result<(), Error> {
    let (Some(container_ns), Some(container_prefix)) = (&container.namespace, &container.prefix)
    else {
        return Ok(());
    };
    if let Some(spec) = specs.iter().find(|spec| {
        spec.mode == FieldMode::Attribute
            && spec.write_prefix.as_deref() == Some(container_prefix.as_str())
            && spec.namespace.as_deref() != Some(container_ns.as_str())
    }) {
        return Err(Error::new_spanned(
            spec.ident,
            format!(
                "attribute namespace prefix `{container_prefix}` conflicts with the container namespace prefix"
            ),
        ));
    }
    Ok(())
}

pub(super) fn opt_str_tokens(value: Option<&str>) -> TokenStream {
    if let Some(value) = value {
        let lit = LitStr::new(value, Span::call_site());
        quote!(::core::option::Option::Some(#lit))
    } else {
        quote!(::core::option::Option::None)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use ahash::AHashSet as HashSet;

    use quote::quote;
    use syn::punctuated::Punctuated;
    use syn::{DeriveInput, FieldsUnnamed, Ident, Path, Type, TypePath, parse_quote, parse_str};

    use super::{
        build_where_clause, classify, composite_bounds, field_mode_name, field_specs,
        field_specs_direction, generic_param_name, generic_type_params, helper_mod_ident,
        is_known_scalar, mapping_where_clause, named_fields, param_uses, simple_type_name,
        type_contains_reference, validate_container_attribute_prefixes, validate_from_xml_specs,
    };
    use crate::container_attrs::ContainerAttrs;
    use crate::field_mode::FieldMode;
    use crate::kind::Kind;
    use crate::mapping_model::Direction;
    use crate::value_kind::ValueKind;

    fn di(src: &str) -> DeriveInput {
        parse_str(src).unwrap()
    }

    #[test]
    fn field_specs_return_container_and_field_option_errors() {
        for source in [
            "#[xml(namespace = 7)] struct Record { value: u32 }",
            "struct Record { #[xml(namespace = 7)] value: u32 }",
        ] {
            let input = di(source);
            let fields = named_fields(&input, "FromXmlElement").expect("named fields");
            let result = field_specs_direction(&input, fields, Direction::Read);
            let error = result.err().expect("invalid namespace option");
            assert_eq!(error.to_string(), "expected string literal");
        }
    }

    #[test]
    fn field_specs_preserve_directional_hooks_and_special_field_policies() {
        let input: DeriveInput = parse_quote! {
            #[xml(rename_all = "camelCase")]
            struct Record {
                #[xml(text)] body_text: String,
                #[xml(skip_read, default = "missing", namespace = "urn:state", prefix = "s")]
                r#type: Number,
                #[xml(adapter = "Many")] values: Vec<Vec<Child>>,
                #[xml(read_with = "parse")] read_hook: Custom,
                #[xml(write_with = "format")] write_hook: Custom,
                rows: Vec<Vec<Child>>,
            }
        };
        let fields = named_fields(&input, "FromXmlElement").expect("named fields");
        let read = field_specs_direction(&input, fields, Direction::Read).unwrap();
        let write = field_specs_direction(&input, fields, Direction::Write).unwrap();
        assert_eq!(read[0].local, "body_text");
        assert_eq!(read[1].local, "type");
        assert_eq!(read[1].namespace, None);
        assert_eq!(read[1].write_prefix, None);
        assert_eq!(
            read[1].default_value().unwrap().to_string(),
            quote!(missing()).to_string()
        );
        assert!(matches!(read[2].kind, Kind::Scalar));
        assert!(matches!(read[2].value_kind, ValueKind::Nested));
        assert!(matches!(read[3].value_kind, ValueKind::Scalar));
        assert!(matches!(read[4].value_kind, ValueKind::Nested));
        assert!(matches!(write[3].value_kind, ValueKind::Nested));
        assert!(matches!(write[4].value_kind, ValueKind::Scalar));
        assert!(matches!(read[5].kind, Kind::Repeated));
    }

    #[test]
    fn default_bounds_apply_only_to_readers() {
        let input: DeriveInput = parse_quote! {
            #[xml(default)]
            struct Record<T, U> where T: Clone {
                #[xml(default)] item: T,
                #[xml(skip_read)] ignored: U,
            }
        };
        assert_eq!(
            mapping_where_clause(&input, &[], true).to_string(),
            quote!(where T: Clone, Record<T, U>: ::core::default::Default, T: ::core::default::Default)
                .to_string()
        );
        assert_eq!(
            mapping_where_clause(&input, &[], false).to_string(),
            quote!(where T: Clone).to_string()
        );
    }

    #[test]
    fn attribute_fallback_collides_only_for_unqualified_single_scalar_reads() {
        for (policy, ty, collides) in [
            ("", "u32", true),
            ("", "Option<u32>", true),
            ("", "Vec<u32>", false),
            ("nested", "Child", false),
            (r#"namespace = "urn:child""#, "u32", false),
        ] {
            let input = di(&format!(
                r#"struct Record {{
                    #[xml(attribute, rename = "key")] attribute: u32,
                    #[xml(rename = "key", {policy})] child: {ty},
                }}"#
            ));
            let fields = named_fields(&input, "FromXmlElement").expect("named fields");
            let read = field_specs_direction(&input, fields, Direction::Read);
            assert_eq!(
                read.err().map(|error| error.to_string()).as_deref(),
                collides.then_some("attribute fallback `key` also belongs to field `attribute`")
            );
            assert_eq!(
                field_specs_direction(&input, fields, Direction::Write)
                    .unwrap()
                    .len(),
                2
            );
        }
    }

    #[test]
    fn classify_detects_option_vec_and_scalar() {
        let scalar: Type = parse_str("u32").unwrap();
        assert!(matches!(classify(&scalar).0, Kind::Scalar));
        let opt: Type = parse_str("Option<u32>").unwrap();
        assert!(matches!(classify(&opt).0, Kind::Optional));
        let rep: Type = parse_str("Vec<String>").unwrap();
        assert!(matches!(classify(&rep).0, Kind::Repeated));
        let tuple: Type = parse_str("(u32, u32)").unwrap();
        assert!(matches!(classify(&tuple).0, Kind::Scalar));
        let reference: Type = parse_str("&str").unwrap();
        assert!(matches!(classify(&reference).0, Kind::Scalar));
    }

    #[test]
    fn helper_branches_cover_defensive_type_shapes_and_where_clauses() {
        let empty_path = Type::Path(TypePath {
            attrs: Vec::new(),
            qself: None,
            path: Path {
                leading_colon: None,
                segments: Punctuated::new(),
            },
        });
        assert!(is_known_scalar(&empty_path, &HashSet::new()));

        let qualified: Type = parse_str("<T as Trait>::Assoc").unwrap();
        assert_eq!(generic_param_name(&qualified, &["T".to_string()]), None);
        let qualified: Type = parse_str("<T>::Assoc").unwrap();
        assert_eq!(simple_type_name(&qualified), None);
        let mut synthetic_qself: TypePath = parse_str("<u8>::Assoc").unwrap();
        synthetic_qself.path = parse_str("T").unwrap();
        assert_eq!(simple_type_name(&Type::Path(synthetic_qself)), None);
        let multi_segment: Type = parse_str("std::vec::Vec").unwrap();
        assert_eq!(
            generic_param_name(&multi_segment, &["Vec".to_string()]),
            None
        );
        let tuple: Type = parse_str("(T, T)").unwrap();
        assert_eq!(generic_param_name(&tuple, &["T".to_string()]), None);
        let generic: Type = parse_str("T").unwrap();
        assert_eq!(
            generic_param_name(&generic, &["T".to_string()]),
            Some("T".to_string())
        );

        let generic_where = di("struct S<T> where T: Clone { value: T }");
        let clause =
            build_where_clause(&generic_where, &[quote!(T: ::core::fmt::Display)]).to_string();
        assert!(clause.contains("Clone"), "{clause}");
        assert!(clause.contains("Display"), "{clause}");

        assert_eq!(field_mode_name(FieldMode::Text), "text");
    }

    #[test]
    fn field_specs_and_reference_validation_cover_defensive_branches() {
        let tuple = di("struct T(u32);");
        let fields: FieldsUnnamed = parse_quote!((u32));
        assert!(field_specs(&tuple, &fields.unnamed).is_err());

        let nested_ref: Type = parse_str("Vec<&'a str>").unwrap();
        assert!(type_contains_reference(&nested_ref));
        let lifetime_and_const_args: Type = parse_str("Foo<'a, 3>").unwrap();
        assert!(!type_contains_reference(&lifetime_and_const_args));
    }

    #[test]
    fn helper_module_identifiers_include_case_sensitive_hash() {
        let upper: Ident = parse_str("S").unwrap();
        let lower: Ident = parse_str("s").unwrap();
        assert_ne!(
            helper_mod_ident("to_xml", &upper),
            helper_mod_ident("to_xml", &lower)
        );
    }

    #[test]
    fn indexed_validation_preserves_first_conflict_and_generic_use_order() {
        let duplicate = di(r#"struct S {
                #[xml(rename = "same")] first: String,
                #[xml(rename = "other")] middle: String,
                #[xml(rename = "same")] last: String
            }"#);
        let duplicate_error = field_specs(&duplicate, named_fields(&duplicate, "test").unwrap())
            .err()
            .expect("duplicate mapping must be rejected");
        assert!(duplicate_error.to_string().contains("field `first`"));

        let prefix = di(r#"struct S {
                #[xml(attribute, namespace = "urn:first", prefix = "p")] first: String,
                #[xml(attribute, namespace = "urn:first", prefix = "p")] same_namespace: String,
                #[xml(attribute, namespace = "urn:last", prefix = "p")] last: String
            }"#);
        let prefix_error = field_specs(&prefix, named_fields(&prefix, "test").unwrap())
            .err()
            .expect("conflicting prefix must be rejected");
        assert!(prefix_error.to_string().contains("field `first`"));

        let generics = di(r"struct S<A, B, C> {
                first: A,
                #[xml(nested)] second: Vec<Option<B>>,
                third: A,
                #[xml(scalar)] composite: Vec<Option<C>>,
                value: &str,
            }");
        let specs = field_specs(&generics, named_fields(&generics, "test").unwrap()).unwrap();
        assert_eq!(
            param_uses(&specs, &generic_type_params(&generics)),
            vec![
                ("A".to_owned(), crate::field_spec::ParamUse::Scalar),
                ("B".to_owned(), crate::field_spec::ParamUse::Nested),
            ]
        );
        assert!(matches!(
            specs[1].value_kind,
            crate::value_kind::ValueKind::Nested
        ));
        assert!(matches!(specs[4].value_kind, ValueKind::Scalar));
    }

    #[test]
    fn composite_bounds_follow_generic_use_and_directional_field_policies() {
        let input = di(r#"struct Record<Data_Item, Other> {
                #[xml(scalar)] scalar: Wrapper<Data_Item>,
                #[xml(nested)] nested: Option<crate::Wrapper<Data_Item>>,
                #[xml(nested)] concrete: Wrapper<String>,
                #[xml(nested)] collision: Wrapper<Data_ItemExtra>,
                #[xml(nested)] recursive: Box<Record<Data_Item>>,
                #[xml(adapter = "crate::adapter")] adapted: Wrapper<Data_Item>,
                #[xml(scalar, skip_read)] write_only: WriteOnly<Data_Item>,
                #[xml(scalar, skip_write)] read_only: ReadOnly<Data_Item>,
                #[xml(scalar, read_with = "crate::read")] custom_read: CustomRead<Data_Item>,
                #[xml(scalar, write_with = "crate::write")] custom_write: CustomWrite<Data_Item>,
                #[xml(nested)] both: Pair<Data_Item, Other>,
            }"#);
        let fields = named_fields(&input, "test").unwrap();
        let bounds = |direction| {
            let specs = field_specs_direction(&input, fields, direction).unwrap();
            composite_bounds(
                &input,
                &specs,
                &quote!(Scalar),
                &quote!(Nested),
                matches!(direction, Direction::Read),
            )
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
        };
        assert_eq!(
            bounds(Direction::Read),
            [
                "Wrapper < Data_Item > : Scalar",
                "crate :: Wrapper < Data_Item > : Nested",
                "ReadOnly < Data_Item > : Scalar",
                "CustomWrite < Data_Item > : Scalar",
                "Pair < Data_Item , Other > : Nested",
            ]
        );
        assert_eq!(
            bounds(Direction::Write),
            [
                "Wrapper < Data_Item > : Scalar",
                "crate :: Wrapper < Data_Item > : Nested",
                "WriteOnly < Data_Item > : Scalar",
                "CustomRead < Data_Item > : Scalar",
                "Pair < Data_Item , Other > : Nested",
            ]
        );
    }

    #[test]
    fn type_shape_classification_recognizes_only_bare_and_standard_paths() {
        for option_path in [
            "Option<u8>",
            "core::option::Option<u8>",
            "::core::option::Option<u8>",
            "std::option::Option<u8>",
            "::std::option::Option<u8>",
        ] {
            let ty: Type = parse_str(option_path).unwrap();
            let (kind, inner) = classify(&ty);
            assert!(matches!(kind, Kind::Optional), "{option_path}");
            assert_eq!(quote!(#inner).to_string(), "u8", "{option_path}");
        }

        for vec_path in [
            "Vec<String>",
            "alloc::vec::Vec<String>",
            "::alloc::vec::Vec<String>",
            "std::vec::Vec<String>",
            "::std::vec::Vec<String>",
        ] {
            let ty: Type = parse_str(vec_path).unwrap();
            let (kind, inner) = classify(&ty);
            assert!(matches!(kind, Kind::Repeated), "{vec_path}");
            assert_eq!(quote!(#inner).to_string(), "String", "{vec_path}");
        }

        for shadowed_container in [
            "my_mod::Option<u8>",
            "support::Option<u8>",
            "::Option<u8>",
            "my_mod::Vec<String>",
            "::Vec<String>",
            "<Foo as Bar>::Option<u8>",
            "<Foo as Bar>::Vec<String>",
            "Option<'static, u8>",
        ] {
            let ty: Type = parse_str(shadowed_container).unwrap();
            assert!(
                matches!(classify(&ty).0, Kind::Scalar),
                "{shadowed_container} must not be classified as standard Option/Vec"
            );
        }

        let generics = HashSet::from(["T"]);
        for known_scalar in [
            "String",
            "alloc::string::String",
            "::alloc::string::String",
            "std::string::String",
            "::std::string::String",
            "u32",
            "core::primitive::u32",
            "::core::primitive::bool",
            "std::primitive::str",
            "&str",
            "T",
        ] {
            let ty: Type = parse_str(known_scalar).unwrap();
            assert!(
                is_known_scalar(&ty, &generics),
                "{known_scalar} should be recognized as scalar"
            );
        }

        for shadowed_scalar in [
            "my_mod::String",
            "support::String",
            "::String",
            "my_mod::u32",
            "other::T",
            "::T",
            "T<u8>",
            "<Foo as Bar>::String",
            "<Foo as Bar>::T",
        ] {
            let ty: Type = parse_str(shadowed_scalar).unwrap();
            assert!(
                !is_known_scalar(&ty, &generics),
                "{shadowed_scalar} must not be classified as a known scalar or generic param"
            );
        }
    }

    #[test]
    fn raw_identifiers_and_helper_names_preserve_xml_and_rust_spelling() {
        let input = di("struct S { r#type: String, under_score: String }");
        let specs = field_specs(&input, named_fields(&input, "test").unwrap()).unwrap();
        assert_eq!(specs[0].local, "type");
        assert_eq!(specs[1].local, "under_score");

        let raw: Ident = parse_str("r#type").unwrap();
        let helper = helper_mod_ident("to_xml", &raw).to_string();
        assert_eq!(helper, "__exemel_derive_to_xml_type_a79439ef7bfa9c2d");
        let underscored: Ident = parse_str("under_score").unwrap();
        let helper = helper_mod_ident("to_xml", &underscored).to_string();
        assert!(helper.contains("_under_score_"), "{helper}");
        let unicode: Ident = parse_str("élément").unwrap();
        let helper = helper_mod_ident("to_xml", &unicode).to_string();
        assert!(helper.contains("_l_ment_"), "{helper}");
    }

    #[test]
    fn empty_where_clause_and_named_field_diagnostics_are_exact() {
        assert!(build_where_clause(&di("struct S { value: u8 }"), &[]).is_empty());
        let tuple = di("struct S(u8);");
        let error = named_fields(&tuple, "ToXmlElement")
            .err()
            .expect("tuple struct must be rejected");
        assert_eq!(error.to_string(), "ToXmlElement requires named fields");
        let enumeration = di("enum S { A }");
        let error = named_fields(&enumeration, "FromXmlElement")
            .err()
            .expect("enum must be rejected");
        assert_eq!(error.to_string(), "FromXmlElement requires a struct");
        assert_eq!(field_mode_name(FieldMode::Element), "element");
        assert_eq!(field_mode_name(FieldMode::Attribute), "attribute");
        let qualified: Type = parse_str("<T as Trait>::Assoc").unwrap();
        assert_eq!(simple_type_name(&qualified), None);
        let multi_segment: Type = parse_str("std::vec::Vec").unwrap();
        assert_eq!(simple_type_name(&multi_segment), None);
        let tuple: Type = parse_str("(u8, u16)").unwrap();
        assert_eq!(simple_type_name(&tuple), None);
    }

    #[test]
    fn field_value_kinds_and_reference_search_consider_every_nested_type() {
        let input = di(r"struct S {
                #[xml(attribute)] attr: Custom,
                #[xml(scalar)] scalar: Custom,
                nested: Custom,
                optional: Option<String>
            }");
        let specs = field_specs(&input, named_fields(&input, "test").unwrap()).unwrap();
        assert!(matches!(specs[0].value_kind, ValueKind::Scalar));
        assert!(matches!(specs[1].value_kind, ValueKind::Scalar));
        assert!(matches!(specs[2].value_kind, ValueKind::Nested));
        assert!(matches!(specs[3].value_kind, ValueKind::Scalar));

        let reference_in_later_segment: Type = parse_str("Outer<u8>::Inner<&'static str>").unwrap();
        assert!(type_contains_reference(&reference_in_later_segment));
        let reference_in_one_argument: Type = parse_str("Pair<u8, &'static str>").unwrap();
        assert!(type_contains_reference(&reference_in_one_argument));
        let tuple: Type = parse_str("(u8, u16)").unwrap();
        assert!(!is_known_scalar(&tuple, &HashSet::new()));
        validate_from_xml_specs(&specs).unwrap();
    }

    #[test]
    fn container_prefix_conflicts_compare_the_actual_namespace() {
        let input = di(r#"struct S {
                #[xml(attribute, namespace = "urn:other", prefix = "p")]
                value: String
            }"#);
        let specs = field_specs(&input, named_fields(&input, "test").unwrap()).unwrap();
        let container = ContainerAttrs {
            namespace: Some("urn:root".to_owned()),
            prefix: Some("p".to_owned()),
            ..ContainerAttrs::default()
        };
        assert_eq!(
            validate_container_attribute_prefixes(&container, &specs)
                .unwrap_err()
                .to_string(),
            "attribute namespace prefix `p` conflicts with the container namespace prefix"
        );

        let matching = di(r#"struct S {
                #[xml(attribute, namespace = "urn:root", prefix = "p")]
                value: String
            }"#);
        let matching_specs =
            field_specs(&matching, named_fields(&matching, "test").unwrap()).unwrap();
        validate_container_attribute_prefixes(&container, &matching_specs).unwrap();
    }

    #[test]
    fn unnamed_field_error_is_exact() {
        let input = di("struct S(u8);");
        let fields: FieldsUnnamed = parse_quote!((u8));
        let error = field_specs(&input, &fields.unnamed)
            .err()
            .expect("unnamed fields must be rejected");
        assert_eq!(error.to_string(), "xml derives require named fields");
    }

    #[test]
    fn std_path_classification_rejects_qself_extra_segments_generic_prefixes_and_wrong_names() {
        let generics = HashSet::from(["T"]);

        for non_optional in [
            "<Foo>::Option<u8>",
            "<Foo as std::option>::Option<u8>",
            "<Foo as std::vec>::Vec<u8>",
            "std::option::Option::Extra<u8>",
            "std<u8>::option::Option<u8>",
            "std::option<u8>::Option<u8>",
            "other::option::Option<u8>",
            "std::other::Option<u8>",
            "std::option::Other<u8>",
        ] {
            let ty: Type = parse_str(non_optional).expect("type parses");
            assert!(
                classify(&ty).0 == Kind::Scalar,
                "{non_optional} must not classify as Option"
            );
        }

        for non_scalar in [
            "<Foo>::String",
            "<Foo as std::string>::String",
            "<Foo as std::primitive>::u32",
            "std::string::String::Extra",
            "std<u8>::string::String",
            "std::string<u8>::String",
            "std::string::String<u8>",
            "other::string::String",
            "std::other::String",
            "std::string::Other",
            "other::primitive::u32",
            "std::other::u32",
            "std::primitive::Other",
        ] {
            let ty: Type = parse_str(non_scalar).expect("type parses");
            assert!(
                !is_known_scalar(&ty, &generics),
                "{non_scalar} must not classify as a known scalar"
            );
        }

        for non_simple in ["<Foo>::T", "::T", "T<u8>"] {
            let ty: Type = parse_str(non_simple).expect("type parses");
            assert_eq!(
                simple_type_name(&ty),
                None,
                "{non_simple} must not match simple_type_name"
            );
        }
    }

    #[test]
    fn unprefixed_xmlns_rejection_is_scoped_to_unnamespaced_attributes_and_aliases() {
        let element = di("struct S { xmlns: String }");
        field_specs(&element, named_fields(&element, "test").expect("fields"))
            .expect("element named xmlns is allowed");

        let namespaced_attr = di(r#"struct S {
                #[xml(attribute, namespace = "urn:example", prefix = "p")]
                xmlns: String
            }"#);
        field_specs(
            &namespaced_attr,
            named_fields(&namespaced_attr, "test").expect("fields"),
        )
        .expect("namespaced attribute named xmlns is allowed");

        let aliased_attr = di(r#"struct S {
                #[xml(attribute, alias = "xmlns")]
                other: String
            }"#);
        let error = field_specs_direction(
            &aliased_attr,
            named_fields(&aliased_attr, "test").expect("fields"),
            crate::mapping_model::Direction::Read,
        )
        .err()
        .expect("unprefixed attribute alias named xmlns must be rejected");
        assert_eq!(
            error.to_string(),
            "the unprefixed `xmlns` attribute is reserved for namespace declarations"
        );
    }
}
