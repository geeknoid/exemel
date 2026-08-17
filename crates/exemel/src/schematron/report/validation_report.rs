use alloc::vec;
use alloc::vec::Vec;
use core::slice;

use super::{MessageKind, ValidationMessage};
use core::fmt;

/// The findings of a validation: failed assertions and triggered reports.
///
/// Collect a report from the [`ValidationMessage`] values of a validator, or get one from
/// [`SchematronForStreaming::validate_reader`](crate::schematron::SchematronForStreaming::validate_reader).
/// Operational failures, such as an unresolved
/// auxiliary document or a dynamic `XPath` error, are [`crate::Error`] values and not part of
/// the report. The findings for the main document come in document order. The findings of
/// patterns with a `documents` attribute come after them, in order inside each referenced
/// document. Separate XML documents have no shared document order.
///
/// Read the findings with [`Self::messages`], or iterate over `&report` or `report`. Call
/// [`Self::is_valid`] to separate failed assertions from informational reports. Call
/// [`Self::to_svrl`] to write SVRL. [`Self::default`] creates an empty, valid report. It
/// does not validate input.
///
/// With the `serde` feature, a report serializes as a struct with a `valid` flag and a
/// `messages` list.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{MessageKind, SchematronForStreaming, ValidationReport};
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="item">
///          <assert test="@id">No id.</assert><report test="@draft">A draft.</report>
///        </rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
///
/// let report = schema.validate_reader(StringEventReader::from_str("<list><item/><item id='2' draft='1'/></list>"))?;
/// assert!(!report.is_valid());
/// let kinds: Vec<MessageKind> = report.messages().map(|message| message.kind()).collect();
/// assert_eq!(kinds, [MessageKind::Assert, MessageKind::Report]);
///
/// // A report with only `report` findings is valid.
/// let drafts: ValidationReport = report.into_iter().filter(|m| m.kind() == MessageKind::Report).collect();
/// assert!(drafts.is_valid());
/// assert!(ValidationReport::default().is_valid());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ValidationReport {
    messages: Vec<ValidationMessage>,
}

impl FromIterator<ValidationMessage> for ValidationReport {
    fn from_iter<T: IntoIterator<Item = ValidationMessage>>(iter: T) -> Self {
        Self {
            messages: iter.into_iter().collect(),
        }
    }
}

impl Extend<ValidationMessage> for ValidationReport {
    fn extend<T: IntoIterator<Item = ValidationMessage>>(&mut self, iter: T) {
        self.messages.extend(iter);
    }
}

impl AsRef<[ValidationMessage]> for ValidationReport {
    fn as_ref(&self) -> &[ValidationMessage] {
        &self.messages
    }
}

impl AsMut<[ValidationMessage]> for ValidationReport {
    fn as_mut(&mut self) -> &mut [ValidationMessage] {
        &mut self.messages
    }
}

impl<'a> IntoIterator for &'a ValidationReport {
    type Item = &'a ValidationMessage;
    type IntoIter = slice::Iter<'a, ValidationMessage>;

    fn into_iter(self) -> Self::IntoIter {
        self.messages.iter()
    }
}

impl IntoIterator for ValidationReport {
    type Item = ValidationMessage;
    type IntoIter = vec::IntoIter<ValidationMessage>;

    fn into_iter(self) -> Self::IntoIter {
        self.messages.into_iter()
    }
}

impl ValidationReport {
    /// Creates an empty report.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Iterates over findings in report order.
    pub fn iter(&self) -> slice::Iter<'_, ValidationMessage> {
        self.messages.iter()
    }

    /// Iterates over mutable findings in report order.
    pub fn iter_mut(&mut self) -> slice::IterMut<'_, ValidationMessage> {
        self.messages.iter_mut()
    }
    #[cfg(test)]
    pub(crate) fn from_messages(messages: Vec<ValidationMessage>) -> Self {
        Self { messages }
    }

    /// Returns an iterator over the failed `assert` and triggered `report` findings, in report
    /// order.
    ///
    /// The findings for the main document come in document order. The findings for the
    /// documents of a `documents` attribute come after them, in order inside each document.
    /// The iterator supports `len`. An empty iterator means that no assertion failed and no
    /// report fired. It does not mean that each pattern matched a node.
    pub fn messages(&self) -> slice::Iter<'_, ValidationMessage> {
        self.messages.iter()
    }

    /// Returns `true` if the report contains no failed `assert`.
    ///
    /// A triggered `report` is informational, so it does not make a document invalid. This
    /// method does not show that the validation completed. Drain the validator first.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::{MessageKind, Schematron, ValidationItem, ValidationReport};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><pattern><rule context="order">
    ///          <assert test="@id">An order needs an id.</assert>
    ///          <report test="@id">An identified order.</report>
    ///        </rule></pattern></schema>"#,
    /// ))?)?
    /// .into_result()?;
    ///
    /// for (xml, valid, kind) in [("<order id='o1'/>", true, MessageKind::Report), ("<order/>", false, MessageKind::Assert)] {
    ///     let instance = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
    ///     let mut report = ValidationReport::default();
    ///     for item in schema.validate(&instance) {
    ///         match item? {
    ///             ValidationItem::Message(message) => report.extend([message]),
    ///             ValidationItem::Document(request) => request.unavailable()?,
    ///         }
    ///     }
    ///     assert_eq!(report.is_valid(), valid);
    ///     assert_eq!(report.messages().map(|m| m.kind()).collect::<Vec<_>>(), [kind]);
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn is_valid(&self) -> bool {
        !self.messages().any(|m| m.kind() == MessageKind::Assert)
    }
}

impl<'a> IntoIterator for &'a mut ValidationReport {
    type Item = &'a mut ValidationMessage;
    type IntoIter = slice::IterMut<'a, ValidationMessage>;
    fn into_iter(self) -> Self::IntoIter {
        self.messages.iter_mut()
    }
}

impl fmt::Display for ValidationReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({} findings)",
            if self.is_valid() { "valid" } else { "invalid" },
            self.messages.len()
        )?;
        for finding in &self.messages {
            write!(f, "\n{finding}")?;
        }
        Ok(())
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for ValidationReport {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(serde::Serialize)]
        #[serde(rename = "ValidationReport")]
        struct Report<'a> {
            valid: bool,
            messages: &'a [ValidationMessage],
        }
        Report {
            valid: self.is_valid(),
            messages: &self.messages,
        }
        .serialize(serializer)
    }
}

#[cfg(all(test, feature = "serde", feature = "std"))]
mod serialization_tests {
    use alloc::string::ToString;
    use serde::Serialize;
    use serde::ser::Impossible;
    use std::io;

    struct HeaderProbe;

    fn rejected_value() -> serde_json::Error {
        <serde_json::Error as serde::ser::Error>::custom("unexpected report representation")
    }

    macro_rules! reject_value {
        ($($method:ident($($arg:ident: $ty:ty),*);)*) => {
            $(fn $method(self, $(_: $ty),*) -> Result<Self::Ok, Self::Error> {
                Err(rejected_value())
            })*
        };
    }

    impl serde::Serializer for HeaderProbe {
        type Ok = ();
        type Error = serde_json::Error;
        type SerializeSeq = Impossible<(), Self::Error>;
        type SerializeTuple = Impossible<(), Self::Error>;
        type SerializeTupleStruct = Impossible<(), Self::Error>;
        type SerializeTupleVariant = Impossible<(), Self::Error>;
        type SerializeMap = Impossible<(), Self::Error>;
        type SerializeStruct = Impossible<(), Self::Error>;
        type SerializeStructVariant = Impossible<(), Self::Error>;

        reject_value! {
            serialize_bool(v: bool); serialize_i8(v: i8); serialize_i16(v: i16);
            serialize_i32(v: i32); serialize_i64(v: i64); serialize_u8(v: u8);
            serialize_u16(v: u16); serialize_u32(v: u32); serialize_u64(v: u64);
            serialize_f32(v: f32); serialize_f64(v: f64); serialize_char(v: char);
            serialize_str(v: &str); serialize_bytes(v: &[u8]);
            serialize_none(); serialize_unit();
            serialize_unit_struct(name: &'static str);
            serialize_unit_variant(name: &'static str, index: u32, variant: &'static str);
        }

        fn serialize_some<T: ?Sized + Serialize>(self, _: &T) -> Result<(), Self::Error> {
            Err(rejected_value())
        }

        fn serialize_newtype_struct<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: &T,
        ) -> Result<(), Self::Error> {
            Err(rejected_value())
        }

        fn serialize_newtype_variant<T: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: &T,
        ) -> Result<(), Self::Error> {
            Err(rejected_value())
        }

        fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> {
            Err(rejected_value())
        }

        fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Self::Error> {
            Err(rejected_value())
        }

        fn serialize_tuple_struct(
            self,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeTupleStruct, Self::Error> {
            Err(rejected_value())
        }

        fn serialize_tuple_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeTupleVariant, Self::Error> {
            Err(rejected_value())
        }

        fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Self::Error> {
            Err(rejected_value())
        }

        fn serialize_struct(
            self,
            name: &'static str,
            len: usize,
        ) -> Result<Self::SerializeStruct, Self::Error> {
            assert_eq!(name, "ValidationReport");
            assert_eq!(len, 2);
            Err(<serde_json::Error as serde::ser::Error>::custom(
                "report metadata accepted",
            ))
        }

        fn serialize_struct_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> Result<Self::SerializeStructVariant, Self::Error> {
            Err(rejected_value())
        }
    }

    #[test]
    fn report_serialization_preserves_its_struct_name_and_exact_field_count() {
        let error = super::ValidationReport::default()
            .serialize(HeaderProbe)
            .expect_err("the probe stops after checking the metadata");
        assert_eq!(error.to_string(), "report metadata accepted");
    }

    struct LimitedOutput(usize);

    impl io::Write for LimitedOutput {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.len() > self.0 {
                return Err(io::Error::other("report sink is full"));
            }
            self.0 -= buf.len();
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn report_serialization_returns_sink_failures_from_each_field() {
        let report = super::ValidationReport::default();
        for allowance in [1, b"{\"valid\":true".len()] {
            let error = serde_json::to_writer(LimitedOutput(allowance), &report)
                .expect_err("the field cannot be written completely");
            assert!(error.is_io());
            assert!(error.to_string().contains("report sink is full"));
        }
        assert_eq!(
            serde_json::to_vec(&report).expect("complete report"),
            b"{\"valid\":true,\"messages\":[]}"
        );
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
        let sch = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern><rule context="r"><assert test="false()">bad</assert></rule></pattern></schema>"#;
        let schema = crate::schematron::SchematronForStreaming::compile(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(sch),
            )
            .expect("sch"),
        )
        .expect("compile")
        .into_result()
        .expect("ready");
        let report = schema
            .validate_reader(crate::stream::adapters::StringEventReader::from_str("<r/>"))
            .expect("report");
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

#[cfg(all(test, feature = "serde", feature = "std"))]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use std::io;

    struct RejectOutput;

    impl io::Write for RejectOutput {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let _ = buf;
            Err(io::Error::other("rejected report start"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn serialization_propagates_a_failure_to_start_the_report() {
        let mut serializer = serde_json::Serializer::new(RejectOutput);
        let error = serde::Serialize::serialize(&ValidationReport::default(), &mut serializer)
            .expect_err("the serializer could not begin its object");
        assert!(error.to_string().contains("rejected report start"));
    }
}
