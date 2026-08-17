use alloc::vec::Vec;

/// A DSA public key, as a `ds:DSAKeyValue` element (section 4.4.2.1).
///
/// Each field holds the raw big-endian bytes of a `CryptoBinary` value.
/// The schema makes these parts optional:
///
/// - The `p` and `q` pair.
/// - The `g` value.
/// - The `seed` and `pgen_counter` pair.
///
/// The context can supply the parameters.
/// The generation parameters are necessary only when the key generation must be reproducible.
/// A builder can hold a pair that is not complete.
/// Signing rejects such a pair before it requests cryptography.
///
/// # Examples
///
/// ```
/// use exemel::dsig::{DsaKeyValue, KeyInfo, KeyValue};
///
/// let key = DsaKeyValue::new([0x05]).with_p([0x17]).with_q([0x0b]).with_g([0x02]);
/// assert_eq!(key.y(), [0x05]);
/// assert_eq!(key.p(), Some(&[0x17][..]));
/// assert_eq!(key.seed(), None);
/// let mut key_info = KeyInfo::new();
/// key_info.push_key_value(KeyValue::Dsa(key));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct DsaKeyValue {
    /// The prime modulus `P`.
    p: Option<Vec<u8>>,
    /// The subprime `Q`.
    q: Option<Vec<u8>>,
    /// The generator `G`.
    g: Option<Vec<u8>>,
    /// The public value `Y`.
    y: Vec<u8>,
    /// The optional `J` value.
    j: Option<Vec<u8>>,
    /// The seed used to generate the domain parameters.
    seed: Option<Vec<u8>>,
    /// The counter used to generate the domain parameters.
    pgen_counter: Option<Vec<u8>>,
}

impl DsaKeyValue {
    /// Creates a DSA key with its necessary public value `Y` and no optional parameters.
    #[must_use]
    pub fn new(y: impl Into<Vec<u8>>) -> Self {
        Self {
            y: y.into(),
            ..Self::default()
        }
    }

    /// Returns the prime modulus `P`, if it is present.
    #[must_use]
    pub fn p(&self) -> Option<&[u8]> {
        self.p.as_deref()
    }

    /// Returns the subprime `Q`, if it is present.
    #[must_use]
    pub fn q(&self) -> Option<&[u8]> {
        self.q.as_deref()
    }

    /// Returns the generator `G`, if it is present.
    #[must_use]
    pub fn g(&self) -> Option<&[u8]> {
        self.g.as_deref()
    }

    /// Returns the public value `Y`.
    #[must_use]
    pub fn y(&self) -> &[u8] {
        &self.y
    }

    /// Returns the `J` value, if it is present.
    #[must_use]
    pub fn j(&self) -> Option<&[u8]> {
        self.j.as_deref()
    }

    /// Returns the generation seed, if it is present.
    #[must_use]
    pub fn seed(&self) -> Option<&[u8]> {
        self.seed.as_deref()
    }

    /// Returns the generation counter, if it is present.
    #[must_use]
    pub fn pgen_counter(&self) -> Option<&[u8]> {
        self.pgen_counter.as_deref()
    }

    /// Sets the prime modulus `P`.
    #[must_use]
    pub fn with_p(mut self, p: impl Into<Vec<u8>>) -> Self {
        self.p = Some(p.into());
        self
    }

    /// Sets the subprime `Q`.
    #[must_use]
    pub fn with_q(mut self, q: impl Into<Vec<u8>>) -> Self {
        self.q = Some(q.into());
        self
    }

    /// Sets the generator `G`.
    #[must_use]
    pub fn with_g(mut self, g: impl Into<Vec<u8>>) -> Self {
        self.g = Some(g.into());
        self
    }

    /// Sets the `J` value.
    #[must_use]
    pub fn with_j(mut self, j: impl Into<Vec<u8>>) -> Self {
        self.j = Some(j.into());
        self
    }

    /// Sets the generation seed.
    #[must_use]
    pub fn with_seed(mut self, seed: impl Into<Vec<u8>>) -> Self {
        self.seed = Some(seed.into());
        self
    }

    /// Sets the generation counter.
    #[must_use]
    pub fn with_pgen_counter(mut self, pgen_counter: impl Into<Vec<u8>>) -> Self {
        self.pgen_counter = Some(pgen_counter.into());
        self
    }
}
