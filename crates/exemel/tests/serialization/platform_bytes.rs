//! Lossless C strings, OS strings, paths, and platform times.
#![expect(clippy::unwrap_used, reason = "contract assertions")]
#![cfg_attr(
    all(feature = "readwrite-dom", feature = "std"),
    expect(
        clippy::semicolon_outside_block,
        reason = "feature-gated assertion blocks contain statements, not returned unit values"
    )
)]

use std::ffi::CString;
#[cfg(feature = "std")]
use std::time::Duration;

#[cfg(all(feature = "readwrite-dom", feature = "std"))]
use exemel::serialization::FromXmlElement;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::ToXmlElement;
use exemel::serialization::{Error, Hex, Limits, PlatformBytes};

#[cfg(feature = "std")]
use crate::support::event_copy;
use crate::support::{all, event_value, fails, output_error};
#[cfg(feature = "readwrite-dom")]
use exemel::model::XmlName;
#[cfg(feature = "std")]
use exemel::serialization::InstantOffset;
#[cfg(feature = "std")]
#[cfg(unix)]
use std::path::Path;
#[cfg(feature = "std")]
use std::time::SystemTime;

#[test]
fn c_strings_are_never_lossy() {
    all(&CString::new("a<&雪").unwrap());
    let bytes = CString::new(vec![255u8, 1]).unwrap();
    assert!(matches!(
        output_error(&bytes, &Limits::default()).cause(),
        Error::Custom(_)
    ));
    all(&PlatformBytes::new(bytes));
    fails::<PlatformBytes<CString>>("<v>AA==</v>");
    #[cfg(feature = "readwrite-dom")]
    assert_eq!(
        c"plain".to_xml_element_string(XmlName::new("v")).unwrap(),
        "<v>plain</v>"
    );
    assert_eq!(event_value::<CString>(c"plain"), c"plain");
    all(&Hex::new(String::from("\0雪")));
}

#[test]
#[cfg(feature = "std")]
fn paths_os_strings_and_times_round_trip_losslessly() {
    use exemel::serialization::{FromXmlEvents as _, ToXmlEvents as _};
    use std::{
        ffi::OsString,
        path::PathBuf,
        time::{Instant, UNIX_EPOCH},
    };
    all(&OsString::from("a<&雪"));
    all(&PathBuf::from("a/b<&雪"));
    let path = PathBuf::from("a/b<&雪");
    assert_eq!(event_value::<PathBuf>(path.as_path()), path);
    assert_eq!(event_value::<OsString>(path.as_os_str()), path.as_os_str());
    #[cfg(feature = "readwrite-dom")]
    {
        assert_eq!(
            PathBuf::from_xml(
                path.as_path()
                    .to_xml_element_string(XmlName::new("v"))
                    .unwrap()
            )
            .unwrap(),
            path
        );
        let doc = path.as_os_str().to_xml_document(XmlName::new("v")).unwrap();
        assert_eq!(
            OsString::from_xml_element(doc.document_element().unwrap()).unwrap(),
            path.as_os_str()
        );
    }
    all(&(UNIX_EPOCH + Duration::new(12, 34)));
    all(&(UNIX_EPOCH - Duration::new(12, 34)));
    let origin = Instant::now();
    for value in [
        origin,
        origin + Duration::from_secs(3),
        origin.checked_sub(Duration::from_secs(3)).unwrap(),
    ] {
        let offset = InstantOffset::new(value, origin);
        all(&offset);
        assert_eq!(event_copy(&offset).resolve(origin).unwrap(), value);
    }
    let far = (false, Duration::MAX);
    assert_eq!(
        event_value::<InstantOffset>(&far)
            .resolve(origin)
            .unwrap_err()
            .to_string(),
        "instant offset exceeds platform range"
    );
    let mut encoder = far.encoder(XmlName::new("v"));
    let mut decoder = SystemTime::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        if decoder.push(&frame).is_err() {
            break;
        }
    }
    assert_eq!(
        decoder.finish().unwrap_err().to_string(),
        "system time is outside the platform range"
    );
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let value = OsString::from_vec(vec![255, 0, 1, b'a']);
        for error in [
            output_error(&value, &Limits::default()),
            output_error(&PathBuf::from(value.clone()), &Limits::default()),
            output_error(&value.as_os_str(), &Limits::default()),
            output_error(&Path::new(&value), &Limits::default()),
        ] {
            assert!(error.to_string().contains("not UTF-8"), "{error}");
        }
        all(&PlatformBytes::new(value.clone()));
        all(&PlatformBytes::new(PathBuf::from(value)));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let value = OsString::from_wide(&[0xd800, 0, 65]);
        assert!(
            output_error(&value, &Limits::default())
                .to_string()
                .contains("not UTF-8")
        );
        all(&PlatformBytes::new(value.clone()));
        all(&PlatformBytes::new(PathBuf::from(value)));
        fails::<PlatformBytes<OsString>>("<v>AQ==</v>");
    }
}
