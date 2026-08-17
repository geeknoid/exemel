#![expect(clippy::unwrap_used, reason = "test assertions")]

use core::fmt::{self, Write as _};

struct LimitedDestination {
    remaining: usize,
    output: String,
}

impl fmt::Write for LimitedDestination {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.remaining = self.remaining.checked_sub(s.len()).ok_or(fmt::Error)?;
        self.output.push_str(s);
        Ok(())
    }
}

#[track_caller]
pub(crate) fn assert_display_preserves_destination_failure(value: &impl fmt::Display) {
    let expected = value.to_string();
    assert_ne!(expected, "");
    for remaining in 0..expected.len() {
        let mut destination = LimitedDestination {
            remaining,
            output: String::new(),
        };
        assert_eq!(write!(&mut destination, "{value}"), Err(fmt::Error));
        assert!(expected.starts_with(&destination.output));
    }
    let mut destination = LimitedDestination {
        remaining: expected.len(),
        output: String::new(),
    };
    write!(&mut destination, "{value}").unwrap();
    assert_eq!(destination.output, expected);
}
