use crate::Result;
use crate::dsig::{
    DigestFinishRequest, DigestRequest, DigestStartRequest, DigestUpdateRequest, SignRequest,
    SignatureStep, VerifyRequest,
};
use alloc::boxed::Box;

/// A cryptographic request that your code must answer before an operation can continue.
///
/// Exemel does not compute digests or signatures, and it does not choose keys.
/// A signing or verification operation stops at each cryptographic step and returns one of
/// these requests inside [`SignatureStep::Crypto`].
/// Your code does the work with its own cryptography, then answers the request.
///
/// You can do one of three things with a request:
///
/// - Call `provide`: It gives the result and returns the next [`SignatureStep`] of the operation.
/// - Call `fail`: It stops the operation and returns your error unchanged.
/// - Drop the request: This stops (cancels) the operation and releases its borrow of the document.
///
/// Before you answer, apply your application's policy for algorithms and keys.
/// The `KeyInfo` in a document does not make a key trusted.
/// Use vetted cryptography, and compare signatures and message authentication codes (MACs) in
/// constant time.
/// If a signature or MAC does not match, answer the `Verify` request with `false`.
/// Use `fail` only for an operational failure, for example a key service that is not available.
///
/// The `DigestStart`, `DigestUpdate`, and `DigestFinish` requests make an incremental digest.
/// A digest context is your hash state for one reference, and an ID identifies it.
/// IDs are unique only in one operation.
/// Your code owns the contexts and must release them when the operation completes, fails, or
/// stops early.
///
/// # Examples
///
/// Refuse an algorithm that your policy does not allow.
/// The operation returns the error that you give to `fail`:
///
/// ```
/// # use sha1::{Digest, Sha1};
/// # const SHA1: &str = "http://www.w3.org/2000/09/xmldsig#sha1";
/// use exemel::dom::Document;
/// use exemel::dsig::{self, CryptoRequest, DigestMethod, SignReference, SignatureMethod};
/// use exemel::dsig::{CanonicalizationMethod, SignatureStep, SigningOptions};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::{Error, Position};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let doc = Document::parse(StringEventReader::from_str("<order Id=\"o1\">12</order>"))?;
/// let options = SigningOptions::new(CanonicalizationMethod::Exclusive, SignatureMethod::RsaSha256)
///     .with_references(vec![SignReference::new("#o1", DigestMethod::from_uri(SHA1))]);
/// let refused = Error::unsupported_feature(Position::START).with_context("RSA is not allowed");
/// let mut step = dsig::sign(&doc, options)?;
/// let result = loop {
///     step = match step {
///         SignatureStep::Crypto(CryptoRequest::Digest(request)) if request.algorithm() == SHA1 => {
///             let digest = Sha1::digest(request.data()).to_vec();
///             request.provide(digest)?
///         }
///         SignatureStep::Crypto(CryptoRequest::Sign(request)) => break request.fail(refused.clone()),
///         SignatureStep::Crypto(_) => return Err("unexpected request".into()),
///         SignatureStep::Complete(_) => return Err("signing cannot complete".into()),
///     };
/// };
/// assert_eq!(result.err(), Some(refused));
/// # Ok(())
/// # }
/// ```
///
/// The [complete caller example](crate::dsig#complete-caller-example) answers all six kinds of
/// request.
#[derive(Debug)]
#[must_use = "answer this request to resume the operation"]
pub enum CryptoRequest<'a, T> {
    /// Hash the complete data. Answer with the digest bytes.
    Digest(DigestRequest<'a, T>),
    /// Sign the canonical `SignedInfo` bytes. Answer with the signature bytes.
    Sign(SignRequest<'a, T>),
    /// Check the signature over the canonical `SignedInfo` bytes. Answer `true` or `false`.
    Verify(VerifyRequest<'a, T>),
    /// Create a digest context for an incremental digest. Answer with `()`.
    DigestStart(DigestStartRequest<'a, T>),
    /// Add the next bytes to a digest context. Answer with `()`.
    DigestUpdate(DigestUpdateRequest<'a, T>),
    /// Finish a digest context and release it. Answer with the digest bytes.
    DigestFinish(DigestFinishRequest<'a, T>),
}

impl<'a, T: 'a> CryptoRequest<'a, T> {
    pub(super) fn on_failure(self, handler: impl FnOnce(&crate::Error) + Send + 'a) -> Self {
        match self {
            Self::Digest(request) => Self::Digest(request.on_failure(handler)),
            Self::Sign(request) => Self::Sign(request.on_failure(handler)),
            Self::Verify(request) => Self::Verify(request.on_failure(handler)),
            Self::DigestStart(request) => Self::DigestStart(request.on_failure(handler)),
            Self::DigestUpdate(request) => Self::DigestUpdate(request.on_failure(handler)),
            Self::DigestFinish(request) => Self::DigestFinish(request.on_failure(handler)),
        }
    }

    pub(crate) fn map<U: 'a>(
        self,
        map: impl FnOnce(T) -> Result<SignatureStep<'a, U>> + Send + 'a,
    ) -> CryptoRequest<'a, U> {
        match self {
            Self::Digest(request) => CryptoRequest::Digest(request.map(map)),
            Self::Sign(request) => CryptoRequest::Sign(request.map(map)),
            Self::Verify(request) => CryptoRequest::Verify(request.map(map)),
            Self::DigestStart(request) => CryptoRequest::DigestStart(request.map(map)),
            Self::DigestUpdate(request) => CryptoRequest::DigestUpdate(request.map(map)),
            Self::DigestFinish(request) => CryptoRequest::DigestFinish(request.map(map)),
        }
    }
}

/// The rest of an operation after a request, which consumes its own allocation so that it can
/// hand that allocation to the next request.
pub(crate) trait Resume<'a, R, T>: Send {
    /// Continue the operation with `response`.
    fn resume(self: Box<Self>, response: R) -> Result<SignatureStep<'a, T>>;
}

/// The rest of an operation after a request.
pub(crate) enum Continuation<'a, R, T> {
    Once(Box<dyn FnOnce(R) -> Result<SignatureStep<'a, T>> + Send + 'a>),
    Resume(Box<dyn Resume<'a, R, T> + 'a>),
}

impl<'a, R, T> Continuation<'a, R, T> {
    pub(crate) fn resume(self, response: R) -> Result<SignatureStep<'a, T>> {
        match self {
            Self::Once(continuation) => continuation(response),
            Self::Resume(continuation) => continuation.resume(response),
        }
    }
}

macro_rules! request {
    ($(#[$meta:meta])* $name:ident, $response:ty, { $($(#[$field_meta:meta])* $field:ident: $ty:ty => $borrow:ty),* $(,)? }) => {
        $(#[$meta])*
        #[must_use = "answer this request to resume the operation"]
        pub struct $name<'a, T> {
            $($field: $ty,)*
            continuation: crate::dsig::crypto_request::Continuation<'a, $response, T>,
            failure: Option<alloc::boxed::Box<dyn FnOnce(&crate::Error) + Send + 'a>>,
        }

        impl<T> core::fmt::Debug for $name<'_, T> {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }

        impl<'a, T> $name<'a, T> {
            pub(super) fn on_failure(mut self, handler: impl FnOnce(&crate::Error) + Send + 'a) -> Self {
                self.failure = Some(alloc::boxed::Box::new(handler));
                self
            }

            pub(crate) fn new(
                $($field: $ty,)*
                continuation: alloc::boxed::Box<dyn FnOnce($response) -> crate::Result<crate::dsig::SignatureStep<'a, T>> + Send + 'a>,
            ) -> Self {
                let continuation = crate::dsig::crypto_request::Continuation::Once(continuation);
                Self { $($field,)* continuation, failure: None }
            }

            $(
                $(#[$field_meta])*
                #[must_use]
                pub fn $field(&self) -> $borrow { request!(@borrow self, $field) }
            )*

            /// Gives the result to the operation and runs it until its next request or its end.
            ///
            /// This method consumes the request, so you can answer it only once.
            ///
            /// # Errors
            ///
            /// Returns an error when the operation fails after it gets the answer.
            pub fn provide(self, response: $response) -> crate::Result<crate::dsig::SignatureStep<'a, T>> {
                self.continuation.resume(response)
            }

            /// Stops the operation and returns your error.
            ///
            /// Use this method for an operational failure, such as a key service that is not
            /// available.
            /// Do not use it for a signature that does not match.
            ///
            /// # Errors
            ///
            /// Always returns `error` unchanged.
            pub fn fail(self, error: crate::Error) -> crate::Result<crate::dsig::SignatureStep<'a, T>> {
                if let Some(failure) = self.failure {
                    failure(&error);
                }
                Err(error)
            }

            pub(crate) fn map<U: 'a>(
                self,
                map: impl FnOnce(T) -> crate::Result<crate::dsig::SignatureStep<'a, U>> + Send + 'a,
            ) -> $name<'a, U>
            where T: 'a,
            {
                let Self { $($field,)* continuation, failure } = self;
                let mut mapped = $name::new($($field,)* alloc::boxed::Box::new(move |response| continuation.resume(response)?.try_map(map)));
                mapped.failure = failure;
                mapped
            }
        }
    };
    (@borrow $self:ident, id) => { $self.id };
    (@borrow $self:ident, hmac_output_length) => { $self.hmac_output_length };
    (@borrow $self:ident, $field:ident) => { &$self.$field };
}

pub(crate) use request;

#[cfg(test)]
mod tests {
    #![expect(clippy::panic, clippy::unwrap_used, reason = "test assertions")]

    use super::*;
    use crate::UsizeCell;
    use alloc::vec;
    use alloc::{string::String, sync::Arc, vec::Vec};

    fn never_resume<T>(_: T) -> Result<SignatureStep<'static, ()>> {
        panic!("failure must not resume a crypto continuation");
    }

    #[test]
    fn failure_handlers_run_once_for_every_crypto_request_variant() {
        let requests: [CryptoRequest<'static, ()>; 6] = [
            CryptoRequest::Digest(DigestRequest::new(
                "digest".into(),
                Vec::new(),
                Box::new(never_resume),
            )),
            CryptoRequest::Sign(SignRequest::new(
                String::from("sign"),
                Vec::new(),
                Box::new(never_resume),
            )),
            CryptoRequest::Verify(VerifyRequest::new(
                String::from("verify"),
                Vec::new(),
                Vec::new(),
                None,
                Box::new(never_resume),
            )),
            CryptoRequest::DigestStart(DigestStartRequest::new(
                String::from("digest"),
                0,
                Box::new(never_resume),
            )),
            CryptoRequest::DigestUpdate(DigestUpdateRequest::new(
                0,
                Vec::new(),
                Box::new(never_resume),
            )),
            CryptoRequest::DigestFinish(DigestFinishRequest::new(0, Box::new(never_resume))),
        ];
        let original =
            crate::Error::cancelled(crate::Position::START).with_context("caller crypto failure");
        for request in requests {
            let called = Arc::new(UsizeCell::new(0));
            let observed = Arc::clone(&called);
            let expected = original.clone();
            let request = request.on_failure(move |error| {
                assert_eq!(error, &expected);
                observed.set(observed.get() + 1);
            });
            let result = match request {
                CryptoRequest::Digest(request) => request.fail(original.clone()),
                CryptoRequest::Sign(request) => request.fail(original.clone()),
                CryptoRequest::Verify(request) => request.fail(original.clone()),
                CryptoRequest::DigestStart(request) => request.fail(original.clone()),
                CryptoRequest::DigestUpdate(request) => request.fail(original.clone()),
                CryptoRequest::DigestFinish(request) => request.fail(original.clone()),
            };
            assert_eq!(result.unwrap_err(), original);
            assert_eq!(called.get(), 1);
        }
    }

    #[test]
    fn digest_request_map_transforms_the_completed_value() {
        let request: CryptoRequest<'static, usize> = CryptoRequest::Digest(DigestRequest::new(
            "urn:sha256".into(),
            b"abc".to_vec(),
            Box::new(|digest| Ok(SignatureStep::Complete(digest.len()))),
        ));
        let CryptoRequest::Digest(mapped) =
            request.map(|len| Ok(SignatureStep::Complete(len + 10)))
        else {
            panic!("mapping a Digest request must preserve the Digest variant");
        };
        assert_eq!(mapped.algorithm(), "urn:sha256");
        assert_eq!(mapped.data(), b"abc");
        let step = mapped.provide(vec![1, 2, 3]).unwrap();
        assert!(matches!(step, SignatureStep::Complete(13)));
    }
}
