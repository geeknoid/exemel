//! CPU-only drivers for existing signature fixtures and benchmarks, not library API.
#![expect(
    dead_code,
    reason = "shared test and benchmark fixtures use different subsets"
)]

use exemel::dom::{Navigator, NavigatorExt, NodeHandle};
use exemel::dsig::{
    self, CryptoRequest, ManifestVerification, SignatureStep, SigningOptions, TransformBudget,
    Verification,
};
use exemel::{Error, Position, Result};

pub(crate) const DSIG_NS: &str = "http://www.w3.org/2000/09/xmldsig#";
pub(crate) const EXC_C14N_NS: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";
pub(crate) const TRANSFORM_ENVELOPED: &str =
    "http://www.w3.org/2000/09/xmldsig#enveloped-signature";
pub(crate) const TRANSFORM_XPATH: &str = "http://www.w3.org/TR/1999/REC-xpath-19991116";
pub(crate) const TRANSFORM_XSLT: &str = "http://www.w3.org/TR/1999/REC-xslt-19991116";
pub(crate) const TRANSFORM_BASE64: &str = "http://www.w3.org/2000/09/xmldsig#base64";

pub(crate) trait CryptoProvider {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>>;
    fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool;
    /// Verify a signature that `ds:HMACOutputLength` can truncate to `bits`. A provider without
    /// truncation support reports every truncated signature as invalid.
    fn verify_truncated(
        &self,
        algorithm: &str,
        data: &[u8],
        signature: &[u8],
        bits: Option<u32>,
    ) -> bool {
        bits.is_none() && self.verify(algorithm, data, signature)
    }
    fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>>;
}

fn failure(message: &str) -> Error {
    Error::well_formedness(Position::START).with_context(message.to_owned())
}

pub(crate) fn drive<T>(
    mut step: SignatureStep<'_, T>,
    crypto: &(impl CryptoProvider + ?Sized),
) -> Result<T> {
    loop {
        step = match step {
            SignatureStep::Complete(value) => return Ok(value),
            SignatureStep::Crypto(CryptoRequest::Digest(request)) => {
                match crypto.digest(request.algorithm(), request.data()) {
                    Some(value) => request.provide(value)?,
                    None => request.fail(failure(
                        "crypto provider does not implement the DigestMethod",
                    ))?,
                }
            }
            SignatureStep::Crypto(CryptoRequest::Sign(request)) => {
                match crypto.sign(request.algorithm(), request.data()) {
                    Some(value) => request.provide(value)?,
                    None => request.fail(failure(
                        "crypto provider could not sign (unsupported SignatureMethod?)",
                    ))?,
                }
            }
            SignatureStep::Crypto(CryptoRequest::Verify(request)) => {
                let valid = crypto.verify_truncated(
                    request.algorithm(),
                    request.data(),
                    request.signature(),
                    request.hmac_output_length(),
                );
                request.provide(valid)?
            }
            SignatureStep::Crypto(
                CryptoRequest::DigestStart(_)
                | CryptoRequest::DigestUpdate(_)
                | CryptoRequest::DigestFinish(_),
            ) => {
                return Err(failure(
                    "collected navigator fixture received an incremental digest request",
                ));
            }
        };
    }
}

pub(crate) fn sign(
    doc: &(impl Navigator + ?Sized),
    options: &SigningOptions,
    crypto: &(impl CryptoProvider + ?Sized),
) -> Result<String> {
    Ok(drive(dsig::sign(doc, options.clone())?, crypto)?.to_xml())
}

pub(crate) fn verify(
    doc: &(impl Navigator + ?Sized),
    signature: NodeHandle,
    crypto: &(impl CryptoProvider + ?Sized),
) -> Result<Verification> {
    drive(dsig::verify(doc.node(signature)?)?, crypto)
}

pub(crate) fn verify_with_options(
    doc: &(impl Navigator + ?Sized),
    signature: NodeHandle,
    crypto: &(impl CryptoProvider + ?Sized),
    budget: TransformBudget,
) -> Result<Verification> {
    drive(
        dsig::verify_with_options(
            doc.node(signature)?,
            &dsig::VerificationOptions::default().with_transform_budget(budget),
        )?,
        crypto,
    )
}

pub(crate) fn verify_first(
    doc: &(impl Navigator + ?Sized),
    crypto: &(impl CryptoProvider + ?Sized),
) -> Result<Verification> {
    drive(dsig::verify_first(doc)?, crypto)
}

pub(crate) fn verify_first_with_options(
    doc: &(impl Navigator + ?Sized),
    crypto: &(impl CryptoProvider + ?Sized),
    budget: TransformBudget,
) -> Result<Verification> {
    drive(
        dsig::verify_first_with_options(
            doc,
            &dsig::VerificationOptions::default().with_transform_budget(budget),
        )?,
        crypto,
    )
}

pub(crate) fn verify_first_with_xslt(
    doc: &(impl Navigator + ?Sized),
    crypto: &(impl CryptoProvider + ?Sized),
    budget: TransformBudget,
) -> Result<Verification> {
    drive(
        dsig::verify_first_with_options(
            doc,
            &dsig::VerificationOptions::new()
                .with_transform_budget(budget)
                .with_xslt_transforms(true),
        )?,
        crypto,
    )
}

pub(crate) fn verify_all(
    doc: &(impl Navigator + ?Sized),
    crypto: &(impl CryptoProvider + ?Sized),
) -> Result<Vec<Verification>> {
    drive(dsig::verify_all(doc)?, crypto)
}

pub(crate) fn verify_all_with_options(
    doc: &(impl Navigator + ?Sized),
    crypto: &(impl CryptoProvider + ?Sized),
    budget: TransformBudget,
) -> Result<Vec<Verification>> {
    drive(
        dsig::verify_all_with_options(
            doc,
            &dsig::VerificationOptions::default().with_transform_budget(budget),
        )?,
        crypto,
    )
}

pub(crate) trait VerifyManifestWithCrypto {
    fn verify_manifest_with_crypto(
        &self,
        doc: &(impl Navigator + ?Sized),
        manifest: NodeHandle,
        crypto: &(impl CryptoProvider + ?Sized),
    ) -> Result<ManifestVerification>;

    fn verify_manifest_with_crypto_and_budget(
        &self,
        doc: &(impl Navigator + ?Sized),
        manifest: NodeHandle,
        crypto: &(impl CryptoProvider + ?Sized),
        budget: TransformBudget,
    ) -> Result<ManifestVerification>;
}

impl VerifyManifestWithCrypto for Verification {
    fn verify_manifest_with_crypto(
        &self,
        doc: &(impl Navigator + ?Sized),
        manifest: NodeHandle,
        crypto: &(impl CryptoProvider + ?Sized),
    ) -> Result<ManifestVerification> {
        drive(self.verify_manifest(doc.node(manifest)?)?, crypto)
    }

    fn verify_manifest_with_crypto_and_budget(
        &self,
        doc: &(impl Navigator + ?Sized),
        manifest: NodeHandle,
        crypto: &(impl CryptoProvider + ?Sized),
        budget: TransformBudget,
    ) -> Result<ManifestVerification> {
        drive(
            self.verify_manifest_with_options(
                doc.node(manifest)?,
                &dsig::VerificationOptions::default().with_transform_budget(budget),
            )?,
            crypto,
        )
    }
}
