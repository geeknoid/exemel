use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;

pub(crate) fn translation_fixture(text_len: usize, mapping_len: usize) -> (Document, XPath, usize) {
    let mapping: String = (0..mapping_len)
        .map(|index| char::from_u32(0x100 + u32::try_from(index).unwrap()).unwrap())
        .collect();
    let source: String = mapping.chars().cycle().take(text_len).collect();
    let mut from = mapping.clone();
    from.push(mapping.chars().next().unwrap());
    let to = "z".repeat(mapping_len / 2);
    let document = Document::parse(StringEventReader::from_str(
        &(format!(r#"<root value="{source}"/>"#)),
    ))
    .unwrap();
    let xpath = XPath::compile(format!("translate(/root/@value, '{from}', '{to}')")).unwrap();
    let expected = (0..text_len)
        .filter(|index| index % mapping_len < mapping_len / 2)
        .count();
    let output = xpath
        .evaluate(document.root().as_node())
        .unwrap()
        .into_string(&document);
    assert_eq!(output, "z".repeat(expected));
    (document, xpath, expected)
}
