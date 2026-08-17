use core::fmt;

/// A location in the input: a line, a column, and a byte offset.
///
/// Lines and columns start at 1. The column counts Unicode scalar values (Rust `char` values),
/// not bytes. The byte offset counts bytes from the start of the input and starts at 0. Every
/// [`Error`](crate::Error) carries a position, and readers report the position of each failure.
///
/// The display output is `line L, column C`. The debug output is `L:C (byte B)`. Positions
/// sort by byte offset first, then by line and column. The default value is [`Position::START`].
///
/// # Examples
///
/// ```
/// use exemel::Position;
///
/// let position = Position::new(10, 2, 4);
/// assert_eq!(position.to_string(), "line 2, column 4");
/// assert_eq!(format!("{position:?}"), "2:4 (byte 10)");
/// assert_eq!(position.byte_offset, 10);
/// assert!(Position::START < position);
/// assert_eq!(Position::default(), Position::START);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Position {
    /// The number of bytes from the start of the input to this position, starting at 0.
    pub byte_offset: usize,
    /// The line number, starting at 1.
    pub line: u32,
    /// The column number, starting at 1 and counted in Unicode scalar values.
    pub column: u32,
}

impl Position {
    /// The position at the start of an input: byte 0, line 1, column 1.
    pub const START: Self = Self {
        byte_offset: 0,
        line: 1,
        column: 1,
    };

    /// Creates a position from a byte offset, a line, and a column.
    #[must_use]
    pub const fn new(byte_offset: usize, line: u32, column: u32) -> Self {
        Self {
            byte_offset,
            line,
            column,
        }
    }
}

impl Default for Position {
    fn default() -> Self {
        Self::START
    }
}

impl fmt::Debug for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{} (byte {})",
            self.line, self.column, self.byte_offset
        )
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column)
    }
}
