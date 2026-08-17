//! The built-in functions the evaluator implements.

/// A built-in function, resolved from its name once when the expression is compiled.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CoreFn {
    Abs,
    Avg,
    Boolean,
    Ceiling,
    Concat,
    Contains,
    Count,
    CurrentDate,
    CurrentDateTime,
    CurrentTime,
    Data,
    DistinctValues,
    Empty,
    EndsWith,
    Exists,
    False,
    Floor,
    Id,
    InScopePrefixes,
    Lang,
    Last,
    LocalName,
    LowerCase,
    Max,
    Min,
    Name,
    NamespaceUri,
    NormalizeSpace,
    Not,
    Number,
    Position,
    Round,
    StartsWith,
    String,
    StringJoin,
    StringLength,
    Substring,
    SubstringAfter,
    SubstringBefore,
    Sum,
    Translate,
    True,
    UpperCase,
}

impl CoreFn {
    /// The built-in function called `name`, if there is one.
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "abs" => Self::Abs,
            "avg" => Self::Avg,
            "boolean" => Self::Boolean,
            "ceiling" => Self::Ceiling,
            "concat" => Self::Concat,
            "contains" => Self::Contains,
            "count" => Self::Count,
            "current-date" => Self::CurrentDate,
            "current-dateTime" => Self::CurrentDateTime,
            "current-time" => Self::CurrentTime,
            "data" => Self::Data,
            "distinct-values" => Self::DistinctValues,
            "empty" => Self::Empty,
            "ends-with" => Self::EndsWith,
            "exists" => Self::Exists,
            "false" => Self::False,
            "floor" => Self::Floor,
            "id" => Self::Id,
            "in-scope-prefixes" => Self::InScopePrefixes,
            "lang" => Self::Lang,
            "last" => Self::Last,
            "local-name" => Self::LocalName,
            "lower-case" => Self::LowerCase,
            "max" => Self::Max,
            "min" => Self::Min,
            "name" => Self::Name,
            "namespace-uri" => Self::NamespaceUri,
            "normalize-space" => Self::NormalizeSpace,
            "not" => Self::Not,
            "number" => Self::Number,
            "position" => Self::Position,
            "round" => Self::Round,
            "starts-with" => Self::StartsWith,
            "string" => Self::String,
            "string-join" => Self::StringJoin,
            "string-length" => Self::StringLength,
            "substring" => Self::Substring,
            "substring-after" => Self::SubstringAfter,
            "substring-before" => Self::SubstringBefore,
            "sum" => Self::Sum,
            "translate" => Self::Translate,
            "true" => Self::True,
            "upper-case" => Self::UpperCase,
            _ => return None,
        })
    }

    /// The function's name.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Abs => "abs",
            Self::Avg => "avg",
            Self::Boolean => "boolean",
            Self::Ceiling => "ceiling",
            Self::Concat => "concat",
            Self::Contains => "contains",
            Self::Count => "count",
            Self::CurrentDate => "current-date",
            Self::CurrentDateTime => "current-dateTime",
            Self::CurrentTime => "current-time",
            Self::Data => "data",
            Self::DistinctValues => "distinct-values",
            Self::Empty => "empty",
            Self::EndsWith => "ends-with",
            Self::Exists => "exists",
            Self::False => "false",
            Self::Floor => "floor",
            Self::Id => "id",
            Self::InScopePrefixes => "in-scope-prefixes",
            Self::Lang => "lang",
            Self::Last => "last",
            Self::LocalName => "local-name",
            Self::LowerCase => "lower-case",
            Self::Max => "max",
            Self::Min => "min",
            Self::Name => "name",
            Self::NamespaceUri => "namespace-uri",
            Self::NormalizeSpace => "normalize-space",
            Self::Not => "not",
            Self::Number => "number",
            Self::Position => "position",
            Self::Round => "round",
            Self::StartsWith => "starts-with",
            Self::String => "string",
            Self::StringJoin => "string-join",
            Self::StringLength => "string-length",
            Self::Substring => "substring",
            Self::SubstringAfter => "substring-after",
            Self::SubstringBefore => "substring-before",
            Self::Sum => "sum",
            Self::Translate => "translate",
            Self::True => "true",
            Self::UpperCase => "upper-case",
        }
    }

    /// Whether the function accepts `argc` arguments.
    pub(crate) const fn accepts(self, argc: usize) -> bool {
        match self {
            Self::Last
            | Self::Position
            | Self::True
            | Self::False
            | Self::CurrentDate
            | Self::CurrentDateTime
            | Self::CurrentTime => argc == 0,
            Self::Count
            | Self::Id
            | Self::Lang
            | Self::Boolean
            | Self::Not
            | Self::Sum
            | Self::Floor
            | Self::Ceiling
            | Self::Round
            | Self::Exists
            | Self::Empty
            | Self::Data
            | Self::UpperCase
            | Self::LowerCase
            | Self::Abs
            | Self::Avg
            | Self::Min
            | Self::Max
            | Self::DistinctValues
            | Self::InScopePrefixes => argc == 1,
            Self::LocalName
            | Self::NamespaceUri
            | Self::Name
            | Self::String
            | Self::StringLength
            | Self::NormalizeSpace
            | Self::Number => argc <= 1,
            Self::Concat => argc >= 2,
            Self::StartsWith
            | Self::Contains
            | Self::SubstringBefore
            | Self::SubstringAfter
            | Self::EndsWith => argc == 2,
            Self::Substring => matches!(argc, 2 | 3),
            Self::Translate => argc == 3,
            Self::StringJoin => matches!(argc, 1 | 2),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CoreFn;

    #[test]
    fn every_name_round_trips() {
        let names = [
            "abs",
            "avg",
            "boolean",
            "ceiling",
            "concat",
            "contains",
            "count",
            "current-date",
            "current-dateTime",
            "current-time",
            "data",
            "distinct-values",
            "empty",
            "ends-with",
            "exists",
            "false",
            "floor",
            "id",
            "in-scope-prefixes",
            "lang",
            "last",
            "local-name",
            "lower-case",
            "max",
            "min",
            "name",
            "namespace-uri",
            "normalize-space",
            "not",
            "number",
            "position",
            "round",
            "starts-with",
            "string",
            "string-join",
            "string-length",
            "substring",
            "substring-after",
            "substring-before",
            "sum",
            "translate",
            "true",
            "upper-case",
        ];
        for name in names {
            let function = CoreFn::from_name(name).expect(name);
            assert_eq!(function.name(), name);
        }
        assert_eq!(CoreFn::from_name("xs:string"), None);
        assert_eq!(CoreFn::from_name("year-from-date"), None);
        assert_eq!(CoreFn::from_name("Count"), None);
    }
}
