/// Entity- and character-reference-heavy document (the unescape / entity-expansion path).
fn entity_document() -> String {
    let mut s = String::from(r#"<!DOCTYPE root [<!ENTITY e "expanded-value">]><root>"#);
    for i in 0..500 {
        s.push_str(&format!("<item>&e; &amp; &lt;{i}&gt; &#65;</item>"));
    }
    s.push_str("</root>");
    s
}

/// Internal-subset DTD with entity, `ATTLIST` default, and `ID` declarations, so the DTD parser
/// itself (not just entity expansion) is exercised.
fn dtd_document() -> String {
    let mut s = String::from(
        "<!DOCTYPE root [\n\
         <!ENTITY e \"expanded\">\n\
         <!ATTLIST item ref ID #IMPLIED status CDATA \"ok\">\n\
         ]>\n<root>",
    );
    for i in 0..500 {
        s.push_str(&format!("<item ref=\"i{i}\">&e; {i}</item>"));
    }
    s.push_str("</root>");
    s
}

/// Keep the declaration table, body, and byte size fixed while varying only how many declarations
/// target the instantiated element type.
fn dtd_default_count_document(default_count: usize) -> String {
    assert!(default_count <= DEFAULT_BENCH_DECL_COUNT);
    let mut s = String::from("<!DOCTYPE root [\n");
    for i in 0..DEFAULT_BENCH_DECL_COUNT {
        let element = if i < default_count { "item" } else { "skip" };
        s.push_str(&format!("<!ATTLIST {element} a{i:02} CDATA \"v\">\n"));
    }
    s.push_str("]><root>");
    for _ in 0..DEFAULT_BENCH_ELEMENT_COUNT {
        s.push_str("<item/>");
    }
    s.push_str("</root>");
    s
}

/// A validating document whose general-entity expansions happen at a controlled open-stack depth.
fn entity_state_document(depth: usize, references: usize) -> String {
    let mut s = String::from(
        "<!DOCTYPE root [\
         <!ELEMENT root ANY>\
         <!ELEMENT n ANY>\
         <!ELEMENT leaf EMPTY>\
         <!ENTITY e \"<leaf/>\">\
         ]><root>",
    );
    for _ in 0..depth {
        s.push_str("<n xmlns:p=\"urn:p\">");
    }
    for _ in 0..references {
        s.push_str("&e;");
    }
    for _ in 0..depth {
        s.push_str("</n>");
    }
    s.push_str("</root>");
    s
}

fn dtd_name_tables_document(entries: usize) -> String {
    let last = entries.saturating_sub(1);
    let mut s = String::from("<!DOCTYPE root [");
    for i in 0..entries {
        s.push_str(&format!("<!ENTITY e{i} \"v\">"));
        s.push_str(&format!("<!ENTITY % p{i} \" \">"));
        s.push_str(&format!("<!ENTITY x{i} SYSTEM \"x{i}.ent\">"));
        s.push_str(&format!("<!ENTITY u{i} SYSTEM \"u{i}.bin\" NDATA n{i}>"));
        s.push_str(&format!("<!ENTITY % xp{i} SYSTEM \"xp{i}.dtd\">"));
        s.push_str(&format!("<!NOTATION n{i} SYSTEM \"n{i}.fmt\">"));
    }
    // The unresolved external entity is skipped safely, but its reference forces the lazy
    // external-entity index through the same threshold lookup as the other declaration tables.
    s.push_str(&format!(
        "%p{last};%xp{last};]><root>&e{last};&x{last};</root>"
    ));
    s
}

fn external_general_table(entries: usize) -> (String, String) {
    let last = entries.saturating_sub(1);
    let document = format!(
        "<?xml version=\"1.0\" standalone=\"yes\"?>\
         <!DOCTYPE root SYSTEM \"external.dtd\"><root>&e{last};</root>"
    );
    let mut subset = String::new();
    for i in 0..entries {
        subset.push_str(&format!("<!ENTITY e{i} \"v\">"));
    }
    (document, subset)
}

fn dtd_validate_doc(decl_count: usize) -> String {
    let mut s = String::from("<!DOCTYPE root [\n");
    s.push_str("<!ELEMENT root (item)*>\n");
    s.push_str("<!ELEMENT item (#PCDATA)>\n");
    s.push_str(
        "<!ATTLIST item id CDATA #REQUIRED a CDATA #IMPLIED b CDATA #IMPLIED c CDATA #IMPLIED>\n",
    );
    for k in 0..decl_count {
        s.push_str(&format!("<!ELEMENT filler{k} EMPTY>\n"));
        s.push_str(&format!("<!ATTLIST filler{k} fa CDATA #IMPLIED>\n"));
    }
    s.push_str("]>\n<root>");
    for i in 0..VALIDATE_ELEMENT_COUNT {
        s.push_str(&format!(
            "<item id=\"i{i}\" a=\"1\" b=\"2\" c=\"3\">value {i}</item>"
        ));
    }
    s.push_str("</root>");
    s
}

// Internal-subset DTD parsing (entity, ATTLIST/ID, and default-attribute declarations).
consuming_benchmark!(
    PARSE_DTD,
    register_case_parse_dtd,
    READER_GROUP,
    "parse_dtd",
    [dtd(dtd_document()),],
    fn parse_dtd(xml: String) -> usize {
        let mut r = StringEventReader::from_str_with_options(
            black_box(&xml),
            &ReaderOptions::default().with_dtd(DtdPolicy::Parse),
        );
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            if matches!(ev.unwrap().kind(), XmlEvent::StartElement { .. }) {
                n += 1;
            }
        }
        n + r.declared_id_attributes().count() + r.attribute_defaults().count()
    }
);

// Default-attribute application with a fixed-size DTD and body. Only the number of declarations
// targeting `<item>` changes; the remaining declarations target an unused same-length name.
consuming_benchmark!(
    PARSE_DTD_DEFAULT_COUNT,
    register_case_parse_dtd_default_count,
    READER_GROUP,
    "parse_dtd_default_count",
    [
        defaults_0(dtd_default_count_document(0)),
        defaults_1(dtd_default_count_document(1)),
        defaults_8(dtd_default_count_document(8)),
        defaults_32(dtd_default_count_document(32)),
        defaults_64(dtd_default_count_document(64)),
    ],
    fn parse_dtd_default_count(xml: String) -> usize {
        let mut r = StringEventReader::from_str_with_options(
            black_box(&xml),
            &ReaderOptions::default().with_dtd(DtdPolicy::Parse),
        );
        let mut attributes = 0;
        while let Some(ev) = r.next_event() {
            if let XmlEvent::StartElement {
                attributes: attrs, ..
            } = ev.unwrap().kind()
            {
                attributes += attrs.len();
            }
        }
        attributes
    }
);

// Entity-reference count at a fixed namespace/open/validation stack depth.
consuming_benchmark!(
    PARSE_ENTITY_REFERENCE_COUNT,
    register_case_parse_entity_reference_count,
    READER_GROUP,
    "parse_entity_reference_count",
    [
        refs_1(entity_state_document(32, 1)),
        refs_16(entity_state_document(32, 16)),
        refs_64(entity_state_document(32, 64)),
        refs_256(entity_state_document(32, 256)),
    ],
    fn parse_entity_reference_count(xml: String) -> usize {
        parse_validating_entity_document(&xml)
    }
);

// Open-stack depth at a fixed general-entity reference count.
consuming_benchmark!(
    PARSE_ENTITY_NESTING_DEPTH,
    register_case_parse_entity_nesting_depth,
    READER_GROUP,
    "parse_entity_nesting_depth",
    [
        depth_16(entity_state_document(16, 64)),
        depth_32(entity_state_document(32, 64)),
        depth_64(entity_state_document(64, 64)),
    ],
    fn parse_entity_nesting_depth(xml: String) -> usize {
        parse_validating_entity_document(&xml)
    }
);

fn parse_validating_entity_document(xml: &str) -> usize {
    let mut r = StringEventReader::from_str_with_options(
        black_box(xml),
        &ReaderOptions::default()
            .with_dtd(DtdPolicy::Validate)
            .with_max_depth(256),
    );
    let mut elements = 0;
    while let Some(ev) = r.next_event() {
        if matches!(ev.unwrap().kind(), XmlEvent::StartElement { .. }) {
            elements += 1;
        }
    }
    elements
}

// DTD explicitly prohibited (the reject-on-DOCTYPE fast path).
consuming_benchmark!(
    PARSE_DTD_PROHIBITED,
    register_case_parse_dtd_prohibited,
    READER_GROUP,
    "parse_dtd_prohibited",
    [prohibited(dtd_document()),],
    fn parse_dtd_prohibited(xml: String) -> bool {
        let mut r = StringEventReader::from_str_with_options(
            black_box(&xml),
            &ReaderOptions::default().with_dtd(DtdPolicy::Prohibit),
        );
        matches!(r.next_event(), Some(Err(_)))
    }
);

// The validating DTD path (`DtdPolicy::Validate`): `validate_element_start` +
// `validate_attributes` run for every start tag and look the element up in the declaration
// tables: the parser scans a table of at most 16 entries and uses a name index for a larger one.
// Two declaration counts at equal element count: 4 fillers stay on the linear scan and 256 use
// the index, so any per-element cost that still grows with the table size shows up as a slope.
consuming_benchmark!(
    PARSE_DTD_VALIDATE,
    register_case_parse_dtd_validate,
    READER_GROUP,
    "parse_dtd_validate",
    [
        small_decls(dtd_validate_doc(4)),
        large_decls(dtd_validate_doc(256)),
    ],
    fn parse_dtd_validate(xml: String) -> usize {
        let mut r = StringEventReader::from_str_with_options(
            black_box(&xml),
            &ReaderOptions::default().with_dtd(DtdPolicy::Validate),
        );
        let mut n = 0;
        while let Some(ev) = r.next_event() {
            if matches!(ev.unwrap().kind(), XmlEvent::StartElement { .. }) {
                n += 1;
            }
        }
        n
    }
);

consuming_benchmark!(
    PARSE_DTD_NAME_TABLES,
    register_case_parse_dtd_name_tables,
    READER_GROUP,
    "parse_dtd_name_tables",
    [
        entries_1(dtd_name_tables_document(1)),
        entries_16(dtd_name_tables_document(16)),
        entries_17(dtd_name_tables_document(17)),
        entries_128(dtd_name_tables_document(128)),
    ],
    fn parse_dtd_name_tables(document: String) -> usize {
        let mut reader = StringEventReader::from_str_with_options(
            black_box(&document),
            &ReaderOptions::default().with_dtd(DtdPolicy::Parse),
        );
        let mut events = 0;
        while let Some(event) = reader.next_event() {
            black_box(event.unwrap());
            events += 1;
        }
        events
    }
);

consuming_benchmark!(
    PARSE_EXTERNAL_GENERAL_TABLE,
    register_case_parse_external_general_table,
    READER_GROUP,
    "parse_external_general_table",
    [
        entries_1(external_general_table(1)),
        entries_16(external_general_table(16)),
        entries_17(external_general_table(17)),
        entries_128(external_general_table(128)),
    ],
    fn parse_external_general_table(input: (String, String)) -> bool {
        let (document, subset) = input;
        bench_reader::resource_event_count(black_box(&document), &subset)
            .is_err_and(|error| error.is_well_formedness())
    }
);
