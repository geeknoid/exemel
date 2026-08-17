/// Escaping-heavy text (the shared `escape` hot path used by the writer / c14n).
fn escape_corpus() -> String {
    "some <text> & \"more\" 'data' with <angle> & amp chars\n".repeat(2000)
}

consuming_benchmark!(
    ESCAPE_TEXT,
    register_case_escape_text,
    CORE_GROUP,
    "escape_text",
    [text(escape_corpus()),],
    fn escape_text(text: String) -> usize {
        let mut out = String::new();
        for c in black_box(&text).chars() {
            if let Some(rep) = escape_char(c, EscapeConfig::XML_TEXT) {
                out.push_str(rep);
            } else {
                out.push(c);
            }
        }
        out.len()
    }
);
