/// Build a balanced XML tree with attributes, text, comments, and processing instructions.
pub(super) fn build_well_formed(bytes: &[u8]) -> String {
    const NAMES: [&str; 5] = ["a", "b", "c", "ns:d", "e"];
    const ATTRS: [&str; 4] = ["", " x=\"1\"", " x=\"1\" y=\"2\"", " ns:z=\"3\""];
    let mut s = String::from("<root xmlns:ns=\"urn:x\">");
    let mut stack: Vec<&str> = vec!["root"];
    for &b in bytes {
        match b % 5 {
            0 if stack.len() < 40 => {
                let n = NAMES[(usize::from(b) / 5) % NAMES.len()];
                let a = ATTRS[(usize::from(b) / 5) % ATTRS.len()];
                s.push('<');
                s.push_str(n);
                s.push_str(a);
                s.push('>');
                stack.push(n);
            }
            1 if stack.len() > 1 => {
                let n = stack.pop().unwrap();
                s.push_str("</");
                s.push_str(n);
                s.push('>');
            }
            2 => s.push_str("text"),
            3 => s.push_str("<!-- c -->"),
            _ => s.push_str("<?pi d?>"),
        }
    }
    while let Some(n) = stack.pop() {
        s.push_str("</");
        s.push_str(n);
        s.push('>');
    }
    s
}
