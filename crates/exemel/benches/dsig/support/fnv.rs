use super::dsig_crypto::CryptoProvider;

/// A deterministic, non-cryptographic stand-in for a digest and signature algorithm.
///
/// XML-DSig's cost splits into XML work (dereferencing references, applying transforms,
/// canonicalizing, base64-encoding) and cryptographic work. Only the first is exemel's to
/// optimize, so the second is replaced with FNV-1a: the measurement then moves when the XML path
/// changes and stays put when somebody swaps their crypto library.
pub(crate) struct Fnv;

pub(crate) fn fnv1a(data: &[u8]) -> Vec<u8> {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h.to_be_bytes().to_vec()
}

impl CryptoProvider for Fnv {
    fn digest(&self, _algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        Some(fnv1a(data))
    }

    fn sign(&self, _algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        Some(fnv1a(data))
    }

    fn verify(&self, _algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        fnv1a(data) == signature
    }
}
