use alloc::sync::Arc;
use core::cmp::Ordering;
use core::str;

// Leave the Arc pointer niche free by fitting the inline payload in its metadata word.
const INLINE_CAPACITY: usize = size_of::<usize>() - 1;

#[derive(Clone, Debug)]
pub(in crate::xsd::validate::stream) enum TupleValue {
    Shared(Arc<str>),
    Inline {
        bytes: [u8; INLINE_CAPACITY],
        len: u8,
    },
}

impl From<&str> for TupleValue {
    fn from(value: &str) -> Self {
        if value.len() <= INLINE_CAPACITY {
            let mut bytes = [0; INLINE_CAPACITY];
            bytes[..value.len()].copy_from_slice(value.as_bytes());
            Self::Inline {
                bytes,
                len: u8::try_from(value.len()).expect("inline length fits in a byte"),
            }
        } else {
            Self::Shared(Arc::from(value))
        }
    }
}

impl TupleValue {
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Shared(value) => value.as_bytes(),
            Self::Inline { bytes, len } => &bytes[..usize::from(*len)],
        }
    }
}

impl AsRef<str> for TupleValue {
    fn as_ref(&self) -> &str {
        match self {
            Self::Shared(value) => value,
            Self::Inline { .. } => {
                str::from_utf8(self.as_bytes()).expect("inline bytes copied from a str")
            }
        }
    }
}

impl PartialEq for TupleValue {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for TupleValue {}

impl PartialOrd for TupleValue {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TupleValue {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::TupleValue;

    #[test]
    fn inline_and_shared_values_keep_utf8_and_string_ordering() {
        let inputs = [
            "", "a", "a\0", "abcdefg", "abcdefgh", "abcdeé", "abcdefé", "ééé", "😀abc", "😀abcd",
            "zzzzzzzz",
        ];
        for left in inputs {
            let value = TupleValue::from(left);
            assert_eq!(value.as_ref(), left);
            for right in inputs {
                let other = TupleValue::from(right);
                assert_eq!(value.cmp(&other), left.cmp(right), "{left:?}, {right:?}");
                assert_eq!(
                    value.partial_cmp(&other),
                    Some(left.cmp(right)),
                    "{left:?}, {right:?}"
                );
                assert_eq!(value == other, left == right, "{left:?}, {right:?}");
            }
        }
    }

    #[test]
    fn long_values_share_owned_storage_when_cloned() {
        let value = TupleValue::from("a value longer than seven bytes");
        let cloned = value.clone();
        assert_eq!(value.as_ref().as_ptr(), cloned.as_ref().as_ptr());
        drop(value);
        assert_eq!(cloned.as_ref(), "a value longer than seven bytes");
    }

    #[test]
    fn inline_capacity_boundary_uses_zero_padded_inline_representation() {
        let exact = "a".repeat(super::INLINE_CAPACITY);
        let value = TupleValue::from(exact.as_str());
        assert!(
            matches!(value, TupleValue::Inline { len, .. } if usize::from(len) == super::INLINE_CAPACITY)
        );

        let short = TupleValue::from("a");
        let mut expected = [0; super::INLINE_CAPACITY];
        expected[0] = b'a';
        assert!(matches!(
            short,
            TupleValue::Inline { len: 1, bytes } if bytes == expected
        ));
    }
}
