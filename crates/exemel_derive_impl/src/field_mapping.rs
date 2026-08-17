use proc_macro2::TokenStream;
use quote::quote;
use syn::{DeriveInput, Error, Ident, Path};

use crate::enums::Mode;
use crate::field_mode::FieldMode;
use crate::field_spec::{field_specs_direction, opt_str_tokens};
use crate::kind::Kind;
use crate::mapping_model::Direction;
use crate::value_kind::ValueKind;
use syn::Data;
use syn::Fields;

/// Structured expansion parts produced by read-mode derive generators (`FromXmlElement`,
/// `FromXmlEvents`), carrying the `where`-clause predicates alongside the emitted tokens so
/// `remote` adapters can compose without re-parsing generated Rust.
pub(super) struct ReadParts {
    pub(super) where_predicates: Vec<TokenStream>,
    pub(super) tokens: TokenStream,
}

/// Per-category field bodies produced by `ToXmlElement` for named structs, reused directly by
/// `flatten` without re-parsing `ToXmlElementFields`.
pub(super) struct WriteElementFieldBodies {
    pub(super) write_attributes: TokenStream,
    pub(super) write_content: TokenStream,
    pub(super) append_attributes: TokenStream,
    pub(super) append_content: TokenStream,
}

/// Structured expansion parts produced by `ToXmlElement` generators so `flatten`, `enums`, and
/// `remote` consume helper modules, `where` predicates, and method bodies directly.
pub(super) struct WriteElementParts {
    pub(super) helpers: TokenStream,
    pub(super) where_predicates: Vec<TokenStream>,
    pub(super) append_body: TokenStream,
    pub(super) write_body: TokenStream,
    pub(super) field_bodies: Option<WriteElementFieldBodies>,
    pub(super) tokens: TokenStream,
}

/// Structured expansion parts produced by `ToXmlEvents` generators so `flatten`, `enums`, and
/// `remote` consume helper modules, `where` predicates, and the event-source body directly.
pub(super) struct WriteEventsParts {
    pub(super) helpers: TokenStream,
    pub(super) where_predicates: Vec<TokenStream>,
    pub(super) source_name_param: Ident,
    pub(super) source_body: TokenStream,
    pub(super) tokens: TokenStream,
}

pub(super) fn trait_name(mode: Mode) -> &'static str {
    match mode {
        Mode::ReadElement => "FromXmlElementFields",
        Mode::ReadEvents => "FromXmlEventsFields",
        Mode::WriteElement => "ToXmlElementFields",
        Mode::WriteEvents => "ToXmlEventsFields",
    }
}

pub(super) fn names(
    input: &DeriveInput,
    mode: Mode,
    support: &TokenStream,
) -> Result<TokenStream, Error> {
    let Data::Struct(data) = &input.data else {
        return Ok(quote!(&[]));
    };
    let Fields::Named(fields) = &data.fields else {
        return Ok(quote!(&[]));
    };
    let read = matches!(mode, Mode::ReadElement | Mode::ReadEvents);
    let specs = field_specs_direction(
        input,
        &fields.named,
        if read {
            Direction::Read
        } else {
            Direction::Write
        },
    )?;
    let mut names = Vec::new();
    for spec in specs {
        if if read {
            spec.policy.skip_read
        } else {
            spec.policy.skip_write
        } {
            continue;
        }
        let namespace = opt_str_tokens(spec.namespace.as_deref());
        let kind = match spec.mode {
            FieldMode::Attribute => quote!(Attribute),
            FieldMode::Element => quote!(Element),
            FieldMode::Text => quote!(Text),
        };
        if spec.mode == FieldMode::Text {
            names.push(quote!(#support::FieldName::Name(#support::FieldKind::Text,"",::core::option::Option::None)));
            continue;
        }
        for local in spec.names() {
            names.push(
                quote!(#support::FieldName::Name(#support::FieldKind::#kind,#local,#namespace)),
            );
            if read
                && spec.mode == FieldMode::Element
                && spec.value_kind == ValueKind::Scalar
                && spec.kind != Kind::Repeated
                && spec.namespace.is_none()
            {
                names.push(quote!(#support::FieldName::Name(#support::FieldKind::Attribute,#local,::core::option::Option::None)));
            }
        }
    }
    Ok(quote!(&[#(#names),*]))
}

pub(super) fn impl_fields(
    input: &DeriveInput,
    mode: Mode,
    serialization: &Path,
    where_clause: &TokenStream,
    methods: &TokenStream,
) -> Result<TokenStream, Error> {
    let support = quote!(#serialization::derive_support::field_routing);
    let trait_ident = Ident::new(trait_name(mode), input.ident.span());
    let names = names(input, mode, &support)?;
    let strict = if matches!(mode, Mode::ReadElement | Mode::ReadEvents) {
        let deny = crate::attrs::parse_container_attrs(&input.attrs)?.deny_unknown;
        quote!(const DENY_UNKNOWN: bool = #deny;)
    } else {
        quote!()
    };
    let name = &input.ident;
    let (impl_generics, ty_generics, _) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics #support::#trait_ident for #name #ty_generics #where_clause {
            #strict
            const NAMES: &'static [#support::FieldName] = {
                let names: &'static [#support::FieldName] = #names;
                #support::validate_static(names);
                names
            };
            #methods
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{impl_fields, names};
    use crate::enums::Mode;
    use proc_macro2::TokenStream;
    use quote::quote;
    use syn::DeriveInput;
    use syn::Path;

    #[test]
    fn impl_fields_emits_routing_table_and_propagates_field_and_container_errors() {
        let valid: DeriveInput = syn::parse_quote! {
            #[xml(deny_unknown)]
            struct Record {
                value: u32,
            }
        };
        let serialization: Path = syn::parse_quote!(::exemel::serialization);
        let generated = impl_fields(
            &valid,
            Mode::ReadElement,
            &serialization,
            &quote!(),
            &quote!(
                fn dummy() {}
            ),
        )
        .expect("valid struct emits field routing impl")
        .to_string();
        assert!(generated.contains("FromXmlElementFields"), "{generated}");
        assert!(
            generated.contains("const DENY_UNKNOWN : bool = true ;"),
            "{generated}"
        );
        assert!(generated.contains("fn dummy () { }"), "{generated}");

        let invalid_field: DeriveInput = syn::parse_quote! {
            struct Record { #[xml(read_with)] value: u32 }
        };
        let invalid_container: DeriveInput = syn::parse_quote! {
            #[xml(namespace = 7)]
            struct Record(u32);
        };
        for (input, message) in [
            (&invalid_field, "expected `=`"),
            (&invalid_container, "expected string literal"),
        ] {
            let error = impl_fields(
                input,
                Mode::ReadElement,
                &serialization,
                &quote!(),
                &quote!(),
            )
            .expect_err("invalid routing input must return its specific error");
            assert_eq!(error.to_string(), message);
        }
    }

    #[test]
    fn field_name_tables_distinguish_read_aliases_and_scalar_attribute_fallbacks() {
        let input = syn::parse_quote! {
            struct Record {
                #[xml(skip_read)] write_only: u32,
                #[xml(skip_write, alias = "old")] read_only: u32,
                #[xml(attribute)] id: u32,
                #[xml(text)] text: String,
                #[xml(namespace = "urn:qualified")] qualified: u32,
                #[xml(nested)] nested: Child,
                values: Vec<u32>,
            }
        };
        let entry = |kind: TokenStream, local: &str, namespace| quote!(support::FieldName::Name(support::FieldKind::#kind, #local, #namespace));
        let none = quote!(::core::option::Option::None);
        let qualified = entry(
            quote!(Element),
            "qualified",
            quote!(::core::option::Option::Some("urn:qualified")),
        );
        let common = [
            entry(quote!(Attribute), "id", none.clone()),
            entry(quote!(Text), "", none.clone()),
            qualified,
            entry(quote!(Element), "nested", none.clone()),
            entry(quote!(Element), "values", none.clone()),
        ];
        let read = [
            entry(quote!(Element), "read_only", none.clone()),
            entry(quote!(Attribute), "read_only", none.clone()),
            entry(quote!(Element), "old", none.clone()),
            entry(quote!(Attribute), "old", none.clone()),
        ];
        let write = entry(quote!(Element), "write_only", none);
        for (mode, expected) in [
            (Mode::ReadElement, quote!(&[#(#read,)* #(#common),*])),
            (Mode::ReadEvents, quote!(&[#(#read,)* #(#common),*])),
            (Mode::WriteElement, quote!(&[#write, #(#common),*])),
            (Mode::WriteEvents, quote!(&[#write, #(#common),*])),
        ] {
            assert_eq!(
                names(&input, mode, &quote!(support))
                    .expect("named fields produce a routing table")
                    .to_string(),
                expected.to_string()
            );
        }
    }

    #[test]
    fn field_names_exclude_positional_and_enum_shapes_and_propagate_policy_errors() {
        for input in [
            syn::parse_quote!(
                enum Choice {
                    Unit,
                }
            ),
            syn::parse_quote!(
                struct Record(u32);
            ),
        ] {
            assert_eq!(
                names(&input, Mode::ReadElement, &quote!(support))
                    .expect("these shapes have no named field mapping")
                    .to_string(),
                quote!(&[]).to_string()
            );
        }
        let input = syn::parse_quote! {
            struct Record { #[xml(attribute, text)] value: String }
        };
        assert_eq!(
            names(&input, Mode::ReadElement, &quote!(support))
                .expect_err("invalid field policies must not yield a partial name table")
                .to_string(),
            "xml field cannot be both attribute and text"
        );
    }
}
