/// How the whitespace characters (`\t`, `\n`, `\r`) are escaped when they are escaped at all.
///
/// See [`EscapeConfig::XML_ATTR`](super::EscapeConfig::XML_ATTR) and the
/// [attribute escaping example](super::EscapeConfig).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WsEscape {
    /// Never escape whitespace (emit `\t`/`\n`/`\r` literally).
    #[cfg_attr(
        all(
            not(any(feature = "xslt", feature = "internal-bench", test)),
            any(feature = "c14n", feature = "dsig")
        ),
        expect(dead_code, reason = "literal whitespace is used by XSLT output")
    )]
    None,
    /// Decimal character references: `&#9;`, `&#10;`, `&#13;` (the plain serializers).
    Decimal,
    /// Hexadecimal character references: `&#x9;`, `&#xA;`, `&#xD;` (Canonical XML).
    #[cfg_attr(
        all(
            not(any(feature = "c14n", feature = "internal-bench", test)),
            feature = "xslt"
        ),
        expect(
            dead_code,
            reason = "hexadecimal references are used by Canonical XML output"
        )
    )]
    Hex,
}

impl WsEscape {
    pub(super) const fn tab(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Decimal => Some("&#9;"),
            Self::Hex => Some("&#x9;"),
        }
    }

    pub(super) const fn newline(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Decimal => Some("&#10;"),
            Self::Hex => Some("&#xA;"),
        }
    }

    pub(super) const fn carriage_return(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Decimal => Some("&#13;"),
            Self::Hex => Some("&#xD;"),
        }
    }
}
