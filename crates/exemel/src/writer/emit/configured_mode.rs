use compact_str::CompactString;

use super::configured_state::ConfiguredState;
use super::elem_state::{ElemState, OpenElem};
use super::emission_mode::EmissionMode;
use super::emitter::qualified_name;
use super::output::Output;
use crate::writer::{OutputEncoding, WriterOptions};

#[derive(Debug)]
pub(crate) struct ConfiguredMode;

impl EmissionMode for ConfiguredMode {
    type Options = WriterOptions;
    type State = ConfiguredState;

    const EXTERNAL_STRUCTURE: bool = false;

    fn depth(state: &Self::State) -> usize {
        state.open.len()
    }

    fn mark_parent(state: &mut Self::State, text: bool) {
        let parent = state
            .open
            .last_mut()
            .map_or(&mut state.top, |open| &mut open.state);
        match (*parent, text) {
            (ElemState::Fresh | ElemState::HasChildren, true) => *parent = ElemState::HasText,
            (ElemState::Fresh, false) => *parent = ElemState::HasChildren,
            _ => {}
        }
    }

    #[inline]
    fn begin_markup(state: &mut Self::State) -> bool {
        let nested = !state.open.is_empty();
        let parent = state
            .open
            .last_mut()
            .map_or(&mut state.top, |open| &mut open.state);
        match *parent {
            ElemState::Fresh => {
                *parent = ElemState::HasChildren;
                nested
            }
            ElemState::HasChildren => true,
            ElemState::HasText => false,
        }
    }

    fn push(state: &mut Self::State, prefix: Option<&str>, local: &str, retain_name: bool) {
        state.open.push(OpenElem {
            name: if retain_name {
                qualified_name(prefix, local)
            } else {
                CompactString::new("")
            },
            state: ElemState::Fresh,
        });
    }

    fn pop(state: &mut Self::State) -> ElemState {
        state.open.pop().map_or(ElemState::Fresh, |open| open.state)
    }

    fn open_elements(state: &Self::State) -> &[OpenElem] {
        &state.open
    }

    #[inline]
    fn ensure_started<B: Output>(state: &mut Self::State, options: &WriterOptions, buf: &mut B) {
        if !state.started {
            start(state, options, buf);
        }
    }
}

#[cold]
fn start<B: Output>(state: &mut ConfiguredState, options: &WriterOptions, buf: &mut B) {
    state.started = true;
    if options.write_bom() {
        match options.encoding() {
            OutputEncoding::Utf8 => buf.extend_from_slice(&[0xEF, 0xBB, 0xBF]),
            OutputEncoding::Utf16Le => buf.extend_from_slice(&[0xFF, 0xFE]),
            OutputEncoding::Utf16Be => buf.extend_from_slice(&[0xFE, 0xFF]),
        }
    }
}
