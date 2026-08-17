//! XSD (XML Schema) validation assesses whether an instance document conforms to a schema.
//!
//! Compile a schema once with [`Schema::compile`](crate::xsd::Schema::compile)
//! and reuse [`Schema::validate`](crate::xsd::Schema::validate) for parsed instances.
//! Supply hints extracted from an instance through [`SchemaOptions`](crate::xsd::SchemaOptions)
//! when compiling a schema. Reuse a compiled schema when the same hints apply to multiple instances.
//!
//! The supported subset is the same either way. XSD 1.0 support includes:
//!
//! - Element and attribute declarations and `ref`s.
//! - Named and inline `complexType` with `sequence`/`choice`/`all` compositors, plus nested and named `group`s.
//! - `simpleContent`/`complexContent` derivation (`extension`/`restriction`) and `mixed` content.
//! - `any`/`anyAttribute` wildcards, abstract types and elements, and `block`/`final` derivation control.
//! - Substitution groups and identity constraints (`unique`/`key`/`keyref`, evaluated with the `XPath` engine).
//! - `simpleType` `restriction`/`list`/`union` with `enumeration`, the `length` family, `min`/`max` `Inclusive`/`Exclusive`, `totalDigits`/`fractionDigits`, `whiteSpace`, and `pattern` facets.
//! - Built-in lexical and value-range checks and `notation`.
//! - Multi-document schemas through `include`/`import`/`redefine`, supplied as parsed DOMs by the caller.
//!
//! It also implements common XSD 1.1 validation constructs: `dateTimeStamp`,
//! `yearMonthDuration`, `dayTimeDuration`, `error`, `xs:assert`/`xs:assertion`, conditional type
//! assignment (`xs:alternative`), open content/default open content, `xs:override` for top-level
//! element/type/group/attributeGroup replacements, wildcard `notNamespace` plus explicit and
//! `##defined` `notQName`, and relaxed `xs:all` occurrences/wildcards.
//!
//! This crate evaluates XSD 1.1 assertions with its `XPath` 1.0 engine.
//! This covers structural and boolean co-occurrence constraints.
//! Arithmetic inside assertions uses `XPath` 1.0 IEEE-754 `double` semantics rather than `XPath` 2.0 typed arbitrary-precision arithmetic.
//! Exact big-decimal arithmetic within an assertion is therefore a documented limitation.
//! Element and attribute wildcards enforce `notQName` exclusions: explicit names, `##defined`, and
//! `##definedSibling`.

mod attribute_index;
mod attribute_summary;
pub(super) mod built_in;
mod check;
mod datetime;
mod element_annotations;
mod expanded_key;
mod identity_budget;
pub(super) mod model;
pub(super) mod parse;
mod psvi;
pub(super) mod regex;
pub(super) mod schema;
mod secure_collections;
pub(super) mod stream;
mod substitution_index;
mod type_info_memo;
mod validation;
mod validation_errors;

#[cfg(all(feature = "std", feature = "internal-bench"))]
pub(in crate::xsd) use check::model_vector_slack;
#[doc(inline)]
pub use psvi::{Psvi, TypeInfo, TypeKind};
pub(super) use validation::check_instance_with_scratch;
pub(crate) use validation::{
    check_instance_precomputed, check_instance_psvi_precomputed, schema_correctness_errors,
};
#[doc(inline)]
pub use validation_errors::{
    ValidationError, ValidationErrorCategory, ValidationErrorKind, ValidationErrors,
};

#[cfg(test)]
use crate::stream::adapters::StringEventReader;

fn is_xsi_attribute(namespace: Option<&str>, local: &str) -> bool {
    namespace == Some(super::XSI_NS)
        && matches!(
            local,
            "type" | "nil" | "schemaLocation" | "noNamespaceSchemaLocation"
        )
}

#[cfg(test)]
fn validate_for_test(
    xsd: &str,
    xml: &str,
    resolver: impl Fn(&str) -> Option<crate::dom::ReadOnlyDocument>,
) -> Result<(), crate::xsd::test_xsd_error::TestXsdError> {
    let mut step = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(xsd))
        .map_err(crate::xsd::CompilationError::from)
        .and_then(crate::xsd::Schema::compile)
        .map_err(crate::xsd::test_xsd_error::TestXsdError::Schema)?;
    let schema = loop {
        match step {
            crate::CompilationStep::Document(request) => {
                step = match resolver(request.location()) {
                    Some(doc) => request.provide(doc),
                    None => request.unavailable(),
                }
                .map_err(crate::xsd::test_xsd_error::TestXsdError::Schema)?;
            }
            crate::CompilationStep::Complete(schema) => break schema,
        }
    };
    let doc = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(xml))
        .map_err(crate::xsd::test_xsd_error::TestXsdError::Parse)?;
    schema
        .validate(&doc)
        .expect("assessment completed")
        .into_result()
        .map_err(crate::xsd::test_xsd_error::TestXsdError::Invalid)
}
