/// A text run may hold this many triggers beyond one for every [`TEXT_BYTES_PER_TRIGGER`] bytes
/// before the scan stops recording them, so short runs dense with references still record all.
pub(super) const TEXT_TRIGGER_SLACK: usize = 256;

/// The scan records at most one trigger for this many bytes of text past the slack, which bounds
/// the recorded triggers by the size of the run.
pub(super) const TEXT_BYTES_PER_TRIGGER: usize = 8;

/// A trigger scratch that grew past this many entries is released before the next run.
pub(super) const MAX_RETAINED_TEXT_TRIGGERS: usize = 1024;

#[cfg(test)]
mod interrupted_campaign_tests {
    use super::*;

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn dec10_trigger_offsets_outside_the_compact_representation_are_rejected() {
        let at = u32::MAX as usize + 1;
        assert!(TextTrigger::new(at, at + 1, '\r').is_none());
    }

    #[test]
    fn compact_triggers_preserve_offsets_and_predefined_output_accounts_for_removed_bytes() {
        let trigger = TextTrigger::new(7, 12, '&').expect("compact predefined reference");
        assert_eq!((trigger.at, trigger.len, trigger.byte), (7, 5, b'&'));
        assert!(TextTrigger::new(0, 256, '&').is_none());
        assert!(TextTrigger::new(0, 1, '\u{100}').is_none());
        let run = TextRun::new(19, Some(7), Some((2, 8)));
        assert_eq!(run.predefined_output, Some((2, 11)));
    }
}

/// A character that the text scan found must change when its run is decoded: a predefined
/// entity reference, or a carriage return.
#[derive(Debug, Clone, Copy)]
pub(super) struct TextTrigger {
    /// The offset of the `&` or `\r` in the run.
    pub(super) at: u32,
    /// The length of the reference, or 1 for a carriage return.
    pub(super) len: u8,
    /// The decoded character, or `\r` for a carriage return.
    pub(super) byte: u8,
}

impl TextTrigger {
    /// The trigger at `at` that ends at `end` and decodes to `ch`, or `None` when it does not
    /// fit the compact form.
    pub(super) fn new(at: usize, end: usize, ch: char) -> Option<Self> {
        Some(Self {
            at: u32::try_from(at).ok()?,
            len: u8::try_from(end - at).ok()?,
            byte: u8::try_from(ch).ok()?,
        })
    }
}

#[derive(Debug)]
pub(super) struct TextRun {
    pub(super) len: usize,
    pub(super) first_decode: Option<usize>,
    pub(super) predefined_output: Option<(usize, usize)>,
}

impl TextRun {
    #[inline]
    pub(super) fn new(
        len: usize,
        first_decode: Option<usize>,
        predefined: Option<(usize, usize)>,
    ) -> Self {
        Self {
            len,
            first_decode,
            predefined_output: predefined.map(|(references, saved)| (references, len - saved)),
        }
    }
}
