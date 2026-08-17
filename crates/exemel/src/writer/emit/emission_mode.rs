use core::fmt::Debug;

use super::elem_state::{ElemState, OpenElem};
use super::output::Output;
use super::output_options::OutputOptions;

pub(crate) trait EmissionMode: Debug {
    type Options: OutputOptions;
    type State: Debug + Default;

    const EXTERNAL_STRUCTURE: bool;

    fn depth(state: &Self::State) -> usize;
    fn mark_parent(state: &mut Self::State, text: bool);
    /// Mark the parent of new markup as having children, and return `true` if the markup starts
    /// on a new line.
    ///
    /// Markup in an element starts on a new line unless the element has text. Markup at the top
    /// level starts on a new line only after earlier markup and before any top-level text.
    fn begin_markup(state: &mut Self::State) -> bool;
    fn push(state: &mut Self::State, prefix: Option<&str>, local: &str, retain_name: bool);
    fn pop(state: &mut Self::State) -> ElemState;
    fn open_elements(state: &Self::State) -> &[OpenElem];
    fn ensure_started<B: Output>(state: &mut Self::State, options: &Self::Options, buf: &mut B);
}
