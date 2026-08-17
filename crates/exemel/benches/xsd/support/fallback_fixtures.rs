use std::fmt::Write as _;

pub(crate) fn append(
    children: &mut String,
    input: &mut String,
    blocks: usize,
    stride: usize,
    minimum: usize,
    maximum: Option<usize>,
) {
    let maximum = maximum.map_or_else(|| "unbounded".into(), |value| value.to_string());
    write!(children, "<xs:sequence minOccurs='{minimum}' maxOccurs='{maximum}'><xs:sequence maxOccurs='unbounded'>").unwrap();
    for index in 0..stride {
        write!(children, "<xs:element name='a{index}' type='xs:int'/>").unwrap();
    }
    children.push_str("</xs:sequence></xs:sequence>");
    for _ in 0..blocks {
        for index in 0..stride {
            write!(input, "<a{index}>1</a{index}>").unwrap();
        }
    }
}
