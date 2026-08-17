//! Test-only XMLDSIG crypto adapters, using `RustCrypto` hashes and ibig arithmetic.
#![expect(dead_code, clippy::unwrap_used, reason = "shared test crypto adapters")]

use crate::dsig_crypto::CryptoProvider;
use core::str;
use exemel::dsig::{DigestMethod, SignatureMethod};
use hmac::{Hmac, Mac as _};
use ibig::{UBig, modular::ModuloRing};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;

pub(crate) const DIGEST_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
pub(crate) const DIGEST_SHA256: &str = DigestMethod::Sha256.as_str();
pub(crate) const SIGNATURE_HMAC_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#hmac-sha1";
pub(crate) const SIGNATURE_HMAC_SHA256: &str = "http://www.w3.org/2001/04/xmldsig-more#hmac-sha256";
pub(crate) const SIGNATURE_RSA_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#rsa-sha1";
pub(crate) const SIGNATURE_RSA_SHA256: &str = SignatureMethod::RsaSha256.as_str();
pub(crate) const SIGNATURE_DSA_SHA1: &str = "http://www.w3.org/2000/09/xmldsig#dsa-sha1";

const DIGEST_INFO_SHA1: &[u8] = &[
    0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14,
];
const DIGEST_INFO_SHA256: &[u8] = &[
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

pub(crate) fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key).unwrap();
    mac.update(data);
    mac.finalize().into_bytes().into()
}

fn padded(value: &UBig, len: usize) -> Option<Vec<u8>> {
    let bytes = value.to_be_bytes();
    let padding = len.checked_sub(bytes.len())?;
    let mut result = vec![0; padding];
    result.extend_from_slice(&bytes);
    Some(result)
}

fn encoded_digest(len: usize, prefix: &[u8], digest: &[u8]) -> Vec<u8> {
    let mut result = vec![0, 1];
    result.resize(len - prefix.len() - digest.len() - 1, 0xff);
    result.push(0);
    result.extend_from_slice(prefix);
    result.extend_from_slice(digest);
    result
}

#[derive(Clone, Debug)]
pub(crate) struct RsaPublicKey {
    n: UBig,
    e: UBig,
}

impl RsaPublicKey {
    pub(crate) fn from_be_bytes(modulus: &[u8], exponent: &[u8]) -> Option<Self> {
        let n = UBig::from_be_bytes(modulus);
        let e = UBig::from_be_bytes(exponent);
        (n > UBig::from(1u8) && e > UBig::from(0u8)).then_some(Self { n, e })
    }

    fn verify(&self, prefix: &[u8], digest: &[u8], signature: &[u8]) -> bool {
        let len = self.n.bit_len().div_ceil(8);
        let s = UBig::from_be_bytes(signature);
        if signature.len() != len || len < prefix.len() + digest.len() + 11 || s >= self.n {
            return false;
        }
        let ring = ModuloRing::new(&self.n);
        padded(&ring.from(s).pow(&self.e).residue(), len)
            .is_some_and(|actual| actual == encoded_digest(len, prefix, digest))
    }

    pub(crate) fn verify_sha1(&self, data: &[u8], signature: &[u8]) -> bool {
        self.verify(DIGEST_INFO_SHA1, &Sha1::digest(data), signature)
    }

    pub(crate) fn verify_sha256(&self, data: &[u8], signature: &[u8]) -> bool {
        self.verify(DIGEST_INFO_SHA256, &sha256(data), signature)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct DsaPublicKey {
    p: UBig,
    q: UBig,
    g: UBig,
    y: UBig,
}

impl DsaPublicKey {
    pub(crate) fn from_be_bytes(p: &[u8], q: &[u8], g: &[u8], y: &[u8]) -> Option<Self> {
        let p = UBig::from_be_bytes(p);
        let q = UBig::from_be_bytes(q);
        let g = UBig::from_be_bytes(g);
        let y = UBig::from_be_bytes(y);
        (p > UBig::from(1u8) && q > UBig::from(2u8) && g > UBig::from(0u8) && y > UBig::from(0u8))
            .then_some(Self { p, q, g, y })
    }

    pub(crate) fn verify_sha1(&self, data: &[u8], signature: &[u8]) -> bool {
        if signature.len() != 40 {
            return false;
        }
        let r = UBig::from_be_bytes(&signature[..20]);
        let s = UBig::from_be_bytes(&signature[20..]);
        if r == UBig::from(0u8) || r >= self.q || s == UBig::from(0u8) || s >= self.q {
            return false;
        }
        let q_ring = ModuloRing::new(&self.q);
        let Some(w) = q_ring.from(s).inverse() else {
            return false;
        };
        let u1 = (q_ring.from(UBig::from_be_bytes(&Sha1::digest(data))) * &w).residue();
        let u2 = (q_ring.from(&r) * &w).residue();
        let p_ring = ModuloRing::new(&self.p);
        (p_ring.from(&self.g).pow(&u1) * p_ring.from(&self.y).pow(&u2)).residue() % &self.q == r
    }
}

#[derive(Clone, Debug)]
pub(crate) struct X509CertInfo {
    pub(crate) serial_decimal: String,
    pub(crate) subject_cn: Option<String>,
    pub(crate) ski: Option<Vec<u8>>,
    pub(crate) dsa_key: Option<DsaPublicKey>,
}

fn read_der_tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first_len, rest) = rest.split_first()?;
    let (len, rest) = if first_len & 0x80 == 0 {
        (usize::from(first_len), rest)
    } else {
        let num_bytes = usize::from(first_len & 0x7f);
        if num_bytes == 0 || num_bytes > 4 || rest.len() < num_bytes {
            return None;
        }
        let len = rest[..num_bytes]
            .iter()
            .fold(0usize, |len, &byte| (len << 8) | usize::from(byte));
        (len, &rest[num_bytes..])
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

fn der_integer_bytes(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let (tag, body, rest) = read_der_tlv(input)?;
    (tag == 0x02 && !body.is_empty()).then(|| (body.strip_prefix(&[0x00]).unwrap_or(body), rest))
}

// Reads only the certificate fields needed to select the fixed Merlin fixture keys.
// This does not validate certificates or establish trust in their subjects.
#[expect(clippy::too_many_lines, reason = "single fixture-only DER field walk")]
pub(crate) fn parse_x509_der(der: &[u8]) -> Option<X509CertInfo> {
    const OID_CN: &[u8] = &[0x55, 0x04, 0x03];
    const OID_DSA: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x38, 0x04, 0x01];
    const OID_SKI: &[u8] = &[0x55, 0x1d, 0x0e];

    let (0x30, cert, _) = read_der_tlv(der)? else {
        return None;
    };
    let (0x30, mut tbs, _) = read_der_tlv(cert)? else {
        return None;
    };
    if tbs.first() == Some(&0xa0) {
        tbs = read_der_tlv(tbs)?.2;
    }
    let (serial, tbs) = der_integer_bytes(tbs)?;
    let serial_decimal = UBig::from_be_bytes(serial).to_string();
    let (_, _, tbs) = read_der_tlv(tbs)?; // signature algorithm
    let (_, _, tbs) = read_der_tlv(tbs)?; // issuer
    let (_, _, tbs) = read_der_tlv(tbs)?; // validity
    let (0x30, mut subject, tbs) = read_der_tlv(tbs)? else {
        return None;
    };
    let mut subject_cn = None;
    while !subject.is_empty() {
        let (0x31, mut rdn, rest) = read_der_tlv(subject)? else {
            return None;
        };
        subject = rest;
        while !rdn.is_empty() {
            let (0x30, attr, rest) = read_der_tlv(rdn)? else {
                return None;
            };
            rdn = rest;
            let (0x06, oid, value) = read_der_tlv(attr)? else {
                return None;
            };
            if oid == OID_CN {
                subject_cn = str::from_utf8(read_der_tlv(value)?.1)
                    .ok()
                    .map(ToOwned::to_owned);
            }
        }
    }
    let (0x30, spki, mut rest) = read_der_tlv(tbs)? else {
        return None;
    };
    let (0x30, alg, bits) = read_der_tlv(spki)? else {
        return None;
    };
    let (0x06, oid, params) = read_der_tlv(alg)? else {
        return None;
    };
    let dsa_key = if oid == OID_DSA {
        let (0x30, params, _) = read_der_tlv(params)? else {
            return None;
        };
        let (p, params) = der_integer_bytes(params)?;
        let (q, params) = der_integer_bytes(params)?;
        let (g, _) = der_integer_bytes(params)?;
        let (0x03, bits, _) = read_der_tlv(bits)? else {
            return None;
        };
        let (y, _) = der_integer_bytes(bits.strip_prefix(&[0])?)?;
        DsaPublicKey::from_be_bytes(p, q, g, y)
    } else {
        None
    };
    let mut subject_key_identifier = None;
    while !rest.is_empty() {
        let (tag, body, next) = read_der_tlv(rest)?;
        rest = next;
        if tag != 0xa3 {
            continue;
        }
        let (0x30, mut extensions, _) = read_der_tlv(body)? else {
            return None;
        };
        while !extensions.is_empty() {
            let (0x30, ext, next) = read_der_tlv(extensions)? else {
                return None;
            };
            extensions = next;
            let (0x06, oid, value) = read_der_tlv(ext)? else {
                return None;
            };
            if oid == OID_SKI {
                let (tag, body, rest) = read_der_tlv(value)?;
                let (tag, body, _) = if tag == 0x01 {
                    read_der_tlv(rest)?
                } else {
                    (tag, body, rest)
                };
                if tag == 0x04
                    && let Some((0x04, value, _)) = read_der_tlv(body)
                {
                    subject_key_identifier = Some(value.to_vec());
                }
            }
        }
    }
    Some(X509CertInfo {
        serial_decimal,
        subject_cn,
        ski: subject_key_identifier,
        dsa_key,
    })
}

// Disposable 1024-bit test key, never used outside this test suite.
const TEST_RSA_MODULUS_HEX: &str = "\
b4549e1d3e142481ea7de4ea92395bd84fb82ad3e70649fb324146a6056016b1\
ae9f02782ba939a8f20e4e401af848f8bcf3ba46ca37ee2ad795b27688c14ee3\
f54c80137d9c94224d8a9f6a5c50ebf655b1ec106a399fb648f0f141a90e6742\
0cae9f26cdc0cf3ae3a7e9a8b6bc3fdf6ed14a574c48c8a73f886c9a02e1d749";
const TEST_RSA_PRIVATE_HEX: &str = "\
95405bc5543613a93b4d8b83e2167b3fe36b48772e04f48265abc52f6fcf81b8\
fa103d58fcba09311d765da98d28e62c8927288ba29efc0e95741ecb2090ee1b\
3670c1e1184e654ae2ddf51148109d253ec5fd8c903a56227ea0e539e14201bc\
13f591a6e4e8958192e74cd1da65d4683ba1d4887e9888a6a9255888707bc421";

pub(crate) struct RsaSha256Crypto {
    public: RsaPublicKey,
    private_exponent: UBig,
}

impl RsaSha256Crypto {
    pub(crate) fn test_keypair() -> Self {
        Self {
            public: RsaPublicKey {
                n: UBig::from_str_radix(TEST_RSA_MODULUS_HEX, 16).unwrap(),
                e: UBig::from(65_537u32),
            },
            private_exponent: UBig::from_str_radix(TEST_RSA_PRIVATE_HEX, 16).unwrap(),
        }
    }

    pub(crate) fn public_key(&self) -> &RsaPublicKey {
        &self.public
    }
}

impl CryptoProvider for RsaSha256Crypto {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == DIGEST_SHA256).then(|| sha256(data).to_vec())
    }

    fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == SIGNATURE_RSA_SHA256).then(|| {
            let len = self.public.n.bit_len().div_ceil(8);
            let encoded = encoded_digest(len, DIGEST_INFO_SHA256, &sha256(data));
            let ring = ModuloRing::new(&self.public.n);
            padded(
                &ring
                    .from(UBig::from_be_bytes(&encoded))
                    .pow(&self.private_exponent)
                    .residue(),
                len,
            )
            .unwrap()
        })
    }

    fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        algorithm == SIGNATURE_RSA_SHA256 && self.public.verify_sha256(data, signature)
    }
}

pub(crate) struct HmacSha256Crypto {
    key: &'static [u8],
}

impl HmacSha256Crypto {
    pub(crate) const fn new(key: &'static [u8]) -> Self {
        Self { key }
    }
}

impl CryptoProvider for HmacSha256Crypto {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == DIGEST_SHA256).then(|| sha256(data).to_vec())
    }

    fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == SIGNATURE_HMAC_SHA256).then(|| hmac_sha256(self.key, data).to_vec())
    }

    fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        self.verify_truncated(algorithm, data, signature, None)
    }

    fn verify_truncated(
        &self,
        algorithm: &str,
        data: &[u8],
        signature: &[u8],
        bits: Option<u32>,
    ) -> bool {
        if algorithm != SIGNATURE_HMAC_SHA256 {
            return false;
        }
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(self.key).unwrap();
        mac.update(data);
        match bits {
            None => mac.verify_slice(signature).is_ok(),
            Some(bits) => {
                bits > 0
                    && bits.is_multiple_of(8)
                    && usize::try_from(bits).is_ok_and(|bits| bits == signature.len() * 8)
                    && mac.verify_truncated_left(signature).is_ok()
            }
        }
    }
}
