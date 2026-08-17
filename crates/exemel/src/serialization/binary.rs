use alloc::{boxed::Box, string::String, vec, vec::Vec};
use core::fmt;

use base64::{Engine, engine::general_purpose::STANDARD};

use super::value_adapter::{TextValue, text_input, text_output, wrapper};
use super::{Context, Error, Limit};
#[cfg(feature = "readwrite-dom")]
use crate::XmlName;
use base64::DecodeSliceError;
use core::error;

#[derive(Debug)]
struct Base64Error(DecodeSliceError);

impl fmt::Display for Base64Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl error::Error for Base64Error {}

/// A wrapper that maps bytes to one text value in base64.
///
/// The text uses padded RFC 4648 base64, with no whitespace and with canonical trailing bits.
/// A plain `Vec<u8>` maps to one `<item>` child for each byte. This wrapper maps all the bytes to one text value.
/// The storage can be `Vec<u8>`, `Box<[u8]>`, `[u8; N]`, or `String`.
/// Input always needs owned storage.
/// With `String` storage, the text holds the UTF-8 bytes of the string, including characters that XML forbids.
/// The [`Limits::binary_bytes`](super::Limits::binary_bytes) limit bounds the decoded size.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{Binary, FromXmlEvents, ToXmlEvents};
///
/// let key = Binary(vec![0_u8, 255]);
/// let xml = key.to_xml_string(XmlName::new("key"))?;
/// assert!(xml.contains("<key>AP8=</key>"));
/// assert_eq!(Binary::<Vec<u8>>::from_xml_str(xml)?, key);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Binary<T = Vec<u8>>(pub T);

wrapper_conversions!(Binary<T>, 0);

/// Another name for [`Binary`], which makes the base64 encoding clear in your code.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{Base64, ToXmlEvents};
///
/// let data = Base64::<Vec<u8>>::new(vec![1, 2, 3]);
/// let xml = data.to_xml_string(XmlName::new("data"))?;
/// assert!(xml.ends_with("<data>AQID</data>"));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub type Base64<T = Vec<u8>> = Binary<T>;

/// A string that the library writes as its UTF-8 bytes in base64.
///
/// Use it for a string that can contain characters that XML text cannot hold, such as control characters.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{BinaryString, FromXmlEvents, ToXmlEvents};
///
/// let note = BinaryString::new(String::from("bell\u{7}"));
/// let xml = note.to_xml_string(XmlName::new("note"))?;
/// assert!(xml.ends_with("<note>YmVsbAc=</note>"));
/// assert_eq!(BinaryString::from_xml_str(xml)?, note);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub type BinaryString = Binary<String>;

wrapper!(Binary);

pub(super) trait Bytes: AsRef<[u8]> + Sized {
    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error>;
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "This default implementation ignores its sole length argument; fixed-size implementations override it.")]
    fn check_length(_length: usize) -> Result<(), Error> {
        Ok(())
    }
}

impl Bytes for Vec<u8> {
    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error> {
        Ok(bytes)
    }
}

impl Bytes for Box<[u8]> {
    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error> {
        Ok(bytes.into_boxed_slice())
    }
}

impl Bytes for String {
    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error> {
        Self::from_utf8(bytes).map_err(Error::custom)
    }
}

impl<const N: usize> Bytes for [u8; N] {
    fn check_length(length: usize) -> Result<(), Error> {
        if length == N {
            Ok(())
        } else {
            Err(Error::mapping("incorrect binary array length"))
        }
    }
    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error> {
        Ok(bytes
            .try_into()
            .expect("check_length admitted exactly N decoded bytes"))
    }
}

pub(super) fn output_length(bytes: usize, base64: bool, context: &Context) -> Result<usize, Error> {
    context.limits().check(Limit::BinaryBytes, bytes)?;
    let length = if base64 {
        bytes.checked_add(2).and_then(|n| (n / 3).checked_mul(4))
    } else {
        bytes.checked_mul(2)
    }
    .ok_or_else(|| Error::LimitExceeded {
        limit: Limit::ScalarBytes,
        maximum: context.limits().scalar_bytes(),
    })?;
    context.limits().check(Limit::ScalarBytes, length)?;
    Ok(length)
}

impl<T: Bytes> TextValue for Binary<T> {
    fn parse(text: &str, context: &Context) -> Result<Self, Error> {
        if !text.len().is_multiple_of(4) {
            return Err(Error::mapping("base64 requires complete padded quartets"));
        }
        let padding = text.bytes().rev().take_while(|&b| b == b'=').count();
        if padding > 2 {
            return Err(Error::mapping("invalid base64 padding"));
        }
        let length = (text.len() / 4 * 3).saturating_sub(padding);
        context.limits().check(Limit::BinaryBytes, length)?;
        T::check_length(length)?;
        let mut bytes = vec![0; length];
        let written = STANDARD
            .decode_slice(text, &mut bytes)
            .map_err(|error| Error::custom(Base64Error(error)))?;
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Successful canonical padded base64 writes exactly the precomputed decoded length; invalid input returns before truncate, so this never changes bytes.")]
        bytes.truncate(written);
        T::from_bytes(bytes).map(Self)
    }

    fn format(&self, context: &Context) -> Result<String, Error> {
        format_binary(self, context)
    }
}

fn format_binary<T: AsRef<[u8]>>(value: &Binary<T>, context: &Context) -> Result<String, Error> {
    output_length(value.0.as_ref().len(), true, context)?;
    Ok(STANDARD.encode(value.0.as_ref()))
}

// Base64 and hex digits never need escaping, so the string writer appends them directly after the
// same limit checks that `format_binary` and `format_hex` apply.
#[cfg(feature = "readwrite-dom")]
fn write_binary<T: AsRef<[u8]>>(
    value: &Binary<T>,
    name: XmlName<'_>,
    out: &mut String,
    context: &mut Context,
) -> Result<(), Error> {
    let bytes = value.0.as_ref();
    let length = output_length(bytes.len(), true, context)?;
    write_encoded(name, out, context, length, |out| {
        STANDARD.encode_string(bytes, out);
    })
}

#[cfg(feature = "readwrite-dom")]
pub(super) fn write_encoded(
    name: XmlName<'_>,
    out: &mut String,
    context: &mut Context,
    length: usize,
    encode: impl FnOnce(&mut String),
) -> Result<(), Error> {
    super::derive_support::events::validate_name(name)?;
    context.enter_element()?;
    let result = super::scalar::write_open(name, out, context).map(|()| {
        out.reserve(length);
        encode(out);
        super::scalar::write_close(name, out);
    });
    context.leave_element();
    result
}

text_input!([T: Bytes] Binary<T>);
text_output!([T: AsRef<[u8]>] Binary<T>, format_binary, write = write_binary);

#[cfg(test)]
mod tests {
    use super::super::Hex;
    use super::{Context, Error, Limit, TextValue, output_length};
    use crate::serialization::Limits;
    #[cfg(feature = "readwrite-dom")]
    use alloc::string::String;
    use alloc::vec::Vec;

    #[test]
    fn campaign_encoded_lengths_round_up_at_each_residue_and_enforce_exact_limits() {
        let context = Context::new(Limits::default());
        for (bytes, base64, hex) in [(0, 0, 0), (1, 4, 2), (2, 4, 4), (3, 4, 6), (4, 8, 8)] {
            assert_eq!(
                output_length(bytes, true, &context).expect("base64"),
                base64
            );
            assert_eq!(output_length(bytes, false, &context).expect("hex"), hex);
        }
        for (bytes, base64, maximum) in [(1, true, 4), (3, false, 6)] {
            let exact = Context::new(Limits::default().with_scalar_bytes(maximum));
            assert_eq!(
                output_length(bytes, base64, &exact).expect("exact limit"),
                maximum
            );
            assert!(matches!(
                output_length(
                    bytes,
                    base64,
                    &Context::new(Limits::default().with_scalar_bytes(maximum - 1))
                ),
                Err(Error::LimitExceeded {
                    limit: Limit::ScalarBytes,
                    ..
                })
            ));
        }
    }

    #[test]
    fn campaign_binary_errors_preserve_padding_pair_and_array_diagnostics() {
        use super::Binary;
        use alloc::string::ToString as _;
        let context = Context::new(Limits::default());
        for input in ["A===", "===="] {
            assert_eq!(
                Binary::<Vec<u8>>::parse(input, &context)
                    .expect_err("excess padding")
                    .to_string(),
                "invalid base64 padding"
            );
        }
        assert_eq!(
            Hex::<Vec<u8>>::parse("a", &context)
                .expect_err("odd hex")
                .to_string(),
            "hexadecimal requires complete byte pairs"
        );
        for error in [
            Binary::<[u8; 2]>::parse("Zg==", &context).expect_err("one byte"),
            Hex::<[u8; 2]>::parse("66", &context).expect_err("one byte"),
        ] {
            assert_eq!(error.to_string(), "incorrect binary array length");
        }
        assert_eq!(
            Binary::<[u8; 1]>::parse("Zg==", &context)
                .expect("one byte")
                .0,
            [b'f']
        );
        assert_eq!(
            Binary::<[u8; 9]>::parse("YWJjZGVmZ2hp", &context)
                .expect("three complete quartets")
                .0,
            *b"abcdefghi"
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn campaign_encoded_writer_reserves_payload_before_invoking_encoder() {
        let mut out = String::with_capacity(8);
        super::write_encoded(
            crate::XmlName::new("v"),
            &mut out,
            &mut Context::new(Limits::default()),
            4096,
            |out| {
                assert!(out.capacity() >= out.len() + 4096);
                out.push_str("encoded");
            },
        )
        .expect("writer");
        assert_eq!(out, "<v>encoded</v>");
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn campaign_encoded_writer_rejects_bad_names_and_depth_without_calling_encoder() {
        use crate::XmlName;
        for (name, depth) in [(XmlName::new("bad:name"), 10), (XmlName::new("v"), 0)] {
            let mut context = Context::new(Limits::default().with_depth(depth));
            let mut out = String::new();
            let mut called = false;
            super::write_encoded(name, &mut out, &mut context, 4, |_| called = true)
                .expect_err("invalid output admission");
            assert!(!called);
            assert_eq!(out, "");
            assert_eq!(context.depth(), 0);
        }
    }

    #[test]
    fn encoded_lengths_detect_both_addition_and_multiplication_overflow() {
        let context = Context::new(
            Limits::default()
                .with_binary_bytes(usize::MAX)
                .with_scalar_bytes(usize::MAX),
        );
        for (bytes, base64) in [
            (usize::MAX, true),
            (usize::MAX - 2, true),
            (usize::MAX, false),
        ] {
            assert!(matches!(
                output_length(bytes, base64, &context),
                Err(Error::LimitExceeded {
                    limit: Limit::ScalarBytes,
                    maximum: usize::MAX
                }),
            ));
        }
    }
}
