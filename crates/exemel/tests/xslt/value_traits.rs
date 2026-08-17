//! Tests for the standard trait implementations of public XSLT value types.

use crate::support::compile;
use crate::xslt_collected::memory;
use core::fmt;
use core::hash::{Hash, Hasher};
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::Arity;
use exemel::xslt::{
    ExtensionFunction, OutputFormat, StylesheetOptions, TransformationItem, TransformationOptions,
};

#[test]
fn transform_options_new_default_and_debug() {
    let opts = TransformationOptions::new();
    let dbg = format!("{opts:?}");
    assert_eq!(
        dbg,
        "TransformationOptions { params: 0, functions: false, work_meter: false }"
    );
    let def = TransformationOptions::default();
    assert_eq!(format!("{def:?}"), dbg);
}

#[test]
fn equal_values_hash_equally() {
    #[derive(Default)]
    struct CheckHasher(u64);
    impl Hasher for CheckHasher {
        fn finish(&self) -> u64 {
            self.0
        }
        fn write(&mut self, bytes: &[u8]) {
            for &byte in bytes {
                self.0 = self.0.wrapping_mul(31).wrapping_add(u64::from(byte));
            }
        }
    }
    fn check<T: Eq + Hash + Clone + fmt::Debug>(value: &T) {
        let copy = (*value).clone();
        assert_eq!(value, &copy);
        let mut left = CheckHasher::default();
        let mut right = CheckHasher::default();
        value.hash(&mut left);
        copy.hash(&mut right);
        assert_eq!(left.finish(), right.finish());
    }
    check(&OutputFormat::Xml);
    check(&OutputFormat::Html);
    check(&OutputFormat::Text);
    check(&StylesheetOptions::new().with_max_stylesheet_requests(7));
    check(&ExtensionFunction {
        namespace: "urn:f",
        local: "f",
        arity: Arity::Exactly(1),
        id: 3,
    });
}

#[test]
fn transformation_item_variants_hash_consistently() {
    #[derive(Default)]
    struct CheckHasher(u64);
    impl Hasher for CheckHasher {
        fn finish(&self) -> u64 {
            self.0
        }
        fn write(&mut self, bytes: &[u8]) {
            for &byte in bytes {
                self.0 = self.0.wrapping_mul(31).wrapping_add(u64::from(byte));
            }
        }
    }
    let hash_item = |item: &TransformationItem| {
        let mut h = CheckHasher::default();
        item.hash(&mut h);
        h.finish()
    };

    let sheet = compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
             <xsl:output method="xml" omit-xml-declaration="yes"/>
             <xsl:template match="/">
               <xsl:message>note</xsl:message>
               <out><xsl:value-of select="document('extra.xml')/e"/></out>
             </xsl:template>
           </xsl:stylesheet>"#,
    )
    .expect("stylesheet compiles");
    let source = Document::parse(StringEventReader::from_str("<r/>")).expect("source parses");
    let mut driver = sheet.transform(&source, memory());

    let mut hashes = [None, None, None];
    while let Some(item) = driver.next().transpose().expect("transform step succeeds") {
        let digest = hash_item(&item);
        assert_eq!(digest, hash_item(&item));
        match item {
            TransformationItem::Message(msg) => {
                assert_eq!(msg, "note");
                hashes[0] = Some(digest);
            }
            TransformationItem::Document(request) => {
                assert_eq!(request.location(), "extra.xml");
                hashes[1] = Some(digest);
                let extra = Document::parse(StringEventReader::from_str("<e>ok</e>"))
                    .expect("extra parses");
                request.provide(extra).expect("provided");
            }
            TransformationItem::Output(bytes) => {
                assert!(!bytes.is_empty());
                hashes[2] = Some(digest);
            }
        }
    }
    let msg_h = hashes[0].expect("Message item");
    let doc_h = hashes[1].expect("Document item");
    let out_h = hashes[2].expect("Output item");
    assert_ne!(msg_h, doc_h);
    assert_ne!(msg_h, out_h);
    assert_ne!(doc_h, out_h);
}
