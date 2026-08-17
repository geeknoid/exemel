fn xpath_document(unrelated: usize) -> Document {
    let mut noise = String::new();
    for i in 0..unrelated {
        noise.push_str(&format!("<unrelated n=\"{i}\">noise {i}</unrelated>"));
    }
    // The XPath retains the two elements, their text, and the in-scope `p` namespace nodes, but
    // drops the Id attribute. Derive the expected digest independently from those exact canonical
    // octets so skipping or changing the transform cannot validate the fixture.
    let transformed = br#"<target xmlns:p="urn:p"><p:item>kept</p:item></target>"#;
    let digest = STANDARD.encode(fnv1a(transformed));
    let draft = format!(
        r##"<doc><target Id="target" xmlns:p="urn:p"><p:item>kept</p:item></target>{noise}
        <ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#"><ds:SignedInfo>
          <ds:CanonicalizationMethod Algorithm="{C14N_1_0}"/>
          <ds:SignatureMethod Algorithm="urn:test:sig"/>
          <ds:Reference URI="#target"><ds:Transforms>
            <ds:Transform Algorithm="{TRANSFORM_XPATH}"><ds:XPath>count(/doc/unrelated)={unrelated} and (self::* or self::text() or (name()='p' and .='urn:p' and parent::*[namespace::p='urn:p']))</ds:XPath></ds:Transform>
            <ds:Transform Algorithm="{C14N_1_0}"/>
          </ds:Transforms><ds:DigestMethod Algorithm="urn:test:dig"/><ds:DigestValue>{digest}</ds:DigestValue></ds:Reference>
        </ds:SignedInfo><ds:SignatureValue>@@SIGNATURE@@</ds:SignatureValue></ds:Signature></doc>"##
    );
    let unsigned = Document::parse(
        StringEventReader::from_str(&draft),
    )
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
    Document::parse(StringEventReader::from_str(
        &(draft.replace("@@SIGNATURE@@", &signature)),
    ))
    .unwrap()
}

consuming_benchmark!(
    BENCH_VERIFY_XPATH,
    register_case_bench_verify_xpath,
    DSIG_GROUP,
    "bench_verify_xpath",
    [namespace_axis(xpath_document(200)),],
    fn bench_verify_xpath(doc: Document) -> bool {
        let valid = verify_first(black_box(&doc), &Fnv).unwrap().is_valid();
        assert!(valid, "XPath transform fixture must verify");
        valid
    }
);

fn repeated_xpath_document(reference_count: usize) -> Document {
    let transformed = br"<target><value>fixed</value></target>";
    let digest = STANDARD.encode(fnv1a(transformed));
    let expression = "self::* or self::text()";
    let mut targets = String::new();
    let mut references = String::new();
    for i in 0..reference_count {
        targets.push_str(&format!(
            r#"<target Id="target-{i}"><value>fixed</value></target>"#
        ));
        references.push_str(&format!(
            r##"<ds:Reference URI="#target-{i}"><ds:Transforms>
              <ds:Transform Algorithm="{TRANSFORM_XPATH}"><ds:XPath>{expression}</ds:XPath></ds:Transform>
              <ds:Transform Algorithm="{C14N_1_0}"/>
            </ds:Transforms><ds:DigestMethod Algorithm="urn:test:dig"/>
            <ds:DigestValue>{digest}</ds:DigestValue></ds:Reference>"##
        ));
    }
    let draft = format!(
        r#"<doc>{targets}<ds:Signature xmlns:ds="{DSIG_NS}"><ds:SignedInfo>
          <ds:CanonicalizationMethod Algorithm="{C14N_1_0}"/>
          <ds:SignatureMethod Algorithm="urn:test:sig"/>
          {references}
        </ds:SignedInfo><ds:SignatureValue>@@SIGNATURE@@</ds:SignatureValue></ds:Signature></doc>"#
    );
    let unsigned = Document::parse(
        StringEventReader::from_str(&draft),
    )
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
    Document::parse(StringEventReader::from_str(
        &(draft.replace("@@SIGNATURE@@", &signature)),
    ))
    .unwrap()
}

consuming_benchmark!(
    BENCH_VERIFY_REPEATED_XPATH,
    register_case_bench_verify_repeated_xpath,
    DSIG_GROUP,
    "bench_verify_repeated_xpath",
    [
        references_1(repeated_xpath_document(1)),
        references_8(repeated_xpath_document(8)),
        references_64(repeated_xpath_document(64)),
    ],
    fn bench_verify_repeated_xpath(doc: Document) -> usize {
        let verification = verify_first(black_box(&doc), &Fnv).unwrap();
        assert!(
            verification.is_valid(),
            "XPath transform fixture must verify"
        );
        let references = verification.references().len();
        black_box(verification);
        references
    }
);
