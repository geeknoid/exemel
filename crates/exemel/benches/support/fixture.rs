use std::fmt;

pub(crate) fn indexed(
    count: usize,
    mut emit: impl FnMut(&mut String, usize) -> fmt::Result,
) -> String {
    let mut text = String::new();
    for index in 0..count {
        emit(&mut text, index).expect("writing to a String cannot fail");
    }
    text
}
