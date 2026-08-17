//! Recursive-descent `XPath` 1.0 parser.

use crate::xpath::ast::{Axis, BinOp, Expr, NodeTest, Step, TypeOpKind};
use crate::xpath::tok::{Tok, err, tokenize};
use crate::{Result, local_name};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use compact_str::CompactString;

/// The local part of a possibly-prefixed `QName` (`xs:date` → `date`, `date` → `date`).
fn local_of_qname(name: &str) -> &str {
    local_name(name)
}

fn is_node_type(name: &str) -> bool {
    matches!(name, "node" | "text" | "comment" | "processing-instruction")
}

fn axis_from_name(name: &str) -> Option<Axis> {
    Some(match name {
        "child" => Axis::Child,
        "descendant" => Axis::Descendant,
        "parent" => Axis::Parent,
        "ancestor" => Axis::Ancestor,
        "following-sibling" => Axis::FollowingSibling,
        "preceding-sibling" => Axis::PrecedingSibling,
        "following" => Axis::Following,
        "preceding" => Axis::Preceding,
        "attribute" => Axis::Attribute,
        "namespace" => Axis::Namespace,
        "self" => Axis::SelfAxis,
        "descendant-or-self" => Axis::DescendantOrSelf,
        "ancestor-or-self" => Axis::AncestorOrSelf,
        _ => return None,
    })
}

fn name_test(name: &str) -> NodeTest {
    if name == "*" {
        return NodeTest::Name {
            prefix: None,
            local: None,
        };
    }
    if let Some((p, l)) = name.split_once(':') {
        NodeTest::Name {
            prefix: Some(p.into()),
            local: if l == "*" { None } else { Some(l.into()) },
        }
    } else {
        NodeTest::Name {
            prefix: None,
            local: Some(name.into()),
        }
    }
}

fn simple_name_test(name: &str) -> Option<NodeTest> {
    if name == "*" {
        return Some(NodeTest::Name {
            prefix: None,
            local: None,
        });
    }
    if let Some(colon) = name.as_bytes().iter().position(|&byte| byte == b':') {
        let prefix = &name[..colon];
        let local = &name[colon + 1..];
        if !crate::chars::is_ncname(prefix) {
            return None;
        }
        if local == "*" {
            return Some(NodeTest::Name {
                prefix: Some(prefix.into()),
                local: None,
            });
        }
        if !crate::chars::is_ncname(local) {
            return None;
        }
        Some(NodeTest::Name {
            prefix: Some(prefix.into()),
            local: Some(local.into()),
        })
    } else if crate::chars::is_ncname(name) {
        Some(NodeTest::Name {
            prefix: None,
            local: Some(name.into()),
        })
    } else {
        None
    }
}

fn simple_step(segment: &str, ops: &mut usize) -> Option<Step> {
    let predicate_start = segment
        .as_bytes()
        .iter()
        .position(|&byte| byte == b'[')
        .unwrap_or(segment.len());
    let head = &segment[..predicate_start];
    let predicates = &segment[predicate_start..];
    let (axis, test) = if let Some(name) = head.strip_prefix('@') {
        (Axis::Attribute, simple_name_test(name)?)
    } else if let Some(colon) = head.as_bytes().windows(2).position(|pair| pair == b"::") {
        let axis = &head[..colon];
        let name = &head[colon + 2..];
        (axis_from_name(axis)?, simple_name_test(name)?)
    } else {
        (Axis::Child, simple_name_test(head)?)
    };

    let mut parsed_predicates = Vec::new();
    let mut rest = predicates;
    while !rest.is_empty() {
        let body = rest.strip_prefix("[@")?;
        let close = body.as_bytes().iter().position(|&byte| byte == b']')?;
        let name = &body[..close];
        *ops += 1;
        if *ops > MAX_EXPRESSION_OPERATORS {
            return None;
        }
        parsed_predicates.push(Expr::Path {
            absolute: false,
            steps: vec![Step::new(
                Axis::Attribute,
                simple_name_test(name)?,
                Vec::new(),
            )],
        });
        rest = &body[close + 1..];
    }
    Some(Step::new(axis, test, parsed_predicates))
}

/// Parse the allocation-sensitive common case directly from the input. Any syntax outside a
/// location path with simple name tests and attribute-existence predicates falls back to the full
/// tokenizer and parser.
pub(super) fn parse_simple_location_path(input: &str) -> Option<Expr> {
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Empty input falls through to `cursor == input.len()` and returns the same None.")]
    if input.is_empty() {
        return None;
    }
    let bytes = input.as_bytes();
    let mut cursor = 0;
    let mut absolute = false;
    let mut ops = 0usize;
    let mut raw_steps = 0usize;
    let mut pending_descendant = false;
    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "the private step vector grows on push; initial capacity does not change parsing or the resulting path")]
    let mut steps = Vec::with_capacity(4);
    if input.starts_with("//") {
        absolute = true;
        cursor = 2;
        pending_descendant = true;
        raw_steps = 1;
    } else if input.starts_with('/') {
        absolute = true;
        cursor = 1;
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "disabling the slash-only fast return falls back to the full parser, which produces the same root path")]
        if cursor == input.len() {
            return Some(Expr::Path { absolute, steps });
        }
    }
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "the empty remaining segment fails simple_step and reaches the same full-parser fallback")]
    if cursor == input.len() {
        return None;
    }

    loop {
        let relative_end = bytes[cursor..]
            .iter()
            .position(|&byte| byte == b'/')
            .map_or(input.len(), |offset| cursor + offset);
        let mut step = simple_step(&input[cursor..relative_end], &mut ops)?;
        raw_steps += 1;
        if pending_descendant {
            pending_descendant =
                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "bool::default() is literally false.")]
                false;
            if step.axis == Axis::Child {
                // Attribute-existence predicates keep each node independently of its position, so
                // they move with the collapsed step exactly as in the optimizer's rewrite.
                step.axis = Axis::Descendant;
            } else {
                steps.push(descendant_or_self_step());
            }
        }
        steps.push(step);
        if relative_end == input.len() {
            // #[gamma::skip(loop.break_to_continue, tag = "outofmem", reason = "Continuing at the final path step repeatedly appends that step without advancing the cursor.")]
            break;
        }
        if bytes.get(relative_end + 1) == Some(&b'/') {
            pending_descendant = true;
            raw_steps += 1;
            cursor = relative_end + 2;
        } else {
            cursor = relative_end + 1;
        }
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "a trailing separator still reaches an empty simple_step and the same full-parser rejection")]
        if cursor == input.len() {
            return None;
        }
        // The full parser reports the error for an over-long path.
        if raw_steps >= MAX_PATH_STEPS {
            return None;
        }
    }
    Some(Expr::Path { absolute, steps })
}

struct Parser<'a> {
    toks: Vec<Tok<'a>>,
    pos: usize,
    depth: usize,
    ops: usize,
}

/// Maximum expression nesting depth that the parser accepts.
/// This bounds recursive descent. Evaluation also shares a depth guard across host reentry.
/// A hostile expression such as `((((…))))` or a long run of unary minuses returns an error instead of overflowing the stack.
/// The limit is well below the measured overflow point because recursive descent uses several stack frames per level.
/// It remains safe on small worker-thread stacks but exceeds the nesting of any realistic `XPath` 1.0 expression.
const MAX_PARSE_DEPTH: usize = 64;

/// Maximum number of chained operators, predicates, bindings, and simple-map steps in an expression.
///
/// [`MAX_PARSE_DEPTH`] bounds nesting only.
/// The parser handles left-associative operator loops (`or`/`and`/comparison/`+`/`*`/`|`/type operators) and predicate lists iteratively.
/// They build a left-deep AST whose depth equals the operator count, not the nesting depth.
/// For example, `a|a|a|…` has one nesting level but N AST levels.
/// Every later walk has depth proportional to N, so the operator count needs its own cap.
/// The count spans the whole expression and never resets per chain, so nesting cannot multiply it.
///
/// This limit is far above realistic expressions and far below the measured overflow point of the remaining bounded-depth walks.
/// Handwritten `XPath` rarely exceeds a few dozen operators. Machine-generated predicates rarely exceed a few hundred.
const MAX_EXPRESSION_OPERATORS: usize = 4096;

/// Maximum number of location steps in one path, counting the `descendant-or-self::node()` step that each `//` adds.
///
/// A path's steps live in one flat list, so no walk recurses once per step without a bound of its own.
/// This cap still bounds the length of `./././…` chains that a caller or stylesheet author can supply.
/// It applies per path, so paths in separate operands or predicates do not add up.
const MAX_PATH_STEPS: usize = 4096;

fn path_too_long() -> crate::Error {
    crate::Error::resource_limit(crate::Position::START)
        .with_context("XPath location path has too many steps")
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Tok<'a>> {
        self.toks.get(self.pos)
    }
    fn peek2(&self) -> Option<&Tok<'a>> {
        self.toks.get(self.pos + 1)
    }
    /// Whether a filter/postfix step (a function call, `$var`, literal, number, or `(`) begins at
    /// token offset `off` from the current position.
    /// This detects an `XPath` 2.0 postfix step after a `/` separator.
    fn starts_filter_at(&self, off: usize) -> bool {
        match self.toks.get(self.pos + off) {
            Some(Tok::LParen | Tok::Literal(_) | Tok::Number(_) | Tok::Dollar) => true,
            Some(Tok::Name(n)) => {
                !is_node_type(n) && self.toks.get(self.pos + off + 1) == Some(&Tok::LParen)
            }
            _ => false,
        }
    }
    fn bump(&mut self) -> Option<Tok<'a>> {
        let t = self.toks.get(self.pos).copied();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == Some(t) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, t: &Tok, msg: &str) -> Result<()> {
        if self.eat(t) { Ok(()) } else { Err(err(msg)) }
    }

    fn parse_expr(&mut self) -> Result<Expr> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            return Err(crate::Error::depth_limit_exceeded(crate::Position::START)
                .with_context("XPath expression nested too deeply"));
        }
        let result = self.parse_expr_single();
        self.depth -= 1;
        result
    }

    /// Charge one operator, predicate, binding, or map step against [`MAX_EXPRESSION_OPERATORS`].
    /// Each iteration of a left-associative operator loop and each parsed predicate calls this once.
    /// These constructs deepen the AST without deepening parser recursion.
    fn charge_op(&mut self) -> Result<()> {
        self.ops += 1;
        if self.ops > MAX_EXPRESSION_OPERATORS {
            return Err(crate::Error::resource_limit(crate::Position::START)
                .with_context("XPath expression has too many operators"));
        }
        Ok(())
    }

    /// `XPath` 2.0 `ExprSingle := ForExpr | QuantifiedExpr | IfExpr | OrExpr`.
    /// The leading keywords (`if`/`for`/`some`/`every`) remain ordinary names unless the next token distinguishes them.
    /// That token is `(` for `if` or `$` for the binding keywords.
    /// This leaves `<if>`/`<for>` name tests unchanged.
    fn parse_expr_single(&mut self) -> Result<Expr> {
        if let Some(Tok::Name(n)) = self.peek() {
            match *n {
                "if" if self.peek2() == Some(&Tok::LParen) => return self.parse_if(),
                "for" if self.peek2() == Some(&Tok::Dollar) => return self.parse_flwor(None),
                "some" if self.peek2() == Some(&Tok::Dollar) => {
                    return self.parse_flwor(Some(false));
                }
                "every" if self.peek2() == Some(&Tok::Dollar) => {
                    return self.parse_flwor(Some(true));
                }
                _ => {}
            }
        }
        self.parse_or()
    }

    /// Consume a `Name` token equal to `kw` (an `XPath` 2.0 keyword such as `then`/`in`/`satisfies`).
    fn expect_name(&mut self, kw: &str) -> Result<()> {
        if matches!(self.peek(), Some(Tok::Name(n)) if *n == kw) {
            self.bump();
            Ok(())
        } else {
            Err(err("expected keyword"))
        }
    }

    /// Parse a `$name` variable reference, returning the bare name.
    fn parse_var_name(&mut self) -> Result<CompactString> {
        self.expect(&Tok::Dollar, "expected '$'")?;
        match self.bump() {
            Some(Tok::Name(n)) => Ok(n.into()),
            _ => Err(err("expected variable name after '$'")),
        }
    }

    /// `if ( Expr ) then ExprSingle else ExprSingle`.
    fn parse_if(&mut self) -> Result<Expr> {
        self.bump(); // `if`
        self.expect(&Tok::LParen, "expected '(' after 'if'")?;
        let cond = self.parse_expr()?;
        self.expect(&Tok::RParen, "expected ')'")?;
        self.expect_name("then")?;
        let then = self.parse_expr()?;
        self.expect_name("else")?;
        let els = self.parse_expr()?;
        Ok(Expr::If(Box::new(cond), Box::new(then), Box::new(els)))
    }

    /// A `for`/`some`/`every` binding expression. `quant` is `None` for `for` (using `return`),
    /// `Some(every)` for a quantified expression (using `satisfies`). Multiple comma-separated
    /// bindings are desugared into nested single-binding expressions.
    fn parse_flwor(&mut self, quant: Option<bool>) -> Result<Expr> {
        self.bump(); // `for` / `some` / `every`
        let mut bindings = Vec::new();
        loop {
            self.charge_op()?;
            let var = self.parse_var_name()?;
            self.expect_name("in")?;
            let seq = self.parse_expr()?;
            bindings.push((var, seq));
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        let keyword = if quant.is_some() {
            "satisfies"
        } else {
            "return"
        };
        self.expect_name(keyword)?;
        let mut body = self.parse_expr()?;
        // Fold right so `for $a in A, $b in B return E` nests as `for $a in A return (for $b …)`.
        for (var, seq) in bindings.into_iter().rev() {
            body = match quant {
                Some(every) => Expr::Quantified {
                    every,
                    var,
                    seq: Box::new(seq),
                    test: Box::new(body),
                },
                None => Expr::For {
                    var,
                    seq: Box::new(seq),
                    body: Box::new(body),
                },
            };
        }
        Ok(body)
    }

    fn parse_or(&mut self) -> Result<Expr> {
        let mut left = self.parse_and()?;
        while self.eat(&Tok::Or) {
            self.charge_op()?;
            let right = self.parse_and()?;
            left = Expr::Binary(BinOp::Or, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr> {
        let mut left = self.parse_equality()?;
        while self.eat(&Tok::And) {
            self.charge_op()?;
            let right = self.parse_equality()?;
            left = Expr::Binary(BinOp::And, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<Expr> {
        let mut left = self.parse_relational()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Eq) => BinOp::Eq,
                Some(Tok::Ne) => BinOp::Ne,
                Some(Tok::ValueEq) => BinOp::ValueEq,
                Some(Tok::ValueNe) => BinOp::ValueNe,
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "A non-equality token terminates the operator scan.")]
                _ => break,
            };
            self.bump();
            self.charge_op()?;
            let right = self.parse_relational()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_relational(&mut self) -> Result<Expr> {
        let mut left = self.parse_range()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Lt) => BinOp::Lt,
                Some(Tok::Le) => BinOp::Le,
                Some(Tok::Gt) => BinOp::Gt,
                Some(Tok::Ge) => BinOp::Ge,
                Some(Tok::ValueLt) => BinOp::ValueLt,
                Some(Tok::ValueLe) => BinOp::ValueLe,
                Some(Tok::ValueGt) => BinOp::ValueGt,
                Some(Tok::ValueGe) => BinOp::ValueGe,
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "A non-relational token terminates the operator scan.")]
                _ => break,
            };
            self.bump();
            self.charge_op()?;
            let right = self.parse_range()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// `XPath` 2.0 `RangeExpr := AdditiveExpr ('to' AdditiveExpr)?`.
    fn parse_range(&mut self) -> Result<Expr> {
        let left = self.parse_additive()?;
        if self.eat(&Tok::To) {
            self.charge_op()?;
            let right = self.parse_additive()?;
            Ok(Expr::Range(Box::new(left), Box::new(right)))
        } else {
            Ok(left)
        }
    }

    fn parse_additive(&mut self) -> Result<Expr> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Plus) => BinOp::Add,
                Some(Tok::Minus) => BinOp::Sub,
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "A non-additive token terminates the operator scan.")]
                _ => break,
            };
            self.bump();
            self.charge_op()?;
            let right = self.parse_multiplicative()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Tok::Mul) => BinOp::Mul,
                Some(Tok::Div) => BinOp::Div,
                Some(Tok::Mod) => BinOp::Mod,
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "A non-multiplicative token terminates the operator scan.")]
                _ => break,
            };
            self.bump();
            self.charge_op()?;
            let right = self.parse_unary()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        if self.eat(&Tok::Minus) {
            self.depth += 1;
            if self.depth > MAX_PARSE_DEPTH {
                return Err(crate::Error::depth_limit_exceeded(crate::Position::START)
                    .with_context("XPath expression nested too deeply"));
            }
            let inner = self.parse_unary();
            self.depth -= 1;
            Ok(Expr::Neg(Box::new(inner?)))
        } else {
            self.parse_type_ops()
        }
    }

    /// `XPath` 2.0 type operators (`instance of`, `castable as`, `cast as`, `treat as`), which bind
    /// tighter than the arithmetic/union operators. The keywords are ordinary `Name` tokens, matched
    /// here only in operator position, so 1.0 name tests (`//cast`, `//instance`) are unaffected.
    fn parse_type_ops(&mut self) -> Result<Expr> {
        let mut left = self.parse_union()?;
        loop {
            let kind = match self.peek() {
                Some(Tok::Name(n)) if *n == "instance" && self.peek2_name("of") => {
                    self.bump();
                    self.bump();
                    TypeOpKind::InstanceOf
                }
                Some(Tok::Name(n)) if *n == "castable" && self.peek2_name("as") => {
                    self.bump();
                    self.bump();
                    TypeOpKind::Castable
                }
                Some(Tok::Name(n)) if *n == "cast" && self.peek2_name("as") => {
                    self.bump();
                    self.bump();
                    TypeOpKind::Cast
                }
                Some(Tok::Name(n)) if *n == "treat" && self.peek2_name("as") => {
                    self.bump();
                    self.bump();
                    TypeOpKind::Treat
                }
                _ =>
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "A non-type-operator token is not consumed, so this parser loop must terminate.")]
                {
                    break;
                }
            };
            self.charge_op()?;
            let (type_name, occurrence) = self.parse_sequence_type()?;
            left = Expr::TypeOp {
                kind,
                expr: Box::new(left),
                type_name,
                occurrence,
            };
        }
        Ok(left)
    }

    /// Whether the token after the current one is the name `kw`.
    /// This recognizes two-word `XPath` 2.0 type operators without consuming a token on a mismatch.
    fn peek2_name(&self, kw: &str) -> bool {
        matches!(self.peek2(), Some(Tok::Name(n)) if *n == kw)
    }

    /// Parse a (loose) `XPath` 2.0 ``SequenceType``: an atomic type name or a kind test such as
    /// `attribute(*, xs:T)` / `element(*, xs:T)`, followed by an optional occurrence indicator
    /// (`?`/`*`/`+`). Returns the target type's local name and the occurrence marker. Only the type
    /// local name remains. The assertion subset does not need the finer kind-test structure.
    fn parse_sequence_type(&mut self) -> Result<(CompactString, char)> {
        let Some(Tok::Name(name)) = self.bump() else {
            return Err(err("expected a type name"));
        };
        let mut type_name = local_of_qname(name);
        // A kind test — `attribute(*, xs:T)`, `element(*, xs:T)`, `node()`, `item()`, etc. Keep the
        // *content* type (the second argument) when present, else the kind name itself.
        if self.eat(&Tok::LParen) {
            let mut depth = 1usize;
            let mut last_name = None;
            while depth > 0 {
                let tok = self.bump();
                if
                // #[gamma::skip(cond.always_false, tag = "timeout", reason = "An exhausted token stream cannot reduce kind-test nesting depth and must return an error.")]
                tok.is_none() {
                    return Err(err("unterminated kind test"));
                }
                match tok {
                    Some(Tok::LParen) => depth += 1,
                    Some(Tok::RParen) => depth -= 1,
                    Some(Tok::Name(n)) => last_name = Some(local_of_qname(n)),
                    _ => {}
                }
            }
            if let Some(n) = last_name {
                type_name = n;
            }
        }
        let occurrence = match self.peek() {
            Some(Tok::Mul) => {
                self.bump();
                '*'
            }
            Some(Tok::Plus) => {
                self.bump();
                '+'
            }
            Some(Tok::Question) => {
                self.bump();
                '?'
            }
            _ => ' ',
        };
        Ok((type_name.into(), occurrence))
    }

    fn parse_union(&mut self) -> Result<Expr> {
        let mut left = self.parse_path()?;
        while self.eat(&Tok::Pipe) {
            self.charge_op()?;
            let right = self.parse_path()?;
            left = Expr::Union(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn starts_filter(&self) -> bool {
        match self.peek() {
            Some(Tok::LParen | Tok::Literal(_) | Tok::Number(_) | Tok::Dollar) => true,
            Some(Tok::Name(n)) => {
                // A function call: Name '(' where Name is not a node type.
                !is_node_type(n) && self.peek2() == Some(&Tok::LParen)
            }
            _ => false,
        }
    }

    fn parse_path(&mut self) -> Result<Expr> {
        let base = if self.starts_filter() {
            let primary = self.parse_primary()?;
            let mut predicates = Vec::new();
            while self.eat(&Tok::LBracket) {
                self.charge_op()?;
                let p = self.parse_expr()?;
                self.expect(&Tok::RBracket, "expected ']'")?;
                predicates.push(p);
            }
            let mut steps = Vec::new();
            self.parse_relative_into(&mut steps)?;
            Expr::Filter {
                primary: Box::new(primary),
                predicates,
                steps,
            }
        } else {
            self.parse_location_path()?
        };
        self.parse_trailing_maps(base)
    }

    /// Consume any `XPath` 2.0 postfix (function-call/`$var`/literal/`(…)`) steps that follow a path,
    /// and wrap each as a [`Expr::SimpleMap`].
    /// This maps the step over every item of the preceding expression, for example `a/b/substring-after(., 'x')`.
    /// `//` before a value step acts as `/`
    /// (a value step yields atoms, so the extra descendant hop is meaningless).
    fn parse_trailing_maps(&mut self, mut expr: Expr) -> Result<Expr> {
        while matches!(self.peek(), Some(Tok::Slash | Tok::SlashSlash)) && self.starts_filter_at(1)
        {
            self.charge_op()?;
            self.bump();
            let primary = self.parse_primary()?;
            let mut step = primary;
            while self.eat(&Tok::LBracket) {
                self.charge_op()?;
                let p = self.parse_expr()?;
                self.expect(&Tok::RBracket, "expected ']'")?;
                step = apply_predicate(step, p);
            }
            expr = Expr::SimpleMap(Box::new(expr), Box::new(step));
        }
        Ok(expr)
    }

    fn parse_location_path(&mut self) -> Result<Expr> {
        let mut steps = Vec::new();
        let absolute;
        match self.peek() {
            Some(Tok::Slash) => {
                self.bump();
                absolute = true;
                if self.starts_step() {
                    self.parse_step_seq(&mut steps)?;
                }
            }
            Some(Tok::SlashSlash) => {
                self.bump();
                absolute = true;
                steps.push(descendant_or_self_step());
                self.parse_step_seq(&mut steps)?;
            }
            _ => {
                absolute = false;
                self.parse_step_seq(&mut steps)?;
            }
        }
        Ok(Expr::Path { absolute, steps })
    }

    fn parse_relative_into(&mut self, steps: &mut Vec<Step>) -> Result<()> {
        // Called when current token is Slash or SlashSlash.
        loop {
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Both a postfix step and a non-path token leave this loop without consuming the current token.")]
            match self.peek() {
                // A postfix (function-call / `$var` / literal / `(…)`) step after `/` is an XPath 2.0
                // simple-map step, not an axis step — stop and let `parse_trailing_maps` handle it.
                Some(Tok::Slash | Tok::SlashSlash) if self.starts_filter_at(1) => break,
                Some(Tok::Slash) => {
                    self.bump();
                    self.parse_step(steps)?;
                }
                Some(Tok::SlashSlash) => {
                    self.bump();
                    if
                    // #[gamma::skip(arith.add_to_mul, cond.always_false, relational.ge_to_gt, literal.int_decrement, tag = "equivalent", reason = "Without this early check, pushing descendant_or_self_step() makes steps.len() >= MAX_PATH_STEPS so the immediately following parse_step returns the identical path_too_long() error and drops the local steps vector.")]
                    steps.len() + 1 >= MAX_PATH_STEPS {
                        return Err(path_too_long());
                    }
                    steps.push(descendant_or_self_step());
                    self.parse_step(steps)?;
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn parse_step_seq(&mut self, steps: &mut Vec<Step>) -> Result<()> {
        self.parse_step(steps)?;
        self.parse_relative_into(steps)
    }

    fn starts_step(&self) -> bool {
        matches!(
            self.peek(),
            Some(Tok::Name(_) | Tok::At | Tok::Dot | Tok::DotDot)
        )
    }

    fn parse_step(&mut self, steps: &mut Vec<Step>) -> Result<()> {
        if steps.len() >= MAX_PATH_STEPS {
            return Err(path_too_long());
        }
        match self.peek() {
            Some(Tok::Dot) => {
                self.bump();
                steps.push(Step::new(Axis::SelfAxis, NodeTest::AnyNode, Vec::new()));
                return Ok(());
            }
            Some(Tok::DotDot) => {
                self.bump();
                steps.push(Step::new(Axis::Parent, NodeTest::AnyNode, Vec::new()));
                return Ok(());
            }
            _ => {}
        }
        let axis = if self.eat(&Tok::At) {
            Axis::Attribute
        } else if let (Some(Tok::Name(n)), Some(Tok::ColonColon)) = (self.peek(), self.peek2()) {
            let a = axis_from_name(n).ok_or_else(|| err("unknown axis"))?;
            self.bump();
            self.bump();
            a
        } else {
            Axis::Child
        };
        let test = self.parse_node_test()?;
        let mut predicates = Vec::new();
        while self.eat(&Tok::LBracket) {
            self.charge_op()?;
            let p = self.parse_expr()?;
            self.expect(&Tok::RBracket, "expected ']'")?;
            predicates.push(p);
        }
        steps.push(Step::new(axis, test, predicates));
        Ok(())
    }

    fn parse_node_test(&mut self) -> Result<NodeTest> {
        let Some(&Tok::Name(name)) = self.peek() else {
            return Err(err("expected a node test"));
        };
        if is_node_type(name) && self.peek2() == Some(&Tok::LParen) {
            self.bump(); // name
            self.bump(); // (
            let test = if name == "node" {
                NodeTest::AnyNode
            } else if name == "text" {
                NodeTest::Text
            } else if name == "comment" {
                NodeTest::Comment
            } else if let Some(&Tok::Literal(t)) = self.peek() {
                self.bump();
                NodeTest::Pi(Some(t.into()))
            } else {
                NodeTest::Pi(None)
            };
            self.expect(&Tok::RParen, "expected ')'")?;
            Ok(test)
        } else {
            self.bump();
            Ok(name_test(name))
        }
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        match self.bump() {
            Some(Tok::LParen) => {
                // XPath 2.0 parenthesised expression or sequence constructor: `()`, `(e)`, or
                // `(e1, e2, …)`. A single expression with no comma stays a plain grouped expression.
                if self.eat(&Tok::RParen) {
                    return Ok(Expr::Sequence(Vec::new()));
                }
                let first = self.parse_expr()?;
                if self.peek() == Some(&Tok::Comma) {
                    let mut items = vec![first];
                    while self.eat(&Tok::Comma) {
                        self.charge_op()?;
                        items.push(self.parse_expr()?);
                    }
                    self.expect(&Tok::RParen, "expected ')'")?;
                    Ok(Expr::Sequence(items))
                } else {
                    self.expect(&Tok::RParen, "expected ')'")?;
                    Ok(first)
                }
            }
            Some(Tok::Literal(s)) => Ok(Expr::Literal(s.into())),
            Some(Tok::Number(n)) => Ok(Expr::Number(n)),
            Some(Tok::Dollar) => match self.bump() {
                Some(Tok::Name(n)) => Ok(Expr::Var(n.into())),
                _ => Err(err("expected variable name after '$'")),
            },
            Some(Tok::Name(n)) => {
                self.expect(&Tok::LParen, "expected '(' for function call")?;
                let mut args = Vec::new();
                if self.peek() != Some(&Tok::RParen) {
                    args.push(self.parse_expr()?);
                    while self.eat(&Tok::Comma) {
                        self.charge_op()?;
                        args.push(self.parse_expr()?);
                    }
                }
                self.expect(&Tok::RParen, "expected ')'")?;
                Ok(Expr::Func(n.into(), args))
            }
            _ => Err(err("expected a primary expression")),
        }
    }
}

fn descendant_or_self_step() -> Step {
    Step::new(Axis::DescendantOrSelf, NodeTest::AnyNode, Vec::new())
}

/// Attach a predicate to a postfix-step expression, folding successive predicates into one
/// filter-only [`Expr::Filter`] wrapper, for example `f()[1]`.
fn apply_predicate(mut base: Expr, pred: Expr) -> Expr {
    if let Expr::Filter {
        predicates, steps, ..
    } = &mut base
        && steps.is_empty()
    {
        predicates.push(pred);
        return base;
    }
    Expr::Filter {
        primary: Box::new(base),
        predicates: vec![pred],
        steps: Vec::new(),
    }
}

/// Parse an `XPath` expression string into an [`Expr`].
///
/// # Errors
/// Returns an error for malformed expressions.
pub(super) fn parse(input: &str) -> Result<Expr> {
    let toks = tokenize(input)?;
    let mut p = Parser {
        toks,
        pos: 0,
        depth: 0,
        ops: 0,
    };
    let e = p.parse_expr()?;
    if p.pos != p.toks.len() {
        return Err(err("trailing tokens after expression"));
    }
    Ok(e)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::large_stack_arrays,
        reason = "boundary tests intentionally construct fixed-size expressions at the parser limit"
    )]
    #![expect(
        clippy::unwrap_used,
        clippy::assertions_on_result_states,
        reason = "test code"
    )]

    use super::*;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;

    #[test]
    fn interrupted_campaign_simple_wildcards_and_predicate_limits_are_checked_before_fallback() {
        assert_eq!(
            simple_name_test("*"),
            Some(NodeTest::Name {
                prefix: None,
                local: None
            })
        );
        for invalid in ["", "xyzzy:", "p::x"] {
            assert_eq!(simple_name_test(invalid), None);
        }
        let at_limit = format!("a{}", "[@x]".repeat(MAX_EXPRESSION_OPERATORS));
        assert_eq!(
            simple_step(&at_limit, &mut 0).unwrap().predicates.len(),
            MAX_EXPRESSION_OPERATORS
        );
        assert!(simple_step(&(at_limit + "[@x]"), &mut 0).is_none());
    }

    #[test]
    fn interrupted_campaign_postfix_maps_leave_nonfilter_slashes_for_the_caller() {
        let mut parser = Parser {
            toks: vec![Tok::Slash, Tok::RParen],
            pos: 0,
            depth: 0,
            ops: 0,
        };
        assert_eq!(
            parser.parse_trailing_maps(Expr::Number(7.0)).unwrap(),
            Expr::Number(7.0)
        );
        assert_eq!(parser.pos, 0);
        assert_eq!(parser.ops, 0);
        assert!(parse("if (1) then 2 nope 3").is_err());
    }

    fn assert_parse_error(input: &str, expected: &str) {
        let error = parse(input).unwrap_err();
        assert_eq!(error.context(), Some(expected), "input: {input}");
    }

    #[test]
    fn dec10_late_sequence_tail_parse_errors_are_returned() {
        for source in ["(1, @)", "(1, 2 +)", "(1, (2, @))"] {
            assert!(parse(source).is_err(), "{source}");
        }
    }

    #[test]
    fn dec10_fast_name_paths_and_nested_parse_errors_remain_distinct() {
        assert!(simple_name_test("p:item").is_some());
        assert!(simple_name_test("p:*").is_some());
        assert!(simple_name_test("p:a:b").is_none());
        assert!(simple_step("item[@id", &mut 0).is_none());
        for expression in ["if (,) then 2 else 3", "(,)", "for $1 in 2 return 3"] {
            assert!(parse(expression).is_err(), "{expression}");
        }
        let relative = parse_simple_location_path("a/b").unwrap();
        let absolute = parse_simple_location_path("/a/b").unwrap();
        assert!(matches!(
            relative,
            Expr::Path {
                absolute: false,
                ..
            }
        ));
        assert!(matches!(absolute, Expr::Path { absolute: true, .. }));
    }

    #[test]
    fn simple_location_path_matches_general_parser() {
        for expression in [
            "/",
            "a/b",
            "@id",
            "//@id",
            "//@*",
            "a//@b",
            "//item[@id]/name",
            "//desc/preceding-sibling::name",
            "a//p:*",
        ] {
            let mut general = parse(expression).unwrap();
            crate::xpath::optimize::optimize(&mut general);
            assert_eq!(
                parse_simple_location_path(expression),
                Some(general),
                "{expression}"
            );
        }
        for expression in ["", "a / b", "count(a)", "a[1]", "a|b", "//"] {
            assert_eq!(parse_simple_location_path(expression), None, "{expression}");
        }
    }

    #[test]
    fn parse_primary_rejects_unexpected_token() {
        let mut p = Parser {
            toks: vec![Tok::Comma],
            pos: 0,
            depth: 0,
            ops: 0,
        };
        assert!(p.parse_primary().is_err());
    }

    #[test]
    fn leading_keywords_are_name_tests_without_their_disambiguating_token() {
        // `if`/`for`/`some`/`every` are ordinary names unless followed by `(` (for `if`) or `$`
        // (for the binding keywords). A bare keyword must parse as a name test, which fails if the
        // `parse_expr_single` match guards are forced always-true (routing into `parse_if`/FLWOR).
        assert!(parse("if").is_ok());
        assert!(parse("for").is_ok());
        assert!(parse("some").is_ok());
        assert!(parse("every").is_ok());
    }

    #[test]
    fn type_operators_require_both_keyword_and_follow_token() {
        // The two-word type operators (`instance of`, `cast as`, `treat as`) only fire when the
        // operator keyword is *also* followed by its second word. These inputs pair a non-keyword
        // name with a valid follow word (`of`/`as`), or the keyword with a wrong follow word, so a
        // valid original parse is impossible — the trailing tokens make `parse` error. Turning any
        // `&&` into `||`, or forcing `peek2_name` always-true, would spuriously accept them.
        assert!(parse("1 foo of node()").is_err()); // guards the `instance` arm `&&`.
        assert!(parse("1 foo as node()").is_err()); // guards the `cast`/`treat` arm `&&`.
        assert!(parse("1 instance foo node()").is_err()); // guards `peek2_name`.
    }

    #[test]
    fn rejects_pathologically_deep_nesting() {
        // Deeply nested parentheses must be rejected, not overflow the stack.
        let deep = format!("{}1{}", "(".repeat(5000), ")".repeat(5000));
        assert!(parse(&deep).is_err());
        // A long unary-minus run is likewise bounded.
        let minuses = format!("{}1", "-".repeat(5000));
        assert!(parse(&minuses).is_err());
        // A reasonable nesting still parses.
        let ok = format!("{}1{}", "(".repeat(50), ")".repeat(50));
        assert!(parse(&ok).is_ok());
    }

    #[test]
    fn depth_limit_rejects_strictly_above_the_maximum() {
        // `MAX_PARSE_DEPTH` nesting levels are allowed; one more is rejected. The top-level
        // `parse_expr` contributes one level, so `MAX_PARSE_DEPTH - 1` parens sit exactly at the
        // boundary.
        let at_paren = format!(
            "{}1{}",
            "(".repeat(MAX_PARSE_DEPTH - 1),
            ")".repeat(MAX_PARSE_DEPTH - 1)
        );
        assert!(parse(&at_paren).is_ok());
        let over_paren = format!(
            "{}1{}",
            "(".repeat(MAX_PARSE_DEPTH),
            ")".repeat(MAX_PARSE_DEPTH)
        );
        assert!(parse(&over_paren).is_err());

        // Same boundary for the unary-minus recursion guard in `parse_unary`.
        let at_minus = format!("{}1", "-".repeat(MAX_PARSE_DEPTH - 1));
        assert!(parse(&at_minus).is_ok());
        let over_minus = format!("{}1", "-".repeat(MAX_PARSE_DEPTH));
        assert!(parse(&over_minus).is_err());
    }

    #[test]
    fn depth_is_restored_across_sibling_subexpressions() {
        // Each predicate opens its own `parse_expr`; the depth counter must be restored after each,
        // so a wide (not deep) chain of predicates far exceeding the limit still parses.
        let many_predicates = format!("a{}", "[1]".repeat(MAX_PARSE_DEPTH * 2));
        assert!(parse(&many_predicates).is_ok());

        // Likewise each function argument with a leading unary minus opens `parse_unary`; its depth
        // must be restored between arguments.
        let args = ["-1"; { MAX_PARSE_DEPTH * 2 }].join(",");
        let many_neg_args = format!("concat({args})");
        assert!(parse(&many_neg_args).is_ok());
    }

    #[test]
    fn node_type_test_requires_parentheses() {
        // `text`, `node`, etc. are node-type tests only when followed by `()`; bare, they are
        // ordinary name tests.
        assert!(parse("text").is_ok());
        assert!(parse("a/node").is_ok());
        // With parentheses they are the node-type tests.
        assert!(parse("text()").is_ok());
        assert!(parse("node()").is_ok());
    }

    #[test]
    fn variable_and_sequence_type_error_paths_are_reported() {
        let mut p = Parser {
            toks: vec![Tok::Dollar, Tok::Comma],
            pos: 0,
            depth: 0,
            ops: 0,
        };
        assert_eq!(
            p.parse_var_name().unwrap_err().context(),
            Some("expected variable name after '$'")
        );
        assert!(parse("1 instance of").is_err());
        assert!(parse("1 instance of element(").is_err());
    }

    #[test]
    fn parser_errors_preserve_their_specific_diagnostics() {
        assert_parse_error("if(1) nope 2 else 3", "expected keyword");
        assert_parse_error("if(1 then 2 else 3", "expected ')'");
        assert_parse_error("1 instance of", "expected a type name");
        assert_parse_error("1 instance of element(", "unterminated kind test");
        assert_parse_error("f()[1", "expected ']'");
        assert_parse_error("a/f()[1", "expected ']'");
        assert_parse_error("a[1", "expected ']'");
        assert_parse_error("unknown::x", "unknown axis");
        assert_parse_error("child::", "expected a node test");
        assert_parse_error("text(", "expected ')'");
        assert_parse_error("(1, 2", "expected ')'");
        assert_parse_error("(1", "expected ')'");
        assert_parse_error("$", "expected variable name after '$'");
        assert_parse_error("f(1", "expected ')'");
        assert_parse_error("1 2", "trailing tokens after expression");

        let deep = format!(
            "{}1{}",
            "(".repeat(MAX_PARSE_DEPTH),
            ")".repeat(MAX_PARSE_DEPTH)
        );
        assert_parse_error(&deep, "XPath expression nested too deeply");
        let unary = format!("{}1", "-".repeat(MAX_PARSE_DEPTH));
        assert_parse_error(&unary, "XPath expression nested too deeply");
    }

    #[test]
    fn private_parser_primitives_preserve_cursor_and_diagnostics() {
        let mut exhausted = Parser {
            toks: Vec::new(),
            pos: 0,
            depth: 0,
            ops: 0,
        };
        assert_eq!(exhausted.bump(), None);
        assert_eq!(exhausted.pos, 0);

        let mut missing_dollar = Parser {
            toks: vec![Tok::Name("x")],
            pos: 0,
            depth: 0,
            ops: 0,
        };
        assert_eq!(
            missing_dollar.parse_var_name().unwrap_err().context(),
            Some("expected '$'")
        );

        let mut missing_if_paren = Parser {
            toks: vec![Tok::Name("if"), Tok::Number(1.0)],
            pos: 0,
            depth: 0,
            ops: 0,
        };
        assert_eq!(
            missing_if_paren.parse_if().unwrap_err().context(),
            Some("expected '(' after 'if'")
        );

        let mut missing_function_paren = Parser {
            toks: vec![Tok::Name("f")],
            pos: 0,
            depth: 0,
            ops: 0,
        };
        assert_eq!(
            missing_function_paren
                .parse_primary()
                .unwrap_err()
                .context(),
            Some("expected '(' for function call")
        );

        let mut missing_primary = Parser {
            toks: vec![Tok::Comma],
            pos: 0,
            depth: 0,
            ops: 0,
        };
        assert_eq!(
            missing_primary.parse_primary().unwrap_err().context(),
            Some("expected a primary expression")
        );
    }

    #[test]
    fn operator_budget_allows_the_exact_limit_and_rejects_the_next() {
        let at_limit = ["1"; MAX_EXPRESSION_OPERATORS + 1].join("+");
        assert!(parse(&at_limit).is_ok());
        let over_limit = ["1"; MAX_EXPRESSION_OPERATORS + 2].join("+");
        assert_parse_error(&over_limit, "XPath expression has too many operators");
    }

    #[test]
    fn type_operator_chains_return_the_operator_limit_error() {
        let at_limit = format!(
            "1{}",
            " castable as xs:int".repeat(MAX_EXPRESSION_OPERATORS)
        );
        assert!(parse(&at_limit).is_ok());
        let over_limit = format!("{at_limit} castable as xs:int");
        assert_parse_error(&over_limit, "XPath expression has too many operators");
    }

    #[test]
    fn malformed_grouped_function_and_axis_expressions_return_errors() {
        for expression in [
            "(,)",
            "f(,)",
            "f(1,)",
            "child::f()",
            "a[@id",
            "@",
            "child::",
        ] {
            assert!(parse(expression).is_err(), "{expression}");
        }
        for operator in ["cast", "castable", "treat"] {
            assert_parse_error(
                &format!("1 {operator} xs:int"),
                "trailing tokens after expression",
            );
        }
    }

    #[test]
    fn interrupted_campaign_nested_parse_failures_return_errors_without_panicking() {
        for expression in [
            "1 or ,",
            "1 and ,",
            "1 = ,",
            "1 < ,",
            "1 to ,",
            "1 + ,",
            "1 div ,",
            "a | ,",
            "if (1) then , else 3",
            "if (1) then 2 else ,",
            "for 1 in 2 return 3",
            "for $x in , return 3",
            "for $x in 1 nope 3",
            "for $x in 1 return ,",
            "(,)",
            "$v[,]",
            "a/(,)",
            "a/(1)[,]",
            "a[@x",
        ] {
            assert!(parse(expression).is_err(), "{expression}");
        }
    }

    #[test]
    fn interrupted_campaign_postfix_predicates_propagate_operator_exhaustion() {
        for expression in [
            "1 or 2", "1 and 2", "1 < 2", "1 div 2", "1 to 2", "$v[1]", "a/(1)[1]",
        ] {
            let mut parser = Parser {
                toks: tokenize(expression).expect("valid tokens"),
                pos: 0,
                depth: 0,
                ops: MAX_EXPRESSION_OPERATORS - usize::from(expression == "a/(1)[1]"),
            };
            let error = parser.parse_expr().expect_err("operator budget exhausted");
            assert_eq!(
                error.context(),
                Some("XPath expression has too many operators"),
                "{expression}"
            );
        }
    }

    #[test]
    fn simple_wildcard_paths_retain_their_exact_predicate_admission_limit() {
        let expression = format!("a{}/*", "[@x]".repeat(MAX_EXPRESSION_OPERATORS));
        let parsed =
            parse(&expression).expect("the simple path admits its per-step predicate limit");
        assert!(
            matches!(parsed, Expr::Path { ref steps, .. } if steps.len() == 2 && steps[1].test == NodeTest::Name { prefix: None, local: None })
        );
    }

    #[test]
    fn sequence_type_without_a_marker_retains_exactly_one_cardinality() {
        assert!(matches!(
            parse("1 instance of xs:int").expect("atomic type"),
            Expr::TypeOp {
                occurrence: ' ',
                ..
            }
        ));
    }

    #[test]
    fn path_step_budget_allows_the_exact_limit_and_rejects_the_next() {
        for (step, separator, steps_per_name) in [("a", "/", 1), ("a", "//", 2), (".", "/", 1)] {
            let names = MAX_PATH_STEPS.div_ceil(steps_per_name);
            let at_limit = vec![step; names].join(separator);
            assert!(parse(&at_limit).is_ok(), "{step}{separator}");
            let over_limit = vec![step; names + 1].join(separator);
            assert_parse_error(&over_limit, "XPath location path has too many steps");
            assert_eq!(parse_simple_location_path(&over_limit), None);
            assert_parse_error(
                &format!("$v/{over_limit}"),
                "XPath location path has too many steps",
            );
        }
        let at_limit = ["a"; MAX_PATH_STEPS].join("/");
        assert!(parse_simple_location_path(&at_limit).is_some());
    }

    #[test]
    fn parsed_paths_retain_steps_and_kind_test_names() {
        let path = parse("a").unwrap();
        assert!(matches!(
            path,
            Expr::Path { absolute: false, ref steps } if steps.len() == 1
        ));
        assert!(matches!(
            parse("/a").unwrap(),
            Expr::Path { absolute: true, ref steps } if steps.len() == 1
        ));
        assert!(matches!(
            parse(".").unwrap(),
            Expr::Path { absolute: false, ref steps }
                if matches!(steps.as_slice(), [Step { axis: Axis::SelfAxis, .. }])
        ));
        let kind = parse("1 instance of node()").unwrap();
        assert!(matches!(
            kind,
            Expr::TypeOp { ref type_name, .. } if &**type_name == "node"
        ));
    }

    #[test]
    fn sequence_type_kind_tests_and_occurrence_markers_parse() {
        let e = parse("1 instance of element(node(), xs:int)*").unwrap();
        assert!(matches!(
            &e,
            Expr::TypeOp {
                type_name,
                occurrence: '*',
                ..
            } if &**type_name == "int"
        ));
        let e = parse("1 instance of xs:int+").unwrap();
        assert!(matches!(
            e,
            Expr::TypeOp {
                occurrence: '+',
                ..
            }
        ));
    }

    #[test]
    fn apply_predicate_wraps_and_extends_filter_expressions() {
        let first = apply_predicate(
            Expr::Func(String::from("f").into(), Vec::new()),
            Expr::Number(1.0),
        );
        assert!(matches!(
            &first,
            Expr::Filter {
                primary,
                predicates,
                steps,
            } if matches!(**primary, Expr::Func(_, _)) && predicates.len() == 1 && steps.is_empty()
        ));
        let second = apply_predicate(
            Expr::Filter {
                primary: Box::new(Expr::Func(String::from("f").into(), Vec::new())),
                predicates: vec![Expr::Number(1.0)],
                steps: Vec::new(),
            },
            Expr::Number(2.0),
        );
        assert!(matches!(
            second,
            Expr::Filter { ref predicates, .. } if predicates.len() == 2
        ));
    }

    #[test]
    fn apply_predicate_does_not_merge_into_a_filter_with_trailing_steps() {
        // `f()[1]/a[2]`: the base `Filter` already has a trailing `steps` (the `/a`), so the new
        // predicate must wrap the whole thing in a fresh `Filter` rather than being merged into
        // the base's own predicate list (which would wrongly reorder it before the `/a` step).
        let base = Expr::Filter {
            primary: Box::new(Expr::Func(String::from("f").into(), Vec::new())),
            predicates: vec![Expr::Number(1.0)],
            steps: vec![Step::new(Axis::Child, NodeTest::AnyNode, Vec::new())],
        };
        let result = apply_predicate(base, Expr::Number(2.0));
        assert!(matches!(
            result,
            Expr::Filter { ref predicates, ref steps, .. }
                if predicates.len() == 1 && steps.is_empty()
        ));
    }

    #[test]
    fn simple_path_and_slash_slash_boundaries_match_exact_operator_and_step_limits() {
        // Exact operator limit in simple_step predicates (kills ops = 0 -> 1).
        let at_op_limit = format!("a{}", "[@x]".repeat(MAX_EXPRESSION_OPERATORS));
        assert!(parse_simple_location_path(&at_op_limit).is_some());

        // Leading `//` counts as 1 raw step (kills raw_steps = 1 deleted / 0 / 2).
        let leading_at_limit = format!("//{}", ["a"; MAX_PATH_STEPS - 1].join("/"));
        assert!(parse_simple_location_path(&leading_at_limit).is_some());
        let leading_over_limit = format!("//{}", ["a"; MAX_PATH_STEPS].join("/"));
        assert_eq!(parse_simple_location_path(&leading_over_limit), None);
        assert_parse_error(
            &leading_over_limit,
            "XPath location path has too many steps",
        );

        // Interior `//` adds 1 raw step (kills raw_steps += 1 -> 2).
        let interior_at_limit = format!("a//{}", ["a"; MAX_PATH_STEPS - 2].join("/"));
        assert!(parse_simple_location_path(&interior_at_limit).is_some());

        // Full parser `parse_relative_into` accepts exact MAX_PATH_STEPS ending with `//a`
        // (kills steps.len() + 1 -> + 2) and propagates invalid step errors after `//`.
        let full_at_limit = format!("$v/{}//a", ["a"; MAX_PATH_STEPS - 2].join("/"));
        assert!(parse(&full_at_limit).is_ok());
        assert!(parse("$v//)").is_err());
        assert!(parse("a[1]//").is_err());
    }
}
