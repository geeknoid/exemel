//! Generated scalar collections with an independent wire-format oracle.
#![expect(clippy::unwrap_used, reason = "property-test assertions")]

use bolero::check;
use exemel::model::XmlName;
use exemel::serialization::{FromXmlEvents, ToXmlEvents, WriteOptions};
use exemel::stream::WriterOptions;

fn assert_values(values: &[String]) {
    let mut expected = String::from("<values>");
    for value in values {
        expected.push_str("<item>");
        for character in value.chars() {
            match character {
                '&' => expected.push_str("&amp;"),
                '<' => expected.push_str("&lt;"),
                '>' => expected.push_str("&gt;"),
                character => expected.push(character),
            }
        }
        expected.push_str("</item>");
    }
    expected.push_str("</values>");
    let options = WriteOptions::new().with_writer_options(
        WriterOptions::new()
            .with_write_declaration(false)
            .with_self_closing_empty_elements(false),
    );
    let actual = values
        .to_xml_string_with_options(XmlName::new("values"), &options)
        .unwrap();
    assert_eq!(actual, expected);
    assert_eq!(
        Vec::<String>::from_xml_str(&actual).unwrap().as_slice(),
        values,
    );
    #[cfg(feature = "readwrite-dom")]
    {
        use exemel::serialization::{FromXmlElement as _, ToXmlElement as _};

        assert_eq!(
            Vec::<String>::from_xml(&expected).unwrap().as_slice(),
            values,
        );
        let document = values.to_xml_document(XmlName::new("values")).unwrap();
        assert_eq!(
            document
                .to_bytes_with_options(options.writer_options())
                .unwrap(),
            actual.as_bytes(),
        );
    }
}

#[test]
fn generated_scalar_collections_match_golden_xml_in_each_mode() {
    for seed in [
        include_str!("data/corpus/escaped-values.xml"),
        include_str!("data/corpus/empty-values.xml"),
    ] {
        assert_values(&Vec::<String>::from_xml_str(seed).unwrap());
    }
    check!()
        .with_type::<Vec<Vec<u8>>>()
        .for_each(|seeds: &Vec<Vec<u8>>| {
            const TEXT: [char; 10] = ['x', '&', '<', '>', '"', '\'', '\u{e9}', ' ', '\t', '\n'];
            let values: Vec<String> = seeds
                .iter()
                .take(16)
                .map(|seed| {
                    seed.iter()
                        .take(32)
                        .map(|byte| TEXT[usize::from(*byte) % TEXT.len()])
                        .collect()
                })
                .collect();
            assert_values(&values);
        });
}
