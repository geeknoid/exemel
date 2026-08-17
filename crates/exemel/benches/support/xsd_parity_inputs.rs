use exemel::bench_reader::Corpus;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{CompilationError, Schema, SchemaForStreaming, ValidationErrorCategory};
use std::fmt::Write as _;
use std::hint::black_box;

pub(crate) struct XsdParityInputs {
    schema: Schema,
    streaming: Option<SchemaForStreaming>,
    document: Document,
    xml: String,
    events: Corpus<'static>,
}

impl XsdParityInputs {
    pub(crate) fn new(shape: &str, records: usize) -> Self {
        let (source, xml, invalid) = fixture(shape, records);
        let schema_document = Document::parse(StringEventReader::from_str(&source)).unwrap();
        let schema = Schema::compile(schema_document.clone_deep().unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        let streaming = match SchemaForStreaming::compile(schema_document) {
            Ok(step) => {
                assert!(!matches!(shape, "assertions" | "alternatives"));
                Some(step.into_result().unwrap())
            }
            Err(CompilationError::Streaming(findings))
                if matches!(shape, "assertions" | "alternatives") =>
            {
                assert!(findings.iter().all(|finding| {
                    finding.category() == ValidationErrorCategory::UnsupportedFeature
                }));
                None
            }
            Err(error) => panic!("unexpected streaming preflight result for {shape}: {error}"),
        };
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(
            document
                .resolve(document.document_element_handle().unwrap())
                .unwrap()
                .as_element()
                .unwrap()
                .as_node()
                .child_elements()
                .count(),
            records
        );
        let invalid_document = Document::parse(StringEventReader::from_str(&invalid)).unwrap();
        assert!(!schema.validate(&invalid_document).unwrap().is_valid());
        let events = Corpus::parse_owned(&xml).unwrap();
        let input = Self {
            schema,
            streaming,
            document,
            xml,
            events,
        };
        assert!(input.dom());
        if let Some(streaming) = &input.streaming {
            assert!(input.native_str());
            assert!(input.events());
            assert!(input.bytes());
            assert!(!streaming.validate_str(&invalid).unwrap().is_valid());
            let mut session = streaming.byte_validator();
            session.push(invalid.as_bytes()).unwrap();
            assert!(!session.finish().unwrap().is_valid());
        }
        input
    }

    pub(crate) fn dom(&self) -> bool {
        self.schema
            .validate(black_box(&self.document))
            .expect("DOM assessment completed")
            .is_valid()
    }

    pub(crate) fn events(&self) -> bool {
        let mut session = self.streaming.as_ref().unwrap().validate_events();
        for event in black_box(&self.events).iter() {
            session.push(&event).expect("event assessment continued");
        }
        session
            .finish()
            .expect("event assessment completed")
            .is_valid()
    }

    pub(crate) fn native_str(&self) -> bool {
        self.streaming
            .as_ref()
            .unwrap()
            .validate_str(black_box(&self.xml))
            .expect("native string assessment completed")
            .is_valid()
    }

    pub(crate) fn bytes(&self) -> bool {
        let mut session = self.streaming.as_ref().unwrap().byte_validator();
        for chunk in black_box(self.xml.as_bytes()).chunks(4096) {
            session.push(chunk).expect("byte assessment continued");
        }
        session
            .finish()
            .expect("byte assessment completed")
            .is_valid()
    }
}

fn type_declarations(shape: &str) -> &'static str {
    match shape {
        "decimal" => {
            "<xs:simpleType name='Money'><xs:restriction base='xs:decimal'>\
             <xs:minInclusive value='0'/><xs:maxInclusive value='9999.99'/>\
             <xs:totalDigits value='6'/><xs:fractionDigits value='2'/>\
             </xs:restriction></xs:simpleType>"
        }
        "alternatives" => {
            "<xs:complexType name='Number'><xs:simpleContent><xs:extension base='xs:decimal'>\
             <xs:attribute name='kind' type='xs:string'/>\
             </xs:extension></xs:simpleContent></xs:complexType>\
             <xs:complexType name='Text'><xs:simpleContent><xs:extension base='xs:string'>\
             <xs:attribute name='kind' type='xs:string'/>\
             </xs:extension></xs:simpleContent></xs:complexType>"
        }
        "records" | "assertions" | "identity" => "",
        _ => panic!("unknown XSD parity shape: {shape}"),
    }
}

fn fixture(shape: &str, records: usize) -> (String, String, String) {
    let mut source = String::from("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>");
    source.push_str(type_declarations(shape));
    source.push_str("<xs:element name='root'><xs:complexType><xs:sequence>");
    let (record, invalid) = match shape {
        "records" => {
            source.push_str(
                "<xs:element name='item' minOccurs='0' maxOccurs='unbounded'>\
                 <xs:complexType><xs:sequence><xs:element name='value' type='xs:int'/>\
                 </xs:sequence><xs:attribute name='id' type='xs:integer' use='required'/>\
                 </xs:complexType></xs:element>",
            );
            (
                "<item id='1'><value>7</value></item>",
                "<item id='1'><value>bad</value></item>",
            )
        }
        "decimal" => {
            source.push_str(
                "<xs:element name='price' type='Money' minOccurs='0' maxOccurs='unbounded'/>",
            );
            ("<price>12.34</price>", "<price>12.345</price>")
        }
        "assertions" => {
            source.push_str(
                "<xs:element name='item' minOccurs='0' maxOccurs='unbounded'>\
                 <xs:complexType><xs:attribute name='amount' type='xs:decimal' use='required'/>\
                 <xs:assert test='@amount ge 0'/></xs:complexType></xs:element>",
            );
            ("<item amount='12.34'/>", "<item amount='-1'/>")
        }
        "alternatives" => {
            source.push_str(
                "<xs:element name='item' type='xs:anyType' minOccurs='0' maxOccurs='unbounded'>\
                 <xs:alternative test=\"@kind = 'number'\" type='Number'/>\
                 <xs:alternative type='Text'/></xs:element>",
            );
            ("", "<item kind='number'>bad</item>")
        }
        "identity" => {
            source.push_str(
                "<xs:element name='item' minOccurs='0' maxOccurs='unbounded'>\
                 <xs:complexType><xs:attribute name='id' type='xs:integer' use='required'/>\
                 <xs:attribute name='ref' type='xs:integer' use='required'/>\
                 </xs:complexType></xs:element>",
            );
            ("", "<item id='0' ref='-1'/>")
        }
        _ => unreachable!(),
    };
    source.push_str("</xs:sequence></xs:complexType>");
    if shape == "identity" {
        source.push_str(
            "<xs:key name='ids'><xs:selector xpath='item'/><xs:field xpath='@id'/></xs:key>\
             <xs:keyref name='refs' refer='ids'><xs:selector xpath='item'/>\
             <xs:field xpath='@ref'/></xs:keyref>",
        );
    }
    source.push_str("</xs:element></xs:schema>");
    let mut xml = String::from("<root>");
    for index in 0..records {
        match shape {
            "identity" => write!(xml, "<item id='{index}' ref='{index}'/>").unwrap(),
            "alternatives" if index.is_multiple_of(2) => {
                xml.push_str("<item kind='number'>12.34</item>");
            }
            "alternatives" => xml.push_str("<item kind='text'>sample</item>"),
            _ => xml.push_str(record),
        }
    }
    xml.push_str("</root>");
    (source, xml, format!("<root>{invalid}</root>"))
}
