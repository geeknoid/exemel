use super::{Inst, MAX_MATCH_STEPS, Program, Scratch, SparseSet};
use alloc::boxed::Box;
use alloc::vec::Vec;

/// Longer programs are always simulated, which bounds each state's member list.
const MAX_PROGRAM_LEN: usize = 1_024;
/// The states one table may intern. Transitions that would need another state are simulated.
const MAX_STATES: usize = 32;
/// A packed transition keeps the next state index plus one in its low bits.
const STATE_BITS: u32 = 8;
const STATE_MASK: u32 = (1 << STATE_BITS) - 1;
const _: () = assert!(MAX_STATES < STATE_MASK as usize);
/// Splitting the byte columns by one mask inspects all 128 ASCII bytes, which is charged as
/// this many units of table work.
const SPLIT_WORK: u64 = 8;
/// The ASCII bytes that `.` matches: all but the line feed and the carriage return.
const ANY_MASK: [u64; 2] = [!((1 << b'\n') | (1 << b'\r')), u64::MAX];

/// Deterministic transitions over ASCII characters, built once when a non-linear program is
/// compiled and then shared read-only by every match of that program.
///
/// ASCII bytes that every instruction treats alike share one column. Each transition records the
/// steps that [`Program::advance`] charges for it, so the work budget sees exactly the counts of
/// the state-set simulation. A non-ASCII character, or a transition that the table lacks because
/// it would need a state past [`MAX_STATES`] or the build allowance ran out, hands the rest of
/// the value to the simulation.
#[derive(Clone)]
pub(super) struct Dfa {
    /// The column of each ASCII byte.
    columns: [u8; 128],
    width: usize,
    /// The steps that the start state's closure charges. The start state is state 0.
    start_charge: u64,
    states: Box<[State]>,
    /// One row of `width` entries for each state: `0` while unknown, else the charged steps above
    /// [`STATE_BITS`] and the next state index plus one below.
    next: Box<[u32]>,
}

#[derive(Clone)]
struct State {
    /// The active instructions, sorted. Empty for the state that no value can leave matched.
    pcs: Box<[u16]>,
    accepting: bool,
}

impl Dfa {
    /// Build the table of `program`, deducting the work from `allowance`. Once the allowance is
    /// spent the remaining transitions stay unknown. `None` when the program is too long or the
    /// allowance cannot pay for the start state.
    pub(super) fn build(program: &Program, allowance: &mut u64) -> Option<Self> {
        if program.insts.len() > MAX_PROGRAM_LEN {
            return None;
        }
        let masks = masks(program);
        spend(allowance, SPLIT_WORK.saturating_mul(masks.len() as u64))?;
        let (columns, representatives) = split_columns(&masks);
        let mut scratch = Scratch::new(program.insts.len());
        let mut start_charge = 0;
        program.add_state(
            program.start,
            &mut scratch.current,
            &mut scratch.seen,
            &mut scratch.stack,
            &mut start_charge,
        );
        let mut builder = Builder {
            program,
            width: representatives.len(),
            states: Vec::new(),
            next: Vec::new(),
            allowance,
            spent: false,
        };
        builder.intern(&scratch.current)?;
        let mut state = 0;
        'states: while state < builder.states.len() {
            if !builder.states[state].pcs.is_empty() {
                for (column, &byte) in representatives.iter().enumerate() {
                    if !builder.transition(state, column, byte, &mut scratch) {
                        // #[gamma::skip(loop.delete_break, tag = "equivalent", reason = "Every failed transition zeros the allowance; each later transition costs at least one unit, so the bounded remaining loop cannot intern states or write edges")]
                        break 'states;
                    }
                }
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting DFA state advancement rebuilds transitions for the same state indefinitely")]
            state +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero DFA state advance rebuilds transitions for the same state indefinitely")]
                1;
        }
        Some(Self {
            columns,
            width: builder.width,
            start_charge,
            states: builder.states.into_boxed_slice(),
            next: builder.next.into_boxed_slice(),
        })
    }

    /// Match `value` through the table, counting steps as [`Program::run_states_charged`] does.
    /// The simulation state in `scratch` is created only if a character leaves the table.
    pub(super) fn run(
        &self,
        program: &Program,
        value: &str,
        scratch: &mut Option<Scratch>,
        steps: &mut u64,
    ) -> bool {
        *steps = steps.saturating_add(self.start_charge);
        if *steps > MAX_MATCH_STEPS {
            return false;
        }
        let mut state = 0;
        let mut consumed = 0;
        for &byte in value.as_bytes() {
            let Some(&column) = self.columns.get(usize::from(byte)) else {
                break;
            };
            let packed = self.next[state * self.width + usize::from(column)];
            if packed == 0 {
                break;
            }
            *steps = steps.saturating_add(u64::from(packed >> STATE_BITS));
            if *steps > MAX_MATCH_STEPS {
                return false;
            }
            state = (packed & STATE_MASK) as usize - 1;
            if self.states[state].pcs.is_empty() {
                return false;
            }
            consumed += 1;
        }
        if consumed == value.len() {
            return self.states[state].accepting;
        }
        let scratch = scratch.get_or_insert_with(|| {
            Scratch::new(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Fresh sparse sets are empty; resizing to the program length before activation makes initial sizes zero and one identical for all reachable PCs. Every compiled program contains an Accept instruction, so its length is at least one.")]
                0,
            )
        });
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Growing scratch again only clears work sets before activate reconstructs current; advance resets next and seen and charges the same states")]
        // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "At equal lengths grow only resets scratch; activate reconstructs the same current states and advance resets next and seen")]
        scratch.current.sparse.len() < program.insts.len() {
            scratch.grow(program.insts.len());
        }
        activate(&self.states[state], scratch);
        // Every byte before `consumed` is ASCII, so it ends on a character boundary.
        program.continue_states(&value[consumed..], scratch, steps)
    }
}

struct Builder<'a> {
    program: &'a Program,
    width: usize,
    states: Vec<State>,
    next: Vec<u32>,
    allowance: &'a mut u64,
    /// The allowance ran out, so the build stops.
    spent: bool,
}

impl Builder<'_> {
    /// Record the state that the bytes of `column` lead to from `state`. `false` once the
    /// allowance is spent. A step the simulation cannot decide, or one that needs a state past
    /// [`MAX_STATES`], stays unknown.
    fn transition(&mut self, state: usize, column: usize, byte: u8, scratch: &mut Scratch) -> bool {
        activate(&self.states[state], scratch);
        let mut charge = 0;
        let advanced = self.program.advance(char::from(byte), scratch, &mut charge);
        if spend(self.allowance, charge.saturating_add(1)).is_none() {
            self.spent = true;
            return false;
        }
        let Some((packed_charge, next)) =
            packed_charge(advanced || scratch.current.is_empty(), charge)
                .and_then(|charge| Some((charge, self.intern(&scratch.current)?)))
        else {
            return !self.spent;
        };
        #[expect(
            clippy::cast_possible_truncation,
            reason = "intern returns an index below MAX_STATES, which fits in STATE_BITS"
        )]
        let next = (next + 1) as u32;
        self.next[state * self.width + column] = (packed_charge << STATE_BITS) | next;
        true
    }

    /// The index of the state whose members are `active`, added if new. `None` when the table is
    /// full or the allowance cannot pay for a new state.
    fn intern(&mut self, active: &SparseSet) -> Option<usize> {
        let mut pcs = active
            .iter()
            .map(|&pc| u16::try_from(pc).ok())
            .collect::<Option<Vec<_>>>()?;
        pcs.sort_unstable();
        if let Some(index) = self.states.iter().position(|state| *state.pcs == *pcs) {
            return Some(index);
        }
        if self.states.len() == MAX_STATES {
            return None;
        }
        if spend(self.allowance, (pcs.len() + self.width) as u64).is_none() {
            self.spent = true;
            return None;
        }
        let accepting = pcs
            .iter()
            .any(|&pc| matches!(self.program.insts[usize::from(pc)], Inst::Match));
        self.states.push(State {
            pcs: pcs.into_boxed_slice(),
            accepting,
        });
        self.next.resize(self.next.len() + self.width, 0);
        Some(self.states.len() - 1)
    }
}

/// The charge to pack above the state bits of a transition, or `None` when the simulation did not
/// decide the step or the charge does not fit.
fn packed_charge(decided: bool, charge: u64) -> Option<u32> {
    u32::try_from(charge)
        .ok()
        .filter(|&charge| decided && charge <= u32::MAX >> STATE_BITS)
}

/// Deduct `work` from `allowance`, or empty the allowance and return `None` if it is too small.
fn spend(allowance: &mut u64, work: u64) -> Option<()> {
    if let Some(left) = allowance.checked_sub(work) {
        *allowance = left;
        Some(())
    } else {
        *        allowance =
        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The integer default is exactly zero.")]
        0;
        None
    }
}

/// The distinct sets of ASCII bytes that the program's instructions match.
fn masks(program: &Program) -> Vec<[u64; 2]> {
    let mut masks =
        program
            .insts
            .iter()
            .filter_map(|inst| match inst {
                Inst::Char { ch, .. } => u8::try_from(u32::from(*ch))
                    .ok()
                    .filter(u8::is_ascii)
                    .map(|byte| {
                        let mut mask = [0; 2];
                        mask[usize::from(byte / 64)] = 1 << (byte % 64);
                        mask
                    }),
                Inst::Any { .. } => Some(ANY_MASK),
                Inst::Class { class, .. } => Some(class.ascii),
                _ => None,
            })
            .collect::<Vec<_>>();
    masks.sort_unstable();
    masks.dedup();
    masks
}

/// Group the ASCII bytes that fall on the same side of every mask. Returns the column of each
/// byte and the smallest byte of each column.
///
/// Within one column every instruction matches all bytes or none, and a matching ASCII byte
/// charges the same steps whatever its value, so one byte stands for its whole column.
fn split_columns(masks: &[[u64; 2]]) -> ([u8; 128], Vec<u8>) {
    let mut columns = [0u8; 128];
    for mask in masks {
        // The new column of each old column and side; `u8::MAX` while unassigned.
        let mut renumber = [u8::MAX; 256];
        let mut width = 0;
        for (byte, column) in (0u8..).zip(columns.iter_mut()) {
            let inside =
                // #[gamma::skip(relational.ne_to_eq, tag = "equivalent", reason = "Reversing the side only swaps the two initially unassigned renumber slots of each old column; new IDs are assigned in first-byte order, producing identical columns and representatives.")]
                mask[usize::from(byte / 64)] & (1 << (byte % 64)) != 0;
            let slot = &mut renumber[usize::from(*column) * 2 + usize::from(inside)];
            if *slot == u8::MAX {
                *slot = width;
                width += 1;
            }
            *column = *slot;
        }
    }
    let mut representatives = Vec::new();
    for (byte, &column) in (0u8..).zip(&columns) {
        if usize::from(column) == representatives.len() {
            representatives.push(byte);
        }
    }
    (columns, representatives)
}

/// Make the members of `state` the active states of the simulation.
fn activate(state: &State, scratch: &mut Scratch) {
    scratch.current.clear();
    for &pc in &state.pcs {
        scratch.current.insert(usize::from(pc));
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::super::{MAX_MATCH_STEPS, MatchScratch, Program, Regex, Scratch, SparseSet};
    use super::{Builder, Dfa, MAX_PROGRAM_LEN, MAX_STATES, STATE_BITS, packed_charge};
    use alloc::string::String;
    use alloc::sync::Arc;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn campaign_dfa_ascii_masks_are_word_correct_unique_and_canonical() {
        let instructions = (0..=127u8)
            .rev()
            .chain([0, 63, 64, 127])
            .map(|byte| super::Inst::Char {
                ch: char::from(byte),
                next: 0,
            })
            .collect();
        let program = Program::new(0, instructions);
        let expected = (0..64)
            .map(|bit| [0, 1u64 << bit])
            .chain((0..64).map(|bit| [1u64 << bit, 0]))
            .collect::<Vec<_>>();
        assert_eq!(super::masks(&program), expected);
        let (columns, representatives) = super::split_columns(&expected);
        assert_eq!(representatives, (0..=127u8).collect::<Vec<_>>());
        for (byte, column) in columns.into_iter().enumerate() {
            assert_eq!(usize::from(column), byte);
        }
    }

    #[test]
    fn latest_dfa_admission_and_dead_state_work_have_exact_boundaries() {
        let program = Program::new(0, vec![super::super::Inst::Match; MAX_PROGRAM_LEN]);
        let mut allowance = 100;
        let table = Dfa::build(&program, &mut allowance).unwrap();
        assert!(table.run(&program, "", &mut None, &mut 0));
        assert!(!table.run(&program, "a", &mut None, &mut 0));

        let regex = Regex::compile("a");
        let program = regex.program.as_ref().unwrap();
        let mut allowance = 11;
        assert!(Dfa::build(program, &mut allowance).is_some());
        assert_eq!(allowance, 0);
        let mut allowance = 100;
        let table = Dfa::build(program, &mut allowance).unwrap();
        assert_eq!(allowance, 75);
        assert!(table.run(program, "a", &mut None, &mut 0));
        assert!(!table.run(program, "b", &mut None, &mut 0));
    }

    #[test]
    fn latest_full_dfa_still_caches_every_transition_to_an_existing_state() {
        let regex = Regex::compile("(a|b)*a(a|b){5}");
        let program = regex.program.as_ref().unwrap();
        let mut allowance = 1_000_000;
        let table = Dfa::build(program, &mut allowance).unwrap();
        assert_eq!(table.states.len(), MAX_STATES);
        for (index, state) in table
            .states
            .iter()
            .enumerate()
            .filter(|(_, state)| !state.pcs.is_empty())
        {
            for byte in [0, b'a', b'b'] {
                let mut scratch = Scratch::new(program.insts.len());
                super::activate(state, &mut scratch);
                let mut charge = 0;
                let advanced = program.advance(char::from(byte), &mut scratch, &mut charge);
                if !advanced && !scratch.current.is_empty() {
                    continue;
                }
                let mut pcs = scratch
                    .current
                    .iter()
                    .map(|pc| u16::try_from(*pc).unwrap())
                    .collect::<Vec<_>>();
                pcs.sort_unstable();
                if let Some(next) = table.states.iter().position(|state| *state.pcs == *pcs) {
                    let packed = table.next
                        [index * table.width + usize::from(table.columns[usize::from(byte)])];
                    assert_ne!(
                        packed, 0,
                        "existing edge missing from state {index} for byte {byte}"
                    );
                    assert_eq!((packed & super::STATE_MASK) as usize, next + 1);
                }
            }
        }
    }

    #[test]
    fn latest_builder_limits_preserve_exact_charges_and_deferred_transitions() {
        let regex = Regex::compile("a");
        let program = regex.program.as_ref().unwrap();
        for initial in 0..=4 {
            let mut allowance = initial;
            let mut builder = Builder {
                program,
                width: 2,
                states: Vec::new(),
                next: Vec::new(),
                allowance: &mut allowance,
                spent: false,
            };
            let mut active = SparseSet::with_capacity(program.insts.len());
            active.insert(1);
            assert_eq!(builder.intern(&active), (initial >= 3).then_some(0));
            assert_eq!(builder.spent, initial < 3);
            assert_eq!(*builder.allowance, initial.saturating_sub(3));
        }
        let mut allowance = 100;
        let mut builder = Builder {
            program,
            width: 1,
            states: Vec::new(),
            next: Vec::new(),
            allowance: &mut allowance,
            spent: false,
        };
        let mut active = SparseSet::with_capacity(program.insts.len());
        active.insert(0);
        active.insert(1);
        assert_eq!(builder.intern(&active), Some(0));
        active.clear();
        active.insert(1);
        active.insert(0);
        assert_eq!(builder.intern(&active), Some(0));
        assert_eq!(*builder.allowance, 97);
        assert_eq!(builder.states.len(), 1);
        for initial in 0..=6 {
            let mut allowance = initial;
            let mut builder = Builder {
                program,
                width: 1,
                states: vec![super::State {
                    pcs: vec![0].into_boxed_slice(),
                    accepting: false,
                }],
                next: vec![0],
                allowance: &mut allowance,
                spent: false,
            };
            let mut scratch = Scratch::new(program.insts.len());
            assert_eq!(builder.transition(0, 0, b'a', &mut scratch), initial >= 5);
            assert_eq!(builder.spent, initial < 5);
            assert_eq!(*builder.allowance, initial.saturating_sub(5));
            assert_eq!(
                builder.next[0],
                if initial >= 5 {
                    (2 << STATE_BITS) | 2
                } else {
                    0
                }
            );
        }
        let mut allowance = 100;
        let mut builder = Builder {
            program,
            width: 1,
            states: (0..MAX_STATES)
                .map(|_| super::State {
                    pcs: vec![0].into_boxed_slice(),
                    accepting: false,
                })
                .collect(),
            next: vec![0; MAX_STATES],
            allowance: &mut allowance,
            spent: false,
        };
        assert!(builder.transition(0, 0, b'a', &mut Scratch::new(program.insts.len())));
        assert!(!builder.spent);
        assert_eq!(builder.next[0], 0);
        assert_eq!(*builder.allowance, 97);
    }

    #[test]
    fn only_decided_charges_that_fit_are_packed() {
        let widest = u32::MAX >> STATE_BITS;
        assert_eq!(packed_charge(true, 0), Some(0));
        assert_eq!(packed_charge(true, u64::from(widest)), Some(widest));
        assert_eq!(packed_charge(true, u64::from(widest) + 1), None);
        assert_eq!(packed_charge(true, u64::from(u32::MAX) + 1), None);
        assert_eq!(packed_charge(false, 1), None);
    }

    const PATTERNS: [&str; 10] = [
        "[A-Z]{2}[0-9]{3,5}",
        "(a|λ)+",
        "(ab|c)*d?",
        "a?b?c?",
        "[a-z]{1,40}",
        ".*x",
        "(a|b)*abb",
        r"\d{1,3}(\.\d{1,3}){3}",
        "(ab|c){1,400}",
        "[^a]?[a-z-[c]]*",
    ];

    #[test]
    fn mutation_dead_ascii_states_reject_without_allocating_unicode_fallback() {
        let regex = Regex::compile("[ab]*c");
        let program = regex.program.as_ref().unwrap();
        let dfa = program.dfa.as_ref().unwrap();
        for (value, expected) in [("abc", true), ("xé", false), ("abcxé", false)] {
            let mut scratch = None;
            let mut steps = 0;
            assert_eq!(dfa.run(program, value, &mut scratch, &mut steps), expected);
            assert!(
                scratch.is_none(),
                "dead ASCII states cannot become live: {value}"
            );
            assert_eq!(
                (expected, steps.min(MAX_MATCH_STEPS + 1)),
                simulated(program, value, 0)
            );
        }
    }

    fn values() -> Vec<String> {
        [
            "",
            "AB000",
            "AB00000",
            "AB0000000",
            "aλa",
            "aaaa",
            "abcabd",
            "abc",
            "λx",
            "zzx",
            "a\nx",
            "a\rx",
            "abababb",
            "1.22.333.4",
            "ababc",
            "é",
            "~[{",
        ]
        .into_iter()
        .map(String::from)
        .chain([String::from("a").repeat(45)])
        .collect()
    }

    fn simulated(program: &Program, value: &str, start: u64) -> (bool, u64) {
        let mut steps = start;
        let matched =
            program.run_states_charged(value, &mut Scratch::new(program.insts.len()), &mut steps);
        (matched, steps.min(MAX_MATCH_STEPS + 1))
    }

    /// Across full tables, long programs, non-ASCII characters, and budgets that end exactly at
    /// or one step before the last visit, table transitions report the verdict and step count of
    /// the simulation.
    #[test]
    fn table_transitions_charge_exactly_the_simulated_steps() {
        let mut scratch = MatchScratch::default();
        let mut full = false;
        let mut long_program = false;
        for pattern in PATTERNS {
            let regex = Regex::compile(pattern);
            let program = regex.program.as_ref().unwrap();
            assert!(!program.linear && program.repetition_minimum.is_none());
            assert_eq!(
                program.dfa.is_none(),
                program.insts.len() > MAX_PROGRAM_LEN,
                "{pattern}"
            );
            long_program |= program.dfa.is_none();
            full |= program
                .dfa
                .as_ref()
                .is_some_and(|dfa| dfa.states.len() == MAX_STATES);
            for value in &values() {
                let (_, total) = simulated(program, value, 0);
                for start in [0, MAX_MATCH_STEPS - total, MAX_MATCH_STEPS + 1 - total] {
                    let mut steps = start;
                    let matched = Program::run_charged(program, value, &mut scratch, &mut steps);
                    assert_eq!(
                        (matched, steps.min(MAX_MATCH_STEPS + 1)),
                        simulated(program, value, start),
                        "{pattern} on {value:?} from {start}"
                    );
                }
            }
        }
        assert!(full && long_program, "the fixtures reach both limits");
    }

    /// A state whose members do not fit the packed instruction width is not interned.
    #[test]
    fn states_past_the_packed_instruction_width_are_not_interned() {
        let regex = Regex::compile("a");
        let mut allowance = u64::MAX;
        let mut builder = Builder {
            program: regex.program.as_ref().unwrap(),
            width: 1,
            states: Vec::new(),
            next: Vec::new(),
            allowance: &mut allowance,
            spent: false,
        };
        let wide = usize::from(u16::MAX) + 1;
        let mut active = SparseSet::with_capacity(wide + 1);
        assert!(active.insert(wide));
        assert_eq!(builder.intern(&active), None);
        assert!(builder.states.is_empty() && !builder.spent);
        assert_eq!(allowance, u64::MAX);
    }

    /// A table cut short at any point of its build allowance keeps the simulation's verdicts and
    /// step counts, and the build never spends more than its allowance.
    #[test]
    fn partial_tables_match_the_simulation() {
        for pattern in ["[A-Z]{2}[0-9]{3,5}", "(a|b)*abb", "(ab|c)*d?"] {
            let regex = Regex::compile(pattern);
            let program = regex.program.as_ref().unwrap();
            let mut unlimited = u64::MAX;
            let complete = Dfa::build(program, &mut unlimited).unwrap();
            let needed = u64::MAX - unlimited;
            for allowance in 0..=needed {
                let mut left = allowance;
                let table = Dfa::build(program, &mut left);
                assert!(left <= allowance, "{pattern} with {allowance}");
                if allowance == needed {
                    assert_eq!(left, 0);
                    assert_eq!(table.as_ref().unwrap().next, complete.next);
                }
                let Some(table) = table else {
                    continue;
                };
                for value in &values() {
                    let mut steps = 0;
                    let matched = table.run(program, value, &mut None, &mut steps);
                    assert_eq!(
                        (matched, steps),
                        simulated(program, value, 0),
                        "{pattern} on {value:?} with {allowance}"
                    );
                }
            }
        }
    }

    /// Tables belong to the compiled program, so values the table covers need no simulation
    /// state and a workspace holds no part of a schema.
    #[test]
    fn tables_are_built_with_the_program() {
        let regex = Regex::compile("(a|λ)+");
        let program = regex.program.as_ref().unwrap();
        assert!(program.dfa.is_some());
        let mut scratch = MatchScratch::default();
        assert!(regex.is_match_with("aa", &mut scratch));
        assert!(!regex.is_match_with("ab", &mut scratch));
        assert_eq!(scratch.retained_capacity(), 0);
        assert!(regex.is_match_with("aλa", &mut scratch));
        assert!(scratch.retained_capacity() > 0);
        assert_eq!(Arc::strong_count(program), 1);
    }
}
