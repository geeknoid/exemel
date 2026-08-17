use crate::dom::NodeHandle;
use alloc::sync::Arc;
use core::hash::{BuildHasherDefault, Hasher};
use hashbrown::HashMap;

/// A schema type derivation chain: the type's local name first, then each base type's up to the
/// primitive (for example `int`, `long`, `integer`, `decimal`), or `["untypedAtomic"]`.
///
/// A validator builds one chain per type and shares it across every node of that type.
pub(crate) type TypeChain = Arc<[&'static str]>;

/// The XSD PSVI type chain of each assessed node, consulted by `instance of`.
#[derive(Clone, Debug, Default)]
pub(crate) struct NodeTypes(HashMap<NodeHandle, TypeChain, BuildHasherDefault<HandleHasher>>);

impl NodeTypes {
    pub(crate) fn get(&self, node: &NodeHandle) -> Option<&TypeChain> {
        self.0.get(node)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(any(feature = "xsd", all(test, feature = "readwrite-dom")))]
    pub(crate) fn insert(&mut self, node: NodeHandle, chain: TypeChain) {
        self.0.insert(node, chain);
    }
}

/// An unkeyed multiply-rotate hasher. A handle's document tag is minted by a counter and its
/// index is a storage position assigned by the document or the host navigator, so instance
/// content cannot choose colliding keys.
#[derive(Default)]
struct HandleHasher(u64);

impl Hasher for HandleHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    // #[gamma::skip(fn_value.unit, tag = "equivalent", reason = "This changes only private HandleHasher mixing (or drops its u32 contribution). NodeTypes uses the resulting hash solely for HashMap insert/get, never exposes or iterates it, and full NodeHandle equality still resolves collisions. Hash values and collision rates may differ; bindings and lookups do not.")]
    // #[gamma::skip(parameter.default_shadow, tag="equivalent", reason="Hashing a constant instead of the u32 component can add collisions but NodeTypes always compares full NodeHandle keys; hashes and table order are not exposed.")]
    fn write_u32(&mut self, i: u32) {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Omitting one hash component only adds collisions. NodeTypes resolves them with full NodeHandle equality and exposes no iteration or digest.")]
        self.write_u64(i.into());
    }

    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "This changes only private HandleHasher mixing (or drops its u32 contribution). NodeTypes uses the resulting hash solely for HashMap insert/get, never exposes or iterates it, and full NodeHandle equality still resolves collisions. Hash values and collision rates may differ; bindings and lookups do not.")]

            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This changes only private HandleHasher mixing (or drops its u32 contribution). NodeTypes uses the resulting hash solely for HashMap insert/get, never exposes or iterates it, and full NodeHandle equality still resolves collisions. Hash values and collision rates may differ; bindings and lookups do not.")]

            // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "This changes only private HandleHasher mixing (or drops its u32 contribution). NodeTypes uses the resulting hash solely for HashMap insert/get, never exposes or iterates it, and full NodeHandle equality still resolves collisions. Hash values and collision rates may differ; bindings and lookups do not.")]

            // #[gamma::skip(literal.int_to_zero, tag = "equivalent", reason = "This changes only private HandleHasher mixing (or drops its u32 contribution). NodeTypes uses the resulting hash solely for HashMap insert/get, never exposes or iterates it, and full NodeHandle equality still resolves collisions. Hash values and collision rates may differ; bindings and lookups do not.")]
            5,
        ) ^ i)
            .wrapping_mul(
                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "This changes only private HandleHasher mixing (or drops its u32 contribution). NodeTypes uses the resulting hash solely for HashMap insert/get, never exposes or iterates it, and full NodeHandle equality still resolves collisions. Hash values and collision rates may differ; bindings and lookups do not.")]

                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This changes only private HandleHasher mixing (or drops its u32 contribution). NodeTypes uses the resulting hash solely for HashMap insert/get, never exposes or iterates it, and full NodeHandle equality still resolves collisions. Hash values and collision rates may differ; bindings and lookups do not.")]

                // #[gamma::skip(literal.int_to_one, tag = "equivalent", reason = "This changes only private HandleHasher mixing (or drops its u32 contribution). NodeTypes uses the resulting hash solely for HashMap insert/get, never exposes or iterates it, and full NodeHandle equality still resolves collisions. Hash values and collision rates may differ; bindings and lookups do not.")]
                0x517c_c1b7_2722_0a95,
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximum_digest_key_roundtrips_without_overflow() {
        let mut multiplier_inverse = 1_u64;
        for _ in 0..6 {
            multiplier_inverse = multiplier_inverse.wrapping_mul(
                2_u64.wrapping_sub(0x517c_c1b7_2722_0a95_u64.wrapping_mul(multiplier_inverse)),
            );
        }
        let key = u64::MAX.wrapping_mul(multiplier_inverse);
        let mut values = HashMap::<u64, &'static str, BuildHasherDefault<HandleHasher>>::default();
        assert_eq!(values.insert(key, "maximum digest"), None);
        assert_eq!(values.get(&key), Some(&"maximum digest"));
        assert_eq!(values.remove(&key), Some("maximum digest"));
    }

    #[test]
    fn dec10_handle_hash_maps_accept_boundary_keys_and_empty_hash_streams() {
        let mut values = HashMap::<u32, &'static str, BuildHasherDefault<HandleHasher>>::default();
        assert_eq!(values.insert(0, "zero"), None);
        assert_eq!(values.insert(u32::MAX, "maximum"), None);
        assert_eq!(values.get(&0), Some(&"zero"));
        assert_eq!(values.get(&u32::MAX), Some(&"maximum"));
        let mut empty = HashMap::<(), &'static str, BuildHasherDefault<HandleHasher>>::default();
        assert_eq!(empty.insert((), "empty"), None);
        assert_eq!(empty.remove(&()), Some("empty"));
    }

    #[test]
    fn byte_stream_hashing_preserves_order_across_write_boundaries() {
        let bytes = [1, 0, 128, 255, 42];
        let mut whole = HandleHasher::default();
        whole.write(&bytes);
        let mut partitioned = HandleHasher::default();
        partitioned.write(&bytes[..2]);
        partitioned.write(&[]);
        partitioned.write(&bytes[2..]);
        let mut scalar = HandleHasher::default();
        for byte in bytes {
            scalar.write_u64(u64::from(byte));
        }
        let mut reversed = HandleHasher::default();
        for byte in bytes.into_iter().rev() {
            reversed.write(&[byte]);
        }
        assert_eq!(whole.finish(), partitioned.finish());
        assert_eq!(whole.finish(), scalar.finish());
        assert_ne!(whole.finish(), reversed.finish());
    }
}
