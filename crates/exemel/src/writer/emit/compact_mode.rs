use super::compact_options::CompactOptions;
use super::elem_state::{ElemState, OpenElem};
use super::emission_mode::EmissionMode;
use super::output::Output;

/// Used only after the event session has checked document structure and names.
#[derive(Debug)]
pub(crate) struct CompactMode;

impl EmissionMode for CompactMode {
    type Options = CompactOptions;
    type State = usize;

    const EXTERNAL_STRUCTURE: bool = true;

    fn depth(state: &usize) -> usize {
        *state
    }

    #[inline]
    fn mark_parent(_state: &mut usize, _text: bool) {}

    #[inline]
    // #[gamma::skip(fn_value.bool_true, tag = "equivalent", reason = "Dec10:da648f936517 CompactOptions::indent always returns None. A true begin_markup only invokes newline_indent, whose complete body is guarded by Some(indent); no bytes or mode state change.")]
    fn begin_markup(_state: &mut usize) -> bool {
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:d99d3b942c95 CompactOptions::indent always returns None. A true begin_markup only invokes newline_indent, whose complete body is guarded by Some(indent); no bytes or mode state change.")]
        false
    }
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "The shadowed _prefix parameter is unused; this implementation only increments the depth state. Campaign: 447120d95c02.")]
    fn push(state: &mut usize, _prefix: Option<&str>, _local: &str, _retain_name: bool) {
        *state += 1;
    }

    fn pop(state: &mut usize) -> ElemState {
        *state = state.saturating_sub(1);
        ElemState::Fresh
    }

    fn open_elements(_state: &usize) -> &[OpenElem] {
        &[]
    }

    #[inline]
    fn ensure_started<B: Output>(_state: &mut usize, _options: &CompactOptions, _buf: &mut B) {}
}
