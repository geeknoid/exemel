use super::{MAX_RECORD_BYTES, charge};
use crate::Result;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;

#[derive(Debug)]
pub(super) struct Record {
    text: String,
    attrs: Vec<Option<Range<u32>>>,
    fields: Vec<Option<Range<u32>>>,
    used: usize,
}

impl Record {
    pub(super) fn new(fields: usize, attrs: usize) -> Self {
        #[cfg(all(test, feature = "std"))]
        crate::xslt::helpers::campaign_probe::record("stream-record-allocation", fields + attrs);
        Self {
            text: String::with_capacity(if fields + attrs == 0 { 0 } else { 512 }),
            attrs: vec![None; attrs],
            fields: vec![None; fields],
            used: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.text.clear();
        self.attrs.fill(None);
        self.fields.fill(None);
        self.used = 0;
    }

    fn append(&mut self, value: &str) -> Range<u32> {
        let start = self.text.len();
        let needed = start + value.len();
        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.gt_to_ge, relational.gt_to_lt, iter.min_to_max, arith.sub_to_add, stmt.delete_call, tag="equivalent", reason="This block only pre-reserves String storage; push_str below preserves the same text and ranges with automatic growth. charge bounds the whole record to64KiB before append, so the alternative reservations remain bounded to128KiB and no arithmetic can overflow.")]
        if needed > self.text.capacity() {
            let capacity = needed.next_power_of_two().min(MAX_RECORD_BYTES);
            self.text.reserve_exact(capacity - start);
        }
        self.text.push_str(value);
        u32::try_from(start).expect("record offset fits 64 KiB")
            ..u32::try_from(self.text.len()).expect("record end fits 64 KiB")
    }

    // `NameSlots` returns only slots of the sheet's fields and attributes, and the sheet sizes
    // every record to match, so the slots below are in range.

    pub(super) fn attribute(&mut self, slot: usize, value: &str) -> Result<()> {
        charge(&mut self.used, value.len())?;
        self.attrs[slot] = Some(self.append(value));
        Ok(())
    }

    pub(super) fn start_field(&mut self, slot: usize, name_bytes: usize) -> Result<bool> {
        if self.fields[slot].is_some() {
            return Ok(false);
        }
        charge(&mut self.used, name_bytes)?;
        let start = u32::try_from(self.text.len()).expect("record start fits 64 KiB");
        self.fields[slot] = Some(start..start);
        Ok(true)
    }

    pub(super) fn append_field(&mut self, slot: usize, value: &str) -> Result<()> {
        charge(&mut self.used, value.len())?;
        let start = self
            .fields
            .get(slot)
            .and_then(Option::as_ref)
            .map(|span| span.start)
            .expect("the reader appends only to the field that start_field opened");
        let end = self.append(value).end;
        self.fields[slot] = Some(start..end);
        Ok(())
    }

    pub(super) fn value(&self, slot: usize, attribute: bool) -> &str {
        let slots = if attribute { &self.attrs } else { &self.fields };
        slots.get(slot).and_then(Option::as_ref).map_or("", |span| {
            &self.text[span.start as usize..span.end as usize]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[expect(clippy::unwrap_used, reason = "valid slot storage fixtures")]
    fn interrupted_campaign_record_arena_reserves_only_for_active_slots_and_reuses_cleared_storage()
    {
        for (fields, attrs) in [(0, 0), (1, 0), (0, 1), (2, 2)] {
            let record = Record::new(fields, attrs);
            assert_eq!(
                record.text.capacity(),
                if fields + attrs == 0 { 0 } else { 512 }
            );
            assert_eq!(record.used, 0);
        }
        let mut record = Record::new(1, 2);
        record.attribute(0, "first").unwrap();
        record.attribute(1, "second").unwrap();
        assert_eq!(record.value(0, true), "first");
        assert_eq!(record.value(1, true), "second");
        record.reset();
        assert_eq!(record.text, "");
        assert!(record.start_field(0, 1).unwrap());
        for _ in 0..2 {
            record.append_field(0, &"x".repeat(64)).unwrap();
        }
        assert_eq!(record.value(0, false).len(), 128);
        assert_eq!(record.text.capacity(), 512);
        record.used = MAX_RECORD_BYTES;
        record.reset();
        record.used = MAX_RECORD_BYTES;
        assert_eq!(
            record.start_field(0, 1).unwrap_err().category(),
            crate::ErrorCategory::ResourceLimit
        );
        assert!(record.fields[0].is_none());
    }

    #[test]
    fn fragments_empty_first_values_and_reset_keep_slot_boundaries() {
        let mut record = Record::new(2, 1);
        record.attribute(0, "id").expect("attribute");
        assert!(record.start_field(0, 1).expect("first field"));
        record.append_field(0, "a&").expect("text");
        record.append_field(0, "b").expect("CDATA");
        assert!(record.start_field(1, 1).expect("empty first field"));
        assert!(!record.start_field(1, 1).expect("duplicate ignored"));
        assert_eq!(record.value(0, true), "id");
        assert_eq!(record.value(0, false), "a&b");
        assert_eq!(record.value(1, false), "");
        assert_eq!(record.used, 7);
        record.reset();
        assert_eq!(record.used, 0);
        assert_eq!(record.value(0, true), "");
        assert!(record.start_field(1, 1).expect("presence reset"));
        record.append_field(1, "new").expect("new text");
        assert_eq!(record.value(0, false), "");
        assert_eq!(record.value(1, false), "new");
    }

    #[test]
    fn arena_preserves_the_exact_record_budget_and_does_not_append_on_failure() {
        let mut record = Record::new(1, 0);
        record.start_field(0, 1).expect("name byte");
        let value = "x".repeat(MAX_RECORD_BYTES - 1);
        record.append_field(0, &value).expect("exact record limit");
        assert_eq!(record.value(0, false).len(), MAX_RECORD_BYTES - 1);
        assert!(record.append_field(0, "x").is_err());
        assert_eq!(record.value(0, false), value);
    }
}
