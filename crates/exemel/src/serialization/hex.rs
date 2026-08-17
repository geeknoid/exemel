use alloc::{string::String, vec::Vec};

#[cfg(feature = "readwrite-dom")]
use super::binary::write_encoded;
use super::binary::{Bytes, output_length};
use super::value_adapter::{TextValue, text_input, text_output, wrapper};
use super::{Context, Error, Limit};
#[cfg(feature = "readwrite-dom")]
use crate::XmlName;

/// A wrapper that maps bytes to one text value in hexadecimal.
///
/// Input accepts uppercase and lowercase digits. Output uses lowercase digits.
/// The input must contain complete pairs of digits, with no whitespace and no prefix.
/// The storage types are the same as for [`Binary`](super::Binary).
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{FromXmlEvents, Hex, ToXmlEvents};
///
/// let digest = Hex(vec![0xca_u8, 0xfe]);
/// assert!(digest.to_xml_string(XmlName::new("digest"))?.contains("<digest>cafe</digest>"));
/// assert_eq!(Hex::<Vec<u8>>::from_xml_str("<digest>CAFE</digest>")?, digest);
/// assert!(Hex::<Vec<u8>>::from_xml_str("<digest>caf</digest>").is_err());
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Hex<T = Vec<u8>>(pub T);

wrapper_conversions!(Hex<T>, 0);
wrapper!(Hex);

fn digit(byte: u8) -> Result<u8, Error> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(Error::mapping("invalid hexadecimal digit")),
    }
}

impl<T: Bytes> TextValue for Hex<T> {
    fn parse(text: &str, context: &Context) -> Result<Self, Error> {
        if !text.len().is_multiple_of(2) {
            return Err(Error::mapping("hexadecimal requires complete byte pairs"));
        }
        let length = text.len() / 2;
        context.limits().check(Limit::BinaryBytes, length)?;
        T::check_length(length)?;
        let mut bytes = Vec::with_capacity(length);
        for pair in text.as_bytes().as_chunks::<2>().0 {
            bytes.push((digit(pair[0])? << 4) | digit(pair[1])?);
        }
        T::from_bytes(bytes).map(Self)
    }

    fn format(&self, context: &Context) -> Result<String, Error> {
        format_hex(self, context)
    }
}

fn format_hex<T: AsRef<[u8]>>(value: &Hex<T>, context: &Context) -> Result<String, Error> {
    let bytes = value.0.as_ref();
    let mut text = String::with_capacity(output_length(bytes.len(), false, context)?);
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "The call still performs all hexadecimal writes; its unit result and Default::default() are identical.")]
    push_hex(bytes, &mut text);
    Ok(text)
}

fn push_hex(bytes: &[u8], out: &mut String) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    for &byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
}

#[cfg(feature = "readwrite-dom")]
fn write_hex<T: AsRef<[u8]>>(
    value: &Hex<T>,
    name: XmlName<'_>,
    out: &mut String,
    context: &mut Context,
) -> Result<(), Error> {
    let bytes = value.0.as_ref();
    let length = output_length(bytes.len(), false, context)?;
    write_encoded(name, out, context, length, |out| {
        // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec13 ba08f624d6ca: The call and its side effects are retained; replacing its unit result with Default::default still yields unit.")]
        push_hex(bytes, out);
    })
}

text_input!([T: Bytes] Hex<T>);
text_output!([T: AsRef<[u8]>] Hex<T>, format_hex, write = write_hex);

#[cfg(test)]
mod tests {
    use super::{Context, Error, Hex, Limit, TextValue};
    use crate::serialization::Limits;
    #[cfg(feature = "readwrite-dom")]
    use alloc::string::String;

    #[test]
    fn campaign_single_byte_hex_uses_two_scalar_bytes_not_four_base64_bytes() {
        let value = Hex([0xab]);
        let context = Context::new(Limits::default().with_scalar_bytes(2));
        assert_eq!(value.format(&context).expect("two hex digits"), "ab");
        #[cfg(feature = "readwrite-dom")]
        {
            let mut out = String::new();
            super::write_hex(
                &value,
                crate::XmlName::new("v"),
                &mut out,
                &mut Context::new(Limits::default().with_scalar_bytes(2)),
            )
            .expect("hex writer");
            assert_eq!(out, "<v>ab</v>");
        }
    }

    #[test]
    fn hexadecimal_text_formatting_round_trips_and_checks_scalar_limits() -> Result<(), Error> {
        let value = Hex([0x00, 0x7f, 0xab, 0xff]);
        let context = Context::new(Limits::default().with_scalar_bytes(8));
        let text = value.format(&context)?;
        assert_eq!(text, "007fabff");
        assert_eq!(Hex::<[u8; 4]>::parse(&text, &context)?, value);
        assert!(matches!(
            value.format(&Context::new(Limits::default().with_scalar_bytes(7))),
            Err(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 7
            }),
        ));
        Ok(())
    }
}
