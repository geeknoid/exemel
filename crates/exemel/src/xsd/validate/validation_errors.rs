use crate::Position;
use alloc::vec;
use core::slice;

use alloc::string::String;
use alloc::vec::Vec;
use core::error::Error;
use core::fmt;
use core::hash::{Hash, Hasher};
#[cfg(feature = "std")]
use std::{backtrace::Backtrace, sync::Arc};

/// The source of a finding: the schema or the XML document.
///
/// Document validation can report either kind. When [`SchemaForStreaming::compile`] rejects a
/// schema that streaming validation does not support, the finding is a schema finding. It does
/// not show that a document is invalid. Errors in the schema itself, found during compilation,
/// use [`CompilationDiagnostic`] instead.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{CompilationError, Schema, SchemaForStreaming, ValidationErrorKind};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="when" type="xs:dateTime"/>
/// </xs:schema>"#;
///
/// // Streaming validation does not support `xs:dateTime`. The finding is about the schema.
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// let error = SchemaForStreaming::compile(source).err().ok_or("expected an error")?;
/// let CompilationError::Streaming(errors) = error else {
///     return Err("expected a streaming rejection".into());
/// };
/// assert_eq!(errors.as_slice()[0].kind(), ValidationErrorKind::Schema);
///
/// // Tree validation supports the schema. A bad value is a finding about the document.
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
/// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<when>tomorrow</when>"))?;
/// let errors = schema.validate(&doc)?.into_result().err().ok_or("expected findings")?;
/// assert_eq!(errors.as_slice()[0].kind(), ValidationErrorKind::Instance);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`SchemaForStreaming::compile`]: crate::xsd::SchemaForStreaming::compile
/// [`CompilationDiagnostic`]: crate::compile::CompilationDiagnostic
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ValidationErrorKind {
    /// The schema rules or the streaming support check produced the finding.
    Schema,
    /// The XML document does not match its schema.
    Instance,
}

/// The group of constraints that a finding breaks, for use in program logic.
///
/// Match on the category instead of the message text, because the text can change. The
/// categories group related constraints. They are not W3C constraint identifiers. Use
/// [`ValidationError::kind`] to tell a schema finding from a document finding. Use
/// [`ValidationError::message`] for the text that a person reads.
///
/// A finding in the [`ResourceLimit`](Self::ResourceLimit) or
/// [`UnsupportedFeature`](Self::UnsupportedFeature) category stops validation. Validation then
/// returns it in [`AssessmentError::Processing`], not in a report.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{Schema, ValidationErrorCategory};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="root"><xs:complexType>
///     <xs:sequence><xs:element name="id" type="xs:ID" maxOccurs="unbounded"/></xs:sequence>
///     <xs:attribute name="required" type="xs:string" use="required"/>
///   </xs:complexType></xs:element>
/// </xs:schema>"#;
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
///
/// for (xml, category) in [
///     ("<other/>", ValidationErrorCategory::MissingDeclaration),
///     ("<root><id>a</id></root>", ValidationErrorCategory::Attribute),
///     (r#"<root required="yes"/>"#, ValidationErrorCategory::ContentModel),
///     (r#"<root required="yes"><id>1</id></root>"#, ValidationErrorCategory::Value),
///     (r#"<root required="yes"><id>a</id><id>a</id></root>"#, ValidationErrorCategory::IdentityConstraint),
/// ] {
///     let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
///     let report = schema.validate(&doc)?;
///     assert!(report.findings().iter().any(|finding| finding.category() == category));
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`AssessmentError::Processing`]: crate::xsd::AssessmentError::Processing
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub enum ValidationErrorCategory {
    /// The schema breaks one of its own correctness rules.
    SchemaConstraint,
    /// An element has no applicable declaration.
    MissingDeclaration,
    /// The child elements or the text of an element do not match its content model.
    ContentModel,
    /// An attribute is missing, undeclared, or invalid.
    Attribute,
    /// The type selection, type derivation, abstract type, or nil check failed.
    Type,
    /// The value of an element does not match its lexical rules, a facet, or a fixed value.
    Value,
    /// A key, unique, keyref, ID, IDREF, or entity constraint failed.
    IdentityConstraint,
    /// An assertion or the `XPath` test of a type alternative failed.
    Assertion,
    /// Validation went past one of its limits, such as the work limit or the depth limit.
    ResourceLimit,
    /// The selected kind of validation does not support this part of the schema or input.
    UnsupportedFeature,
}

/// One finding: a schema violation, with its kind, category, path, and message.
///
/// Use [`Self::kind`] and [`Self::category`] to decide what to do. Use [`Self::message`] and
/// [`Self::path`] to explain the finding to a person. `Display` writes the path, a colon, and the
/// message. [`Self::message`] gives the message without the path. Validation does not record
/// source positions, so [`Self::position`] returns `None`.
///
/// With the `serde` feature, a finding implements `serde::Serialize`. It writes the fields
/// `kind`, `category`, `position`, `path`, and `message`.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{Schema, ValidationErrorCategory, ValidationErrorKind};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="order"><xs:complexType><xs:sequence>
///     <xs:element name="quantity" type="xs:int"/>
///   </xs:sequence></xs:complexType></xs:element>
/// </xs:schema>"#;
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
///
/// let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
///     "<order><quantity>many</quantity></order>",
/// ))?;
/// let report = schema.validate(&doc)?;
/// let finding = report.findings().first().ok_or("expected a finding")?;
///
/// assert_eq!(finding.kind(), ValidationErrorKind::Instance);
/// assert_eq!(finding.category(), ValidationErrorCategory::Value);
/// assert_eq!(finding.path(), Some("/order/quantity"));
/// assert_eq!(finding.position(), None);
/// assert_eq!(finding.to_string(), format!("/order/quantity: {}", finding.message()));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ValidationError {
    kind: ValidationErrorKind,
    category: ValidationErrorCategory,
    position: Option<Position>,
    path: Option<String>,
    message: String,
}

impl ValidationError {
    pub(crate) fn instance(
        category: ValidationErrorCategory,
        path: String,
        message: String,
    ) -> Self {
        Self {
            kind: ValidationErrorKind::Instance,
            category,
            position: None,
            path: Some(path),
            message,
        }
    }

    pub(crate) fn schema(message: String) -> Self {
        Self {
            kind: ValidationErrorKind::Schema,
            category: ValidationErrorCategory::SchemaConstraint,
            position: None,
            path: None,
            message,
        }
    }

    pub(super) fn instance_message(category: ValidationErrorCategory, message: String) -> Self {
        Self {
            kind: ValidationErrorKind::Instance,
            category,
            position: None,
            path: None,
            message,
        }
    }

    /// Returns the source of the finding: the schema or the document.
    #[must_use]
    pub const fn kind(&self) -> ValidationErrorKind {
        self.kind
    }

    /// Returns the category of the finding, so that you do not have to parse [`Self::message`].
    #[must_use]
    pub const fn category(&self) -> ValidationErrorCategory {
        self.category
    }

    /// Returns the position of the finding in the XML text. This is always `None` at present.
    ///
    /// Documents do not keep source positions. Event validation gives paths, not positions. So
    /// this method returns `None` and never a false position at the start of the input. Parse
    /// errors, which are not findings, keep their positions.
    #[must_use]
    pub const fn position(&self) -> Option<Position> {
        self.position
    }

    /// Returns the path of the element that the finding is about, such as `/order/quantity`.
    ///
    /// Schema findings, streaming support findings, and some findings about the whole document
    /// have no path. Use the path to help a person find the problem. It is not a byte range in
    /// the input.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// Returns the message text without the path.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{path}: ")?;
        }
        f.write_str(&self.message)
    }
}

impl Error for ValidationError {}

/// A list of one or more validation findings.
///
/// You get this value in three places:
///
/// - [`ValidationReport::into_result`] returns it when the report is not valid.
/// - [`AssessmentError::Processing`] holds it when validation stops at a limit or an unsupported
///   feature.
/// - [`CompilationError::Streaming`] holds it when streaming validation does not support the
///   schema.
///
/// Parse failures use [`AssessmentError::Parse`]. Errors in the schema use [`CompilationError`].
///
/// Unlike an iterator, you can read or display this value many times. Borrow the findings with
/// [`Self::iter`], [`Self::as_slice`], or `for finding in &errors`. The loop
/// `for finding in errors` consumes the value and gives owned findings. `Display` writes one
/// finding on each line. Use the categories, not the text, in program logic.
///
/// Equality and hashing compare the findings in order. They ignore the backtrace. With the
/// `serde` feature, the value is written as a plain list of findings.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{Schema, ValidationErrorCategory, ValidationErrorKind};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="n" type="xs:int"/>
/// </xs:schema>"#;
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
///
/// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<n>not a number</n>"))?;
/// let errors = schema.validate(&doc)?.into_result().err().ok_or("expected findings")?;
/// assert_eq!(errors.len(), 1);
/// assert_eq!(errors.as_slice()[0].kind(), ValidationErrorKind::Instance);
///
/// for finding in &errors {
///     match finding.category() {
///         ValidationErrorCategory::Value => println!("Correct the value: {}", finding.message()),
///         _ => println!("{finding}"),
///     }
/// }
///
/// // The value is a standard error, so `?` can return it.
/// let boxed: Box<dyn std::error::Error> = Box::new(errors);
/// assert!(boxed.to_string().starts_with("/n: "));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`ValidationReport::into_result`]: crate::xsd::ValidationReport::into_result
/// [`AssessmentError::Processing`]: crate::xsd::AssessmentError::Processing
/// [`AssessmentError::Parse`]: crate::xsd::AssessmentError::Parse
/// [`CompilationError::Streaming`]: crate::xsd::CompilationError::Streaming
/// [`CompilationError`]: crate::xsd::CompilationError
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize), serde(transparent))]
pub struct ValidationErrors {
    errors: Vec<ValidationError>,
    #[cfg(feature = "std")]
    #[cfg_attr(feature = "serde", serde(skip))]
    backtrace: Arc<Backtrace>,
}

impl ValidationErrors {
    pub(crate) fn operational_category(&self) -> Option<crate::ErrorCategory> {
        if self
            .errors
            .iter()
            .any(|error| error.category == ValidationErrorCategory::ResourceLimit)
        {
            Some(crate::ErrorCategory::ResourceLimit)
        } else if self
            .errors
            .iter()
            .any(|error| error.category == ValidationErrorCategory::UnsupportedFeature)
        {
            Some(crate::ErrorCategory::UnsupportedFeature)
        } else {
            None
        }
    }

    pub(crate) fn one(error: ValidationError) -> Self {
        Self {
            errors: vec![error],
            #[cfg(feature = "std")]
            backtrace: Arc::new(Backtrace::capture()),
        }
    }

    pub(super) fn from_schema_message(category: ValidationErrorCategory, message: String) -> Self {
        let mut error = ValidationError::schema(message);
        error.category = category;
        Self::one(error)
    }

    pub(super) fn from_instance_message(
        category: ValidationErrorCategory,
        message: String,
    ) -> Self {
        Self::one(ValidationError::instance_message(category, message))
    }

    pub(super) fn from_instance(
        category: ValidationErrorCategory,
        path: String,
        message: String,
    ) -> Self {
        Self::one(ValidationError::instance(category, path, message))
    }

    pub(super) fn from_checker(
        schema_errors: &[String],
        instance_errors: Vec<ValidationError>,
    ) -> Self {
        let mut errors = Vec::with_capacity(schema_errors.len() + instance_errors.len());
        errors.extend(schema_errors.iter().cloned().map(ValidationError::schema));
        errors.extend(instance_errors);
        assert!(!errors.is_empty(), "validation errors must not be empty");
        Self {
            errors,
            #[cfg(feature = "std")]
            backtrace: Arc::new(Backtrace::capture()),
        }
    }

    /// Returns the number of findings.
    #[must_use]
    pub fn len(&self) -> usize {
        self.errors.len()
    }

    /// Returns `true` when the list has no findings.
    ///
    /// A list that validation returns always has at least one finding.
    #[must_use]
    // #[gamma::skip(fn_value.bool_false, tag="equivalent", reason="Every constructor enforces the nonempty list invariant: from_checker asserts it, one constructs one finding, and combination preserves its nonempty inputs.")]
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    /// Returns the findings as a slice, in the order that validation produced them.
    #[must_use]
    pub fn as_slice(&self) -> &[ValidationError] {
        &self.errors
    }

    /// Returns an iterator over the findings. The value stays usable.
    pub fn iter(&self) -> slice::Iter<'_, ValidationError> {
        self.errors.iter()
    }

    /// Returns the backtrace that was captured when the error was created.
    ///
    /// This method needs the `std` feature. The standard library settings control the capture,
    /// for example `RUST_BACKTRACE`. The capture can be disabled. It is not a position in the XML.
    /// It does not change equality or hashing.
    #[cfg(feature = "std")]
    #[must_use]
    pub fn backtrace(&self) -> &Backtrace {
        &self.backtrace
    }
}

impl<'a> IntoIterator for &'a ValidationErrors {
    type Item = &'a ValidationError;
    type IntoIter = slice::Iter<'a, ValidationError>;

    fn into_iter(self) -> Self::IntoIter {
        self.errors.iter()
    }
}

impl IntoIterator for ValidationErrors {
    type Item = ValidationError;
    type IntoIter = vec::IntoIter<ValidationError>;

    fn into_iter(self) -> Self::IntoIter {
        self.errors.into_iter()
    }
}

impl PartialEq for ValidationErrors {
    fn eq(&self, other: &Self) -> bool {
        self.errors == other.errors
    }
}

impl Eq for ValidationErrors {}

impl Hash for ValidationErrors {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.errors.hash(state);
    }
}

impl AsRef<[ValidationError]> for ValidationErrors {
    fn as_ref(&self) -> &[ValidationError] {
        self.as_slice()
    }
}

impl fmt::Display for ValidationErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, error) in self.errors.iter().enumerate() {
            if index != 0 {
                f.write_str("\n")?;
            }
            write!(f, "{error}")?;
        }
        Ok(())
    }
}

impl Error for ValidationErrors {}

#[cfg(test)]
mod tests {
    #[cfg(feature = "std")]
    use alloc::format;

    #[test]
    #[cfg(feature = "serde")]
    fn dec10_schema_findings_serialize_without_inventing_an_instance_location() {
        let errors = super::ValidationErrors::from_checker(&["unsupported schema".into()], vec![]);
        assert_eq!(
            serde_json::to_value(&errors).expect("findings"),
            serde_json::json!([{
                "kind": "Schema", "category": "SchemaConstraint", "position": null,
                "path": null, "message": "unsupported schema"
            }])
        );
    }

    #[test]
    #[cfg(feature = "std")]
    #[expect(
        clippy::mutable_key_type,
        reason = "Only an excluded comparison counter mutates; finding equality and hash inputs remain immutable."
    )]
    fn dec10_distinct_finding_sets_preserve_hash_table_discrimination() {
        use core::cell::Cell;
        use core::hash::{Hash, Hasher};
        use std::collections::HashSet;
        use std::rc::Rc;
        #[derive(Clone)]
        struct Counted {
            findings: super::ValidationErrors,
            comparisons: Rc<Cell<usize>>,
        }
        impl PartialEq for Counted {
            fn eq(&self, other: &Self) -> bool {
                self.comparisons.set(self.comparisons.get() + 1);
                self.findings == other.findings
            }
        }
        impl Eq for Counted {}
        impl Hash for Counted {
            fn hash<H: Hasher>(&self, state: &mut H) {
                self.findings.hash(state);
            }
        }
        let comparisons = Rc::new(Cell::new(0));
        let findings: Vec<_> = (0..256)
            .map(|index| Counted {
                findings: super::ValidationErrors::from_checker(
                    &[format!("schema finding {index}")],
                    vec![],
                ),
                comparisons: Rc::clone(&comparisons),
            })
            .collect();
        let set: HashSet<_> = findings.iter().cloned().collect();
        comparisons.set(0);
        for finding in &findings {
            assert!(set.contains(finding));
        }
        assert!(
            comparisons.get() < findings.len() * 16,
            "distinct diagnostics must not all occupy one hash bucket"
        );
    }

    #[test]
    fn campaign_combined_findings_reserve_the_sum_and_keep_schema_findings_first() {
        let schema = ["first", "second", "third"].map(String::from);
        let errors = super::ValidationErrors::from_checker(
            &schema,
            vec![super::ValidationError::instance_message(
                super::ValidationErrorCategory::Type,
                "instance".into(),
            )],
        );
        assert_eq!(errors.errors.capacity(), 4);
        assert_eq!(
            errors
                .iter()
                .map(super::ValidationError::message)
                .collect::<Vec<_>>(),
            ["first", "second", "third", "instance"],
        );
    }

    extern crate std;

    use super::*;
    use alloc::string::ToString;
    use std::collections::HashSet;

    #[test]
    fn campaign_operational_categories_prefer_resource_failure_in_mixed_findings() {
        let mut errors = ValidationErrors::one(ValidationError::schema("bad schema".into()));
        errors.errors.push(ValidationError::instance(
            ValidationErrorCategory::UnsupportedFeature,
            "/r".into(),
            "unsupported".into(),
        ));
        assert_eq!(
            errors.operational_category(),
            Some(crate::ErrorCategory::UnsupportedFeature)
        );
        errors.errors.push(ValidationError::instance(
            ValidationErrorCategory::ResourceLimit,
            "/r".into(),
            "budget".into(),
        ));
        assert_eq!(
            errors.operational_category(),
            Some(crate::ErrorCategory::ResourceLimit)
        );
    }

    #[test]
    fn campaign_finding_display_propagates_separator_write_failures() {
        struct RejectNewline;
        impl fmt::Write for RejectNewline {
            fn write_str(&mut self, s: &str) -> fmt::Result {
                if s == "\n" { Err(fmt::Error) } else { Ok(()) }
            }
        }
        let mut errors = ValidationErrors::one(ValidationError::schema("first".into()));
        errors.errors.push(ValidationError::schema("second".into()));
        assert!(fmt::write(&mut RejectNewline, format_args!("{errors}")).is_err());
    }

    #[test]
    fn validation_findings_can_be_deduplicated_in_a_hash_set() {
        let first = ValidationError::instance(
            ValidationErrorCategory::Value,
            "/root".into(),
            "invalid".into(),
        );
        let mut unique = HashSet::new();
        assert!(unique.insert(first.clone()));
        assert!(!unique.insert(first));
        assert!(unique.insert(ValidationError::schema("invalid".into())));
        assert_eq!(unique.len(), 2);
    }

    #[test]
    #[cfg_attr(
        feature = "std",
        expect(
            clippy::mutable_key_type,
            reason = "equality and hashing ignore the lazily captured backtrace"
        )
    )]
    fn validation_findings_are_structured_and_reiterable() {
        let first = ValidationErrors::from_instance(
            ValidationErrorCategory::Value,
            "/root".into(),
            "invalid".into(),
        );
        let second = ValidationErrors::from_instance(
            ValidationErrorCategory::Value,
            "/root".into(),
            "invalid".into(),
        );
        assert_eq!(first, second);
        assert_eq!(AsRef::<[ValidationError]>::as_ref(&first), first.as_slice());
        let mut unique = HashSet::new();
        assert!(unique.insert(first.clone()));
        assert!(!unique.insert(second));
        assert_eq!(first.as_slice()[0].path(), Some("/root"));
        assert_eq!(first.to_string(), "/root: invalid");
        assert_eq!((&first).into_iter().count(), 1);
        assert_eq!((&first).into_iter().count(), 1);
        assert_ne!(
            first,
            ValidationErrors::from_schema_message(
                ValidationErrorCategory::SchemaConstraint,
                "/root: invalid".into()
            ),
        );
    }
}
