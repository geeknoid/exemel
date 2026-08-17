use alloc::{ffi::CString, string::String, vec::Vec};
use core::ffi::CStr;

use super::value_adapter::{TextValue, text_mapping, wrapper};
use super::{Binary, Context, Error};
#[cfg(feature = "std")]
use std::ffi::OsStr;
#[cfg(feature = "std")]
use std::path::Path;

/// A wrapper that maps a platform string to base64 text without loss.
///
/// The text holds these bytes:
///
/// - `CString`: The bytes without the terminating NUL.
/// - `OsString` and `PathBuf` on Unix: The raw bytes.
/// - `OsString` and `PathBuf` on Windows: The UTF-16 code units in little-endian order, including unpaired surrogates.
///
/// Platform strings are not portable between platforms. Read them on the same platform family that wrote them.
///
/// # Examples
///
/// ```
/// use std::ffi::CString;
///
/// use exemel::model::XmlName;
/// use exemel::serialization::{FromXmlEvents, PlatformBytes, ToXmlEvents};
///
/// // These bytes are not UTF-8, so they cannot be XML text.
/// let name = PlatformBytes(CString::new(vec![0x66_u8, 0xff])?);
/// let xml = name.to_xml_string(XmlName::new("name"))?;
/// assert!(xml.contains("<name>Zv8=</name>"));
/// assert_eq!(PlatformBytes::<CString>::from_xml_str(xml)?, name);
/// # Ok::<(), Box<dyn core::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PlatformBytes<T>(pub T);

wrapper_conversions!(PlatformBytes<T>, 0);

wrapper!(PlatformBytes);

trait Storage: Sized {
    fn bytes(&self, context: &Context) -> Result<Vec<u8>, Error>;
    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error>;
}

impl Storage for CString {
    fn bytes(&self, context: &Context) -> Result<Vec<u8>, Error> {
        super::binary::output_length(self.as_bytes().len(), true, context)?;
        Ok(self.as_bytes().to_vec())
    }
    fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error> {
        Self::new(bytes).map_err(Error::custom)
    }
}

impl<T: Storage> TextValue for PlatformBytes<T> {
    fn parse(text: &str, context: &Context) -> Result<Self, Error> {
        T::from_bytes(Binary::<Vec<u8>>::parse(text, context)?.0).map(Self)
    }
    fn format(&self, context: &Context) -> Result<String, Error> {
        Binary(self.0.bytes(context)?).format(context)
    }
}
text_mapping!([T: Storage] PlatformBytes<T>);

#[cfg(all(feature = "std", any(unix, windows)))]
mod platform {
    use super::*;
    use std::{ffi::OsString, path::PathBuf};

    #[cfg(unix)]
    impl Storage for OsString {
        fn bytes(&self, context: &Context) -> Result<Vec<u8>, Error> {
            use std::os::unix::ffi::OsStrExt;
            super::super::binary::output_length(self.as_bytes().len(), true, context)?;
            Ok(self.as_bytes().to_vec())
        }
        fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error> {
            use std::os::unix::ffi::OsStringExt;
            Ok(Self::from_vec(bytes))
        }
    }

    #[cfg(windows)]
    impl Storage for OsString {
        fn bytes(&self, context: &Context) -> Result<Vec<u8>, Error> {
            use std::os::windows::ffi::OsStrExt;
            let length = self.encode_wide().count().saturating_mul(2);
            super::super::binary::output_length(length, true, context)?;
            let mut bytes = Vec::with_capacity(length);
            for unit in self.encode_wide() {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            Ok(bytes)
        }
        fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error> {
            use std::os::windows::ffi::OsStringExt;
            if !bytes.len().is_multiple_of(2) {
                return Err(Error::mapping(
                    "Windows platform bytes require UTF-16 pairs",
                ));
            }
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            Ok(Self::from_wide(&units))
        }
    }

    impl Storage for PathBuf {
        fn bytes(&self, context: &Context) -> Result<Vec<u8>, Error> {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                let bytes = self.as_os_str().as_bytes();
                super::super::binary::output_length(bytes.len(), true, context)?;
                Ok(bytes.to_vec())
            }
            #[cfg(windows)]
            {
                use std::os::windows::ffi::OsStrExt;
                let length = self.as_os_str().encode_wide().count().saturating_mul(2);
                super::super::binary::output_length(length, true, context)?;
                let mut bytes = Vec::with_capacity(length);
                for unit in self.as_os_str().encode_wide() {
                    bytes.extend_from_slice(&unit.to_le_bytes());
                }
                Ok(bytes)
            }
        }
        fn from_bytes(bytes: Vec<u8>) -> Result<Self, Error> {
            <OsString as Storage>::from_bytes(bytes).map(Self::from)
        }
    }
}

macro_rules! borrowed_text {
    ($ty:ty, $convert:expr) => {
        impl super::ToXmlEvents for $ty {
            fn element_source<'a>(
                &'a self,
                name: crate::XmlName<'a>,
            ) -> impl super::EventSource + 'a {
                super::value_adapter::source_with(name, move |context| {
                    let value: &str = ($convert)(self)?;
                    let mut text = String::new();
                    context.format(&value, &mut text)?;
                    Ok(text)
                })
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl super::ToXmlElement for $ty {
            fn append_xml_element_with_context<'a>(
                &self,
                parent: &'a mut crate::dom::NodeMut<'_>,
                name: crate::XmlName<'_>,
                context: &mut Context,
            ) -> Result<crate::dom::ElementMut<'a>, Error> {
                let value: &str = ($convert)(self)?;
                value.append_xml_element_with_context(parent, name, context)
            }
            fn write_xml_element_with_context(
                &self,
                name: crate::XmlName<'_>,
                out: &mut String,
                context: &mut Context,
            ) -> Result<(), Error> {
                let value: &str = ($convert)(self)?;
                value.write_xml_element_with_context(name, out, context)
            }
        }
    };
}
fn c_text(value: &CStr) -> Result<&str, Error> {
    value.to_str().map_err(Error::custom)
}
borrowed_text!(core::ffi::CStr, c_text);

#[cfg(feature = "std")]
fn os_text(value: &OsStr) -> Result<&str, Error> {
    value
        .to_str()
        .ok_or_else(|| Error::mapping("OS string is not UTF-8; select PlatformBytes"))
}
#[cfg(feature = "std")]
fn path_text(value: &Path) -> Result<&str, Error> {
    os_text(value.as_os_str())
}
#[cfg(feature = "std")]
borrowed_text!(OsStr, os_text);
#[cfg(feature = "std")]
borrowed_text!(Path, path_text);
