//! Checked, start-tag-local Schematron validation without an input DOM.

use crate::U64Cell;
#[cfg(exemel_seeded_hash)]
use ahash::AHashMap as HashMap;
use alloc::collections::BTreeMap;
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::BTreeMap as HashMap;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use compact_str::CompactString;

use crate::dom::Navigator;
#[cfg(feature = "std")]
use crate::stream::ReaderOptions;
use crate::{Atom, Attribute, ExpandedName, Interner, Result, XmlEvent};

use super::error::err;
use super::location::{STEP_OVERHEAD, push_element_step};
use super::message_text::MessageText;
use super::model::{AssertKind, MsgPart};
use super::report::{Diagnostic, MessageKind, Property, ValidationMessage};
use super::schematron::Schematron;
use super::streaming_name::StreamingName;
use super::streaming_names::{StreamingNames, StreamingQName};
use super::validation_messages::MessageOutput;
use super::{CompilationError, SchematronForStreamingOptions};
use crate::CompilationStep;
use crate::xpath::MaterializationBudget;
use core::result;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Name {
    namespace: String,
    local: String,
}

impl Name {
    fn parse(source: &str, schema: &Schematron) -> Result<Self> {
        let (prefix, local) = source
            .split_once(':')
            .map_or((None, source), |(p, l)| (Some(p), l));
        if !crate::chars::is_ncname(local) || prefix.is_some_and(|p| !crate::chars::is_ncname(p)) {
            return Err(err(&format!("unsupported streaming QName '{source}'")));
        }
        let namespace = match prefix {
            None => "",
            Some("xml") => "http://www.w3.org/XML/1998/namespace",
            Some(p) => schema
                .namespace_environment
                .get(p)
                .map(CompactString::as_str)
                .ok_or_else(|| err(&format!("unbound streaming namespace prefix '{p}'")))?,
        };
        Ok(Self {
            namespace: namespace.to_string(),
            local: local.to_string(),
        })
    }
}

#[derive(Debug)]
enum Test {
    Present(Name),
    Equal(Name, String, bool),
    Constant(bool),
    Not(Box<Self>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
}

use alloc::boxed::Box;

impl Test {
    fn evaluate(
        &self,
        attrs: &[Attribute<'_>],
        names: &Interner,
        budget: &MaterializationBudget,
    ) -> Result<bool> {
        budget.charge_work(1)?;
        Ok(match self {
            Self::Present(name) => find_attribute(attrs, names, name, budget)?.is_some(),
            Self::Equal(name, value, equal) => find_attribute(attrs, names, name, budget)?
                .is_some_and(|found| (found == value) == *equal),
            Self::Constant(value) => *value,
            Self::Not(inner) => !inner.evaluate(attrs, names, budget)?,
            Self::And(left, right) => {
                left.evaluate(attrs, names, budget)? && right.evaluate(attrs, names, budget)?
            }
            Self::Or(left, right) => {
                left.evaluate(attrs, names, budget)? || right.evaluate(attrs, names, budget)?
            }
        })
    }
}

fn find_attribute<'a>(
    attrs: &'a [Attribute<'_>],
    names: &Interner,
    name: &Name,
    budget: &MaterializationBudget,
) -> Result<Option<&'a str>> {
    budget.charge_work(attrs.len())?;
    Ok(attrs
        .iter()
        .find(|attr| {
            names.resolve(attr.expanded.local) == name.local
                && attr
                    .expanded
                    .namespace
                    .map(|ns| names.resolve(ns))
                    .unwrap_or_default()
                    == name.namespace
        })
        .map(|attr| attr.value.as_str()))
}

struct Parser<'a> {
    rest: &'a str,
    schema: &'a Schematron,
}

impl Parser<'_> {
    fn space(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn take(&mut self, token: &str) -> bool {
        self.space();
        if let Some(rest) = self.rest.strip_prefix(token) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn keyword(&mut self, word: &str) -> bool {
        self.space();
        if let Some(rest) = self.rest.strip_prefix(word)
            && !rest.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | ':'))
        {
            self.rest = rest;
            return true;
        }
        false
    }

    fn name(&mut self) -> Result<Name> {
        self.space();
        let end = self
            .rest
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '=' | '!' | ')' | '(' | '@' | '\'' | '"')
            })
            .unwrap_or(self.rest.len());
        let (word, rest) = self.rest.split_at(end);
        let name = Name::parse(word, self.schema)?;
        self.rest = rest;
        Ok(name)
    }

    fn literal(&mut self) -> Result<String> {
        self.space();
        let quote = self
            .rest
            .chars()
            .next()
            .filter(|c| matches!(c, '\'' | '"'))
            .ok_or_else(|| err("streaming comparison requires a quoted string literal"))?;
        let tail = &self.rest[1..];
        let end = tail
            .find(quote)
            .ok_or_else(|| err("unterminated streaming literal"))?;
        let value = tail[..end].to_string();
        self.rest = &tail[end + 1..];
        Ok(value)
    }

    fn expression(&mut self, depth: usize) -> Result<Test> {
        let mut left = self.conjunction(depth)?;
        while self.keyword("or") {
            left = Test::Or(Box::new(left), Box::new(self.conjunction(depth)?));
        }
        Ok(left)
    }

    fn conjunction(&mut self, depth: usize) -> Result<Test> {
        let mut left = self.atom(depth)?;
        while self.keyword("and") {
            left = Test::And(Box::new(left), Box::new(self.atom(depth)?));
        }
        Ok(left)
    }

    fn atom(&mut self, depth: usize) -> Result<Test> {
        if depth >= 32 {
            return Err(crate::Error::resource_limit(crate::Position::START)
                .with_context("streaming expression nesting exceeds 32"));
        }
        if self.keyword("not") {
            if !self.take("(") {
                return Err(err("streaming not requires parentheses"));
            }
            let inner = self.expression(depth + 1)?;
            if !self.take(")") {
                return Err(err("unterminated streaming not()"));
            }
            return Ok(Test::Not(Box::new(inner)));
        }
        if self.take("(") {
            let inner = self.expression(depth + 1)?;
            if !self.take(")") {
                return Err(err("unterminated streaming parentheses"));
            }
            return Ok(inner);
        }
        if self.keyword("true") && self.take("(") && self.take(")") {
            return Ok(Test::Constant(true));
        }
        if self.keyword("false") && self.take("(") && self.take(")") {
            return Ok(Test::Constant(false));
        }
        if self.take("@") {
            let name = self.name()?;
            if self.take("!=") {
                return Ok(Test::Equal(name, self.literal()?, false));
            }
            if self.take("=") {
                return Ok(Test::Equal(name, self.literal()?, true));
            }
            return Ok(Test::Present(name));
        }
        Err(crate::Error::unsupported_feature(crate::Position::START)
            .with_context("unsupported streaming assertion test"))
    }
}

fn parse_test(source: &str, schema: &Schematron) -> Result<Test> {
    if source.len() > 4096 {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("streaming assertion test exceeds 4096 bytes"));
    }
    let mut parser = Parser {
        rest: source,
        schema,
    };
    let test = parser.expression(0)?;
    if !parser.rest.trim().is_empty() {
        return Err(err(&format!(
            "unsupported trailing streaming XPath in '{source}'"
        )));
    }
    Ok(test)
}

#[derive(Debug)]
struct Path {
    absolute: bool,
    steps: Vec<ExpandedName>,
}

impl Path {
    fn matches(&self, stack: &[Frame], current: StreamingName) -> bool {
        if self.steps.last() != current.as_prepared().as_ref() || stack.len() + 1 < self.steps.len()
        {
            return false;
        }
        self.steps[..self.steps.len() - 1]
            .iter()
            .rev()
            .zip(stack.iter().rev())
            .all(|(expected, frame)| frame.name.as_prepared() == Some(*expected))
            && (!self.absolute || stack.len() + 1 == self.steps.len())
    }
}

fn parse_paths(source: &str, schema: &Schematron, names: &mut Interner) -> Result<Vec<Path>> {
    if source.len() > 4096 {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("streaming rule context exceeds 4096 bytes"));
    }
    source
        .split('|')
        .map(|branch| {
            let branch = branch.trim();
            let absolute = branch.starts_with('/');
            let steps = branch
                .trim_start_matches('/')
                .split('/')
                .map(|step| {
                    let name = Name::parse(step.trim(), schema)?;
                    Ok(ExpandedName {
                        namespace: if name.namespace.is_empty() {
                            None
                        } else {
                            Some(names.try_intern(&name.namespace)?)
                        },
                        local: names.try_intern(&name.local)?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            if
            // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "str::split always yields at least one item, and empty names fail before collection; every successfully collected path has a step.")]
            branch.contains("//") || steps.is_empty() {
                return Err(crate::Error::unsupported_feature(crate::Position::START)
                    .with_context("unsupported streaming rule context"));
            }
            Ok(Path { absolute, steps })
        })
        .collect()
}

#[derive(Debug)]
struct Check {
    test: Test,
}

#[derive(Debug)]
struct RulePlan {
    paths: Vec<Path>,
    checks: Vec<Check>,
}

#[derive(Debug)]
struct PatternPlan {
    rules: Vec<RulePlan>,
    path_work: Box<[usize]>,
}

#[derive(Debug)]
struct PatternCandidates {
    pattern: usize,
    rules: Vec<usize>,
}

type CandidateIndex = HashMap<(Option<Atom>, Atom), Vec<PatternCandidates>>;

impl PatternPlan {
    fn new(mut rules: Vec<RulePlan>, pattern: usize, candidates: &mut CandidateIndex) -> Self {
        let mut path_work = Vec::with_capacity(
            rules.len() +
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "One temporary spare slot is trimmed by into_boxed_slice; path values and charged amounts are identical.")]
        1,
        );
        path_work.push(0usize);
        for (index, rule) in rules.iter_mut().enumerate() {
            let mut work = *path_work.last().expect("the initial prefix is present");
            for path in &mut rule.paths {
                // The total step count of in-memory paths cannot reach `usize::MAX`.
                work = work.saturating_add(path.steps.len() + 1);
                let last = path.steps.last().expect("checked paths have a final name");
                let patterns = candidates.entry((last.namespace, last.local)).or_default();
                if patterns.last().is_none_or(|last| last.pattern != pattern) {
                    patterns.push(PatternCandidates {
                        pattern,
                        rules: Vec::new(),
                    });
                }
                let matching = &mut patterns
                    .last_mut()
                    .expect("this pattern has a candidate group")
                    .rules;
                if matching.last() != Some(&index) {
                    matching.push(index);
                }
                path.steps.shrink_to_fit();
            }
            rule.paths.shrink_to_fit();
            rule.checks.shrink_to_fit();
            #[cfg(all(test, feature = "std"))]
            if path_work.len() == path_work.capacity() {
                crate::dom::campaign_work::record(
                    crate::dom::campaign_work::Work::SchematronPlanGrowth,
                );
            }
            path_work.push(work);
        }
        rules.shrink_to_fit();
        Self {
            rules,
            path_work: path_work.into_boxed_slice(),
        }
    }
}

/// A compiled Schematron schema that validates a stream from start tags, without a document tree.
///
/// Create it with [`Self::compile`] or [`Self::compile_with_options`] before you read input.
/// Then validate events with [`Self::validate_events`]. With the `std` feature,
/// `byte_validator` also validates encoded bytes. The type works without `std`. It owns the
/// compiled schema, so you can start any number of sessions from it. A session yields owned
/// findings when you request them. Drain every push and end the session with `finish`.
///
/// The schema must use a subset that the validator can evaluate from a start tag alone. The
/// compiler applies this check to all patterns, also to inactive ones. A `QName` is an XML
/// name with an optional prefix. The subset contains these parts:
///
/// - Rule contexts: `QName` paths such as `item`, `order/item`, or `/order/item`, and unions of
///   paths. A relative path matches anywhere. An absolute path starts at the document element.
/// - Tests: `@QName`, `@QName = 'literal'`, `@QName != 'literal'`, `true()`, `false()`,
///   `not(...)`, parentheses, `and`, and `or`, with the `XPath` precedence.
/// - Message text: static text, `<name/>`, and static diagnostics and properties.
///
/// If the attribute is missing, both comparison operators return false. A name without a
/// prefix matches no namespace. A prefix uses a `<ns>` binding of the schema. If several `<ns>`
/// elements bind one prefix, the last one applies, as in [`Schematron`]. The compiler rejects
/// variables, auxiliary documents, `XPath` navigation, predicates, and dynamic message
/// expressions.
///
/// A session builds no document tree and keeps no findings. The reader state still uses
/// memory. A session accepts at most 4096 distinct names in the input. More names cause an
/// error.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::SchematronForStreaming;
/// use exemel::stream::adapters::{EventReader, StringEventReader};
///
/// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="order/item">
///          <assert test="@id and @status != 'void'"><name/> needs an id and a valid status.</assert>
///        </rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
///
/// let mut input = StringEventReader::from_str(
///     "<order><item id='1' status='open'/><item id='2' status='void'/><item/></order>",
/// );
/// let mut validation = schema.validate_events();
/// let mut texts = Vec::new();
/// while let Some(event) = input.next_event() {
///     for message in validation.push(&event?)? {
///         texts.push(message?.text().to_owned());
///     }
/// }
/// validation.finish()?;
/// assert_eq!(texts.len(), 2);
/// assert_eq!(texts[0], "item needs an id and a valid status.");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// A schema outside the subset does not compile:
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{CompilationError, SchematronForStreaming};
/// use exemel::stream::adapters::StringEventReader;
///
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="item"><assert test="count(*) > 0">Empty.</assert></rule></pattern></schema>"#,
/// ))?;
/// let error = SchematronForStreaming::compile(source).err().ok_or("expected an error")?;
/// assert!(matches!(error, CompilationError::Streaming(_)));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
/// Clones share compiled plans; validation sessions have independent state.
#[derive(Debug, Clone)]
pub struct SchematronForStreaming {
    schema: Schematron,
    names: Arc<Interner>,
    patterns: Arc<[PatternPlan]>,
    candidates: Arc<CandidateIndex>,
    pattern_work: Arc<[usize]>,
    max_work: u64,
}

impl SchematronForStreaming {
    /// Compiles a schema document for streaming validation, and returns the first step.
    ///
    /// Answer the include and extends requests until the step is
    /// [`Complete`](crate::compile::CompilationStep::Complete). The compiler checks the subset
    /// before it completes. It reads no instance input. The [type documentation](Self) lists
    /// the subset and shows an example.
    ///
    /// # Errors
    ///
    /// Returns compilation, loading, and limit errors. A construct outside the subset returns
    /// [`CompilationError::Streaming`]. The compiler does not change to document validation in
    /// that case.
    pub fn compile(
        doc: impl Navigator + Send + 'static,
    ) -> result::Result<CompilationStep<Self, CompilationError>, CompilationError> {
        Self::compile_with_options(doc, SchematronForStreamingOptions::default())
    }

    /// Compiles a schema document for streaming validation with `options`, and returns the
    /// first step.
    ///
    /// The options set the compilation limits, the work limit for each session, and the phase.
    /// All sessions use the phase. `#DEFAULT` selects the `defaultPhase` of the schema, or all
    /// patterns if the schema has none. The method takes the options by value.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::{SchematronForStreaming, SchematronForStreamingOptions};
    /// use exemel::stream::adapters::{EventReader, StringEventReader};
    ///
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema>
    ///          <phase id="ids"><active pattern="identity"/></phase>
    ///          <pattern id="identity"><rule context="item"><assert test="@id">No id.</assert></rule></pattern>
    ///          <pattern id="other"><rule context="item"><assert test="false()">Not active.</assert></rule></pattern>
    ///        </schema>"#,
    /// ))?;
    /// let options = SchematronForStreamingOptions::new().with_phase("ids");
    /// let schema = SchematronForStreaming::compile_with_options(source, options)?.into_result()?;
    ///
    /// let mut input = StringEventReader::from_str("<item id='present'/>");
    /// let mut validation = schema.validate_events();
    /// let mut count = 0;
    /// while let Some(event) = input.next_event() {
    ///     count += validation.push(&event?)?.count();
    /// }
    /// validation.finish()?;
    /// assert_eq!(count, 0);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::compile`], and a
    /// [`CompilationError::Streaming`] error for an unknown phase. The compiler rejects
    /// constructs outside the subset, also in inactive patterns.
    pub fn compile_with_options(
        doc: impl Navigator + Send + 'static,
        options: SchematronForStreamingOptions,
    ) -> result::Result<CompilationStep<Self, CompilationError>, CompilationError> {
        let SchematronForStreamingOptions {
            compilation_options,
            phase,
            max_work,
        } = options;
        Schematron::compile_with_options(doc, &compilation_options)?.try_map(move |schema| {
            let mut checked = Self::check(schema, &phase).map_err(CompilationError::Streaming)?;
            checked.max_work = max_work;
            Ok(checked)
        })
    }

    pub(super) fn check(schema: Schematron, phase: &str) -> Result<Self> {
        let active = schema
            .resolve_phase(phase)
            .ok_or_else(|| err(&format!("unknown streaming phase '{phase}'")))?;
        if !schema.lets.is_empty()
            || !schema.fragments.is_empty()
            || !schema.doc_refs.is_empty()
            || schema.phases.iter().any(|p| !p.lets.is_empty())
        {
            return Err(
                crate::Error::unsupported_feature(crate::Position::START).with_context(
                    "streaming validation does not support global/phase <let> or document()",
                ),
            );
        }
        let mut patterns = Vec::with_capacity(schema.patterns.len());
        let mut candidates = CandidateIndex::new();
        let mut pattern_work = Vec::with_capacity(
            // #[gamma::skip(arith.add_to_mul, literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Only the initial Vec capacity hint changes before pattern_work is converted to Arc<[usize]>; contents are identical.")]
            schema.patterns.len() + 1,
        );
        pattern_work.push(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "pattern_work is a prefix-sum array read only via pairwise differences pattern_work[b] - pattern_work[a], so shifting every entry by +1 cancels out identically.")]
            0usize,
        );
        let mut names = Interner::new();
        for (index, pattern) in schema.patterns.iter().enumerate() {
            if !pattern.lets.is_empty() || pattern.documents.is_some() {
                return Err(crate::Error::unsupported_feature(crate::Position::START)
                    .with_context(
                        "streaming validation does not support pattern <let> or @documents",
                    ));
            }
            let mut rules = Vec::with_capacity(pattern.rules.len());
            for rule in &pattern.rules {
                if !rule.lets.is_empty() {
                    return Err(crate::Error::unsupported_feature(crate::Position::START)
                        .with_context("streaming validation does not support rule <let>"));
                }
                let paths = parse_paths(&rule.context_src, &schema, &mut names)?;
                let checks = rule
                    .assertions
                    .iter()
                    .map(|a| {
                        check_parts(&a.message)?;
                        for &index in a.diagnostics.slots() {
                            check_parts(&schema.diagnostics[index].2)?;
                        }
                        for &index in a.properties.slots() {
                            check_parts(&schema.properties[index].1)?;
                        }
                        Ok(Check {
                            test: parse_test(&a.test_src, &schema)?,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                rules.push(RulePlan { paths, checks });
            }
            let compiled = if active.contains(index) {
                PatternPlan::new(rules, index, &mut candidates)
            } else {
                PatternPlan::new(Vec::new(), index, &mut candidates)
            };
            pattern_work.push(
                pattern_work
                    .last()
                    .expect("the initial pattern prefix is present")
                    .saturating_add(*compiled.path_work.last().expect("initial rule prefix")),
            );
            patterns.push(compiled);
        }
        for groups in candidates.values_mut() {
            for group in &mut *groups {
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Only trims spare capacity on immutable compiled candidate rule lists; elements and order are unchanged.")]
                group.rules.shrink_to_fit();
            }
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Only trims spare capacity on immutable compiled candidate group lists; elements and order are unchanged.")]
            groups.shrink_to_fit();
        }
        #[cfg(exemel_seeded_hash)]
        candidates.shrink_to_fit();
        names.freeze();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The Vec reserves exactly schema.patterns.len() and pushes one item per pattern; there is no spare element capacity to trim.")]
        patterns.shrink_to_fit();
        Ok(Self {
            schema,
            names: Arc::new(names),
            patterns: patterns.into(),
            candidates: Arc::new(candidates),
            pattern_work: pattern_work.into(),
            max_work: super::validation_options::DEFAULT_MAX_WORK,
        })
    }
}

fn check_parts(parts: &[MsgPart]) -> Result<()> {
    if parts
        .iter()
        .any(|part| matches!(part, MsgPart::ValueOf(_) | MsgPart::Name(Some(_))))
    {
        return Err(err(
            "streaming messages do not support <value-of> or <name path>",
        ));
    }
    Ok(())
}

fn render(parts: &[MsgPart], name: &str, budget: &MaterializationBudget) -> Result<String> {
    let mut text = MessageText::default();
    for part in parts {
        match part {
            MsgPart::Literal { text, charges } => {
                return MsgPart::render_literal(text, charges, budget);
            }
            MsgPart::Text(value) => text.push_str(value, budget)?,
            MsgPart::Name(None) => text.push_str(name, budget)?,
            _ => unreachable!("message expressions rejected during setup"),
        }
    }
    text.finish(budget)
}

#[derive(Default)]
enum SiblingCounts {
    #[default]
    Empty,
    One(StreamingName, usize),
    Many(BTreeMap<StreamingName, usize>),
}

impl SiblingCounts {
    fn next(&mut self, current: StreamingName) -> usize {
        match self {
            Self::Empty => {
                *self = Self::One(current, 1);
                1
            }
            Self::One(name, count) if *name == current => {
                *count += 1;
                *count
            }
            Self::One(name, count) => {
                let mut counts = BTreeMap::new();
                counts.insert(*name, *count);
                counts.insert(current, 1);
                *self = Self::Many(counts);
                1
            }
            Self::Many(counts) => {
                let count = counts.entry(current).or_default();
                *count += 1;
                *count
            }
        }
    }
}

struct Frame {
    name: StreamingName,
    display: StreamingQName,
    position: usize,
    children: SiblingCounts,
}

/// The absolute path of `current`, the child at `position` of the innermost frame of `stack`.
fn node_location(
    stack: &[Frame],
    current: StreamingName,
    position: usize,
    budget: &MaterializationBudget,
    names: &StreamingNames<'_>,
) -> Result<String> {
    let mut capacity =
    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Only one byte of private String reservation is added; emitted path bytes, work charges and errors are unchanged.")]
    0usize;
    for name in stack.iter().map(|frame| &frame.name).chain([&current]) {
        let bytes = names.resolve(name.local).len().saturating_add(
            name.namespace
                .map_or(0, |namespace| names.resolve(namespace).len()),
        );
        budget.charge(bytes.saturating_mul(6).saturating_add(128))?;
        capacity = capacity.saturating_add(bytes.saturating_add(STEP_OVERHEAD));
    }
    let mut path = String::with_capacity(capacity);
    #[cfg(all(test, feature = "std"))]
    let reserved_capacity = path.capacity();
    for frame in stack {
        push_element_step(
            names.resolve(frame.name.local),
            frame
                .name
                .namespace
                .map_or("", |namespace| names.resolve(namespace)),
            frame.position,
            &mut path,
        );
    }
    push_element_step(
        names.resolve(current.local),
        current
            .namespace
            .map_or("", |namespace| names.resolve(namespace)),
        position,
        &mut path,
    );
    #[cfg(all(test, feature = "std"))]
    if path.capacity() != reserved_capacity {
        crate::dom::campaign_work::record(crate::dom::campaign_work::Work::SchematronPathGrowth);
    }
    Ok(path)
}

impl SchematronForStreaming {
    /// Returns a session that validates one encoded XML byte stream, with the default reader
    /// options.
    ///
    /// You can start any number of sessions from one schema. A chunk can split a byte order
    /// mark, a declaration, a character, or a token. Failed assertions are findings, not `push`
    /// errors. Drain each push. At the end of the input, call `finish` and drain its operation.
    /// [`ByteValidator`](super::ByteValidator) shows a full loop.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::{SchematronForStreaming, ValidationReport};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
    /// ))?)?
    /// .into_result()?;
    ///
    /// let mut validation = schema.byte_validator();
    /// let mut findings = validation.push(b"<it")?.collect::<exemel::Result<Vec<_>>>()?;
    /// findings.extend(validation.push(b"em/>")?.collect::<exemel::Result<Vec<_>>>()?);
    /// findings.extend(validation.finish()?.collect::<exemel::Result<Vec<_>>>()?);
    /// let report: ValidationReport = findings.into_iter().collect();
    /// assert!(!report.is_valid());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(feature = "std")]
    pub fn byte_validator(&self) -> super::ByteValidator<'_> {
        super::ByteValidator::new(self, ReaderOptions::default())
    }

    /// Returns a session that validates normalized XML events, without a document tree.
    ///
    /// The compilation fixed the phase. Set the parse limits on the producer of the events.
    /// Drain the operation of the `EndDocument` push, then call `finish`.
    /// [`EventValidator`](super::EventValidator) shows a full loop.
    pub fn validate_events(&self) -> super::EventValidator<'_> {
        super::EventValidator::new(self)
    }

    /// Returns a streaming byte-validation session configured with `options`.
    ///
    /// Validates encoded XML bytes using the parse limits and policy in `options`.
    /// The document size limit counts all encoded input bytes, also the bytes that the session
    /// already consumed. This subset does not support auxiliary XML documents.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::SchematronForStreaming;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::stream::ReaderOptions;
    ///
    /// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
    /// ))?)?
    /// .into_result()?;
    ///
    /// let options = ReaderOptions::default().with_max_document_size(16);
    /// let mut validation = schema.byte_validator_with_options(&options)?;
    /// let pushed = validation.push(b"<list><item id='1'/><item id='2'/></list>")?;
    /// assert!(pushed.collect::<exemel::Result<Vec<_>>>().is_err());
    ///
    /// // A session needs resolved namespaces.
    /// assert!(schema.byte_validator_with_options(&ReaderOptions::default().with_namespaces(false)).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`UnsupportedFeature`](crate::ErrorCategory::UnsupportedFeature) error before
    /// any input if `options` turns off namespaces, reports entity references as events, or
    /// turns on recovery.
    #[cfg(feature = "std")]
    pub fn byte_validator_with_options(
        &self,
        options: &ReaderOptions,
    ) -> Result<super::ByteValidator<'_>> {
        options.check_normalized()?;
        Ok(super::ByteValidator::new(self, *options))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DocumentState {
    Initial,
    Started,
    Ended,
}

pub(super) struct EventValidator<'a> {
    schema: &'a Schematron,
    patterns: &'a [PatternPlan],
    candidates: &'a CandidateIndex,
    pattern_work: &'a [usize],
    names: StreamingNames<'a>,
    stack: Vec<Frame>,
    state: DocumentState,
    root_seen: bool,
    doctype_seen: bool,
    budget: MaterializationBudget,
    /// Findings of the latest event, which callers drain before the next event.
    queue: VecDeque<ValidationMessage>,
    #[cfg(test)]
    legacy_locations: bool,
}

impl<'a> EventValidator<'a> {
    pub(super) fn new(checked: &'a SchematronForStreaming) -> Self {
        Self {
            schema: &checked.schema,
            patterns: &checked.patterns,
            candidates: &checked.candidates,
            pattern_work: &checked.pattern_work,
            names: StreamingNames::new(&checked.names),
            stack: Vec::new(),
            state: DocumentState::Initial,
            root_seen: false,
            doctype_seen: false,
            budget: MaterializationBudget::default().with_operation_work_budget(
                Arc::new(U64Cell::new(checked.max_work)),
                "Schematron validation work limit exceeded",
            ),
            queue: VecDeque::new(),
            #[cfg(test)]
            legacy_locations: false,
        }
    }

    /// Validate one event and queue its findings in order.
    ///
    /// Findings queued before an error precede it.
    #[expect(
        clippy::too_many_lines,
        reason = "event state machine keeps validation and finding ordering together"
    )]
    pub(super) fn push(&mut self, event: &XmlEvent<'_>, names: &Interner) -> Result<()> {
        self.budget.charge_work(1)?;
        if names.len() > 4096 {
            return Err(crate::Error::resource_limit(crate::Position::START)
                .with_context("streaming input exceeds 4096 distinct interned names"));
        }
        self.names.prepare(names);
        if self.state == DocumentState::Ended {
            return Err(crate::Error::invalid_state(crate::Position::START)
                .with_context("streaming event after end of document"));
        }
        if self.state == DocumentState::Initial && !matches!(event, XmlEvent::StartDocument { .. })
        {
            return Err(err("streaming input requires a start-document event"));
        }
        let stack = &mut self.stack;
        match event {
            XmlEvent::StartDocument { .. } => {
                if self.state != DocumentState::Initial {
                    return Err(err("duplicate streaming start-document event"));
                }
                self.state = DocumentState::Started;
            }
            XmlEvent::EndDocument => {
                if !self.root_seen || !stack.is_empty() {
                    return Err(err("incomplete streaming document"));
                }
                self.state = DocumentState::Ended;
            }
            XmlEvent::Doctype(_) => {
                if self.root_seen || self.doctype_seen {
                    return Err(err("misplaced streaming doctype event"));
                }
                self.doctype_seen = true;
            }
            XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                ..
            } => {
                if stack.is_empty() {
                    if self.root_seen {
                        return Err(err("multiple streaming document elements"));
                    }
                    self.root_seen = true;
                }
                self.budget.charge(
                    names
                        .resolve(expanded.local)
                        .len()
                        .saturating_add(expanded.namespace.map_or(0, |ns| names.resolve(ns).len()))
                        .saturating_mul(2)
                        .saturating_add(names.resolve(name.local).len())
                        .saturating_add(
                            name.prefix
                                .map_or(0, |prefix| names.resolve(prefix).len() + 1),
                        ),
                )?;
                let current = self.names.expanded(*expanded, names)?;
                let display = self.names.qname(*name, names)?;
                let position = if let Some(parent) = stack.last_mut() {
                    parent.children.next(current)
                } else {
                    1
                };
                let mut rendered_location = None;
                let mut rendered_display = None;
                let prepared = current.as_prepared();
                let candidates = prepared
                    .and_then(|name| self.candidates.get(&(name.namespace, name.local)))
                    .map_or(&[][..], Vec::as_slice);
                let mut next_pattern = 0;
                for candidates in candidates {
                    let pattern_index = candidates.pattern;
                    // Skipped patterns cannot emit findings, so their work can be charged together.
                    if
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When pattern_index == next_pattern, pattern_work[pattern_index] - pattern_work[next_pattern] is 0 and charge_work(0) is a no-op returning Ok(()).")]
                    pattern_index != next_pattern {
                        self.budget.charge_work(
                            self.pattern_work[pattern_index] - self.pattern_work[next_pattern],
                        )?;
                    }
                    next_pattern = pattern_index + 1;
                    let pattern = &self.schema.patterns[pattern_index];
                    let compiled = &self.patterns[pattern_index];
                    let mut next = 0;
                    let mut claimed = false;
                    for &index in &candidates.rules {
                        self.budget
                            .charge_work(compiled.path_work[index] - compiled.path_work[next])?;
                        let rule = &pattern.rules[index];
                        let plan = &compiled.rules[index];
                        next = index + 1;
                        let mut matches = false;
                        for path in &plan.paths {
                            self.budget
                                .charge_work(path.steps.len().saturating_add(1))?;
                            if path.matches(stack, current) {
                                matches = true;
                                break;
                            }
                        }
                        if !matches {
                            continue;
                        }
                        #[cfg(test)]
                        if self.legacy_locations {
                            rendered_location = Some(node_location(
                                stack,
                                current,
                                position,
                                &self.budget,
                                &self.names,
                            )?);
                        }
                        for (assertion, check) in rule.assertions.iter().zip(&plan.checks) {
                            let holds = check.test.evaluate(attributes, names, &self.budget)?;
                            let fired = match assertion.kind {
                                AssertKind::Assert => !holds,
                                AssertKind::Report => holds,
                            };
                            if !fired {
                                continue;
                            }
                            if rendered_location.is_none() {
                                rendered_location = Some(node_location(
                                    stack,
                                    current,
                                    position,
                                    &self.budget,
                                    &self.names,
                                )?);
                            }
                            let node_location = rendered_location
                                .as_deref()
                                .expect("fired node location was built");
                            let display =
                                rendered_display.get_or_insert_with(|| self.names.display(display));
                            self.budget.charge(
                                ValidationMessage::MATERIALIZATION_BYTES
                                    .saturating_add(assertion.test_src.len())
                                    .saturating_add(assertion.id.as_deref().map_or(0, str::len))
                                    .saturating_add(assertion.role.as_deref().map_or(0, str::len))
                                    .saturating_add(node_location.len()),
                            )?;
                            let diagnostics = assertion
                                .diagnostics
                                .slots()
                                .iter()
                                .map(|&index| self.schema.diagnostic(index))
                                .map(|(id, lang, parts)| {
                                    self.budget.charge(
                                        Diagnostic::MATERIALIZATION_BYTES
                                            .saturating_add(id.len())
                                            .saturating_add(lang.as_deref().map_or(0, str::len)),
                                    )?;
                                    Ok(Diagnostic::new(
                                        Arc::clone(id),
                                        render(parts, display, &self.budget)?,
                                        lang.as_ref().map(Arc::clone),
                                    ))
                                })
                                .collect::<Result<Vec<_>>>()?;
                            let properties = assertion
                                .properties
                                .slots()
                                .iter()
                                .map(|&index| self.schema.property(index))
                                .map(|(id, parts)| {
                                    self.budget.charge(
                                        Property::MATERIALIZATION_BYTES.saturating_add(id.len()),
                                    )?;
                                    Ok(Property::new(
                                        Arc::clone(id),
                                        render(parts, display, &self.budget)?,
                                    ))
                                })
                                .collect::<Result<Vec<_>>>()?;
                            self.queue.push_back(ValidationMessage::new(
                                match assertion.kind {
                                    AssertKind::Assert => MessageKind::Assert,
                                    AssertKind::Report => MessageKind::Report,
                                },
                                assertion.id.as_ref().map(Arc::clone),
                                assertion.role.as_ref().map(Arc::clone),
                                Arc::clone(&assertion.test_src),
                                node_location.to_string(),
                                render(&assertion.message, display, &self.budget)?,
                                diagnostics,
                                properties,
                            ));
                        }
                        claimed = true;
                        break;
                    }
                    if !claimed {
                        self.budget.charge_work(
                            compiled.path_work[compiled.rules.len()] - compiled.path_work[next],
                        )?;
                    }
                }
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When next_pattern == self.patterns.len(), the work difference is 0 and charge_work(0) is a no-op returning Ok(()).")]
                next_pattern != self.patterns.len() {
                    self.budget.charge_work(
                        self.pattern_work[self.patterns.len()] - self.pattern_work[next_pattern],
                    )?;
                }
                stack.push(Frame {
                    name: current,
                    display,
                    position,
                    children: SiblingCounts::Empty,
                });
            }
            XmlEvent::EndElement { name, expanded } => {
                self.budget.charge(
                    names
                        .resolve(expanded.local)
                        .len()
                        .saturating_add(expanded.namespace.map_or(0, |ns| names.resolve(ns).len()))
                        .saturating_add(names.resolve(name.local).len())
                        .saturating_add(
                            name.prefix
                                .map_or(0, |prefix| names.resolve(prefix).len().saturating_add(1)),
                        ),
                )?;
                let current = self.names.expanded(*expanded, names)?;
                let display = self.names.qname(*name, names)?;
                if stack.last().is_none_or(|frame| {
                    frame.name != current
                        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Identical QName keys always render identically, so differing rendered strings already imply differing keys.")]
                        || (frame.display != display
                            && self.names.display(frame.display) != self.names.display(display))
                }) {
                    return Err(err("mismatched streaming end-element event"));
                }
                stack.pop();
            }
            XmlEvent::EntityReference(_) => {
                return Err(crate::Error::unsupported_feature(crate::Position::START)
                    .with_context("streaming validation does not support unresolved entities"));
            }
            XmlEvent::Text(text) => {
                if stack.is_empty()
                    && !text
                        .as_str()
                        .chars()
                        .all(|ch| matches!(ch, ' ' | '\t' | '\r' | '\n'))
                {
                    return Err(err("streaming character data outside document element"));
                }
            }
            XmlEvent::CData(_) if stack.is_empty() => {
                return Err(err("streaming CDATA outside document element"));
            }
            _ => {}
        }
        Ok(())
    }

    /// The oldest queued finding.
    pub(super) fn pop_message(&mut self) -> Option<ValidationMessage> {
        self.queue.pop_front()
    }

    /// Validate one event and suspend once for each finding, then report any error.
    pub(super) async fn push_and_deliver(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        sink: &MessageOutput,
    ) -> Result<()> {
        let result = self.push(event, names);
        while let Some(message) = self.queue.pop_front() {
            sink.deliver(message).await;
        }
        result
    }

    pub(super) fn finish(self) -> Result<()> {
        if
        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "The sole Ended transition rejects a nonempty stack before changing state.")]
        self.state != DocumentState::Ended || !self.stack.is_empty() {
            return Err(err("incomplete streaming document"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::slice;

    #[test]
    fn boolean_operands_do_not_consume_parenthesis_depth_at_the_limit() {
        let schema =
            crate::schematron::test_compile::compile_schema("<schema/>", |_| None).expect("schema");
        for operation in ["or", "and"] {
            let source = format!(
                "{}true() {operation} false(){}",
                "(".repeat(31),
                ")".repeat(31)
            );
            let expression = parse_test(&source, &schema).expect("31 nested parentheses are legal");
            match operation {
                "or" => assert!(matches!(expression, Test::Or(_, _))),
                _ => assert!(matches!(expression, Test::And(_, _))),
            }
        }
    }

    #[test]
    fn streaming_path_namespace_and_local_interning_return_admission_errors() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><ns prefix='p' uri='urn:gamma:test'/></schema>",
            |_| None,
        )
        .expect("valid schema");
        for namespace_admitted in [false, true] {
            let mut names = Interner::new();
            if namespace_admitted {
                names.intern("urn:gamma:test");
            }
            names.set_capacity_limits(u32::MAX as usize, names.stored_bytes());
            assert_eq!(
                parse_paths("p:fresh_local", &schema, &mut names)
                    .expect_err("interner admission is exhausted")
                    .category(),
                crate::ErrorCategory::ResourceLimit
            );
        }
        assert_eq!(
            parse_paths("p:fresh_local", &schema, &mut Interner::new())
                .expect("fresh interner admits the path")
                .len(),
            1
        );
    }
    use crate::xpath::XPath;
    use alloc::vec;

    fn checked_fixture(source: &str) -> SchematronForStreaming {
        let schema = crate::schematron::test_compile::compile_schema(source, |_| None)
            .expect("fixture schema");
        SchematronForStreaming::check(schema, "#ALL").expect("streamable fixture")
    }

    #[test]
    fn con75_schematron_clones_share_plans_and_keep_validation_sessions_independent() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern><rule context='item'><assert test='@id'>missing id</assert></rule></pattern></schema>",
            |_| None,
        ).expect("schema");
        let cloned = schema.clone();
        assert!(Arc::ptr_eq(&schema.patterns, &cloned.patterns));
        assert!(Arc::ptr_eq(
            &schema.shared_contexts,
            &cloned.shared_contexts
        ));
        let streaming = SchematronForStreaming::check(schema.clone(), "#ALL").expect("streamable");
        let streaming_clone = streaming.clone();
        assert!(Arc::ptr_eq(&streaming.patterns, &streaming_clone.patterns));
        assert!(Arc::ptr_eq(&streaming.names, &streaming_clone.names));
        drop(schema);
        for (engine, stream, xml, expected) in [
            (&cloned, &streaming, "<item/>", 1),
            (&cloned, &streaming_clone, "<item id='present'/>", 0),
        ] {
            let document = crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(xml),
            )
            .expect("document");
            let findings = engine
                .validate(&document)
                .try_fold(0, |count, item| {
                    item.map(|item| {
                        assert!(matches!(
                            item,
                            crate::schematron::ValidationItem::Message(message)
                                if message.text() == "missing id"
                        ));
                        count + 1
                    })
                })
                .expect("validation");
            assert_eq!(findings, expected);
            let mut reader = crate::stream::adapters::StringEventReader::from_str(xml);
            let mut session = stream.validate_events();
            let mut findings = 0;
            while let Some(event) = reader.next_event() {
                findings += session
                    .push(&event.expect("event"))
                    .expect("validation")
                    .count();
            }
            session.finish().expect("finish");
            assert_eq!(findings, expected);
        }
    }

    #[test]
    fn streaming_test_limits_distinguish_exact_bytes_nesting_and_invalid_prefix_spellings() {
        let mut schema =
            crate::schematron::test_compile::compile_schema("<schema/>", |_| None).expect("schema");
        Arc::make_mut(&mut schema.namespace_environment).insert(
            CompactString::new("bad prefix"),
            CompactString::new("urn:bad"),
        );
        Name::parse("bad prefix:valid", &schema).expect_err("invalid prefix spelling");
        let mut parser = Parser {
            rest: " \t valid = 'value'",
            schema: &schema,
        };
        assert_eq!(
            parser.name().expect("leading name whitespace").local,
            "valid"
        );
        for bytes in [4095, 4096, 4097] {
            let source = format!("true(){}", " ".repeat(bytes - "true()".len()));
            let result = parse_test(&source, &schema);
            if bytes > 4096 {
                assert_eq!(
                    result.expect_err("oversize test").context(),
                    Some("streaming assertion test exceeds 4096 bytes")
                );
            } else {
                assert!(matches!(
                    result.expect("admitted boundary"),
                    Test::Constant(true)
                ));
            }
        }
        for depth in [30, 31, 32] {
            let source = format!("{}true(){}", "(".repeat(depth), ")".repeat(depth));
            let result = parse_test(&source, &schema);
            if depth == 32 {
                assert_eq!(
                    result.expect_err("nested atom limit").context(),
                    Some("streaming expression nesting exceeds 32")
                );
            } else {
                assert!(matches!(
                    result.expect("exact nesting"),
                    Test::Constant(true)
                ));
            }
        }
    }

    #[test]
    fn streaming_keywords_do_not_consume_any_xml_name_continuation_character() {
        let schema =
            crate::schematron::test_compile::compile_schema("<schema/>", |_| None).expect("schema");
        for suffix in ["1", "x", "é", "_", "-", ":"] {
            let source = format!("and{suffix}");
            let mut parser = Parser {
                rest: &source,
                schema: &schema,
            };
            assert!(!parser.keyword("and"));
            assert_eq!(parser.rest, source);
        }
        let mut parser = Parser {
            rest: "and(",
            schema: &schema,
        };
        assert!(parser.keyword("and"));
        assert_eq!(parser.rest, "(");
        parse_test("@x or (", &schema).expect_err("unterminated disjunction");
    }

    #[cfg(feature = "std")]
    #[test]
    fn checked_streaming_plans_freeze_names_trim_inactive_pattern_slack_and_reserve_prefix_work() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><phase id='none'/><pattern><rule context='r'/><rule context='n'/></pattern></schema>", |_| None
        ).expect("schema");
        let (checked, work) = crate::dom::campaign_work::observe(|| {
            SchematronForStreaming::check(schema, "none").expect("inactive plan")
        });
        assert!(checked.names.is_frozen());
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::SchematronPlanGrowth));
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern><rule context='r'/><rule context='n'/></pattern></schema>",
            |_| None,
        )
        .expect("schema");
        let (checked, work) = crate::dom::campaign_work::observe(|| {
            SchematronForStreaming::check(schema, "#ALL").expect("active plan")
        });
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::SchematronPlanGrowth));
        assert_eq!(&*checked.patterns[0].path_work, &[0, 2, 4]);
    }

    #[test]
    fn streaming_exact_work_bounds_account_for_skipped_patterns_and_unclaimed_trailing_rules() {
        use crate::stream::adapters::StringEventReader;
        let skipped_schema = "<schema>\
            <pattern><rule context='target'><assert test='true()'>ok</assert></rule></pattern>\
            <pattern><rule context='other'><assert test='true()'>ok</assert></rule></pattern>\
            <pattern><rule context='target'><assert test='true()'>ok</assert></rule></pattern>\
        </schema>";
        let unlimited = SchematronForStreaming::compile_with_options(
            crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(skipped_schema))
                .expect("schema"),
            SchematronForStreamingOptions::default().with_max_work(1000),
        )
        .expect("compile")
        .into_result()
        .expect("streamable");
        assert_eq!(&*unlimited.pattern_work, &[0, 2, 4, 6]);
        let run = |xml: &str, max_work: u64| {
            let compiled = SchematronForStreaming::compile_with_options(
                crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(skipped_schema))
                    .expect("schema"),
                SchematronForStreamingOptions::default().with_max_work(max_work),
            )
            .expect("compile")
            .into_result()
            .expect("streamable");
            compiled.validate_str(xml)
        };
        let exact_work = (1..=64u64)
            .find(|&limit| run("<target/>", limit).is_ok())
            .expect("bounded work succeeds");
        assert_eq!(exact_work, 42, "exact skipped-pattern work count");
        for limit in 1..exact_work {
            let err = run("<target/>", limit).expect_err("under exact work must fail");
            assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        }

        let trailing_schema = "<schema>\
            <pattern>\
                <rule context='a/target'><assert test='true()'>ok</assert></rule>\
                <rule context='other'><assert test='true()'>ok</assert></rule>\
            </pattern>\
        </schema>";
        let run_trailing = |max_work: u64| {
            let compiled = SchematronForStreaming::compile_with_options(
                crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(trailing_schema))
                    .expect("schema"),
                SchematronForStreamingOptions::default().with_max_work(max_work),
            )
            .expect("compile")
            .into_result()
            .expect("streamable");
            compiled.validate_str("<b><target/></b>")
        };
        let exact_trailing = (1..=128u64)
            .find(|&limit| run_trailing(limit).is_ok())
            .expect("bounded work succeeds");
        // Verify exact work bound (kills claimed = true, !claimed -> false) and sweep every smaller
        // allowance (kills ? on trailing charge_work).
        assert_eq!(
            exact_trailing, 51,
            "exact unclaimed trailing-rule work count"
        );
        for limit in 1..exact_trailing {
            let err = run_trailing(limit)
                .expect_err("under exact trailing work must fail with ResourceLimit");
            assert_eq!(err.category(), crate::ErrorCategory::ResourceLimit);
        }
    }

    #[cfg(feature = "std")]
    #[test]
    #[expect(
        clippy::panic,
        reason = "unexpected parser steps fail this framing test"
    )]
    fn streaming_locations_reserve_the_complete_ancestor_path_before_rendering() {
        let checked = checked_fixture("<schema><pattern><rule context='r'/></pattern></schema>");
        let mut validator = EventValidator::new(&checked);
        let mut reader = crate::reader::PushReader::new();
        let xml = "<r><r><r><r><r><r><r><r><r><r><r><r>";
        loop {
            match reader.next_event(xml, false) {
                crate::reader::PushReaderStep::Event(event) => validator
                    .push(&event, reader.interner())
                    .expect("open ancestor"),
                crate::reader::PushReaderStep::NeedMore => break,
                _ => panic!("the incomplete reader must stop after complete open tags"),
            }
        }
        let current = validator.stack.last().expect("ancestor").name;
        let (path, work) = crate::dom::campaign_work::observe(|| {
            node_location(
                &validator.stack,
                current,
                1,
                &MaterializationBudget::default(),
                &validator.names,
            )
            .expect("path")
        });
        assert_eq!(
            path,
            "/*[local-name()='r'][namespace-uri()=''][1]".repeat(13)
        );
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::SchematronPathGrowth));
    }

    #[test]
    fn diagnostic_without_language_charges_only_its_metadata_and_identifier() {
        let plain = checked_fixture(
            "<schema><pattern><rule context='r'><report test='true()'>message</report></rule></pattern></schema>",
        );
        let diagnostic = checked_fixture(
            "<schema><pattern><rule context='r'><report test='true()' diagnostics='d'>message</report></rule></pattern><diagnostics><diagnostic id='d'/></diagnostics></schema>",
        );
        let mut names = Interner::new();
        let local = names.intern("r");
        let charge = |checked| {
            let mut validator = EventValidator::new(checked);
            validator
                .push(&XmlEvent::StartDocument { declaration: None }, &names)
                .expect("start");
            validator.budget = MaterializationBudget::new(4096);
            validator
                .push(
                    &XmlEvent::StartElement {
                        name: crate::QName::local(local),
                        expanded: ExpandedName::no_namespace(local),
                        attributes: Vec::new(),
                        namespaces: Vec::new(),
                        empty: false,
                    },
                    &names,
                )
                .expect("report");
            assert_eq!(validator.queue.len(), 1);
            4096 - validator.budget.remaining()
        };
        assert_eq!(
            charge(&diagnostic) - charge(&plain),
            Diagnostic::MATERIALIZATION_BYTES + "d".len()
        );
    }

    #[test]
    fn streaming_end_names_compare_their_rendered_qualified_names() {
        let checked =
            checked_fixture("<schema><pattern><rule context='other'/></pattern></schema>");
        let mut names = Interner::new();
        let local = names.intern("r");
        let raw = names.intern("p:r");
        let prefix = names.intern("p");
        let expanded = ExpandedName::no_namespace(local);
        let mut validator = EventValidator::new(&checked);
        validator
            .push(&XmlEvent::StartDocument { declaration: None }, &names)
            .expect("start");
        validator
            .push(
                &XmlEvent::StartElement {
                    name: crate::QName::local(raw),
                    expanded,
                    attributes: Vec::new(),
                    namespaces: Vec::new(),
                    empty: false,
                },
                &names,
            )
            .expect("raw display name");
        validator
            .push(
                &XmlEvent::EndElement {
                    name: crate::QName {
                        prefix: Some(prefix),
                        local,
                    },
                    expanded,
                },
                &names,
            )
            .expect("same displayed name");
        validator.push(&XmlEvent::EndDocument, &names).expect("end");
        validator.finish().expect("complete document");
    }

    #[test]
    fn streaming_name_admission_errors_are_returned_at_each_element_boundary() {
        let checked = checked_fixture("<schema><pattern><rule context='item'/></pattern></schema>");
        let mut names = Interner::new();
        let local = names.intern("item");
        let prefix = names.intern("not-prepared-prefix");
        let namespace = names.intern("urn:not-prepared");
        let start = XmlEvent::StartElement {
            name: crate::QName::local(local),
            expanded: ExpandedName::no_namespace(local),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        };
        for at_end in [false, true] {
            for qualified in [false, true] {
                let mut validator = EventValidator::new(&checked);
                validator
                    .push(&XmlEvent::StartDocument { declaration: None }, &names)
                    .expect("start");
                if at_end {
                    validator.push(&start, &names).expect("root");
                }
                validator.names.set_instance_name_limit(0);
                let name = crate::QName {
                    prefix: qualified.then_some(prefix),
                    local,
                };
                let expanded = ExpandedName::new((!qualified).then_some(namespace), local);
                let event = if at_end {
                    XmlEvent::EndElement { name, expanded }
                } else {
                    XmlEvent::StartElement {
                        name,
                        expanded,
                        attributes: Vec::new(),
                        namespaces: Vec::new(),
                        empty: false,
                    }
                };
                let error = validator.push(&event, &names).expect_err("name admission");
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
            }
        }
    }

    #[test]
    fn streaming_end_headers_charge_the_complete_qualified_name() {
        let checked =
            checked_fixture("<schema><pattern><rule context='other'/></pattern></schema>");
        let mut names = Interner::new();
        let local = names.intern("item");
        let prefix = names.intern("prefix");
        let namespace = names.intern("urn:test");
        let name = crate::QName {
            prefix: Some(prefix),
            local,
        };
        let expanded = ExpandedName::new(Some(namespace), local);
        let start = XmlEvent::StartElement {
            name,
            expanded,
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        };
        let end = XmlEvent::EndElement { name, expanded };
        let required = "item".len() + "urn:test".len() + "prefix:item".len();
        for maximum in [required - 1, required, required + 1] {
            let mut validator = EventValidator::new(&checked);
            validator
                .push(&XmlEvent::StartDocument { declaration: None }, &names)
                .expect("start");
            validator.push(&start, &names).expect("root");
            validator.budget = MaterializationBudget::new(maximum);
            let result = validator.push(&end, &names);
            if maximum < required {
                assert_eq!(
                    result.expect_err("qualified-name budget").category(),
                    crate::ErrorCategory::ResourceLimit
                );
            } else {
                result.expect("qualified name fits");
                validator.push(&XmlEvent::EndDocument, &names).expect("end");
                validator.finish().expect("complete document");
            }
        }
    }

    #[test]
    fn streaming_end_names_must_match_both_namespace_and_lexical_prefix() {
        let checked =
            checked_fixture("<schema><pattern><rule context='other'/></pattern></schema>");
        let mut names = Interner::new();
        let local = names.intern("item");
        let prefix = names.intern("p");
        let other_prefix = names.intern("q");
        let namespace = names.intern("urn:a");
        let other_namespace = names.intern("urn:b");
        for (end_prefix, end_namespace) in [(prefix, other_namespace), (other_prefix, namespace)] {
            let mut validator = EventValidator::new(&checked);
            validator
                .push(&XmlEvent::StartDocument { declaration: None }, &names)
                .expect("start");
            validator
                .push(
                    &XmlEvent::StartElement {
                        name: crate::QName {
                            prefix: Some(prefix),
                            local,
                        },
                        expanded: ExpandedName::new(Some(namespace), local),
                        attributes: Vec::new(),
                        namespaces: Vec::new(),
                        empty: false,
                    },
                    &names,
                )
                .expect("root");
            let error = validator
                .push(
                    &XmlEvent::EndElement {
                        name: crate::QName {
                            prefix: Some(end_prefix),
                            local,
                        },
                        expanded: ExpandedName::new(Some(end_namespace), local),
                    },
                    &names,
                )
                .expect_err("mismatched end");
            assert_eq!(
                error.context(),
                Some("mismatched streaming end-element event")
            );
        }
    }

    #[test]
    fn streaming_document_edges_allow_only_xml_whitespace_text_and_never_cdata() {
        let checked = checked_fixture("<schema><pattern><rule context='r'/></pattern></schema>");
        let mut names = Interner::new();
        let local = names.intern("r");
        for after_root in [false, true] {
            for (event, diagnostic) in [
                (XmlEvent::Text(crate::XmlText::from(" \t\r\n")), None),
                (
                    XmlEvent::Text(crate::XmlText::from(" \tx")),
                    Some("streaming character data outside document element"),
                ),
                (
                    XmlEvent::CData(crate::XmlText::from(" ")),
                    Some("streaming CDATA outside document element"),
                ),
            ] {
                let mut validator = EventValidator::new(&checked);
                validator
                    .push(&XmlEvent::StartDocument { declaration: None }, &names)
                    .expect("start");
                if after_root {
                    validator
                        .push(
                            &XmlEvent::StartElement {
                                name: crate::QName::local(local),
                                expanded: ExpandedName::no_namespace(local),
                                attributes: Vec::new(),
                                namespaces: Vec::new(),
                                empty: false,
                            },
                            &names,
                        )
                        .expect("root");
                    validator
                        .push(
                            &XmlEvent::EndElement {
                                name: crate::QName::local(local),
                                expanded: ExpandedName::no_namespace(local),
                            },
                            &names,
                        )
                        .expect("root end");
                }
                match diagnostic {
                    Some(message) => assert_eq!(
                        validator.push(&event, &names).expect_err(message).context(),
                        Some(message)
                    ),
                    None => validator.push(&event, &names).expect("whitespace"),
                }
            }
        }
    }

    #[test]
    fn prepared_pattern_indexes_retain_only_live_capacity_and_unique_rule_candidates() {
        let mut names = Interner::new();
        let root = ExpandedName::no_namespace(names.intern("root"));
        let a = ExpandedName::no_namespace(names.intern("a"));
        let b = ExpandedName::no_namespace(names.intern("b"));
        let path = |steps: &[ExpandedName]| {
            let mut retained = Vec::with_capacity(16);
            retained.extend_from_slice(steps);
            Path {
                absolute: false,
                steps: retained,
            }
        };
        let mut rules = Vec::with_capacity(64);
        for paths in [
            vec![path(&[root, a]), path(&[a]), path(&[b])],
            vec![path(&[a])],
        ] {
            let mut oversized_paths = Vec::with_capacity(16);
            oversized_paths.extend(paths);
            let mut checks = Vec::with_capacity(16);
            checks.push(Check {
                test: Test::Constant(false),
            });
            rules.push(RulePlan {
                paths: oversized_paths,
                checks,
            });
        }
        let mut candidates = CandidateIndex::new();
        let plan = PatternPlan::new(rules, 0, &mut candidates);
        assert_eq!(&*plan.path_work, &[0, 7, 9]);
        assert_eq!(candidates[&(None, a.local)][0].rules, [0, 1]);
        assert_eq!(candidates[&(None, b.local)][0].rules, [0]);
        assert_eq!(plan.rules.capacity(), plan.rules.len());
        for rule in &plan.rules {
            assert_eq!(rule.paths.capacity(), rule.paths.len());
            assert_eq!(rule.checks.capacity(), rule.checks.len());
            for path in &rule.paths {
                assert_eq!(path.steps.capacity(), path.steps.len());
            }
        }
    }

    #[test]
    fn streamed_tests_propagate_work_exhaustion_at_each_expression_operand() {
        let mut names = Interner::new();
        let atom = names.intern("id");
        let attribute = Attribute {
            name: crate::QName::local(atom),
            expanded: ExpandedName::no_namespace(atom),
            value: "value".into(),
        };
        let name = || Name {
            namespace: String::new(),
            local: String::from("id"),
        };
        let cases = [
            (Test::Present(name()), 1),
            (Test::Equal(name(), String::from("value"), true), 1),
            (Test::Not(Box::new(Test::Constant(true))), 1),
            (
                Test::And(
                    Box::new(Test::Constant(true)),
                    Box::new(Test::Constant(true)),
                ),
                1,
            ),
            (
                Test::And(
                    Box::new(Test::Constant(true)),
                    Box::new(Test::Constant(true)),
                ),
                2,
            ),
            (
                Test::Or(
                    Box::new(Test::Constant(false)),
                    Box::new(Test::Constant(false)),
                ),
                1,
            ),
            (
                Test::Or(
                    Box::new(Test::Constant(false)),
                    Box::new(Test::Constant(false)),
                ),
                2,
            ),
        ];
        for (test, allowance) in cases {
            let budget = MaterializationBudget::default().with_operation_work_budget(
                Arc::new(U64Cell::new(allowance)),
                "streaming expression work",
            );
            assert_eq!(
                test.evaluate(slice::from_ref(&attribute), &names, &budget)
                    .expect_err("the selected operand exceeds its work allowance")
                    .context(),
                Some("streaming expression work")
            );
        }
        for (test, expected) in [
            (
                Test::And(
                    Box::new(Test::Constant(false)),
                    Box::new(Test::Constant(true)),
                ),
                false,
            ),
            (
                Test::Or(
                    Box::new(Test::Constant(true)),
                    Box::new(Test::Constant(false)),
                ),
                true,
            ),
        ] {
            let budget = MaterializationBudget::default()
                .with_operation_work_budget(Arc::new(U64Cell::new(2)), "streaming expression work");
            assert_eq!(
                test.evaluate(slice::from_ref(&attribute), &names, &budget)
                    .expect("short-circuited operand is not charged"),
                expected
            );
        }
    }

    #[test]
    fn skipped_rule_work_is_charged_without_recharging_a_processed_rule() {
        for (rules, allowance, succeeds) in [
            ("<rule context='other/a'/><rule context='r'/>", 4, false),
            ("<rule context='other/a'/>", 4, false),
            ("<rule context='ancestor/r'/>", 7, true),
        ] {
            let checked = checked_fixture(&format!("<schema><pattern>{rules}</pattern></schema>"));
            let mut names = Interner::new();
            let local = names.intern("r");
            let mut validator = EventValidator::new(&checked);
            validator
                .push(&XmlEvent::StartDocument { declaration: None }, &names)
                .expect("start");
            validator.budget = MaterializationBudget::default().with_operation_work_budget(
                Arc::new(U64Cell::new(allowance)),
                "Schematron validation work limit exceeded",
            );
            let result = validator.push(
                &XmlEvent::StartElement {
                    name: crate::QName::local(local),
                    expanded: ExpandedName::no_namespace(local),
                    attributes: Vec::new(),
                    namespaces: Vec::new(),
                    empty: false,
                },
                &names,
            );
            if succeeds {
                result.expect("only unprocessed rules are charged");
                assert!(validator.queue.is_empty());
            } else {
                assert_eq!(
                    result.expect_err("skipped-rule work").context(),
                    Some("Schematron validation work limit exceeded")
                );
            }
        }
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn eager_and_lazy_locations_charge_one_path_for_multiple_findings() {
        let checked = checked_fixture(
            "<schema><pattern><rule context='r'><report test='true()'>one</report><report test='true()'>two</report></rule></pattern></schema>",
        );
        let mut names = Interner::new();
        let local = names.intern("r");
        let run = |legacy| {
            let mut validator = EventValidator::new(&checked);
            validator.legacy_locations = legacy;
            validator
                .push(&XmlEvent::StartDocument { declaration: None }, &names)
                .expect("start");
            validator
                .push(
                    &XmlEvent::StartElement {
                        name: crate::QName::local(local),
                        expanded: ExpandedName::no_namespace(local),
                        attributes: Vec::new(),
                        namespaces: Vec::new(),
                        empty: false,
                    },
                    &names,
                )
                .expect("root");
            let findings = validator
                .queue
                .iter()
                .map(|message| message.text().to_string())
                .collect::<Vec<_>>();
            (findings, validator.budget.remaining())
        };
        let eager = run(true);
        assert_eq!(eager.0, ["one", "two"]);
        assert_eq!(eager, run(false));
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn eager_location_errors_are_returned_even_without_a_fired_assertion() {
        let checked = checked_fixture(
            "<schema><pattern><rule context='r'><assert test='true()'>unused</assert></rule></pattern></schema>",
        );
        let mut names = Interner::new();
        let local = names.intern("r");
        let mut validator = EventValidator::new(&checked);
        validator.legacy_locations = true;
        validator
            .push(&XmlEvent::StartDocument { declaration: None }, &names)
            .expect("start");
        validator.budget = MaterializationBudget::new("r".len() + "r".len() + "r".len());
        let error = validator
            .push(
                &XmlEvent::StartElement {
                    name: crate::QName::local(local),
                    expanded: ExpandedName::no_namespace(local),
                    attributes: Vec::new(),
                    namespaces: Vec::new(),
                    empty: false,
                },
                &names,
            )
            .expect_err("eager location budget");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert!(validator.queue.is_empty());
    }

    #[test]
    fn streaming_expression_nesting_has_an_exact_boundary_for_both_forms() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern><rule context='item'><assert test='true()'>ok</assert></rule></pattern></schema>",
            |_| None,
        ).expect("schema");
        for prefix in ["(", "not("] {
            for depth in [30, 31, 32, 33] {
                let expression = format!("{}true(){}", prefix.repeat(depth), ")".repeat(depth));
                let result = parse_test(&expression, &schema);
                if depth < 32 {
                    result.expect("nesting fits");
                } else {
                    let error = result.expect_err("nesting limit");
                    assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                    assert_eq!(
                        error.context(),
                        Some("streaming expression nesting exceeds 32")
                    );
                }
            }
        }
        for expression in [
            "@id != unquoted",
            "@id != 'unterminated",
            "not(@id != unquoted)",
            "(@id != 'unterminated)",
        ] {
            assert!(parse_test(expression, &schema).is_err(), "{expression}");
        }
    }

    #[test]
    fn malformed_event_sequences_report_the_specific_framing_error() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern><rule context='r'><assert test='true()'>ok</assert></rule></pattern></schema>",
            |_| None,
        )
        .expect("schema");
        let checked = SchematronForStreaming::check(schema, "#ALL").expect("streamable");
        let mut names = Interner::new();
        let local = names.intern("r");
        let start = XmlEvent::StartDocument { declaration: None };
        let root = XmlEvent::StartElement {
            name: crate::QName::local(local),
            expanded: ExpandedName::no_namespace(local),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        };
        let end = XmlEvent::EndElement {
            name: crate::QName::local(local),
            expanded: ExpandedName::no_namespace(local),
        };
        for (events, expected) in [
            (
                vec![root.clone()],
                "streaming input requires a start-document event",
            ),
            (
                vec![start.clone(), start.clone()],
                "duplicate streaming start-document event",
            ),
            (
                vec![start.clone(), XmlEvent::EndDocument],
                "incomplete streaming document",
            ),
            (
                vec![start.clone(), root.clone(), XmlEvent::EndDocument],
                "incomplete streaming document",
            ),
            (
                vec![start.clone(), root.clone(), end.clone(), root.clone()],
                "multiple streaming document elements",
            ),
            (
                vec![
                    start,
                    root,
                    end,
                    XmlEvent::EndDocument,
                    XmlEvent::EndDocument,
                ],
                "streaming event after end of document",
            ),
        ] {
            let mut validator = EventValidator::new(&checked);
            let (last, prefix) = events.split_last().expect("nonempty case");
            for event in prefix {
                validator.push(event, &names).expect("valid prefix");
            }
            let error = validator.push(last, &names).expect_err(expected);
            assert_eq!(error.context(), Some(expected));
        }
    }

    #[test]
    fn prefixed_element_headers_charge_the_exact_qualified_name_size() {
        let schema = crate::schematron::test_compile::compile_schema(
            "<schema><pattern><rule context='other'><assert test='true()'>ok</assert></rule></pattern></schema>",
            |_| None,
        )
        .expect("schema");
        let checked = SchematronForStreaming::check(schema, "#ALL").expect("streamable");
        let mut names = Interner::new();
        let prefix = names.intern("prefix");
        let local = names.intern("root");
        let namespace = names.intern("urn:root");
        let root = XmlEvent::StartElement {
            name: crate::QName {
                prefix: Some(prefix),
                local,
            },
            expanded: ExpandedName::new(Some(namespace), local),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        };
        let required = 2 * ("root".len() + "urn:root".len()) + "root".len() + "prefix".len() + 1;
        for limit in [required - 1, required, required + 1] {
            let mut validator = EventValidator::new(&checked);
            validator.budget = MaterializationBudget::new(limit);
            validator
                .push(&XmlEvent::StartDocument { declaration: None }, &names)
                .expect("start");
            let result = validator.push(&root, &names);
            if limit < required {
                assert_eq!(
                    result.expect_err("header budget").category(),
                    crate::ErrorCategory::ResourceLimit
                );
            } else {
                result.expect("header fits");
            }
        }
    }

    #[test]
    fn streaming_name_limit_admits_exactly_4096_interned_names() {
        let checked = SchematronForStreaming::compile(
            crate::dom::ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                r#"<schema><pattern><rule context="item"><assert test="@id">no id</assert></rule></pattern></schema>"#,
            ))
            .expect("valid fixture schema"),
        )
        .expect("schema compilation succeeds")
        .into_result()
        .expect("streamable schema");
        let mut names = Interner::default();
        while names.len() < 4096 {
            let _ = names.intern(format!("item{}", names.len()));
        }
        let start = XmlEvent::StartDocument { declaration: None };
        EventValidator::new(&checked)
            .push(&start, &names)
            .expect("exactly 4096 names are allowed");
        let _ = names.intern("one-more");
        let error = EventValidator::new(&checked)
            .push(&start, &names)
            .expect_err("the 4097th name must be rejected");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(
            error.context(),
            Some("streaming input exceeds 4096 distinct interned names")
        );
    }

    #[test]
    #[should_panic(expected = "message expressions rejected during setup")]
    fn rendering_unchecked_dynamic_messages_fails_explicitly() {
        let _ = render(
            &[MsgPart::ValueOf(
                XPath::compile("@id").expect("valid XPath"),
            )],
            "item",
            &MaterializationBudget::default(),
        );
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    #[expect(clippy::panic, reason = "an unexpected parser step fails the test")]
    fn legacy_locations_report_the_same_findings() {
        use crate::reader::{PushReader, PushReaderStep};

        let checked = SchematronForStreaming::compile(
            crate::dom::ReadOnlyDocument::parse(crate::stream::adapters::StringEventReader::from_str(
                r#"<schema><pattern><rule context="item"><assert test="@id">no id</assert></rule></pattern></schema>"#,
            ))
            .expect("valid fixture schema"),
        )
        .expect("compiles")
        .into_result()
        .expect("streamable schema");
        let run = |legacy: bool| {
            let mut validator = EventValidator::new(&checked);
            validator.legacy_locations = legacy;
            let mut reader = PushReader::new();
            let input = "<list><item/><item id='1'/><list><item/></list></list>";
            let mut findings = Vec::new();
            loop {
                match reader.next_event(input, true) {
                    PushReaderStep::Event(event) => {
                        validator
                            .push(&event, reader.interner())
                            .expect("validation succeeds");
                        findings.extend(validator.queue.drain(..).map(|m| format!("{m:?}")));
                    }
                    PushReaderStep::Eof => break,
                    other => panic!("unexpected parser step {other:?}"),
                }
            }
            validator.finish().expect("complete document");
            findings
        };
        let legacy = run(true);
        assert_eq!(legacy.len(), 2, "{legacy:?}");
        assert_eq!(legacy, run(false));
    }

    #[test]
    fn streaming_paths_enforce_depth_parent_order_and_absolute_roots() {
        for (context, source, count) in [
            ("a/b/c", "<a><b><c/></b></a>", 1),
            ("a/b/c", "<c/>", 0),
            ("a/b/c", "<b><c/></b>", 0),
            ("/a/b/c", "<a><b><c/></b></a>", 1),
            ("/a/b/c", "<x><a><b><c/></b></a></x>", 0),
        ] {
            let checked = checked_fixture(&format!(
                "<schema><pattern><rule context='{context}'><report test='true()'>hit</report></rule></pattern></schema>"
            ));
            let mut reader = crate::stream::adapters::StringEventReader::from_str(source);
            let mut validator = EventValidator::new(&checked);
            let mut found = 0;
            while let Some(event) = reader.next_raw_event() {
                validator
                    .push(&event.expect("valid XML event"), reader.interner())
                    .expect("validation succeeds");
                found += validator.queue.len();
                validator.queue.clear();
            }
            assert_eq!(found, count, "{context} on {source}");
        }
    }

    #[test]
    fn streaming_context_byte_limit_admits_exactly_4096_bytes() {
        let schema = crate::schematron::test_compile::compile_schema("<schema/>", |_| None)
            .expect("valid schema");
        for bytes in [4095, 4096, 4097] {
            let source = format!("item{}", " ".repeat(bytes - "item".len()));
            let result = parse_paths(&source, &schema, &mut Interner::new());
            if bytes <= 4096 {
                assert_eq!(result.expect("context within the byte limit").len(), 1);
            } else {
                let error = result.expect_err("context exceeds the byte limit");
                assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
                assert_eq!(
                    error.context(),
                    Some("streaming rule context exceeds 4096 bytes")
                );
            }
        }
    }

    #[test]
    fn streaming_rejects_each_global_workspace_feature_with_its_specific_error() {
        for source in [
            "<schema><pattern><rule context='item'><let name='fragment'><entry/></let><assert test='true()'>ok</assert></rule></pattern></schema>",
            "<schema><pattern><rule context='item'><assert test=\"count(document('aux.xml')) = 0\">ok</assert></rule></pattern></schema>",
            "<schema><phase id='p'><let name='phase_value' value='1'/></phase><pattern><rule context='item'><assert test='true()'>ok</assert></rule></pattern></schema>",
        ] {
            let schema = crate::schematron::test_compile::compile_schema(source, |_| None)
                .expect("valid schema");
            let error = SchematronForStreaming::check(schema, "#ALL")
                .expect_err("workspace feature is not supported");
            assert_eq!(
                error.context(),
                Some("streaming validation does not support global/phase <let> or document()")
            );
        }
    }

    #[test]
    fn streaming_parser_rejects_invalid_input_even_when_schema_compiler_would_reject_it_first() {
        let schema = crate::schematron::test_compile::compile_schema(
            r#"<schema><pattern><rule context="item"><assert test="@id">id</assert></rule></pattern></schema>"#, |_| None)
        .expect("valid fixture schema");
        for (expression, diagnostic) in [
            ("@p:id", "unbound streaming namespace prefix"),
            ("@bad:name:again", "unsupported streaming QName"),
            ("@id = unquoted", "quoted string literal"),
            ("@id = 'unterminated", "unterminated streaming literal"),
            ("not @id", "streaming not requires parentheses"),
            ("not(@id", "unterminated streaming not"),
            ("(@id", "unterminated streaming parentheses"),
            ("@id and", "unsupported streaming assertion test"),
            ("@id =", "quoted string literal"),
            ("@id trailing", "unsupported trailing streaming XPath"),
        ] {
            let error = parse_test(expression, &schema).expect_err(expression);
            assert!(
                error.to_string().contains(diagnostic),
                "{expression}: {error}"
            );
        }
        for (context, diagnostic) in [
            ("p:item", "unbound streaming namespace prefix"),
            ("item:bad:again", "unsupported streaming QName"),
            ("root//item", "unsupported streaming"),
            ("//item", "unsupported streaming rule context"),
        ] {
            let error = parse_paths(context, &schema, &mut Interner::new()).expect_err(context);
            assert!(error.to_string().contains(diagnostic), "{context}: {error}");
        }
        let deep = format!("{}@id{}", "not(".repeat(33), ")".repeat(33));
        assert!(
            parse_test(&deep, &schema)
                .expect_err("deeply nested expression")
                .to_string()
                .contains("nesting exceeds 32")
        );
        assert!(
            parse_test(&format!("@id{}", " ".repeat(4097)), &schema)
                .expect_err("oversized expression")
                .to_string()
                .contains("4096 bytes")
        );
        assert!(
            parse_paths(
                &format!("item{}", " ".repeat(4097)),
                &schema,
                &mut Interner::new()
            )
            .expect_err("oversized context")
            .to_string()
            .contains("4096 bytes")
        );
    }

    #[test]
    fn streaming_materialization_boundaries_preserve_complete_message_metadata() {
        use super::super::validation_messages::ValidationMessages;
        use crate::QName;
        use alloc::boxed::Box;

        let schema = crate::schematron::test_compile::compile_schema(
            r#"<schema>
              <diagnostics><diagnostic id="d" xml:lang="en">detail <name/></diagnostic></diagnostics>
              <properties><property id="p">property <name/></property></properties>
              <pattern><rule context="item"><report test="true()" diagnostics="d" properties="p">finding <name/></report></rule></pattern>
            </schema>"#,
            |_| None,
        )
        .expect("valid fixture");
        let checked = SchematronForStreaming::check(schema, "#ALL").expect("streamable schema");
        let mut names = Interner::new();
        let root = names.intern("r");
        let item = names.intern("item");
        let events = [
            XmlEvent::StartDocument { declaration: None },
            XmlEvent::StartElement {
                name: QName::local(root),
                expanded: ExpandedName::no_namespace(root),
                attributes: Vec::new(),
                namespaces: Vec::new(),
                empty: false,
            },
            XmlEvent::StartElement {
                name: QName::local(item),
                expanded: ExpandedName::no_namespace(item),
                attributes: Vec::new(),
                namespaces: Vec::new(),
                empty: false,
            },
            XmlEvent::EndElement {
                name: QName::local(item),
                expanded: ExpandedName::no_namespace(item),
            },
            XmlEvent::EndElement {
                name: QName::local(root),
                expanded: ExpandedName::no_namespace(root),
            },
            XmlEvent::EndDocument,
        ];
        let mut completed = false;
        for limit in 0..=4096 {
            let mut validator = EventValidator::new(&checked);
            validator.budget = MaterializationBudget::new(limit);
            let sink = MessageOutput::default();
            let mut findings = Vec::new();
            let mut failed = false;
            for event in &events {
                let mut messages = ValidationMessages::new(
                    Box::pin(validator.push_and_deliver(event, &names, &sink)),
                    sink.clone(),
                );
                while let Some(message) = messages.next() {
                    match message {
                        Ok(message) => findings.push(message),
                        Err(error) => {
                            assert!(
                                error.to_string().contains("materialization budget"),
                                "allowance {limit}: {error}"
                            );
                            assert!(messages.next().is_none());
                            failed = true;
                            break;
                        }
                    }
                }
                if failed {
                    break;
                }
            }
            if !failed {
                validator.finish().expect("complete document");
                assert_eq!(findings.len(), 1);
                assert_eq!(findings[0].text(), "finding item");
                assert_eq!(findings[0].diagnostics()[0].text(), "detail item");
                assert_eq!(findings[0].properties()[0].text(), "property item");
                completed = true;
                break;
            }
        }
        assert!(
            completed,
            "small streaming validation must fit its allowance"
        );
    }
}
