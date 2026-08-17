//! Binary, hexadecimal, and binary-string adapters.
#![expect(clippy::unwrap_used, reason = "contract assertions")]
#![cfg_attr(
    feature = "readwrite-dom",
    expect(
        clippy::semicolon_outside_block,
        reason = "feature-gated assertion blocks contain statements, not returned unit values"
    )
)]

use exemel::serialization::{Binary, BinaryString, Error, Hex, Limit, Limits};
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::{FromXmlElement, ToXmlElement};

use crate::support::{all, decode, event_value, fails, output_error};
#[cfg(feature = "readwrite-dom")]
use exemel::model::XmlName;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::Context;

#[test]
fn known_fixtures_and_arrays_round_trip() {
    for (bytes, encoded) in [
        ("", ""),
        ("f", "Zg=="),
        ("fo", "Zm8="),
        ("foo", "Zm9v"),
        ("foob", "Zm9vYg=="),
        ("fooba", "Zm9vYmE="),
        ("foobar", "Zm9vYmFy"),
    ] {
        let value = Binary::new(bytes.as_bytes().to_vec());
        all(&value);
        assert_eq!(
            decode::<Binary>(&format!("<v>{encoded}</v>"), &Limits::default()).unwrap(),
            value
        );
        #[cfg(feature = "readwrite-dom")]
        assert_eq!(
            value.to_xml_element_string(XmlName::new("v")).unwrap(),
            format!("<v>{encoded}</v>")
        );
    }
    all(&Binary::new([0, 0xff, 0x80, 1]));
    assert_eq!(
        decode::<Binary>("<v>AP+AAQ==</v>", &Limits::default())
            .unwrap()
            .0,
        [0, 0xff, 0x80, 1]
    );
    all(&Binary::new([] as [u8; 0]));
    all(&Hex::new([0, 0xff, 0x80, 1]));
    all(&Hex::new(Vec::<u8>::new()));
    all(&Binary::new(vec![1u8, 2, 255].into_boxed_slice()));
    all(&Hex::new(vec![1u8, 2, 255].into_boxed_slice()));
    let bytes = vec![1u8, 2, 255];
    assert_eq!(
        event_value::<Binary>(&Binary::new(bytes.as_slice())).0,
        bytes
    );
    assert_eq!(event_value::<Hex>(&Hex::new(bytes.as_slice())).0, bytes);
    #[cfg(feature = "readwrite-dom")]
    {
        assert_eq!(
            Binary::<Vec<u8>>::from_xml(
                Binary::new(bytes.as_slice())
                    .to_xml_element_string(XmlName::new("v"))
                    .unwrap()
            )
            .unwrap()
            .0,
            bytes
        );
        let doc = Hex::new(bytes.as_slice())
            .to_xml_document(XmlName::new("v"))
            .unwrap();
        assert_eq!(
            Hex::<Vec<u8>>::from_xml_element(doc.document_element().unwrap())
                .unwrap()
                .0,
            bytes
        );
    }
    assert_eq!(
        decode::<Hex>("<v>00Ff8001</v>", &Limits::default())
            .unwrap()
            .0,
        [0, 255, 128, 1]
    );
    #[cfg(feature = "readwrite-dom")]
    assert_eq!(
        Hex::new([0, 255])
            .to_xml_element_string(XmlName::new("v"))
            .unwrap(),
        "<v>00ff</v>"
    );
    all(&BinaryString::new(String::from("\0\u{1}<&雪")));
    fails::<BinaryString>("<v>/w==</v>");
    fails::<Binary<[u8; 2]>>("<v>Zg==</v>");
    fails::<Hex<[u8; 2]>>("<v>ff</v>");
    all(&vec![0u8, 255]);
}

#[test]
fn strict_binary_lexical_forms_and_zero_depth_output() {
    let error = decode::<Binary>("<v>____</v>", &Limits::default()).unwrap_err();
    assert!(matches!(error.cause(), Error::Custom(_)));
    assert!(error.to_string().contains("Invalid"));
    #[cfg(feature = "readwrite-dom")]
    {
        let value = Binary::new([1u8]);
        let limits = Limits::default().with_depth(0);
        for error in [
            value
                .to_xml_document_with_limits(XmlName::new("v"), limits)
                .unwrap_err(),
            value
                .to_xml_element_string_with_limits(XmlName::new("v"), limits)
                .unwrap_err(),
        ] {
            assert!(matches!(
                error.cause(),
                Error::LimitExceeded {
                    limit: Limit::Depth,
                    maximum: 0
                }
            ));
        }
    }
    for text in [
        "Zg", "Zg=", "Zg===", " Zg==", "Zg==\n", "Z g=", "Zh==", "Zm9=", "____", "=g==", "====",
        "AA=A",
    ] {
        fails::<Binary>(&format!("<v>{text}</v>"));
        #[cfg(feature = "readwrite-dom")]
        let _error = Binary::<Vec<u8>>::from_xml(format!("<v>{text}</v>")).unwrap_err();
    }
    for text in ["f", "fg", "0x12", "ff ", " ff", "ff\n", "é"] {
        fails::<Hex>(&format!("<v>{text}</v>"));
    }
}

#[test]
fn binary_budgets_apply_to_decoded_and_encoded_values() {
    for maximum in [0, 1, 2, 3] {
        let limits = Limits::default().with_binary_bytes(maximum);
        assert_eq!(limits.binary_bytes(), maximum);
        let result = decode::<Binary>("<v>Zm8=</v>", &limits);
        assert_eq!(result.is_ok(), maximum >= 2);
        let hex = decode::<Hex>("<v>666f</v>", &limits);
        assert_eq!(hex.is_ok(), maximum >= 2);
        #[cfg(feature = "readwrite-dom")]
        {
            assert_eq!(
                Binary::<Vec<u8>>::from_xml_with_limits("<v>Zm8=</v>", limits).is_ok(),
                maximum >= 2
            );
            assert_eq!(
                Hex::<Vec<u8>>::from_xml_with_limits("<v>666f</v>", limits).is_ok(),
                maximum >= 2
            );
            assert_eq!(
                Binary::new([1u8, 2])
                    .to_xml_document_with_limits(XmlName::new("v"), limits)
                    .is_ok(),
                maximum >= 2
            );
            assert_eq!(
                Hex::new([1u8, 2])
                    .to_xml_element_string_with_limits(XmlName::new("v"), limits)
                    .is_ok(),
                maximum >= 2
            );
        }
        if maximum < 2 {
            assert!(matches!(
                result.unwrap_err().cause(),
                Error::LimitExceeded {
                    limit: Limit::BinaryBytes,
                    ..
                }
            ));
            assert!(matches!(
                output_error(&Binary::new([1u8, 2]), &limits).cause(),
                Error::LimitExceeded {
                    limit: Limit::BinaryBytes,
                    ..
                }
            ));
            #[cfg(feature = "readwrite-dom")]
            {
                let mut out = String::new();
                let mut context = Context::new(limits);
                assert!(
                    Binary::new([1u8, 2])
                        .write_xml_element_with_context(XmlName::new("v"), &mut out, &mut context)
                        .is_err()
                );
            }
        }
    }
    let limits = Limits::default().with_binary_bytes(0);
    decode::<Binary>("<v/>", &limits).unwrap();
    let limits = Limits::default().with_scalar_bytes(3);
    assert!(matches!(
        output_error(&Binary::new([1u8]), &limits).cause(),
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            ..
        }
    ));
}
