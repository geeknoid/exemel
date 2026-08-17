//! Deterministic structured generators for property and differential tests.
//!
//! `bolero` (and the vendored fuzz corpora) drive tests with an arbitrary byte slice. Feeding those
//! bytes to a parser directly is great for *liveness* (never panic / always terminate) but the
//! overwhelming majority of random bytes are rejected as malformed, so the *happy path* is barely
//! exercised. These generators turn the same byte slice into a **well-formed** XML document (or a
//! syntactically valid `XPath` expression, or a matching schema/instance pair), so one corpus reaches
//! deep into valid-input behavior — round-trips, canonicalization, cross-implementation agreement —
//! that raw bytes never touch.
//!
//! Every generator is a pure function of its seed bytes and always terminates (bounded depth and
//! breadth, with the cursor wrapping over the seed), so a failing case is a reproducible corpus
//! entry.

/// A tiny deterministic cursor over the seed bytes. `next()` wraps around the slice so even a short
/// seed keeps branching, and an empty seed yields a stream of zeros (the simplest document).
struct Driver<'a> {
    bytes: &'a [u8],
    pos: usize,
    elements: usize,
}

impl<'a> Driver<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            pos: 0,
            elements: 0,
        }
    }

    fn next(&mut self) -> u8 {
        if self.bytes.is_empty() {
            return 0;
        }
        let b = self.bytes[self.pos % self.bytes.len()];
        self.pos = self.pos.wrapping_add(1);
        b
    }

    /// A value in `0..n` (0 when `n == 0`).
    fn upto(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            usize::from(self.next()) % n
        }
    }

    fn pick<'b, T>(&mut self, opts: &'b [T]) -> &'b T {
        &opts[self.upto(opts.len())]
    }

    fn flip(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

/// Element names. The generated root binds the `ns:`/`p:` prefixes. Unprefixed names take the
/// nearest default namespace, if any. `ns:a` shares its local name with `a`, and `é` is non-ASCII.
const ELEMENTS: [&str; 8] = ["a", "b", "c", "ns:d", "p:e", "item", "ns:a", "é"];

/// Namespace declarations an element may carry: a default namespace, an `xmlns=""` reset, and a
/// second binding for the root's `p` prefix.
const NAMESPACE_DECLARATIONS: [&str; 3] =
    [r#" xmlns="urn:d""#, r#" xmlns="""#, r#" xmlns:p="urn:q""#];

/// Attribute names, all valid and (per element) de-duplicated by the caller. `xml:*` attributes
/// exercise the reserved namespace; `ns:z` a bound prefix.
const ATTRS: [(&str, &str); 6] = [
    ("x", "1"),
    ("y", "two &amp; three"),
    ("ns:z", "z"),
    ("xml:lang", "en-US"),
    ("xml:space", "preserve"),
    ("xml:base", "urn:b"),
];

/// Structure-neutral and character-data fillers. Each is already well-formed: entity/character
/// references, a CDATA section, whitespace, and empty text. The CR, NEL, and LINE SEPARATOR
/// references produce characters that a serializer must write as references, including after a
/// CDATA section.
const CONTENT: [&str; 11] = [
    "text",
    "a &amp; b &lt; c",
    "&#65;&#x42;&#x263A;",
    "  ",
    "",
    "<![CDATA[<not> & markup]]>",
    "<!-- a comment -->",
    "<?pi some data?>",
    "&#13;",
    "<![CDATA[a]]>&#13;",
    "&#x85;&#x2028;",
];

const MAX_DEPTH: usize = 8;
const MAX_CHILDREN: usize = 4;
const MAX_ATTRS: usize = 3;
/// Keeps reverse-axis and `//` expressions cheap when they run at every element of a document.
const MAX_ELEMENTS: usize = 32;

fn push_element(d: &mut Driver, out: &mut String, depth: usize) {
    d.elements += 1;
    let name = *d.pick(&ELEMENTS);
    out.push('<');
    out.push_str(name);
    if let Some(declaration) = NAMESPACE_DECLARATIONS.get(d.upto(2 * NAMESPACE_DECLARATIONS.len()))
    {
        out.push_str(declaration);
    }
    let want_attrs = d.upto(MAX_ATTRS + 1);
    let mut used: Vec<&str> = Vec::new();
    for _ in 0..want_attrs {
        let (an, av) = *d.pick(&ATTRS);
        if used.contains(&an) {
            continue; // duplicate attributes are not well-formed
        }
        used.push(an);
        out.push(' ');
        out.push_str(an);
        out.push_str("=\"");
        out.push_str(av);
        out.push('"');
    }
    if depth + 1 < MAX_DEPTH && d.flip() {
        out.push('>');
        push_children(d, out, depth + 1);
        out.push_str("</");
        out.push_str(name);
        out.push('>');
    } else {
        out.push_str("/>");
    }
}

fn push_children(d: &mut Driver, out: &mut String, depth: usize) {
    let count = d.upto(MAX_CHILDREN + 1);
    for _ in 0..count {
        // Bias the first choices toward elements so trees have structure, but always allow leaves.
        if depth + 1 < MAX_DEPTH && d.next().is_multiple_of(3) && d.elements < MAX_ELEMENTS {
            push_element(d, out, depth);
        } else {
            #[expect(
                clippy::explicit_auto_deref,
                reason = "the explicit dereference is required by Rust 1.93.1 type inference"
            )]
            out.push_str(*d.pick(&CONTENT));
        }
    }
}

/// Generate a **well-formed** XML document from `seed`.
///
/// The fixed root declares the `ns`/`p` prefixes and an `xml:lang`, so any generated prefixed name
/// or `xml:*` attribute is in scope; the body mixes nested elements, attributes, text, entity and
/// character references, CDATA, comments, and processing instructions. Elements may declare a
/// default namespace, reset it with `xmlns=""`, or bind `p` a second time. The root has at most 32
/// element descendants. The result always parses.
#[must_use]
pub fn xml_document(seed: &[u8]) -> String {
    let mut d = Driver::new(seed);
    let mut out = String::with_capacity(seed.len() * 8 + 64);
    out.push_str(r#"<root xmlns:ns="urn:x" xmlns:p="urn:p" xml:lang="en">"#);
    push_children(&mut d, &mut out, 1);
    out.push_str("</root>");
    out
}

/// Whether to also emit an XML declaration and surrounding misc (comments/PIs) — exercises the
/// prolog/epilog paths. Still always well-formed.
///
/// The declaration selects XML 1.1 for an odd-length seed and XML 1.0 otherwise.
#[must_use]
pub fn xml_document_with_prolog(seed: &[u8]) -> String {
    let body = xml_document(seed);
    let version = if seed.len() % 2 == 1 { "1.1" } else { "1.0" };
    format!("<?xml version=\"{version}\" encoding=\"UTF-8\"?>\n<!-- doc -->\n{body}\n<?epilog x?>")
}

// ---------------------------------------------------------------------------------------------
// XPath 1.0 expression generator
// ---------------------------------------------------------------------------------------------

const AXES: [&str; 10] = [
    "child::",
    "descendant::",
    "self::",
    "descendant-or-self::",
    "following-sibling::",
    "attribute::",
    "namespace::",
    "parent::",
    "ancestor::",
    "preceding::",
];
/// Node tests. The `ns` and `p` prefixes are those of the generated document root; a caller binds
/// them in its `XPath` context so the prefixed tests can match.
const NODETESTS: [&str; 11] = [
    "a", "b", "c", "item", "é", "*", "node()", "text()", "ns:a", "p:e", "ns:*",
];
/// Node tests for the namespace axis, whose node names are the bound prefixes.
const NAMESPACE_NODETESTS: [&str; 5] = ["*", "node()", "ns", "p", "xml"];
const FUNCS0: [&str; 8] = [
    "true()",
    "false()",
    "last()",
    "position()",
    "count(.)",
    "name()",
    "local-name()",
    "namespace-uri()",
];
/// Name functions that also take a node-set argument.
const NAME_FUNCS: [&str; 3] = ["name(", "local-name(", "namespace-uri("];

fn push_step(d: &mut Driver, out: &mut String) {
    let axis = if d.flip() { *d.pick(&AXES) } else { "" };
    out.push_str(axis);
    let tests: &[&str] = if axis == "namespace::" {
        &NAMESPACE_NODETESTS
    } else {
        &NODETESTS
    };
    #[expect(
        clippy::explicit_auto_deref,
        reason = "the explicit dereference is required by Rust 1.93.1 type inference"
    )]
    out.push_str(*d.pick(tests));
    // An optional numeric or existence predicate.
    match d.upto(6) {
        0..=2 => {}
        3 => out.push_str("[1]"),
        4 => out.push_str("[position()>1]"),
        _ => out.push_str("[@x]"),
    }
}

fn push_path(d: &mut Driver, out: &mut String) {
    if d.flip() {
        out.push('/'); // absolute
    }
    let steps = 1 + d.upto(3);
    for i in 0..steps {
        if i > 0 {
            out.push_str(if d.flip() { "/" } else { "//" });
        }
        push_step(d, out);
    }
}

/// Generate a **syntactically valid** `XPath` 1.0 expression from `seed`.
///
/// Produces location paths (absolute or relative, with axes, node tests, and predicates), numeric,
/// boolean and string literals, function calls, and binary operators combining them. Prefixed node
/// tests use the `ns` and `p` prefixes of [`xml_document`]'s root. It is guaranteed to *parse*;
/// whether it selects anything depends on the document and the caller's namespace bindings.
#[must_use]
pub fn xpath_expression(seed: &[u8]) -> String {
    let mut d = Driver::new(seed);
    let mut out = String::new();
    push_expr(&mut d, &mut out, 0);
    out
}

fn push_atom(d: &mut Driver, out: &mut String) {
    match d.upto(8) {
        0 => out.push_str("'lit'"),
        1 => out.push_str("42"),
        2 => out.push_str("3.5"),
        3 => {
            #[expect(
                clippy::explicit_auto_deref,
                reason = "the explicit dereference is required by Rust 1.93.1 type inference"
            )]
            out.push_str(*d.pick(&FUNCS0));
        }
        4 => out.push_str("normalize-space('x')"),
        5 => {
            #[expect(
                clippy::explicit_auto_deref,
                reason = "the explicit dereference is required by Rust 1.93.1 type inference"
            )]
            out.push_str(*d.pick(&NAME_FUNCS));
            push_path(d, out);
            out.push(')');
        }
        _ => push_path(d, out),
    }
}

fn push_expr(d: &mut Driver, out: &mut String, depth: usize) {
    if depth < 3 && d.upto(3) == 0 {
        push_expr(d, out, depth + 1);
        #[expect(
            clippy::explicit_auto_deref,
            reason = "the explicit dereference is required by Rust 1.93.1 type inference"
        )]
        out.push_str(*d.pick(&[" + ", " | ", " = ", " and ", " or ", " < ", " * "]));
    }
    push_atom(d, out);
}

#[derive(Clone, Copy)]
enum BuiltinType {
    String,
    Integer,
    Boolean,
    Decimal,
    Date,
    Double,
    AnyUri,
}

impl BuiltinType {
    const ALL: [Self; 7] = [
        Self::String,
        Self::Integer,
        Self::Boolean,
        Self::Decimal,
        Self::Date,
        Self::Double,
        Self::AnyUri,
    ];

    const fn xsd_name(self) -> &'static str {
        match self {
            Self::String => "xs:string",
            Self::Integer => "xs:integer",
            Self::Boolean => "xs:boolean",
            Self::Decimal => "xs:decimal",
            Self::Date => "xs:date",
            Self::Double => "xs:double",
            Self::AnyUri => "xs:anyURI",
        }
    }
}

/// A valid schema and a matching valid instance, parameterized by `seed`.
///
/// The schema uses a scalar root or a bounded sequence with a required attribute.
/// Values, types, and occurrence bounds vary with the seed.
#[must_use]
pub fn schema_and_valid_instance(seed: &[u8]) -> (String, String) {
    let mut d = Driver::new(seed);
    let ty = *d.pick(&BuiltinType::ALL);
    let ty_name = ty.xsd_name();
    if d.flip() {
        let count = d.upto(9);
        let min = d.upto(count + 1);
        let max = count + d.upto(5);
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="doc"><xs:complexType><xs:sequence><xs:element name="item" type="{ty_name}" minOccurs="{min}" maxOccurs="{max}"/></xs:sequence><xs:attribute name="flag" type="xs:boolean" use="required"/></xs:complexType></xs:element></xs:schema>"#
        );
        let mut instance = String::from(r#"<doc flag="true">"#);
        for _ in 0..count {
            instance.push_str("<item>");
            instance.push_str(&atomic_value(&mut d, ty));
            instance.push_str("</item>");
        }
        instance.push_str("</doc>");
        (schema, instance)
    } else {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="doc" type="{ty_name}"/></xs:schema>"#
        );
        let instance = format!("<doc>{}</doc>", atomic_value(&mut d, ty));
        (schema, instance)
    }
}

fn atomic_value(d: &mut Driver<'_>, ty: BuiltinType) -> String {
    let number = i32::from(d.next()) - 128;
    match ty {
        BuiltinType::String => format!("value {number} &amp; text"),
        BuiltinType::Integer => number.to_string(),
        BuiltinType::Boolean => d.pick(&["true", "false", "0", "1"]).to_string(),
        BuiltinType::Decimal => format!("{number}.{:02}", d.upto(100)),
        BuiltinType::Date => format!(
            "{}-{:02}-{:02}",
            2000 + d.upto(100),
            1 + d.upto(12),
            1 + d.upto(28)
        ),
        BuiltinType::Double => format!("{number}e{}", d.upto(7)),
        BuiltinType::AnyUri => format!("urn:generated:{number}"),
    }
}

#[cfg(test)]
mod tests {
    use super::Driver;

    /// `upto(0)` is a defensive guard (no generator calls it, but it prevents a modulo-by-zero).
    #[test]
    fn driver_upto_zero_is_guarded() {
        let mut d = Driver::new(&[7, 8, 9]);
        assert_eq!(d.upto(0), 0);
        assert!(d.upto(4) < 4);
    }
}
