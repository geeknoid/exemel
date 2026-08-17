//! `XPath` results and conversions between result types.

use crate::dom::NodeSource;
use crate::dom::{Navigator, NodeHandle};
use crate::float_math::Float;
use alloc::borrow::Cow;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::write;

/// The result of an `XPath` expression, or a value that your application gives to one.
///
/// [`XPath::evaluate`](crate::xpath::XPath::evaluate) returns a `Value`. You also create values
/// to bind variables with [`Context::with_variable`](crate::xpath::Context::with_variable) and to
/// return from custom functions. `XPath` 1.0 has four types: node-set, boolean, number, and string.
/// The other two variants support extensions. [`Value::Seq`] holds a sequence (an ordered list of
/// items), and [`Value::Rtf`] holds an XSLT result-tree fragment.
///
/// Use [`Value::to_boolean`], [`Value::to_number`], and [`Value::to_string_value`] to convert a
/// value with the `XPath` 1.0 rules. The number and string conversions need the navigator that
/// contains the nodes, because a node-set converts through the string value of its first node.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xpath::{Value, XPath};
///
/// let doc = Document::parse(StringEventReader::from_str("<r><item>42</item></r>"))?;
/// let root = doc.root().as_node();
///
/// let text = XPath::compile("string(/r/item)")?.evaluate(root)?;
/// assert_eq!(text, Value::Str("42".into()));
///
/// let nodes = XPath::compile("/r/item")?.evaluate(root)?;
/// match &nodes {
///     Value::Nodes(handles) => assert_eq!(handles.len(), 1),
///     other => return Err(format!("expected a node-set, got {other:?}").into()),
/// }
/// assert_eq!(nodes.to_number(&doc), 42.0);
/// assert!(nodes.to_boolean());
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A node-set: node handles in document order, with no duplicates.
    ///
    /// If you create a node-set for a variable or a custom function, keep this order. The handles must
    /// belong to the navigator that you evaluate against. A value does not own its nodes, and it does
    /// not keep the navigator alive.
    Nodes(Vec<NodeHandle>),
    /// A boolean.
    Bool(bool),
    /// A number, stored as an IEEE 754 double.
    Num(f64),
    /// A string.
    Str(String),
    /// A sequence that comes from an extension such as `(a, b)` or `1 to 3`.
    ///
    /// Evaluation flattens nested sequences and node-sets. If you create a sequence, give a flat list.
    /// This variant does not mean that the library supports all of `XPath` 2.0.
    Seq(Vec<Self>),
    /// An XSLT result-tree fragment, with its string value and an optional root node.
    ///
    /// A result-tree fragment is XML content that an XSLT variable or template creates. Use the
    /// `node-set()` function to read its root as a node-set. Its boolean value is always `true`, as
    /// XSLT 1.0 section 11.1 specifies. The other conversions use the string value.
    Rtf(String, Option<NodeHandle>),
}

impl Value {
    pub(super) fn validate_source(&self, doc: &(impl Navigator + ?Sized)) -> crate::Result<()> {
        self.visit_values(|value| {
            match value {
                Self::Nodes(nodes) => doc.storage_validate_handles(nodes)?,
                Self::Rtf(_, Some(root)) => {
                    doc.storage_resolve(*root)?;
                }
                _ => {}
            }
            Ok(())
        })
    }

    pub(super) fn visit_values(
        &self,
        mut visit: impl FnMut(&Self) -> crate::Result<()>,
    ) -> crate::Result<()> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "For a nonsequence, bypassing the early visit(self) enters the loop, invokes visit on that same value once, finds no pending sequence iterators and returns Ok. A callback error still escapes through the same ?; sequence traversal is unchanged.")]
        !matches!(self, Self::Seq(_)) {
            return visit(self);
        }
        let mut pending = Vec::new();
        let mut current = self;
        loop {
            visit(current)?;
            if let Self::Seq(items) = current
                && let Some((first, rest)) = items.split_first()
            {
                pending.push(rest.iter());
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "A nested sequence must descend to its first value.")]
                current = first;
                continue;
            }
            loop {
                let Some(items) = pending.last_mut() else {
                    return Ok(());
                };
                if let Some(next) = items.next() {
                    current = next;
                    break;
                }
                // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Exhausted sequence iterators must be removed from the pending stack.")]
                pending.pop();
            }
        }
    }

    pub(super) fn into_nodes(self) -> crate::Result<Vec<NodeHandle>> {
        let kind = match self {
            Self::Nodes(nodes) => return Ok(nodes),
            Self::Bool(_) => "boolean",
            Self::Num(_) => "number",
            Self::Str(_) => "string",
            Self::Seq(_) => "sequence",
            Self::Rtf(..) => "result-tree fragment",
        };
        Err(crate::Error::well_formedness(crate::Position::START)
            .with_context(format!("expected XPath node-set, got {kind}")))
    }

    /// Converts the value to a boolean with the `XPath` 1.0 rules.
    ///
    /// These values are false: an empty node-set, an empty string, `false`, 0, and `NaN`. All other
    /// values are true, and a result-tree fragment is always true. A sequence uses the boolean value
    /// of its first item, and an empty sequence is false. This method does not return the `XPath` 2.0
    /// error for a sequence of many items.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::xpath::Value;
    ///
    /// assert!(!Value::Nodes(Vec::new()).to_boolean());
    /// assert!(!Value::Str(String::new()).to_boolean());
    /// assert!(!Value::Num(f64::NAN).to_boolean());
    /// assert!(Value::Str("false".into()).to_boolean());
    /// assert!(Value::Rtf(String::new(), None).to_boolean());
    /// assert!(!Value::Seq(Vec::new()).to_boolean());
    /// ```
    #[must_use]
    pub fn to_boolean(&self) -> bool {
        match self {
            Self::Nodes(v) => !v.is_empty(),
            Self::Bool(b) => *b,
            Self::Num(n) => *n != 0.0 && !n.is_nan(),
            Self::Str(s) => !s.is_empty(),
            // XPath 2.0 effective boolean value: an empty sequence is false; a single-item sequence
            // takes that item's effective boolean value (a multi-item sequence of non-nodes is an
            // error in the spec, but we fall back to the first item's value leniently).
            Self::Seq(items) => items.first().is_some_and(Self::to_boolean),
            Self::Rtf(..) => true,
        }
    }

    /// Converts the value to a number with the `XPath` 1.0 rules.
    ///
    /// A node-set uses the string value of its first node, and a sequence uses its first item. The
    /// result is `NaN`, not an error, for an empty node-set, an empty sequence, and a string that is
    /// not an `XPath` number. An `XPath` number has an optional `-`, digits, and an optional decimal
    /// point. So `"1e3"`, `"+1"`, and `"Infinity"` give `NaN`. The nodes must belong to `doc`.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::{Value, XPath};
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<r><n> -2.5 </n></r>"))?;
    /// let nodes = XPath::compile("/r/n")?.evaluate(doc.root().as_node())?;
    ///
    /// assert_eq!(nodes.to_number(&doc), -2.5);
    /// assert_eq!(Value::Bool(true).to_number(&doc), 1.0);
    /// assert!(Value::Str("1e3".into()).to_number(&doc).is_nan());
    /// assert!(Value::Nodes(Vec::new()).to_number(&doc).is_nan());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn to_number(&self, doc: &(impl Navigator + ?Sized)) -> f64 {
        match self {
            Self::Num(n) => *n,
            Self::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Str(s) | Self::Rtf(s, _) => string_to_number(s),
            Self::Nodes(v) => {
                // Coerce the node-set's string-value without cloning the whole `Value`/`Vec`:
                // per XPath, a node-set's string-value is that of its first node in document order.
                let s = v
                    .first()
                    .map(|&n| crate::dom::NodeRef::new(doc, n).string_value())
                    .unwrap_or_default();
                string_to_number(&s)
            }
            Self::Seq(items) => items.first().map_or(f64::NAN, |v| v.to_number(doc)),
        }
    }

    /// Converts the value to a string with the `XPath` 1.0 rules, and consumes the value.
    ///
    /// A node-set uses the string value of its first node, and a sequence uses its first item. An
    /// empty node-set or sequence gives an empty string. A number with no fraction prints without a
    /// decimal point, such as `"3"`. Zero prints as `"0"`, and the other special numbers print as
    /// `"NaN"`, `"Infinity"`, and `"-Infinity"`. The nodes must belong to `doc`.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::{Value, XPath};
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<r><n>a</n><n>b</n></r>"))?;
    /// let nodes = XPath::compile("/r/n")?.evaluate(doc.root().as_node())?;
    ///
    /// assert_eq!(nodes.into_string(&doc), "a");
    /// assert_eq!(Value::Num(3.0).into_string(&doc), "3");
    /// assert_eq!(Value::Num(-0.0).into_string(&doc), "0");
    /// assert_eq!(Value::Num(f64::INFINITY).into_string(&doc), "Infinity");
    /// assert_eq!(Value::Bool(false).into_string(&doc), "false");
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn into_string(self, doc: &(impl Navigator + ?Sized)) -> String {
        match self {
            Self::Str(s) | Self::Rtf(s, _) => s,
            Self::Bool(b) => String::from(if b { "true" } else { "false" }),
            Self::Num(n) => format_number(n),
            Self::Nodes(v) => v
                .first()
                .map(|&n| crate::dom::NodeRef::new(doc, n).string_value().into_owned())
                .unwrap_or_default(),
            Self::Seq(items) => items
                .into_iter()
                .next()
                .map(|v| v.into_string(doc))
                .unwrap_or_default(),
        }
    }

    /// Borrow the string value when it is already stored by this value or the source document.
    fn to_string_cow<'a>(&'a self, doc: &'a (impl Navigator + ?Sized)) -> Cow<'a, str> {
        match self {
            Self::Str(s) | Self::Rtf(s, _) => Cow::Borrowed(s),
            Self::Bool(b) => Cow::Borrowed(if *b { "true" } else { "false" }),
            Self::Num(n) => Cow::Owned(format_number(*n)),
            Self::Nodes(v) => v.first().map_or(Cow::Borrowed(""), |&n| {
                crate::dom::NodeRef::new(doc, n).string_value()
            }),
            Self::Seq(items) => items
                .first()
                .map_or(Cow::Borrowed(""), |v| v.to_string_cow(doc)),
        }
    }

    /// Converts the value to a string with the `XPath` 1.0 rules, and keeps the value.
    ///
    /// This method uses the same rules as [`Value::into_string`].
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::XPath;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<r><n>a</n></r>"))?;
    /// let nodes = XPath::compile("/r/n")?.evaluate(doc.root().as_node())?;
    ///
    /// assert_eq!(nodes.to_string_value(&doc), "a");
    /// assert!(nodes.to_boolean());
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub fn to_string_value(&self, doc: &(impl Navigator + ?Sized)) -> String {
        self.to_string_cow(doc).into_owned()
    }
}

/// Parse a string to an `XPath` number (`NaN` on failure).
///
/// Follows the `XPath` 1.0 `number()` conversion grammar: optional whitespace, an optional
/// minus sign, a `Number` (`Digits ('.' Digits?)? | '.' Digits`), then optional whitespace.
/// Unlike Rust's `f64` parser this rejects exponents (`1e2`), a leading `+`, and the
/// `Infinity`/`NaN` spellings, all of which must yield `NaN` under `XPath` 1.0.
#[must_use]
pub(crate) fn string_to_number(s: impl AsRef<str>) -> f64 {
    let s = s.as_ref();
    // XPath whitespace is exactly `S` (space, tab, CR, LF), narrower than Unicode.
    let t = s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
    let (negative, body) = t.strip_prefix('-').map_or((false, t), |body| (true, body));
    // Nineteen digits always fit a `u64`, and converting it rounds to nearest-even exactly as the
    // decimal parser does, so a plain integer skips the general parser.
    if
    // #[gamma::skip(cond.always_false, literal.int_decrement, literal.int_to_zero, literal.int_to_one, relational.le_to_lt, tag = "equivalent", reason = "Reducing or disabling the bounded plain-integer fast path sends the same valid decimal to Rust's correctly rounded float parser.")]
    !body.is_empty() && body.len() <= 19 && body.bytes().all(|b| b.is_ascii_digit()) {
        let value =
            body.bytes()
                .fold(0u64, |value, digit| value * 10 + u64::from(digit - b'0')) as f64;
        return if negative { -value } else { value };
    }
    if !is_xpath_number(body) {
        return
            // #[gamma::skip(expr.increment, expr.decrement, tag = "equivalent", reason = "Adding or subtracting one from this canonical quiet NaN still returns NaN for an invalid XPath number.")]
            f64::NAN;
    }
    // The body matches the `Number` production, so it is a plain decimal that Rust's parser
    // accepts; the fallback keeps this total.
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// Whether `s` matches the `XPath` 1.0 `Number` production:
/// `Digits ('.' Digits?)? | '.' Digits`, where `Digits` is one or more ASCII digits.
fn is_xpath_number(s: &str) -> bool {
    // Split on the first dot; a second dot stays in `frac` and fails the digit check.
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    // At least one digit must be present (rejects "" and a lone ".").
    (
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Removing only the at-least-one-digit guard admits the empty string and lone dot to Rust decimal parsing. Both parses fail and unwrap_or returns NaN, exactly the existing invalid-XPath-number result. Integer/fraction digit checks and all nonempty numeric forms are unchanged.")]
        (!int.is_empty() || !frac.is_empty()) && int.bytes().all(|b| b.is_ascii_digit())
    ) && frac.bytes().all(|b| b.is_ascii_digit())
}

/// Format a number as an `XPath` string.
#[must_use]
fn format_number(n: f64) -> String {
    number_text(n, &mut itoa::Buffer::new()).into_owned()
}

/// The `XPath` 1.0 string form of `n`. Integer digits are formatted into `integer`, so only
/// fractional and very large numbers allocate.
pub(crate) fn number_text(n: f64, integer: &mut itoa::Buffer) -> Cow<'_, str> {
    // Every integer up to 2^53 is its own shortest round-trip form, so integer formatting prints
    // the same digits as `Display`. Beyond 2^53 the shortest form can end in zeros that differ
    // from the exact integer.
    const MAX_EXACT: f64 = 9_007_199_254_740_992.0;
    if n.is_infinite() {
        return Cow::Borrowed(if n.is_sign_positive() {
            "Infinity"
        } else {
            "-Infinity"
        });
    }
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "This changes only admission to the integer-buffer formatting path. Within the exact-integer range the fallback f64 Display produces the same digits (including 0 for either signed zero). Applying +/-1 inside trunc cannot admit a genuinely fractional n because trunc returns an integer, so it only disables some identical-output integer fast paths. Neither path is work-metered here.")]
    n == 0.0 {
        return Cow::Borrowed("0");
    }
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "This changes only admission to the integer-buffer formatting path. Within the exact-integer range the fallback f64 Display produces the same digits (including 0 for either signed zero). Applying +/-1 inside trunc cannot admit a genuinely fractional n because trunc returns an integer, so it only disables some identical-output integer fast paths. Neither path is work-metered here.")]

    // #[gamma::skip(relational.le_to_lt, tag = "equivalent", reason = "This changes only admission to the integer-buffer formatting path. Within the exact-integer range the fallback f64 Display produces the same digits (including 0 for either signed zero). Applying +/-1 inside trunc cannot admit a genuinely fractional n because trunc returns an integer, so it only disables some identical-output integer fast paths. Neither path is work-metered here.")]
    n.abs() <= MAX_EXACT
        && Float::trunc(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "This changes only admission to the integer-buffer formatting path. Within the exact-integer range the fallback f64 Display produces the same digits (including 0 for either signed zero). Applying +/-1 inside trunc cannot admit a genuinely fractional n because trunc returns an integer, so it only disables some identical-output integer fast paths. Neither path is work-metered here.")]

            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "This changes only admission to the integer-buffer formatting path. Within the exact-integer range the fallback f64 Display produces the same digits (including 0 for either signed zero). Applying +/-1 inside trunc cannot admit a genuinely fractional n because trunc returns an integer, so it only disables some identical-output integer fast paths. Neither path is work-metered here.")]
            n,
        ) == n
    {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the value is an integer inside the exact range, so the cast is lossless"
        )]
        return Cow::Borrowed(integer.format(n as i64));
    }
    // Rust's `Display` for `f64` renders integer-valued and fractional numbers without a decimal
    // point or scientific notation exactly as the XPath 1.0 string production requires.
    let mut s = String::new();
    let _ = write(&mut s, format_args!("{n}"));
    Cow::Owned(s)
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(
        clippy::redundant_clone,
        reason = "the clone makes the consuming conversion contract explicit in this mutation regression"
    )]

    use crate::dom::Document;
    use alloc::borrow::Cow;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;

    use super::{Value, format_number, string_to_number};
    use crate::stream::adapters::StringEventReader;

    #[test]
    fn interrupted_campaign_nested_value_visitation_preserves_siblings_and_errors() {
        let value = Value::Seq(vec![
            Value::Num(1.0),
            Value::Seq(vec![
                Value::Seq(Vec::new()),
                Value::Num(2.0),
                Value::Seq(vec![Value::Num(3.0)]),
            ]),
            Value::Num(4.0),
        ]);
        let mut numbers = Vec::new();
        let mut sequences = 0;
        value
            .visit_values(|value| {
                match value {
                    Value::Num(number) => numbers.push(*number),
                    Value::Seq(_) => sequences += 1,
                    _ => unreachable!("unexpected fixture value"),
                }
                Ok(())
            })
            .expect("visit");
        assert_eq!(numbers, [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(sequences, 4);
        numbers.clear();
        let error = value
            .visit_values(|value| {
                if let Value::Num(number) = value {
                    numbers.push(*number);
                    if *number == 2.0 {
                        return Err(crate::Error::resource_limit(crate::Position::START)
                            .with_context("stop at second leaf"));
                    }
                }
                Ok(())
            })
            .expect_err("visitor error must escape");
        assert_eq!(numbers, [1.0, 2.0]);
        assert_eq!(error.context(), Some("stop at second leaf"));
    }

    #[test]
    fn interrupted_campaign_number_grammar_rejects_empty_and_nondigit_fractions() {
        for text in [
            "", ".", "-", "-.", "1.x", ".x", "1.2.3", "1e2", "1.e2", ".5e2", "+1",
        ] {
            assert!(string_to_number(text).is_nan(), "{text}");
        }
        for (text, expected) in [(".5", 0.5), ("1.", 1.0), ("-0.25", -0.25)] {
            assert_eq!(string_to_number(text), expected, "{text}");
        }
        for (number, expected) in [
            (0.0, "0"),
            (-0.0, "0"),
            (9_007_199_254_740_992.0, "9007199254740992"),
            (-9_007_199_254_740_992.0, "-9007199254740992"),
        ] {
            assert_eq!(format_number(number), expected);
        }
    }

    #[test]
    fn xpath_number_conversion_uses_xpath_syntax() {
        assert_eq!(string_to_number("  -12.5  "), -12.5);
        assert!(string_to_number("1e3").is_nan());
        assert!((string_to_number(String::from("  -12.5  ")) + 12.5).abs() < f64::EPSILON);
    }

    #[test]
    fn integer_conversion_matches_the_decimal_parser() {
        for text in [
            "0",
            "-0",
            "\t42\n",
            "-907",
            "9007199254740993",
            "9999999999999999999",
            "18446744073709551616",
            "123456789012345678901234567890",
        ] {
            let expected = text.trim().parse::<f64>().expect("decimal integer");
            let actual = string_to_number(text);
            assert_eq!(actual.to_bits(), expected.to_bits(), "{text:?}");
        }
        assert!(string_to_number("").is_nan());
        assert!(string_to_number("-").is_nan());
        assert!(string_to_number("1-").is_nan());
    }

    #[test]
    fn sequence_and_node_set_coercions_use_the_first_item() {
        let doc = Document::parse(StringEventReader::from_str("<r><n>2</n><n>9</n></r>"))
            .expect("valid document");
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("root");
        let nodes: Vec<_> = doc.cursor_children(root).collect();

        let node_value = Value::Nodes(nodes);
        assert_eq!(node_value.to_number(&doc), 2.0);
        assert_eq!(node_value.to_string_value(&doc), "2");
        assert_eq!(node_value.clone().into_string(&doc), "2");

        let seq = Value::Seq(vec![
            Value::Str(String::from("first")),
            Value::Str(String::from("last")),
        ]);
        assert!(seq.to_boolean());
        assert_eq!(seq.to_string_value(&doc), "first");
        assert_eq!(seq.into_string(&doc), "first");

        assert_eq!(
            Value::Seq(vec![Value::Num(3.0), Value::Num(8.0)]).to_number(&doc),
            3.0
        );
        assert!(!Value::Seq(vec![Value::Bool(false), Value::Bool(true)]).to_boolean());
    }

    #[test]
    fn special_values() {
        assert_eq!(format_number(f64::NAN), "NaN");
        assert_eq!(format_number(f64::INFINITY), "Infinity");
        assert_eq!(format_number(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(format_number(0.0), "0");
        assert_eq!(format_number(-0.0), "0");
    }

    #[test]
    fn integers_and_fractions() {
        assert_eq!(format_number(5.0), "5");
        assert_eq!(format_number(-5.0), "-5");
        assert_eq!(format_number(1234.5), "1234.5");
        assert_eq!(format_number(0.25), "0.25");
    }

    #[test]
    fn large_integer_values_are_not_truncated_to_i64() {
        // Beyond i64::MAX: an `n as i64` fast-path would saturate; `Display` must not.
        assert_eq!(format_number(1e19), "10000000000000000000");
        assert_eq!(format_number(-1e19), "-10000000000000000000");
        assert_eq!(format_number(1e14), "100000000000000");
    }

    #[test]
    fn integer_formatting_stops_at_the_last_exact_integer() {
        assert_eq!(format_number(9_007_199_254_740_992.0), "9007199254740992");
        assert_eq!(format_number(-9_007_199_254_740_992.0), "-9007199254740992");
        assert_eq!(format_number(9_007_199_254_740_994.0), "9007199254740994");
        assert_eq!(format_number(-1.0), "-1");
        assert_eq!(format_number(2.5), "2.5");
        assert_eq!(format_number(-0.5), "-0.5");
        // The shortest round-trip form of 2^63 - 1024 ends in zeros that integer formatting
        // would not print.
        assert_eq!(
            format_number(9_223_372_036_854_774_784.0),
            "9223372036854775000"
        );
    }

    #[test]
    fn string_cow_borrows_stored_strings_and_attribute_values() {
        let stored = Value::Str(String::from("stored"));
        assert!(matches!(
            stored.to_string_cow(&Document::new().expect("document identity")),
            Cow::Borrowed("stored")
        ));

        let doc = Document::parse(StringEventReader::from_str(r#"<r value="borrowed"/>"#))
            .expect("valid document");
        let element = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .expect("document element");
        let attribute = doc
            .cursor_attributes(element)
            .next()
            .expect("value attribute");
        let nodes = Value::Nodes(vec![attribute]);
        assert!(matches!(
            nodes.to_string_cow(&doc),
            Cow::Borrowed("borrowed")
        ));
    }
}
