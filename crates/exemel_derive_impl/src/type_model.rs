//! Rust shape analysis. Source nodes retain types, attributes, generics, and diagnostic spans.
//!
//! Mapping analysis selects named, ordered, unit, or transparent structs.
//! Recursive field types remain syntax rather than expanded trees.

use syn::punctuated::Punctuated;
use syn::token::Comma;
use syn::{Data, DeriveInput, Error, Field, Fields, Variant};

pub(super) struct TypeModel<'a> {
    pub(super) input: &'a DeriveInput,
    pub(super) shape: TypeShape<'a>,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "enum payload analysis precedes enum code generation"
    )
)]
pub(super) enum TypeShape<'a> {
    Struct(FieldShape<'a>),
    Enum(Vec<VariantModel<'a>>),
    Union,
}

pub(super) enum FieldShape<'a> {
    Unit,
    Newtype(&'a Field),
    Tuple(&'a Punctuated<Field, Comma>),
    Named(&'a Punctuated<Field, Comma>),
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "variant analysis precedes enum code generation")
)]
pub(super) struct VariantModel<'a> {
    pub(super) source: &'a Variant,
    pub(super) shape: FieldShape<'a>,
}

impl<'a> FieldShape<'a> {
    fn analyze(fields: &'a Fields) -> Self {
        match fields {
            Fields::Unit => Self::Unit,
            Fields::Unnamed(fields) => {
                if let Some(field) =
                    // #[gamma::skip(iter.first_to_last, tag = "equivalent", reason = "The field is used only when len equals one, where first and last return the same field; every other length selects Tuple regardless of the selected endpoint.")]
                    fields.unnamed.first()
                    && fields.unnamed.len() == 1
                {
                    Self::Newtype(field)
                } else {
                    Self::Tuple(&fields.unnamed)
                }
            }
            Fields::Named(fields) => Self::Named(&fields.named),
        }
    }
}

impl<'a> TypeModel<'a> {
    pub(super) fn analyze(input: &'a DeriveInput) -> Self {
        let shape = match &input.data {
            Data::Struct(data) => TypeShape::Struct(FieldShape::analyze(&data.fields)),
            Data::Enum(data) => TypeShape::Enum(
                data.variants
                    .iter()
                    .map(|source| VariantModel {
                        source,
                        shape: FieldShape::analyze(&source.fields),
                    })
                    .collect(),
            ),
            Data::Union(_) => TypeShape::Union,
        };
        Self { input, shape }
    }

    pub(super) fn named_fields(&self, derive: &str) -> Result<&'a Punctuated<Field, Comma>, Error> {
        match &self.shape {
            TypeShape::Struct(FieldShape::Named(fields)) => Ok(fields),
            TypeShape::Struct(_) => Err(Error::new_spanned(
                &self.input.ident,
                format!("{derive} requires named fields"),
            )),
            TypeShape::Enum(_) | TypeShape::Union => Err(Error::new_spanned(
                &self.input.ident,
                format!("{derive} requires a struct"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "shape assertions")]

    use quote::ToTokens as _;
    use syn::{DeriveInput, parse_quote};

    use super::{FieldShape, TypeModel, TypeShape};
    use std::ptr;

    #[test]
    fn structs_retain_their_distinct_shapes() {
        let inputs: [DeriveInput; 6] = [
            parse_quote!(
                struct Unit;
            ),
            parse_quote!(
                struct Newtype(u32);
            ),
            parse_quote!(
                struct Tuple(u32, String);
            ),
            parse_quote!(
                struct EmptyTuple();
            ),
            parse_quote!(
                struct Named {
                    value: u32,
                }
            ),
            parse_quote!(
                struct EmptyNamed {}
            ),
        ];
        assert!(matches!(
            TypeModel::analyze(&inputs[0]).shape,
            TypeShape::Struct(FieldShape::Unit)
        ));
        let TypeShape::Struct(FieldShape::Newtype(field)) = TypeModel::analyze(&inputs[1]).shape
        else {
            panic!("newtype shape");
        };
        assert_eq!(field.ty.to_token_stream().to_string(), "u32");
        for (index, len) in [(2, 2), (3, 0)] {
            let TypeShape::Struct(FieldShape::Tuple(fields)) =
                TypeModel::analyze(&inputs[index]).shape
            else {
                panic!("tuple shape");
            };
            assert_eq!(fields.len(), len);
        }
        for (index, len) in [(4, 1), (5, 0)] {
            let model = TypeModel::analyze(&inputs[index]);
            assert_eq!(model.named_fields("test").unwrap().len(), len);
        }
    }

    #[test]
    fn enum_variants_keep_payloads_attributes_and_spans() {
        let input: DeriveInput = syn::parse_str(
            "enum Value<T> {\n A,\n #[xml(rename = \"inner\")] B(T),\n C(u8, T),\n D { value: T },\n}",
        )
        .unwrap();
        let TypeShape::Enum(variants) = TypeModel::analyze(&input).shape else {
            panic!("enum shape");
        };
        assert_eq!(variants.len(), 4);
        assert!(matches!(variants[0].shape, FieldShape::Unit));
        assert!(matches!(variants[1].shape, FieldShape::Newtype(_)));
        assert!(matches!(variants[2].shape, FieldShape::Tuple(_)));
        assert!(matches!(variants[3].shape, FieldShape::Named(_)));
        assert_eq!(variants[1].source.ident, "B");
        assert_eq!(variants[1].source.attrs.len(), 1);
        assert_eq!(variants[1].source.ident.span().start().line, 3);
    }

    #[test]
    fn source_preserves_generics_where_clauses_and_recursive_types() {
        let input: DeriveInput = parse_quote! {
            struct Node<'a, T, const N: usize>
            where T: Clone
            {
                label: &'a str,
                children: Vec<Node<'a, T, N>>,
                value: [T; N],
            }
        };
        let model = TypeModel::analyze(&input);
        assert!(ptr::eq(model.input, &raw const input));
        assert_eq!(model.input.generics.params.len(), 3);
        assert!(model.input.generics.where_clause.is_some());
        let fields = model.named_fields("test").unwrap();
        assert_eq!(
            fields[1].ty.to_token_stream().to_string(),
            "Vec < Node < 'a , T , N > >"
        );
        assert_eq!(fields[0].ty.to_token_stream().to_string(), "& 'a str");
    }

    #[test]
    fn union_analysis_does_not_enable_a_mapping() {
        let input: DeriveInput = parse_quote!(union Value { a: u32, b: f32 });
        let model = TypeModel::analyze(&input);
        assert!(matches!(model.shape, TypeShape::Union));
        assert_eq!(
            model
                .named_fields("ToXmlElement")
                .err()
                .unwrap()
                .to_string(),
            "ToXmlElement requires a struct"
        );
    }
}
