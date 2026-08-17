use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Value, XPath};

pub(super) fn distinct_fixture(count: usize, width: usize, unique: usize) -> (Document, XPath) {
    use std::fmt::Write as _;

    // Descending first occurrences distinguish input order from key order.
    let values: Vec<_> = (0..unique)
        .rev()
        .map(|index| format!("{index:0width$}"))
        .collect();
    let mut xml = String::from("<root>");
    for value in values.iter().cycle().take(count) {
        write!(&mut xml, r#"<item value="{value}"/>"#).unwrap();
    }
    xml.push_str("</root>");
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let xp = XPath::compile("distinct-values(/root/item/@value)").unwrap();
    assert_eq!(
        xp.evaluate(doc.root().as_node()).unwrap(),
        Value::Seq(values.into_iter().map(Value::Str).collect())
    );
    (doc, xp)
}

pub(super) const TRANSLATE_TO: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef";

pub(super) fn translation_alphabet(sparse: bool) -> String {
    let spacing = if sparse { 128 } else { 1 };
    // Permute the alphabet so the sparse table must sort. Its repeated first character
    // occurs again past the end of the replacement string, where it would be deleted.
    (0..=64)
        .map(|i| char::from_u32(0x100 + (17 * i % 64) * spacing).unwrap())
        .collect()
}

pub(super) fn translation_expr(from: &str, dynamic: bool) -> String {
    if dynamic {
        "translate(@value, $from, $to)".into()
    } else {
        format!("translate(@value, '{from}', '{TRANSLATE_TO}')")
    }
}
