use alloc::{string::String, vec::Vec};
use core::fmt;
use core::slice;

use core::marker::PhantomData;

use super::derive_support::events;
use super::enum_support::Either;
use super::{
    BufferedElement, Context, ElementState, Error, EventSource, FromXmlEvents, Limit, OwnedName,
    ToXmlEvents,
};
use crate::{Interner, XmlEvent, XmlName, XmlText};
use alloc::vec;
use core::hash;

/// One part of the content of an element, in document order.
///
/// A [`MixedContent`] value holds a list of these parts.
/// The comment, CDATA, instruction, and unknown-child parts occur in input only when the [`ContentPolicy`] keeps them.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{Content, MixedContent, OwnedName, ToXmlEvents};
///
/// let note: MixedContent<String> = [
///     Content::Text("See ".into()),
///     Content::Element {
///         name: OwnedName::new(XmlName::new("ref")),
///         value: "chapter 2".into(),
///     },
///     Content::Text(" for details.".into()),
/// ]
/// .into_iter()
/// .collect();
/// let xml = note.to_xml_string(XmlName::new("note"))?;
/// assert!(xml.contains("<note>See <ref>chapter 2</ref> for details.</note>"));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Content<T> {
    /// Ordinary text. Input joins text fragments that are next to each other.
    Text(String),
    /// A child element, mapped to the type `T`.
    Element {
        /// The name of the child element.
        name: OwnedName,
        /// The value of the child element.
        value: T,
    },
    /// A CDATA section. Input keeps it only when the policy preserves CDATA.
    CData(String),
    /// A comment. Input keeps it only when the policy keeps comments and instructions.
    Comment(String),
    /// A processing instruction. Input keeps it only when the policy keeps comments and instructions.
    ProcessingInstruction {
        /// The target of the instruction.
        target: String,
        /// The data of the instruction.
        data: String,
    },
    /// A child element that does not match the root name of `T`. Input keeps it only when the policy captures unknown children.
    Unknown(BufferedElement),
}

/// A set of rules that controls which optional XML details [`MixedContent`] keeps on input.
///
/// Each constant is `false` by default. Implement the trait on your own type and set the constants that you need.
/// The library has two policies: [`PlainContent`] keeps no details and [`PreserveContent`] keeps all of them.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{Content, ContentPolicy, FromXmlEvents, MixedContent};
///
/// /// Keeps comments and instructions, but reads CDATA as text.
/// struct KeepComments;
///
/// impl ContentPolicy for KeepComments {
///     const CAPTURE_MISC: bool = true;
/// }
///
/// let text = MixedContent::<u32, KeepComments>::from_xml_str("<p>a<!--why--><![CDATA[b]]></p>")?;
/// assert!(matches!(
///     text.items(),
///     [Content::Text(a), Content::Comment(why), Content::Text(b)]
///         if a == "a" && why == "why" && b == "b"
/// ));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait ContentPolicy {
    /// If `true`, input keeps comments and processing instructions.
    const CAPTURE_MISC: bool = false;
    /// If `true`, input keeps child elements that do not match the root name of the mapped type.
    const CAPTURE_UNKNOWN: bool = false;
    /// If `true`, input keeps CDATA sections as CDATA instead of ordinary text.
    const PRESERVE_CDATA: bool = false;
}

/// The default [`ContentPolicy`], which reads text and mapped children and ignores the other details.
///
/// It ignores comments and processing instructions, and reads CDATA as ordinary text.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{Content, FromXmlEvents, MixedContent, PlainContent};
///
/// let plain =
///     MixedContent::<u32, PlainContent>::from_xml_str("<p>a<!--note--><![CDATA[b]]><?app go?></p>")?;
/// assert!(matches!(plain.items(), [Content::Text(text)] if text == "ab"));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PlainContent;
impl ContentPolicy for PlainContent {}

/// A [`ContentPolicy`] that keeps CDATA sections, comments, processing instructions, and unknown children.
///
/// Use it to read and write mixed content with as little change as possible.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{Content, FromXmlEvents, MixedContent, PreserveContent, ToXmlEvents};
///
/// let xml = "<p><![CDATA[<raw>]]><!--note--><?app go?></p>";
/// let kept = MixedContent::<u32, PreserveContent>::from_xml_str(xml)?;
/// assert!(matches!(
///     kept.items(),
///     [
///         Content::CData(raw),
///         Content::Comment(note),
///         Content::ProcessingInstruction { target, data },
///     ] if raw == "<raw>" && note == "note" && target == "app" && data == "go"
/// ));
/// assert!(kept.to_xml_string(XmlName::new("p"))?.contains(xml));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PreserveContent;
impl ContentPolicy for PreserveContent {
    const CAPTURE_MISC: bool = true;
    const CAPTURE_UNKNOWN: bool = true;
    const PRESERVE_CDATA: bool = true;
}

/// The content of an element as an ordered list of text and mapped child elements.
///
/// Use it for mixed content, such as a paragraph with text and inline elements.
/// The root name constants of `T` select the child elements that map to `T`.
/// If `T` has no root name, every child element maps to `T`.
/// To keep the other child elements, use a [`ContentPolicy`] that captures unknown children.
/// Otherwise, input returns an [`Error::UnknownField`](super::Error::UnknownField) error for them.
/// Output rejects comments, instructions, and CDATA that cannot pass through XML 1.0 without change.
/// Examples are text with a carriage return and instruction data that starts with whitespace.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{Content, FromXmlEvents, MixedContent};
///
/// let paragraph = MixedContent::<u32>::from_xml_str("<p>Order <qty>3</qty> boxes.</p>")?;
/// let parts: Vec<String> = paragraph
///     .iter()
///     .map(|part| match part {
///         Content::Text(text) => text.clone(),
///         Content::Element { name, value } => format!("{}={value}", name.as_name().local),
///         _ => String::new(),
///     })
///     .collect();
/// assert_eq!(parts, ["Order ", "qty=3", " boxes."]);
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub struct MixedContent<T, P = PlainContent> {
    items: Vec<Content<T>>,
    policy: PhantomData<fn() -> P>,
}

impl<T: fmt::Debug, P> fmt::Debug for MixedContent<T, P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.items.fmt(f)
    }
}
impl<T: Clone, P> Clone for MixedContent<T, P> {
    fn clone(&self) -> Self {
        Self::new(self.items.clone())
    }
}

impl<T, P> Default for MixedContent<T, P> {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl<T: PartialEq, P> PartialEq for MixedContent<T, P> {
    fn eq(&self, other: &Self) -> bool {
        self.items == other.items
    }
}
impl<T: Eq, P> Eq for MixedContent<T, P> {}
impl<T: hash::Hash, P> hash::Hash for MixedContent<T, P> {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        self.items.hash(state);
    }
}
impl<T, P> From<Vec<Content<T>>> for MixedContent<T, P> {
    fn from(items: Vec<Content<T>>) -> Self {
        Self::new(items)
    }
}
impl<T, P> AsRef<Vec<Content<T>>> for MixedContent<T, P> {
    fn as_ref(&self) -> &Vec<Content<T>> {
        &self.items
    }
}
impl<T, P> AsMut<Vec<Content<T>>> for MixedContent<T, P> {
    fn as_mut(&mut self) -> &mut Vec<Content<T>> {
        &mut self.items
    }
}

impl<T, P> FromIterator<Content<T>> for MixedContent<T, P> {
    fn from_iter<I: IntoIterator<Item = Content<T>>>(iter: I) -> Self {
        Self::new(iter.into_iter().collect())
    }
}

impl<T, P> Extend<Content<T>> for MixedContent<T, P> {
    fn extend<I: IntoIterator<Item = Content<T>>>(&mut self, iter: I) {
        self.items.extend(iter);
    }
}

impl<T, P> IntoIterator for MixedContent<T, P> {
    type Item = Content<T>;
    type IntoIter = vec::IntoIter<Content<T>>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl<'a, T, P> IntoIterator for &'a MixedContent<T, P> {
    type Item = &'a Content<T>;
    type IntoIter = slice::Iter<'a, Content<T>>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl<'a, T, P> IntoIterator for &'a mut MixedContent<T, P> {
    type Item = &'a mut Content<T>;
    type IntoIter = slice::IterMut<'a, Content<T>>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter_mut()
    }
}

impl<T, P> MixedContent<T, P> {
    /// Creates mixed content from a list of parts, in the order that you supply.
    #[must_use]
    pub const fn new(items: Vec<Content<T>>) -> Self {
        Self {
            items,
            policy: PhantomData,
        }
    }
    /// Returns the parts in document order.
    #[must_use]
    pub fn items(&self) -> &[Content<T>] {
        &self.items
    }

    /// Returns an iterator over the parts in document order.
    pub fn iter(&self) -> slice::Iter<'_, Content<T>> {
        self.items.iter()
    }

    /// Returns an iterator over mutable references to the parts, in document order.
    pub fn iter_mut(&mut self) -> slice::IterMut<'_, Content<T>> {
        self.items.iter_mut()
    }

    /// Returns the list of parts and drops the wrapper.
    #[must_use]
    pub fn into_inner(self) -> Vec<Content<T>> {
        self.items
    }
}

fn text<T>(
    items: &mut Vec<Content<T>>,
    value: &str,
    cdata: bool,
    context: &Context,
) -> Result<(), Error> {
    let tail = match items.last_mut() {
        Some(Content::Text(text)) if !cdata => Some(text),
        Some(Content::CData(text)) if cdata => Some(text),
        _ => None,
    };
    if let Some(tail) = tail {
        context
            .limits()
            .check(Limit::ScalarBytes, tail.len().saturating_add(value.len()))?;
        tail.push_str(value);
    } else if !value.is_empty() {
        context.collection_entries(items.len().saturating_add(1))?;
        context.limits().check(Limit::ScalarBytes, value.len())?;
        items.push(if cdata {
            Content::CData(String::from(value))
        } else {
            Content::Text(String::from(value))
        });
    }
    Ok(())
}

fn known(local: &str, namespace: Option<&str>, expected: Option<&str>, uri: Option<&str>) -> bool {
    expected.is_none_or(|name| name == local) && uri.is_none_or(|uri| namespace == Some(uri))
}

#[cfg(test)]
mod dec10_regressions {
    use super::*;
    use crate::serialization::Limits;

    #[test]
    fn dec10_first_mixed_text_item_fits_exact_collection_limit_but_not_short_scalar_limit() {
        let mut values: Vec<Content<()>> = Vec::new();
        text(
            &mut values,
            "a",
            false,
            &Context::new(
                Limits::default()
                    .with_collection_entries(1)
                    .with_scalar_bytes(1),
            ),
        )
        .expect("one text item fits one slot");
        assert!(matches!(&*values, [Content::Text(value)] if value == "a"));
        let mut values: Vec<Content<()>> = Vec::new();
        assert!(matches!(
            text(
                &mut values,
                "ab",
                false,
                &Context::new(Limits::default().with_scalar_bytes(1))
            ),
            Err(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 1
            })
        ));
        let value: Content<()> = Content::Text(String::from("ab"));
        assert!(matches!(
            part(
                &value,
                &Context::new(Limits::default().with_scalar_bytes(1))
            ),
            Err(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 1
            })
        ));
    }
}

#[cfg(test)]
mod campaign_helpers {
    use super::*;
    use crate::serialization::Limits;
    use alloc::string::ToString as _;
    use alloc::vec;

    #[test]
    fn campaign_mixed_names_respect_independent_local_and_namespace_filters() {
        assert!(known("a", Some("urn:a"), Some("a"), Some("urn:a")));
        assert!(!known("a", None, Some("a"), Some("urn:a")));
        assert!(!known("a", Some("urn:b"), Some("a"), Some("urn:a")));
        assert!(!known("b", Some("urn:a"), Some("a"), Some("urn:a")));
        assert!(known("anything", Some("urn:a"), None, Some("urn:a")));
        assert!(known("a", None, Some("a"), None));
    }

    #[test]
    fn campaign_mixed_text_coalesces_only_same_kind_and_checks_combined_bytes() {
        let context = Context::new(Limits::default().with_scalar_bytes(3));
        let mut items: Vec<Content<()>> = vec![Content::CData(String::from("a"))];
        text(&mut items, "b", false, &context).expect("separate text");
        assert!(matches!(&*items, [Content::CData(a), Content::Text(b)] if a == "a" && b == "b"));
        text(&mut items, "cd", false, &context).expect("exact limit");
        assert!(matches!(&items[1], Content::Text(value) if value == "bcd"));
        assert!(matches!(
            text(&mut items, "e", false, &context),
            Err(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 3
            })
        ));
        let mut items: Vec<Content<()>> = vec![Content::CData(String::from("a"))];
        text(&mut items, "bc", true, &context).expect("exact cdata limit");
        assert!(matches!(&*items, [Content::CData(value)] if value == "abc"));
        text(&mut items, "d", true, &context).expect_err("combined cdata bytes");
    }

    #[test]
    fn campaign_mixed_child_depth_preserves_nonzero_error_index() {
        let mut context = Context::new(Limits::default().with_depth(1));
        check_child_depth(&context, 7).expect("one more level");
        context.enter_element().expect("parent");
        let error = check_child_depth(&context, 7).expect_err("child too deep");
        assert!(error.to_string().starts_with("[7]: "));
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::Depth,
                maximum: 1
            }
        ));
    }

    #[test]
    fn campaign_misc_format_errors_are_returned_for_comments_and_instruction_targets() {
        let context = Context::new(Limits::default());
        for value in [
            Content::<()>::Comment(String::from("\u{1}")),
            Content::<()>::ProcessingInstruction {
                target: String::from("\u{1}"),
                data: String::new(),
            },
        ] {
            assert!(matches!(part(&value, &context), Err(Error::Mapping(_))));
        }
    }
}

fn push_misc_event<T, P: ContentPolicy>(
    values: &mut Vec<Content<T>>,
    event: &XmlEvent<'_>,
    index: usize,
    text_bytes: &mut usize,
    context: &Context,
) -> Result<(), Error> {
    match event {
        XmlEvent::Text(value) | XmlEvent::CData(value) => {
            *text_bytes = context
                .limits()
                .add_scalar_bytes(*text_bytes, value.as_str().len())?;
            text(
                values,
                value.as_str(),
                P::PRESERVE_CDATA && matches!(event, XmlEvent::CData(_)),
                context,
            )
        }
        XmlEvent::Comment(value) if P::CAPTURE_MISC => {
            context.collection_entries(index.saturating_add(1))?;
            context
                .limits()
                .check(Limit::ScalarBytes, value.as_str().len())?;
            values.push(Content::Comment(String::from(value.as_str())));
            Ok(())
        }
        XmlEvent::ProcessingInstruction { target, data } if P::CAPTURE_MISC => {
            context.collection_entries(index.saturating_add(1))?;
            context.limits().check(
                Limit::ScalarBytes,
                target.as_str().len().saturating_add(data.as_str().len()),
            )?;
            values.push(Content::ProcessingInstruction {
                target: String::from(target.as_str()),
                data: String::from(data.as_str()),
            });
            Ok(())
        }
        XmlEvent::Comment(_) | XmlEvent::ProcessingInstruction { .. } => Ok(()),
        _ => Err(Error::mapping("unexpected mixed content").at_index(index)),
    }
}

impl<T: FromXmlEvents, P: ContentPolicy> FromXmlEvents for MixedContent<T, P> {
    fn element_state() -> impl ElementState<Self> {
        let mut started = false;
        let mut items = Some(Vec::new());
        let mut active = None;
        let mut capture = None;
        let mut buffered_bytes = 0usize;
        let mut text_bytes = 0usize;
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            if !started {
                events::reject_nil(event, names)?;
                if !matches!(event, XmlEvent::StartElement { .. }) {
                    return Err(Error::mapping("expected mixed-content wrapper"));
                }
                started = true;
                return Ok(None);
            }
            let values = items
                .as_mut()
                .ok_or_else(|| Error::mapping("mixed content is already complete"))?;
            let index = values.len();
            if active.is_none() && capture.is_none() {
                match event {
                    XmlEvent::EndElement { .. } => return Ok(items.take().map(Self::new)),
                    XmlEvent::StartElement {
                        name: lexical,
                        expanded,
                        ..
                    } => {
                        context.collection_entries(index.saturating_add(1))?;
                        let child_name =
                            super::buffered_element::xml_name(*lexical, *expanded, names);
                        if known(
                            child_name.local,
                            child_name.namespace,
                            T::ROOT_LOCAL,
                            T::ROOT_NAMESPACE,
                        ) {
                            active = Some((OwnedName::new(child_name), T::element_state()));
                        } else if P::CAPTURE_UNKNOWN {
                            let local =
                                super::unknown_children::capture_context(context, buffered_bytes)
                                    .map_err(|error| error.at_index(index))?;
                            capture = Some((BufferedElement::element_state(), local));
                        } else {
                            return Err(
                                Error::UnknownField(String::from(child_name.local)).at_index(index)
                            );
                        }
                    }
                    _ => {
                        push_misc_event::<T, P>(values, event, index, &mut text_bytes, context)?;
                        return Ok(None);
                    }
                }
            }
            if let Some((_, state)) = &mut active {
                if let Some(value) = state
                    .push(event, names, context)
                    .map_err(|error| error.at_index(index))?
                    && let Some((name, _)) = active.take()
                {
                    values.push(Content::Element { name, value });
                }
            } else if let Some((state, local)) = &mut capture
                && let Some(value) = state.push(event, names, local).map_err(|error| {
                    super::unknown_children::capture_error(error, context).at_index(index)
                })?
            {
                buffered_bytes = buffered_bytes.saturating_add(value.buffered_bytes());
                context
                    .limits()
                    .check(Limit::BufferedBytes, buffered_bytes)
                    .map_err(|error| error.at_index(index))?;
                values.push(Content::Unknown(value));
                capture = None;
            }
            Ok(None)
        }
    }
}

enum Part<'a, T> {
    Event(XmlEvent<'static>),
    Element(&'a OwnedName, &'a T),
    Unknown(&'a BufferedElement),
}

fn part<'a, T>(value: &'a Content<T>, context: &Context) -> Result<Part<'a, T>, Error> {
    let text = |value: &str| {
        let mut text = String::new();
        context.format(&value, &mut text)?;
        Ok::<_, Error>(XmlText::from(text))
    };
    let event = match value {
        Content::Element { name, value } => return Ok(Part::Element(name, value)),
        Content::Unknown(value) => return Ok(Part::Unknown(value)),
        Content::Text(value) => XmlEvent::Text(text(value)?),
        Content::CData(value) => XmlEvent::CData(text(value)?),
        Content::Comment(value) => XmlEvent::Comment(text(value)?),
        Content::ProcessingInstruction { target, data } => {
            context
                .limits()
                .check(Limit::ScalarBytes, target.len().saturating_add(data.len()))?;
            XmlEvent::ProcessingInstruction {
                target: text(target)?,
                data: text(data)?,
            }
        }
    };
    super::buffered_element::validate_misc(&event)?;
    Ok(Part::Event(event))
}

fn check_child_depth(context: &Context, index: usize) -> Result<(), Error> {
    context
        .limits()
        .check(Limit::Depth, context.depth().saturating_add(1))
        .map_err(|error| error.at_index(index))
}

impl<T: ToXmlEvents, P> ToXmlEvents for MixedContent<T, P> {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let mut phase = 0;
        let mut index = 0usize;
        let mut child = None;
        move |names: &mut Interner, text: &mut String, context: &mut Context| {
            if phase == 0 {
                context
                    .limits()
                    .check(Limit::Depth, context.depth().saturating_add(1))?;
                phase = 1;
                return events::start(name, Vec::new(), names).map(Some);
            }
            while phase == 1 {
                let source = match &mut child {
                    Some(source) => source,
                    slot @ None => {
                        let Some(value) = self.items.get(index) else {
                            phase =
                                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Phases two and three are both terminal; mixed-content event generation only runs at phases zero and one.")]
                                2;
                            return events::end(name, names).map(Some);
                        };
                        context
                            .collection_entries(index.saturating_add(1))
                            .map_err(|error| error.at_index(index))?;
                        let source =
                            match part(value, context).map_err(|error| error.at_index(index))? {
                                Part::Event(event) => {
                                    index += 1;
                                    return Ok(Some(event));
                                }
                                Part::Element(name, value) => {
                                    check_child_depth(context, index)?;
                                    Either::Left(value.element_source(name.as_name()))
                                }
                                Part::Unknown(value) => {
                                    check_child_depth(context, index)?;
                                    Either::Right(value.element_source(value.name()))
                                }
                            };
                        slot.insert(source)
                    }
                };
                if let Some(event) = source
                    .next(names, text, context)
                    .map_err(|error| error.at_index(index))?
                {
                    return Ok(Some(event));
                }
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Retaining the exhausted mixed-content child repeatedly polls it without selecting another item.")]
                child = None;
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Keeping the item index unchanged recreates the same completed mixed-content child indefinitely.")]
                // #[gamma::skip(assign.add_to_sub, tag = "outofmem", reason = "Decrementing the item index revisits earlier mixed-content children and generates unbounded output.")]
                index +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "A zero item increment recreates the same completed mixed-content child indefinitely.")]
                    1;
            }
            Ok(None)
        }
    }
}

#[cfg(feature = "dom")]
mod element {
    use super::*;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::{FromXmlElement, derive_support::dom};
    #[cfg(feature = "readwrite-dom")]
    use {
        crate::dom::{ElementMut, NodeMut},
        crate::serialization::ToXmlElement,
    };

    impl<T: FromXmlElement, P: ContentPolicy> FromXmlElement for MixedContent<T, P> {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            context.enter_element()?;
            let result = (|| {
                dom::reject_nil_with_context(elem, context)?;
                let mut items = Vec::new();
                let mut text_bytes = 0usize;
                let mut buffered_bytes = 0usize;
                for node in elem.as_node().children() {
                    let index = items.len();
                    if let Some(child) = node.as_element() {
                        context.collection_entries(index.saturating_add(1))?;
                        if known(
                            child.local_name(),
                            child.namespace_uri(),
                            T::ROOT_LOCAL,
                            T::ROOT_NAMESPACE,
                        ) {
                            let name = OwnedName::new(XmlName {
                                local: child.local_name(),
                                namespace: child.namespace_uri(),
                                prefix: child.qname().prefix,
                            });
                            let value = T::from_xml_element_with_context(child, context)
                                .map_err(|error| error.at_index(index))?;
                            items.push(Content::Element { name, value });
                        } else if P::CAPTURE_UNKNOWN {
                            let mut capture =
                                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "buffered_bytes starts at 0 and is always checked against context.limits().buffered_bytes(), and replay_context only replays context's already-validated depth.")]
                                super::super::unknown_children::capture_context(
                                    context,
                                    buffered_bytes,
                                )?;
                            let unknown =
                                BufferedElement::from_xml_element_with_context(child, &mut capture)
                                    .map_err(|error| {
                                        super::super::unknown_children::capture_error(
                                            error, context,
                                        )
                                        .at_index(index)
                                    })?;
                            buffered_bytes =
                                buffered_bytes.saturating_add(unknown.buffered_bytes());
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "capture_context caps capture's buffered_bytes at limit - prev and BufferedElement enforces unknown.buffered_bytes() <= capture's limit, so prev + unknown <= limit always holds.")]
                            context
                                .limits()
                                .check(Limit::BufferedBytes, buffered_bytes)?;
                            items.push(Content::Unknown(unknown));
                        } else {
                            return Err(Error::UnknownField(String::from(child.local_name()))
                                .at_index(index));
                        }
                    } else {
                        let value = node.string_value();
                        match node.kind() {
                            crate::NodeKind::Text | crate::NodeKind::CData => {
                                text_bytes = text_bytes.saturating_add(value.len());
                                context.limits().check(Limit::ScalarBytes, text_bytes)?;
                                text(
                                    &mut items,
                                    &value,
                                    P::PRESERVE_CDATA && node.kind() == crate::NodeKind::CData,
                                    context,
                                )?;
                            }
                            crate::NodeKind::Comment if P::CAPTURE_MISC => {
                                context.collection_entries(index.saturating_add(1))?;
                                context.limits().check(Limit::ScalarBytes, value.len())?;
                                items.push(Content::Comment(value.into_owned()));
                            }
                            crate::NodeKind::ProcessingInstruction if P::CAPTURE_MISC => {
                                let pi = node.as_processing_instruction().ok_or_else(|| {
                                    Error::mapping("invalid processing instruction")
                                })?;
                                context.collection_entries(index.saturating_add(1))?;
                                context.limits().check(
                                    Limit::ScalarBytes,
                                    pi.target().len().saturating_add(value.len()),
                                )?;
                                items.push(Content::ProcessingInstruction {
                                    target: String::from(pi.target()),
                                    data: value.into_owned(),
                                });
                            }
                            crate::NodeKind::Comment | crate::NodeKind::ProcessingInstruction => {}
                            _ => {
                                return Err(
                                    Error::mapping("unexpected mixed content").at_index(index)
                                );
                            }
                        }
                    }
                }
                Ok(Self::new(items))
            })();
            context.leave_element();
            result
        }
    }

    #[cfg(feature = "readwrite-dom")]
    impl<T: ToXmlElement, P> ToXmlElement for MixedContent<T, P> {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            events::validate_name(name)?;
            context.enter_element()?;
            let result = (|| {
                let parent = parent;
                let mut elem = parent.append_element_ns(name.namespace, name.prefix, name.local)?;
                for (index, item) in self.items.iter().enumerate() {
                    context
                        .collection_entries(index.saturating_add(1))
                        .map_err(|error| error.at_index(index))?;
                    match part(item, context)? {
                        Part::Element(name, value) => {
                            value
                                .append_xml_element_with_context(
                                    &mut elem.as_node_mut(),
                                    name.as_name(),
                                    context,
                                )
                                .map_err(|error| error.at_index(index))?;
                        }
                        Part::Unknown(value) => {
                            value
                                .append_xml_element_with_context(
                                    &mut elem.as_node_mut(),
                                    value.name(),
                                    context,
                                )
                                .map_err(|error| error.at_index(index))?;
                        }
                        Part::Event(event) => {
                            context.observe(&event)?;
                            let (doc, target) = elem.as_node_mut().into_parts();
                            let mut sink = doc.append_sink(target);
                            match &event {
                                XmlEvent::Text(value) => {
                                    sink.append_character_data_verbatim(value.as_str(), false)?;
                                }
                                XmlEvent::CData(value) => {
                                    sink.append_character_data_verbatim(value.as_str(), true)?;
                                }
                                _ => {
                                    crate::sink::forward_event(
                                        &event,
                                        &Interner::new(),
                                        &mut sink,
                                    )?;
                                }
                            }
                        }
                    }
                }
                Ok(elem)
            })();
            context.leave_element();
            result
        }
        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            events::validate_name(name)?;
            context.enter_element()?;
            let previous_namespace = context.replace_element_namespace(name);
            let result = (|| {
                super::super::scalar::write_open(name, out, context)?;
                for (index, item) in self.items.iter().enumerate() {
                    context
                        .collection_entries(index.saturating_add(1))
                        .map_err(|error| error.at_index(index))?;
                    match part(item, context)? {
                        Part::Element(name, value) => value
                            .write_xml_element_with_context(name.as_name(), out, context)
                            .map_err(|error| error.at_index(index))?,
                        Part::Unknown(value) => value
                            .write_xml_element_with_context(value.name(), out, context)
                            .map_err(|error| error.at_index(index))?,
                        Part::Event(event) => {
                            context.observe(&event)?;
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 0a0750480d9a: Part::Event only contains supported text or miscellaneous events; part already validated their XML characters and scalar limits before this write.")]
                            super::super::buffered_element::write_event(
                                &event,
                                &Interner::new(),
                                out,
                                context,
                            )?;
                        }
                    }
                }
                super::super::scalar::write_close(name, out);
                Ok(())
            })();
            context.replace_default_namespace(previous_namespace);
            context.leave_element();
            result
        }
    }
}
use super::{element_state::NativeState as _, event_source::NativeSource as _};

#[cfg(test)]
mod tests {
    #![expect(clippy::panic, reason = "test assertions")]

    use alloc::vec;

    use super::*;
    use crate::serialization::Limits;

    #[test]
    fn plain_mixed_content_normalizes_cdata_and_ignores_miscellaneous_events() {
        let value = MixedContent::<u32>::from_xml_str(
            "<wrapper><![CDATA[x]]><!--ignored--><?pi ignored?></wrapper>",
        )
        .expect("plain content");
        assert!(matches!(value.items(), [Content::Text(text)] if text == "x"));
    }

    #[test]
    fn mixed_wrapper_rejects_invalid_nil_before_reading_children() {
        let mut names = Interner::new();
        let header = events::start(
            XmlName::new("wrapper"),
            vec![(
                XmlName {
                    local: "nil",
                    namespace: Some("http://www.w3.org/2001/XMLSchema-instance"),
                    prefix: Some("xsi"),
                },
                String::from("invalid"),
            )],
            &mut names,
        )
        .expect("header");
        let mut state = MixedContent::<u32>::element_state();
        assert_eq!(
            state
                .push(&header, &names, &mut Context::new(Limits::default()))
                .expect_err("invalid nil")
                .category(),
            crate::ErrorCategory::InvalidInput
        );
    }

    #[test]
    fn mapped_children_reserve_exactly_one_collection_entry() {
        let mut names = Interner::new();
        let root = events::start(XmlName::new("wrapper"), vec![], &mut names).expect("root");
        let child = events::start(XmlName::new("child"), vec![], &mut names).expect("child");
        let child_end = events::end(XmlName::new("child"), &mut names).expect("child end");
        let root_end = events::end(XmlName::new("wrapper"), &mut names).expect("root end");
        for maximum in [0, 1] {
            let mut context = Context::new(Limits::default().with_collection_entries(maximum));
            let mut state = MixedContent::<u32>::element_state();
            state.push(&root, &names, &mut context).expect("root");
            let result = state.push(&child, &names, &mut context);
            if maximum == 0 {
                assert!(matches!(
                    result.expect_err("entry limit").cause(),
                    Error::LimitExceeded {
                        limit: Limit::CollectionEntries,
                        maximum: 0
                    }
                ));
            } else {
                assert!(result.expect("one entry").is_none());
                state
                    .push(&XmlEvent::Text("7".into()), &names, &mut context)
                    .expect("value");
                state
                    .push(&child_end, &names, &mut context)
                    .expect("child end");
                let value = state
                    .push(&root_end, &names, &mut context)
                    .expect("root end")
                    .expect("mixed value");
                assert!(matches!(value.items(), [Content::Element { value: 7, .. }]));
            }
        }
    }

    #[test]
    fn preserved_comments_and_instructions_check_collection_and_scalar_boundaries() {
        let mut names = Interner::new();
        let root = events::start(XmlName::new("wrapper"), vec![], &mut names).expect("root");
        let root_end = events::end(XmlName::new("wrapper"), &mut names).expect("root end");
        for event in [
            XmlEvent::Comment("long".into()),
            XmlEvent::ProcessingInstruction {
                target: "pi".into(),
                data: "long".into(),
            },
        ] {
            for (limits, failure) in [
                (
                    Limits::default().with_collection_entries(0),
                    Some(Limit::CollectionEntries),
                ),
                (Limits::default().with_collection_entries(1), None),
                (
                    Limits::default().with_scalar_bytes(2),
                    Some(Limit::ScalarBytes),
                ),
            ] {
                let mut state = MixedContent::<u32, PreserveContent>::element_state();
                let mut context = Context::new(limits);
                state.push(&root, &names, &mut context).expect("root");
                let result = state.push(&event, &names, &mut context);
                if let Some(expected) = failure {
                    assert!(
                        matches!(result.expect_err("misc admission").cause(), Error::LimitExceeded { limit, .. } if *limit == expected)
                    );
                } else {
                    assert!(result.expect("one entry").is_none());
                    let value = state
                        .push(&root_end, &names, &mut context)
                        .expect("root end")
                        .expect("mixed value");
                    match (&event, value.items()) {
                        (XmlEvent::Comment(_), [Content::Comment(text)]) => {
                            assert_eq!(text, "long");
                        }
                        (
                            XmlEvent::ProcessingInstruction { .. },
                            [Content::ProcessingInstruction { target, data }],
                        ) => {
                            assert_eq!(target, "pi");
                            assert_eq!(data, "long");
                        }
                        _ => panic!("incorrect miscellaneous content kind"),
                    }
                }
            }
        }
    }

    #[test]
    fn mixed_content_equality_hash_from_and_misc_index_paths_work_and_scalar_budget_is_exact() {
        use core::hash::{Hash, Hasher};

        struct FnvHasher(u64);

        impl Hasher for FnvHasher {
            fn finish(&self) -> u64 {
                self.0
            }

            fn write(&mut self, bytes: &[u8]) {
                for &byte in bytes {
                    self.0 ^= u64::from(byte);
                    self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
                }
            }
        }

        let hash_of = |value: &MixedContent<u32>| {
            let mut hasher = FnvHasher(0xcbf2_9ce4_8422_2325);
            value.hash(&mut hasher);
            hasher.finish()
        };

        let left: MixedContent<u32> = vec![Content::Text(String::from("a"))].into();
        let right: MixedContent<u32> = vec![Content::Text(String::from("b"))].into();
        assert_eq!(left.items().len(), 1);
        assert_ne!(left, right);
        assert_ne!(hash_of(&left), hash_of(&right));

        // push_misc_event uses index for both collection-entry checks and error path indexing.
        let mut values: Vec<Content<u32>> = Vec::new();
        let mut text_bytes = 0;
        let err = super::push_misc_event::<u32, PreserveContent>(
            &mut values,
            &XmlEvent::Comment("c".into()),
            1,
            &mut text_bytes,
            &Context::new(Limits::default().with_collection_entries(1)),
        )
        .expect_err("index 1 requires 2 collection entries");
        assert!(matches!(
            err.cause(),
            Error::LimitExceeded {
                limit: Limit::CollectionEntries,
                maximum: 1
            }
        ));

        let err = super::push_misc_event::<u32, PreserveContent>(
            &mut values,
            &XmlEvent::StartDocument { declaration: None },
            1,
            &mut text_bytes,
            &Context::new(Limits::default()),
        )
        .expect_err("unexpected misc event must carry index path");
        assert_eq!(
            err.path().next(),
            Some(&crate::serialization::PathSegment::Index(1))
        );

        // Streaming text_bytes starts at 0, so a 2-byte text node fits in scalar_bytes(2).
        let mut names = Interner::new();
        let root = events::start(XmlName::new("m"), vec![], &mut names).expect("root");
        let root_end = events::end(XmlName::new("m"), &mut names).expect("root end");
        let mut state = MixedContent::<u32>::element_state();
        let mut context = Context::new(Limits::default().with_scalar_bytes(2));
        state.push(&root, &names, &mut context).expect("root");
        state
            .push(&XmlEvent::Text("ab".into()), &names, &mut context)
            .expect("2-byte text fits exact scalar budget");
        let decoded = state
            .push(&root_end, &names, &mut context)
            .expect("end")
            .expect("decoded");
        assert_eq!(decoded.items(), &[Content::Text(String::from("ab"))]);
    }
}
