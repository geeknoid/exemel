use exemel::bench_reader::Corpus;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::SchemaForStreaming;
use std::fmt::Write as _;
use std::hint::black_box;

/// A streaming identity-constraint workload: `records` selected elements, each carrying `width`
/// attributes of which only `@code` is a field.
pub(crate) struct StreamingIdentityInput {
    schema: SchemaForStreaming,
    events: Corpus<'static>,
}

impl StreamingIdentityInput {
    /// Builds a `key`, `unique`, or `keyref` workload. The `keyref` workload declares a key over
    /// the `row` elements and a keyref over as many `ref` elements, each referring to one row.
    pub(crate) fn new(kind: &str, width: usize, records: usize) -> Self {
        assert!(matches!(kind, "key" | "unique" | "keyref") && width >= 1);
        let mut attributes =
            String::from("<xs:attribute name='code' type='xs:string' use='required'/>");
        for index in 1..width {
            write!(
                attributes,
                "<xs:attribute name='a{index}' type='xs:string'/>"
            )
            .unwrap();
        }
        let refs = if kind == "keyref" {
            format!(
                "<xs:element name='ref' minOccurs='0' maxOccurs='unbounded'><xs:complexType>{attributes}</xs:complexType></xs:element>"
            )
        } else {
            String::new()
        };
        let identity = match kind {
            "key" => {
                "<xs:key name='k'><xs:selector xpath='row'/><xs:field xpath='@code'/></xs:key>"
            }
            "unique" => {
                "<xs:unique name='u'><xs:selector xpath='row'/><xs:field xpath='@code'/></xs:unique>"
            }
            _ => {
                "<xs:key name='k'><xs:selector xpath='row'/><xs:field xpath='@code'/></xs:key>\
                 <xs:keyref name='kr' refer='k'><xs:selector xpath='ref'/><xs:field xpath='@code'/></xs:keyref>"
            }
        };
        let source = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
             <xs:element name='r'><xs:complexType><xs:sequence>\
             <xs:element name='row' minOccurs='0' maxOccurs='unbounded'><xs:complexType>{attributes}</xs:complexType></xs:element>\
             {refs}</xs:sequence></xs:complexType>{identity}</xs:element></xs:schema>"
        );
        let schema = SchemaForStreaming::compile(
            Document::parse(StringEventReader::from_str(&source)).unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        let mut others = String::new();
        for index in 1..width {
            write!(others, " a{index}='v'").unwrap();
        }
        let mut xml = String::from("<r>");
        for record in 0..records {
            write!(xml, "<row code='c{record}'{others}/>").unwrap();
        }
        if kind == "keyref" {
            for record in (0..records).rev() {
                write!(xml, "<ref code='c{record}'{others}/>").unwrap();
            }
        }
        xml.push_str("</r>");
        let xml = Box::leak(xml.into_boxed_str());
        let input = Self {
            schema,
            events: Corpus::parse(xml).unwrap(),
        };
        assert!(input.run(), "streaming identity workload must be valid");
        input
    }

    pub(crate) fn run(&self) -> bool {
        let mut session = self.schema.validate_events();
        for event in self.events.iter() {
            session.push(black_box(&event)).unwrap();
        }
        session.finish().expect("assessment completed").is_valid()
    }
}
