use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::Schema;
use std::hint::black_box;

pub(crate) struct PreparedFeature {
    schema: Schema,
    document: Document,
    records: usize,
}

impl PreparedFeature {
    pub(crate) fn new(inputs: (String, String), records: usize, record_name: Option<&str>) -> Self {
        let schema =
            Schema::compile(Document::parse(StringEventReader::from_str(&inputs.0)).unwrap())
                .unwrap()
                .into_result()
                .unwrap();
        let document = Document::parse(StringEventReader::from_str(&inputs.1)).unwrap();
        let root = document
            .resolve(document.document_element_handle().unwrap())
            .unwrap()
            .as_element()
            .unwrap();
        let actual = record_name.map_or_else(
            || root.as_node().child_elements().count(),
            |local| {
                root.as_node()
                    .descendants()
                    .filter(|node| {
                        node.as_element()
                            .is_some_and(|element| element.local_name() == local)
                    })
                    .count()
            },
        );
        assert_eq!(actual, records);
        let invalid = Document::parse(StringEventReader::from_str("<__unexpected/>")).unwrap();
        assert!(!schema.validate(&invalid).unwrap().is_valid());
        let fixture = Self {
            schema,
            document,
            records,
        };
        assert!(fixture.run());
        fixture
    }

    pub(crate) fn run(&self) -> bool {
        black_box(&self.schema)
            .validate(black_box(&self.document))
            .expect("assessment completed")
            .is_valid()
    }

    pub(crate) fn records(&self) -> usize {
        self.records
    }
}
