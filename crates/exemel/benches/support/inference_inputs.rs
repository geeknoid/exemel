use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd;
use exemel::xsd::Schema;
use std::fmt::Write as _;

pub(crate) struct InferenceInputs {
    pub(crate) document: Document,
    expected: String,
}

impl InferenceInputs {
    pub(crate) fn new(records: usize) -> Self {
        assert!(records > 0);
        let mut xml = String::from("<rows>");
        for record in 0..records {
            write!(xml, "<row id='{record}'><value>{record}</value></row>").unwrap();
        }
        xml.push_str("</rows>");
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let expected = xsd::infer(&document).unwrap();
        let schema =
            Schema::compile(Document::parse(StringEventReader::from_str(&expected)).unwrap())
                .unwrap()
                .into_result()
                .expect("inference produces a standalone schema");
        schema.validate(&document).unwrap().into_result().unwrap();
        let input = Self { document, expected };
        input.verify(&xsd::infer(&input.document).unwrap());
        input
    }

    pub(crate) fn verify(&self, actual: &str) {
        assert_eq!(actual, self.expected);
    }
}
