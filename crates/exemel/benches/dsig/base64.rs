fn format_base64_lines(value: &str) -> String {
    let mut formatted = String::with_capacity(value.len() + value.len() / 4);
    for (index, chunk) in value.as_bytes().chunks(4).enumerate() {
        if index != 0 {
            formatted.push('\n');
        }
        formatted.push_str(str::from_utf8(chunk).unwrap());
    }
    formatted
}

fn rewrite_base64_element_values(
    xml: &str,
    local_name: &str,
    transform: impl Fn(&str) -> String,
) -> String {
    let opening_tag = format!("<ds:{local_name}>");
    let closing_tag = format!("</ds:{local_name}>");
    let mut rewritten = String::with_capacity(xml.len());
    let mut position = 0;

    while let Some(offset) = xml[position..].find(&opening_tag) {
        let value_start = position + offset + opening_tag.len();
        let value_end = value_start
            + xml[value_start..]
                .find(&closing_tag)
                .expect("every benchmark Base64 element has a closing tag");
        rewritten.push_str(&xml[position..value_start]);
        rewritten.push_str(&transform(&xml[value_start..value_end]));
        position = value_end;
    }
    rewritten.push_str(&xml[position..]);
    rewritten
}

fn whitespace_formatted_document(xml: &str) -> Document {
    let with_formatted_digests =
        rewrite_base64_element_values(xml, "DigestValue", format_base64_lines);
    formatted_signature_document(&with_formatted_digests)
}

fn formatted_signature_document(xml: &str) -> Document {
    let unsigned =
        Document::parse(StringEventReader::from_str(xml))
            .unwrap();
    let signed_info = unsigned
        .root()
        .as_node()
        .descendants()
        .find(|&node| {
            node.namespace_uri() == Some(DSIG_NS) && node.local_name() == Some("SignedInfo")
        })
        .unwrap();
    let signed_info_octets = CanonicalizationEngine::builder()
        .build()
        .collect_subtree(signed_info)
        .into_bytes();
    let signature = STANDARD.encode(fnv1a(&signed_info_octets));
    let with_formatted_signature =
        rewrite_base64_element_values(xml, "SignatureValue", |_| format_base64_lines(&signature));
    Document::parse(StringEventReader::from_str(
        &with_formatted_signature,
    ))
    .unwrap()
}

fn whitespace_signed_document() -> Document {
    whitespace_formatted_document(&signed_document_xml())
}

consuming_benchmark!(
    BENCH_VERIFY_BASE64_FORMAT,
    register_case_bench_verify_base64_format,
    DSIG_GROUP,
    "bench_verify_base64_format",
    [
        compact(signed_document()),
        whitespace(whitespace_signed_document()),
    ],
    fn bench_verify_base64_format(doc: Document) -> usize {
        let verification = verify_first(black_box(&doc), &Fnv).unwrap();
        assert!(verification.is_valid(), "Base64 fixture must verify");
        let references = verification.references().len();
        black_box(verification);
        references
    }
);
