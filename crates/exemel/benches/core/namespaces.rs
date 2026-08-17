use super::{diagnostic_oracle, populations, record};
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use std::fmt::Write as _;
use std::hint::black_box;

pub(super) fn run() {
    for bindings in populations("EXEMEL_NAMESPACE_BINDINGS", &[1, 16, 64]) {
        assert!(bindings > 0);
        let mut declarations = String::new();
        for i in 0..bindings {
            write!(declarations, " xmlns:p{i}='urn:ns{i}'").unwrap();
        }
        for records in populations("EXEMEL_NAMESPACE_RECORDS", &[1, 32]) {
            let input = format!(
                "<r xmlns:q='urn:ns0'>{}</r>",
                "<row id='1'><q:child/></row>".repeat(records)
            );
            let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
            #[cfg(feature = "xslt")]
            xslt(&declarations, bindings, records, &doc);
            #[cfg(feature = "schematron")]
            schematron(bindings, records, &doc);
            for shape in ["assertion", "alternative", "identity", "simple-assertion"] {
                xsd(shape, &declarations, bindings, records, &doc);
            }
        }
    }
}

fn calls() -> usize {
    populations("EXEMEL_NAMESPACE_CALLS", &[16])[0]
}

#[cfg(feature = "xslt")]
fn xslt(declarations: &str, bindings: usize, records: usize, doc: &Document) {
    use super::collected::CollectTransform as _;
    use exemel::xslt::Stylesheet;
    let calls = calls();
    for owners in populations("EXEMEL_NAMESPACE_OWNERS", &[1, 32]) {
        let source = format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'{declarations}>\
             <xsl:output method='text'/><xsl:template match='/'>\
             <xsl:for-each select='r/row'>{}</xsl:for-each></xsl:template></xsl:stylesheet>",
            "<xsl:value-of select='count(p0:child)'/>".repeat(owners),
        );
        let case = format!("namespaces_xslt_bindings{bindings}_owners{owners}_records{records}");
        let source = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let sheet = record(&case, "compile", 0, 1, || {
            Stylesheet::compile(source).unwrap().into_result().unwrap()
        });
        let expected = "1".repeat(records * owners);
        record(&case, "first", 0, 1, || {
            assert_eq!(sheet.collect_transform(doc).unwrap().output(), expected);
        });
        record(&case, "evaluate", 0, calls, || {
            for _ in 0..calls {
                assert_eq!(
                    black_box(sheet.collect_transform(doc)).unwrap().output(),
                    expected
                );
            }
        });
    }
}

#[cfg(feature = "schematron")]
fn schematron(bindings: usize, records: usize, doc: &Document) {
    use exemel::schematron::{Schematron, ValidationItem};
    let calls = calls();
    let mut source = String::from("<schema>");
    for i in 0..bindings {
        write!(source, "<ns prefix='p{i}' uri='urn:ns{i}'/>").unwrap();
    }
    source.push_str(
        "<pattern><rule context='row'><report id='hit' test='p0:child'>hit</report></rule></pattern></schema>",
    );
    let case = format!("namespaces_schematron_bindings{bindings}_records{records}");
    let source = Document::parse(StringEventReader::from_str(&source)).unwrap();
    let schema = record(&case, "compile", 0, 1, || {
        Schematron::compile(source).unwrap().into_result().unwrap()
    });
    let evaluate = || {
        let mut count = 0;
        for item in schema.validate(black_box(doc)) {
            let ValidationItem::Message(message) = item.unwrap() else {
                panic!("unexpected document request")
            };
            assert_eq!(message.id(), Some("hit"));
            assert_eq!(message.text(), "hit");
            assert_eq!(message.test(), "p0:child");
            count += 1;
        }
        assert_eq!(count, records);
    };
    record(&case, "first", 0, 1, evaluate);
    record(&case, "evaluate", 0, calls, || {
        for _ in 0..calls {
            evaluate();
        }
    });
}

fn xsd(shape: &str, declarations: &str, bindings: usize, records: usize, doc: &Document) {
    use exemel::xsd::Schema;
    let calls = calls();
    let content = "<xs:sequence><xs:any processContents='skip' minOccurs='0' maxOccurs='unbounded'/></xs:sequence>";
    let mut source =
        format!("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'{declarations}>");
    if shape == "alternative" {
        write!(source, "<xs:complexType name='rowType'>{content}<xs:attribute name='id' type='xs:string'/></xs:complexType>").unwrap();
    }
    source.push_str("<xs:element name='r'><xs:complexType><xs:sequence><xs:element name='row' maxOccurs='unbounded'>");
    if shape == "alternative" {
        source.push_str(
            "<xs:alternative test=\"@id = '1'\" type='rowType'/><xs:alternative type='xs:string'/>",
        );
    } else {
        write!(source, "<xs:complexType>{content}<xs:attribute name='id'").unwrap();
        if shape == "simple-assertion" {
            source.push_str("><xs:simpleType><xs:restriction base='xs:string'><xs:assertion test=\"$value = '1'\"/></xs:restriction></xs:simpleType></xs:attribute>");
        } else {
            source.push_str(" type='xs:string'/>");
        }
        if shape == "assertion" {
            source.push_str("<xs:assert test='p0:child'/>");
        }
        source.push_str("</xs:complexType>");
        if shape == "identity" {
            source.push_str(
                "<xs:key name='k'><xs:selector xpath='.'/><xs:field xpath='@id'/></xs:key>",
            );
        }
    }
    source.push_str("</xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>");
    let case = format!("namespaces_xsd-{shape}_bindings{bindings}_records{records}");
    let source = Document::parse(StringEventReader::from_str(&source)).unwrap();
    let schema = record(&case, "compile", 0, 1, || {
        Schema::compile(source).unwrap().into_result().unwrap()
    });
    let first = record(&case, "first", 0, 1, || {
        schema.validate(doc).unwrap().into_result()
    });
    diagnostic_oracle(&case, "first", &first, true);
    record(&case, "evaluate", 0, calls, || {
        for _ in 0..calls {
            assert!(
                black_box(schema.validate(doc))
                    .unwrap()
                    .into_result()
                    .is_ok(),
                "{case}"
            );
        }
    });
}
