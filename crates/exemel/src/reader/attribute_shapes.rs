//! Reader type `AttributeShapes`.

use crate::interner::pack_short;
use crate::reader::attribute_shape::AttributeShape;

/// Number of element names whose shapes one parser keeps, as a power of two.
const SHAPE_BITS: u32 = 3;

/// The attribute shapes of a few element names, so a start tag that repeats the attribute names of
/// the previous tag with its element name skips the name scan, the interner probe, and the
/// duplicate check.
///
/// A shape is read only under the conditions of the single-pass attribute parser (no attribute
/// declarations, no recovery, no entity-reference events), so the table needs no clearing when
/// they change. A hit still compares every name byte, so a stale shape only costs a miss.
#[derive(Debug, Default)]
pub(super) struct AttributeShapes {
    entries: [AttributeShape; 1 << SHAPE_BITS],
}

impl AttributeShapes {
    /// The entry that holds the shape of `raw_name`, which may hold another name's shape.
    pub(super) fn entry(&mut self, raw_name: &str) -> &mut AttributeShape {
        let bytes = raw_name.as_bytes();
        let head =
        // #[gamma::skip(bitwise.xor_to_and, tag = "equivalent", reason = "The fingerprint chooses only a replaceable cache slot; every hit still compares all element/attribute name bytes before reuse. Campaign: 97b7928d598d.")]
        pack_short(&bytes[..bytes.len().min(
        // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec10:da472184cd9a These changes alter only the replaceable attribute-shape slot. All shifted indices remain in the eight-entry table, and every cache hit still compares the complete element and attribute names before reusing atoms or skipping duplicate validation.")]
        // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:d5860041ace8 These changes alter only the replaceable attribute-shape slot. All shifted indices remain in the eight-entry table, and every cache hit still compares the complete element and attribute names before reusing atoms or skipping duplicate validation.")]
        // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:45d08456c1f3 These changes alter only the replaceable attribute-shape slot. All shifted indices remain in the eight-entry table, and every cache hit still compares the complete element and attribute names before reusing atoms or skipping duplicate validation.")]
        8)]) ^ bytes.len() as u64;
        let index = (head.wrapping_mul(
            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "Dec10:598b85390006 These changes alter only the replaceable attribute-shape slot. All shifted indices remain in the eight-entry table, and every cache hit still compares the complete element and attribute names before reusing atoms or skipping duplicate validation.")]
            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "Dec10:8001b0507623 These changes alter only the replaceable attribute-shape slot. All shifted indices remain in the eight-entry table, and every cache hit still compares the complete element and attribute names before reusing atoms or skipping duplicate validation.")]
            0x9E37_79B9_7F4A_7C15,
        ) >> (
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:fa5843982ff7 These changes alter only the replaceable attribute-shape slot. All shifted indices remain in the eight-entry table, and every cache hit still compares the complete element and attribute names before reusing atoms or skipping duplicate validation.")]
            64 - SHAPE_BITS
        )) as usize;
        &mut self.entries[index]
    }
}
