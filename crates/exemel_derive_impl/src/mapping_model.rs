//! Shared XML policies and validation for the four specialized generators.

use syn::spanned::Spanned as _;
use syn::{DeriveInput, Error, Index, Member};

use crate::attrs::parse_container_attrs;
use crate::container_attrs::ContainerAttrs;
use crate::field_spec::{
    FieldSpec, ParamUse, field_specs_direction, generic_type_params, param_uses,
    type_contains_reference, validate_container_attribute_prefixes, validate_from_xml_specs,
};
use crate::mapping_shape::MappingShape;
use crate::type_model::{FieldShape, TypeModel, TypeShape};

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Read,
    Write,
}

pub(super) struct MappingModel<'a> {
    pub(super) ty: TypeModel<'a>,
    pub(super) shape: MappingShape<'a>,
    pub(super) container: ContainerAttrs,
    pub(super) fields: Vec<FieldSpec<'a>>,
    pub(super) param_uses: Vec<(String, ParamUse)>,
}

impl<'a> MappingModel<'a> {
    #[expect(
        clippy::too_many_lines,
        reason = "shared shape and directional field analysis"
    )]
    pub(super) fn analyze(
        input: &'a DeriveInput,
        derive: &str,
        direction: Direction,
    ) -> Result<Self, Error> {
        let ty = TypeModel::analyze(input);
        if matches!(&ty.shape, TypeShape::Enum(_) | TypeShape::Union) {
            ty.named_fields(derive)?;
        }
        let mut container = parse_container_attrs(&input.attrs)?;
        if let Some(name) = match direction {
            Direction::Read => &container.read_name,
            Direction::Write => &container.write_name,
        } {
            container.rename = Some(name.clone());
        }
        let shape = match &ty.shape {
            TypeShape::Struct(FieldShape::Unit) if !container.transparent => MappingShape::Unit,
            TypeShape::Struct(FieldShape::Tuple(fields)) if !container.transparent => {
                MappingShape::Tuple(fields)
            }
            TypeShape::Struct(FieldShape::Newtype(field)) => MappingShape::Transparent {
                field,
                member: Member::Unnamed(Index {
                    index: 0,
                    span: field.span(),
                }),
            },
            TypeShape::Struct(FieldShape::Named(fields))
                if container.transparent && fields.len() == 1 =>
            {
                let field = &fields[0];
                MappingShape::Transparent {
                    field,
                    member: Member::Named(field.ident.clone().expect("named field")),
                }
            }
            _ if container.transparent => {
                return Err(Error::new_spanned(
                    &input.ident,
                    "`xml(transparent)` requires exactly one field",
                ));
            }
            _ => MappingShape::Named,
        };
        let fields = if let MappingShape::Transparent { field, .. } = &shape {
            if container.deny_unknown {
                return Err(Error::new_spanned(
                    &input.ident,
                    "`xml(deny_unknown)` cannot be combined with a transparent mapping; configure the inner type instead",
                ));
            }
            if let Some(attr) = field.attrs.iter().find(|attr| attr.path().is_ident("xml")) {
                return Err(Error::new_spanned(
                    attr,
                    "transparent fields cannot have xml mapping attributes; configure the inner type or use serialization::Scalar<T>",
                ));
            }
            if matches!(direction, Direction::Read) && type_contains_reference(&field.ty) {
                return Err(Error::new_spanned(
                    field,
                    "FromXmlElement cannot derive borrowed field types; use an owned type such as String",
                ));
            }
            Vec::new()
        } else if let MappingShape::Tuple(fields) = &shape {
            for field in *fields {
                if let Some(attr) = field.attrs.iter().find(|attr| attr.path().is_ident("xml")) {
                    return Err(Error::new_spanned(
                        attr,
                        "ordered tuple fields cannot have xml mapping attributes; configure the inner type or use serialization::Scalar<T>",
                    ));
                }
                if matches!(direction, Direction::Read) && type_contains_reference(&field.ty) {
                    return Err(Error::new_spanned(
                        field,
                        "XML input cannot derive borrowed field types; use an owned type such as String",
                    ));
                }
            }
            Vec::new()
        } else if matches!(shape, MappingShape::Unit) {
            Vec::new()
        } else {
            field_specs_direction(
                input,
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Enums and unions return earlier; unit, tuple and transparent structs take earlier branches; the remaining shape has named fields.")]
                ty.named_fields(derive)?,
                direction,
            )?
        };
        // Input rejects borrowed fields; output validates namespace prefix bindings.
        match direction {
            Direction::Read => validate_from_xml_specs(&fields)?,
            Direction::Write => validate_container_attribute_prefixes(&container, &fields)?,
        }
        let mut param_uses = param_uses(&fields, &generic_type_params(input));
        let active: Vec<_> = fields
            .iter()
            .filter(|field| match direction {
                Direction::Read => {
                    !field.policy.skip_read
                        && field.policy.read_with.is_none()
                        && field.policy.adapter.is_none()
                }
                Direction::Write => {
                    !field.policy.skip_write
                        && field.policy.write_with.is_none()
                        && field.policy.adapter.is_none()
                }
            })
            .collect();
        param_uses.retain(|(name, kind)| {
            active.iter().any(|field| {
                (*kind == ParamUse::Nested)
                    == (field.value_kind == crate::value_kind::ValueKind::Nested)
                    && quote::ToTokens::to_token_stream(&field.inner_ty)
                        .to_string()
                        .split(|ch: char| !ch.is_alphanumeric() && ch != '_')
                        .any(|part| part == name)
            })
        });
        Ok(Self {
            ty,
            shape,
            container,
            fields,
            param_uses,
        })
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "mapping assertions")]

    use syn::{DeriveInput, parse_quote};

    use super::{Direction, MappingModel};
    use crate::field_mode::FieldMode;
    use crate::field_spec::ParamUse;
    use crate::kind::Kind;
    use crate::value_kind::ValueKind;

    #[test]
    fn analysis_reports_invalid_container_and_tracks_parameters_inside_nested_options() {
        let invalid: DeriveInput = parse_quote! {
            #[xml(bound(read = 7))]
            struct Record { value: u32 }
        };
        let error = MappingModel::analyze(&invalid, "mapping", Direction::Read)
            .err()
            .expect("invalid container option");
        assert_eq!(error.to_string(), "expected string literal");
        let input: DeriveInput = parse_quote! {
            struct Record<T, U, V> {
                scalar: T,
                #[xml(nested)] nested: Option<Option<U>>,
                #[xml(skip)] skipped: V,
            }
        };
        for direction in [Direction::Read, Direction::Write] {
            let model = MappingModel::analyze(&input, "mapping", direction)
                .expect("valid composite fields");
            assert_eq!(
                model.param_uses,
                vec![
                    (String::from("T"), ParamUse::Scalar),
                    (String::from("U"), ParamUse::Nested),
                ]
            );
        }
    }

    #[test]
    fn named_mapping_analysis_rejects_nonstruct_shapes_before_field_options() {
        for input in [
            parse_quote!(
                #[xml(namespace = 7)]
                enum Value {
                    Entry,
                }
            ),
            parse_quote!(#[xml(namespace = 7)] union Value { entry: u32 }),
        ] {
            for direction in [Direction::Read, Direction::Write] {
                let result = MappingModel::analyze(&input, "named XML mapping", direction);
                let error = result.err().expect("expected a struct");
                assert_eq!(error.to_string(), "named XML mapping requires a struct");
            }
        }
    }

    #[test]
    fn shared_mapping_retains_xml_policies_and_distinct_generic_uses() {
        let input: DeriveInput = parse_quote! {
            #[xml(deny_unknown, rename = "Root", namespace = "urn:root", prefix = "r")]
            struct Value<T> where T: Clone {
                #[xml(attribute, rename = "id", namespace = "urn:id")]
                id: Option<T>,
                #[xml(nested)]
                children: Vec<T>,
                #[xml(text)]
                body: String,
            }
        };
        for direction in [Direction::Read, Direction::Write] {
            let model = MappingModel::analyze(&input, "test", direction).unwrap();
            assert!(model.container.deny_unknown);
            assert_eq!(model.container.rename.as_deref(), Some("Root"));
            assert_eq!(model.container.namespace.as_deref(), Some("urn:root"));
            assert_eq!(model.container.prefix.as_deref(), Some("r"));
            assert_eq!(model.fields.len(), 3);
            let id = &model.fields[0];
            assert!(id.mode == FieldMode::Attribute);
            assert!(id.kind == Kind::Optional);
            assert!(id.value_kind == ValueKind::Scalar);
            assert_eq!(id.local, "id");
            assert_eq!(id.namespace.as_deref(), Some("urn:id"));
            assert_eq!(id.write_prefix.as_deref(), Some("ns0"));
            assert!(model.fields[1].kind == Kind::Repeated);
            assert!(model.fields[1].value_kind == ValueKind::Nested);
            assert!(model.fields[2].mode == FieldMode::Text);
            assert_eq!(
                model.param_uses,
                vec![
                    (String::from("T"), ParamUse::Scalar),
                    (String::from("T"), ParamUse::Nested),
                ]
            );
        }
    }
}
