// --- Particle / content-model benchmarks (xs:all, wildcards) -------------------------------------

/// An `xs:all` compositor (unordered required children) validated over many instances.
fn all_compositor_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="recs"><xs:complexType><xs:sequence>
          <xs:element name="rec" maxOccurs="unbounded"><xs:complexType><xs:all>
            <xs:element name="a" type="xs:string"/>
            <xs:element name="b" type="xs:string"/>
            <xs:element name="c" type="xs:string"/>
          </xs:all></xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<recs>");
    for i in 0..300 {
        // Deliberately out-of-declaration-order to exercise xs:all's unordered matching.
        inst.push_str(&format!("<rec><c>{i}</c><a>{i}</a><b>{i}</b></rec>"));
    }
    inst.push_str("</recs>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_ALL_COMPOSITOR,
    register_case_validate_all_compositor,
    XSD_GROUP,
    "validate_all_compositor",
    [all_compositor(all_compositor_inputs()),],
    fn validate_all_compositor(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

fn wide_all_inputs(width: usize) -> (String, String) {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="rows"><xs:complexType><xs:sequence><xs:element name="row" maxOccurs="unbounded"><xs:complexType><xs:all>"#,
    );
    for index in 0..width {
        schema.push_str(&format!(
            r#"<xs:element name="f{index}" type="xs:string"/>"#
        ));
    }
    schema.push_str(
        "</xs:all></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>",
    );
    let mut instance = String::from("<rows>");
    for _ in 0..16 {
        instance.push_str("<row>");
        for index in (0..width).rev() {
            instance.push_str(&format!("<f{index}>v</f{index}>"));
        }
        instance.push_str("</row>");
    }
    instance.push_str("</rows>");
    (schema, instance)
}

fn compiled_wide_all_inputs(width: usize) -> (Schema, String) {
    let (schema, instance) = wide_all_inputs(width);
    (
        Document::parse(StringEventReader::from_str(
            &schema,
        ))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .unwrap(),
        instance,
    )
}

// Compilation and validation are separate so instruction growth on the matching path is visible.
consuming_benchmark!(
    COMPILE_WIDE_ALL,
    register_case_compile_wide_all,
    XSD_GROUP,
    "compile_wide_all",
    [
        width8(wide_all_inputs(8).0),
        width64(wide_all_inputs(64).0),
        width256(wide_all_inputs(256).0),
    ],
    fn compile_wide_all(schema: String) -> bool {
        let valid = Document::parse(
            StringEventReader::from_str(black_box(&schema)),
        )
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .is_ok();
        assert!(valid, "wide all-group schema must compile");
        valid
    }
);

consuming_benchmark!(
    VALIDATE_WIDE_ALL,
    register_case_validate_wide_all,
    XSD_GROUP,
    "validate_wide_all",
    [
        width8(compiled_wide_all_inputs(8)),
        width64(compiled_wide_all_inputs(64)),
        width256(compiled_wide_all_inputs(256)),
    ],
    fn validate_wide_all(inputs: (Schema, String)) -> bool {
        let (schema, instance) = inputs;
        let valid = black_box(&schema)
            .validate(
                &Document::parse(
                    StringEventReader::from_str(black_box(&instance)),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_ok();
        assert!(valid, "reversed wide all-group must validate");
        valid
    }
);

fn all_overlap_control_inputs(substitution: bool) -> (Schema, String) {
    let (mut schema, mut instance) = wide_all_inputs(8);
    if substitution {
        schema = schema.replacen(
            r#"<xs:element name="rows">"#,
            r#"<xs:element name="head" type="xs:string" abstract="true"/><xs:element name="member" type="xs:string" substitutionGroup="head"/><xs:element name="rows">"#,
            1,
        );
        schema = schema.replacen(
            r#"<xs:element name="f0" type="xs:string"/>"#,
            r#"<xs:element ref="head"/>"#,
            1,
        );
        instance = instance.replace("<f0>v</f0>", "<member>v</member>");
    } else {
        schema = schema.replacen(
            "</xs:all>",
            r###"<xs:any namespace="##any" notQName="f0" processContents="skip" minOccurs="0"/></xs:all>"###,
            1,
        );
        instance = instance.replace("<f0>v</f0>", "<f0>v</f0><extra/>");
    }
    (
        Document::parse(StringEventReader::from_str(
            &schema,
        ))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)
        .map(complete_without_references)
        .unwrap(),
        instance,
    )
}

consuming_benchmark!(
    VALIDATE_ALL_OVERLAP_CONTROL,
    register_case_validate_all_overlap_control,
    XSD_GROUP,
    "validate_all_overlap_control",
    [
        wildcard(all_overlap_control_inputs(false)),
        substitution(all_overlap_control_inputs(true)),
    ],
    fn validate_all_overlap_control(inputs: (Schema, String)) -> bool {
        let (schema, instance) = inputs;
        let valid = black_box(&schema)
            .validate(
                &Document::parse(
                    StringEventReader::from_str(black_box(&instance)),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_ok();
        assert!(valid, "ambiguous all-group control must validate");
        valid
    }
);

/// An `xs:any` wildcard (lax processing, `##other` namespace) validated over many instances.
fn wildcard_inputs() -> (String, String) {
    let schema = String::from(
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"
        xmlns:tns=\"urn:main\" targetNamespace=\"urn:main\" elementFormDefault=\"qualified\">
        <xs:element name=\"wrap\"><xs:complexType><xs:sequence>
          <xs:element name=\"item\" maxOccurs=\"unbounded\"><xs:complexType><xs:sequence>
            <xs:element name=\"name\" type=\"xs:string\"/>
            <xs:any namespace=\"##other\" processContents=\"lax\" minOccurs=\"0\"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>",
    );
    let mut inst = String::from(r#"<tns:wrap xmlns:tns="urn:main" xmlns:x="urn:extra">"#);
    for i in 0..300 {
        inst.push_str(&format!(
            "<tns:item><tns:name>n{i}</tns:name><x:extra>{i}</x:extra></tns:item>"
        ));
    }
    inst.push_str("</tns:wrap>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_WILDCARD,
    register_case_validate_wildcard,
    XSD_GROUP,
    "validate_wildcard",
    [wildcard(wildcard_inputs()),],
    fn validate_wildcard(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

// --- Substitution groups, identity constraints, xsi:type -----------------------------------------

/// A substitution-group head with two members, matched over many instances.
fn substitution_group_inputs() -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="shape" type="xs:string" abstract="true"/>
        <xs:element name="circle" type="xs:string" substitutionGroup="shape"/>
        <xs:element name="square" type="xs:string" substitutionGroup="shape"/>
        <xs:element name="shapes"><xs:complexType><xs:sequence>
          <xs:element ref="shape" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut inst = String::from("<shapes>");
    for i in 0..300 {
        if i % 2 == 0 {
            inst.push_str(&format!("<circle>c{i}</circle>"));
        } else {
            inst.push_str(&format!("<square>s{i}</square>"));
        }
    }
    inst.push_str("</shapes>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_SUBSTITUTION_GROUP,
    register_case_validate_substitution_group,
    XSD_GROUP,
    "validate_substitution_group",
    [substitution_group(substitution_group_inputs()),],
    fn validate_substitution_group(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

// The generic content-model matcher over a prepared schema: choices of several widths, `ref=`
// particles, a sequence nested in a choice, substitution members whose types derive from the
// head type, and a long target namespace.
prepared_benchmark!(
    VALIDATE_GENERIC_CONTENT_MODEL,
    register_case_validate_generic_content_model,
    XSD_GROUP,
    "validate_generic_content_model",
    [
        choice2_100(xsd_generic_inputs::XsdGenericInputs::new(100, "choice-2")),
        choice2_1k(xsd_generic_inputs::XsdGenericInputs::new(1_000, "choice-2")),
        choice2_10k(xsd_generic_inputs::XsdGenericInputs::new(
            10_000, "choice-2"
        )),
        choice10_100(xsd_generic_inputs::XsdGenericInputs::new(100, "choice-10")),
        choice10_1k(xsd_generic_inputs::XsdGenericInputs::new(
            1_000,
            "choice-10"
        )),
        choice10_10k(xsd_generic_inputs::XsdGenericInputs::new(
            10_000,
            "choice-10"
        )),
        choice50_100(xsd_generic_inputs::XsdGenericInputs::new(100, "choice-50")),
        choice50_1k(xsd_generic_inputs::XsdGenericInputs::new(
            1_000,
            "choice-50"
        )),
        choice50_10k(xsd_generic_inputs::XsdGenericInputs::new(
            10_000,
            "choice-50"
        )),
        ref_sequence_100(xsd_generic_inputs::XsdGenericInputs::new(
            100,
            "ref-sequence"
        )),
        ref_sequence_1k(xsd_generic_inputs::XsdGenericInputs::new(
            1_000,
            "ref-sequence"
        )),
        ref_sequence_10k(xsd_generic_inputs::XsdGenericInputs::new(
            10_000,
            "ref-sequence"
        )),
        sequence_in_choice_100(xsd_generic_inputs::XsdGenericInputs::new(
            100,
            "sequence-in-choice"
        )),
        sequence_in_choice_1k(xsd_generic_inputs::XsdGenericInputs::new(
            1_000,
            "sequence-in-choice"
        )),
        sequence_in_choice_10k(xsd_generic_inputs::XsdGenericInputs::new(
            10_000,
            "sequence-in-choice"
        )),
        substitution_derived_100(xsd_generic_inputs::XsdGenericInputs::new(
            100,
            "substitution-derived"
        )),
        substitution_derived_1k(xsd_generic_inputs::XsdGenericInputs::new(
            1_000,
            "substitution-derived"
        )),
        substitution_derived_10k(xsd_generic_inputs::XsdGenericInputs::new(
            10_000,
            "substitution-derived"
        )),
        long_namespace_100(xsd_generic_inputs::XsdGenericInputs::new(
            100,
            "long-namespace"
        )),
        long_namespace_1k(xsd_generic_inputs::XsdGenericInputs::new(
            1_000,
            "long-namespace"
        )),
        long_namespace_10k(xsd_generic_inputs::XsdGenericInputs::new(
            10_000,
            "long-namespace"
        )),
    ],
    fn validate_generic_content_model(input: &xsd_generic_inputs::XsdGenericInputs) {
        input.run();
    }
);

fn open_content_inputs(nested: bool, rows: usize) -> (Schema, String) {
    let model = if nested {
        r#"<xs:group name="Pair"><xs:all>
             <xs:element name="a" type="xs:integer"/>
             <xs:element name="b" type="xs:string"/>
           </xs:all></xs:group>
           <xs:complexType name="Row">
             <xs:openContent mode="interleave"><xs:any processContents="skip"/></xs:openContent>
             <xs:all><xs:group ref="Pair"/><xs:element name="c" type="xs:integer"/></xs:all>
           </xs:complexType>"#
    } else {
        r#"<xs:complexType name="Row">
             <xs:openContent mode="interleave"><xs:any processContents="skip"/></xs:openContent>
             <xs:all>
               <xs:element name="a" type="xs:integer"/>
               <xs:element name="b" type="xs:string"/>
               <xs:element name="c" type="xs:integer"/>
             </xs:all>
           </xs:complexType>"#
    };
    let schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
           {model}
           <xs:element name="rows"><xs:complexType><xs:sequence>
             <xs:element name="row" type="Row" maxOccurs="unbounded"/>
           </xs:sequence></xs:complexType></xs:element></xs:schema>"#
    );
    let mut instance = String::from("<rows>");
    for i in 0..rows {
        instance.push_str(&format!(
            "<row><a>{i}</a><open/><b>v{i}</b><tail/><c>{i}</c></row>"
        ));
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
    VALIDATE_OPEN_CONTENT_LADDER,
    register_case_validate_open_content_ladder,
    XSD_GROUP,
    "validate_open_content_ladder",
    [
        flat100(open_content_inputs(false, 100)),
        flat300(open_content_inputs(false, 300)),
        flat1000(open_content_inputs(false, 1_000)),
        nested100(open_content_inputs(true, 100)),
        nested300(open_content_inputs(true, 300)),
        nested1000(open_content_inputs(true, 1_000)),
    ],
    fn validate_open_content_ladder(inputs: (Schema, String)) -> bool {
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
        assert!(ok, "open-content benchmark instance must validate");
        ok
    }
);
