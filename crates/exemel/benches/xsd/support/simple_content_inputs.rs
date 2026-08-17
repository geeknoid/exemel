use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::Schema;

pub(crate) struct SimpleContentInputs {
    schema: Schema,
    input: Document,
}

impl SimpleContentInputs {
    pub(crate) fn new(records: usize, detail: &str) -> Self {
        let (constraint, layout) = detail.split_once('-').unwrap();
        assert!(["plain", "fixed", "assertions"].contains(&constraint));
        assert!(["contiguous", "fragmented"].contains(&layout));
        let assertion = if constraint == "assertions" {
            "<xs:assert test='$value eq 12.30'/>"
        } else {
            ""
        };
        let fixed = if constraint == "fixed" {
            "fixed='12.30'"
        } else {
            ""
        };
        let source = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
             <xs:complexType name='Amount'><xs:simpleContent><xs:extension base='xs:decimal'>\
             <xs:attribute name='currency' type='xs:string' use='required'/>{assertion}\
             </xs:extension></xs:simpleContent></xs:complexType>\
             <xs:element name='r'><xs:complexType><xs:sequence>\
             <xs:element name='amount' type='Amount' {fixed} maxOccurs='unbounded'/>\
             </xs:sequence></xs:complexType></xs:element></xs:schema>"
        );
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        let schema = Schema::compile(parse(&source))
            .unwrap()
            .into_result()
            .unwrap();
        let value = if layout == "fragmented" {
            "12<!--part-->.<![CDATA[30]]>"
        } else {
            "12.30"
        };
        let record = format!("<amount currency='USD'>{value}</amount>");
        let input = parse(&format!("<r>{}</r>", record.repeat(records)));
        let bad_value = if constraint == "plain" {
            "not-a-decimal"
        } else {
            "12.31"
        };
        let invalid = parse(&format!(
            "<r><amount currency='USD'>{bad_value}</amount></r>"
        ));
        assert!(!schema.validate(&invalid).unwrap().is_valid());
        Self { schema, input }
    }

    pub(crate) fn run(&self) {
        let report = self.schema.validate(&self.input).unwrap();
        assert!(report.is_valid(), "{report:?}");
        assert_eq!(report.findings().len(), 0);
    }
}
