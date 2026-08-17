use exemel::dom::{Navigator, NodeRef};
use std::fmt::Write as _;

pub(crate) fn canonical_document() -> String {
    let mut xml = String::from("<root>");
    for index in 0..500 {
        write!(xml, "<item id=\"{index}\">value {index}</item>").unwrap();
    }
    xml.push_str("</root>");
    xml
}

pub(crate) fn count_nodes<N: Navigator + ?Sized>(root: NodeRef<'_, N>) -> usize {
    let mut stack = vec![root];
    let mut count = 0;
    while let Some(node) = stack.pop() {
        count += 1;
        let mut child = node.first_child();
        while let Some(next) = child {
            stack.push(next);
            child = next.next_sibling();
        }
    }
    count
}
