//! Configuration for a reusable canonicalization engine.

use crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use super::prefix_list::PrefixList;
use super::{CanonicalizationEngine, CanonicalizationMode};

/// A builder that configures an immutable [`CanonicalizationEngine`].
///
/// Create it with [`CanonicalizationEngine::builder`], set the options, and call [`build`](Self::build).
/// The defaults are inclusive Canonical XML 1.0, no comments, no inclusive prefixes,
/// and chunks of at most 65,536 bytes.
/// Only the builder changes the configuration. The engine has a getter for each value.
///
/// # Examples
///
/// In exclusive mode, keep a prefix that your protocol needs:
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use bytesbuf::mem::GlobalPool;
/// use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
///
/// let doc = Document::parse(StringEventReader::from_str(
///     "<root xmlns:keep='urn:keep'><leaf/></root>",
/// ))?;
/// let root = doc.document_element().ok_or("missing root element")?;
/// let leaf = root.as_node().child_elements().next().ok_or("missing leaf")?;
/// let engine = CanonicalizationEngine::builder()
///     .mode(CanonicalizationMode::Exclusive)
///     .inclusive_prefixes(["keep"])
///     .build();
/// let memory = GlobalPool::new();
/// let mut output = Vec::new();
/// for chunk in engine.canonicalize_subtree(leaf.as_node(), &memory) {
///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
/// }
/// assert_eq!(output, br#"<leaf xmlns:keep="urn:keep"></leaf>"#);
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct CanonicalizationEngineBuilder {
    pub(super) mode: CanonicalizationMode,
    pub(super) comments: bool,
    pub(super) inclusive_prefixes: Option<Arc<[String]>>,
    pub(super) output_chunk_size: NonZeroUsize,
}

impl Default for CanonicalizationEngineBuilder {
    fn default() -> Self {
        Self {
            mode: CanonicalizationMode::default(),
            comments: false,
            inclusive_prefixes: None,
            output_chunk_size: DEFAULT_OUTPUT_CHUNK_SIZE,
        }
    }
}

impl CanonicalizationEngineBuilder {
    /// Creates a builder with the default canonicalization settings.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the maximum length of an output chunk in bytes.
    ///
    /// The default is 65,536. A chunk can be shorter than this limit.
    /// When the limit is 4 or more, each chunk ends at a character boundary.
    /// A smaller limit can split a UTF-8 character across two chunks.
    #[must_use]
    pub const fn output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = size;
        self
    }

    /// Sets the canonicalization algorithm. The default is [`CanonicalizationMode::InclusiveXml10`].
    #[must_use]
    pub const fn mode(mut self, mode: CanonicalizationMode) -> Self {
        self.mode = mode;
        self
    }

    /// Sets whether the output keeps comments. The default is `false`, which removes them.
    #[must_use]
    pub const fn comments(mut self, comments: bool) -> Self {
        self.comments = comments;
        self
    }

    /// Sets the prefixes that exclusive mode declares even when no output name uses them.
    ///
    /// `""` and `"#default"` mean the default namespace. The inclusive modes ignore
    /// this list. The list keeps the order and the duplicates of its entries.
    /// An empty list removes the prefixes from an earlier call.
    #[must_use]
    pub fn inclusive_prefixes(
        mut self,
        prefixes: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Self {
        let prefixes: Vec<_> = prefixes
            .into_iter()
            .map(|prefix| String::from(prefix.as_ref()))
            .collect();
        self.inclusive_prefixes = (!prefixes.is_empty()).then(|| prefixes.into());
        self
    }

    /// Creates an engine with this configuration.
    ///
    /// This call cannot fail, because every configuration that the builder accepts is valid.
    #[must_use]
    pub fn build(self) -> CanonicalizationEngine {
        let prefixes = self.inclusive_prefixes.as_deref().unwrap_or(&[]);
        let inclusive_default = prefixes
            .iter()
            .any(|prefix| prefix.is_empty() || prefix == "#default");
        let has_prefixes = !prefixes.is_empty();
        let sorted_prefixes = (prefixes.len() > 4).then(|| Arc::new(PrefixList::new(prefixes)));
        CanonicalizationEngine {
            configuration: self,
            inclusive_default,
            sorted_prefixes,
            has_prefixes,
        }
    }
}
