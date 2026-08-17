use std::borrow::Cow;

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE};
use exemel::model::EventKind;
use exemel::stream::adapters::StringEventReader;

use crate::scratch_dir;
use encoding_rs::mem;
use std::fs;
use std::str;

pub(super) fn decode_reference(bytes: &[u8], fallback: Option<&str>) -> Result<String, String> {
    // Some corpus references are stored as UTF-8 despite a stylesheet requesting
    // UTF-16 output. Their serialization declarations are comparison data.
    if !bytes.starts_with(b"\xff\xfe")
        && !bytes.starts_with(b"\xfe\xff")
        && !bytes.starts_with(b"<\0")
        && !bytes.starts_with(b"\0<")
        && let Ok(text) = str::from_utf8(bytes)
    {
        return Ok(text.strip_prefix('\u{feff}').unwrap_or(text).to_owned());
    }
    decode(bytes, fallback)
}

pub(super) fn decode(bytes: &[u8], fallback: Option<&str>) -> Result<String, String> {
    let fixed = Encoding::for_bom(bytes).or_else(|| {
        if bytes.starts_with(b"<\0") {
            Some((UTF_16LE, 0))
        } else if bytes.starts_with(b"\0<") {
            Some((UTF_16BE, 0))
        } else {
            None
        }
    });
    if let Some((encoding, skip)) = fixed {
        let text = decode_encoding(&bytes[skip..], encoding.name())?;
        if let Some(label) = declaration_encoding(text.as_bytes())? {
            let compatible = if label.eq_ignore_ascii_case("utf-16") {
                encoding == UTF_16LE || encoding == UTF_16BE
            } else {
                Encoding::for_label(label.as_bytes()) == Some(encoding)
            };
            if !compatible {
                return Err(format!(
                    "{} byte signature conflicts with {label}",
                    encoding.name()
                ));
            }
        }
        return Ok(text);
    }
    let declared = declaration_encoding(bytes)?;
    decode_encoding(bytes, declared.as_deref().or(fallback).unwrap_or("UTF-8"))
}

fn declaration_encoding(bytes: &[u8]) -> Result<Option<String>, String> {
    if !bytes.starts_with(b"<?xml") || !bytes.get(5).is_some_and(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let end = bytes
        .windows(2)
        .position(|pair| pair == b"?>")
        .ok_or("unterminated XML declaration")?;
    let declaration = str::from_utf8(&bytes[..end + 2])
        .map_err(|error| format!("invalid XML declaration bytes: {error}"))?;
    let mut reader = StringEventReader::from_str(declaration);
    match reader.next_event() {
        Some(Ok(event)) => match event.kind() {
            EventKind::StartDocument { declaration } => {
                Ok(declaration.and_then(|declaration| declaration.encoding.clone()))
            }
            other => Err(format!("expected an XML declaration, got {other:?}")),
        },
        Some(Err(error)) => Err(format!("invalid XML declaration: {error}")),
        None => Err(String::from("missing XML declaration event")),
    }
}

fn decode_encoding(bytes: &[u8], label: &str) -> Result<String, String> {
    if matches!(
        label.to_ascii_lowercase().as_str(),
        "iso-8859-1" | "latin1" | "latin-1"
    ) {
        return Ok(mem::decode_latin1(bytes).into_owned());
    }
    if matches!(label.to_ascii_lowercase().as_str(), "us-ascii" | "ascii") && !bytes.is_ascii() {
        return Err(String::from("non-ASCII bytes in an ASCII fixture"));
    }
    let encoding = Encoding::for_label(label.as_bytes())
        .ok_or_else(|| format!("unsupported fixture encoding {label}"))?;
    encoding
        .decode_without_bom_handling_and_without_replacement(bytes)
        .map(Cow::into_owned)
        .ok_or_else(|| format!("invalid {label} fixture bytes"))
}

#[test]
fn decodes_utf16_in_both_byte_orders_with_and_without_boms() {
    let text = "<?xml version='1.0' encoding='UTF-16'?><r>\u{e9}</r>";
    for little_endian in [false, true] {
        let body: Vec<_> = text
            .encode_utf16()
            .flat_map(|unit| {
                if little_endian {
                    unit.to_le_bytes()
                } else {
                    unit.to_be_bytes()
                }
            })
            .collect();
        assert_eq!(decode(&body, None).unwrap(), text);
        let mut bytes = if little_endian {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        bytes.extend_from_slice(&body);
        assert_eq!(decode(&bytes, Some("UTF-8")).unwrap(), text);
    }
}

#[test]
fn declarations_and_output_hints_preserve_legacy_characters() {
    assert_eq!(
        decode(
            b"<?xml version='1.0' encoding='ISO-8859-1'?><r>\x80\xe9</r>",
            Some("UTF-8")
        )
        .unwrap(),
        "<?xml version='1.0' encoding='ISO-8859-1'?><r>\u{80}\u{e9}</r>"
    );
    assert_eq!(
        decode(b"\x80\xe9", Some("windows-1252")).unwrap(),
        "\u{20ac}\u{e9}"
    );
    assert_eq!(decode(b"\xa9", Some("ISO-8859-1")).unwrap(), "\u{a9}");
    assert_eq!(decode(b"\xef\xbb\xbf<r/>", None).unwrap(), "<r/>");
    assert_eq!(decode(b"<r/>", None).unwrap(), "<r/>");
}

#[test]
fn malformed_and_unsupported_encodings_are_not_repaired() {
    for bytes in [
        b"\xff".as_slice(),
        b"\xff\xfe\x00",
        b"\xff\xfe\x00\xd8",
        b"\xef\xbb\xbf<?xml version='1.0' encoding='ISO-8859-1'?><r/>",
    ] {
        assert!(decode(bytes, None).is_err(), "{bytes:?}");
    }

    decode(b"\x80", Some("ASCII")).unwrap_err();
    decode(b"text", Some("not-an-encoding")).unwrap_err();
    decode(b"<?xml version='1.0' encoding='UTF-8'", None).unwrap_err();
}

#[test]
fn utf8_reference_snapshots_are_not_redecoded_using_output_settings() {
    for text in [
        "<out>abc</out>",
        "<?xml version='1.0' encoding='UTF-16'?><out/>",
    ] {
        assert_eq!(
            decode_reference(text.as_bytes(), Some("UTF-16")).unwrap(),
            text
        );
    }
    assert_eq!(
        decode_reference(b"\xa9", Some("ISO-8859-1")).unwrap(),
        "\u{a9}"
    );
    decode_reference(b"\xff", Some("UTF-8")).unwrap_err();
}

#[test]
fn encoded_principal_files_and_references_reach_the_result_comparison() {
    use super::{Case, Verdict, run_case};

    let utf16 = |text: &str, little_endian: bool| {
        let mut bytes = if little_endian {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        bytes.extend(text.encode_utf16().flat_map(|unit| {
            if little_endian {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            }
        }));
        bytes
    };
    let latin1 = |text: &str| {
        text.chars()
            .map(|ch| u8::try_from(ch).expect("Latin-1 fixture character"))
            .collect::<Vec<_>>()
    };
    let stylesheet = |encoding| {
        format!(
            "<?xml version='1.0' encoding='{encoding}'?>\
             <xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
             <xsl:output encoding='{encoding}' omit-xml-declaration='yes'/>\
             <xsl:template match='/'>\
             <out marker='\u{e9}'><xsl:value-of select='/root'/></out>\
             </xsl:template></xsl:stylesheet>"
        )
    };
    let expected = "<out marker='\u{e9}'>caf\u{e9}</out>";
    let directory = scratch_dir::ScratchDir::new();
    let case = Case {
        id: String::from("authored-encoded-fixture"),
        dir: directory.path().to_owned(),
        ref_dir: directory.path().to_owned(),
        operation: String::from("standard"),
        stylesheet: Some(String::from("stylesheet.xsl")),
        data: Some(String::from("source.xml")),
        output: Some(String::from("reference.xml")),
        compare: String::from("XML"),
    };
    for (sheet, source, reference) in [
        (
            utf16(&stylesheet("UTF-16"), true),
            latin1("<?xml version='1.0' encoding='ISO-8859-1'?><root>caf\u{e9}</root>"),
            utf16(expected, false),
        ),
        (
            latin1(&stylesheet("ISO-8859-1")),
            utf16("<root>caf\u{e9}</root>", false),
            latin1(expected),
        ),
    ] {
        fs::write(directory.path().join("stylesheet.xsl"), sheet).unwrap();
        fs::write(directory.path().join("source.xml"), source).unwrap();
        fs::write(directory.path().join("reference.xml"), reference).unwrap();
        assert!(matches!(run_case(&case), Verdict::Pass));
        fs::write(
            directory.path().join("reference.xml"),
            utf16("<wrong/>", true),
        )
        .unwrap();
        assert!(matches!(run_case(&case), Verdict::Fail));
    }
}
