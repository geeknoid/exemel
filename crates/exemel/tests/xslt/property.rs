//! Property tests: semantic identity transforms of generated documents, and arbitrary
//! untrusted stylesheets and source documents.
#![expect(clippy::unwrap_used, reason = "test code")]

use super::support::transform_str;
use crate::xml_infoset::infoset as document_skeleton;
use bolero::check;
use core::fmt::Write as _;
#[cfg(feature = "std")]
use core::iter;
#[cfg(feature = "std")]
use exemel::stream::adapters::StringEventReader;
use exemel_test_corpus::generate;

#[cfg(feature = "std")]
#[test]
fn generated_record_transforms_match_golden_output_in_each_mode() {
    use super::support::streaming::{
        SHEET, collect_views, drive_in_chunks, memory, push_events_into,
    };

    check!()
        .with_type::<Vec<Vec<u8>>>()
        .for_each(|rows: &Vec<Vec<u8>>| {
            const TEXT: [char; 8] = ['a', '&', '<', '>', '\u{e9}', ' ', '\t', '\n'];
            let plan = super::support::compile_streaming(SHEET).unwrap();
            let mut input = String::from("<items>");
            let mut expected = String::from("<results>");
            for (index, row) in rows.iter().take(8).enumerate() {
                let text: String = iter::once('A')
                    .chain(
                        row.iter()
                            .take(16)
                            .map(|byte| TEXT[usize::from(*byte) % TEXT.len()]),
                    )
                    .collect();
                let escaped = text
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                write!(input, "<item id='{index}'><name>{escaped}</name></item>").unwrap();
                write!(
                    expected,
                    "<entry fixed=\"yes\"><id>{index}</id><label>{escaped}</label></entry>"
                )
                .unwrap();
            }
            input.push_str("</items>");
            expected.push_str("</results>");
            assert_eq!(transform_str(SHEET, &input).unwrap(), expected);
            let mut reader = StringEventReader::from_str(&input);
            let mut session = plan.transform_events(memory()).unwrap();
            let mut views = Vec::new();
            push_events_into(&mut session, &mut reader, &mut views).unwrap();
            session.finish().unwrap();
            assert_eq!(collect_views(views), expected.as_bytes());
            for size in [1, 7, 4096] {
                assert_eq!(
                    drive_in_chunks(&plan, input.as_bytes().chunks(size)),
                    expected.as_bytes(),
                    "chunk size {size}"
                );
            }
        });
}

const IDENTITY: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output omit-xml-declaration="yes"/>
  <xsl:template match="@*|node()">
    <xsl:copy>
      <xsl:apply-templates select="@*|node()"/>
    </xsl:copy>
  </xsl:template>
</xsl:stylesheet>"#;

#[test]
fn identity_transform_preserves_generated_document_structure() {
    let input = include_str!("data/corpus/identity-empty-namespace.xml");
    let output = transform_str(IDENTITY, input).unwrap();
    assert_eq!(document_skeleton(input), document_skeleton(&output));
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let input = generate::xml_document(seed);
        let output = transform_str(IDENTITY, &input).unwrap();
        assert_eq!(
            document_skeleton(&input),
            document_skeleton(&output),
            "identity transform changed structure\ninput: {input}\noutput: {output}"
        );
    });
}

#[test]
fn identity_transform_is_deterministic_for_generated_documents() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let input = generate::xml_document(seed);
        let first = transform_str(IDENTITY, &input).unwrap();
        let second = transform_str(IDENTITY, &input).unwrap();
        assert_eq!(
            first, second,
            "identity transform should be byte-deterministic for input {input}"
        );
    });
}

#[test]
fn generated_filters_and_numeric_sorts_have_an_independent_result() {
    check!().with_type::<(Vec<i16>, i16, bool)>().for_each(|(values, minimum, sort): &(Vec<i16>, i16, bool)| {
        let values = &values[..values.len().min(32)];
        let sorting = if *sort { r#"<xsl:sort select="@v" data-type="number"/>"# } else { "" };
        let stylesheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/><xsl:template match="/"><xsl:for-each select="/r/i">{sorting}<xsl:if test="@v &gt;= {minimum}"><xsl:value-of select="@v"/><xsl:text>;</xsl:text></xsl:if></xsl:for-each></xsl:template></xsl:stylesheet>"#
        );
        let mut input = String::from("<r>");
        for value in values {
            write!(input, "<i v='{value}'/>").unwrap();
        }
        input.push_str("</r>");
        let mut expected_values: Vec<_> = values.iter().copied().filter(|value| value >= minimum).collect();
        if *sort {
            expected_values.sort_unstable();
        }
        let mut expected = String::new();
        for value in expected_values {
            write!(expected, "{value};").unwrap();
        }
        assert_eq!(transform_str(&stylesheet, &input).unwrap(), expected);
    });
}

#[test]
fn arbitrary_stylesheets_and_documents_do_not_panic() {
    let stylesheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#;
    super::support::transform_str(stylesheet, "<r/>").expect("valid stylesheet must transform");
    check!()
        .with_type::<(String, String)>()
        .for_each(|(stylesheet, source): &(String, String)| {
            let _ = super::support::transform_str(stylesheet, source);
        });
}
