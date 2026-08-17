//! XSLT type `TransformationOptions`.

use crate::Result;
use crate::U64Cell;
use crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE;
use crate::xslt::OutputFormat;
use crate::xslt::extension_functions::ExtensionFunctions;
use crate::{Error, Position};
use alloc::collections::BTreeMap;
use alloc::string::String;
use core::fmt;
use core::num::NonZeroUsize;

/// Maximum cumulative instruction, `XPath`, materialization, and output work.
pub(super) const DEFAULT_WORK_LIMIT: u64 = 10_000_000;

pub(super) fn charge_default_work(remaining: &U64Cell, units: u64) -> Result<()> {
    let left = remaining.get().checked_sub(units).ok_or_else(|| {
        Error::depth_limit_exceeded(Position::START)
            .with_context("XSLT default work limit exceeded")
    })?;
    remaining.set(left);
    Ok(())
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "implements the fallible work-meter callback signature"
)]
fn unlimited_work(_: u64) -> Result<()> {
    Ok(())
}

/// Settings for one transformation by a compiled [`Stylesheet`](crate::xslt::Stylesheet).
///
/// Pass the options to
/// [`Stylesheet::transform_with_options`](crate::xslt::Stylesheet::transform_with_options). They
/// set the values of stylesheet parameters, the extension functions, the output format, the output
/// chunk size, and the limits. They do not change or compile the stylesheet. Compilation has its
/// own [`StylesheetOptions`](crate::xslt::StylesheetOptions).
///
/// The default limits are:
///
/// - At most 128 secondary documents. A secondary document is one that `document()` loads.
/// - At most 16 MiB of tree data in all secondary documents together.
/// - At most 10,000,000 units of work. See [`Self::with_work_meter`] for the units.
///
/// The `XPath` values and copies that one transformation creates share a separate limit of
/// 64 MiB. The engine does not give this allowance back when a value is dropped. This limit also
/// applies when you remove the work limit. You give secondary documents as answers to requests,
/// not through callbacks. Set XML parser limits and entity resolution when you load a document,
/// before you give it to the compiler or the transformer.
///
/// # Examples
///
/// ```
/// use std::num::NonZeroUsize;
/// use exemel::xslt::{OutputFormat, TransformationOptions};
///
/// let chunk_size = NonZeroUsize::new(4096).ok_or("the chunk size is zero")?;
/// let options = TransformationOptions::new()
///     .with_param("title", "Report")
///     .with_output_format(OutputFormat::Text)
///     .with_output_chunk_size(chunk_size)
///     .with_max_secondary_documents(8);
///
/// assert_eq!(options.params()["title"], "Report");
/// assert_eq!(options.output_format(), Some(OutputFormat::Text));
/// assert_eq!(options.output_chunk_size().get(), 4096);
/// assert_eq!(options.max_secondary_documents(), 8);
/// assert_eq!(options.max_secondary_tree_bytes(), 16 * 1024 * 1024);
/// assert!(options.functions().is_none());
/// assert!(options.work_meter().is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[non_exhaustive]
#[derive(Clone)]
pub struct TransformationOptions<'a> {
    pub(super) params: BTreeMap<String, String>,
    pub(super) functions: Option<&'a (dyn ExtensionFunctions + Sync)>,
    pub(super) work_meter: Option<&'a (dyn Fn(u64) -> Result<()> + Sync)>,
    pub(super) max_secondary_documents: usize,
    pub(super) max_secondary_tree_bytes: usize,
    pub(super) output_chunk_size: NonZeroUsize,
    pub(super) output_format: Option<OutputFormat>,
}
impl Default for TransformationOptions<'_> {
    fn default() -> Self {
        Self::new()
    }
}
impl fmt::Debug for TransformationOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransformationOptions")
            .field("params", &self.params.len())
            .field("functions", &self.functions.is_some())
            .field("work_meter", &self.work_meter.is_some())
            .finish()
    }
}
impl<'a> TransformationOptions<'a> {
    /// Returns the output method that replaces the method of the stylesheet, if you set one.
    ///
    /// `None` means that the transformation uses the `xsl:output` method of the stylesheet. If the
    /// stylesheet has no method, the transformation chooses XML or HTML from the result.
    #[must_use]
    pub const fn output_format(&self) -> Option<OutputFormat> {
        self.output_format
    }

    /// Replaces the output method of the stylesheet for this transformation.
    ///
    /// The other `xsl:output` settings of the stylesheet stay in effect. Text output contains only
    /// the character data of the result. It has no elements and no XML declaration.
    ///
    /// # Examples
    ///
    /// This example writes text instead of XML. It also limits each output chunk to two bytes.
    ///
    /// ```
    /// use std::num::NonZeroUsize;
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xslt::{OutputFormat, Stylesheet, TransformationItem, TransformationOptions};
    ///
    /// let source = Document::parse(StringEventReader::from_str("<person>Ada</person>"))?;
    /// let stylesheet = Document::parse(StringEventReader::from_str(r#"
    ///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///       <xsl:output method="xml"/>
    ///       <xsl:template match="/"><hello><xsl:value-of select="/person"/></hello></xsl:template>
    ///     </xsl:stylesheet>"#))?;
    /// let stylesheet = Stylesheet::compile(stylesheet)?.into_result()?;
    /// let options = TransformationOptions::new()
    ///     .with_output_format(OutputFormat::Text)
    ///     .with_output_chunk_size(NonZeroUsize::new(2).ok_or("the chunk size is zero")?);
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let mut output = Vec::new();
    /// for item in stylesheet.transform_with_options(&source, options, &memory) {
    ///     match item? {
    ///         TransformationItem::Output(chunk) => {
    ///             let bytes = chunk.to_vec();
    ///             assert!(bytes.len() <= 2);
    ///             output.extend(bytes);
    ///         }
    ///         TransformationItem::Message(_) => {}
    ///         TransformationItem::Document(request) => request.unavailable()?,
    ///     }
    /// }
    /// assert_eq!(output, b"Ada");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub const fn with_output_format(mut self, format: OutputFormat) -> Self {
        self.output_format = Some(format);
        self
    }

    /// Returns the maximum number of bytes in one output chunk. The default is 65,536.
    #[must_use]
    pub const fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size
    }

    /// Sets the maximum number of bytes in one output chunk.
    ///
    /// The size limits each chunk, not the total output. A chunk can end in the middle of a UTF-8
    /// character, so join the chunks before you decode the text. See [`Self::with_output_format`] for
    /// an example.
    #[must_use]
    pub const fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = size;
        self
    }

    /// Returns the parameter values, keyed by parameter name.
    #[must_use]
    pub fn params(&self) -> &BTreeMap<String, String> {
        &self.params
    }

    /// Returns the extension functions of your application, if you set them.
    #[must_use]
    pub fn functions(&self) -> Option<&'a (dyn ExtensionFunctions + Sync)> {
        self.functions
    }

    /// Returns the work meter that you set, if any.
    ///
    /// `None` means that the transformation uses the default limit of 10,000,000 work units.
    #[must_use]
    pub fn work_meter(&self) -> Option<&'a (dyn Fn(u64) -> Result<()> + Sync)> {
        self.work_meter
    }

    /// Returns the maximum number of different secondary documents.
    ///
    /// The main source document does not count toward this limit.
    #[must_use]
    pub fn max_secondary_documents(&self) -> usize {
        self.max_secondary_documents
    }

    /// Returns the maximum amount of tree data in all secondary documents together.
    ///
    /// See [`Self::with_max_secondary_tree_bytes`] for how the engine counts tree data.
    #[must_use]
    pub fn max_secondary_tree_bytes(&self) -> usize {
        self.max_secondary_tree_bytes
    }

    /// Creates options with no parameters, no extension functions, and the default limits.
    ///
    /// See the [type documentation](Self) for the default values.
    #[must_use]
    // #[gamma::skip(fn_value.default, tag = "timeout", reason = "Dec13 295486ec08be: Default::default delegates to Self::new, so replacing this constructor body with Default::default recurses without returning.")]
    pub fn new() -> Self {
        Self {
            params: BTreeMap::new(),
            functions: None,
            work_meter: None,
            max_secondary_documents: 128,
            max_secondary_tree_bytes: 16 * 1024 * 1024,
            output_chunk_size: DEFAULT_OUTPUT_CHUNK_SIZE,
            output_format: None,
        }
    }

    /// Adds the extension functions of your application.
    ///
    /// The engine calls your functions only for names with a namespace that have no built-in
    /// implementation. See [`ExtensionFunctions`] for a complete example with a successful call and a
    /// failed call.
    #[must_use]
    pub fn with_functions(mut self, functions: &'a (dyn ExtensionFunctions + Sync)) -> Self {
        self.functions = Some(functions);
        self
    }

    /// Sets the maximum number of different secondary documents that one transformation can request.
    #[must_use]
    pub fn with_max_secondary_documents(mut self, limit: usize) -> Self {
        self.max_secondary_documents = limit;
        self
    }

    /// Sets the maximum amount of tree data in all secondary documents together.
    ///
    /// The engine counts one unit for each node that it visits in a document that you give. It
    /// adds the UTF-8 length of each name, text value, namespace binding, and document or entity
    /// property that it reads. A string that appears in several fields counts once for each field.
    /// Documents inside the stylesheet count toward the compilation limit instead. Neither count is
    /// the length of the original XML text.
    #[must_use]
    pub fn with_max_secondary_tree_bytes(mut self, limit: usize) -> Self {
        self.max_secondary_tree_bytes = limit;
        self
    }

    /// Replaces the default work limit with a callback that counts work.
    ///
    /// The engine calls the meter with the number of work units of each step. Return `Ok(())` to
    /// continue. If the meter returns an error, the transformation stops and returns that error
    /// unchanged. A work unit is an estimate, not an exact count of output bytes. The engine counts:
    ///
    /// - One unit for each instruction and each secondary document request.
    /// - The nodes that `XPath` visits and the items that it creates.
    /// - The output that the transformation writes.
    /// - The tree data of secondary documents.
    ///
    /// Parser limits for the source and the stylesheet are separate. Set them with
    /// [`ReaderOptions`](crate::stream::ReaderOptions) when you load the documents.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::atomic::{AtomicU64, Ordering};
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xslt::{Stylesheet, TransformationOptions};
    /// use exemel::{Error, Position};
    ///
    /// let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
    ///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///       <xsl:output method="text"/>
    ///       <xsl:template match="/"><xsl:for-each select="r/n">x</xsl:for-each></xsl:template>
    ///     </xsl:stylesheet>"#))?)?
    /// .into_result()?;
    /// let xml = format!("<r>{}</r>", "<n/>".repeat(1000));
    /// let source = Document::parse(StringEventReader::from_str(&xml))?;
    ///
    /// let used = AtomicU64::new(0);
    /// let meter = |units: u64| {
    ///     if used.fetch_add(units, Ordering::Relaxed) + units > 500 {
    ///         let error = Error::depth_limit_exceeded(Position::START);
    ///         return Err(error.with_context("work budget spent"));
    ///     }
    ///     Ok(())
    /// };
    /// let options = TransformationOptions::new().with_work_meter(&meter);
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let items = stylesheet.transform_with_options(&source, options, &memory);
    /// let Err(error) = items.collect::<Result<Vec<_>, _>>() else {
    ///     return Err("the meter must stop the transformation".into());
    /// };
    /// assert!(error.to_string().contains("work budget spent"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_work_meter(mut self, meter: &'a (dyn Fn(u64) -> Result<()> + Sync)) -> Self {
        self.work_meter = Some(meter);
        self
    }

    /// Removes the default work limit.
    ///
    /// Use this only when you trust both the stylesheet and the source. A stylesheet that you do not
    /// trust can create work or output without a bound. In that case, keep the default limit or set a
    /// stricter meter with [`Self::with_work_meter`]. The 64 MiB limit on `XPath` values stays in
    /// effect.
    #[must_use]
    pub fn without_work_limit(mut self) -> Self {
        self.work_meter = Some(&unlimited_work);
        self
    }

    /// Sets the value of a top-level `xsl:param` element.
    ///
    /// The value replaces the default value of the parameter. The engine uses the value as an
    /// `XPath` string. It does not evaluate the value as an expression, so do not add quotes. A name
    /// that no top-level `xsl:param` declares has no effect. A name that belongs to an
    /// `xsl:variable` also has no effect.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
    ///
    /// let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
    ///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///       <xsl:output omit-xml-declaration="yes"/>
    ///       <xsl:param name="name" select="'world'"/>
    ///       <xsl:template match="/"><hello><xsl:value-of select="$name"/></hello></xsl:template>
    ///     </xsl:stylesheet>"#))?)?
    /// .into_result()?;
    /// let source = Document::parse(StringEventReader::from_str("<doc/>"))?;
    /// let options = TransformationOptions::new().with_param("name", "Ada");
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let mut output = Vec::new();
    /// for item in stylesheet.transform_with_options(&source, options, &memory) {
    ///     match item? {
    ///         TransformationItem::Output(chunk) => output.extend(chunk.to_vec()),
    ///         TransformationItem::Message(_) => {}
    ///         TransformationItem::Document(request) => request.unavailable()?,
    ///     }
    /// }
    /// assert_eq!(output, b"<hello>Ada</hello>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_param(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }
}
