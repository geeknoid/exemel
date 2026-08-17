//! Parsing of `#[xml(...)]` attributes on containers and fields.

use proc_macro2::Span;
use syn::{Attribute, Error, LitStr, Path};

use crate::container_attrs::ContainerAttrs;
use crate::xml_attrs::XmlAttrs;
use crate::xml_name::{validate_namespace_binding, validated_ncname};
use syn::WhereClause;

/// A meta path rendered as the user wrote it, for a diagnostic that names what was not understood.
fn path_name(path: &Path) -> String {
    path.segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

#[expect(
    clippy::too_many_lines,
    reason = "container options share one attribute parser"
)]
pub(super) fn parse_container_attrs(attrs: &[Attribute]) -> Result<ContainerAttrs, Error> {
    let mut out = ContainerAttrs::default();
    let (mut namespace_lit, mut prefix_lit) = (None, None);
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("xml")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("deny_unknown") {
                out.deny_unknown = true;
                Ok(())
            } else if meta.path.is_ident("transparent") {
                out.transparent = true;
                Ok(())
            } else if meta.path.is_ident("default") {
                out.default = Some(if meta.input.peek(syn::Token![=]) {
                    Some(
                        {
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The immediately preceding equals-token peek guarantees meta.value consumes equals successfully; later literal and path parsing remain fallible.")]
                            meta.value()?
                        }
                        .parse::<LitStr>()?
                        .parse()?,
                    )
                } else {
                    None
                });
                Ok(())
            } else if meta.path.is_ident("rename_all") {
                let value = meta.value()?.parse::<LitStr>()?;
                crate::naming::rename(
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "rename validates the rule independently of its input text and this probe discards every successful rendered value.")]
                    "",
                    &value.value(),
                )
                .map_err(|message| meta.error(message))?;
                out.rename_all = Some(value.value());
                Ok(())
            } else if meta.path.is_ident("tag") {
                out.tag = Some(validated_ncname(&meta.value()?.parse::<LitStr>()?)?);
                Ok(())
            } else if meta.path.is_ident("content") {
                out.content = Some(validated_ncname(&meta.value()?.parse::<LitStr>()?)?);
                Ok(())
            } else if meta.path.is_ident("tag_child") {
                out.child_tag = true;
                Ok(())
            } else if meta.path.is_ident("late_tag") {
                out.late_tag = true;
                Ok(())
            } else if meta.path.is_ident("untagged") {
                out.untagged = true;
                Ok(())
            } else if meta.path.is_ident("from") {
                out.from = Some(meta.value()?.parse::<LitStr>()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("try_from") {
                out.try_from = Some(meta.value()?.parse::<LitStr>()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("into") {
                out.into = Some(meta.value()?.parse::<LitStr>()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("remote") {
                out.remote = Some(meta.value()?.parse::<LitStr>()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("bound") {
                meta.parse_nested_meta(|direction| {
                    let value = direction.value()?.parse::<LitStr>()?;
                    let bounds = if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "syn accepts where followed only by whitespace as an empty predicate list, identical to this empty override branch.")]
                    value.value().trim().is_empty() {
                        Vec::new()
                    } else {
                        let clause: WhereClause =
                            syn::parse_str(&format!("where {}", value.value()))?;
                        clause.predicates.into_iter().collect()
                    };
                    if direction.path.is_ident("read") || direction.path.is_ident("deserialize") {
                        out.read_bound = Some(bounds);
                    } else if direction.path.is_ident("write")
                        || direction.path.is_ident("serialize")
                    {
                        out.write_bound = Some(bounds);
                    } else {
                        return Err(direction.error("expected read or write bound"));
                    }
                    Ok(())
                })
            } else if meta.path.is_ident("rename") {
                if meta.input.peek(syn::Token![=]) {
                    out.rename = Some(validated_ncname(
                        &{
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "This branch is entered only after peek equals succeeds; meta.value only consumes that equals token.")]
                            meta.value()?
                        }
                        .parse::<LitStr>()?,
                    )?);
                    Ok(())
                } else {
                    meta.parse_nested_meta(|direction| {
                        let name = validated_ncname(&direction.value()?.parse::<LitStr>()?)?;
                        if direction.path.is_ident("read") || direction.path.is_ident("deserialize")
                        {
                            out.read_name = Some(name);
                        } else if direction.path.is_ident("write")
                            || direction.path.is_ident("serialize")
                        {
                            out.write_name = Some(name);
                        } else {
                            return Err(direction.error("expected read or write name"));
                        }
                        Ok(())
                    })
                }
            } else if meta.path.is_ident("namespace") {
                let namespace = meta.value()?.parse::<LitStr>()?;
                out.namespace = Some(namespace.value());
                namespace_lit = Some(namespace);
                Ok(())
            } else if meta.path.is_ident("prefix") {
                let prefix = meta.value()?.parse::<LitStr>()?;
                out.prefix = Some(validated_ncname(&prefix)?);
                prefix_lit = Some(prefix);
                Ok(())
            } else if meta.path.is_ident("crate") || meta.path.is_ident("crate_path") {
                let path = meta.value()?.parse::<LitStr>()?;
                out.crate_path = Some(path.parse()?);
                Ok(())
            } else {
                Err(meta.error(format!(
                    "unsupported container xml attribute `{}`; expected one of \
                     `deny_unknown`, `transparent`, `rename`, `namespace`, `prefix`, `crate`",
                    path_name(&meta.path)
                )))
            }
        })?;
    }
    if out.prefix.is_some() && out.namespace.is_none() {
        return Err(Error::new(
            prefix_lit
                .as_ref()
                .map_or_else(Span::call_site, LitStr::span),
            "`xml(prefix = ...)` requires `namespace = ...`",
        ));
    }
    validate_namespace_binding(namespace_lit.as_ref(), prefix_lit.as_ref())?;
    Ok(out)
}

#[expect(
    clippy::too_many_lines,
    reason = "field options share one attribute parser"
)]
pub(super) fn parse_field_attrs(attrs: &[Attribute]) -> Result<XmlAttrs, Error> {
    let mut out = XmlAttrs::default();
    let (mut namespace_lit, mut prefix_lit) = (None, None);
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("xml")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("attribute") {
                out.attribute = true;
                Ok(())
            } else if meta.path.is_ident("text") {
                out.text = true;
                Ok(())
            } else if meta.path.is_ident("rename") {
                if meta.input.peek(syn::Token![=]) {
                    out.rename = Some(validated_ncname(
                        &{
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "This branch is entered only after peek equals succeeds; meta.value only consumes that equals token.")]
                            meta.value()?
                        }
                        .parse::<LitStr>()?,
                    )?);
                    Ok(())
                } else {
                    meta.parse_nested_meta(|direction| {
                        let name = validated_ncname(&direction.value()?.parse::<LitStr>()?)?;
                        if direction.path.is_ident("read") || direction.path.is_ident("deserialize")
                        {
                            out.read_name = Some(name);
                        } else if direction.path.is_ident("write")
                            || direction.path.is_ident("serialize")
                        {
                            out.write_name = Some(name);
                        } else {
                            return Err(direction.error("expected read or write name"));
                        }
                        Ok(())
                    })
                }
            } else if meta.path.is_ident("alias") {
                out.aliases
                    .push(validated_ncname(&meta.value()?.parse::<LitStr>()?)?);
                Ok(())
            } else if meta.path.is_ident("default") {
                out.default = Some(if meta.input.peek(syn::Token![=]) {
                    Some(
                        {
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The immediately preceding equals-token peek guarantees meta.value consumes equals successfully; later literal and path parsing remain fallible.")]
                            meta.value()?
                        }
                        .parse::<LitStr>()?
                        .parse()?,
                    )
                } else {
                    None
                });
                Ok(())
            } else if meta.path.is_ident("skip") {
                out.skip_read = true;
                out.skip_write = true;
                Ok(())
            } else if meta.path.is_ident("skip_read") || meta.path.is_ident("skip_deserializing") {
                out.skip_read = true;
                Ok(())
            } else if meta.path.is_ident("skip_write") || meta.path.is_ident("skip_serializing") {
                out.skip_write = true;
                Ok(())
            } else if meta.path.is_ident("skip_if") || meta.path.is_ident("skip_serializing_if") {
                out.skip_if = Some(meta.value()?.parse::<LitStr>()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("namespace") {
                let namespace = meta.value()?.parse::<LitStr>()?;
                out.namespace = Some(namespace.value());
                namespace_lit = Some(namespace);
                Ok(())
            } else if meta.path.is_ident("prefix") {
                let prefix = meta.value()?.parse::<LitStr>()?;
                out.prefix = Some(validated_ncname(&prefix)?);
                prefix_lit = Some(prefix);
                Ok(())
            } else if meta.path.is_ident("nested") {
                out.nested = true;
                Ok(())
            } else if meta.path.is_ident("scalar") {
                out.scalar = true;
                Ok(())
            } else if meta.path.is_ident("read_with") || meta.path.is_ident("deserialize_with") {
                out.read_with = Some(meta.value()?.parse::<LitStr>()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("write_with") || meta.path.is_ident("serialize_with") {
                out.write_with = Some(meta.value()?.parse::<LitStr>()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("with") {
                let path: Path = meta.value()?.parse::<LitStr>()?.parse()?;
                let mut read = path.clone();
                read.segments.push(syn::parse_quote!(read));
                let mut write = path;
                write.segments.push(syn::parse_quote!(write));
                out.read_with = Some(read);
                out.write_with = Some(write);
                Ok(())
            } else if meta.path.is_ident("adapter") {
                out.adapter = Some(meta.value()?.parse::<LitStr>()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("non_replayable") {
                out.non_replayable = true;
                Ok(())
            } else if meta.path.is_ident("borrow") {
                out.borrow = true;
                Ok(())
            } else if meta.path.is_ident("getter") {
                out.getter = Some(meta.value()?.parse::<LitStr>()?.parse()?);
                Ok(())
            } else if meta.path.is_ident("flatten") {
                out.flatten = true;
                Ok(())
            } else if meta.path.is_ident("catch_all") {
                let category = meta.value()?.parse::<LitStr>()?;
                if !matches!(
                    category.value().as_str(),
                    "attributes" | "children" | "text"
                ) {
                    return Err(meta.error("catch_all requires attributes, children, or text"));
                }
                out.catch_all = Some(category.value());
                Ok(())
            } else {
                Err(meta.error(format!(
                    "unsupported field xml attribute `{}`; expected one of `attribute`, `text`, \
                     `rename`, `namespace`, `prefix`, `nested`, `scalar`",
                    path_name(&meta.path)
                )))
            }
        })?;
    }
    validate_namespace_binding(namespace_lit.as_ref(), prefix_lit.as_ref())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        clippy::assertions_on_result_states,
        reason = "test code"
    )]

    use quote::ToTokens as _;
    use syn::{DeriveInput, Field, parse_quote, parse_str};

    use super::{parse_container_attrs, parse_field_attrs};
    use syn::Data;
    use syn::WhereClause;

    #[test]
    fn empty_bound_overrides_and_rename_validation_preserve_parser_contracts() {
        for whitespace in ["", " ", "\t\r\n"] {
            let input = di(&format!(
                "#[xml(bound(read = {whitespace:?}, write = {whitespace:?}))] struct Record<T> {{ value: T }}"
            ));
            let attrs = parse_container_attrs(&input.attrs).expect("empty overrides are valid");
            assert!(attrs.read_bound.expect("explicit read override").is_empty());
            assert!(
                attrs
                    .write_bound
                    .expect("explicit write override")
                    .is_empty()
            );
            let clause: WhereClause =
                syn::parse_str(&format!("where {whitespace}")).expect("empty where clause");
            assert!(clause.predicates.is_empty());
        }
        for rule in [
            "lowercase",
            "UPPERCASE",
            "snake_case",
            "SCREAMING_SNAKE_CASE",
            "kebab-case",
            "SCREAMING-KEBAB-CASE",
            "PascalCase",
            "camelCase",
            "unknown",
        ] {
            assert_eq!(
                crate::naming::rename("", rule).map(|_| ()),
                crate::naming::rename("xyzzy", rule).map(|_| ()),
                "the probe value must not affect convention validation"
            );
        }
    }

    fn di(src: &str) -> DeriveInput {
        parse_str(src).unwrap()
    }

    #[test]
    fn container_rename_to_invalid_name_is_rejected() {
        let input = di("#[xml(rename = \"bad name\")] struct S { x: u32 }");
        assert!(parse_container_attrs(&input.attrs).is_err());
        let prefixed = di("#[xml(rename = \"p:name\")] struct S { x: u32 }");
        assert!(parse_container_attrs(&prefixed.attrs).is_err());
        let ok = di("#[xml(rename = \"good\")] struct S { x: u32 }");
        assert!(parse_container_attrs(&ok.attrs).is_ok());
    }

    #[test]
    fn field_prefix_with_colon_is_rejected() {
        // A namespace prefix must be an NCName: a colon is not allowed.
        let bad: Field = parse_quote! {
            #[xml(namespace = "urn:x", prefix = "bad:pre")]
            x: u32
        };
        assert!(parse_field_attrs(&bad.attrs).is_err());
        // A plain prefix is accepted.
        let ok: Field = parse_quote! {
            #[xml(namespace = "urn:x", prefix = "pre")]
            x: u32
        };
        assert!(parse_field_attrs(&ok.attrs).is_ok());

        let renamed: Field = parse_quote! {
            #[xml(rename = "pre:x")]
            x: u32
        };
        assert!(parse_field_attrs(&renamed.attrs).is_err());
    }

    #[test]
    fn field_prefix_missing_equals_returns_the_value_parser_error() {
        let field: Field = parse_quote! {
            #[xml(namespace = "urn:prefix", prefix)]
            value: u32
        };
        let error = parse_field_attrs(&field.attrs)
            .err()
            .expect("prefix must have an equals token");
        assert_eq!(error.to_string(), "expected `=`");
    }

    #[test]
    fn field_prefix_integer_returns_the_literal_parser_error() {
        let field: Field = parse_quote! {
            #[xml(namespace = "urn:prefix", prefix = 7)]
            value: u32
        };
        let error = parse_field_attrs(&field.attrs)
            .err()
            .expect("prefix must be a string literal");
        assert_eq!(error.to_string(), "expected string literal");
    }

    #[test]
    fn reserved_and_empty_namespace_bindings_are_rejected() {
        const XML: &str = "http://www.w3.org/XML/1998/namespace";
        const XMLNS: &str = "http://www.w3.org/2000/xmlns/";
        let cases = [
            (Some(""), None, false),
            (Some(XMLNS), None, false),
            (Some(XMLNS), Some("x"), false),
            (Some("urn:x"), Some("xmlns"), false),
            (Some("urn:x"), Some("xml"), false),
            (Some(XML), None, false),
            (Some(XML), Some("x"), false),
            (Some(XML), Some("xml"), true),
            (Some("urn:x"), Some("x"), true),
            (Some("urn:x"), None, true),
            (None, None, true),
        ];
        for (namespace, prefix, ok) in cases {
            let mut options = Vec::new();
            if let Some(namespace) = namespace {
                options.push(format!("namespace = {namespace:?}"));
            }

            if let Some(prefix) = prefix {
                options.push(format!("prefix = {prefix:?}"));
            }
            let options = options.join(", ");
            let container = di(&format!("#[xml({options})] struct S {{ x: u32 }}"));
            let field = di(&format!("struct S {{ #[xml({options})] x: u32 }}"));
            let Data::Struct(data) = &field.data else {
                unreachable!()
            };
            let field = data.fields.iter().next().unwrap();
            assert_eq!(
                parse_container_attrs(&container.attrs).is_ok(),
                ok,
                "{options}"
            );
            assert_eq!(parse_field_attrs(&field.attrs).is_ok(), ok, "{options}");
        }
    }

    #[test]
    fn reserved_prefix_and_empty_namespace_explain_the_rejection() {
        for (options, expected) in [
            (
                r#"namespace = "urn:x", prefix = "xmlns""#,
                "the `xmlns` prefix is reserved for namespace declarations",
            ),
            (
                r#"namespace = """#,
                "`namespace` must not be empty; omit it for a name in no namespace",
            ),
        ] {
            let input = di(&format!("#[xml({options})] struct Example;"));
            let error = parse_container_attrs(&input.attrs)
                .err()
                .expect("invalid namespace binding");
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn container_options_and_multisegment_diagnostics_are_exact() {
        let input = di(
            r#"#[xml(deny_unknown, rename = "Root", namespace = "urn:r", prefix = "r", crate_path = "crate::aliased::dom")]
               struct S { value: String }"#,
        );
        let attrs = parse_container_attrs(&input.attrs).unwrap();
        assert!(attrs.deny_unknown);
        assert_eq!(attrs.rename.as_deref(), Some("Root"));
        assert_eq!(attrs.namespace.as_deref(), Some("urn:r"));
        assert_eq!(attrs.prefix.as_deref(), Some("r"));
        assert_eq!(
            attrs.crate_path.unwrap().to_token_stream().to_string(),
            "crate :: aliased :: dom"
        );

        let unknown = di("#[xml(foo::bar)] struct S { value: String }");
        assert_eq!(
            parse_container_attrs(&unknown.attrs)
                .err()
                .unwrap()
                .to_string(),
            "unsupported container xml attribute `foo::bar`; expected one of `deny_unknown`, \
             `transparent`, `rename`, `namespace`, `prefix`, `crate`"
        );
    }

    #[test]
    fn field_options_are_recorded_independently() {
        let field: Field = parse_quote! {
            #[xml(attribute, rename = "code", namespace = "urn:x", prefix = "x", nested, scalar)]
            value: String
        };
        let attrs = parse_field_attrs(&field.attrs).unwrap();
        assert!(attrs.attribute);
        assert!(!attrs.text);
        assert_eq!(attrs.rename.as_deref(), Some("code"));
        assert_eq!(attrs.namespace.as_deref(), Some("urn:x"));
        assert_eq!(attrs.prefix.as_deref(), Some("x"));
        assert!(attrs.nested);
        assert!(attrs.scalar);
    }

    #[test]
    fn serialization_aliases_preserve_direction_and_paths() {
        for (read, write, skip_read, skip_write, skip_if, read_with, write_with) in [
            (
                "read",
                "write",
                "skip_read",
                "skip_write",
                "skip_if",
                "read_with",
                "write_with",
            ),
            (
                "deserialize",
                "serialize",
                "skip_deserializing",
                "skip_serializing",
                "skip_serializing_if",
                "deserialize_with",
                "serialize_with",
            ),
        ] {
            let input = di(&format!(
                r#"#[allow(dead_code)]
                #[xml(rename({read} = "in", {write} = "out"), bound({read} = "", {write} = "T: Clone"),
                      into = "crate::Output", rename_all = "snake_case")]
                struct S<T> {{
                    #[xml(rename({read} = "in", {write} = "out"), alias = "older", alias = "oldest")]
                    names: T,
                    #[xml({skip_read}, {skip_if} = "crate::omit", {write_with} = "crate::write")]
                    write_only: T,
                    #[xml({skip_write}, {read_with} = "crate::read")]
                    read_only: T,
                    #[allow(dead_code)]
                    #[xml(with = "crate::codec", getter = "crate::get")]
                    custom: T,
                }}"#
            ));
            let attrs = parse_container_attrs(&input.attrs).unwrap();
            assert_eq!(attrs.read_name.as_deref(), Some("in"));
            assert_eq!(attrs.write_name.as_deref(), Some("out"));
            assert_eq!(attrs.read_bound.as_ref().map(Vec::len), Some(0));
            let bounds = attrs.write_bound.unwrap();
            assert_eq!(bounds.len(), 1);
            assert_eq!(bounds[0].to_token_stream().to_string(), "T : Clone");
            assert_eq!(
                attrs.into.unwrap().to_token_stream().to_string(),
                "crate :: Output"
            );
            assert_eq!(attrs.rename_all.as_deref(), Some("snake_case"));

            let Data::Struct(data) = input.data else {
                unreachable!()
            };
            let mut fields = data.fields.iter();
            let names = parse_field_attrs(&fields.next().unwrap().attrs).unwrap();
            assert_eq!(names.read_name.as_deref(), Some("in"));
            assert_eq!(names.write_name.as_deref(), Some("out"));
            assert_eq!(names.aliases, ["older", "oldest"]);

            let write = parse_field_attrs(&fields.next().unwrap().attrs).unwrap();
            assert!(write.skip_read);
            assert!(!write.skip_write);
            assert_eq!(
                write.skip_if.unwrap().to_token_stream().to_string(),
                "crate :: omit"
            );
            assert_eq!(
                write.write_with.unwrap().to_token_stream().to_string(),
                "crate :: write"
            );
            assert!(write.read_with.is_none());

            let read = parse_field_attrs(&fields.next().unwrap().attrs).unwrap();
            assert!(!read.skip_read);
            assert!(read.skip_write);
            assert_eq!(
                read.read_with.unwrap().to_token_stream().to_string(),
                "crate :: read"
            );
            assert!(read.write_with.is_none());

            let custom = parse_field_attrs(&fields.next().unwrap().attrs).unwrap();
            assert_eq!(
                custom.read_with.unwrap().to_token_stream().to_string(),
                "crate :: codec :: read"
            );
            assert_eq!(
                custom.write_with.unwrap().to_token_stream().to_string(),
                "crate :: codec :: write"
            );
            assert_eq!(
                custom.getter.unwrap().to_token_stream().to_string(),
                "crate :: get"
            );
        }
    }

    #[test]
    fn malformed_direction_and_catch_all_options_report_their_own_errors() {
        let container = di(r#"#[xml(bound(other = "T: Clone"))] struct S<T>(T);"#);
        assert_eq!(
            parse_container_attrs(&container.attrs)
                .err()
                .unwrap()
                .to_string(),
            "expected read or write bound"
        );
        let container = di(r#"#[xml(rename(other = "valid"))] struct S;"#);
        assert_eq!(
            parse_container_attrs(&container.attrs)
                .err()
                .unwrap()
                .to_string(),
            "expected read or write name"
        );
        for (field, message) in [
            (
                parse_quote!(#[xml(rename = 7)] x: u32),
                "expected string literal",
            ),
            (parse_quote!(#[xml(rename(read))] x: u32), "expected `=`"),
            (
                parse_quote!(#[xml(rename(read = 7))] x: u32),
                "expected string literal",
            ),
            (
                parse_quote!(#[xml(rename(read = "bad name"))] x: u32),
                "`bad name` is not a valid XML local name or namespace prefix (NCName)",
            ),
            (
                parse_quote!(#[xml(rename(other = "valid"))] x: u32),
                "expected read or write name",
            ),
            (
                parse_quote!(#[xml(catch_all = "everything")] x: u32),
                "catch_all requires attributes, children, or text",
            ),
            (
                parse_quote!(#[xml(foo::bar)] x: u32),
                "unsupported field xml attribute `foo::bar`; expected one of `attribute`, `text`, `rename`, `namespace`, `prefix`, `nested`, `scalar`",
            ),
        ] {
            let field: Field = field;
            assert_eq!(
                parse_field_attrs(&field.attrs).err().unwrap().to_string(),
                message
            );
        }
    }

    #[test]
    fn malformed_container_options_return_errors_without_panicking() {
        for (option, diagnostic) in [
            ("default = 42", "expected string literal"),
            ("default =", "unexpected end of input"),
            (r#"default = "!""#, "expected identifier"),
            ("rename_all", "expected `=`"),
            ("rename_all = 42", "expected string literal"),
            ("tag", "expected `=`"),
            ("tag = 42", "expected string literal"),
            (r#"tag = "not valid""#, "not a valid XML local name"),
            ("content", "expected `=`"),
            ("content = 42", "expected string literal"),
            (r#"content = "bad:name""#, "not a valid XML local name"),
            ("from", "expected `=`"),
            ("from = 42", "expected string literal"),
            (r#"from = "<""#, "unexpected end of input"),
            ("try_from", "expected `=`"),
            ("try_from = 42", "expected string literal"),
            (r#"try_from = "<""#, "unexpected end of input"),
            ("into", "expected `=`"),
            ("into = 42", "expected string literal"),
            (r#"into = "<""#, "unexpected end of input"),
            ("remote", "expected `=`"),
            ("remote = 42", "expected string literal"),
            (r#"remote = "crate::""#, "unexpected end of input"),
            ("bound(read)", "expected `=`"),
            ("bound(read = 42)", "expected string literal"),
            (r#"bound(read = "T: Clone =")"#, "unexpected token"),
            ("rename = 42", "expected string literal"),
            ("rename(read)", "expected `=`"),
            ("rename(read = 42)", "expected string literal"),
            (r#"rename(read = "bad name")"#, "not a valid XML local name"),
            ("namespace", "expected `=`"),
            ("namespace = 42", "expected string literal"),
            ("crate", "expected `=`"),
            ("crate = 42", "expected string literal"),
            (r#"crate = "crate::""#, "unexpected end of input"),
            ("prefix", "expected `=`"),
            ("prefix = 42", "expected string literal"),
            (r#"prefix = "bad:name""#, "not a valid XML local name"),
        ] {
            let input = di(&format!("#[xml({option})] struct Example;"));
            let result = parse_container_attrs(&input.attrs);
            assert!(result.is_err(), "{option} unexpectedly accepted");
            let error = result.err().expect("malformed option failed");
            let message = error.to_string();
            assert!(message.contains(diagnostic), "{option}: {message}");
        }
    }

    #[test]
    fn malformed_field_values_are_diagnostics_not_panics() {
        for option in [
            "rename =",
            "default =",
            "alias",
            "namespace",
            "skip_if",
            "read_with",
            "write_with",
            "with",
            "adapter",
            "getter",
            "catch_all",
        ] {
            let input = di(&format!("struct Example {{ #[xml({option})] value: u32 }}"));
            let Data::Struct(data) = input.data else {
                unreachable!("struct fixture");
            };
            let field = data.fields.into_iter().next().expect("field");
            let error = parse_field_attrs(&field.attrs).err().expect(option);
            assert!(
                error.to_string().contains(if option.ends_with('=') {
                    "unexpected end of input"
                } else {
                    "expected `=`"
                }),
                "{option}: {error}"
            );
        }
        for option in [
            "default",
            "skip_if",
            "read_with",
            "write_with",
            "with",
            "adapter",
            "getter",
        ] {
            for value in ["42", "\"crate::\""] {
                let input = di(&format!(
                    "struct Example {{ #[xml({option} = {value})] value: u32 }}"
                ));
                let Data::Struct(data) = input.data else {
                    unreachable!("struct fixture");
                };
                let field = data.fields.into_iter().next().expect("field");
                let error = parse_field_attrs(&field.attrs).err().expect(option);
                assert!(
                    error.to_string().contains(if value == "42" {
                        "expected string literal"
                    } else {
                        "unexpected end of input"
                    }),
                    "{option} = {value}: {error}"
                );
            }
        }
        for option in ["alias", "catch_all"] {
            let input = di(&format!(
                "struct Example {{ #[xml({option} = 42)] value: u32 }}"
            ));
            let Data::Struct(data) = input.data else {
                unreachable!("struct fixture");
            };
            let field = data.fields.into_iter().next().expect("field");
            assert_eq!(
                parse_field_attrs(&field.attrs)
                    .err()
                    .expect(option)
                    .to_string(),
                "expected string literal"
            );
        }
    }

    #[test]
    fn prefixes_require_namespaces_on_containers_and_fields() {
        let container = di("#[xml(prefix = \"p\")] struct S { value: String }");
        assert_eq!(
            parse_container_attrs(&container.attrs)
                .err()
                .unwrap()
                .to_string(),
            "`xml(prefix = ...)` requires `namespace = ...`"
        );
        let error = parse_container_attrs(&container.attrs).err().unwrap();
        assert_eq!(error.span().start().column, 15);

        let field: Field = parse_quote! {
            #[xml(prefix = "p")]
            value: String
        };
        assert!(parse_field_attrs(&field.attrs).is_ok());
    }
}
