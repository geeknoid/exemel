/// Attribute-value-like text with runs of tabs/newlines/repeated spaces, for the whitespace
/// collapse path used in attribute-value normalization.
fn whitespace_corpus() -> String {
    "value\t\t with   \n\n multiple    runs\tof  whitespace ".repeat(1000)
}

consuming_benchmark!(
    WHITESPACE_COLLAPSE,
    register_case_whitespace_collapse,
    CORE_GROUP,
    "whitespace_collapse",
    [collapse(whitespace_corpus()),],
    fn whitespace_collapse(text: String) -> usize {
        collapse_xml_whitespace(black_box(&text)).len()
    }
);
