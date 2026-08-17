//! OASIS XML Catalog resolution (<https://www.oasis-open.org/committees/entity/spec.html>).
//!
//! A [`Catalog`] reads an OASIS XML catalog document and maps external identifiers to local
//! resource URIs. It supports system identifiers, public identifiers, and `uri` names. A caller
//! can redirect `SYSTEM`, `PUBLIC`, `schemaLocation`, and `href` references to trusted local
//! copies. The catalog does no I/O.
//!
//! To answer resource requests, pair the catalog with your own function that loads text from a
//! URI. Use the result to answer requests for DTDs, `XInclude` resources, or schemas.
//!
//! The supported entries are `system`, `public`, `uri`, `rewriteSystem`, `rewriteURI`,
//! `systemSuffix`, `uriSuffix`, `group` (with `xml:base`), `delegateSystem`, `delegatePublic`,
//! `delegateURI`, and `nextCatalog`. [`Catalog::parse`] follows the entries that refer to other
//! catalogs. It loads each referenced `catalog` document through a loader from the caller.

use crate::uri;
use core::cmp::Reverse;
use core::ops::ControlFlow;

use crate::{Error, ErrorCategory, Position, Result, XML_NS_URI};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::XmlEvent;
#[cfg(all(test, feature = "readwrite-dom"))]
use crate::dom::{Document, ElementRef};
use crate::reader::DriveErrorCause;
use crate::stream::adapters::StringEventReader;

mod catalog_entry;
mod catalog_options;
pub use catalog_entry::{CatalogEntry, CatalogIter};
mod pattern_index;
mod pattern_indexes;

pub use catalog_options::CatalogOptions;

use pattern_index::PatternIndex;
use pattern_indexes::PatternIndexes;

/// The OASIS XML Catalog namespace URI.
///
/// See [`Catalog`] for a document using this namespace.
const CATALOG_NS: &str = "urn:oasis:names:tc:entity:xmlns:xml:catalog";

const XML_NS: &str = XML_NS_URI;

/// A parsed OASIS XML catalog that maps external identifiers to resource URIs.
///
/// An XML catalog is an XML document that tells an application where to find a resource. For
/// example, it can map the URL of a public DTD to a local copy. Use a catalog to redirect
/// `SYSTEM` identifiers, `PUBLIC` identifiers, `schemaLocation` values, and `href` values to
/// resources that your application permits.
///
/// Create a catalog with [`Catalog::parse`]. Then look up an identifier with
/// [`resolve_system`](Self::resolve_system), [`resolve_public`](Self::resolve_public), or
/// [`resolve_uri`](Self::resolve_uri). A match returns a URI. The catalog does no I/O, so your
/// application decides if and how it loads the resource.
///
/// The catalog supports these entries: `system`, `public`, `uri`, `rewriteSystem`,
/// `rewriteURI`, `systemSuffix`, `uriSuffix`, `group`, `delegateSystem`, `delegatePublic`,
/// `delegateURI`, and `nextCatalog`. Relative `uri` values resolve against the `xml:base` in
/// scope, also inside `group` elements.
///
/// # Security
///
/// The output of a catalog is not a file-system sandbox. Confine the paths before you open
/// files. The catalog protects the `rewriteSystem` and `rewriteURI` entries in three ways:
///
/// - A start string matches only at a component boundary. It matches if it ends with `/`,
///   `?`, `#`, or `:`. It also matches if the rest of the identifier is empty or starts with
///   `/`, `?`, or `#`. So `http://a.com` does not match `http://a.com.evil`.
/// - The rest of the identifier cannot contain dot segments or backslashes, also in
///   percent-encoded form.
/// - If the rewrite prefix does not end with `/`, `?`, or `#`, the rest must be empty or start
///   with one of them. So a rewrite cannot extend the host, the port, or the last path segment
///   of the prefix.
///
/// # Examples
///
/// Map a public identifier and a system identifier to a local copy:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::Catalog;
///
/// let catalog = Catalog::parse(
///     r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
///          <public publicId="-//Example//DTD Order 1.0//EN" uri="dtd/order.dtd"/>
///          <system systemId="https://example.org/order.dtd" uri="dtd/order.dtd"/>
///        </catalog>"#,
///     |_| Ok(None),
/// )?;
/// let public = catalog.resolve_public("-//Example//DTD Order 1.0//EN");
/// assert_eq!(public.as_deref(), Some("dtd/order.dtd"));
/// let system = catalog.resolve_system("https://example.org/order.dtd");
/// assert_eq!(system.as_deref(), Some("dtd/order.dtd"));
/// assert_eq!(catalog.resolve_system("https://example.org/other.dtd"), None);
/// # Ok(())
/// # }
/// ```
///
/// Rewrite a folder of schemas to a local folder:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::Catalog;
///
/// let catalog = Catalog::parse(
///     r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
///          <rewriteSystem systemIdStartString="https://example.org/schemas/"
///                         rewritePrefix="file:///opt/schemas/"/>
///        </catalog>"#,
///     |_| Ok(None),
/// )?;
/// let local = catalog.resolve_system("https://example.org/schemas/order.xsd");
/// assert_eq!(local.as_deref(), Some("file:///opt/schemas/order.xsd"));
///
/// // A rewrite cannot leave the folder of the prefix.
/// assert_eq!(catalog.resolve_system("https://example.org/schemas/../secret.xsd"), None);
/// # Ok(())
/// # }
/// ```
///
/// Answer the resource requests of a document loader through the catalog:
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use std::collections::HashMap;
///
/// use exemel::Catalog;
/// use exemel::dom::{Document, DocumentLoadOptions, LoadRequest};
/// use exemel::stream::adapters::StringEventReader;
///
/// let catalog = Catalog::parse(
///     r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
///          <system systemId="https://example.org/names.ent" uri="local/names.ent"/>
///        </catalog>"#,
///     |_| Ok(None),
/// )?;
/// let files = HashMap::from([("local/names.ent", "<!ENTITY who 'world'>")]);
///
/// let xml = "<!DOCTYPE r SYSTEM 'https://example.org/names.ent'><r>Hello, &who;!</r>";
/// let doc = Document::parse_with_options(
///     StringEventReader::from_str(xml),
///     &DocumentLoadOptions::new(),
///     Some(&mut |request| {
///         match request {
///             LoadRequest::Resource(request) => {
///                 let local = catalog.resolve_system(request.system_id());
///                 match local.as_deref().and_then(|uri| files.get(uri)) {
///                     Some(text) => request.provide(text),
///                     None => request.unavailable(),
///                 }
///             }
///             _ => return Err(exemel::Error::unsupported_feature(exemel::Position::START)),
///         }
///         Ok(())
///     }),
/// )?;
/// assert_eq!(doc.root().as_node().string_value(), "Hello, world!");
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    systems: Vec<(String, String)>,
    system_index: Option<Box<[usize]>>,
    publics: Vec<(String, String)>,
    public_index: Option<Box<[usize]>>,
    uris: Vec<(String, String)>,
    uri_index: Option<Box<[usize]>>,
    rewrite_systems: Vec<(String, String)>,
    rewrite_uris: Vec<(String, String)>,
    system_suffixes: Vec<(String, String)>,
    uri_suffixes: Vec<(String, String)>,
    pattern_indexes: Option<Box<PatternIndexes>>,
    /// `delegateSystem`/`delegatePublic`/`delegateURI`: a start-string mapped to the sub-catalog
    /// (loaded at parse time) that authoritatively resolves matching identifiers.
    delegate_systems: Vec<(String, Self)>,
    delegate_publics: Vec<(String, Self)>,
    delegate_uris: Vec<(String, Self)>,
    /// `nextCatalog`: catalogs (loaded at parse time) searched, in order, when this one has no match.
    next: Vec<Self>,
}

/// Maximum `nextCatalog`/`delegate*` chaining depth (a cycle guard for `@catalog` references).
const MAX_CATALOG_DEPTH: usize = 16;

/// Maximum number of catalog documents loaded through the resolver for one parse.
///
/// The depth and cycle guards bound chains, while this budget also bounds acyclic fan-out.
const MAX_CATALOG_LOADS: usize = 256;

/// Below 16 entries a linear scan beats building and searching a sorted index; the cutoff
/// only changes lookup speed, not results.
const INDEX_MIN_ENTRIES: usize = 16;

/// Loading state shared by every catalog document reached from one
/// [`Catalog::parse`] call.
struct Loader<'a> {
    resolver: &'a mut dyn FnMut(&str) -> Result<Option<String>>,
    /// Resolved `@catalog` hrefs on the chain currently being loaded, for cycle detection.
    chain: Vec<String>,
    /// Catalog documents loaded so far, charged against [`MAX_CATALOG_LOADS`].
    loads: usize,
    options: CatalogOptions,
    remaining_bytes: usize,
    remaining_entries: usize,
    #[cfg(test)]
    #[cfg_attr(
        not(feature = "readwrite-dom"),
        expect(
            dead_code,
            reason = "only the optional mutable-DOM reference parser reads this test switch"
        )
    )]
    events: bool,
}

impl<'a> Loader<'a> {
    fn new(
        resolver: &'a mut dyn FnMut(&str) -> Result<Option<String>>,
        options: CatalogOptions,
    ) -> Self {
        Self {
            resolver,
            chain: Vec::new(),
            loads: 0,
            remaining_bytes: options.max_total_bytes(),
            remaining_entries: options.max_entries(),
            options,
            #[cfg(test)]
            events: true,
        }
    }

    fn charge_bytes(&mut self, bytes: usize) -> Result<()> {
        self.remaining_bytes = self.remaining_bytes.checked_sub(bytes).ok_or_else(|| {
            Error::resource_limit(Position::START).with_context("catalog byte budget exhausted")
        })?;
        Ok(())
    }

    fn charge_entry(&mut self) -> Result<()> {
        self.remaining_entries = self.remaining_entries.checked_sub(1).ok_or_else(|| {
            Error::resource_limit(Position::START).with_context("catalog entry budget exhausted")
        })?;
        Ok(())
    }

    /// Reserve one load of `href`, or `false` if it would revisit the current chain or exhaust the
    /// depth or load budget.
    fn begin(&mut self, href: &str) -> bool {
        // #[gamma::skip(logical.or_remove_right, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        if self.chain.len() >= MAX_CATALOG_DEPTH || self.loads >= MAX_CATALOG_LOADS {
            return false;
        }
        let normalized = uri::normalize_location(href);
        if self.chain.iter().any(|seen| seen == normalized.as_ref()) {
            return false;
        }
        self.loads += 1;
        self.chain.push(normalized.into_owned());
        true
    }

    fn end(&mut self) {
        self.chain.pop();
    }
}

impl Catalog {
    /// Parses an OASIS XML catalog, and loads the other catalogs that it refers to.
    ///
    /// The `nextCatalog`, `delegateSystem`, `delegatePublic`, and `delegateURI` entries refer to
    /// other catalogs. For each one, this function calls `resolver` with the URI in the
    /// `catalog` attribute. A relative URI resolves against the `xml:base` in scope, or else
    /// against the URI of the catalog that contains the entry. If no base URI is known, the
    /// resolver gets the URI as written. The resolver returns one of these values:
    ///
    /// - `Ok(Some(xml))`: the text of the catalog.
    /// - `Ok(None)`: the catalog is not available.
    /// - `Err(error)`: the loading failed.
    ///
    /// This function skips a referenced catalog that is missing or not well-formed. It also
    /// skips cycles, and references past the limits: 16 levels of nesting and 256 calls to
    /// `resolver`. It uses `resolver` only during this call. You can pass a closure or a mutable
    /// borrow of a resolver, for example a loader with a cache.
    ///
    /// # Examples
    ///
    /// Load a referenced catalog from a cache, with no file or network access:
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use std::collections::BTreeMap;
    /// use exemel::Catalog;
    ///
    /// let root = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
    ///     <nextCatalog catalog="extra.xml"/>
    /// </catalog>"#;
    /// let extra = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
    ///     <uri name="urn:manual" uri="manual.xml"/>
    /// </catalog>"#;
    /// let mut cache = BTreeMap::from([("extra.xml", extra.to_owned())]);
    /// let catalog = Catalog::parse(root, |uri| Ok(cache.remove(uri)))?;
    /// assert!(cache.is_empty());
    /// assert_eq!(catalog.resolve_uri("urn:manual").as_deref(), Some("manual.xml"));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error in these cases:
    ///
    /// - `catalog_xml` is not well-formed XML.
    /// - `resolver` returns an error, also for a nested catalog.
    /// - A referenced catalog causes an operational failure, for example a resource limit.
    ///
    /// A referenced catalog that is not available or not well-formed is not an error.
    pub fn parse(
        catalog_xml: impl AsRef<str>,
        resolver: impl FnMut(&str) -> Result<Option<String>>,
    ) -> Result<Self> {
        Self::parse_with_options(catalog_xml, &CatalogOptions::new(), resolver)
    }

    /// Parses a catalog with parser settings and budgets shared by all referenced catalogs.
    ///
    /// [`Self::parse`] uses [`CatalogOptions::default`], which prohibits DTDs.
    /// The parser settings must resolve namespaces, expand entities, and disable recovery.
    /// Limits apply before entry strings are allocated. Caller loader allocations remain the
    /// responsibility of the loader.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::parse`], or a resource-limit error when a shared budget runs
    /// out. Unsupported parser settings return an unsupported-feature error.
    pub fn parse_with_options(
        catalog_xml: impl AsRef<str>,
        options: &CatalogOptions,
        mut resolver: impl FnMut(&str) -> Result<Option<String>>,
    ) -> Result<Self> {
        options.reader_options().check_normalized()?;
        let mut loader = Loader::new(&mut resolver, *options);
        Self::parse_with(catalog_xml.as_ref(), &mut loader)
    }

    fn parse_with(catalog_xml: &str, loader: &mut Loader<'_>) -> Result<Self> {
        #[cfg(all(test, feature = "readwrite-dom"))]
        if !loader.events {
            let doc = Document::parse_str_internal(catalog_xml)?;
            return Self::from_document(&doc, "", loader);
        }
        CollectedCatalog::parse(catalog_xml, "", loader)?.load(loader)
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    fn from_document(doc: &Document, base: &str, loader: &mut Loader<'_>) -> Result<Self> {
        let mut cat = Self::default();
        if let Some(root) = doc.document_element() {
            cat.collect(root, base, uri::has_control_characters(base), loader)?;
        }
        cat.prepare();
        Ok(cat)
    }

    fn prepare(&mut self) {
        for entries in
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "These disjoint vectors are prepared independently with no shared accumulator or resolver calls.")]
            [
                &mut self.systems,
                &mut self.uris,
                &mut self.rewrite_systems,
                &mut self.rewrite_uris,
                &mut self.system_suffixes,
                &mut self.uri_suffixes,
            ]
        {
            for (key, _) in entries {
                if let Cow::Owned(normalized) = normalize_uri_reference(key) {
                    *key = normalized;
                }
            }
        }
        for (key, _) in &mut self.publics {
            if let Cow::Owned(normalized) = normalize_public_id(key) {
                *key = normalized;
            }
        }
        for entries in
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "These disjoint vectors are normalized independently with no shared state.")]
            [&mut self.delegate_systems, &mut self.delegate_uris]
        {
            for (key, _) in entries {
                if let Cow::Owned(normalized) = normalize_uri_reference(key) {
                    *key = normalized;
                }
            }
        }
        for (key, _) in &mut self.delegate_publics {
            if let Cow::Owned(normalized) = normalize_public_id(key) {
                *key = normalized;
            }
        }
        self.system_index = exact_index(&self.systems);
        self.public_index = exact_index(&self.publics);
        self.uri_index = exact_index(&self.uris);
        for entries in
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Each disjoint vector is independently sorted and shrunk; their processing order does not affect its contents.")]
            [
                &mut self.rewrite_systems,
                &mut self.rewrite_uris,
                &mut self.system_suffixes,
                &mut self.uri_suffixes,
            ]
        {
            entries.sort_by_key(|entry| Reverse(entry.0.len()));
            entries.shrink_to_fit();
        }
        for entries in
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Each disjoint delegate vector is independently sorted and shrunk.")]
            [
                &mut self.delegate_systems,
                &mut self.delegate_publics,
                &mut self.delegate_uris,
            ]
        {
            entries.sort_by_key(|entry| Reverse(entry.0.len()));
        }
        self.pattern_indexes = PatternIndexes::new(self);
    }

    /// Collect the entries under `elem`, applying the in-scope `base` (from `xml:base`) to relative
    /// `uri` values. `group` elements are recursed into with an updated base; `delegate*`/
    /// `nextCatalog` load their referenced catalog through `resolver`.
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn collect(
        &mut self,
        elem: ElementRef<'_, Document>,
        base: &str,
        base_has_control: bool,
        loader: &mut Loader<'_>,
    ) -> Result<()> {
        let (base, base_has_control) = match elem.attribute_ns(Some(XML_NS), "base") {
            Some(b) => join_base_checked(base, base_has_control, &b),
            None => (base.to_string(), base_has_control),
        };
        for child in elem.as_node().child_elements() {
            if child.namespace_uri().is_some_and(|ns| ns != CATALOG_NS) {
                continue;
            }
            let (entry_base, entry_base_has_control) = match child
                .attribute_ns(Some(XML_NS), "base")
            {
                Some(value) => {
                    let (joined, has_control) = join_base_checked(&base, base_has_control, &value);
                    (Cow::Owned(joined), has_control)
                }
                None => (Cow::Borrowed(base.as_str()), base_has_control),
            };
            let uri = |name: &str| child.attribute(name).map(|u| join_base(&entry_base, &u));
            match child.local_name() {
                "group" => self.collect(child, &base, base_has_control, loader)?,
                "system" => push(&mut self.systems, child.attribute("systemId"), uri("uri")),
                "public" => push(&mut self.publics, child.attribute("publicId"), uri("uri")),
                "uri" => push(&mut self.uris, child.attribute("name"), uri("uri")),
                "rewriteSystem" => push(
                    &mut self.rewrite_systems,
                    child.attribute("systemIdStartString"),
                    uri("rewritePrefix"),
                ),
                "rewriteURI" => push(
                    &mut self.rewrite_uris,
                    child.attribute("uriStartString"),
                    uri("rewritePrefix"),
                ),
                "systemSuffix" => push(
                    &mut self.system_suffixes,
                    child.attribute("systemIdSuffix"),
                    uri("uri"),
                ),
                "uriSuffix" => push(
                    &mut self.uri_suffixes,
                    child.attribute("uriSuffix"),
                    uri("uri"),
                ),
                "delegateSystem" => push_delegate(
                    &mut self.delegate_systems,
                    child.attribute("systemIdStartString"),
                    load_sub(child, &entry_base, entry_base_has_control, loader)?,
                ),
                "delegatePublic" => push_delegate(
                    &mut self.delegate_publics,
                    child.attribute("publicIdStartString"),
                    load_sub(child, &entry_base, entry_base_has_control, loader)?,
                ),
                "delegateURI" => push_delegate(
                    &mut self.delegate_uris,
                    child.attribute("uriStartString"),
                    load_sub(child, &entry_base, entry_base_has_control, loader)?,
                ),
                "nextCatalog" => {
                    if let Some(sub) = load_sub(child, &entry_base, entry_base_has_control, loader)?
                    {
                        self.next.push(sub);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Resolves a system identifier to its catalog URI.
    ///
    /// Returns `None` if no entry matches.
    /// The catalog tries these entries in order, and the first match wins:
    ///
    /// 1. A `system` entry with the same identifier.
    /// 2. The `rewriteSystem` entry with the longest start string that matches at a component
    ///    boundary.
    /// 3. The `systemSuffix` entry with the longest matching suffix.
    /// 4. The `delegateSystem` entries with a start string that matches at a component
    ///    boundary, longest first.
    /// 5. Each `nextCatalog`, in order.
    ///
    /// If a `delegateSystem` entry matches, only the delegated catalogs can answer. The catalog
    /// then does not try `nextCatalog`. Before the comparison, the catalog escapes the
    /// characters that a URI does not allow, such as spaces and non-ASCII characters, as `%XX`.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::Catalog;
    ///
    /// let catalog = Catalog::parse(
    ///     r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
    ///          <system systemId="https://example.org/order.dtd" uri="order.dtd"/>
    ///          <systemSuffix systemIdSuffix="/invoice.dtd" uri="invoice.dtd"/>
    ///        </catalog>"#,
    ///     |_| Ok(None),
    /// )?;
    /// let order = catalog.resolve_system("https://example.org/order.dtd");
    /// assert_eq!(order.as_deref(), Some("order.dtd"));
    /// let invoice = catalog.resolve_system("https://mirror.example/v2/invoice.dtd");
    /// assert_eq!(invoice.as_deref(), Some("invoice.dtd"));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn resolve_system(&self, system_id: impl AsRef<str>) -> Option<String> {
        let system_id = normalize_uri_reference(system_id.as_ref());
        let system_id = system_id.as_ref();
        let indexes = self.pattern_indexes.as_deref();
        exact(&self.systems, self.system_index.as_deref(), system_id)
            .or_else(|| {
                rewrite(
                    &self.rewrite_systems,
                    indexes.and_then(|indexes| indexes.rewrite_systems.as_ref()),
                    system_id,
                )
            })
            .or_else(|| {
                suffix(
                    &self.system_suffixes,
                    indexes.and_then(|indexes| indexes.system_suffixes.as_ref()),
                    system_id,
                )
            })
            .or_else(|| {
                match delegate(
                    &self.delegate_systems,
                    indexes.and_then(|indexes| indexes.delegate_systems.as_ref()),
                    system_id,
                    delegate_starts_at_boundary,
                    |c, id| c.resolve_system(id),
                ) {
                    ControlFlow::Break(value) => value,
                    ControlFlow::Continue(()) => {
                        self.next.iter().find_map(|c| c.resolve_system(system_id))
                    }
                }
            })
    }

    /// Resolves a public identifier to its catalog URI.
    ///
    /// Returns `None` if no entry matches.
    /// The catalog tries these entries in order, and the first match wins:
    ///
    /// 1. A `public` entry with the same identifier.
    /// 2. The `delegatePublic` entries with a matching start string, longest first.
    /// 3. Each `nextCatalog`, in order.
    ///
    /// If a `delegatePublic` entry matches, only the delegated catalogs can answer. The catalog
    /// then does not try `nextCatalog`. Before the comparison, the catalog normalizes the
    /// whitespace. It removes the spaces at the start and at the end, and it changes each run of
    /// spaces, tabs, and line breaks to one space.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::Catalog;
    ///
    /// let catalog = Catalog::parse(
    ///     r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
    ///          <public publicId="-//Example//DTD Order 1.0//EN" uri="order.dtd"/>
    ///        </catalog>"#,
    ///     |_| Ok(None),
    /// )?;
    /// let order = catalog.resolve_public(" -//Example//DTD  Order\n1.0//EN ");
    /// assert_eq!(order.as_deref(), Some("order.dtd"));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn resolve_public(&self, public_id: impl AsRef<str>) -> Option<String> {
        let public_id = normalize_public_id(public_id.as_ref());
        let public_id = public_id.as_ref();
        let indexes = self.pattern_indexes.as_deref();
        exact(&self.publics, self.public_index.as_deref(), public_id).or_else(|| {
            match delegate(
                &self.delegate_publics,
                indexes.and_then(|indexes| indexes.delegate_publics.as_ref()),
                public_id,
                |key, start| key.starts_with(start),
                |c, id| c.resolve_public(id),
            ) {
                ControlFlow::Break(value) => value,
                ControlFlow::Continue(()) => {
                    self.next.iter().find_map(|c| c.resolve_public(public_id))
                }
            }
        })
    }

    /// Resolves a URI reference to its catalog URI.
    ///
    /// Returns `None` if no entry matches.
    /// Use it for references that are not system identifiers, for example `schemaLocation`
    /// values, `href` values, and namespace names. The catalog tries these entries in order,
    /// and the first match wins:
    ///
    /// 1. A `uri` entry with the same name.
    /// 2. The `rewriteURI` entry with the longest start string that matches at a component
    ///    boundary.
    /// 3. The `uriSuffix` entry with the longest matching suffix.
    /// 4. The `delegateURI` entries with a start string that matches at a component boundary,
    ///    longest first.
    /// 5. Each `nextCatalog`, in order.
    ///
    /// If a `delegateURI` entry matches, only the delegated catalogs can answer. The catalog then
    /// does not try `nextCatalog`. Before the comparison, the catalog escapes the characters
    /// that a URI does not allow, such as spaces and non-ASCII characters, as `%XX`.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::Catalog;
    ///
    /// let catalog = Catalog::parse(
    ///     r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
    ///          <group xml:base="file:///opt/xsd/">
    ///            <uri name="urn:example:order" uri="order.xsd"/>
    ///          </group>
    ///        </catalog>"#,
    ///     |_| Ok(None),
    /// )?;
    /// let order = catalog.resolve_uri("urn:example:order");
    /// assert_eq!(order.as_deref(), Some("file:///opt/xsd/order.xsd"));
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn resolve_uri(&self, name: impl AsRef<str>) -> Option<String> {
        let name = normalize_uri_reference(name.as_ref());
        let name = name.as_ref();
        let indexes = self.pattern_indexes.as_deref();
        exact(&self.uris, self.uri_index.as_deref(), name)
            .or_else(|| {
                rewrite(
                    &self.rewrite_uris,
                    indexes.and_then(|indexes| indexes.rewrite_uris.as_ref()),
                    name,
                )
            })
            .or_else(|| {
                suffix(
                    &self.uri_suffixes,
                    indexes.and_then(|indexes| indexes.uri_suffixes.as_ref()),
                    name,
                )
            })
            .or_else(|| {
                match delegate(
                    &self.delegate_uris,
                    indexes.and_then(|indexes| indexes.delegate_uris.as_ref()),
                    name,
                    delegate_starts_at_boundary,
                    |c, id| c.resolve_uri(id),
                ) {
                    ControlFlow::Break(value) => value,
                    ControlFlow::Continue(()) => self.next.iter().find_map(|c| c.resolve_uri(name)),
                }
            })
    }
}

/// Load a `<delegate*>`/`<nextCatalog>`'s referenced `@catalog` document (relative to `base`)
/// Skip missing/malformed catalogs and cycles or exhausted traversal budgets.
/// Loader errors and operational parsing failures propagate.
#[cfg(all(test, feature = "readwrite-dom"))]
fn load_sub(
    child: ElementRef<'_, Document>,
    base: &str,
    base_has_control: bool,
    loader: &mut Loader<'_>,
) -> Result<Option<Catalog>> {
    let Some(catalog) = child.attribute("catalog") else {
        return Ok(None);
    };
    let has_control = base_has_control || uri::has_control_characters(&catalog);
    let href = join_base(base, &catalog);
    load_href(&href, has_control, loader)
}

fn load_href(href: &str, has_control: bool, loader: &mut Loader<'_>) -> Result<Option<Catalog>> {
    if
    // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "All callers compute href through join_base/normalize_uri_reference, which percent-encodes every byte <= 0x20 or >= 0x7f, so uri::has_control_characters(href) is always false.")]
    has_control || uri::has_control_characters(href) {
        return Err(Error::well_formedness(Position::START)
            .with_context("catalog URI contains control characters"));
    }
    let href = uri::normalize_location(href);
    let href = href.as_ref();
    if !loader.begin(href) {
        // An empty catalog has no mappings, so substituting it for a refused load cannot alter
        // any resolution result.
        return Ok(None);
    }
    let sub = match (loader.resolver)(href) {
        #[cfg(all(test, feature = "readwrite-dom"))]
        Ok(Some(xml)) if !loader.events => match Document::parse_str_internal(&xml) {
            Ok(doc) => Catalog::from_document(&doc, href, loader).map(Some),
            Err(error) if error.category() == ErrorCategory::InvalidInput => Ok(None),
            Err(error) => Err(error),
        },
        Ok(Some(xml)) => match CollectedCatalog::parse(&xml, href, loader) {
            Ok(collected) => collected.load(loader).map(Some),
            Err(error) if error.category() == ErrorCategory::InvalidInput => Ok(None),
            Err(error) => Err(error),
        },
        Ok(None) => Ok(None),
        Err(error) => Err(error),
    };
    loader.end();
    sub
}

struct CollectedCatalog {
    catalog: Catalog,
    references: Vec<(ReferenceKind, Option<String>, String, bool)>,
}

enum ReferenceKind {
    System,
    Public,
    Uri,
    Next,
}

impl CollectedCatalog {
    #[expect(
        clippy::too_many_lines,
        reason = "catalog namespace and base scope share one event traversal"
    )]
    fn parse(xml: &str, base_uri: &str, loader: &mut Loader<'_>) -> Result<Self> {
        loader.charge_bytes(xml.len())?;
        let options = *loader.options.reader_options();
        let remaining = loader.remaining_bytes;
        let options = options
            // #[gamma::skip(expr.increment, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
            .with_max_document_size(options.max_document_size().min(xml.len()))
            .with_entity_expansion_limit(options.entity_expansion_limit().min(remaining))
            .with_max_text_len(options.max_text_len().min(remaining));
        let mut reader = StringEventReader::from_str_with_options(xml, &options);
        let mut collected = Self {
            catalog: Catalog::default(),
            references: Vec::new(),
        };
        let root_has_control = uri::has_control_characters(base_uri);
        // Only the root and recognized group elements expose their direct children.
        let mut bases: Vec<Option<(String, bool)>> = Vec::new();
        reader
            .drive_raw_events(|event, interner| {
                match event {
                    XmlEvent::StartElement {
                        expanded,
                        attributes,
                        ..
                    } => {
                        loader.charge_entry()?;
                        for attribute in attributes {
                            loader.charge_bytes(attribute.value.len().saturating_mul(6))?;
                        }
                        let attribute = |namespace: Option<&str>, local: &str| {
                            attributes
                                .iter()
                                .find(|attr| {
                                    attr.expanded.namespace.map(|atom| interner.resolve(atom))
                                        == namespace
                                        && interner.resolve(attr.expanded.local) == local
                                })
                                .map(|attr| attr.value.as_str())
                        };
                        let local = interner.resolve(expanded.local);
                        let accepted = expanded
                            .namespace
                            .is_none_or(|atom| interner.resolve(atom) == CATALOG_NS);
                        let parent = bases.last().and_then(Option::as_ref);
                        let inherited = parent.map_or(base_uri, |(base, _)| base.as_str());
                        loader.charge_bytes(inherited.len().saturating_mul(6))?;
                        if bases.is_empty() || (accepted && local == "group" && parent.is_some()) {
                            let (base, base_has_control) = parent
                                .map_or((base_uri, root_has_control), |(b, c)| (b.as_str(), *c));
                            bases.push(Some(attribute(Some(XML_NS), "base").map_or_else(
                                || (base.to_string(), base_has_control),
                                |value| join_base_checked(base, base_has_control, value),
                            )));
                            return Ok(());
                        }
                        if let Some((base, base_has_control)) = parent.filter(|_| accepted) {
                            let (entry_base, entry_base_has_control) =
                                match attribute(Some(XML_NS), "base") {
                                    Some(value) => {
                                        let (joined, has_control) =
                                            join_base_checked(base, *base_has_control, value);
                                        (Cow::Owned(joined), has_control)
                                    }
                                    None => (Cow::Borrowed(base.as_str()), *base_has_control),
                                };
                            let base = entry_base.as_ref();
                            let mapping = |target: &mut Vec<(String, String)>, key, value| {
                                push(
                                    target,
                                    attribute(None, key).map(Cow::Borrowed),
                                    attribute(None, value).map(|value| join_base(base, value)),
                                );
                            };
                            let cat = &mut collected.catalog;
                            match local {
                                "system" => mapping(&mut cat.systems, "systemId", "uri"),
                                "public" => mapping(&mut cat.publics, "publicId", "uri"),
                                "uri" => mapping(&mut cat.uris, "name", "uri"),
                                "rewriteSystem" => mapping(
                                    &mut cat.rewrite_systems,
                                    "systemIdStartString",
                                    "rewritePrefix",
                                ),
                                "rewriteURI" => {
                                    mapping(
                                        &mut cat.rewrite_uris,
                                        "uriStartString",
                                        "rewritePrefix",
                                    );
                                }
                                "systemSuffix" => {
                                    mapping(&mut cat.system_suffixes, "systemIdSuffix", "uri");
                                }
                                "uriSuffix" => mapping(&mut cat.uri_suffixes, "uriSuffix", "uri"),
                                "delegateSystem" | "delegatePublic" | "delegateURI"
                                | "nextCatalog" => {
                                    if let Some(href) = attribute(None, "catalog") {
                                        let (kind, key) = match local {
                                            "delegateSystem" => (
                                                ReferenceKind::System,
                                                attribute(None, "systemIdStartString"),
                                            ),
                                            "delegatePublic" => (
                                                ReferenceKind::Public,
                                                attribute(None, "publicIdStartString"),
                                            ),
                                            "delegateURI" => (
                                                ReferenceKind::Uri,
                                                attribute(None, "uriStartString"),
                                            ),
                                            _ => (ReferenceKind::Next, None),
                                        };
                                        let has_control = entry_base_has_control
                                            || uri::has_control_characters(href);
                                        collected.references.push((
                                            kind,
                                            key.map(ToString::to_string),
                                            join_base(base, href),
                                            has_control,
                                        ));
                                    }
                                }
                                _ => {}
                            }
                        }
                        bases.push(None);
                    }
                    XmlEvent::EndElement { .. } => {
                        bases.pop();
                    }
                    _ => {}
                }
                Ok::<(), Error>(())
            })
            .map_err(|error| match error.into_cause() {
                DriveErrorCause::Parse(error) => *error,
                DriveErrorCause::Sink(error) => error,
            })?;
        Ok(collected)
    }

    fn load(mut self, loader: &mut Loader<'_>) -> Result<Catalog> {
        // Parsing must finish before the first callback, including on malformed trailing XML.
        for (kind, key, href, has_control) in self.references {
            let sub = load_href(&href, has_control, loader)?;
            match kind {
                ReferenceKind::System => {
                    push_delegate(&mut self.catalog.delegate_systems, key.map(Cow::Owned), sub);
                }
                ReferenceKind::Public => {
                    push_delegate(&mut self.catalog.delegate_publics, key.map(Cow::Owned), sub);
                }
                ReferenceKind::Uri => {
                    push_delegate(&mut self.catalog.delegate_uris, key.map(Cow::Owned), sub);
                }
                ReferenceKind::Next => self.catalog.next.extend(sub),
            }
        }
        self.catalog.prepare();
        Ok(self.catalog)
    }
}
/// Record a delegate `(startString, sub-catalog)` when both the start string and the (loaded)
/// sub-catalog are present.
fn push_delegate(
    into: &mut Vec<(String, Catalog)>,
    start: Option<Cow<'_, str>>,
    sub: Option<Catalog>,
) {
    if let (Some(s), Some(cat)) = (start, sub) {
        into.push((s.into_owned(), cat));
    }
}

/// Try the delegates whose start string `matches` the key, in their preordered
/// longest-prefix-first order.
// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Shadowing index to None only disables the PatternIndex acceleration structure; the linear fallback performs the exact same longest-prefix-first match.")]
fn delegate(
    entries: &[(String, Catalog)],
    index: Option<&PatternIndex>,
    key: &str,
    matches: fn(&str, &str) -> bool,
    resolve: fn(&Catalog, &str) -> Option<String>,
) -> ControlFlow<Option<String>> {
    let Some(index) = index else {
        let mut matching = false;
        for (pattern, catalog) in entries {
            if matches(key, pattern) {
                matching = true;
                if let Some(value) = resolve(catalog, key) {
                    return ControlFlow::Break(Some(value));
                }
            }
        }
        return if matching {
            ControlFlow::Break(None)
        } else {
            ControlFlow::Continue(())
        };
    };
    let mut matching = false;
    let result = index.for_each_match(entries, key, false, matches, |row| {
        matching = true;
        resolve(&entries[row].1, key).map_or(ControlFlow::Continue(()), ControlFlow::Break)
    });
    match result {
        ControlFlow::Break(value) => ControlFlow::Break(Some(value)),
        ControlFlow::Continue(()) if matching => ControlFlow::Break(None),
        ControlFlow::Continue(()) => ControlFlow::Continue(()),
    }
}

/// Push a `(key, value)` entry when both are present.
fn push(into: &mut Vec<(String, String)>, key: Option<Cow<'_, str>>, value: Option<String>) {
    if let (Some(k), Some(v)) = (key, value) {
        into.push((k.into_owned(), v));
    }
}

/// Join a base URI with a possibly-relative reference (absolute references are returned as-is).
fn join_base(base: &str, reference: &str) -> String {
    let base = normalize_uri_reference(base);
    let reference = normalize_uri_reference(reference);
    if base.is_empty() || (is_absolute(&reference) && !reference.starts_with('/')) {
        return reference.into_owned();
    }
    uri::resolve(&base, &reference)
}

/// Join a base URI with a possibly-relative reference while preserving whether the raw base or
/// reference contained control/format characters prior to percent-encoding.
fn join_base_checked(base: &str, base_has_control: bool, reference: &str) -> (String, bool) {
    let ref_has_control = uri::has_control_characters(reference);
    let norm_ref = normalize_uri_reference(reference);
    // #[gamma::skip(logical.or_remove_left, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    let replaces_base = base.is_empty() || (is_absolute(&norm_ref) && !norm_ref.starts_with('/'));
    let joined = if replaces_base {
        norm_ref.into_owned()
    } else {
        let norm_base = normalize_uri_reference(base);
        uri::resolve(&norm_base, &norm_ref)
    };
    let has_control = if replaces_base {
        ref_has_control
    } else {
        base_has_control || ref_has_control
    };
    (joined, has_control)
}

fn normalize_public_id(value: &str) -> Cow<'_, str> {
    if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Already normalized public identifiers are unchanged by the allocating normalization path; Cow ownership is private and no logical budget is charged.")]
    !value.starts_with(' ')
        && !value.ends_with(' ')
        && !value.contains(
            // #[gamma::skip(collection.reverse_array, tag="equivalent", reason="Character-pattern order cannot change whitespace membership.")]
            ['\t', '\r', '\n'],
        )
        && !value.contains(
            // #[gamma::skip(literal.str_to_empty, tag="equivalent", reason="Every string contains the empty pattern, so this only selects the full normalization path, which leaves already-normalized public IDs unchanged.")]
            "  ",
        )
    {
        return Cow::Borrowed(value);
    }
    let mut normalized = String::with_capacity(value.len());
    for word in value
        .split(
            // #[gamma::skip(collection.reverse_array, tag="equivalent", reason="Splitting on a set of whitespace characters does not depend on the pattern-array order.")]
            [' ', '\t', '\r', '\n'],
        )
        .filter(|word| !word.is_empty())
    {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.push_str(word);
    }
    Cow::Owned(normalized)
}

fn normalize_uri_reference(value: &str) -> Cow<'_, str> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let excluded = |byte: u8| {
        byte <= b' '
            || byte >= 0x7f
            || matches!(
                byte,
                b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}'
            )
    };
    let Some(first) = value.bytes().position(excluded) else {
        return Cow::Borrowed(value);
    };
    let extra =
        // #[gamma::skip(arith.mul_to_add, arith.mul_to_div, literal.int_increment, literal.int_decrement, literal.int_to_zero, tag = "equivalent", reason = "This linear capacity estimate is only a reservation hint; String growth preserves every emitted URI byte and there is no logical allocation budget here.")]
        value.as_bytes()[first..]
        .iter()
        .filter(|&&byte| excluded(byte))
        .count()
        * 2;
    let mut normalized = String::with_capacity(
        // #[gamma::skip(arith.add_to_mul, tag = "outofmem", reason = "Multiplying URI length by the escape expansion makes a linear encoding reserve quadratic memory and can exhaust memory on ordinary large catalog entries.")]
        value.len() + extra,
    );
    normalized.push_str(&value[..first]);
    for &byte in &value.as_bytes()[first..] {
        if excluded(byte) {
            normalized.push('%');
            normalized.push(char::from(HEX[usize::from(byte >> 4)]));
            normalized.push(char::from(HEX[usize::from(byte & 0x0f)]));
        } else {
            normalized.push(char::from(byte));
        }
    }
    Cow::Owned(normalized)
}

/// Whether a URI reference is absolute (has a scheme, e.g. `file:` / `http:`, or is root-relative).
fn is_absolute(reference: &str) -> bool {
    reference.starts_with('/')
        || reference.split_once(':').is_some_and(|(scheme, _)| {
            !scheme.is_empty()
                && scheme
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        })
}

fn exact_index(entries: &[(String, String)]) -> Option<Box<[usize]>> {
    if
    // #[gamma::skip(relational.lt_to_le, cond.always_false, tag="equivalent", reason="The indexed and linear exact lookups return the same first matching catalog entry; the threshold only selects an acceleration structure.")]
    entries.len() < INDEX_MIN_ENTRIES {
        return None;
    }
    let mut index: Vec<usize> = (0..entries.len()).collect();
    index.sort_unstable_by(|&a, &b| entries[a].0.cmp(&entries[b].0).then_with(|| a.cmp(&b)));
    Some(index.into_boxed_slice())
}

fn exact(entries: &[(String, String)], index: Option<&[usize]>, key: &str) -> Option<String> {
    if let Some((first, value)) = entries.first()
        && first == key
    {
        return Some(value.clone());
    }
    if let Some(index) = index {
        let pos = index.partition_point(|&i| entries[i].0.as_str() < key);
        let i = *index.get(pos)?;
        return (entries[i].0 == key).then(|| entries[i].1.clone());
    }
    entries
        .iter()
        .find(|(k, _)| {
            #[cfg(all(test, feature = "std", feature = "dom"))]
            crate::dom::campaign_work::record(crate::dom::campaign_work::Work::CatalogLinearProbe);
            k == key
        })
        .map(|(_, v)| v.clone())
}

/// Longest matching `start`-string prefix rewrite: replace the matched prefix with the entry's
/// rewrite prefix.
///
/// A start string matches only at a component boundary, so `http://example.org` does not
/// match `http://example.org.test/` or `http://example.org@host/`.
// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Shadowing index to None only disables the PatternIndex acceleration structure; the linear fallback performs the exact same longest-prefix match.")]
fn rewrite(
    entries: &[(String, String)],
    index: Option<&PatternIndex>,
    key: &str,
) -> Option<String> {
    let (prefix, remainder) = if let Some(index) = index {
        let ControlFlow::Break(row) =
            index.for_each_match(entries, key, false, starts_at_boundary, ControlFlow::Break)
        else {
            return None;
        };
        let (start, prefix) = &entries[row];
        (prefix, &key[start.len()..])
    } else {
        entries.iter().find_map(|(start, prefix)| {
            let remainder = key.strip_prefix(start)?;
            rewrite_boundary(start, remainder).then_some((prefix, remainder))
        })?
    };
    if !safe_rewrite_suffix(remainder) || crosses_prefix_boundary(prefix, remainder) {
        return None;
    }
    let mut out = prefix.clone();
    out.push_str(remainder);
    Some(out)
}

/// Whether `key` starts with `start` at a component boundary, the match rule shared by the
/// `rewrite*` and `delegate*` entries for system identifiers and URIs.
fn starts_at_boundary(key: &str, start: &str) -> bool {
    key.strip_prefix(start)
        .is_some_and(|remainder| rewrite_boundary(start, remainder))
}

/// Whether a `delegateSystem` or `delegateURI` start string matches `key`. An empty start string
/// delegates every identifier.
fn delegate_starts_at_boundary(key: &str, start: &str) -> bool {
    start.is_empty() || starts_at_boundary(key, start)
}

fn rewrite_boundary(start: &str, remainder: &str) -> bool {
    remainder.is_empty()
        || start.ends_with(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Character-pattern array order cannot change delimiter membership.")]
            ['/', '?', '#', ':'],
        )
        || remainder.starts_with(
            // #[gamma::skip(collection.reverse_array, tag="equivalent", reason="Pattern-array order does not change delimiter membership.")]
            ['/', '?', '#'],
        )
}

/// Whether `remainder` would extend the last component of `prefix`, such as its host, port, or
/// final path segment, instead of starting a new path segment, query, or fragment.
fn crosses_prefix_boundary(prefix: &str, remainder: &str) -> bool {
    !prefix.ends_with(
        // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Character-pattern array order cannot change delimiter membership.")]
        ['/', '?', '#'],
    ) && !remainder.is_empty()
        && !remainder.starts_with(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Character-pattern array order cannot change delimiter membership.")]
            ['/', '?', '#'],
        )
}

fn safe_rewrite_suffix(suffix: &str) -> bool {
    if suffix.as_bytes().contains(&b'\\')
        || suffix
            .as_bytes()
            .windows(3)
            .any(|bytes| bytes.eq_ignore_ascii_case(b"%5c"))
    {
        return false;
    }
    let path_end = suffix
        .find(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "String pattern arrays match either delimiter; their order does not change the first matching byte.")]
            ['?', '#'],
        )
        .unwrap_or(suffix.len());
    let bytes = &suffix.as_bytes()[..path_end];
    let mut index = 0;
    let mut dots = 0;
    let mut only_dots = true;
    while index < bytes.len() {
        let mut byte = bytes[index];
        if byte == b'%' && index + 2 < bytes.len() {
            let decoded = match (
                // #[gamma::skip(string.lower_to_upper, tag = "equivalent", reason = "Only numeric first nibble two matches either decoded escape; case conversion cannot change two and no letter can become two.")]
                bytes[index + 1].to_ascii_lowercase(),
                bytes[index + 2].to_ascii_lowercase(),
            ) {
                (b'2', b'e') => Some(b'.'),
                (b'2', b'f') => Some(b'/'),
                _ => None,
            };
            if let Some(decoded) = decoded {
                byte = decoded;
                index += 2;
            }
        }
        match byte {
            b'/' => {
                if only_dots && matches!(dots, 1 | 2) {
                    return false;
                }
                dots = 0;
                only_dots = true;
            }
            b'.' => dots += 1,
            _ =>
            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The boolean default is exactly the existing assigned false value.")]
            {
                only_dots = false;
            }
        }
        index += 1;
    }
    !only_dots || !matches!(dots, 1 | 2)
}

/// Longest matching suffix: the entry's URI when `key` ends with its suffix string.
#[inline]
// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Shadowing index to None only disables the PatternIndex acceleration structure; the linear fallback returns the exact same first matching suffix.")]
fn suffix(entries: &[(String, String)], index: Option<&PatternIndex>, key: &str) -> Option<String> {
    let ((pattern, value), remaining) = entries.split_first()?;
    if key.ends_with(pattern) {
        return Some(value.clone());
    }
    let Some(index) = index else {
        return remaining
            .iter()
            .find(|(pattern, _)| key.ends_with(pattern))
            .map(|(_, value)| value.clone());
    };
    indexed_suffix(entries, index, key)
}

#[inline(never)]
fn indexed_suffix(entries: &[(String, String)], index: &PatternIndex, key: &str) -> Option<String> {
    let ControlFlow::Break(row) = index.for_each_match(
        entries,
        key,
        true,
        |key, pattern| key.ends_with(pattern),
        ControlFlow::Break,
    ) else {
        return None;
    };
    Some(entries[row].1.clone())
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::format_collect,
        clippy::unwrap_used,
        clippy::panic,
        reason = "test code"
    )]

    use super::{Loader, MAX_CATALOG_LOADS, is_absolute, join_base};

    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;

    #[test]
    fn hardened_options_prohibit_dtds_in_root_and_linked_catalogs() {
        let dtd = "<!DOCTYPE catalog><catalog/>";
        let options = super::CatalogOptions::new();
        let error = super::Catalog::parse_with_options(dtd, &options, |_| Ok(None)).unwrap_err();
        assert!(error.is_dtd_prohibited());
        let error = super::Catalog::parse_with_options(
            "<catalog><nextCatalog catalog='child'/></catalog>",
            &options,
            |_| Ok(Some(dtd.into())),
        )
        .unwrap_err();
        assert!(error.is_dtd_prohibited());
        let permissive = options.with_reader_options(crate::stream::ReaderOptions::default());
        super::Catalog::parse_with_options(dtd, &permissive, |_| Ok(None))
            .expect("explicit permissive settings allow the DTD");
    }

    #[test]
    fn linked_catalogs_share_entry_and_byte_budgets() {
        let root = "<catalog><nextCatalog catalog='child'/></catalog>";
        let child = "<catalog><uri name='x' uri='local'/></catalog>";
        let options = super::CatalogOptions::new().with_max_entries(3);
        super::Catalog::parse_with_options(child, &options, |_| Ok(None))
            .expect("the child alone fits the entry allowance");
        let error = super::Catalog::parse_with_options(root, &options, |_| Ok(Some(child.into())))
            .unwrap_err();
        assert_eq!(error.context(), Some("catalog entry budget exhausted"));
        let options = super::CatalogOptions::new().with_max_total_bytes(root.len() + child.len());
        super::Catalog::parse_with_options(root, &options, |_| Ok(None))
            .expect("the root alone fits the byte allowance");
        super::Catalog::parse_with_options(child, &options, |_| Ok(None))
            .expect("the child alone fits the byte allowance");
        let error = super::Catalog::parse_with_options(root, &options, |_| Ok(Some(child.into())))
            .unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
    }

    #[test]
    fn inherited_base_copies_cannot_bypass_the_aggregate_byte_budget() {
        let xml = format!(
            "<catalog xml:base='{}'>{}</catalog>",
            "a".repeat(64),
            "<group/>".repeat(8)
        );
        let options = super::CatalogOptions::new().with_max_total_bytes(1_000);
        assert!(xml.len() < options.max_total_bytes());
        let error = super::Catalog::parse_with_options(&xml, &options, |_| Ok(None)).unwrap_err();
        assert_eq!(error.context(), Some("catalog byte budget exhausted"));
    }

    fn collect_with(
        xml: &str,
        events: bool,
        mut resolver: impl FnMut(&str) -> crate::Result<Option<String>>,
    ) -> crate::Result<super::Catalog> {
        let mut loader = Loader {
            events,
            ..Loader::new(
                &mut resolver,
                super::CatalogOptions::new()
                    .with_reader_options(crate::stream::ReaderOptions::default()),
            )
        };
        super::Catalog::parse_with(xml, &mut loader)
    }

    #[test]
    fn public_identifier_whitespace_is_normalized_in_queries_and_document_backed_catalogs() {
        let xml = "<catalog xmlns='urn:oasis:names:tc:entity:xmlns:xml:catalog'><public publicId=' &#x9;A  B&#xA; ' uri='resolved.xml'/></catalog>";
        for events in [false, true] {
            let catalog = collect_with(xml, events, |_| Ok(None)).expect("catalog");
            for query in ["A B", "A\tB", "A\rB", "A\nB"] {
                assert_eq!(
                    catalog.resolve_public(query).as_deref(),
                    Some("resolved.xml"),
                    "events={events}, query={query:?}"
                );
            }
        }
    }

    #[cfg(all(feature = "std", feature = "readwrite-dom"))]
    #[test]
    fn catalog_collection_uses_the_selected_identity_free_or_document_backed_pipeline() {
        let xml = "<catalog xmlns='urn:oasis:names:tc:entity:xmlns:xml:catalog'><nextCatalog catalog='sub.xml'/></catalog>";
        let sub = "<catalog xmlns='urn:oasis:names:tc:entity:xmlns:xml:catalog'><uri name='urn:key' uri='resolved.xml'/></catalog>";
        let catalog = crate::dom::DocTag::with_identity_exhausted(|| {
            collect_with(xml, true, |_| Ok(Some(sub.to_string())))
        })
        .expect("event collection never mints a document identity");
        assert_eq!(
            catalog.resolve_uri("urn:key").as_deref(),
            Some("resolved.xml")
        );
        let error = crate::dom::DocTag::with_identity_budget(1, || {
            collect_with(xml, false, |_| Ok(Some(sub.to_string())))
        })
        .unwrap_err();
        assert_eq!(error.context(), Some("document identity capacity exceeded"));
        let result = crate::dom::DocTag::with_identity_exhausted(|| {
            super::Catalog::parse(xml, |_| Ok(Some(sub.to_string())))
        });
        assert_eq!(
            result
                .expect("event collection is identity-free")
                .resolve_uri("urn:key")
                .as_deref(),
            Some("resolved.xml")
        );
    }

    #[cfg(all(feature = "std", feature = "dom"))]
    #[test]
    fn exact_catalog_lookups_use_the_built_index_instead_of_scanning_late_entries() {
        use crate::dom::campaign_work::{self, Work};
        let entries: Vec<_> = (0..1024)
            .map(|key| (format!("key{key:04}"), format!("value{key}")))
            .collect();
        let index = super::exact_index(&entries).expect("large exact table is indexed");
        let (found, work) =
            campaign_work::observe(|| super::exact(&entries, Some(&index), "key1023"));
        assert_eq!(found.as_deref(), Some("value1023"));
        assert!(!work.contains_key(&Work::CatalogLinearProbe));
        let (found, work) = campaign_work::observe(|| super::exact(&entries, None, "key1023"));
        assert_eq!(found.as_deref(), Some("value1023"));
        assert_eq!(work.get(&Work::CatalogLinearProbe), Some(&1024));
    }

    #[test]
    fn preparing_catalog_rules_releases_collection_slack_without_changing_longest_matches() {
        let mut catalog = super::Catalog::default();
        for entries in [
            &mut catalog.rewrite_systems,
            &mut catalog.rewrite_uris,
            &mut catalog.system_suffixes,
            &mut catalog.uri_suffixes,
        ] {
            entries.reserve(4096);
            entries.extend([
                ("urn:short".to_string(), "short.xml".to_string()),
                ("urn:longer".to_string(), "long.xml".to_string()),
            ]);
        }
        catalog.prepare();
        for entries in [
            &catalog.rewrite_systems,
            &catalog.rewrite_uris,
            &catalog.system_suffixes,
            &catalog.uri_suffixes,
        ] {
            assert_eq!(entries.capacity(), entries.len());
        }
        assert_eq!(
            catalog.resolve_uri("urn:longer").as_deref(),
            Some("long.xml")
        );
    }

    #[test]
    fn absolute_references_and_references_without_a_base_keep_dot_segments() {
        for (base, reference, expected) in [
            ("", "a/../b", "a/../b"),
            (
                "https://base.test/dir/catalog.xml",
                "https://other.test/a/../b",
                "https://other.test/a/../b",
            ),
            (
                "https://base.test/dir/catalog.xml",
                "../b",
                "https://base.test/b",
            ),
        ] {
            assert_eq!(join_base(base, reference), expected);
            let xml = format!(
                "<catalog xml:base='{base}'><system systemId='key' uri='{reference}'/></catalog>"
            );
            for events in [false, true] {
                let catalog = collect_with(&xml, events, |_| Ok(None)).unwrap();
                assert_eq!(catalog.resolve_system("key").as_deref(), Some(expected));
            }
        }
    }

    #[test]
    fn indexed_rewrites_and_suffixes_keep_precedence_and_reject_unsafe_longest_matches() {
        use super::Catalog;
        use alloc::vec;

        let mut catalog = Catalog {
            rewrite_systems: vec![
                ("https://source.test/a/long/".into(), "file:///long/".into()),
                (
                    "https://source.test/a/long/".into(),
                    "file:///ignored/".into(),
                ),
                ("https://source.test/a/".into(), "file:///short/".into()),
            ],
            system_suffixes: vec![
                ("/long/item.xsd".into(), "long.xsd".into()),
                ("/long/item.xsd".into(), "ignored.xsd".into()),
                ("/item.xsd".into(), "short.xsd".into()),
                (String::new(), "empty.xsd".into()),
            ],
            ..Catalog::default()
        };
        for index in 0..64 {
            catalog
                .rewrite_systems
                .push((format!("https://unused.test/{index:04}/"), "unused/".into()));
            catalog
                .system_suffixes
                .push((format!("/unused{index:04}.xsd"), "unused.xsd".into()));
        }
        catalog.rewrite_uris = catalog.rewrite_systems.clone();
        catalog.uri_suffixes = catalog.system_suffixes.clone();
        catalog.prepare();
        assert!(catalog.pattern_indexes.is_some());
        let mut linear = catalog.clone();
        linear.pattern_indexes = None;
        for (query, expected) in [
            (
                "https://source.test/a/long/item.xsd",
                "file:///long/item.xsd",
            ),
            ("https://source.test/a/item.xsd", "file:///short/item.xsd"),
            ("https://mirror.test/long/item.xsd", "long.xsd"),
            ("https://mirror.test/item.xsd", "short.xsd"),
            ("https://mirror.test/none", "empty.xsd"),
        ] {
            assert_eq!(catalog.resolve_system(query).as_deref(), Some(expected));
            assert_eq!(catalog.resolve_uri(query).as_deref(), Some(expected));
            assert_eq!(catalog.resolve_system(query), linear.resolve_system(query));
            assert_eq!(catalog.resolve_uri(query), linear.resolve_uri(query));
        }
        for entries in [&mut catalog.rewrite_systems, &mut catalog.rewrite_uris] {
            entries
                .iter_mut()
                .find(|(key, _)| key == "https://source.test/a/long/")
                .unwrap()
                .1 = "file:///blocked".into();
        }
        assert_eq!(
            catalog
                .resolve_system("https://source.test/a/long/item.xsd")
                .as_deref(),
            Some("long.xsd")
        );
        assert_eq!(
            catalog
                .resolve_uri("https://source.test/a/long/item.xsd")
                .as_deref(),
            Some("long.xsd")
        );
    }

    #[test]
    fn indexed_delegates_keep_duplicate_order_and_remain_authoritative_after_misses() {
        use super::Catalog;
        use alloc::vec;

        let query = "https://source.test/a/long/item";
        let public = "-//Ex\u{e9}mple//DTD Items//EN";
        let mapping = |value: &str| Catalog {
            systems: vec![(query.into(), value.into())],
            uris: vec![(query.into(), value.into())],
            publics: vec![(public.into(), value.into())],
            ..Catalog::default()
        };
        let mut catalog = Catalog {
            delegate_systems: vec![
                ("https://source.test/a/long/".into(), Catalog::default()),
                ("https://source.test/a/long/".into(), mapping("first.xml")),
                ("https://source.test/a/long/".into(), mapping("ignored.xml")),
                ("https://source.test/a/".into(), mapping("short.xml")),
            ],
            delegate_publics: vec![
                ("-//Ex\u{e9}mple//DTD ".into(), Catalog::default()),
                ("-//Ex\u{e9}mple//DTD ".into(), mapping("first.xml")),
                ("-//Ex\u{e9}mple//DTD ".into(), mapping("ignored.xml")),
                ("-//Ex\u{e9}mple".into(), mapping("short.xml")),
            ],
            next: vec![Catalog {
                systems: vec![("https://source.test/a/missing".into(), "wrong.xml".into())],
                uris: vec![("https://source.test/a/missing".into(), "wrong.xml".into())],
                publics: vec![("-//Ex\u{e9}mple//DTD Missing".into(), "wrong.xml".into())],
                ..Catalog::default()
            }],
            ..Catalog::default()
        };
        for index in 0..64 {
            catalog.delegate_systems.push((
                format!("https://unused.test/{index:04}/"),
                Catalog::default(),
            ));
            catalog
                .delegate_publics
                .push((format!("-//Unused {index:04}//"), Catalog::default()));
        }
        catalog.delegate_uris = catalog.delegate_systems.clone();
        catalog.prepare();
        assert!(catalog.pattern_indexes.is_some());
        let mut linear = catalog.clone();
        linear.pattern_indexes = None;
        assert_eq!(catalog.resolve_system(query).as_deref(), Some("first.xml"));
        assert_eq!(catalog.resolve_uri(query).as_deref(), Some("first.xml"));
        assert_eq!(catalog.resolve_public(public).as_deref(), Some("first.xml"));
        for key in [query, "https://source.test/a/missing", "https://else.test/"] {
            assert_eq!(catalog.resolve_system(key), linear.resolve_system(key));
            assert_eq!(catalog.resolve_uri(key), linear.resolve_uri(key));
        }
        for key in [public, "-//Ex\u{e9}mple//DTD Missing", "-//Other"] {
            assert_eq!(catalog.resolve_public(key), linear.resolve_public(key));
        }
        assert_eq!(
            catalog.resolve_system("https://source.test/a/missing"),
            None
        );
        assert_eq!(catalog.resolve_uri("https://source.test/a/missing"), None);
        assert_eq!(catalog.resolve_public("-//Ex\u{e9}mple//DTD Missing"), None);
    }

    #[test]
    fn prepared_exact_indexes_preserve_normalized_order_and_duplicate_precedence() {
        let count = super::INDEX_MIN_ENTRIES * 2 + 1;
        let entries: Vec<_> = (0..count)
            .rev()
            .map(|index| (format!("key-{}", index % 17), format!("value-{index}")))
            .collect();
        let mut catalog = super::Catalog {
            systems: entries.clone(),
            publics: entries
                .iter()
                .map(|(key, value)| (format!(" \t{key}\n "), value.clone()))
                .collect(),
            uris: entries,
            ..super::Catalog::default()
        };
        catalog.prepare();
        for (entries, index) in [
            (&catalog.systems, catalog.system_index.as_deref()),
            (&catalog.publics, catalog.public_index.as_deref()),
            (&catalog.uris, catalog.uri_index.as_deref()),
        ] {
            let index = index.expect("large exact tables must retain their lookup index");
            let mut permutation = index.to_vec();
            permutation.sort_unstable();
            assert_eq!(permutation, (0..entries.len()).collect::<Vec<_>>());
            for pair in index.windows(2) {
                assert!((&entries[pair[0]].0, pair[0]) <= (&entries[pair[1]].0, pair[1]));
            }
            for (key, _) in entries {
                let first = entries
                    .iter()
                    .find(|(candidate, _)| candidate == key)
                    .unwrap();
                assert_eq!(
                    super::exact(entries, Some(index), key).as_deref(),
                    Some(first.1.as_str())
                );
            }
        }
    }

    #[test]
    fn rewrite_suffix_checks_raw_encoded_and_query_fragment_boundaries() {
        for (suffix, expected) in [
            ("", true),
            ("ordinary/path", true),
            ("x2e", true),
            ("%", true),
            ("%2", true),
            ("p?x=/../danger", true),
            ("p#x=/../danger", true),
            ("x/../danger?query", false),
            ("x/../danger#fragment", false),
            (".../.", false),
            (".../..", false),
            ("a.b/..", false),
            ("%2e", false),
            ("%2E%2e", false),
            ("%2e%2fchild", false),
            ("a%2F..%2fb", false),
            ("\\", false),
            ("p?x=\\", false),
            ("%5c", false),
            ("%5C", false),
        ] {
            assert_eq!(super::safe_rewrite_suffix(suffix), expected, "{suffix}");
        }
    }

    #[test]
    fn every_nested_catalog_reference_propagates_loader_failure() {
        for entry in [
            "<nextCatalog catalog='fail.xml'/>",
            "<delegateURI uriStartString='urn:' catalog='fail.xml'/>",
            "<delegateSystem systemIdStartString='urn:' catalog='fail.xml'/>",
            "<delegatePublic publicIdStartString='id' catalog='fail.xml'/>",
        ] {
            let xml = format!("<catalog><group>{entry}</group></catalog>");
            for events in [false, true] {
                let mut calls = Vec::new();
                let error = collect_with(&xml, events, |location| {
                    calls.push(location.to_string());
                    Err(crate::Error::unsupported_feature(crate::Position::START))
                })
                .unwrap_err();
                let expected = crate::Error::unsupported_feature(crate::Position::START);
                assert_eq!(error.category(), expected.category());
                assert_eq!(error.to_string(), expected.to_string());
                assert_eq!(calls, ["fail.xml"]);
            }
        }
    }

    #[test]
    fn foreign_base_attributes_do_not_override_xml_base() {
        let xml = "<catalog xmlns:f='urn:foreign' f:base='https://example.test/wrong/' xml:base='https://example.test/real/'><uri name='item' uri='item.xml'/></catalog>";
        for events in [false, true] {
            let catalog = collect_with(xml, events, |_| panic!("no linked catalogs")).unwrap();
            assert_eq!(
                catalog.resolve_uri("item").as_deref(),
                Some("https://example.test/real/item.xml")
            );
        }
    }

    #[test]
    fn uri_reference_encoding_preserves_ascii_and_escapes_each_forbidden_byte() {
        for (source, expected) in [
            ("~", "~"),
            ("\u{7f}", "%7F"),
            ("\u{80}", "%C2%80"),
            ("\"<>\\^`{|}", "%22%3C%3E%5C%5E%60%7B%7C%7D"),
            ("{{{", "%7B%7B%7B"),
        ] {
            assert_eq!(
                super::normalize_uri_reference(source),
                expected,
                "{source:?}"
            );
        }
    }

    #[test]
    fn catalog_groups_do_not_restore_entries_below_ignored_wrappers() {
        for wrapper in [
            "<f:group><uri name='hidden' uri='hidden.xml'/></f:group>",
            "<unknown><group xml:base='nested/'><uri name='hidden' uri='hidden.xml'/></group></unknown>",
        ] {
            let xml = format!(
                "<catalog xmlns='urn:oasis:names:tc:entity:xmlns:xml:catalog' xmlns:f='urn:foreign' xml:base='https://example.test/base/'>{wrapper}<uri name='visible' uri='visible.xml'/></catalog>"
            );
            for events in [false, true] {
                let catalog = collect_with(&xml, events, |_| panic!("no linked catalogs")).unwrap();
                assert_eq!(catalog.resolve_uri("hidden"), None, "{wrapper}");
                assert_eq!(
                    catalog.resolve_uri("visible").as_deref(),
                    Some("https://example.test/base/visible.xml")
                );
            }
        }
    }

    #[test]
    fn empty_tree_and_missing_catalog_targets_do_not_call_the_loader() {
        #[cfg(feature = "readwrite-dom")]
        {
            let document = super::Document::new().unwrap();
            let mut resolver = |_: &str| panic!("no catalog target exists");
            let mut loader = Loader {
                events: false,
                ..Loader::new(&mut resolver, super::CatalogOptions::new())
            };
            let empty = super::Catalog::from_document(&document, "", &mut loader).unwrap();
            assert_eq!(empty.resolve_uri("missing"), None);
            assert_eq!(empty.resolve_system("missing"), None);
            assert_eq!(empty.resolve_public("missing"), None);
        };
        for events in [false, true] {
            let catalog = collect_with(
                "<catalog><nextCatalog/><delegateURI uriStartString='x'/></catalog>",
                events,
                |_| panic!("missing catalog attributes must not load a resource"),
            )
            .unwrap();
            assert_eq!(catalog.resolve_uri("x"), None);
        }
    }

    #[test]
    fn event_collection_matches_tree_entries_and_depth_first_callbacks() {
        use alloc::format;
        let xml = r#"<!DOCTYPE foreign [<!ENTITY file "expanded.xml">]>
            <foreign xmlns="urn:foreign" xml:base="https://example.test/root/">
              <c:group xmlns:c="urn:oasis:names:tc:entity:xmlns:xml:catalog" xml:base="../group/">
                <c:uri name="duplicate" uri="first"/>
                <c:group xml:base="inner/"><c:uri name="entity" uri="&file;"/></c:group>
                <c:delegateURI catalog="missing-prefix.xml"/>
                <c:nextCatalog catalog="child.xml"/>
                <c:uri name="duplicate" uri="last"/>
                <c:system systemId="system" uri="system.xml"/>
                <c:public publicId="public" uri="public.xml"/>
                <c:rewriteSystem systemIdStartString="sys:" rewritePrefix="rewritten/"/>
                <c:rewriteURI uriStartString="uri:" rewritePrefix="rewritten/"/>
                <c:systemSuffix systemIdSuffix=".dtd" uri="suffix"/>
                <c:uriSuffix uriSuffix=".xml" uri="suffix"/>
                <c:delegateSystem systemIdStartString="d:" catalog="system.xml"/>
                <c:delegatePublic publicIdStartString="d:" catalog="public.xml"/>
                <c:delegateURI uriStartString="d:" catalog="uri.xml"/>
              </c:group>
              <group><uri name="ignored-namespace" uri="wrong"/></group>
              <unknown xmlns=""><uri name="ignored-wrapper" uri="wrong"/></unknown>
              <group xmlns=""><uri name="local" uri="local" xml:base="entry/"/></group>
              <nextCatalog xmlns="" catalog="last.xml"/>
            </foreign>"#;
        let mut results = Vec::new();
        for events in [false, true] {
            let mut calls = Vec::new();
            let catalog = collect_with(xml, events, |href| {
                calls.push(href.to_string());
                if href.ends_with("child.xml") {
                    Ok(Some(
                        "<catalog><nextCatalog catalog='grandchild.xml'/></catalog>".into(),
                    ))
                } else {
                    Ok(Some(
                        "<catalog><uri name='d:value' uri='delegated'/></catalog>".into(),
                    ))
                }
            })
            .unwrap();
            assert_eq!(
                catalog.resolve_uri("duplicate").as_deref(),
                Some("https://example.test/group/first")
            );
            assert_eq!(
                catalog.resolve_uri("entity").as_deref(),
                Some("https://example.test/group/inner/expanded.xml")
            );
            assert_eq!(
                catalog.resolve_uri("local").as_deref(),
                Some("https://example.test/root/entry/local")
            );
            assert_eq!(catalog.resolve_uri("ignored-wrapper"), None);
            assert_eq!(catalog.resolve_uri("ignored-namespace"), None);
            assert_eq!(calls[2], "https://example.test/group/grandchild.xml");
            results.push((format!("{catalog:?}"), calls));
        }
        assert_eq!(results[0], results[1]);
    }

    #[test]
    fn event_collection_finishes_parsing_before_any_loader_callback() {
        for events in [false, true] {
            for xml in [
                "<catalog><nextCatalog catalog='unreachable'/></catalog><extra/>",
                "<catalog><nextCatalog catalog='unreachable'/><bad></catalog>",
            ] {
                let error =
                    collect_with(xml, events, |_| panic!("loader ran before complete parse"))
                        .unwrap_err();
                assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
            }
            let mut calls = Vec::new();
            let catalog = collect_with(
                "<catalog><nextCatalog catalog='bad'/><nextCatalog catalog='good'/></catalog>",
                events,
                |href| {
                    calls.push(href.to_string());
                    Ok(Some(if href == "bad" {
                        "<catalog><nextCatalog catalog='unreachable'/></catalog><extra/>".into()
                    } else {
                        "<catalog><uri name='ok' uri='retained'/></catalog>".into()
                    }))
                },
            )
            .unwrap();
            assert_eq!(calls, ["bad", "good"]);
            assert_eq!(catalog.resolve_uri("ok").as_deref(), Some("retained"));
        }
    }

    #[test]
    fn is_absolute_requires_a_valid_scheme_or_root_slash() {
        assert!(is_absolute("http://example.com/x"));
        assert!(is_absolute("urn:isbn:123"));
        assert!(is_absolute("x+y-z.1:rest"));
        assert!(is_absolute("/root/path"));
        assert!(!is_absolute("relative/path"));
        assert!(!is_absolute("./local"));
        assert!(!is_absolute(":no-scheme"));
        assert!(!is_absolute("bad_scheme:rest"));
    }

    #[test]
    fn loader_enforces_the_exact_cumulative_limit_and_restores_its_chain() {
        let mut resolver = |_href: &str| Ok(None);
        let mut loader = Loader {
            events: false,
            ..Loader::new(&mut resolver, super::CatalogOptions::new())
        };
        for i in 0..MAX_CATALOG_LOADS {
            let href = i.to_string();
            assert!(loader.begin(&href), "load {i} must fit");
            loader.end();
        }

        assert!(!loader.begin("over-budget"));
        assert_eq!(loader.loads, MAX_CATALOG_LOADS);

        let mut fresh = Loader {
            events: false,
            ..Loader::new(&mut resolver, super::CatalogOptions::new())
        };
        assert!(fresh.begin("same"));
        assert!(!fresh.begin("same"), "an active cycle must be rejected");
        fresh.end();
        assert!(
            fresh.begin("same"),
            "a completed load must leave the active chain"
        );
    }

    #[test]
    fn prepared_longest_matches_keep_first_entry_ties() {
        let catalog = super::Catalog::parse(
            r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
              <rewriteSystem systemIdStartString="urn:source:" rewritePrefix="file:///first/"/>
              <rewriteSystem systemIdStartString="urn:source:" rewritePrefix="file:///second/"/>
              <rewriteURI uriStartString="urn:source:" rewritePrefix="file:///first/"/>
              <rewriteURI uriStartString="urn:source:" rewritePrefix="file:///second/"/>
              <systemSuffix systemIdSuffix=".xml" uri="file:///first.xml"/>
              <systemSuffix systemIdSuffix=".xml" uri="file:///second.xml"/>
              <uriSuffix uriSuffix=".xml" uri="file:///first.xml"/>
              <uriSuffix uriSuffix=".xml" uri="file:///second.xml"/>
            </catalog>"#,
            |_| Ok(None),
        )
        .unwrap();
        assert_eq!(
            catalog.resolve_system("urn:source:file"),
            Some("file:///first/file".into())
        );
        assert_eq!(
            catalog.resolve_uri("urn:source:file"),
            Some("file:///first/file".into())
        );
        assert_eq!(
            catalog.resolve_system("urn:other:file.xml"),
            Some("file:///first.xml".into())
        );
        assert_eq!(
            catalog.resolve_uri("urn:other:file.xml"),
            Some("file:///first.xml".into())
        );
    }

    #[test]
    fn resolver_load_budget_starts_at_zero_and_completed_loads_leave_the_chain() {
        use super::Catalog;
        use alloc::format;
        use alloc::string::String;
        use core::cell::RefCell;

        let entries = (0..MAX_CATALOG_LOADS)
            .map(|index| format!(r#"<nextCatalog catalog="{index}"/>"#))
            .collect::<String>();
        let source = format!("<catalog>{entries}</catalog>");
        let calls = RefCell::new(Vec::new());
        let resolver = |href: &str| {
            calls.borrow_mut().push(href.to_string());
            Ok(Some(String::from("<catalog/>")))
        };
        Catalog::parse(&source, resolver).unwrap();
        assert_eq!(calls.borrow().len(), MAX_CATALOG_LOADS);

        let duplicate =
            r#"<catalog><nextCatalog catalog="same"/><nextCatalog catalog="same"/></catalog>"#;
        let duplicate_calls = RefCell::new(0usize);
        let duplicate_resolver = |_href: &str| {
            *duplicate_calls.borrow_mut() += 1;
            Ok(Some(String::from("<catalog/>")))
        };
        Catalog::parse(duplicate, duplicate_resolver).unwrap();
        assert_eq!(*duplicate_calls.borrow(), 2);
    }

    #[test]
    fn both_collection_paths_skip_malformed_catalogs_and_propagate_resource_limits() {
        let depth = crate::stream::ReaderOptions::default().max_depth() + 1;
        let deep = format!(
            "{}{}",
            "<catalog>".repeat(depth),
            "</catalog>".repeat(depth)
        );
        let root = r#"<catalog><nextCatalog catalog="bad.xml"/><nextCatalog catalog="deep.xml"/></catalog>"#;
        for events in [false, true] {
            let error = collect_with(root, events, |href| {
                Ok(Some(if href == "bad.xml" {
                    String::from("<catalog><broken>")
                } else {
                    deep.clone()
                }))
            })
            .unwrap_err();
            assert_eq!(
                error.category(),
                crate::ErrorCategory::ResourceLimit,
                "{events}"
            );
        }
    }

    #[test]
    fn an_empty_base_leaves_relative_references_unchanged() {
        assert_eq!(
            join_base("", "relative/catalog.xml"),
            "relative/catalog.xml"
        );
    }

    #[test]
    fn both_collection_paths_normalize_catalog_uris_and_reject_control_characters() {
        for events in [false, true] {
            let mut seen = Vec::new();
            let root = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
              <nextCatalog catalog="HTTPS://TRUSTED.EXAMPLE/catalogs/%2e%2e/secret.xml"/>
              <nextCatalog catalog="https://trusted.example/catalogs/../other.xml"/>
            </catalog>"#;
            collect_with(root, events, |href| {
                seen.push(href.to_string());
                Ok(None)
            })
            .unwrap();
            assert_eq!(
                seen,
                [
                    "https://trusted.example/secret.xml",
                    "https://trusted.example/other.xml",
                ],
                "events={events}"
            );

            for bad in [
                r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"><nextCatalog catalog="https://trusted.example/bad&#x0A;.xml"/></catalog>"#,
                r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog" xml:base="https://trusted.example/dir&#x0D;/"><nextCatalog catalog="sub.xml"/></catalog>"#,
                "<catalog xmlns=\"urn:oasis:names:tc:entity:xmlns:xml:catalog\"><nextCatalog catalog=\"https://trusted.example/bidi\u{202E}.xml\"/></catalog>",
            ] {
                let mut called = false;
                let error = collect_with(bad, events, |_| {
                    called = true;
                    Ok(None)
                })
                .unwrap_err();
                assert!(!called, "events={events}, bad={bad}");
                assert!(
                    error.to_string().contains("control characters"),
                    "events={events}: {error}"
                );
            }

            // Nested catalog with control character also fails before calling resolver for the bad URI.
            let nested_parent = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"><nextCatalog catalog="https://trusted.example/sub.xml"/></catalog>"#;
            let nested_bad = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"><nextCatalog catalog="https://trusted.example/evil&#x0A;.xml"/></catalog>"#;
            let mut nested_seen = Vec::new();
            let error = collect_with(nested_parent, events, |href| {
                nested_seen.push(href.to_string());
                Ok(Some(nested_bad.to_string()))
            })
            .unwrap_err();
            assert_eq!(
                nested_seen,
                ["https://trusted.example/sub.xml"],
                "events={events}"
            );
            assert!(
                error.to_string().contains("control characters"),
                "events={events}: {error}"
            );

            // Alias cycle detection across uppercase scheme/host and %2e%2e dot segments.
            let mut loads = 0usize;
            let cycle_root = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"><nextCatalog catalog="https://trusted.example/a.xml"/></catalog>"#;
            let cycle_alias = r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog"><nextCatalog catalog="HTTPS://TRUSTED.EXAMPLE/dir/%2e%2e/a.xml"/></catalog>"#;
            collect_with(cycle_root, events, |href| {
                assert_eq!(href, "https://trusted.example/a.xml", "events={events}");
                loads += 1;
                Ok(Some(cycle_alias.to_string()))
            })
            .unwrap();
            assert_eq!(
                loads, 1,
                "alias cycle must be stopped after one load (events={events})"
            );
        }
    }

    #[test]
    fn public_identifier_lookup_normalizes_each_whitespace_boundary() {
        let catalog = super::Catalog::parse(
            "<catalog><public publicId='-//Example//DTD Test//EN' uri='test.dtd'/></catalog>",
            |_| Ok(None),
        )
        .unwrap();
        for identifier in [
            " -//Example//DTD Test//EN",
            "-//Example//DTD Test//EN ",
            "-//Example//DTD  Test//EN",
            "-//Example//DTD\tTest//EN",
            "\r\n -//Example//DTD Test//EN \n",
        ] {
            assert_eq!(
                catalog.resolve_public(identifier).as_deref(),
                Some("test.dtd"),
                "{identifier:?}"
            );
        }
    }

    #[test]
    fn query_and_fragment_rewrites_preserve_component_boundaries() {
        for delimiter in ['?', '#'] {
            let xml = format!(
                "<catalog><rewriteURI uriStartString='urn:source{delimiter}' \
                 rewritePrefix='file:///copy{delimiter}'/></catalog>"
            );
            let catalog = super::Catalog::parse(xml, |_| Ok(None)).unwrap();
            assert_eq!(
                catalog
                    .resolve_uri(format!("urn:source{delimiter}tail"))
                    .as_deref(),
                Some(format!("file:///copy{delimiter}tail").as_str()),
            );
            let catalog = super::Catalog::parse(
                "<catalog><rewriteURI uriStartString='urn:source' rewritePrefix='file:///copy'/></catalog>",
                |_| Ok(None),
            ).unwrap();
            assert_eq!(
                catalog
                    .resolve_uri(format!("urn:source{delimiter}tail"))
                    .as_deref(),
                Some(format!("file:///copy{delimiter}tail").as_str()),
            );
            assert_eq!(catalog.resolve_uri("urn:sourceevil"), None);
        }
    }

    #[test]
    fn parse_with_options_rejects_unnormalized_reader_options() {
        let options = super::CatalogOptions::new()
            .with_reader_options(crate::stream::ReaderOptions::default().with_namespaces(false));
        let error = super::Catalog::parse_with_options("<catalog/>", &options, |_| Ok(None))
            .expect_err("unnormalized reader options must be rejected");
        assert_eq!(error.category(), crate::ErrorCategory::UnsupportedFeature);
    }

    #[test]
    fn parse_with_options_enforces_exact_byte_budget_and_reader_limit_caps() {
        let empty = "<catalog/>";
        let exact = super::CatalogOptions::new().with_max_total_bytes(empty.len());
        super::Catalog::parse_with_options(empty, &exact, |_| Ok(None))
            .expect("exact document byte budget must succeed");
        let short = super::CatalogOptions::new().with_max_total_bytes(empty.len() - 1);
        assert_eq!(
            super::Catalog::parse_with_options(empty, &short, |_| Ok(None))
                .expect_err("one byte below document length must fail")
                .category(),
            crate::ErrorCategory::ResourceLimit
        );

        let tighter_doc = super::CatalogOptions::new().with_reader_options(
            crate::stream::ReaderOptions::default().with_max_document_size(empty.len() - 1),
        );
        assert_eq!(
            super::Catalog::parse_with_options(empty, &tighter_doc, |_| Ok(None))
                .expect_err("tighter ReaderOptions::max_document_size must apply")
                .category(),
            crate::ErrorCategory::ResourceLimit
        );

        // Six separate 4-byte `&lt;` runs stay under max_text_len == 5 while spending 6 entity chars.
        let entities = "<catalog><a/>&lt;<b/>&lt;<c/>&lt;<d/>&lt;<e/>&lt;<f/>&lt;</catalog>";
        let ok_entities = super::CatalogOptions::new().with_max_total_bytes(entities.len() + 6);
        super::Catalog::parse_with_options(entities, &ok_entities, |_| Ok(None))
            .expect("remaining == 6 allows six entity expansions");
        let tight_entities = super::CatalogOptions::new().with_max_total_bytes(entities.len() + 5);
        assert!(
            super::Catalog::parse_with_options(entities, &tight_entities, |_| Ok(None))
                .expect_err("remaining == 5 must cap entity_expansion_limit")
                .is_entity_limit_exceeded()
        );

        // Plain two-byte text isolates max_text_len from entity_expansion_limit.
        let text = "<catalog>ab</catalog>";
        let ok_text = super::CatalogOptions::new().with_max_total_bytes(text.len() + 2);
        super::Catalog::parse_with_options(text, &ok_text, |_| Ok(None))
            .expect("remaining == 2 allows a two-byte text run");
        let tight_text = super::CatalogOptions::new().with_max_total_bytes(text.len() + 1);
        assert_eq!(
            super::Catalog::parse_with_options(text, &tight_text, |_| Ok(None))
                .expect_err("remaining == 1 must cap max_text_len")
                .category(),
            crate::ErrorCategory::ResourceLimit
        );

        // Attribute values are charged 6x their byte length.
        let attr = "<catalog a='x'/>";
        let attr_exact = super::CatalogOptions::new().with_max_total_bytes(attr.len() + 6);
        super::Catalog::parse_with_options(attr, &attr_exact, |_| Ok(None))
            .expect("exact 6x attribute charge must succeed");
        let attr_short = super::CatalogOptions::new().with_max_total_bytes(attr.len() + 5);
        assert_eq!(
            super::Catalog::parse_with_options(attr, &attr_short, |_| Ok(None))
                .expect_err("one byte below 6x attribute charge must fail")
                .category(),
            crate::ErrorCategory::ResourceLimit
        );

        // Inherited xml:base is charged 6x its byte length on child elements.
        let base = "<catalog xml:base='b'><a/></catalog>";
        let base_exact = super::CatalogOptions::new().with_max_total_bytes(base.len() + 6 + 6);
        super::Catalog::parse_with_options(base, &base_exact, |_| Ok(None))
            .expect("exact 6x inherited base charge must succeed");
        let base_short = super::CatalogOptions::new().with_max_total_bytes(base.len() + 6 + 5);
        assert_eq!(
            super::Catalog::parse_with_options(base, &base_short, |_| Ok(None))
                .expect_err("one byte below 6x inherited base charge must fail")
                .category(),
            crate::ErrorCategory::ResourceLimit
        );
    }

    #[test]
    fn indexed_delegates_fall_through_to_next_catalog_when_no_delegate_matches() {
        use super::Catalog;
        use alloc::vec;

        let mut catalog = Catalog {
            delegate_systems: (0..64)
                .map(|index| (format!("https://d{index:02}.example/"), Catalog::default()))
                .collect(),
            next: vec![Catalog {
                systems: vec![(
                    "https://other.example/doc.dtd".into(),
                    "from-next.dtd".into(),
                )],
                ..Catalog::default()
            }],
            ..Catalog::default()
        };
        catalog.prepare();
        assert!(
            catalog
                .pattern_indexes
                .as_ref()
                .is_some_and(|indexes| indexes.delegate_systems.is_some())
        );
        assert_eq!(
            catalog
                .resolve_system("https://other.example/doc.dtd")
                .as_deref(),
            Some("from-next.dtd"),
        );
    }

    #[test]
    fn xml_base_joining_tracks_control_characters_and_replacement_boundaries() {
        // Inherited control characters propagate across relative nested xml:base values.
        let inherited_control = "<catalog xml:base='http://example.org/bad&#x200B;/'>\
            <group xml:base='sub/'><nextCatalog catalog='c.xml'/></group></catalog>";
        let error = super::Catalog::parse(inherited_control, |_| Ok(Some("<catalog/>".into())))
            .expect_err("relative xml:base must preserve control-character flag from parent base");
        assert!(error.to_string().contains("control characters"));

        // Control characters in a relative nested xml:base are recorded even on a clean parent base.
        let child_control = "<catalog xml:base='http://example.org/clean/'>\
            <group xml:base='sub&#x200B;/'><nextCatalog catalog='c.xml'/></group></catalog>";
        let error = super::Catalog::parse(child_control, |_| Ok(Some("<catalog/>".into())))
            .expect_err("relative xml:base with control characters must fail");
        assert!(error.to_string().contains("control characters"));

        // A clean scheme-absolute xml:base (starting with 'x' and ending with '/') replaces a bad parent base.
        let replaced_base = "<catalog xml:base='http://example.org/bad&#x200B;/'>\
            <group xml:base='x-clean://clean.example/dir/'><nextCatalog catalog='c.xml'/></group></catalog>";
        let mut seen = Vec::new();
        super::Catalog::parse(replaced_base, |href| {
            seen.push(href.to_string());
            Ok(Some("<catalog/>".into()))
        })
        .expect("scheme-absolute xml:base must clear parent control flag");
        assert_eq!(seen, ["x-clean://clean.example/dir/c.xml"]);

        // A root-relative xml:base ('/sub/') keeps the parent scheme/authority and its control flag.
        let root_relative = "<catalog xml:base='http://example.org/bad&#x200B;/'>\
            <group xml:base='/sub/'><nextCatalog catalog='c.xml'/></group></catalog>";
        let error = super::Catalog::parse(root_relative, |_| Ok(Some("<catalog/>".into())))
            .expect_err("root-relative xml:base must not replace parent base");
        assert!(error.to_string().contains("control characters"));

        // Replacing an empty base keeps the normalized reference without dot-segment removal until resolution.
        let unnormalized_base = "<catalog xml:base='http://example.org/a/../b'>\
            <system systemId='s' uri=''/></catalog>";
        let catalog = super::Catalog::parse(unnormalized_base, |_| Ok(None)).unwrap();
        assert_eq!(
            catalog.resolve_system("s").as_deref(),
            Some("http://example.org/a/../b")
        );
    }
}
