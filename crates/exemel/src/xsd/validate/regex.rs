//! A compact regular-expression matcher for the XSD `pattern` facet.
//!
//! Supports the common XML-Schema regex subset: literals, `.`, character classes `[...]` with
//! ranges and negation, the shorthands `\d \D \w \W \s \S` (spec-exact: `\s` is `[#x20\t\n\r]`,
//! `\d` is `\p{Nd}`, `\w` is everything except `\p{P}`/`\p{Z}`/`\p{C}` — so it excludes `_`),
//! single-character escapes, groups `(...)`, alternation `|`, and the quantifiers
//! `* + ? {n} {n,} {n,m}`. `\p{...}` general categories are exact; `\p{Is<Block>}` block escapes
//! use the compiled Unicode block table. XSD patterns are anchored: the whole value must match.
//! Schema compilation rejects malformed patterns.

use crate::chars;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
#[cfg(all(feature = "std", test))]
use core::cell::RefCell;
use core::fmt;
use core::mem;
use core::num::NonZeroUsize;
use core::slice::Iter;
use unicode_general_category::{GeneralCategory as G, get_general_category};

use crate::xsd::schema_options::UnknownBlockPolicy;
use dfa::Dfa;

mod dfa;

#[cfg(test)]
#[path = "regex_campaign_tests.rs"]
mod campaign_tests;

/// The transition-table work that one schema compilation may spend for each instruction its
/// regex instruction limit admits. Each table transition costs the steps it charges plus one.
pub(super) const TABLE_WORK_PER_INSTRUCTION: u64 = 4;

/// The knobs that shape how a `pattern` facet is parsed.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct RegexConfig {
    /// Accept the bounded `.NET`/Microsoft-corpus leniencies the normative grammar rejects.
    pub(super) lenient: bool,
    /// Apply the stricter XSD 1.0 character-class rules.
    pub(super) xsd10: bool,
    /// How an unrecognized `\p{Is<Block>}` escape is interpreted.
    pub(super) unknown_block: UnknownBlockPolicy,
}

/// Whether `value` matches the XSD `pattern` `pat` in its entirety (test-only convenience that
/// compiles on each call; production code compiles patterns once.
#[cfg(test)]
fn matches(pat: &str, value: &str) -> bool {
    Regex::compile(pat).is_match(value)
}

/// A pre-compiled XSD `pattern` facet: the pattern is parsed and compiled once (at schema-load
/// time) into a Thompson-style VM program, then any number of values are matched against it without
/// re-parsing. A pattern without a compiled program matches nothing.
/// Schema compilation reports syntax errors rather than deferring them to instance validation.
#[derive(Clone)]
pub(crate) struct Regex {
    program: Option<Arc<Program>>,
    /// The first unrecognized `\p{Is<Block>}` name seen while parsing, retained so the schema-level
    /// diagnostic can name it (see [`UnknownBlockPolicy`]).
    unknown_block: Option<Box<str>>,
}

impl fmt::Debug for Regex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Regex(..)")
    }
}

impl Regex {
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    pub(super) fn program_vector_slack(&self) -> Option<(usize, usize)> {
        self.program.as_ref().map(|program| {
            (
                Arc::as_ptr(program) as usize,
                (program.insts.capacity() - program.insts.len()) * size_of::<Inst>(),
            )
        })
    }

    /// Compile `pat` under the normative XSD grammar (no `.NET` leniencies). Test-only convenience;
    /// production code uses [`Regex::compile_with_budget`] with the caller's [`RegexConfig`].
    #[cfg(test)]
    pub(super) fn compile(pat: &str) -> Self {
        Self::compile_with(pat, RegexConfig::default())
    }

    /// Compile `pat` under `cfg`. `cfg.lenient` is a strict superset of the default grammar — it
    /// only ever makes *more* patterns parse — so enabling it can never turn a previously-valid
    /// pattern invalid. `cfg.xsd10` enables the stricter XSD 1.0 character-class rules (a literal
    /// `-` may not follow a range) that XSD 1.1 relaxed.
    #[cfg(test)]
    pub(super) fn compile_with(pat: &str, cfg: RegexConfig) -> Self {
        // The individual program cap is always applied, independently of the schema-wide budget.
        let mut unlimited = u64::MAX;
        Self::compile_with_budget(pat, cfg, usize::MAX, &mut unlimited)
            .expect("an unbounded aggregate budget admits every individually bounded program")
            .0
    }

    /// Check the exact instruction requirement before allocating the expanded VM program.
    /// `Err(())` denotes an aggregate resource failure, not a malformed regex.
    ///
    /// The ASCII transition table of a non-linear program deducts its build work from
    /// `table_allowance`; a smaller allowance leaves more transitions to the simulation.
    pub(super) fn compile_with_budget(
        pat: &str,
        cfg: RegexConfig,
        remaining: usize,
        table_allowance: &mut u64,
    ) -> Result<(Self, usize), ()> {
        let (node, unknown_block) = Parser::parse_with(pat, cfg);
        let len = node.as_ref().and_then(Node::program_len);
        if len.is_some_and(|len| len > remaining) {
            return Err(());
        }
        let program = node.as_ref().and_then(|node| {
            len.and_then(|len| Program::compile_sized(node, len))
                .map(|program| Arc::new(program.with_table(table_allowance)))
        });
        let used = program.as_ref().map_or(0, |program| program.insts.len());
        Ok((
            Self {
                program,
                unknown_block: unknown_block.map(Box::from),
            },
            used,
        ))
    }

    /// Whether the pattern compiled to a usable program, i.e. it is a well-formed XSD regular
    /// expression. A malformed pattern (`program == None`) is a schema-validity error.
    pub(super) fn is_valid(&self) -> bool {
        self.program.is_some()
    }

    /// The first unrecognized `\p{Is<Block>}` block name in the pattern, if any.
    pub(super) fn unknown_block(&self) -> Option<&str> {
        self.unknown_block.as_deref()
    }

    #[cfg(test)]
    pub(super) fn is_match(&self, value: &str) -> bool {
        self.program
            .as_ref()
            .is_some_and(|program| program.is_match(value))
    }

    #[cfg(test)]
    pub(super) fn is_match_with(&self, value: &str, scratch: &mut MatchScratch) -> bool {
        let mut unlimited = u64::MAX;
        self.match_charged(value, scratch, &mut unlimited) == PatternMatch::Matched
    }

    /// Match `value`, deducting the NFA state visits from `allowance`.
    ///
    /// One call performs at most [`MAX_MATCH_STEPS`] visits and never more than `allowance`. When
    /// either runs out the result is [`PatternMatch::Exhausted`] rather than a verdict.
    pub(super) fn match_charged(
        &self,
        value: &str,
        scratch: &mut MatchScratch,
        allowance: &mut u64,
    ) -> PatternMatch {
        let Some(program) = self.program.as_ref() else {
            return PatternMatch::Unmatched;
        };
        let start = MAX_MATCH_STEPS - (*allowance).min(MAX_MATCH_STEPS);
        let mut steps = start;
        let matched = Program::run_charged(program, value, scratch, &mut steps);
        *allowance -= steps.min(MAX_MATCH_STEPS) - start;
        if steps > MAX_MATCH_STEPS {
            PatternMatch::Exhausted
        } else if matched {
            PatternMatch::Matched
        } else {
            PatternMatch::Unmatched
        }
    }
}

/// The outcome of [`Regex::match_charged`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PatternMatch {
    Matched,
    Unmatched,
    /// The step budget ran out before the value was decided.
    Exhausted,
}

#[derive(Clone)]
enum Node {
    Empty,
    Char(char),
    Any,
    /// A character class. Shared behind an [`Arc`] so unrolling a counted quantifier over a class
    /// (`[a-z-[b]]{20000}`) emits 20 000 *references* rather than 20 000 deep copies of the class
    /// and its subtraction chain.
    Class(Arc<Class>),
    Concat(Vec<Self>),
    Alt(Vec<Self>),
    Repeat {
        node: Box<Self>,
        min: u32,
        max: Option<u32>,
    },
}

impl Node {
    fn program_len(&self) -> Option<usize> {
        self.instruction_len()?
            .checked_add(1)
            .filter(|&len| len <= MAX_PROGRAM_LEN)
    }

    fn instruction_len(&self) -> Option<usize> {
        let len = match self {
            Self::Empty | Self::Char(_) | Self::Any | Self::Class(_) => 1,
            Self::Concat(nodes) => nodes
                .iter()
                .try_fold(0usize, |len, node| len.checked_add(node.instruction_len()?))?
                .max(
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "The parser constructs Concat only with at least two children requiring at least one instruction each; max(0), max(1) and max(2) agree.")]
                    1,
                ),
            Self::Alt(nodes) => nodes.iter().try_fold(
                // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="Parser::alt constructs Alt only after collecting at least two branches, so subtracting one cannot fail.")]
                nodes.len().checked_sub(1)?,
                |len, node| len.checked_add(node.instruction_len()?),
            )?,
            Self::Repeat { node, min, max } => {
                if max.is_some_and(|max| max < *min) {
                    1
                } else {
                    let copies = max.unwrap_or(*min);
                    // #[gamma::skip(relational.gt_to_ge, cond.always_false, tag="equivalent", reason="Every nonzero copy needs at least one instruction and the final Match needs one more; program_len rejects a count at or above the cap even without this early guard.")]
                    if u64::from(copies) > MAX_PROGRAM_LEN as u64 {
                        return None;
                    }
                    // A zero-repeat does not visit its body, even if the body would exceed
                    // the individual program cap.
                    if copies == 0 && max.is_some() {
                        1
                    } else {
                        let body = node.instruction_len()?;
                        let optional = match max {
                            Some(max) => (max - min) as usize,
                            None => 1,
                        };
                        let repeated = {
                            #[cfg(target_pointer_width = "64")]
                            {
                                // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="On 64-bit targets body<100000, copies<=100000, and bounded min+optional=max or unbounded optional=1. The checked sum is at most 10000100000, below usize::MAX; this exact call cannot fail.")]
                                repeat_instruction_count(body, *min as usize, optional)?
                            }
                            #[cfg(not(target_pointer_width = "64"))]
                            {
                                repeat_instruction_count(body, *min as usize, optional)?
                            }
                        };
                        repeated.max(
                            // #[gamma::skip(literal.int_decrement, tag="equivalent", reason="Zero bounded copies are handled above. Every successful child size is at least one; otherwise bounded min+optional=max is positive, or an unbounded repeat has optional=1. The checked sum is therefore already at least one, so max(0) and max(1) agree.")]
                            1,
                        )
                    }
                }
            }
        };
        // #[gamma::skip(relational.lt_to_le, tag="equivalent", reason="An instruction count at the cap is still rejected by program_len after adding the mandatory Match instruction.")]
        (len < MAX_PROGRAM_LEN).then_some(len)
    }
}

fn repeat_instruction_count(body: usize, required: usize, optional: usize) -> Option<usize> {
    let required = body.checked_mul(required)?;
    let optional = body.checked_add(1)?.checked_mul(optional)?;
    required.checked_add(optional)
}

#[derive(Clone)]
struct Class {
    negated: bool,
    items: Box<[Item]>,
    subtract: Option<Box<Self>>,
    ascii: [u64; 2],
}

/// The class shorthands that stay shorthands in a [`Class`], with their ASCII-table flag bits.
const ASCII_SHORTHANDS: [(u8, char); 6] =
    [(1, 's'), (2, 'S'), (4, 'i'), (8, 'I'), (16, 'c'), (32, 'C')];

impl Class {
    fn new(negated: bool, mut items: Vec<Item>, subtract: Option<Box<Self>>) -> Self {
        for item in &mut items {
            let Item::Shorthand(shorthand) = item else {
                continue;
            };
            let (mask, negated) = match *shorthand {
                'd' => (DIGIT_MASK, false),
                'D' => (DIGIT_MASK, true),
                'w' => (WORD_EXCLUDED_MASK, true),
                'W' => (WORD_EXCLUDED_MASK, false),
                _ => continue,
            };
            *item = Item::Prop(UniProp::Category(mask), negated);
        }
        let mut ascii = [0u64; 2];
        let mut categories = 0;
        let mut shorthands = 0u8;
        for item in &items {
            let bits = match item {
                Item::Ch(character) => Self::ascii_range(*character as u32, *character as u32),
                Item::Range(lo, hi) => Self::ascii_range(*lo as u32, *hi as u32),
                Item::Prop(UniProp::Category(mask), negated) => {
                    categories |= if *negated { !mask } else { *mask };
                    continue;
                }
                Item::Prop(UniProp::Block(range), negated) => {
                    let bits = range.map_or([0; 2], |(lo, hi)| Self::ascii_range(lo, hi));
                    if *negated {
                        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Every Unicode block contains either all ASCII (BasicLatin) or none, so both ASCII bitmap words are equal.")]
                        [
                            !bits[
                                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The two ASCII words are identical for every supported Unicode block.")]
                                0],
                            !bits[
                                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "The two ASCII words are identical for every supported Unicode block.")]
                                1],
                        ]
                    } else {
                        bits
                    }
                }
                Item::Shorthand(shorthand) => {
                    shorthands |= ASCII_SHORTHANDS
                        .iter()
                        .find(|(_, candidate)| candidate == shorthand)
                        .map_or(
                            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "All parser-admitted shorthands not normalized to properties are present in ASCII_SHORTHANDS, so this fallback is unreachable.")]
                            0,
                            |&(flag, _)| flag,
                        );
                    continue;
                }
            };
            ascii[0] |= bits[0];
            ascii[1] |= bits[1];
        }
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "When both masks are zero, every hit is false and the extra ASCII pass changes no bitmap bits.")]
        categories != 0 || shorthands != 0 {
            for byte in 0u8..128 {
                let character = char::from(byte);
                let hit = (
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "A zero category mask already makes its bitwise intersection zero.")]
                    categories != 0
                        && categories & category_bit(get_general_category(character)) != 0
                ) || ASCII_SHORTHANDS.iter().any(|(flag, shorthand)| {
                    shorthands & flag != 0 && shorthand_matches(*shorthand, character)
                });
                if hit {
                    ascii[usize::from(byte / 64)] |= 1u64 << (byte % 64);
                }
            }
        }
        if negated {
            ascii = [!ascii[0], !ascii[1]];
        }
        if let Some(subtract) = &subtract {
            ascii[0] &= !subtract.ascii[0];
            ascii[1] &= !subtract.ascii[1];
        }
        Self {
            negated,
            items: items.into_boxed_slice(),
            subtract,
            ascii,
        }
    }

    fn ascii_range(lo: u32, hi: u32) -> [u64; 2] {
        let word = |base| {
            let start = lo.max(base);
            let end = hi.min(base + 63);
            if start > end {
                0
            } else {
                (u64::MAX << (start - base)) & (u64::MAX >> (63 - (end - base)))
            }
        };
        [word(0), word(64)]
    }

    #[inline]
    fn ascii_matches(&self, byte: u8) -> bool {
        self.ascii[usize::from(byte / 64)] & (1u64 << (byte % 64)) != 0
    }
}

#[derive(Clone)]
enum Item {
    Ch(char),
    Range(char, char),
    Shorthand(char),
    /// A Unicode property escape `\p{...}`/`\P{...}`: the property, and whether it is negated.
    Prop(UniProp, bool),
}

/// A Unicode property that a `\p{...}` escape may name.
#[derive(Clone)]
enum UniProp {
    Category(u32),
    /// A block escape `\p{Is...}` resolved to a code-point range, or `None` for an unknown block.
    Block(Option<(u32, u32)>),
}

/// Maximum compiled instruction count. This bounds counted-quantifier expansion and keeps
/// adversarial schemas from allocating unbounded VM programs.
const MAX_PROGRAM_LEN: usize = 100_000;

/// Maximum number of NFA state visits one [`Regex::match_charged`] call may perform.
///
/// `MAX_PROGRAM_LEN` bounds the *program*, but simulation cost is `O(program_len x value_len)` and
/// **both** factors are attacker-controlled (a hostile schema supplies the pattern, a hostile
/// instance the value): 49 000 `a*` terms against a 100 KB value is minutes of CPU for a single
/// value. This cap bounds the product for one value; the caller's allowance bounds the sum over
/// all values. It is far above anything a real `pattern` facet needs (a 500-instruction pattern
/// against a 10 000-character value is 5 M visits), and exceeding it fails **closed** — the match
/// is reported as exhausted rather than silently accepted.
const MAX_MATCH_STEPS: u64 = 20_000_000;

#[derive(Clone)]
struct Program {
    start: usize,
    insts: Vec<Inst>,
    /// The program has no `Split` or `Jump`, so at most one state is active at a time.
    linear: bool,
    repetition_minimum: Option<NonZeroUsize>,
    /// The ASCII transitions of a program that neither fast path runs.
    dfa: Option<Box<Dfa>>,
}

#[derive(Clone)]
enum Inst {
    Match,
    Fail,
    Char { ch: char, next: usize },
    Any { next: usize },
    Class { class: Arc<Class>, next: usize },
    Split { first: usize, second: usize },
    Jump { next: usize },
}

#[derive(Clone, Copy)]
enum Out {
    Next(usize),
    SplitSecond(usize),
}

struct Frag {
    start: usize,
    outs: Vec<Out>,
}

struct Compiler {
    insts: Vec<Inst>,
}

impl Program {
    fn compile_sized(node: &Node, len: usize) -> Option<Self> {
        let mut compiler = Compiler {
            insts: Vec::with_capacity(len),
        };
        let frag =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "All production entries preflight program_len; an admitted AST cannot exceed the instruction cap or reference an invalid fragment.")]
        compiler.node(node)?;
        let match_pc =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "program_len reserves the final Match instruction within the preflight-checked instruction limit.")]
        compiler.emit(Inst::Match)?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Every fragment output references an instruction already emitted by this compiler; all patch indices are valid.")]
        compiler.patch(&frag.outs, match_pc)?;
        Some(Self::new(frag.start, compiler.insts))
    }

    fn new(start: usize, insts: Vec<Inst>) -> Self {
        let linear = insts.iter().all(|inst| {
            matches!(
                inst,
                Inst::Match
                    | Inst::Fail
                    | Inst::Char { .. }
                    | Inst::Any { .. }
                    | Inst::Class { .. }
            )
        });
        Self {
            start,
            repetition_minimum: Self::repetition_minimum(start, &insts),
            insts,
            linear,
            dfa: None,
        }
    }

    /// Build the transition table of a program that neither fast path runs.
    fn with_table(mut self, allowance: &mut u64) -> Self {
        if !self.linear && self.repetition_minimum.is_none() {
            self.dfa = Dfa::build(&self, allowance).map(Box::new);
        }
        self
    }

    fn repetition_minimum(start: usize, insts: &[Inst]) -> Option<NonZeroUsize> {
        let minimum = insts.len().checked_sub(3)?;
        let split = minimum + 1;
        let prefix_mismatch = start != if minimum == 0 { split } else { 0 }
            || !matches!(insts[split], Inst::Split { first, second }
                if first == minimum && second == minimum + 2);
        if
        // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "compile_sized appends the single final Match; after the preceding length check minimum+2 always names that final instruction.")]
        prefix_mismatch || !matches!(insts[minimum + 2], Inst::Match) {
            return None;
        }
        for (pc, inst) in insts[..=minimum].iter().enumerate() {
            let next = match inst {
                Inst::Char { ch, next } if matches!(&insts[minimum], Inst::Char { ch: expected, .. } if ch == expected) => {
                    *next
                }
                Inst::Any { next } if matches!(insts[minimum], Inst::Any { .. }) => *next,
                Inst::Class { class, next } if matches!(&insts[minimum], Inst::Class { class: expected, .. } if Arc::ptr_eq(class, expected)) => {
                    *next
                }
                _ => return None,
            };
            let expected = if pc < minimum.saturating_sub(1) {
                pc + 1
            } else {
                split
            };
            if next != expected {
                return None;
            }
        }
        NonZeroUsize::new(minimum + 1)
    }

    #[cfg(test)]
    fn is_match(&self, value: &str) -> bool {
        #[cfg(feature = "std")]
        return MATCH_SCRATCH.with(|slot| {
            if let Ok(mut scratch) = slot.try_borrow_mut() {
                if scratch.current.sparse.len() < self.insts.len() {
                    *scratch = Scratch::new(self.insts.len());
                }
                self.run(value, &mut scratch)
            } else {
                self.run(value, &mut Scratch::new(self.insts.len()))
            }
        });
        #[cfg(not(feature = "std"))]
        self.run(value, &mut Scratch::new(self.insts.len()))
    }

    #[cfg(test)]
    fn run_with(&self, value: &str, scratch: &mut MatchScratch) -> bool {
        self.run_charged(value, scratch, &mut 0)
    }

    /// Match `value`, counting state visits in `steps`. The match is exhausted exactly when
    /// `steps` ends above [`MAX_MATCH_STEPS`]; an exhausted match returns `false`.
    fn run_charged(&self, value: &str, scratch: &mut MatchScratch, steps: &mut u64) -> bool {
        // The state-set path passes `steps` to calls that are not inlined, which keeps it in
        // memory. The single-state paths count in a local so the counter stays in a register.
        let mut local = *steps;
        let matched = if let Some(minimum) = self.repetition_minimum {
            self.run_repetition(value, minimum.get() - 1, &mut local)
        } else if self.linear {
            self.run_linear_charged(value, &mut local)
        } else {
            return self.run_state_sets(value, scratch, steps);
        };
        *steps = local;
        matched
    }

    fn run_state_sets(&self, value: &str, scratch: &mut MatchScratch, steps: &mut u64) -> bool {
        if let Some(dfa) = &self.dfa {
            return dfa.run(self, value, &mut scratch.0, steps);
        }
        let states = scratch.0.get_or_insert_with(|| Scratch::new(0));
        if
        // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "At equal widths grow only clears primitive work vectors without allocation; the NFA entry clears these sets again and add_state starts with an empty stack.")]
        states.current.sparse.len() < self.insts.len() {
            states.grow(self.insts.len());
        }
        self.run_states_charged(value, states, steps)
    }

    #[cfg(test)]
    fn run(&self, value: &str, scratch: &mut Scratch) -> bool {
        if let Some(minimum) = self.repetition_minimum {
            self.run_repetition(value, minimum.get() - 1, &mut 0)
        } else if self.linear {
            self.run_linear(value)
        } else {
            self.run_states(value, scratch)
        }
    }

    fn run_repetition(&self, value: &str, minimum: usize, steps: &mut u64) -> bool {
        *steps = steps.saturating_add(if minimum == 0 { 3 } else { 1 });
        if *steps > MAX_MATCH_STEPS {
            return false;
        }
        let atom = &self.insts[minimum];
        let mut consumed = 0;
        for character in value.chars() {
            *steps = steps.saturating_add(if consumed < minimum { 1 } else { 2 });
            if *steps > MAX_MATCH_STEPS {
                return false;
            }
            let matches = match atom {
                Inst::Char { ch, .. } => *ch == character,
                Inst::Any { .. } => character != '\n' && character != '\r',
                Inst::Class { class, .. } => class_matches(class, character, steps) == Some(true),
                _ => return false,
            };
            if !matches {
                return false;
            }
            // Preserve the next-state visits, including the three-state split closure.
            *steps = steps.saturating_add(if consumed + 1 < minimum { 1 } else { 3 });
            if *steps > MAX_MATCH_STEPS {
                return false;
            }
            consumed += 1;
        }
        consumed >= minimum
    }

    /// Match a [`Self::linear`] program by following its single active state.
    ///
    /// This is [`Self::run_states_charged`] specialized to one active state. It counts the same
    /// steps, so the work budget fails the same values.
    #[cfg(test)]
    fn run_linear(&self, value: &str) -> bool {
        self.run_linear_charged(value, &mut 0)
    }

    fn run_linear_charged(&self, value: &str, steps: &mut u64) -> bool {
        // The start state's visit.
        *steps = steps.saturating_add(1);
        let mut pc = self.start;
        if *steps > MAX_MATCH_STEPS || matches!(self.insts[pc], Inst::Fail) {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false.")]
            return false;
        }
        for ch in value.chars() {
            // The one active state's visit.
            *steps = steps.saturating_add(1);
            if *steps > MAX_MATCH_STEPS {
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false.")]
                return false;
            }
            let target = match &self.insts[pc] {
                Inst::Char {
                    ch: expected,
                    next: target,
                } if *expected == ch => *target,
                Inst::Any { next: target } if ch != '\n' && ch != '\r' => *target,
                Inst::Class {
                    class,
                    next: target,
                } => match class_matches(class, ch, steps) {
                    Some(true) => *target,
                    Some(false) | None => {
                        // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false.")]
                        return false;
                    }
                },
                _ => {
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false.")]
                    return false;
                }
            };
            // The next state's visit.
            *steps = steps.saturating_add(1);
            if *steps > MAX_MATCH_STEPS || matches!(self.insts[target], Inst::Fail) {
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "bool::default() is false.")]
                return false;
            }
            pc = target;
        }
        matches!(self.insts[pc], Inst::Match)
    }

    #[cfg(test)]
    fn run_states(&self, value: &str, scratch: &mut Scratch) -> bool {
        self.run_states_charged(value, scratch, &mut 0)
    }

    fn run_states_charged(&self, value: &str, scratch: &mut Scratch, steps: &mut u64) -> bool {
        let Scratch {
            current,
            next,
            seen,
            stack,
        } = scratch;
        current.clear();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "The next set is never read before advance clears it; a zero-character run does not read next at all.")]
        next.clear();
        seen.clear();

        self.add_state(self.start, current, seen, stack, steps);
        self.continue_states(value, scratch, steps)
    }

    /// Match the rest of a value from the active states in `scratch.current`.
    fn continue_states(&self, value: &str, scratch: &mut Scratch, steps: &mut u64) -> bool {
        for ch in value.chars() {
            if !self.advance(ch, scratch, steps) {
                return false;
            }
        }
        *steps <= MAX_MATCH_STEPS
            && scratch
                .current
                .iter()
                .any(|&pc| matches!(self.insts[pc], Inst::Match))
    }

    /// Move the active states in `scratch.current` past `ch`. Returns `false` when the match can
    /// only fail: the work budget ran out or no state is left.
    ///
    /// The charge depends only on the active states as a set and on `ch`, so
    /// [`Dfa`] can record it with the transition.
    fn advance(&self, ch: char, scratch: &mut Scratch, steps: &mut u64) -> bool {
        let Scratch {
            current,
            next,
            seen,
            stack,
        } = scratch;
        next.clear();
        seen.clear();
        *steps = steps.saturating_add(current.len() as u64);
        if *steps > MAX_MATCH_STEPS {
            // Fail closed: the work budget is exhausted, so the value is not reported valid.
            return false;
        }
        for index in 0..current.len() {
            let pc = current.at(index);
            match &self.insts[pc] {
                Inst::Char {
                    ch: expected,
                    next: target,
                } if *expected == ch => {
                    self.add_state(*target, next, seen, stack, steps);
                }
                // XSD `.` is `[^\n\r]` (XSD Datatypes Appendix F): it excludes the carriage
                // return as well as the line feed.
                Inst::Any { next: target } if ch != '\n' && ch != '\r' => {
                    self.add_state(*target, next, seen, stack, steps);
                }
                Inst::Class {
                    class,
                    next: target,
                } => {
                    let Some(matches) = class_matches(class, ch, steps) else {
                        return false;
                    };
                    if matches {
                        self.add_state(*target, next, seen, stack, steps);
                    }
                }
                _ => {}
            }
        }
        mem::swap(current, next);
        !current.is_empty()
    }

    fn add_state(
        &self,
        pc: usize,
        active: &mut SparseSet,
        seen: &mut SparseSet,
        stack: &mut Vec<usize>,
        steps: &mut u64,
    ) {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Fresh scratch has an empty stack and every previous add_state drains it or clears it on budget exhaustion.")]
        stack.clear();
        stack.push(pc);
        while let Some(pc) = stack.pop() {
            *steps = steps.saturating_add(1);
            if *steps > MAX_MATCH_STEPS {
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "After exhaustion no caller reads pending stack entries; the next add_state, scratch growth, or document reset clears them before reuse, retaining identical capacity.")]
                stack.clear();
                return;
            }
            if !seen.insert(pc) {
                continue;
            }
            match &self.insts[pc] {
                Inst::Split { first, second } => {
                    stack.push(*second);
                    stack.push(*first);
                }
                Inst::Jump { next } => stack.push(*next),
                Inst::Fail => {}
                Inst::Match | Inst::Char { .. } | Inst::Any { .. } | Inst::Class { .. } => {
                    active.insert(pc);
                }
            }
        }
    }
}

impl Compiler {
    fn node(&mut self, node: &Node) -> Option<Frag> {
        match node {
            Node::Empty => self.empty(),
            Node::Char(ch) => {
                let pc =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "program_len counts this Char and rejects totals exceeding the instruction cap before compilation.")]
                self.emit(Inst::Char {
                    ch: *ch,
                    next: usize::MAX,
                })?;
                Some(Frag {
                    start: pc,
                    outs: vec![Out::Next(pc)],
                })
            }
            Node::Any => {
                let pc =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "program_len counts this Any and rejects totals exceeding the instruction cap before compilation.")]
                self.emit(Inst::Any { next: usize::MAX })?;
                Some(Frag {
                    start: pc,
                    outs: vec![Out::Next(pc)],
                })
            }
            Node::Class(class) => {
                let pc =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "program_len counts this Class and rejects totals exceeding the instruction cap before compilation.")]
                self.emit(Inst::Class {
                    class: Arc::clone(class),
                    next: usize::MAX,
                })?;
                Some(Frag {
                    start: pc,
                    outs: vec![Out::Next(pc)],
                })
            }
            Node::Concat(nodes) => self.concat(nodes),
            Node::Alt(branches) => self.alt(branches),
            Node::Repeat { node, min, max } => self.repeat(node, *min, *max),
        }
    }

    fn concat(&mut self, nodes: &[Node]) -> Option<Frag> {
        let mut out = None;
        for node in nodes {
            let next =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The complete Concat instruction count was preflighted; compiling a child cannot fail on an admitted AST.")]
            self.node(node)?;
            out = Some(
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Both fragments contain only valid emitted instruction indices; concatenation patching cannot fail.")]
                self.concat_frag(out, next)?,
            );
        }
        out.or_else(|| self.empty())
    }

    fn alt(&mut self, branches: &[Node]) -> Option<Frag> {
        let mut frags = Vec::with_capacity(branches.len());
        for branch in branches {
            frags.push(
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The complete Alt instruction count was preflighted; compiling a branch cannot fail on an admitted AST.")]
                self.node(branch)?,
            );
        }
        let mut rest =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The parser constructs Alt with at least two branches, so its compiled fragment vector is nonempty.")]
        frags.pop()?;
        let mut outs = Vec::new();
        outs.append(&mut rest.outs);
        let mut start = rest.start;
        while let Some(mut branch) = frags.pop() {
            let split =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "program_len counts every Alt split within the preflight-checked instruction limit.")]
            self.emit(Inst::Split {
                first: branch.start,
                second: start,
            })?;
            outs.append(&mut branch.outs);
            start = split;
        }
        Some(Frag { start, outs })
    }

    fn repeat(&mut self, node: &Node, min: u32, max: Option<u32>) -> Option<Frag> {
        if max.is_some_and(|max| max < min) {
            return self.never();
        }
        let copies = u64::from(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Exact Node::program_len preflight rejects every repeat with MAX_PROGRAM_LEN or more copies before reaching this compiler; incrementing this guard estimate cannot affect an admitted program")]
            min,
        ) + u64::from(
            // #[gamma::skip(fallback.unwrap_or_to_default, tag = "equivalent", reason = "With no max, either min minus min or zero saturating-subtracted by min is zero, so the total copy count stays min")]
            max.unwrap_or(
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Incrementing this fallback can only reject a full-budget copy count, already rejected by exact program-length preflight; admitted min values are too small to overflow")]
                min,
            )
            .saturating_sub(
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Lowering this estimate can only admit an otherwise oversized guard case, already rejected before compilation by exact Node::program_len preflight")]
                min,
            ),
        );
        if
        // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "A repeat with exactly MAX_PROGRAM_LEN copies needs at least that many instructions plus Match, so exact preflight rejects it before calling the compiler")]
        copies > MAX_PROGRAM_LEN as u64 {
            // An occurrence bound larger than the whole program budget cannot be represented.
            // Report it as a malformed pattern (a schema-validity error) rather than silently
            // compiling a pattern that matches nothing — that is a silent semantic change, and it
            // is inconsistent with `(a{1000}){1000}`, which already errors through `emit`.
            return None;
        }

        let mut out = None;
        for _ in 0..min {
            let next =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Exact recursive instruction preflight reserves this required body and Match; admitted parser nodes cannot exceed emit capacity")]
                self.node(node)?;
            out = Some(
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Generated fragment outs name existing writable Next or SplitSecond slots; concatenation only patches those slots and cannot fail")]
                self.concat_frag(out, next)?,
            );
        }
        match max {
            None => {
                let star =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Exact recursive preflight includes the star body and Split, and emitted fragment outs are valid patch slots")]
                    self.star(node)?;
                out = Some(
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Generated star and preceding fragment outs always name existing writable slots; joining them only patches those slots")]
                    self.concat_frag(out, star)?,
                );
            }
            Some(max) => {
                for _ in 0..max.saturating_sub(min) {
                    let optional =
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "program_len preflights every bounded-repeat copy and optional split before compilation.")]
                    self.question(node)?;
                    out = Some(
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Both repeat fragments reference valid emitted instructions; concatenation patching cannot fail.")]
                        self.concat_frag(out, optional)?,
                    );
                }
            }
        }
        out.or_else(|| self.empty())
    }

    fn star(&mut self, node: &Node) -> Option<Frag> {
        let body =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The enclosing repetition's preflight includes this child's complete instruction count.")]
        self.node(node)?;
        let split =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The enclosing repetition's preflight counts this Split within the instruction limit.")]
        self.emit(Inst::Split {
            first: body.start,
            second: usize::MAX,
        })?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Every body output references an instruction just emitted by this compiler, so its patch index is valid.")]
        self.patch(&body.outs, split)?;
        Some(Frag {
            start: split,
            outs: vec![Out::SplitSecond(split)],
        })
    }

    fn question(&mut self, node: &Node) -> Option<Frag> {
        let mut body =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The optional node's preflight includes this child's complete instruction count.")]
        self.node(node)?;
        let split =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The optional node's preflight counts this Split within the instruction limit.")]
        self.emit(Inst::Split {
            first: body.start,
            second: usize::MAX,
        })?;
        body.outs.push(Out::SplitSecond(split));
        Some(Frag {
            start: split,
            outs: body.outs,
        })
    }

    fn empty(&mut self) -> Option<Frag> {
        let pc =
            // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="Every production compiler entry has exact program_len preflight, which counts the empty fragment's Jump within the instruction cap.")]
            self.emit(Inst::Jump { next: usize::MAX })?;
        Some(Frag {
            start: pc,
            outs: vec![Out::Next(pc)],
        })
    }

    fn never(&mut self) -> Option<Frag> {
        let pc =
            // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="An invalid repeat contributes exactly one Fail in program_len; preflight therefore reserves this instruction before compilation.")]
            self.emit(Inst::Fail)?;
        Some(Frag {
            start: pc,
            outs: Vec::new(),
        })
    }

    fn concat_frag(&mut self, first: Option<Frag>, second: Frag) -> Option<Frag> {
        if let Some(first) = first {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Both concatenated fragments reference instructions emitted by this compiler; every output patch index is valid.")]
            self.patch(&first.outs, second.start)?;
            Some(Frag {
                start: first.start,
                outs: second.outs,
            })
        } else {
            Some(second)
        }
    }

    fn emit(&mut self, inst: Inst) -> Option<usize> {
        if self.insts.len() >= MAX_PROGRAM_LEN {
            return None;
        }
        let pc = self.insts.len();
        self.insts.push(inst);
        Some(pc)
    }

    fn patch(&mut self, outs: &[Out], target: usize) -> Option<()> {
        for out in outs {
            match *out {
                Out::Next(pc) => match self.insts.get_mut(pc)? {
                    Inst::Char { next, .. } | Inst::Any { next } | Inst::Class { next, .. } => {
                        *next = target;
                    }
                    Inst::Jump { next } => *next = target,
                    _ => return None,
                },
                Out::SplitSecond(pc) => match
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "A fragment's split output index originates only from emit on this same instruction vector; it cannot be out of bounds.")]
                self.insts.get_mut(pc)? {
                    Inst::Split { second, .. } => *second = target,
                    _ => return None,
                },
            }
        }
        Some(())
    }
}

struct SparseSet {
    dense: Vec<usize>,
    sparse: Vec<usize>,
}

/// Simulation state owned by one caller; never shared through the compiled program.
struct Scratch {
    current: SparseSet,
    next: SparseSet,
    seen: SparseSet,
    stack: Vec<usize>,
}

/// Reusable match state owned by one schema compilation or instance validation.
///
/// The simulation state is created by the first match that needs it, so a validation whose
/// values stay on fast paths and transition tables never creates, resets, or drops it.
#[derive(Default)]
pub(in crate::xsd) struct MatchScratch(Option<Scratch>);

impl MatchScratch {
    #[cfg(test)]
    pub(super) fn retained_capacity(&self) -> usize {
        self.0.as_ref().map_or(0, |states| {
            [&states.current, &states.next, &states.seen]
                .iter()
                .map(|set| set.dense.capacity() + set.sparse.capacity())
                .sum::<usize>()
                + states.stack.capacity()
        })
    }

    #[inline]
    // #[gamma::skip(fn_value.unit, tag = "equivalent", reason = "Reset only clears primitive vector lengths and retains every allocation. NFA entry rebuilds current/next/seen; DFA fallback rebuilds current then advance clears next/seen; add_state clears stack. Fast paths never read scratch.")]
    pub(super) fn reset(&mut self) {
        if let Some(states) = &mut self.0 {
            // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="NFA entry rebuilds current; DFA fallback also seeds current before reading it. Reset retains allocations and its old primitive lengths are otherwise unobservable.")]
            states.current.clear();
            // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Each NFA/DFA advance clears next before filling or reading it; reset only eagerly clears primitive lengths.")]
            states.next.clear();
            // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="The simulator clears seen before the first epsilon traversal; no consumer reads reset's retained primitive contents.")]
            states.seen.clear();
            // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="add_state clears the epsilon stack before use; omitting this redundant reset cannot expose a stale stack entry.")]
            states.stack.clear();
        }
    }
}

#[cfg(all(feature = "std", test))]
std::thread_local! {
    static MATCH_SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::new(0));
}

impl Scratch {
    fn grow(&mut self, capacity: usize) {
        for set in
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "The three distinct sparse sets are cleared and grown independently, with no cross-set reads.")]
            [&mut self.current, &mut self.next, &mut self.seen]
        {
            set.clear();
            set.sparse.resize(
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "A sparse slot beyond the compiled instruction range is never referenced; dense membership and state visits are unchanged.")]
                capacity,
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Sparse membership checks the dense index and its value; insertion initializes its own slot, so an unused slot's initial value cannot create membership.")]
                0,
            );
            set.dense.reserve(capacity);
        }
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Scratch starts with an empty stack and add_state drains it or clears it before returning, so growth has no pending entries to discard.")]
        self.stack.clear();
    }

    fn new(capacity: usize) -> Self {
        Self {
            current: SparseSet::with_capacity(capacity),
            next: SparseSet::with_capacity(capacity),
            seen: SparseSet::with_capacity(capacity),
            stack: Vec::new(),
        }
    }
}

impl SparseSet {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            dense: Vec::with_capacity(capacity),
            sparse: vec![0; capacity],
        }
    }

    fn clear(&mut self) {
        self.dense.clear();
    }

    fn insert(&mut self, value: usize) -> bool {
        if value >= self.sparse.len() {
            return false;
        }
        let index = self.sparse[value];
        if index < self.dense.len() && self.dense[index] == value {
            return false;
        }
        self.sparse[value] = self.dense.len();
        self.dense.push(value);
        true
    }

    fn is_empty(&self) -> bool {
        self.dense.is_empty()
    }

    fn len(&self) -> usize {
        self.dense.len()
    }

    /// The `index`-th member in insertion order. `index` must be `< len()`.
    fn at(&self, index: usize) -> usize {
        self.dense[index]
    }

    fn iter(&self) -> Iter<'_, usize> {
        self.dense.iter()
    }
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
    /// Compile knobs (leniency, XSD version, unknown-block policy).
    cfg: RegexConfig,
    /// The first `\p{Is<Block>}` name that named a block the table does not recognize.
    unknown_block: Option<String>,
}

/// Maximum nesting depth accepted when parsing an XSD `pattern`, counting **both** recursive
/// productions: group nesting `(((…)))` and character-class subtraction `[a-[a-[…]]]`. Bounds
/// parser and compiler recursion (the compiler walks the AST, whose depth this caps) plus every
/// walk over a class's `subtract` chain, so an adversarial schema pattern cannot overflow the
/// stack; an over-nested pattern is treated as unparseable (a schema-validity error), consistent
/// with the crate's other malformed-pattern handling.
const MAX_REGEX_DEPTH: usize = 64;

impl Parser {
    /// Parse `pat`, returning the AST (`None` when the pattern is malformed) and the first
    /// unrecognized `\p{Is<Block>}` block name encountered, if any.
    fn parse_with(pat: &str, cfg: RegexConfig) -> (Option<Node>, Option<String>) {
        let mut p = Self {
            chars: pat.chars().collect(),
            pos: 0,
            depth: 0,
            cfg,
            unknown_block: None,
        };
        let node = p.alt();
        let complete = p.pos == p.chars.len();
        (node.filter(|_| complete), p.unknown_block)
    }

    fn xsd10(&self) -> bool {
        self.cfg.xsd10
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn alt(&mut self) -> Option<Node> {
        let mut branches = vec![self.concat()?];
        while
        // #[gamma::skip(cond.negate, relational.eq_to_ne, tag = "timeout", reason = "Parsing another branch without an alternation delimiter prevents parser progress.")]
        self.peek()
            == (
                // #[gamma::skip(option.some_to_none, tag = "timeout", reason = "Treating end of input as an alternation delimiter prevents parser termination.")]
                Some('|')
            )
        {
            // #[gamma::skip(stmt.delete_assign, assign.add_to_sub, tag = "timeout", reason = "The alternation parser must advance past its delimiter.")]
            // #[gamma::skip(assign.add_to_mul, tag="outofmem", reason="Multiplication can leave the alternation cursor unchanged while branches accumulate.")]
            self.pos += {
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero delimiter advance prevents alternation parser progress.")]
                1
            };
            branches.push(self.concat()?);
        }
        match branches.len() {
            1 => branches.pop(),
            _ => Some(Node::Alt(branches)),
        }
    }

    fn concat(&mut self) -> Option<Node> {
        let mut nodes = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The concatenation parser must return at an unconsumed delimiter.")]
                break;
            }
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Parsing the next repeat advances the concatenation cursor.")]
            nodes.push(self.repeat()?);
        }
        match nodes.len() {
            0 => Some(Node::Empty),
            1 => nodes.pop(),
            _ => Some(Node::Concat(nodes)),
        }
    }

    fn repeat(&mut self) -> Option<Node> {
        let atom = self.atom()?;
        let (min, max) = match self.peek() {
            Some('*') => {
                self.pos += 1;
                (0, None)
            }
            Some('+') => {
                self.pos += 1;
                (1, None)
            }
            Some('?') => {
                self.pos += 1;
                (0, Some(1))
            }
            Some('{') => self.bounds()?,
            _ => return Some(atom),
        };
        Some(Node::Repeat {
            node: Box::new(atom),
            min,
            max,
        })
    }

    fn bounds(&mut self) -> Option<(u32, Option<u32>)> {
        self.pos += 1; // '{'
        // XSD requires an explicit lower bound; `.NET` accepts an empty one (`{,m}` ≡ `{0,m}`), so
        // in lenient mode a comma immediately after `{` means a zero minimum.
        let min = if self.cfg.lenient && self.peek() == Some(',') {
            0
        } else {
            self.number()?
        };
        let max = match self.peek() {
            Some('}') => Some(min),
            Some(',') => {
                self.pos += 1;
                if self.peek() == Some('}') {
                    None
                } else {
                    Some(self.number()?)
                }
            }
            _ => return None,
        };
        if self.bump() != Some('}') {
            return None;
        }
        // A quantifier with an explicit upper bound below the lower bound is malformed in both the
        // XSD grammar and `.NET` (XSTS Regex_w3c/reB79 `a{2,1}`, reB80 `a{1,0}`, reC69 `(ab){2,0}`).
        if matches!(max, Some(m) if m < min) {
            return None;
        }
        Some((min, max))
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            // #[gamma::skip(stmt.delete_assign, assign.add_to_mul, tag = "timeout", reason = "The numeric-bound parser must advance past each digit.")]
            self.pos += {
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero digit advance prevents numeric-bound parser progress.")]
                1
            };
        }
        if self.pos == start {
            return None;
        }
        // Fold without allocating and reject overflow through checked arithmetic.
        let mut n: u32 = 0;
        for &c in &self.chars[start..self.pos] {
            n = n.checked_mul(10)?.checked_add(
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The preceding scanner admitted only ASCII decimal digits; each always has a radix-ten digit value.")]
                c.to_digit(
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Radices ten and eleven assign identical values to the ASCII decimal digits admitted by the scanner.")]
                    10,
                )?,
            )?;
        }
        Some(n)
    }

    fn atom(&mut self) -> Option<Node> {
        match self.bump()? {
            '(' => {
                self.depth += 1;
                if self.depth > MAX_REGEX_DEPTH {
                    return None;
                }
                let inner = self.alt()?;
                self.depth -= 1;
                if self.bump() != Some(')') {
                    return None;
                }
                Some(inner)
            }
            '[' => Some(Node::Class(Arc::new(self.class()?))),
            '.' => Some(Node::Any),
            '\\' => Some(self.escape_node()?),
            // The regex metacharacters are not valid literals unescaped: a quantifier with no
            // preceding atom (`?a`, `+a`, `*a`, `++`), a stray brace (`{5`), or an unbalanced `)`
            // is malformed in the XSD grammar (and in `.NET`) — they must be written `\?`, `\{`, …
            // (XSTS Regex_w3c/reB62..reB65, reE3..reE5, p1, RegexTest_24..26).
            '?' | '*' | '+' | '{' | '}' | ')' | '|' | ']' => None,
            c => Some(Node::Char(c)),
        }
    }

    fn escape_node(&mut self) -> Option<Node> {
        let c = self.bump()?;
        match c {
            'd' | 'D' | 'w' | 'W' | 's' | 'S' | 'i' | 'I' | 'c' | 'C' => Some(Node::Class(
                Arc::new(Class::new(false, vec![Item::Shorthand(c)], None)),
            )),
            'p' | 'P' => {
                let cat = self.brace_category()?;
                Some(Node::Class(Arc::new(Class::new(
                    false,
                    vec![Item::Prop(self.unicode_prop(&cat)?, c == 'P')],
                    None,
                ))))
            }
            'n' => Some(Node::Char('\n')),
            'r' => Some(Node::Char('\r')),
            't' => Some(Node::Char('\t')),
            // The only other valid XSD `SingleCharEsc`s are the escaped metacharacters. Everything
            // else — `.NET` anchors (`\A \Z \z \b \B`), octal (`\077`), hex/unicode (`\x2a`,
            // `\u0041`), backreferences (`\1`), `\o`, … — is not a valid XSD escape (XSTS
            // Regex_w3c/RegexTest_57,58,65,141..178,194..233).
            '\\' | '|' | '.' | '-' | '^' | '?' | '*' | '+' | '{' | '}' | '(' | ')' | '[' | ']' => {
                Some(Node::Char(c))
            }
            _ => None,
        }
    }

    fn brace_category(&mut self) -> Option<String> {
        if self.bump() != Some('{') {
            return None;
        }
        let start = self.pos;
        while self.peek().is_some_and(|c| c != '}') {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting the category cursor advance loops on the same category character")]
            self.pos +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero category cursor advance loops on the same category character")]
                1;
        }
        let cat: String = self.chars[start..self.pos].iter().collect();
        if self.bump() != Some('}') {
            return None;
        }
        // A bare `Is` (empty block name) or an unknown general category is malformed in every
        // version (XSTS Regex_w3c/reK86, reK87). The block-name production is
        // `IsBlock ::= 'Is' [a-zA-Z0-9#x2D]+` (XSD Datatypes Appendix F), so anything outside that
        // character set — `\p{IsBasic Latin}`, `\p{Is_Foo}`, `\p{Is!!!}` — is a *malformed
        // pattern*, not an unrecognized block; without this check such typos silently became
        // "match every character". In XSD 1.0 a block name must additionally be title-cased (every
        // Unicode block name starts with an uppercase letter); XSD 1.1 relaxed this and accepts
        // any well-formed block name (W3C bug 13670; XSTS Regex_w3c/reK88: invalid in 1.0, valid
        // in 1.1).
        if let Some(block) = cat.strip_prefix("Is") {
            if block.is_empty() {
                return None;
            }
            if !block.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return None;
            }
            if self.xsd10() && !block.starts_with(|c: char| c.is_ascii_uppercase()) {
                return None;
            }
        } else if !is_general_category(&cat) {
            return None;
        }
        Some(cat)
    }

    /// Parse a character class, counting one recursion level against [`MAX_REGEX_DEPTH`].
    ///
    /// `charGroup ::= (posCharGroup | negCharGroup) ('-' charClassExpr)?` is a *second* recursive
    /// production alongside group nesting; without a counter `[a-[a-[a-[…]]]]` overflows the
    /// native stack (an uncatchable abort). Capping it here also bounds every later walk over the
    /// resulting `subtract` chain.
    fn class(&mut self) -> Option<Class> {
        self.depth += 1;
        if self.depth > MAX_REGEX_DEPTH {
            // #[gamma::skip(assign.sub_to_add, stmt.delete_assign, literal.int_decrement, tag = "equivalent", reason = "This failure branch immediately returns None and every caller propagates rejection; the parser is then discarded without reading its failed depth counter.")]
            self.depth -= 1;
            return None;
        }
        let out = self.class_body();
        self.depth -= 1;
        out
    }

    fn class_body(&mut self) -> Option<Class> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == ']' {
                self.pos += 1;
                // A positive character class must contain at least one item; `[]` is malformed in
                // the XSD grammar (XSTS Regex_w3c/RegexTest_584,753,1068,1237).
                if items.is_empty() {
                    return None;
                }
                return Some(Class::new(negated, items, None));
            }
            if c == '-' && self.chars.get(self.pos + 1) == Some(&'[') {
                // A class subtraction `A-[B]` requires a non-empty positive base A; `[-[bc]]` /
                // `[^-[bc]]` are malformed (XSD `charClassSub`; XSTS Regex_w3c/RegexTest_469,470).
                if items.is_empty() {
                    return None;
                }
                self.pos += 2; // "-["
                let subtract = self.class()?;
                if self.bump() != Some(']') {
                    return None;
                }
                return Some(Class::new(negated, items, Some(Box::new(subtract))));
            }
            let lo_is_raw_dash = self.peek() == Some('-');
            let lo = self.class_char()?;
            match lo {
                ClassChar::Shorthand(s) => items.push(Item::Shorthand(s)),
                ClassChar::Prop(prop, neg) => items.push(Item::Prop(prop, neg)),
                ClassChar::Ch(lo) => {
                    let next = self.chars.get(self.pos + 1).copied();
                    // `X-[…]` is a class subtraction (not a range) only when its inner class is
                    // non-empty; `[A-[]` is an A-to-`[` range. A `-` before `]` is a literal dash.
                    let subtraction =
                        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The additionally recognized empty inner class still fails parsing; the original range alternative rejects its raw opening bracket too.")]
                        next == Some('[') && self.chars.get(self.pos +
                            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Only an empty inner class changes classification; both subtraction and range parsing reject it.")]
                            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Only an empty inner class changes classification; both subtraction and range parsing reject it.")]
                            2) !=
                            // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Treating an empty inner class as subtraction still rejects it, just as the original raw-bracket range alternative does.")]
                            Some(&']');
                    // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "The range check below already requires self.peek() == Some('-') before consulting !dash_before_subtraction.")]
                    let double_dash = self.peek() == Some('-') && next == Some('-');
                    let dash_before_sub_prefix =
                        double_dash && self.chars.get(self.pos + 2) == Some(&'[');
                    // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Dropping the non-empty subtraction check only affects [a--[]], which is rejected as an empty character class either way.")]
                    let dash_before_subtraction = dash_before_sub_prefix
                        && self.chars.get(
                            self.pos
                                +
                                // #[gamma::skip(literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Only affects [a--[]] / [a--[, both of which are rejected as invalid character classes either way.")]
                                3,
                        ) !=
                        // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Only affects [a--[]] / [a--[, both of which are rejected as invalid character classes either way.")]
                        Some(&']');
                    if self.peek() == Some('-')
                        && next != Some(']')
                        && !subtraction
                        && !dash_before_subtraction
                    {
                        self.pos += 1; // '-'
                        let hi_is_raw_dash = self.peek() == Some('-');
                        if let ClassChar::Ch(hi) = self.class_char()? {
                            // A character range's endpoints are `charOrEsc`, which excludes an
                            // unescaped `-`: `[--z]` and `[!--]` are malformed, though an escaped
                            // `\-` endpoint is fine (XSD regex `seRange`; XSTS
                            // saxonData/Simple/simple041,simple042).
                            if lo_is_raw_dash || hi_is_raw_dash {
                                return None;
                            }
                            // A character range must be non-decreasing (XSD regex `charRange`).
                            if lo > hi {
                                return None;
                            }
                            items.push(Item::Range(lo, hi));
                        } else {
                            return None;
                        }
                    } else {
                        // A literal `-` is valid anywhere (`XmlCharIncDash`) EXCEPT, under XSD 1.0,
                        // immediately after a completed range: `[a-d-b-c]`, `[a-c-1-4x-z-7-9]`,
                        // `[a-a-x-x]` are 1.0-malformed. A trailing `-` (`[a-z-]`) or a dash before a
                        // subtraction (`[a-z--[b-z]]`) stays valid; XSD 1.1 relaxes the rule entirely
                        // (XSTS Regex_w3c/reF*,reG*,reH* 1.0-invalid/1.1-valid; reF56, RegexTest_462
                        // valid in both).
                        let before_subtraction =
                            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "If the next character is a raw opening bracket without the dash, the next loop iteration rejects that bracket regardless of the preceding-dash guard.")]
                            self.peek() == Some('-') && self.chars.get(self.pos + 1) == Some(&'[');
                        if self.xsd10()
                            && lo == '-'
                            && matches!(items.last(), Some(Item::Range(..)))
                            && self.peek() != Some(']')
                            && !before_subtraction
                        {
                            return None;
                        }
                        items.push(Item::Ch(lo));
                    }
                }
            }
        }
        None // unterminated class
    }

    fn class_char(&mut self) -> Option<ClassChar> {
        match self.bump()? {
            '\\' => match self.bump()? {
                c @ ('d' | 'D' | 'w' | 'W' | 's' | 'S' | 'i' | 'I' | 'c' | 'C') => {
                    Some(ClassChar::Shorthand(c))
                }
                c @ ('p' | 'P') => {
                    let cat = self.brace_category()?;
                    Some(ClassChar::Prop(self.unicode_prop(&cat)?, c == 'P'))
                }
                'n' => Some(ClassChar::Ch('\n')),
                'r' => Some(ClassChar::Ch('\r')),
                't' => Some(ClassChar::Ch('\t')),
                // Same valid `SingleCharEsc` set as outside a class; `.NET` escapes (`\u0041`,
                // `\x41`, `\o`, …) are not valid XSD escapes (XSTS Regex_w3c/RegexTest_9,11,57,58,65).
                c @ ('\\' | '|' | '.' | '-' | '^' | '?' | '*' | '+' | '{' | '}' | '(' | ')'
                | '[' | ']') => Some(ClassChar::Ch(c)),
                _ => None,
            },
            // An unescaped `[` is not a valid class member in the XSD grammar (it must be `\[`); a
            // literal `[…` inside a class (`[[:]`, `[a[:xyz:]`) is malformed (XSTS
            // Regex_w3c/RegexTest_1473..1477,989..993).
            '[' => None,
            c => Some(ClassChar::Ch(c)),
        }
    }

    /// Resolve a `\p{...}` body to a Unicode property.
    ///
    /// A block name the table does not recognize is resolved per the configured
    /// [`UnknownBlockPolicy`]: the empty set (the default — a mistyped block name then fails
    /// *closed* rather than turning the pattern into "match anything"), a malformed pattern, or
    /// the permissive "every character" reading. The name is recorded either way so the caller can
    /// surface a diagnostic naming it.
    fn unicode_prop(&mut self, name: &str) -> Option<UniProp> {
        let Some(block) = name.strip_prefix("Is") else {
            return Some(UniProp::Category(category_mask(name)));
        };
        if let Some(range) = block_range(block) {
            return Some(UniProp::Block(Some(range)));
        }
        if self.unknown_block.is_none() {
            self.unknown_block = Some(block.into());
        }
        match self.cfg.unknown_block {
            UnknownBlockPolicy::EmptySet => Some(UniProp::Block(None)),
            UnknownBlockPolicy::Error => None,
            UnknownBlockPolicy::MatchAll => Some(UniProp::Block(Some((
                0,
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "U+10FFFF is the largest Rust char; extending the upper bound by one adds no representable character.")]
                0x0010_FFFF,
            )))),
        }
    }
}

enum ClassChar {
    Ch(char),
    Shorthand(char),
    Prop(UniProp, bool),
}

/// Whether `name` is a valid XSD general-category (or category-group) escape.
fn is_general_category(name: &str) -> bool {
    matches!(
        name,
        "L" | "Lu"
            | "Ll"
            | "Lt"
            | "Lm"
            | "Lo"
            | "M"
            | "Mn"
            | "Mc"
            | "Me"
            | "N"
            | "Nd"
            | "Nl"
            | "No"
            | "P"
            | "Pc"
            | "Pd"
            | "Ps"
            | "Pe"
            | "Pi"
            | "Pf"
            | "Po"
            | "Z"
            | "Zs"
            | "Zl"
            | "Zp"
            | "S"
            | "Sm"
            | "Sc"
            | "Sk"
            | "So"
            | "C"
            | "Cc"
            | "Cf"
            | "Co"
            | "Cn"
            | "Cs"
    )
}

/// Resolve a Unicode block name without spaces to its range in the compiled block table.
#[expect(clippy::too_many_lines, reason = "a flat Unicode block table")]
fn block_range(name: &str) -> Option<(u32, u32)> {
    Some(match name {
        "BasicLatin" => (0x0000, 0x007F),
        "Latin-1Supplement" => (0x0080, 0x00FF),
        "LatinExtended-A" => (0x0100, 0x017F),
        "LatinExtended-B" => (0x0180, 0x024F),
        "IPAExtensions" => (0x0250, 0x02AF),
        "SpacingModifierLetters" => (0x02B0, 0x02FF),
        "CombiningDiacriticalMarks" => (0x0300, 0x036F),
        "Greek" | "GreekandCoptic" => (0x0370, 0x03FF),
        "Cyrillic" => (0x0400, 0x04FF),
        "CyrillicSupplement" | "CyrillicSupplementary" => (0x0500, 0x052F),
        "Armenian" => (0x0530, 0x058F),
        "Hebrew" => (0x0590, 0x05FF),
        "Arabic" => (0x0600, 0x06FF),
        "Syriac" => (0x0700, 0x074F),
        "Thaana" => (0x0780, 0x07BF),
        "Devanagari" => (0x0900, 0x097F),
        "Bengali" => (0x0980, 0x09FF),
        "Gurmukhi" => (0x0A00, 0x0A7F),
        "Gujarati" => (0x0A80, 0x0AFF),
        "Oriya" => (0x0B00, 0x0B7F),
        "Tamil" => (0x0B80, 0x0BFF),
        "Telugu" => (0x0C00, 0x0C7F),
        "Kannada" => (0x0C80, 0x0CFF),
        "Malayalam" => (0x0D00, 0x0D7F),
        "Sinhala" => (0x0D80, 0x0DFF),
        "Thai" => (0x0E00, 0x0E7F),
        "Lao" => (0x0E80, 0x0EFF),
        "Tibetan" => (0x0F00, 0x0FFF),
        "Myanmar" => (0x1000, 0x109F),
        "Georgian" => (0x10A0, 0x10FF),
        "HangulJamo" => (0x1100, 0x11FF),
        "Ethiopic" => (0x1200, 0x137F),
        "Cherokee" => (0x13A0, 0x13FF),
        "UnifiedCanadianAboriginalSyllabics" => (0x1400, 0x167F),
        "Ogham" => (0x1680, 0x169F),
        "Runic" => (0x16A0, 0x16FF),
        "Tagalog" => (0x1700, 0x171F),
        "Hanunoo" => (0x1720, 0x173F),
        "Buhid" => (0x1740, 0x175F),
        "Tagbanwa" => (0x1760, 0x177F),
        "Khmer" => (0x1780, 0x17FF),
        "Mongolian" => (0x1800, 0x18AF),
        "Limbu" => (0x1900, 0x194F),
        "TaiLe" => (0x1950, 0x197F),
        "KhmerSymbols" => (0x19E0, 0x19FF),
        "PhoneticExtensions" => (0x1D00, 0x1D7F),
        "LatinExtendedAdditional" => (0x1E00, 0x1EFF),
        "GreekExtended" => (0x1F00, 0x1FFF),
        "GeneralPunctuation" => (0x2000, 0x206F),
        "SuperscriptsandSubscripts" => (0x2070, 0x209F),
        "CurrencySymbols" => (0x20A0, 0x20CF),
        "CombiningMarksforSymbols" | "CombiningDiacriticalMarksforSymbols" => (0x20D0, 0x20FF),
        "LetterlikeSymbols" => (0x2100, 0x214F),
        "NumberForms" => (0x2150, 0x218F),
        "Arrows" => (0x2190, 0x21FF),
        "MathematicalOperators" => (0x2200, 0x22FF),
        "MiscellaneousTechnical" => (0x2300, 0x23FF),
        "ControlPictures" => (0x2400, 0x243F),
        "OpticalCharacterRecognition" => (0x2440, 0x245F),
        "EnclosedAlphanumerics" => (0x2460, 0x24FF),
        "BoxDrawing" => (0x2500, 0x257F),
        "BlockElements" => (0x2580, 0x259F),
        "GeometricShapes" => (0x25A0, 0x25FF),
        "MiscellaneousSymbols" => (0x2600, 0x26FF),
        "Dingbats" => (0x2700, 0x27BF),
        "MiscellaneousMathematicalSymbols-A" => (0x27C0, 0x27EF),
        "SupplementalArrows-A" => (0x27F0, 0x27FF),
        "BraillePatterns" => (0x2800, 0x28FF),
        "SupplementalArrows-B" => (0x2900, 0x297F),
        "MiscellaneousMathematicalSymbols-B" => (0x2980, 0x29FF),
        "SupplementalMathematicalOperators" => (0x2A00, 0x2AFF),
        "CJKRadicalsSupplement" => (0x2E80, 0x2EFF),
        "KangxiRadicals" => (0x2F00, 0x2FDF),
        "IdeographicDescriptionCharacters" => (0x2FF0, 0x2FFF),
        "CJKSymbolsandPunctuation" => (0x3000, 0x303F),
        "Hiragana" => (0x3040, 0x309F),
        "Katakana" => (0x30A0, 0x30FF),
        "Bopomofo" => (0x3100, 0x312F),
        "HangulCompatibilityJamo" => (0x3130, 0x318F),
        "Kanbun" => (0x3190, 0x319F),
        "BopomofoExtended" => (0x31A0, 0x31BF),
        "KatakanaPhoneticExtensions" => (0x31F0, 0x31FF),
        "EnclosedCJKLettersandMonths" => (0x3200, 0x32FF),
        "CJKCompatibility" => (0x3300, 0x33FF),
        "CJKUnifiedIdeographsExtensionA" => (0x3400, 0x4DBF),
        "YijingHexagramSymbols" => (0x4DC0, 0x4DFF),
        "CJKUnifiedIdeographs" => (0x4E00, 0x9FFF),
        "YiSyllables" => (0xA000, 0xA48F),
        "YiRadicals" => (0xA490, 0xA4CF),
        "HangulSyllables" => (0xAC00, 0xD7AF),
        "HighSurrogates" => (0xD800, 0xDB7F),
        "HighPrivateUseSurrogates" => (0xDB80, 0xDBFF),
        "LowSurrogates" => (0xDC00, 0xDFFF),
        "PrivateUse" | "PrivateUseArea" => (0xE000, 0xF8FF),
        "CJKCompatibilityIdeographs" => (0xF900, 0xFAFF),
        "AlphabeticPresentationForms" => (0xFB00, 0xFB4F),
        "ArabicPresentationForms-A" => (0xFB50, 0xFDFF),
        "VariationSelectors" => (0xFE00, 0xFE0F),
        "CombiningHalfMarks" => (0xFE20, 0xFE2F),
        "CJKCompatibilityForms" => (0xFE30, 0xFE4F),
        "SmallFormVariants" => (0xFE50, 0xFE6F),
        "ArabicPresentationForms-B" => (0xFE70, 0xFEFF),
        "HalfwidthandFullwidthForms" => (0xFF00, 0xFFEF),
        "Specials" => (0xFFF0, 0xFFFF),
        "LinearBSyllabary" => (0x10000, 0x1007F),
        "LinearBIdeograms" => (0x10080, 0x100FF),
        "AegeanNumbers" => (0x10100, 0x1013F),
        "OldItalic" => (0x10300, 0x1032F),
        "Gothic" => (0x10330, 0x1034F),
        "Ugaritic" => (0x10380, 0x1039F),
        "Deseret" => (0x10400, 0x1044F),
        "Shavian" => (0x10450, 0x1047F),
        "Osmanya" => (0x10480, 0x104AF),
        "CypriotSyllabary" => (0x10800, 0x1083F),
        "ByzantineMusicalSymbols" => (0x1D000, 0x1D0FF),
        "MusicalSymbols" => (0x1D100, 0x1D1FF),
        "TaiXuanJingSymbols" => (0x1D300, 0x1D35F),
        "MathematicalAlphanumericSymbols" => (0x1D400, 0x1D7FF),
        "CJKUnifiedIdeographsExtensionB" => (0x20000, 0x2A6DF),
        "CJKCompatibilityIdeographsSupplement" => (0x2F800, 0x2FA1F),
        "Tags" => (0xE0000, 0xE007F),
        // Blocks added to the Unicode Character Database after Unicode 3.1 (the edition the
        // XSD 1.0 block list was drawn from). Without them, `\p{IsCoptic}`, `\p{IsVai}`,
        // `\p{IsNKo}`, … resolved to "unrecognized block" and, under the permissive reading,
        // matched *every* character — silently turning a whitelist `pattern` facet into a
        // no-op. Generated from the current `Blocks.txt` (block name with spaces removed).
        "ArabicSupplement" => (0x0750, 0x077F),
        "NKo" => (0x07C0, 0x07FF),
        "Samaritan" => (0x0800, 0x083F),
        "Mandaic" => (0x0840, 0x085F),
        "SyriacSupplement" => (0x0860, 0x086F),
        "ArabicExtended-B" => (0x0870, 0x089F),
        "ArabicExtended-A" => (0x08A0, 0x08FF),
        "EthiopicSupplement" => (0x1380, 0x139F),
        "UnifiedCanadianAboriginalSyllabicsExtended" => (0x18B0, 0x18FF),
        "NewTaiLue" => (0x1980, 0x19DF),
        "Buginese" => (0x1A00, 0x1A1F),
        "TaiTham" => (0x1A20, 0x1AAF),
        "CombiningDiacriticalMarksExtended" => (0x1AB0, 0x1AFF),
        "Balinese" => (0x1B00, 0x1B7F),
        "Sundanese" => (0x1B80, 0x1BBF),
        "Batak" => (0x1BC0, 0x1BFF),
        "Lepcha" => (0x1C00, 0x1C4F),
        "OlChiki" => (0x1C50, 0x1C7F),
        "CyrillicExtended-C" => (0x1C80, 0x1C8F),
        "GeorgianExtended" => (0x1C90, 0x1CBF),
        "SundaneseSupplement" => (0x1CC0, 0x1CCF),
        "VedicExtensions" => (0x1CD0, 0x1CFF),
        "PhoneticExtensionsSupplement" => (0x1D80, 0x1DBF),
        "CombiningDiacriticalMarksSupplement" => (0x1DC0, 0x1DFF),
        "MiscellaneousSymbolsandArrows" => (0x2B00, 0x2BFF),
        "Glagolitic" => (0x2C00, 0x2C5F),
        "LatinExtended-C" => (0x2C60, 0x2C7F),
        "Coptic" => (0x2C80, 0x2CFF),
        "GeorgianSupplement" => (0x2D00, 0x2D2F),
        "Tifinagh" => (0x2D30, 0x2D7F),
        "EthiopicExtended" => (0x2D80, 0x2DDF),
        "CyrillicExtended-A" => (0x2DE0, 0x2DFF),
        "SupplementalPunctuation" => (0x2E00, 0x2E7F),
        "CJKStrokes" => (0x31C0, 0x31EF),
        "Lisu" => (0xA4D0, 0xA4FF),
        "Vai" => (0xA500, 0xA63F),
        "CyrillicExtended-B" => (0xA640, 0xA69F),
        "Bamum" => (0xA6A0, 0xA6FF),
        "ModifierToneLetters" => (0xA700, 0xA71F),
        "LatinExtended-D" => (0xA720, 0xA7FF),
        "SylotiNagri" => (0xA800, 0xA82F),
        "CommonIndicNumberForms" => (0xA830, 0xA83F),
        "Phags-pa" => (0xA840, 0xA87F),
        "Saurashtra" => (0xA880, 0xA8DF),
        "DevanagariExtended" => (0xA8E0, 0xA8FF),
        "KayahLi" => (0xA900, 0xA92F),
        "Rejang" => (0xA930, 0xA95F),
        "HangulJamoExtended-A" => (0xA960, 0xA97F),
        "Javanese" => (0xA980, 0xA9DF),
        "MyanmarExtended-B" => (0xA9E0, 0xA9FF),
        "Cham" => (0xAA00, 0xAA5F),
        "MyanmarExtended-A" => (0xAA60, 0xAA7F),
        "TaiViet" => (0xAA80, 0xAADF),
        "MeeteiMayekExtensions" => (0xAAE0, 0xAAFF),
        "EthiopicExtended-A" => (0xAB00, 0xAB2F),
        "LatinExtended-E" => (0xAB30, 0xAB6F),
        "CherokeeSupplement" => (0xAB70, 0xABBF),
        "MeeteiMayek" => (0xABC0, 0xABFF),
        "HangulJamoExtended-B" => (0xD7B0, 0xD7FF),
        "VerticalForms" => (0xFE10, 0xFE1F),
        "AncientGreekNumbers" => (0x10140, 0x1018F),
        "AncientSymbols" => (0x10190, 0x101CF),
        "PhaistosDisc" => (0x101D0, 0x101FF),
        "Lycian" => (0x10280, 0x1029F),
        "Carian" => (0x102A0, 0x102DF),
        "CopticEpactNumbers" => (0x102E0, 0x102FF),
        "OldPermic" => (0x10350, 0x1037F),
        "OldPersian" => (0x103A0, 0x103DF),
        "Osage" => (0x104B0, 0x104FF),
        "Elbasan" => (0x10500, 0x1052F),
        "CaucasianAlbanian" => (0x10530, 0x1056F),
        "Vithkuqi" => (0x10570, 0x105BF),
        "Todhri" => (0x105C0, 0x105FF),
        "LinearA" => (0x10600, 0x1077F),
        "LatinExtended-F" => (0x10780, 0x107BF),
        "ImperialAramaic" => (0x10840, 0x1085F),
        "Palmyrene" => (0x10860, 0x1087F),
        "Nabataean" => (0x10880, 0x108AF),
        "Hatran" => (0x108E0, 0x108FF),
        "Phoenician" => (0x10900, 0x1091F),
        "Lydian" => (0x10920, 0x1093F),
        "Sidetic" => (0x10940, 0x1095F),
        "MeroiticHieroglyphs" => (0x10980, 0x1099F),
        "MeroiticCursive" => (0x109A0, 0x109FF),
        "Kharoshthi" => (0x10A00, 0x10A5F),
        "OldSouthArabian" => (0x10A60, 0x10A7F),
        "OldNorthArabian" => (0x10A80, 0x10A9F),
        "Manichaean" => (0x10AC0, 0x10AFF),
        "Avestan" => (0x10B00, 0x10B3F),
        "InscriptionalParthian" => (0x10B40, 0x10B5F),
        "InscriptionalPahlavi" => (0x10B60, 0x10B7F),
        "PsalterPahlavi" => (0x10B80, 0x10BAF),
        "OldTurkic" => (0x10C00, 0x10C4F),
        "OldHungarian" => (0x10C80, 0x10CFF),
        "HanifiRohingya" => (0x10D00, 0x10D3F),
        "Garay" => (0x10D40, 0x10D8F),
        "RumiNumeralSymbols" => (0x10E60, 0x10E7F),
        "Yezidi" => (0x10E80, 0x10EBF),
        "ArabicExtended-C" => (0x10EC0, 0x10EFF),
        "OldSogdian" => (0x10F00, 0x10F2F),
        "Sogdian" => (0x10F30, 0x10F6F),
        "OldUyghur" => (0x10F70, 0x10FAF),
        "Chorasmian" => (0x10FB0, 0x10FDF),
        "Elymaic" => (0x10FE0, 0x10FFF),
        "Brahmi" => (0x11000, 0x1107F),
        "Kaithi" => (0x11080, 0x110CF),
        "SoraSompeng" => (0x110D0, 0x110FF),
        "Chakma" => (0x11100, 0x1114F),
        "Mahajani" => (0x11150, 0x1117F),
        "Sharada" => (0x11180, 0x111DF),
        "SinhalaArchaicNumbers" => (0x111E0, 0x111FF),
        "Khojki" => (0x11200, 0x1124F),
        "Multani" => (0x11280, 0x112AF),
        "Khudawadi" => (0x112B0, 0x112FF),
        "Grantha" => (0x11300, 0x1137F),
        "Tulu-Tigalari" => (0x11380, 0x113FF),
        "Newa" => (0x11400, 0x1147F),
        "Tirhuta" => (0x11480, 0x114DF),
        "Siddham" => (0x11580, 0x115FF),
        "Modi" => (0x11600, 0x1165F),
        "MongolianSupplement" => (0x11660, 0x1167F),
        "Takri" => (0x11680, 0x116CF),
        "MyanmarExtended-C" => (0x116D0, 0x116FF),
        "Ahom" => (0x11700, 0x1174F),
        "Dogra" => (0x11800, 0x1184F),
        "WarangCiti" => (0x118A0, 0x118FF),
        "DivesAkuru" => (0x11900, 0x1195F),
        "Nandinagari" => (0x119A0, 0x119FF),
        "ZanabazarSquare" => (0x11A00, 0x11A4F),
        "Soyombo" => (0x11A50, 0x11AAF),
        "UnifiedCanadianAboriginalSyllabicsExtended-A" => (0x11AB0, 0x11ABF),
        "PauCinHau" => (0x11AC0, 0x11AFF),
        "DevanagariExtended-A" => (0x11B00, 0x11B5F),
        "SharadaSupplement" => (0x11B60, 0x11B7F),
        "Sunuwar" => (0x11BC0, 0x11BFF),
        "Bhaiksuki" => (0x11C00, 0x11C6F),
        "Marchen" => (0x11C70, 0x11CBF),
        "MasaramGondi" => (0x11D00, 0x11D5F),
        "GunjalaGondi" => (0x11D60, 0x11DAF),
        "TolongSiki" => (0x11DB0, 0x11DEF),
        "Makasar" => (0x11EE0, 0x11EFF),
        "Kawi" => (0x11F00, 0x11F5F),
        "LisuSupplement" => (0x11FB0, 0x11FBF),
        "TamilSupplement" => (0x11FC0, 0x11FFF),
        "Cuneiform" => (0x12000, 0x123FF),
        "CuneiformNumbersandPunctuation" => (0x12400, 0x1247F),
        "EarlyDynasticCuneiform" => (0x12480, 0x1254F),
        "Cypro-Minoan" => (0x12F90, 0x12FFF),
        "EgyptianHieroglyphs" => (0x13000, 0x1342F),
        "EgyptianHieroglyphFormatControls" => (0x13430, 0x1345F),
        "EgyptianHieroglyphsExtended-A" => (0x13460, 0x143FF),
        "AnatolianHieroglyphs" => (0x14400, 0x1467F),
        "GurungKhema" => (0x16100, 0x1613F),
        "BamumSupplement" => (0x16800, 0x16A3F),
        "Mro" => (0x16A40, 0x16A6F),
        "Tangsa" => (0x16A70, 0x16ACF),
        "BassaVah" => (0x16AD0, 0x16AFF),
        "PahawhHmong" => (0x16B00, 0x16B8F),
        "KiratRai" => (0x16D40, 0x16D7F),
        "Medefaidrin" => (0x16E40, 0x16E9F),
        "BeriaErfe" => (0x16EA0, 0x16EDF),
        "Miao" => (0x16F00, 0x16F9F),
        "IdeographicSymbolsandPunctuation" => (0x16FE0, 0x16FFF),
        "Tangut" => (0x17000, 0x187FF),
        "TangutComponents" => (0x18800, 0x18AFF),
        "KhitanSmallScript" => (0x18B00, 0x18CFF),
        "TangutSupplement" => (0x18D00, 0x18D7F),
        "TangutComponentsSupplement" => (0x18D80, 0x18DFF),
        "KanaExtended-B" => (0x1AFF0, 0x1AFFF),
        "KanaSupplement" => (0x1B000, 0x1B0FF),
        "KanaExtended-A" => (0x1B100, 0x1B12F),
        "SmallKanaExtension" => (0x1B130, 0x1B16F),
        "Nushu" => (0x1B170, 0x1B2FF),
        "Duployan" => (0x1BC00, 0x1BC9F),
        "ShorthandFormatControls" => (0x1BCA0, 0x1BCAF),
        "SymbolsforLegacyComputingSupplement" => (0x1CC00, 0x1CEBF),
        "MiscellaneousSymbolsSupplement" => (0x1CEC0, 0x1CEFF),
        "ZnamennyMusicalNotation" => (0x1CF00, 0x1CFCF),
        "AncientGreekMusicalNotation" => (0x1D200, 0x1D24F),
        "KaktovikNumerals" => (0x1D2C0, 0x1D2DF),
        "MayanNumerals" => (0x1D2E0, 0x1D2FF),
        "CountingRodNumerals" => (0x1D360, 0x1D37F),
        "SuttonSignWriting" => (0x1D800, 0x1DAAF),
        "LatinExtended-G" => (0x1DF00, 0x1DFFF),
        "GlagoliticSupplement" => (0x1E000, 0x1E02F),
        "CyrillicExtended-D" => (0x1E030, 0x1E08F),
        "NyiakengPuachueHmong" => (0x1E100, 0x1E14F),
        "Toto" => (0x1E290, 0x1E2BF),
        "Wancho" => (0x1E2C0, 0x1E2FF),
        "NagMundari" => (0x1E4D0, 0x1E4FF),
        "OlOnal" => (0x1E5D0, 0x1E5FF),
        "TaiYo" => (0x1E6C0, 0x1E6FF),
        "EthiopicExtended-B" => (0x1E7E0, 0x1E7FF),
        "MendeKikakui" => (0x1E800, 0x1E8DF),
        "Adlam" => (0x1E900, 0x1E95F),
        "IndicSiyaqNumbers" => (0x1EC70, 0x1ECBF),
        "OttomanSiyaqNumbers" => (0x1ED00, 0x1ED4F),
        "ArabicMathematicalAlphabeticSymbols" => (0x1EE00, 0x1EEFF),
        "MahjongTiles" => (0x1F000, 0x1F02F),
        "DominoTiles" => (0x1F030, 0x1F09F),
        "PlayingCards" => (0x1F0A0, 0x1F0FF),
        "EnclosedAlphanumericSupplement" => (0x1F100, 0x1F1FF),
        "EnclosedIdeographicSupplement" => (0x1F200, 0x1F2FF),
        "MiscellaneousSymbolsandPictographs" => (0x1F300, 0x1F5FF),
        "Emoticons" => (0x1F600, 0x1F64F),
        "OrnamentalDingbats" => (0x1F650, 0x1F67F),
        "TransportandMapSymbols" => (0x1F680, 0x1F6FF),
        "AlchemicalSymbols" => (0x1F700, 0x1F77F),
        "GeometricShapesExtended" => (0x1F780, 0x1F7FF),
        "SupplementalArrows-C" => (0x1F800, 0x1F8FF),
        "SupplementalSymbolsandPictographs" => (0x1F900, 0x1F9FF),
        "ChessSymbols" => (0x1FA00, 0x1FA6F),
        "SymbolsandPictographsExtended-A" => (0x1FA70, 0x1FAFF),
        "SymbolsforLegacyComputing" => (0x1FB00, 0x1FBFF),
        "CJKUnifiedIdeographsExtensionC" => (0x2A700, 0x2B73F),
        "CJKUnifiedIdeographsExtensionD" => (0x2B740, 0x2B81F),
        "CJKUnifiedIdeographsExtensionE" => (0x2B820, 0x2CEAF),
        "CJKUnifiedIdeographsExtensionF" => (0x2CEB0, 0x2EBEF),
        "CJKUnifiedIdeographsExtensionI" => (0x2EBF0, 0x2EE5F),
        "CJKUnifiedIdeographsExtensionG" => (0x30000, 0x3134F),
        "CJKUnifiedIdeographsExtensionH" => (0x31350, 0x323AF),
        "CJKUnifiedIdeographsExtensionJ" => (0x323B0, 0x3347F),
        "VariationSelectorsSupplement" => (0xE0100, 0xE01EF),
        "SupplementaryPrivateUseArea-A" => (0xF0000, 0xFFFFF),
        "SupplementaryPrivateUseArea-B" => (0x10_0000, 0x10_FFFF),
        _ => return None,
    })
}

const fn category_bit(category: G) -> u32 {
    assert!((category as u32) < 32, "category bits fit in a u32 mask");
    1u32 << (category as u32)
}

const DIGIT_MASK: u32 = category_bit(G::DecimalNumber);
const PUNCTUATION_MASK: u32 = category_bit(G::ConnectorPunctuation)
    | category_bit(G::DashPunctuation)
    | category_bit(G::OpenPunctuation)
    | category_bit(G::ClosePunctuation)
    | category_bit(G::InitialPunctuation)
    | category_bit(G::FinalPunctuation)
    | category_bit(G::OtherPunctuation);
const SEPARATOR_MASK: u32 = category_bit(G::SpaceSeparator)
    | category_bit(G::LineSeparator)
    | category_bit(G::ParagraphSeparator);
const OTHER_MASK: u32 = category_bit(G::Control)
    | category_bit(G::Format)
    | category_bit(G::Surrogate)
    | category_bit(G::PrivateUse)
    | category_bit(G::Unassigned);
const WORD_EXCLUDED_MASK: u32 = PUNCTUATION_MASK | SEPARATOR_MASK | OTHER_MASK;

fn category_mask(cat: &str) -> u32 {
    match cat {
        "L" => {
            category_bit(G::UppercaseLetter)
                | category_bit(G::LowercaseLetter)
                | category_bit(G::TitlecaseLetter)
                | category_bit(G::ModifierLetter)
                | category_bit(G::OtherLetter)
        }
        "Lu" => category_bit(G::UppercaseLetter),
        "Ll" => category_bit(G::LowercaseLetter),
        "Lt" => category_bit(G::TitlecaseLetter),
        "Lm" => category_bit(G::ModifierLetter),
        "Lo" => category_bit(G::OtherLetter),
        "M" => {
            category_bit(G::NonspacingMark)
                | category_bit(G::SpacingMark)
                | category_bit(G::EnclosingMark)
        }
        "Mn" => category_bit(G::NonspacingMark),
        "Mc" => category_bit(G::SpacingMark),
        "Me" => category_bit(G::EnclosingMark),
        "N" => DIGIT_MASK | category_bit(G::LetterNumber) | category_bit(G::OtherNumber),
        "Nd" => DIGIT_MASK,
        "Nl" => category_bit(G::LetterNumber),
        "No" => category_bit(G::OtherNumber),
        "P" => PUNCTUATION_MASK,
        "Pc" => category_bit(G::ConnectorPunctuation),
        "Pd" => category_bit(G::DashPunctuation),
        "Ps" => category_bit(G::OpenPunctuation),
        "Pe" => category_bit(G::ClosePunctuation),
        "Pi" => category_bit(G::InitialPunctuation),
        "Pf" => category_bit(G::FinalPunctuation),
        "Po" => category_bit(G::OtherPunctuation),
        "S" => {
            category_bit(G::MathSymbol)
                | category_bit(G::CurrencySymbol)
                | category_bit(G::ModifierSymbol)
                | category_bit(G::OtherSymbol)
        }
        "Sm" => category_bit(G::MathSymbol),
        "Sc" => category_bit(G::CurrencySymbol),
        "Sk" => category_bit(G::ModifierSymbol),
        "So" => category_bit(G::OtherSymbol),
        "Z" => SEPARATOR_MASK,
        "Zs" => category_bit(G::SpaceSeparator),
        "Zl" => category_bit(G::LineSeparator),
        "Zp" => category_bit(G::ParagraphSeparator),
        "C" => OTHER_MASK,
        "Cc" => category_bit(G::Control),
        "Cf" => category_bit(G::Format),
        "Co" => category_bit(G::PrivateUse),
        "Cn" => category_bit(G::Unassigned),
        _ => 0,
    }
}

#[cfg(test)]
fn matches_prop(prop: &UniProp, c: char) -> bool {
    matches_prop_cached(prop, c, &mut None)
}

fn matches_prop_cached(prop: &UniProp, c: char, category: &mut Option<u32>) -> bool {
    match prop {
        UniProp::Category(mask) => {
            mask & *category.get_or_insert_with(|| category_bit(get_general_category(c))) != 0
        }
        UniProp::Block(Some((lo, hi))) => (*lo..=*hi).contains(&(c as u32)),
        UniProp::Block(None) => false,
    }
}

fn shorthand_matches(s: char, c: char) -> bool {
    // Per the XML Schema regex spec, `\s` is exactly `[#x20\t\n\r]` (not Unicode whitespace).
    // `Class::new` turns `\d`, `\D`, `\w` and `\W` into category properties, so they never reach here.
    match s {
        's' => chars::is_whitespace(c),
        'S' => !chars::is_whitespace(c),
        'i' => xml_name_start(c),
        'I' => !xml_name_start(c),
        'c' => xml_name_char(c),
        'C' => !xml_name_char(c),
        _ => false,
    }
}

/// XSD regex `\i` matches an XML name-start character (`Letter | '_' | ':'`); `\c` matches an XML
/// `NameChar`. These use the exact XML character tables (via `crate::chars`) rather than a
/// "non-ASCII is a letter" shortcut, so combining marks, digits and punctuation are classified
/// correctly (XSTS XmlVersions/xv005,xv006,xv008,xv100*).
fn xml_name_start(c: char) -> bool {
    chars::is_name_start(c)
}

fn xml_name_char(c: char) -> bool {
    chars::is_name_char(c)
}

fn item_matches(item: &Item, c: char, category: &mut Option<u32>) -> bool {
    match item {
        Item::Ch(ch) => *ch == c,
        Item::Range(lo, hi) => *lo <= c && c <= *hi,
        Item::Shorthand(shorthand) => shorthand_matches(*shorthand, c),
        Item::Prop(prop, negated) => matches_prop_cached(prop, c, category) ^ *negated,
    }
}

/// Whether `class` matches `c`, counting the visits in `steps`.
///
/// The ASCII case is a bitmap lookup, inlined into the matching loops. Other characters go to
/// [`non_ascii_class_matches`], which takes the count by value so that the caller's count can stay
/// in a register.
#[inline]
fn class_matches(class: &Class, c: char, steps: &mut u64) -> Option<bool> {
    if let Ok(byte) = u8::try_from(c as u32)
        && byte.is_ascii()
    {
        *steps = steps.saturating_add(1);
        return (*steps <= MAX_MATCH_STEPS).then(|| class.ascii_matches(byte));
    }
    let (matched, charged) = non_ascii_class_matches(class, c, *steps);
    *steps = charged;
    matched
}

/// [`class_matches`] for a character outside ASCII: the verdict and the new step count.
///
/// The `subtract` chain is walked with an explicit loop rather than by self-recursion: the parser
/// caps subtraction nesting, but an iterative walk removes matching as a stack-depth dimension
/// altogether (it runs once per character of every validated value).
#[inline(never)]
fn non_ascii_class_matches(class: &Class, c: char, mut steps: u64) -> (Option<bool>, u64) {
    let mut current = class;
    let mut category = None;
    // `f(C) = base(C) && !f(C.subtract)`, so the answer that makes the *outermost* class match
    // alternates down the chain; `want` carries it.
    let mut want = true;
    loop {
        steps = steps.saturating_add(1);
        if steps > MAX_MATCH_STEPS {
            return (None, steps);
        }
        let mut hit = false;
        for item in &current.items {
            steps = steps.saturating_add(1);
            if steps > MAX_MATCH_STEPS {
                return (None, steps);
            }
            let m = item_matches(item, c, &mut category);
            if m {
                hit = true;
                break;
            }
        }
        if !(hit ^ current.negated) {
            // This level does not match, so `f(current) == false`.
            return (Some(!want), steps);
        }
        let Some(next) = current.subtract.as_deref() else {
            // No subtraction: `f(current) == true`.
            return (Some(want), steps);
        };
        current = next;
        want = !want;
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::string::ToString;
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    use core::ptr;

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn dec12_program_vector_slack_reports_spare_instruction_bytes() {
        let mut regex = Regex::compile("a");
        let program = Arc::get_mut(regex.program.as_mut().expect("compiled")).expect("unique");
        program.insts.reserve_exact(7);
        let spare = program.insts.capacity() - program.insts.len();
        assert!(spare >= 7);
        assert!(size_of::<Inst>() > 1);
        let address = ptr::from_ref(program) as usize;
        assert_eq!(
            regex.program_vector_slack(),
            Some((address, spare * size_of::<Inst>()))
        );
        assert_eq!(
            regex.clone().program_vector_slack(),
            regex.program_vector_slack()
        );
        assert_eq!(Regex::compile("[").program_vector_slack(), None);
    }

    #[test]
    fn dec12_repeat_preflight_bounds_checked_instruction_products() {
        let node = Node::Repeat {
            node: Box::new(Node::Repeat {
                node: Box::new(Node::Char('a')),
                min: 70_000,
                max: Some(70_000),
            }),
            min: 70_000,
            max: Some(70_000),
        };
        assert_eq!(node.instruction_len(), None);
        assert_eq!(node.program_len(), None);
    }

    #[test]
    fn zero_dec11_repeat_size_checks_each_independent_overflow_before_allocation() {
        assert_eq!(repeat_instruction_count(3, 2, 4), Some(22));
        assert_eq!(repeat_instruction_count(usize::MAX / 2 + 1, 2, 0), None);
        assert_eq!(repeat_instruction_count(usize::MAX, 0, 0), None);
        assert_eq!(repeat_instruction_count(usize::MAX / 2, 0, 3), None);
        assert_eq!(
            repeat_instruction_count(usize::MAX / 2, 1, 1),
            Some(usize::MAX)
        );
        assert_eq!(repeat_instruction_count(usize::MAX / 2, 2, 1), None);
        let regex = Regex::compile("a{2,4}");
        for (text, expected) in [("a", false), ("aa", true), ("aaaa", true), ("aaaaa", false)] {
            assert_eq!(regex.is_match(text), expected, "{text}");
        }
    }

    #[test]
    fn zero_dec11_unbounded_quantifiers_keep_more_than_the_required_prefix() {
        let regex = Regex::compile("a{2,}");
        assert!(!regex.is_match("a"));
        assert!(regex.is_match("aa"));
        assert!(regex.is_match("aaaaa"));
    }

    #[test]
    fn dec10_complete_patterns_obey_instruction_admission_and_reject_oversized_nested_bodies() {
        use crate::dom::ReadOnlyDocument;
        use crate::stream::adapters::StringEventReader;
        use crate::xsd::{
            CompilationError, CompilationResource, Schema as PublicSchema, SchemaOptions,
        };

        fn compile_pattern(pattern: &str, limit: usize) -> Result<PublicSchema, CompilationError> {
            let source = format!(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:simpleType name='S'><xs:restriction base='xs:string'><xs:pattern value='{pattern}'/></xs:restriction></xs:simpleType><xs:element name='r' type='S'/></xs:schema>"
            );
            let document =
                ReadOnlyDocument::parse(StringEventReader::from_str(&source)).expect("schema XML");
            PublicSchema::compile_with_options(
                document,
                SchemaOptions::default().with_max_regex_instructions(limit),
            )
            .map(|step| step.into_result().expect("self-contained schema"))
        }

        let small = compile_pattern("a{1}", 2).expect("one character plus Match");
        for (xml, valid) in [("<r>a</r>", true), ("<r>b</r>", false)] {
            let document =
                ReadOnlyDocument::parse(StringEventReader::from_str(xml)).expect("instance");
            assert_eq!(
                small.validate(&document).expect("assessment").is_valid(),
                valid
            );
        }

        let boundary = "a{99998}b{1}";
        let schema = compile_pattern(boundary, 100_000)
            .expect("99999 characters plus Match fit the individual program ceiling");
        let document = ReadOnlyDocument::parse(StringEventReader::from_str("<r>b</r>"))
            .expect("short nonmatching instance");
        assert!(!schema.validate(&document).expect("assessment").is_valid());
        let error = compile_pattern(boundary, 99_999)
            .expect_err("the same complete program exceeds the aggregate allowance by one");
        assert!(matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::RegexInstructions,
                limit: 99_999,
                ..
            }
        ));

        let error = compile_pattern("(a{100000}){1}", 100_000)
            .expect_err("the nested body leaves no room for Match");
        assert!(matches!(error, CompilationError::Schema(_)), "{error}");
    }

    #[test]
    fn campaign_preflight_sizing_avoids_retained_instruction_overallocation() {
        for length in [17, 35, 100] {
            let node = Node::Concat((0..length).map(|_| Node::Char('a')).collect());
            let required = node.program_len().expect("bounded concatenation");
            let program = Program::compile_sized(&node, required).expect("sized compilation");
            assert_eq!(program.insts.capacity(), program.insts.len());
        }
    }

    #[test]
    fn latest_regex_parser_failure_edges_remain_none() {
        let parser = |text: &str, lenient| Parser {
            chars: text.chars().collect(),
            pos: 0,
            depth: 0,
            cfg: RegexConfig {
                lenient,
                ..RegexConfig::default()
            },
            unknown_block: None,
        };
        assert!(parser("", false).atom().is_none());
        assert!(parser("{ZZ}", false).brace_category().is_none());
        assert!(parser("{2x}", false).bounds().is_none());
        assert!(parser("{2,x}", false).bounds().is_none());
        assert!(parser("{2,3", false).bounds().is_none());
        assert!(parser("{2,3x", false).bounds().is_none());
        assert_eq!(parser("{2}", true).bounds(), Some((2, Some(2))));
    }

    #[test]
    fn latest_program_advance_rejects_before_matching_when_work_is_exhausted() {
        let program = Program::new(0, vec![Inst::Char { ch: 'a', next: 1 }, Inst::Match]);
        let mut scratch = Scratch::new(2);
        scratch.current.insert(0);
        let mut steps = MAX_MATCH_STEPS;
        assert!(!program.advance('a', &mut scratch, &mut steps));
        assert_eq!(steps, MAX_MATCH_STEPS + 1);
    }

    #[test]
    fn latest_repetition_recognizer_requires_the_complete_program_shape() {
        let valid = vec![
            Inst::Char { ch: 'a', next: 2 },
            Inst::Char { ch: 'a', next: 2 },
            Inst::Split {
                first: 1,
                second: 3,
            },
            Inst::Match,
        ];
        assert_eq!(
            Program::repetition_minimum(0, &valid).map(NonZeroUsize::get),
            Some(2)
        );
        assert!(Program::repetition_minimum(1, &valid).is_none());
        let wrong_split = vec![
            Inst::Char { ch: 'a', next: 2 },
            Inst::Char { ch: 'a', next: 2 },
            Inst::Split {
                first: 0,
                second: 3,
            },
            Inst::Match,
        ];
        assert!(Program::repetition_minimum(0, &wrong_split).is_none());
        let mixed = vec![
            Inst::Any { next: 2 },
            Inst::Char { ch: 'a', next: 2 },
            Inst::Split {
                first: 1,
                second: 3,
            },
            Inst::Match,
        ];
        assert!(Program::repetition_minimum(0, &mixed).is_none());
    }

    #[test]
    fn latest_alternation_preflight_preserves_exact_lengths_and_nested_failures() {
        assert_eq!(
            Node::Alt(vec![Node::Char('a'), Node::Char('b')]).instruction_len(),
            Some(3)
        );
        let oversized = Node::Repeat {
            node: Box::new(Node::Char('a')),
            min: u32::MAX,
            max: Some(u32::MAX),
        };
        assert!(
            Node::Alt(vec![Node::Char('a'), oversized])
                .instruction_len()
                .is_none()
        );
    }

    #[test]
    fn latest_non_ascii_subtraction_and_first_hit_have_exact_work_oracles() {
        let class = Class::new(false, vec![Item::Ch('é'), Item::Ch('x')], None);
        assert_eq!(non_ascii_class_matches(&class, 'é', 0), (Some(true), 2));
        let class = Class::new(
            false,
            vec![Item::Ch('é')],
            Some(Box::new(Class::new(false, vec![Item::Ch('x')], None))),
        );
        assert_eq!(non_ascii_class_matches(&class, 'é', 0), (Some(true), 4));
    }

    #[test]
    fn mutation_class_ranges_keep_escapes_subtraction_and_version_rules_separate() {
        for xsd10 in [false, true] {
            let cfg = RegexConfig {
                xsd10,
                ..RegexConfig::default()
            };
            for (pattern, members) in [
                (r"[a\-b]", "a-b"),
                ("[a-zXY]", "azXY"),
                ("[a-z--[b-z]]", "a-"),
            ] {
                let regex = Regex::compile_with(pattern, cfg);
                assert!(regex.is_valid(), "{pattern} in XSD10={xsd10}");
                for member in members.chars() {
                    assert!(regex.is_match(&member.to_string()), "{pattern}: {member}");
                }
                assert!(!regex.is_match("!"));
            }
            for pattern in ["[ab[c]]", "[A-[]", "[a-z-[]", "[-[]"] {
                assert!(!Regex::compile_with(pattern, cfg).is_valid(), "{pattern}");
            }
            let regex = Regex::compile_with("[a-z--]", cfg);
            assert_eq!(regex.is_valid(), !xsd10);
            if !xsd10 {
                assert!(regex.is_match("-"));
                assert!(!regex.is_match("!"));
            }
        }
    }

    #[test]
    fn mutation_repetition_and_linear_paths_share_exact_simulation_charges() {
        for pattern in ["a{3,}", "a{4,}", "abc", "[a-z]bc", "[]"] {
            let regex = Regex::compile(pattern);
            let Some(program) = regex.program.as_ref() else {
                continue;
            };
            for value in ["", "a", "aa", "aaa", "aaaa", "abc", "abx", "ébc"] {
                for remaining in 0..=24 {
                    let initial = MAX_MATCH_STEPS - remaining;
                    let mut expected_steps = initial;
                    let expected = program.run_states_charged(
                        value,
                        &mut Scratch::new(program.insts.len()),
                        &mut expected_steps,
                    );
                    let mut actual_steps = initial;
                    let actual = if let Some(minimum) = program.repetition_minimum {
                        program.run_repetition(value, minimum.get() - 1, &mut actual_steps)
                    } else if program.linear {
                        program.run_linear_charged(value, &mut actual_steps)
                    } else {
                        continue;
                    };
                    assert_eq!(
                        (actual, actual_steps.min(MAX_MATCH_STEPS + 1)),
                        (expected, expected_steps.min(MAX_MATCH_STEPS + 1)),
                        "{pattern} {value:?} budget {remaining}"
                    );
                }
            }
        }
        for node in [
            Node::Repeat {
                node: Box::new(Node::Char('a')),
                min: 2,
                max: Some(1),
            },
            Node::Concat(vec![
                Node::Char('a'),
                Node::Repeat {
                    node: Box::new(Node::Char('b')),
                    min: 2,
                    max: Some(1),
                },
            ]),
        ] {
            let program = Program::compile_sized(&node, node.program_len().unwrap()).unwrap();
            for value in ["", "a", "aa"] {
                for remaining in 0..=6 {
                    let mut expected_steps = MAX_MATCH_STEPS - remaining;
                    let expected = program.run_states_charged(
                        value,
                        &mut Scratch::new(program.insts.len()),
                        &mut expected_steps,
                    );
                    let mut steps = MAX_MATCH_STEPS - remaining;
                    assert_eq!(
                        (program.run_linear_charged(value, &mut steps), steps),
                        (expected, expected_steps)
                    );
                }
            }
        }
    }

    #[test]
    fn deterministic_repetitions_match_state_set_simulation() {
        for pattern in [
            "a*",
            "a+",
            "a{3,}",
            ".+",
            r"\d+",
            r"\w*",
            r"\p{L}{2,}",
            "[a-z-[b]]+",
        ] {
            let regex = Regex::compile(pattern);
            let program = regex.program.as_ref().unwrap();
            assert!(program.repetition_minimum.is_some(), "{pattern}");
            for value in [
                "", "a", "aa", "aaaa", "ab", "b", "123", "١٢", "λ", "λλ", "a\n", "a\r",
            ] {
                assert_eq!(
                    Program::run_with(program, value, &mut MatchScratch::default()),
                    program.run_states(value, &mut Scratch::new(program.insts.len())),
                    "{pattern} {value:?}"
                );
            }
        }
        for pattern in ["a?", "a{1,3}", "a*b*", "(ab)+", "(a|b)+", "a+b"] {
            assert!(
                Regex::compile(pattern)
                    .program
                    .unwrap()
                    .repetition_minimum
                    .is_none(),
                "{pattern}"
            );
        }
    }

    #[test]
    fn deterministic_repetitions_preserve_epsilon_and_work_boundaries() {
        let regex = Regex::compile(r"\d+");
        let program = regex.program.as_ref().unwrap();
        let mut steps = MAX_MATCH_STEPS - 12;
        assert!(program.run_repetition("12", 1, &mut steps));
        assert_eq!(steps, MAX_MATCH_STEPS);
        let mut steps = MAX_MATCH_STEPS - 11;
        assert!(!program.run_repetition("12", 1, &mut steps));
        assert_eq!(steps, MAX_MATCH_STEPS + 1);
        let mut steps = MAX_MATCH_STEPS - 1;
        assert!(!program.run_repetition("12", 1, &mut steps));
        assert_eq!(steps, MAX_MATCH_STEPS + 1);
        let regex = Regex::compile("a*");
        let program = regex.program.as_ref().unwrap();
        assert!(matches!(program.insts[1], Inst::Split { .. }));
        assert!(!program.run_repetition("a", 1, &mut 0));
        let mut steps = MAX_MATCH_STEPS - 3;
        assert!(program.run_repetition("", 0, &mut steps));
        assert_eq!(steps, MAX_MATCH_STEPS);
        let mut steps = MAX_MATCH_STEPS - 2;
        assert!(!program.run_repetition("", 0, &mut steps));
        assert_eq!(steps, MAX_MATCH_STEPS + 1);
    }

    #[test]
    fn repetition_fast_path_does_not_allocate_or_poison_match_scratch() {
        let mut scratch = MatchScratch::default();
        let repeat = Regex::compile("[a-z]+");
        assert!(repeat.is_match_with("aaaa", &mut scratch));
        assert_eq!(scratch.retained_capacity(), 0);
        let compound = Regex::compile("(ab|c)+");
        assert!(compound.is_match_with("abcc", &mut scratch));
        assert!(!repeat.is_match_with("1", &mut scratch));
        assert!(repeat.is_match_with("abc", &mut scratch));
        assert!(!compound.is_match_with("ac", &mut scratch));
        assert!(compound.is_match_with("abab", &mut scratch));
    }

    #[test]
    fn class_items_and_subtractions_share_the_match_budget() {
        let class = Class::new(
            false,
            vec![Item::Ch('α'), Item::Ch('α'), Item::Ch('λ')],
            Some(Box::new(Class::new(true, vec![Item::Ch('λ')], None))),
        );
        let mut steps = MAX_MATCH_STEPS - 6;
        assert_eq!(class_matches(&class, 'λ', &mut steps), Some(true));
        assert_eq!(steps, MAX_MATCH_STEPS);
        let mut steps = MAX_MATCH_STEPS - 5;
        assert_eq!(class_matches(&class, 'λ', &mut steps), None);
        assert_eq!(steps, MAX_MATCH_STEPS + 1);
        let mut steps = MAX_MATCH_STEPS - 3;
        assert_eq!(class_matches(&class, 'β', &mut steps), None);
        let mut steps = MAX_MATCH_STEPS;
        assert_eq!(class_matches(&class, 'λ', &mut steps), None);
        assert_eq!(steps, MAX_MATCH_STEPS + 1);
    }

    #[test]
    fn ascii_class_lookup_charges_one_bounded_visit() {
        let class = Class::new(
            false,
            vec![Item::Ch('a'), Item::Ch('b'), Item::Ch('z')],
            Some(Box::new(Class::new(true, vec![Item::Ch('z')], None))),
        );
        let mut steps = MAX_MATCH_STEPS - 1;
        assert_eq!(class_matches(&class, 'z', &mut steps), Some(true));
        assert_eq!(steps, MAX_MATCH_STEPS);
        assert_eq!(class_matches(&class, 'z', &mut steps), None);
        assert_eq!(steps, MAX_MATCH_STEPS + 1);
    }

    #[test]
    fn ascii_membership_preserves_negation_and_nested_subtraction() {
        fn reference(class: &Class, character: char) -> bool {
            let mut current = class;
            let mut want = true;
            let mut category = None;
            loop {
                let hit = current
                    .items
                    .iter()
                    .any(|item| item_matches(item, character, &mut category));
                if !(hit ^ current.negated) {
                    return !want;
                }
                let Some(next) = current.subtract.as_deref() else {
                    return want;
                };
                current = next;
                want = !want;
            }
        }
        for pattern in [
            "[a-z0-9]",
            "[0-~]",
            "[z-λ]",
            "[\u{7f}-λ]",
            "[^a-z0-9]",
            "[a-z-[aeiou]]",
            "[a-z-[a-f-[c]]]",
            r"\d",
            r"\D",
            r"\w",
            r"\W",
            r"\s",
            r"\S",
            r"\i",
            r"\c",
            r"[\w\p{P}-[\p{Lu}]]",
            r"\P{L}",
            r"\p{IsBasicLatin}",
            r"\p{IsNoSuchBlock}",
        ] {
            for unknown_block in [UnknownBlockPolicy::EmptySet, UnknownBlockPolicy::MatchAll] {
                let (node, _) = Parser::parse_with(
                    pattern,
                    RegexConfig {
                        unknown_block,
                        ..RegexConfig::default()
                    },
                );
                let Some(Node::Class(class)) = node else {
                    panic!("class fixture: {pattern}");
                };
                for character in (0u8..128)
                    .map(char::from)
                    .chain(['λ', '٣', '\u{300}', '\u{2028}', '😀'])
                {
                    let mut steps = 0;
                    assert_eq!(
                        class_matches(&class, character, &mut steps),
                        Some(reference(&class, character)),
                        "{pattern} {character:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn category_masks_match_unicode_category_tags() {
        fn tag(category: G) -> &'static str {
            match category {
                G::UppercaseLetter => "Lu",
                G::LowercaseLetter => "Ll",
                G::TitlecaseLetter => "Lt",
                G::ModifierLetter => "Lm",
                G::OtherLetter => "Lo",
                G::NonspacingMark => "Mn",
                G::SpacingMark => "Mc",
                G::EnclosingMark => "Me",
                G::DecimalNumber => "Nd",
                G::LetterNumber => "Nl",
                G::OtherNumber => "No",
                G::ConnectorPunctuation => "Pc",
                G::DashPunctuation => "Pd",
                G::OpenPunctuation => "Ps",
                G::ClosePunctuation => "Pe",
                G::InitialPunctuation => "Pi",
                G::FinalPunctuation => "Pf",
                G::OtherPunctuation => "Po",
                G::MathSymbol => "Sm",
                G::CurrencySymbol => "Sc",
                G::ModifierSymbol => "Sk",
                G::OtherSymbol => "So",
                G::SpaceSeparator => "Zs",
                G::LineSeparator => "Zl",
                G::ParagraphSeparator => "Zp",
                G::Control => "Cc",
                G::Format => "Cf",
                G::Surrogate => "Cs",
                G::PrivateUse => "Co",
                G::Unassigned => "Cn",
                _ => panic!("unrecognized general category"),
            }
        }
        for name in [
            "L",
            "Lu",
            "Ll",
            "Lt",
            "Lm",
            "Lo",
            "M",
            "Mn",
            "Mc",
            "Me",
            "N",
            "Nd",
            "Nl",
            "No",
            "P",
            "Pc",
            "Pd",
            "Ps",
            "Pe",
            "Pi",
            "Pf",
            "Po",
            "S",
            "Sm",
            "Sc",
            "Sk",
            "So",
            "Z",
            "Zs",
            "Zl",
            "Zp",
            "C",
            "Cc",
            "Cf",
            "Co",
            "Cn",
            "Cs",
            "NoSuchCategory",
        ] {
            for character in (0u8..128).map(char::from).chain(
                "éǅʰ中\u{300}\u{903}\u{20dd}٣Ⅻ½«»😀\u{2028}\u{2029}\u{200b}\u{e000}\u{378}".chars(),
            ) {
                assert_eq!(
                    matches_prop(&UniProp::Category(category_mask(name)), character),
                    tag(get_general_category(character)).starts_with(name),
                    "{name} {character:?}"
                );
            }
        }
    }

    /// Every block in the vendored Unicode 17.0 `Blocks.txt` resolves, by its name with spaces
    /// removed, to exactly the listed range. The XSD 1.0 (Unicode 3.1) names of four renamed
    /// blocks resolve to the range of the current name.
    #[test]
    fn every_named_unicode_block_has_the_range_in_blocks_txt() {
        const BLOCKS: &str = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/xsd/data/Blocks.txt"
        ));
        let mut blocks = 0;
        for line in BLOCKS.lines() {
            let data = line.split('#').next().unwrap_or_default().trim();
            if data.is_empty() {
                continue;
            }
            let (range, name) = data.split_once(';').expect("a `start..end; name` line");
            let (start, end) = range.split_once("..").expect("a code point range");
            let start = u32::from_str_radix(start, 16).expect("a hexadecimal start");
            let end = u32::from_str_radix(end, 16).expect("a hexadecimal end");
            let name: String = name.trim().chars().filter(|&c| c != ' ').collect();
            assert_eq!(block_range(&name), Some((start, end)), "{name}");
            blocks += 1;
        }
        assert_eq!(blocks, 346, "Blocks.txt lists every Unicode 17.0 block");
        for (xsd10, current) in [
            ("Greek", "GreekandCoptic"),
            ("CyrillicSupplementary", "CyrillicSupplement"),
            (
                "CombiningMarksforSymbols",
                "CombiningDiacriticalMarksforSymbols",
            ),
            ("PrivateUse", "PrivateUseArea"),
        ] {
            assert_eq!(block_range(xsd10), block_range(current), "{xsd10}");
        }
    }

    #[test]
    #[cfg(feature = "std")]
    fn matching_falls_back_to_a_private_scratch_when_the_thread_local_one_is_borrowed() {
        let re = Regex::compile("a+");
        let program = re.program.as_ref().expect("the pattern compiles");
        MATCH_SCRATCH.with(|slot| {
            let held = slot.borrow_mut();
            assert!(program.is_match("aaa"));
            assert!(!program.is_match("b"));
            drop(held);
        });
        let range_to_escaped_bracket = Regex::compile(r"[0-\[a]");
        assert!(range_to_escaped_bracket.is_match("A"));
        assert!(range_to_escaped_bracket.is_match("a"));
        assert!(program.is_match("aaa"));
    }

    #[test]
    #[cfg(feature = "std")]
    fn thread_local_scratch_grows_for_larger_programs_and_reuses_for_smaller_ones() {
        let small = Regex::compile("a");
        let large = Regex::compile("[a-z]{32}");
        let small = small.program.as_ref().expect("small pattern compiles");
        let large = large.program.as_ref().expect("large pattern compiles");
        assert!(large.insts.len() > small.insts.len());

        assert!(small.is_match("a"));
        assert!(large.is_match(&"a".repeat(32)));
        let (capacity, sparse_ptrs) = MATCH_SCRATCH.with(|slot| {
            let scratch = slot.borrow();
            (
                scratch.current.sparse.len(),
                (
                    scratch.current.sparse.as_ptr(),
                    scratch.next.sparse.as_ptr(),
                ),
            )
        });
        assert!(capacity >= large.insts.len());

        assert!(!small.is_match("b"));
        assert!(small.is_match("a"));
        assert!(!large.is_match(&"a".repeat(31)));
        MATCH_SCRATCH.with(|slot| {
            let scratch = slot.borrow();
            assert_eq!(scratch.current.sparse.len(), capacity);
            let actual = (
                scratch.current.sparse.as_ptr(),
                scratch.next.sparse.as_ptr(),
            );
            assert!(actual == sparse_ptrs || actual == (sparse_ptrs.1, sparse_ptrs.0));
        });
    }

    #[test]
    fn caller_owned_scratch_reuses_all_buffers_across_program_sizes() {
        let pointers = |scratch: &MatchScratch| {
            let states = scratch.0.as_ref().unwrap();
            let mut buffers = [
                states.current.sparse.as_ptr(),
                states.current.dense.as_ptr(),
                states.next.sparse.as_ptr(),
                states.next.dense.as_ptr(),
                states.seen.sparse.as_ptr(),
                states.seen.dense.as_ptr(),
                states.stack.as_ptr(),
            ];
            buffers.sort_unstable();
            buffers
        };
        // A non-ASCII value leaves the transition table, so each match runs the simulation.
        let small = Regex::compile("a|λ");
        let large = Regex::compile("[a-z]{32}|λ");
        let mut scratch = MatchScratch::default();
        assert!(small.is_match_with("λ", &mut scratch));
        assert!(large.is_match_with("λ", &mut scratch));
        let before = pointers(&scratch);
        assert!(!small.is_match_with("λλ", &mut scratch));
        assert!(small.is_match_with("λ", &mut scratch));
        assert!(large.is_match_with("λ", &mut scratch));
        assert_eq!(before, pointers(&scratch));
    }

    #[test]
    fn sparse_sets_reject_duplicates_and_can_be_reused() {
        let mut set = SparseSet::with_capacity(3);

        assert!(set.is_empty());
        assert!(set.insert(2));
        assert!(!set.insert(2));
        assert!(!set.insert(3));
        assert_eq!(set.len(), 1);
        assert_eq!(set.at(0), 2);
        assert_eq!(set.iter().copied().collect::<Vec<_>>(), vec![2]);

        set.clear();
        assert!(set.is_empty());
        assert!(set.insert(2));
        assert_eq!(set.at(0), 2);
    }

    #[test]
    fn compiled_programs_have_exact_edges_and_fresh_clone_state() {
        let regex = Regex::compile("a");
        let program = regex.program.as_ref().expect("literal compiles");

        assert_eq!(program.start, 0);
        assert_eq!(program.insts.len(), 2);
        assert!(matches!(program.insts[0], Inst::Char { ch: 'a', next: 1 }));
        assert!(matches!(program.insts[1], Inst::Match));

        assert!(program.is_match("a"));
        assert!(!program.is_match("b"));
        assert!(
            program.is_match("a"),
            "scratch state is cleared between matches"
        );

        let clone = Arc::clone(program);
        assert_eq!(clone.start, program.start);
        assert_eq!(clone.insts.len(), program.insts.len());
        assert!(clone.is_match("a"));

        let repeated = Regex::compile("(a|b)*c");
        let repeated = repeated.program.as_ref().expect("repetition compiles");
        assert!(repeated.is_match("ababc"));
        assert!(
            repeated.is_match("c"),
            "seen state is cleared between matches"
        );
        assert!(
            !repeated.is_match(""),
            "active state is cleared between matches"
        );

        let mut scratch = Scratch::new(repeated.insts.len());
        scratch.stack.push(usize::MAX);
        assert!(scratch.seen.insert(repeated.start));
        assert!(
            repeated.run("c", &mut scratch),
            "stale stack and seen entries are discarded before epsilon traversal"
        );
    }

    #[test]
    fn linear_programs_match_exactly_like_the_state_set_simulation() {
        let patterns = [
            "[A-Z]{3}",
            "abc",
            "a.c",
            "[a-z-[aeiou]]x",
            r"\d{2}-\d{2}",
            "[^a]b",
            r"\p{Lu}\P{Lu}",
            r"\i\c",
        ];
        let values = [
            "", "A", "AB", "ABC", "ABCD", "AbC", "abc", "abcd", "ab", "a\nc", "a\rc", "axc", "bx",
            "ex", "12-34", "12-3", "1234", "bb", "ab", "Ab", "AB", "a-", ":a",
        ];
        for pattern in patterns {
            let regex = Regex::compile(pattern);
            let program = regex.program.as_ref().expect("pattern compiles");
            assert!(program.linear, "{pattern} has one active state at a time");
            for value in values {
                let mut scratch = Scratch::new(program.insts.len());
                assert_eq!(
                    program.run_linear(value),
                    program.run_states(value, &mut scratch),
                    "{pattern} against {value:?}"
                );
            }
        }
        for pattern in ["", "a*", "a|b", "a?"] {
            let regex = Regex::compile(pattern);
            assert!(
                !regex.program.expect("pattern compiles").linear,
                "{pattern}"
            );
        }
    }

    #[test]
    fn program_size_limit_accepts_the_last_representable_count() {
        assert!(Regex::compile("a{99999}").is_valid());
        assert!(!Regex::compile("a{100000}").is_valid());
        assert!(!Regex::compile("a{100001}").is_valid());
        assert!(Regex::compile("a{25000,49999}").is_valid());
        assert!(!Regex::compile("a{50000,75000}").is_valid());
    }

    #[test]
    fn deeply_nested_groups_do_not_overflow() {
        // An adversarial pattern with pathological group nesting must be rejected as
        // unparseable (matches nothing) rather than overflowing the stack.
        let deep = format!("{}a{}", "(".repeat(5000), ")".repeat(5000));
        assert!(!matches(&deep, "a"));
        // A modestly nested pattern still works.
        let ok = format!("{}a{}", "(".repeat(20), ")".repeat(20));
        assert!(matches(&ok, "a"));
    }

    #[test]
    fn anchored_full_match() {
        assert!(matches("abc", "abc"));
        assert!(!matches("abc", "abcd"));
        assert!(!matches("abc", "xabc"));
    }

    #[test]
    fn quantifiers() {
        assert!(matches("a*", ""));
        assert!(matches("a*", "aaaa"));
        assert!(matches("a+", "a"));
        assert!(!matches("a+", ""));
        assert!(matches("ab?c", "ac"));
        assert!(matches("ab?c", "abc"));
        assert!(matches("a{2,3}", "aa"));
        assert!(matches("a{2,3}", "aaa"));
        assert!(!matches("a{2,3}", "a"));
        assert!(!matches("a{2,3}", "aaaa"));
    }

    #[test]
    fn classes_and_shorthands() {
        assert!(matches("[a-z]+", "hello"));
        assert!(!matches("[a-z]+", "Hello"));
        assert!(matches("[^0-9]+", "abc"));
        assert!(matches(r"\d{3}", "123"));
        assert!(!matches(r"\d{3}", "12a"));
        // Per the XSD spec, `\w` is `[#x0000-#x10FFFF]-[\p{P}\p{Z}\p{C}]` — letters and digits
        // match, but `_` (category Pc) does NOT.
        assert!(matches(r"\w+", "a1"));
        assert!(!matches(r"\w+", "a_1"));
        // `\s` is exactly `[#x20\t\n\r]`, not Unicode whitespace: NBSP must NOT match.
        assert!(matches(r"\s", " "));
        assert!(matches(r"\s", "\t"));
        assert!(!matches(r"\s", "\u{00A0}"));
        // `\d` is `\p{Nd}`: it also matches non-ASCII decimal digits (e.g. Arabic-Indic).
        assert!(matches(r"\d", "\u{0660}"));
    }

    #[test]
    fn alternation_and_groups() {
        assert!(matches("cat|dog", "cat"));
        assert!(matches("cat|dog", "dog"));
        assert!(!matches("cat|dog", "cow"));
        assert!(matches("(ab)+", "abab"));
        assert!(!matches("(ab)+", "aba"));
        assert!(matches("(a|b)c", "ac"));
    }

    #[test]
    fn dot_and_escapes() {
        assert!(matches("a.c", "abc"));
        assert!(!matches("a.c", "a\nc"));
        assert!(matches(r"\.", "."));
        assert!(!matches(r"\.", "x"));
        assert!(matches(r"\n\r\t", "\n\r\t"));
    }

    #[test]
    fn class_subtraction_excludes_subtracted_chars() {
        assert!(matches("[a-z-[aeiou]]+", "bcdfg"));
        assert!(!matches("[a-z-[aeiou]]+", "face"));
        assert!(!matches("[a-z-[aeiou]]+", "BCDFG"));
    }

    #[test]
    fn xml_name_start_and_name_char_shorthands() {
        assert!(matches(r"\i\c*", "_name-1.foo"));
        assert!(matches(r"\i\c*", ":name"));
        assert!(matches(r"\i\c*", "éclair"));
        assert!(!matches(r"\i\c*", "1name"));
        assert!(!matches(r"\i\c*", "name space"));
        // A combining mark (U+0300) is a NameChar but not a name-start character, and a digit is
        // neither a name-start char; the negated escapes \I/\C match exactly the complements
        // (XSTS XmlVersions/xv005,xv006,xv008,xv100*).
        assert!(!matches(r"\i", "\u{300}"));
        assert!(matches(r"\c", "\u{300}"));
        assert!(matches(r"\I", "\u{300}"));
        assert!(matches(r"[\I]+", "!\"#$%&'()*+,-./0123456789"));
        assert!(matches(r"[\C]+", " \t"));
        assert!(!matches(r"\c", "\u{85}"));
    }

    #[test]
    fn unicode_category_and_negated_category_properties() {
        assert!(matches(r"\p{Nd}+", "123\u{0660}"));
        assert!(!matches(r"\p{Nd}+", "123a"));
        assert!(matches(r"\P{L}+", "123!"));
        assert!(!matches(r"\P{L}+", "123A"));
        assert!(matches(r"\p{IsBasicLatin}+", "ASCII"));
        // An unrecognized block name resolves per `UnknownBlockPolicy` (default: the empty set).
        assert!(!Regex::compile(r"\p{IsNoSuchBlock}").is_match("x"));
        assert!(!matches(r"\p{IsNoSuchBlock}", "x"));
        let match_all = RegexConfig {
            unknown_block: UnknownBlockPolicy::MatchAll,
            ..RegexConfig::default()
        };
        assert!(Regex::compile_with(r"\p{IsNoSuchBlock}", match_all).is_match("x"));
        let error = RegexConfig {
            unknown_block: UnknownBlockPolicy::Error,
            ..RegexConfig::default()
        };
        assert!(!Regex::compile_with(r"\p{IsNoSuchBlock}", error).is_valid());
        assert!(!matches_prop(
            &UniProp::Category(category_mask("NoSuchCategory")),
            'x'
        ));
        assert!(!matches_prop(&UniProp::Block(None), 'x'));
    }

    #[test]
    fn counted_bounds_include_min_and_max_edges() {
        assert!(!matches("a{3,2}", "aaa"));
        let mut compiler = Compiler { insts: Vec::new() };
        let frag = compiler.repeat(&Node::Char('a'), 3, Some(2)).unwrap();
        let done = compiler.emit(Inst::Match).unwrap();
        compiler.patch(&frag.outs, done).unwrap();
        assert!(!Program::new(frag.start, compiler.insts).is_match("aaa"));
        let inverted = Node::Repeat {
            node: Box::new(Node::Char('a')),
            min: 3,
            max: Some(2),
        };
        assert_eq!(inverted.instruction_len(), Some(1));
        let either =
            Program::compile_sized(&Node::Alt(vec![inverted, Node::Char('b')]), 4).unwrap();
        assert!(!either.linear);
        assert!(!either.run_states("aaa", &mut Scratch::new(either.insts.len())));
        assert!(!either.run_states("", &mut Scratch::new(either.insts.len())));
        assert!(either.run_states("b", &mut Scratch::new(either.insts.len())));
        let mut compiler = Compiler { insts: Vec::new() };
        assert!(
            compiler
                .repeat(
                    &Node::Char('a'),
                    u32::try_from(MAX_PROGRAM_LEN + 1).unwrap(),
                    None
                )
                .is_none()
        );
        assert!(compiler.insts.is_empty());
        assert!(!matches("a{2,4}", "a"));
        assert!(matches("a{2,4}", "aa"));
        assert!(matches("a{2,4}", "aaa"));
        assert!(matches("a{2,4}", "aaaa"));
        assert!(!matches("a{2,4}", "aaaaa"));
    }

    #[test]
    fn nested_alternation_and_quantifiers_interact() {
        assert!(matches("((ab|cd)+e?)+", "abcdabe"));
        assert!(matches("((ab|cd)+e?)+", "cdeab"));
        assert!(!matches("((ab|cd)+e?)+", "abc"));
    }

    #[test]
    fn full_match_rejects_partial_values() {
        assert!(!matches("b", "abc"));
        assert!(!matches("[0-9]+", "abc123def"));
    }

    #[test]
    fn nested_stars_run_in_linear_time() {
        let value = "a".repeat(20_000);
        assert!(!matches("(a*)*b", &value));
    }

    #[test]
    fn malformed_patterns_and_extreme_bounds_match_nothing() {
        for pat in [
            "(",
            "[abc",
            "[a-\\d]",
            "\\p{L",
            "a{",
            "a{}",
            "a{2,1}",
            "a{4294967296}",
            "a{100001}",
        ] {
            let re = Regex::compile(pat);
            assert_eq!(format!("{re:?}"), "Regex(..)");
            assert!(!re.is_match(""));
            assert!(!re.is_match("a"));
        }
    }

    #[test]
    fn unicode_general_categories_and_blocks_are_matched() {
        let positives = [
            (r"\p{L}", "A"),
            (r"\p{Lu}", "A"),
            (r"\p{Ll}", "a"),
            (r"\p{Lt}", "\u{01C5}"),
            (r"\p{Lm}", "\u{02B0}"),
            (r"\p{Lo}", "\u{05D0}"),
            (r"\p{Mn}", "\u{0301}"),
            (r"\p{Mc}", "\u{0903}"),
            (r"\p{Me}", "\u{20DD}"),
            (r"\p{N}", "1"),
            (r"\p{Nd}", "1"),
            (r"\p{Nl}", "\u{216B}"),
            (r"\p{No}", "\u{00B2}"),
            (r"\p{P}", "!"),
            (r"\p{S}", "$"),
            (r"\p{Z}", " "),
            (r"\p{Zs}", " "),
            (r"\p{C}", "\u{0000}"),
            (r"\p{Cc}", "\u{0000}"),
            (r"\p{IsBasicLatin}", "A"),
            (r"\p{IsLatin-1Supplement}", "\u{00E9}"),
            (r"\p{IsLatinExtended-A}", "\u{0100}"),
            (r"\p{IsLatinExtended-B}", "\u{0180}"),
            (r"\p{IsGreek}", "\u{03A9}"),
            (r"\p{IsGreekandCoptic}", "\u{03C0}"),
            (r"\p{IsCyrillic}", "\u{0416}"),
            (r"\p{IsHebrew}", "\u{05D0}"),
            (r"\p{IsArabic}", "\u{0627}"),
            (r"\p{IsCJKUnifiedIdeographs}", "\u{4E00}"),
            (r"\p{IsHiragana}", "\u{3042}"),
            (r"\p{IsKatakana}", "\u{30A2}"),
        ];
        for (pat, value) in positives {
            assert!(matches(pat, value), "{pat} should match {value:?}");
        }
    }

    #[test]
    fn every_representable_unicode_subcategory_is_distinguished() {
        let cases = [
            ("Pc", '_'),
            ("Pd", '-'),
            ("Ps", '('),
            ("Pe", ')'),
            ("Pi", '\u{00AB}'),
            ("Pf", '\u{00BB}'),
            ("Po", '!'),
            ("Sm", '+'),
            ("Sc", '$'),
            ("Sk", '^'),
            ("So", '\u{00A9}'),
            ("Zl", '\u{2028}'),
            ("Zp", '\u{2029}'),
            ("Cf", '\u{200E}'),
            ("Co", '\u{E000}'),
            ("Cn", '\u{0378}'),
        ];

        for (category, matching) in cases {
            let pattern = format!(r"\p{{{category}}}");
            let matching = format!("{matching}");
            assert!(
                matches(&pattern, &matching),
                "{pattern} should match {matching:?}"
            );
            assert!(
                !matches(&pattern, "A"),
                "{pattern} should reject an ordinary letter"
            );
        }

        assert!(
            !matches(r"\p{Cs}", "A"),
            "Rust strings cannot contain surrogate code points"
        );
        assert!(matches(r"\P{Cs}", "A"));
        assert!(matches(r".\p{M}", "a\u{0301}"));
        assert!(matches(r"\P{Nd}", "A"));
        assert!(!matches(r"\p{NotARealCategory}", "A"));
        // An unrecognized `\p{Is<Block>}` block name denotes the empty set by default so a
        // mistyped block name fails *closed*; the permissive "matches every character" reading
        // that XSD 1.1 sanctions (W3C bug 13670, XSTS Regex_w3c/reK88) is opt-in.
        assert!(!matches(r"\p{IsNotARealBlock}", "A"));
    }

    #[test]
    fn literal_dash_may_not_be_a_range_endpoint() {
        // A character range's endpoints are `charOrEsc`, which excludes an unescaped `-`, so
        // `[--z]` and `[!--]` are malformed; an escaped `\-` endpoint is valid (XSD regex `seRange`;
        // XSTS saxonData/Simple/simple041, simple042).
        let ok = |p: &str| Regex::compile(p).is_valid();
        assert!(
            !ok("[--z]"),
            "[--z] has a literal '-' as the range low endpoint"
        );
        assert!(
            !ok("[!--]"),
            "[!--] has a literal '-' as the range high endpoint"
        );
        assert!(ok(r"[\--z]"), "escaped low endpoint is fine");
        assert!(ok(r"[!-\-]"), "escaped high endpoint is fine");
        // A literal trailing/leading dash is still a valid class member, not a range.
        assert!(ok("[a-]"));
        assert!(ok("[a-z-]"));
        assert!(ok("[-abc]"));
    }

    #[test]
    fn classes_cover_negation_subtraction_ranges_and_escapes() {
        assert!(matches(r"[^a-c]", "z"));
        assert!(!matches(r"[^a-c]", "b"));
        assert!(matches(r"[\n\r\t]", "\n"));
        assert!(matches(r"[\p{Nd}-[5-9]]", "4"));
        assert!(!matches(r"[\p{Nd}-[5-9]]", "7"));
        assert!(matches(r"[\P{Nd}]", "A"));
        assert!(!matches(r"[\P{Nd}]", "1"));
        assert!(matches(r"\D", "A"));
        assert!(!matches(r"\D", "7"));
        assert!(matches(r"\D\W\S\I\C", "A!x- "));
        assert!(!matches(r".", "\n"));
    }

    #[test]
    fn private_sparse_set_and_compiler_error_paths_are_covered() {
        let mut set = super::SparseSet::with_capacity(2);
        assert!(set.insert(1));
        assert!(!set.insert(1));
        assert!(!set.insert(2));
        assert_eq!(set.iter().copied().collect::<Vec<_>>(), [1]);
        set.clear();
        assert!(set.is_empty());

        let mut compiler = super::Compiler { insts: Vec::new() };
        assert!(compiler.patch(&[super::Out::Next(0)], 1).is_none());
        let fail = compiler.emit(super::Inst::Fail).unwrap();
        assert!(compiler.patch(&[super::Out::Next(fail)], 1).is_none());
        let ch = compiler
            .emit(super::Inst::Char {
                ch: 'a',
                next: usize::MAX,
            })
            .unwrap();
        assert!(compiler.patch(&[super::Out::Next(ch)], 0).is_some());
        assert!(compiler.patch(&[super::Out::SplitSecond(ch)], 0).is_none());

        let mut compiler = super::Compiler {
            insts: (0..super::MAX_PROGRAM_LEN)
                .map(|_| super::Inst::Fail)
                .collect(),
        };
        assert!(compiler.emit(super::Inst::Fail).is_none());
    }

    #[test]
    fn parser_and_vm_cover_empty_jumps_bounds_and_escape_edges() {
        assert!(matches("", ""));
        assert!(matches("()", ""));
        assert!(matches("a{2,}", "aaaa"));
        assert!(!matches("a{2", "aa"));
        assert!(!matches("a{2x}", "aa"));
        assert!(!matches("a{2,3x}", "aa"));
        assert!(!matches(r"\pLu", "A"));
        assert!(!matches("[a-z-[b]", "a"));
        assert!(!matches("[a-\\d]", "a"));
        assert!(matches(r"[\d]", "7"));
        // `\q` is not a valid XSD escape (only metacharacters and `\n\r\t\d\D…` are), so the class
        // is malformed and matches nothing.
        assert!(!matches(r"[\q]", "q"));
        assert!(matches(r"[\n\r\tq]", "\n"));
        assert!(matches(r"[\n\r\tq]", "\r"));
        assert!(matches(r"[\n\r\tq]", "\t"));
        assert!(matches(r"[\n\r\tq]", "q"));
        assert!(!shorthand_matches('_', 'x'));

        let mut parser = Parser {
            chars: vec!['x'],
            pos: 0,
            depth: 0,
            cfg: RegexConfig::default(),
            unknown_block: None,
        };
        assert_eq!(parser.bump(), Some('x'));
        assert_eq!(parser.bump(), None);
        assert_eq!(parser.pos, 1);

        let mut compiler = Compiler {
            insts: vec![Inst::Match],
        };
        assert!(compiler.patch(&[Out::Next(0)], 0).is_none());
        assert!(compiler.patch(&[Out::SplitSecond(0)], 0).is_none());
    }

    #[test]
    fn parser_depth_range_and_unknown_block_boundaries_are_observable() {
        let groups = |depth: usize| format!("{}a{}", "(".repeat(depth), ")".repeat(depth));
        assert!(Regex::compile(&groups(MAX_REGEX_DEPTH)).is_valid());
        assert!(!Regex::compile(&groups(MAX_REGEX_DEPTH + 1)).is_valid());
        assert!(Regex::compile("(a)(b)(c)").is_valid());
        assert!(Regex::compile(&"(a)".repeat(MAX_REGEX_DEPTH + 1)).is_valid());

        let mut nested_body = String::from("a");
        for _ in 0..MAX_REGEX_DEPTH - 1 {
            nested_body = format!("a-[{nested_body}]");
        }
        let mut nested = format!("[{nested_body}]");
        assert!(Regex::compile(&nested).is_valid());
        nested = format!("[a-[{nested_body}]]");
        assert!(!Regex::compile(&nested).is_valid());
        assert!(Regex::compile("[a][b][c]").is_valid());
        assert!(Regex::compile(&"[a]".repeat(MAX_REGEX_DEPTH + 1)).is_valid());

        assert!(matches("[a-a]", "a"));
        assert!(matches("[a-c]", "c"));
        assert!(matches("a{12}", &"a".repeat(12)));
        assert!(!matches("a{12}", &"a".repeat(11)));

        for malformed in [r"\p{IsA!}", r"\p{Is!A}", r"\p{IsA_B}"] {
            assert!(
                !Regex::compile(malformed).is_valid(),
                "{malformed} is malformed"
            );
        }

        let match_all = RegexConfig {
            unknown_block: UnknownBlockPolicy::MatchAll,
            ..RegexConfig::default()
        };
        let unknown = Regex::compile_with(r"\p{IsUnknown}", match_all);
        assert!(unknown.is_match("\0"));
        assert!(unknown.is_match("\u{10FFFF}"));

        let default_unknown = Regex::compile(r"\p{IsFirst}|\p{IsSecond}");
        assert_eq!(default_unknown.unknown_block(), Some("First"));
        assert!(!default_unknown.is_match("\0"));

        let xsd10 = RegexConfig {
            xsd10: true,
            ..RegexConfig::default()
        };
        assert!(!Regex::compile_with("[a-c-1-4]", xsd10).is_valid());
        assert!(Regex::compile_with("[a-c-]", xsd10).is_valid());
    }

    #[test]
    fn parser_builds_exact_node_shapes() {
        let parse = |pattern| Parser::parse_with(pattern, RegexConfig::default()).0;

        assert!(matches!(parse(""), Some(Node::Empty)));
        assert!(matches!(parse("a"), Some(Node::Char('a'))));
        assert!(matches!(parse("ab"), Some(Node::Concat(nodes)) if nodes.len() == 2));
        assert!(matches!(parse("a|b"), Some(Node::Alt(nodes)) if nodes.len() == 2));
        assert!(matches!(
            parse("a*"),
            Some(Node::Repeat {
                min: 0,
                max: None,
                ..
            })
        ));
        assert!(matches!(
            parse("a+"),
            Some(Node::Repeat {
                min: 1,
                max: None,
                ..
            })
        ));
        assert!(matches!(
            parse("a?"),
            Some(Node::Repeat {
                min: 0,
                max: Some(1),
                ..
            })
        ));
        assert!(matches!(
            parse("a{12,34}"),
            Some(Node::Repeat {
                min: 12,
                max: Some(34),
                ..
            })
        ));
        assert!(parse(r"\q").is_none());
        assert!(parse(r"\pL").is_none());
    }

    #[test]
    fn rejects_dotnet_and_malformed_patterns() {
        // A pattern is valid iff it compiles to a program.
        let ok = |p: &str| Regex::compile(p).is_valid();
        // Malformed quantifiers (XSTS Regex_w3c/reB62..reB65,reB79,reB80,reC69,reE3..reE5,p1).
        for bad in [
            "?a",
            "+a",
            "*a",
            "?",
            "*",
            "+",
            "++",
            "a{2,1}",
            "a{1,0}",
            "(ab){2,0}",
            "{5",
            "{5,6",
        ] {
            assert!(!ok(bad), "expected {bad:?} to be rejected");
        }
        // `.NET`-only escapes/constructs (anchors, octal/hex/unicode, comments, options).
        for bad in [
            r"\A(foo)",
            r"(foo)\Z",
            r"(foo)\z",
            r"\bfoo",
            r"(foo)(\077)",
            r"(foo)(\x2a)",
            r"[\u0041]",
            r"[\x41]",
            r"[\o]",
            "(?#c)",
            "(?r:foo)",
            "a[]b",
            "([[:]+)",
            "[^-[bc]]",
            r"\p{Is}",
        ] {
            assert!(!ok(bad), "expected {bad:?} to be rejected");
        }
        // Valid XSD patterns still compile (escaped metacharacters, quantifiers, classes, `\p{}`).
        for good in [
            r"\?a",
            "a{2,3}",
            "a{0,}",
            r"[a-z]+",
            r"[\d\s]*",
            r"\p{Lu}",
            "(foo|bar)*",
            r"a\.b",
        ] {
            assert!(ok(good), "expected {good:?} to be accepted");
        }
    }
}

#[cfg(test)]
mod pattern_oracle {
    //! Property oracle: the compiled XSD `pattern` engine must agree with a slow,
    //! obviously-correct reference matcher on a restricted regex subset (alphabet `{a,b,c}` plus
    //! `.`, `[…]`, concatenation, `|`, `*`, `+`, `?`) where XSD and standard full-match semantics
    //! coincide.
    #![expect(
        clippy::many_single_char_names,
        clippy::use_self,
        reason = "property-test harness"
    )]

    use super::{MAX_MATCH_STEPS, MatchScratch, Program, Regex, Scratch};
    use alloc::boxed::Box;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;
    use bolero::check;
    use core::fmt::Write as _;

    #[derive(Clone)]
    enum Ast {
        Lit(char),
        Any,
        Class(Vec<char>),
        Subtract(Vec<char>, Vec<char>),
        Category(u8),
        Concat(Box<Ast>, Box<Ast>),
        Alt(Box<Ast>, Box<Ast>),
        Star(Box<Ast>),
        Plus(Box<Ast>),
        Opt(Box<Ast>),
        Repeat(Box<Ast>, u8, u8),
    }

    fn pop(bytes: &mut &[u8]) -> u8 {
        if let Some((first, rest)) = bytes.split_first() {
            *bytes = rest;
            *first
        } else {
            0
        }
    }

    fn letter(b: u8) -> char {
        const LETTERS: [char; 10] = [
            'a', 'b', 'c', 'A', '1', '\u{e9}', '\u{3bb}', '\u{3a9}', '\u{4e2d}', '\u{662}',
        ];
        LETTERS[usize::from(b) % LETTERS.len()]
    }

    fn atom(bytes: &mut &[u8], tag: u8) -> Ast {
        match tag % 5 {
            0 => Ast::Lit(letter(pop(bytes))),
            1 => Ast::Any,
            2 => {
                let n = 1 + (pop(bytes) % 3);
                Ast::Class((0..n).map(|_| letter(pop(bytes))).collect())
            }
            3 => {
                let mut base: Vec<_> = (0..=pop(bytes) % 3).map(|_| letter(pop(bytes))).collect();
                if pop(bytes).is_multiple_of(2) {
                    base.push('-');
                }
                let removed = (0..=pop(bytes) % 3).map(|_| letter(pop(bytes))).collect();
                Ast::Subtract(base, removed)
            }
            _ => Ast::Category(pop(bytes) % 3),
        }
    }

    fn build_ast(bytes: &mut &[u8], depth: u8) -> Ast {
        let tag = pop(bytes);
        if depth == 0 {
            return atom(bytes, tag);
        }
        match tag % 11 {
            3 => Ast::Concat(
                Box::new(build_ast(bytes, depth - 1)),
                Box::new(build_ast(bytes, depth - 1)),
            ),
            4 => Ast::Alt(
                Box::new(build_ast(bytes, depth - 1)),
                Box::new(build_ast(bytes, depth - 1)),
            ),
            5 => Ast::Star(Box::new(build_ast(bytes, depth - 1))),
            6 => Ast::Plus(Box::new(build_ast(bytes, depth - 1))),
            7 => Ast::Opt(Box::new(build_ast(bytes, depth - 1))),
            8 => {
                let minimum = pop(bytes) % 3;
                let maximum = minimum + pop(bytes) % 3;
                Ast::Repeat(Box::new(build_ast(bytes, depth - 1)), minimum, maximum)
            }
            _ => atom(bytes, tag),
        }
    }

    fn group(a: &Ast, out: &mut String) {
        out.push('(');
        render(a, out);
        out.push(')');
    }

    fn render(a: &Ast, out: &mut String) {
        match a {
            Ast::Lit(c) => out.push(*c),
            Ast::Any => out.push('.'),
            Ast::Class(cs) => {
                out.push('[');
                for c in cs {
                    out.push(*c);
                }
                out.push(']');
            }
            Ast::Subtract(base, removed) => {
                out.push('[');
                out.extend(base);
                out.push_str("-[");
                out.extend(removed);
                out.push_str("]]");
            }
            Ast::Category(category) => out.push_str(match category {
                0 => r"\p{Lu}",
                1 => r"\p{Ll}",
                _ => r"\p{Nd}",
            }),
            Ast::Concat(l, r) => {
                render(l, out);
                render(r, out);
            }
            Ast::Alt(l, r) => {
                out.push('(');
                render(l, out);
                out.push('|');
                render(r, out);
                out.push(')');
            }
            Ast::Star(x) => {
                group(x, out);
                out.push('*');
            }
            Ast::Plus(x) => {
                group(x, out);
                out.push('+');
            }
            Ast::Opt(x) => {
                group(x, out);
                out.push('?');
            }
            Ast::Repeat(x, minimum, maximum) => {
                group(x, out);
                write!(out, "{{{minimum},{maximum}}}").expect("format into String");
            }
        }
    }

    fn push(out: &mut Vec<usize>, v: usize) {
        if !out.contains(&v) {
            out.push(v);
        }
    }

    /// All end positions reachable after matching `a` starting at `pos` (backtracking-complete).
    fn reach(a: &Ast, s: &[char], pos: usize, out: &mut Vec<usize>) {
        match a {
            Ast::Lit(c) => {
                if pos < s.len() && s[pos] == *c {
                    push(out, pos + 1);
                }
            }
            Ast::Any => {
                if pos < s.len() {
                    push(out, pos + 1);
                }
            }
            Ast::Class(cs) => {
                if pos < s.len() && cs.contains(&s[pos]) {
                    push(out, pos + 1);
                }
            }
            Ast::Subtract(base, removed) => {
                if pos < s.len() && base.contains(&s[pos]) && !removed.contains(&s[pos]) {
                    push(out, pos + 1);
                }
            }
            Ast::Category(category) => {
                if let Some(character) = s.get(pos) {
                    let matches = match category {
                        0 => character.is_uppercase(),
                        1 => character.is_lowercase(),
                        _ => {
                            character.is_ascii_digit()
                                || ('\u{660}'..='\u{669}').contains(character)
                        }
                    };
                    if matches {
                        push(out, pos + 1);
                    }
                }
            }
            Ast::Concat(l, r) => {
                let mut mid = Vec::new();
                reach(l, s, pos, &mut mid);
                for p in mid {
                    reach(r, s, p, out);
                }
            }
            Ast::Alt(l, r) => {
                reach(l, s, pos, out);
                reach(r, s, pos, out);
            }
            Ast::Opt(x) => {
                push(out, pos);
                reach(x, s, pos, out);
            }
            Ast::Star(x) => {
                let mut seen = vec![pos];
                let mut i = 0;
                while i < seen.len() {
                    let p = seen[i];
                    i += 1;
                    let mut next = Vec::new();
                    reach(x, s, p, &mut next);
                    for np in next {
                        if !seen.contains(&np) {
                            seen.push(np);
                        }
                    }
                }
                for p in seen {
                    push(out, p);
                }
            }
            Ast::Plus(x) => {
                let mut first = Vec::new();
                reach(x, s, pos, &mut first);
                let star = Ast::Star(x.clone());
                for p in first {
                    reach(&star, s, p, out);
                }
            }
            Ast::Repeat(x, minimum, maximum) => {
                let mut positions = vec![pos];
                for count in 0..=*maximum {
                    if count >= *minimum {
                        for position in &positions {
                            push(out, *position);
                        }
                    }
                    if count == *maximum {
                        break;
                    }
                    let mut next = Vec::new();
                    for position in positions {
                        reach(x, s, position, &mut next);
                    }
                    positions = next;
                }
            }
        }
    }

    fn full_match(a: &Ast, input: &str) -> bool {
        let s: Vec<char> = input.chars().collect();
        let mut out = Vec::new();
        reach(a, &s, 0, &mut out);
        out.contains(&s.len())
    }

    #[test]
    fn reference_matcher_direct_edges() {
        assert!(full_match(&Ast::Lit('a'), "a"));
        assert!(!full_match(&Ast::Lit('a'), "b"));
        assert!(full_match(&Ast::Any, "c"));
        assert!(full_match(&Ast::Class(vec!['a', 'b']), "b"));
        assert!(full_match(
            &Ast::Star(Box::new(Ast::Concat(
                Box::new(Ast::Opt(Box::new(Ast::Lit('a')))),
                Box::new(Ast::Lit('b')),
            ))),
            "bb",
        ));
    }

    #[test]
    fn xsd_pattern_matches_reference_matcher() {
        let subtraction = Regex::compile("[a--[b]]");
        assert!(subtraction.is_valid());
        for (input, expected) in [("a", true), ("-", true), ("b", false)] {
            assert_eq!(subtraction.is_match(input), expected, "{input}");
        }
        check!().with_type::<(Vec<u8>, Vec<u8>)>().for_each(
            |(pat_bytes, raw): &(Vec<u8>, Vec<u8>)| {
                let mut b = pat_bytes.as_slice();
                let ast = build_ast(&mut b, 5);
                let mut pat = String::new();
                render(&ast, &mut pat);
                let input: String = raw.iter().take(12).map(|byte| letter(*byte)).collect();
                let regex = Regex::compile(&pat);
                assert!(regex.is_valid(), "generated pattern must compile: {pat}");
                let engine = regex.is_match(&input);
                let reference = full_match(&ast, &input);
                assert_eq!(
                    engine, reference,
                    "pattern {pat:?} on {input:?}: engine={engine} reference={reference}"
                );
            },
        );
    }

    /// Table transitions reach the simulation's verdict with the same step count, also when the
    /// work budget runs out on the way.
    #[test]
    fn table_transitions_match_the_simulation_step_for_step() {
        check!().with_type::<(Vec<u8>, Vec<Vec<u8>>)>().for_each(
            |(pat_bytes, raws): &(Vec<u8>, Vec<Vec<u8>>)| {
                let mut b = pat_bytes.as_slice();
                let mut pat = String::new();
                render(&build_ast(&mut b, 5), &mut pat);
                let regex = Regex::compile(&pat);
                let program = regex.program.as_ref().expect("oracle patterns compile");
                let mut scratch = MatchScratch::default();
                for raw in raws.iter().take(8) {
                    let input: String = raw.iter().take(12).map(|byte| letter(*byte)).collect();
                    let simulate = |start: u64| {
                        let mut steps = start;
                        let mut states = Scratch::new(program.insts.len());
                        let matched = program.run_states_charged(&input, &mut states, &mut steps);
                        (matched, steps.min(MAX_MATCH_STEPS + 1))
                    };
                    let (_, total) = simulate(0);
                    for start in [0, MAX_MATCH_STEPS - total, MAX_MATCH_STEPS + 1 - total] {
                        let mut steps = start;
                        let matched =
                            Program::run_charged(program, &input, &mut scratch, &mut steps);
                        assert_eq!(
                            (matched, steps.min(MAX_MATCH_STEPS + 1)),
                            simulate(start),
                            "pattern {pat:?} on {input:?} from {start}"
                        );
                    }
                }
            },
        );
    }
}
