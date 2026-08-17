/// An enumeration facet plus a `key` identity constraint over many values, exercising the value-space
/// canonicalization (`canonical_atomic`) used for enumeration matching and key/field comparison.
fn enum_key_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="orders"><xs:complexType><xs:sequence>
          <xs:element name="order" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="id" type="xs:string"/>
            <xs:attribute name="status"><xs:simpleType><xs:restriction base="xs:string">
              <xs:enumeration value="new"/><xs:enumeration value="paid"/>
              <xs:enumeration value="shipped"/><xs:enumeration value="closed"/>
            </xs:restriction></xs:simpleType></xs:attribute>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType>
        <xs:key name="orderId"><xs:selector xpath="order"/><xs:field xpath="@id"/></xs:key>
        </xs:element></xs:schema>"#,
    );
    let statuses = ["new", "paid", "shipped", "closed"];
    let mut inst = String::from("<orders>");
    for i in 0..300 {
        inst.push_str(&format!(
            "<order id=\"O{i}\" status=\"{}\"/>",
            statuses[i % statuses.len()]
        ));
    }
    inst.push_str("</orders>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_ENUM_KEY,
    register_case_validate_enum_key,
    XSD_GROUP,
    "validate_enum_key",
    [enum_key(enum_key_inputs()),],
    fn validate_enum_key(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

#[derive(Clone, Copy)]
enum EnumerationVariety {
    Atomic,
    List,
    Union,
}

fn enumeration_ladder_inputs(
    variety: EnumerationVariety,
    entries: usize,
) -> (Schema, String) {
    let mut schema = String::from(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#);
    match variety {
        EnumerationVariety::Atomic => {
            schema.push_str(r#"<xs:simpleType name="Value"><xs:restriction base="xs:integer">"#);
            for i in 0..entries {
                schema.push_str(&format!(r#"<xs:enumeration value="{i}"/>"#));
            }
            schema.push_str("</xs:restriction></xs:simpleType>");
        }
        EnumerationVariety::List => {
            schema.push_str(
                r#"<xs:simpleType name="BaseList"><xs:list itemType="xs:integer"/></xs:simpleType>
                   <xs:simpleType name="Value"><xs:restriction base="BaseList">"#,
            );
            for i in 0..entries {
                schema.push_str(&format!(r#"<xs:enumeration value="{i} {}"/>"#, i + 1));
            }
            schema.push_str("</xs:restriction></xs:simpleType>");
        }
        EnumerationVariety::Union => {
            schema.push_str(
                r#"<xs:simpleType name="Word"><xs:restriction base="xs:token"><xs:pattern value="v[0-9]+"/></xs:restriction></xs:simpleType>
                   <xs:simpleType name="BaseUnion"><xs:union memberTypes="xs:integer Word"/></xs:simpleType>
                   <xs:simpleType name="Value"><xs:restriction base="BaseUnion">"#,
            );
            for i in 0..entries {
                let value = if i % 2 == 0 {
                    i.to_string()
                } else {
                    format!("v{i}")
                };
                schema.push_str(&format!(r#"<xs:enumeration value="{value}"/>"#));
            }
            schema.push_str("</xs:restriction></xs:simpleType>");
        }
    }
    schema.push_str(
        r#"<xs:element name="rows"><xs:complexType><xs:sequence>
             <xs:element name="row" type="Value" maxOccurs="unbounded"/>
           </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut instance = String::from("<rows>");
    for i in 0..300 {
        let entry = i % entries;
        match variety {
            EnumerationVariety::Atomic => {
                instance.push_str(&format!("<row>+{entry:04}</row>"));
            }
            EnumerationVariety::List => {
                instance.push_str(&format!("<row>+{entry:04} +{:04}</row>", entry + 1));
            }
            EnumerationVariety::Union => {
                let value = if entry.is_multiple_of(2) {
                    format!("+{entry:04}")
                } else {
                    format!("v{entry}")
                };
                instance.push_str(&format!("<row>{value}</row>"));
            }
        }
    }
    instance.push_str("</rows>");
    let compiled = Document::parse(
        StringEventReader::from_str(&schema),
    )
    .map_err(CompilationError::from)
    .and_then(Schema::compile)
    .map(complete_without_references)
    .unwrap();
    (compiled, instance)
}

consuming_benchmark!(
    VALIDATE_ENUMERATION_LADDER,
    register_case_validate_enumeration_ladder,
    XSD_GROUP,
    "validate_enumeration_ladder",
    [
        atomic10(enumeration_ladder_inputs(EnumerationVariety::Atomic, 10)),
        atomic100(enumeration_ladder_inputs(EnumerationVariety::Atomic, 100)),
        atomic1000(enumeration_ladder_inputs(EnumerationVariety::Atomic, 1_000)),
        list10(enumeration_ladder_inputs(EnumerationVariety::List, 10)),
        list100(enumeration_ladder_inputs(EnumerationVariety::List, 100)),
        list1000(enumeration_ladder_inputs(EnumerationVariety::List, 1_000)),
        union10(enumeration_ladder_inputs(EnumerationVariety::Union, 10)),
        union100(enumeration_ladder_inputs(EnumerationVariety::Union, 100)),
        union1000(enumeration_ladder_inputs(EnumerationVariety::Union, 1_000)),
    ],
    fn validate_enumeration_ladder(inputs: (Schema, String)) -> bool {
        let (compiled, instance) = inputs;
        let ok = black_box(&compiled)
            .validate(
                &Document::parse(
                    StringEventReader::from_str(black_box(&instance)),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_ok();
        assert!(ok, "enumeration benchmark instance must validate");
        ok
    }
);

// Streaming byte validation of 1,000 records split over ten documents, each ending in one invalid
// value. Every record checks an attribute and an element against one enumeration of 8, 9, or 256
// members, with some values in a non-canonical lexical form.
prepared_benchmark!(
    VALIDATE_STREAMING_ENUMERATION,
    register_case_validate_streaming_enumeration,
    XSD_GROUP,
    "validate_streaming_enumeration",
    [
        token_8(StreamingEnumerationInputs::new("token", 8)),
        token_9(StreamingEnumerationInputs::new("token", 9)),
        token_256(StreamingEnumerationInputs::new("token", 256)),
        decimal_8(StreamingEnumerationInputs::new("decimal", 8)),
        decimal_9(StreamingEnumerationInputs::new("decimal", 9)),
        decimal_256(StreamingEnumerationInputs::new("decimal", 256)),
    ],
    fn validate_streaming_enumeration(input: &StreamingEnumerationInputs) -> usize {
        black_box(input.run())
    }
);
