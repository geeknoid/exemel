use super::{AssessmentError, ValidationError, ValidationErrors};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;
use core::slice;

/// The result of a completed XSD validation, with a finding for each schema violation.
///
/// A finding is one [`ValidationError`] that explains a schema violation. Validation returns a
/// report when it gets to the end of the document. The report is valid when it has no findings.
/// When validation cannot complete, you get an [`AssessmentError`] and no report.
///
/// The type parameter `T` is the value of a valid validation. It is `()` for
/// [`Schema::validate`] and [`Psvi`] for [`Schema::validate_psvi`].
///
/// - [`Self::is_valid`] tells you if the document is valid.
/// - [`Self::findings`] lists the violations.
/// - [`Self::value`] gives the value of a valid validation.
/// - [`Self::into_result`] turns the report into a `Result`, so that you can use `?`.
///
/// A report does not promise that validation examined every schema constraint. Streaming
/// validation stops checking schema constraints at the first finding. It still checks the XML
/// structure to the end of the input.
///
/// With the `serde` feature, a report implements `serde::Serialize`. It writes a struct with a
/// `valid` flag and a `findings` list. It does not include the value.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{Schema, ValidationErrorCategory};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="quantity" type="xs:positiveInteger"/>
/// </xs:schema>"#;
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
///
/// let good = ReadOnlyDocument::parse(StringEventReader::from_str("<quantity>3</quantity>"))?;
/// let report = schema.validate(&good)?;
/// assert!(report.is_valid());
/// assert!(report.findings().is_empty());
/// report.into_result()?;
///
/// let bad = ReadOnlyDocument::parse(StringEventReader::from_str("<quantity>0</quantity>"))?;
/// let report = schema.validate(&bad)?;
/// assert!(!report.is_valid());
/// let finding = report.findings().first().ok_or("expected a finding")?;
/// assert_eq!(finding.category(), ValidationErrorCategory::Value);
/// assert_eq!(finding.path(), Some("/quantity"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`Schema::validate`]: super::Schema::validate
/// [`Schema::validate_psvi`]: super::Schema::validate_psvi
/// [`Psvi`]: super::Psvi
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[must_use = "inspect is_valid() or the findings"]
pub struct ValidationReport<T = ()> {
    assessment: Result<T, ValidationErrors>,
}

impl<T> ValidationReport<T> {
    /// Iterates over the validation findings.
    pub fn iter(&self) -> slice::Iter<'_, ValidationError> {
        self.findings().iter()
    }
    pub(super) fn from_assessment(
        assessment: Result<T, ValidationErrors>,
    ) -> Result<Self, AssessmentError> {
        match assessment {
            Err(errors) if errors.operational_category().is_some() => {
                Err(AssessmentError::Processing(errors))
            }

            assessment => Ok(Self { assessment }),
        }
    }

    /// Returns `true` when validation found no schema violations.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::Schema;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="flag" type="xs:boolean"/>
    /// </xs:schema>"#;
    /// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
    ///     .into_result()?;
    ///
    /// let yes = ReadOnlyDocument::parse(StringEventReader::from_str("<flag>true</flag>"))?;
    /// let maybe = ReadOnlyDocument::parse(StringEventReader::from_str("<flag>maybe</flag>"))?;
    /// assert!(schema.validate(&yes)?.is_valid());
    /// assert!(!schema.validate(&maybe)?.is_valid());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.assessment.is_ok()
    }

    /// Returns the findings in the order that validation produced them.
    ///
    /// The slice is empty when the report is valid.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{Schema, ValidationErrorKind};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="flag" type="xs:boolean"/>
    /// </xs:schema>"#;
    /// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
    ///     .into_result()?;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<flag>maybe</flag>"))?;
    /// let report = schema.validate(&doc)?;
    /// for finding in report.findings() {
    ///     assert_eq!(finding.kind(), ValidationErrorKind::Instance);
    ///     println!("{finding}");
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn findings(&self) -> &[ValidationError] {
        match &self.assessment {
            Ok(_) => &[],
            Err(errors) => errors.as_slice(),
        }
    }

    /// Returns the value of a valid validation, such as the [`Psvi`] type annotations.
    ///
    /// Returns `None` when the report is not valid.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::Schema;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="flag" type="xs:boolean"/>
    /// </xs:schema>"#;
    /// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
    ///     .into_result()?;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<flag>true</flag>"))?;
    /// let root = doc.document_element().ok_or("no root")?;
    /// let report = schema.validate_psvi(&doc)?;
    /// let psvi = report.value().ok_or("the document is not valid")?;
    /// let info = psvi.element_type(root.handle()).ok_or("no type")?;
    /// assert_eq!(info.name.as_deref(), Some("boolean"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// [`Psvi`]: super::Psvi
    #[must_use]
    pub fn value(&self) -> Option<&T> {
        self.assessment.as_ref().ok()
    }

    /// Converts the report into the value of a valid validation, or into its findings.
    ///
    /// Use this method to handle a schema violation as an error with `?`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{Schema, ValidationErrors};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="flag" type="xs:boolean"/>
    /// </xs:schema>"#;
    /// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
    ///     .into_result()?;
    ///
    /// let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<flag>maybe</flag>"))?;
    /// let result: Result<(), ValidationErrors> = schema.validate(&doc)?.into_result();
    /// let errors = result.err().ok_or("expected findings")?;
    /// assert_eq!(errors.len(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the findings as [`ValidationErrors`] when the report is not valid. The collection
    /// has at least one finding.
    pub fn into_result(self) -> Result<T, ValidationErrors> {
        self.assessment
    }
}

impl<T> AsRef<[ValidationError]> for ValidationReport<T> {
    fn as_ref(&self) -> &[ValidationError] {
        self.findings()
    }
}

impl<'a, T> IntoIterator for &'a ValidationReport<T> {
    type Item = &'a ValidationError;
    type IntoIter = slice::Iter<'a, ValidationError>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Consumes the findings, discarding the validated value. Use `into_result` to recover that value.
impl<T> IntoIterator for ValidationReport<T> {
    type Item = ValidationError;
    type IntoIter = vec::IntoIter<ValidationError>;
    fn into_iter(self) -> Self::IntoIter {
        match self.assessment {
            Ok(_) => Vec::new().into_iter(),
            Err(errors) => errors.into_iter(),
        }
    }
}

impl<T> fmt::Display for ValidationReport<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({} findings)",
            if self.is_valid() { "valid" } else { "invalid" },
            self.findings().len()
        )?;
        for finding in self {
            write!(f, "\n{finding}")?;
        }
        Ok(())
    }
}

#[cfg(feature = "serde")]
impl<T> serde::Serialize for ValidationReport<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;

        let mut report = serializer.serialize_struct("ValidationReport", 2)?;
        report.serialize_field("valid", &self.is_valid())?;
        report.serialize_field("findings", self.findings())?;
        report.end()
    }
}

#[cfg(all(test, feature = "serde"))]
mod dec10_tests {
    use super::*;
    use alloc::string::ToString;
    use serde::Serialize;
    use serde::ser::{Impossible, SerializeStruct};

    struct Probe {
        fail: Option<&'static str>,
        fields: Vec<&'static str>,
    }

    fn failure() -> serde_json::Error {
        <serde_json::Error as serde::ser::Error>::custom("field failure")
    }

    macro_rules! reject {
        ($($method:ident($($arg:ident: $ty:ty),*);)*) => {
            $(fn $method(self, $(_: $ty),*) -> Result<Self::Ok, Self::Error> {
                Err(failure())
            })*
        };
    }

    impl serde::Serializer for Probe {
        type Ok = Vec<&'static str>;
        type Error = serde_json::Error;
        type SerializeSeq = Impossible<Self::Ok, Self::Error>;
        type SerializeTuple = Impossible<Self::Ok, Self::Error>;
        type SerializeTupleStruct = Impossible<Self::Ok, Self::Error>;
        type SerializeTupleVariant = Impossible<Self::Ok, Self::Error>;
        type SerializeMap = Impossible<Self::Ok, Self::Error>;
        type SerializeStruct = Self;
        type SerializeStructVariant = Impossible<Self::Ok, Self::Error>;

        reject! {
            serialize_bool(v: bool); serialize_i8(v: i8); serialize_i16(v: i16);
            serialize_i32(v: i32); serialize_i64(v: i64); serialize_u8(v: u8);
            serialize_u16(v: u16); serialize_u32(v: u32); serialize_u64(v: u64);
            serialize_f32(v: f32); serialize_f64(v: f64); serialize_char(v: char);
            serialize_str(v: &str); serialize_bytes(v: &[u8]);
            serialize_none(); serialize_unit();
            serialize_unit_struct(name: &'static str);
            serialize_unit_variant(name: &'static str, index: u32, variant: &'static str);
        }
        fn serialize_some<T: ?Sized + Serialize>(self, _: &T) -> Result<Self::Ok, Self::Error> {
            Err(failure())
        }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: &T,
        ) -> Result<Self::Ok, Self::Error> {
            Err(failure())
        }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: &T,
        ) -> Result<Self::Ok, Self::Error> {
            Err(failure())
        }
        fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
            Err(failure())
        }
        fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Self::Error> {
            Err(failure())
        }
        fn serialize_tuple_struct(
            self,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeTupleStruct, Self::Error> {
            Err(failure())
        }
        fn serialize_tuple_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeTupleVariant, Self::Error> {
            Err(failure())
        }
        fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
            Err(failure())
        }
        fn serialize_struct(
            self,
            name: &'static str,
            len: usize,
        ) -> Result<Self::SerializeStruct, Self::Error> {
            assert_eq!(name, "ValidationReport");
            assert_eq!(len, 2);
            Ok(self)
        }
        fn serialize_struct_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeStructVariant, Self::Error> {
            Err(failure())
        }
    }

    impl SerializeStruct for Probe {
        type Ok = Vec<&'static str>;
        type Error = serde_json::Error;

        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            _: &T,
        ) -> Result<(), Self::Error> {
            if self.fail == Some(key) {
                return Err(failure());
            }
            self.fields.push(key);
            Ok(())
        }

        fn end(self) -> Result<Self::Ok, Self::Error> {
            Ok(self.fields)
        }
    }

    #[test]
    fn dec10_report_serialization_retains_struct_metadata_and_propagates_each_field_error() {
        let report = ValidationReport::from_assessment(Ok(())).expect("report");
        for fail in [None, Some("valid"), Some("findings")] {
            let result = report.serialize(Probe {
                fail,
                fields: Vec::new(),
            });
            match fail {
                None => assert_eq!(result.expect("fields"), ["valid", "findings"]),
                Some(_) => assert_eq!(
                    result.expect_err("field failure").to_string(),
                    "field failure"
                ),
            }
        }
    }

    #[test]
    fn display_propagates_formatter_error() {
        struct FailAfter(usize);
        impl core::fmt::Write for FailAfter {
            fn write_str(&mut self, _: &str) -> core::fmt::Result {
                if self.0 == 0 {
                    return Err(core::fmt::Error);
                }
                self.0 -= 1;
                Ok(())
            }
        }
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="q" type="xs:positiveInteger"/></xs:schema>"#;
        let schema = crate::xsd::Schema::compile(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(xsd),
            )
            .expect("xsd"),
        )
        .expect("compile")
        .into_result()
        .expect("ready");
        let bad = crate::dom::ReadOnlyDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<q>0</q>"),
        )
        .expect("bad");
        let report = schema.validate(&bad).expect("report");
        assert!(!report.is_valid());
        let mut saw_err = false;
        let mut saw_ok = false;
        for limit in 0..32 {
            let mut out = FailAfter(limit);
            if core::fmt::Write::write_fmt(&mut out, format_args!("{report}")).is_err() {
                saw_err = true;
            } else {
                saw_ok = true;
                break;
            }
        }
        assert!(saw_err && saw_ok);
    }
}
