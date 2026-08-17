//! Explicit tag framing for derive-generated enum payloads.

use super::derive_support::events;
use core::mem;

use super::{Context, ElementState, Error, EventSource, Limit};
use crate::{Attribute, Interner, XmlEvent, XmlName, XmlText};
use alloc::{string::String, vec::Vec};

#[cfg(feature = "dom")]
mod payload_view;

/// An immediate dispatch borrows the values; only a pending header must own them.
fn payload_header<'event, 'value>(
    event: &'event XmlEvent<'_>,
    names: &Interner,
    tag: &str,
    child: bool,
    value: impl Fn(&'event str) -> XmlText<'value>,
) -> Result<XmlEvent<'value>, Error> {
    let XmlEvent::StartElement {
        name,
        expanded,
        attributes,
        namespaces,
        empty,
    } = event
    else {
        return Err(Error::mapping("expected tagged root"));
    };
    let attributes = attributes
        .iter()
        .filter(|attr| child || !events::matches_name(names, attr.expanded, tag, None))
        .map(|attr| Attribute {
            name: attr.name,
            expanded: attr.expanded,
            value: value(attr.value.as_str()),
        })
        .collect();
    Ok(XmlEvent::StartElement {
        name: *name,
        expanded: *expanded,
        empty: *empty,
        namespaces: namespaces.clone(),
        attributes,
    })
}

#[expect(
    clippy::too_many_lines,
    reason = "one incremental tag and payload framing state"
)]
pub fn state<T>(
    tag: &'static str,
    content: Option<&'static str>,
    child_tag: bool,
    known_tag: Option<String>,
    deny_unknown: bool,
    mut feed: impl FnMut(
        &str,
        &crate::model::XmlEvent<'_, '_>,
        &mut Context,
    ) -> Result<Option<T>, Error>,
) -> impl ElementState<T> {
    let mut payload =
        move |tag: &str, event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            feed(
                tag,
                &crate::model::XmlEvent::borrow_raw(event, names),
                context,
            )
        };
    let mut depth = 0usize;
    let mut discriminator = known_tag;
    let mut pending = None;
    let mut collecting = false;
    let mut tag_text = String::new();
    let mut tag_seen = false;
    let mut payload_seen = false;
    let mut value = None;
    let mut finished = false;
    move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
        if finished {
            return Err(Error::mapping("tagged enum is already complete"));
        }
        if depth == 0 {
            events::reject_nil(event, names)?;
            let XmlEvent::StartElement { attributes, .. } = event else {
                return Err(Error::mapping("expected tagged root"));
            };
            for attr in attributes {
                context
                    .limits()
                    .check(Limit::ScalarBytes, attr.value.as_str().len())?;
                if deny_unknown
                    && content.is_some()
                    && (child_tag || !events::matches_name(names, attr.expanded, tag, None))
                    && !events::matches_name(
                        names,
                        attr.expanded,
                        "nil",
                        Some("http://www.w3.org/2001/XMLSchema-instance"),
                    )
                {
                    return Err(Error::UnknownField(String::from(
                        names.resolve(attr.expanded.local),
                    )));
                }
            }
            if !child_tag {
                let text = events::attribute(attributes, names, tag, None)
                    .ok_or_else(|| Error::MissingField(String::from(tag)))?;
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The attribute loop already checked this exact tag value against the same immutable scalar-byte limit, so this check cannot fail.")]
                context.limits().check(Limit::ScalarBytes, text.len())?;
                discriminator = Some(String::from(text));
                tag_seen = true;
            }
            depth = 1;
            if content.is_none() {
                if let Some(discriminator) = discriminator.as_deref() {
                    let start = payload_header(event, names, tag, child_tag, XmlText::Borrowed)?;
                    payload(discriminator, &start, names, context)?;
                } else {
                    pending = Some(payload_header(event, names, tag, child_tag, |text| {
                        XmlText::from(String::from(text))
                    })?);
                }
            }
            return Ok(None);
        }
        if collecting {
            match event {
                XmlEvent::Text(text) | XmlEvent::CData(text) => {
                    context.limits().check(
                        Limit::ScalarBytes,
                        tag_text.len().saturating_add(text.as_str().len()),
                    )?;
                    tag_text.push_str(text.as_str());
                }
                XmlEvent::EndElement { .. } => {
                    // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The default bool value is false, exactly the value assigned here.")]
                    collecting = false;
                    if let Some(known) = &discriminator {
                        if known != &tag_text {
                            return Err(Error::mapping("conflicting enum tags"));
                        }
                    } else {
                        discriminator = Some(mem::take(&mut tag_text));
                    }
                    if let Some(start) = pending.take() {
                        payload(
                            discriminator.as_deref().unwrap_or_default(),
                            &start,
                            names,
                            context,
                        )?;
                    }
                }
                XmlEvent::Comment(_) | XmlEvent::ProcessingInstruction { .. } => {}
                _ => return Err(Error::mapping("enum tag must contain only text")),
            }
            return Ok(None);
        }
        if depth == 1 {
            if child_tag
                && let XmlEvent::StartElement { expanded, .. } = event
                && events::matches_name(names, *expanded, tag, None)
            {
                if tag_seen {
                    return Err(Error::DuplicateField(String::from(tag)));
                }
                tag_seen = true;
                collecting = true;
                return Ok(None);
            }
            if discriminator.is_none() {
                if super::option::insignificant(event) {
                    return Ok(None);
                }
                return Err(Error::mapping("enum tag must precede payload"));
            }
            if content.is_some() && super::option::insignificant(event) {
                return Ok(None);
            }
            if let Some(content) = content {
                match event {
                    XmlEvent::StartElement { expanded, .. }
                        if !payload_seen
                            && events::matches_name(names, *expanded, content, None) =>
                    {
                        payload_seen = true;
                    }
                    XmlEvent::EndElement { .. } => {
                        finished = true;
                        if !tag_seen {
                            return Err(Error::MissingField(String::from(tag)));
                        }
                        return value
                            .take()
                            .map(Some)
                            .ok_or_else(|| Error::MissingField(String::from(content)));
                    }
                    _ => return Err(Error::mapping("expected exactly one adjacent payload")),
                }
            }
        }
        match event {
            XmlEvent::StartElement { .. } => depth += 1,
            XmlEvent::EndElement { .. } => depth -= 1,
            _ => {}
        }
        if let Some(decoded) = payload(
            discriminator.as_deref().unwrap_or_default(),
            event,
            names,
            context,
        )? {
            if content.is_none() {
                if depth != 0 || !tag_seen {
                    return Err(Error::mapping("incomplete internal tag framing"));
                }
                finished = true;
                return Ok(Some(decoded));
            }
            if depth != 1 {
                return Err(Error::mapping(
                    "adjacent payload completed at invalid depth",
                ));
            }
            value = Some(decoded);
        }
        Ok(None)
    }
}

pub fn source<'a>(
    mut payload: impl EventSource + 'a,
    tag: &'static str,
    value: &'static str,
    child: bool,
) -> impl EventSource + 'a {
    let mut phase = 0;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        if child {
            match phase {
                1 => {
                    phase = 2;
                    return events::start(XmlName::new(tag), Vec::new(), names).map(Some);
                }
                2 => {
                    phase = 3;
                    return events::text(&value, text, context).map(Some);
                }
                3 => {
                    phase =
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Phases four and five both forward the remaining payload without injecting another discriminator.")]
                        4;
                    return events::end(XmlName::new(tag), names).map(Some);
                }
                _ => {}
            }
        }
        let mut event = payload.next(names, text, context)?;
        if phase == 0 {
            phase = 1;
            context.limits().check(Limit::ScalarBytes, value.len())?;
            if !child && let Some(XmlEvent::StartElement { attributes, .. }) = &mut event {
                if attributes
                    .iter()
                    .any(|attr| events::matches_name(names, attr.expanded, tag, None))
                {
                    return Err(Error::mapping(
                        "internal enum tag collides with payload attribute",
                    ));
                }
                let local = names.try_intern(tag)?;
                attributes.push(Attribute {
                    name: crate::QName {
                        local,
                        prefix: None,
                    },
                    expanded: crate::ExpandedName::new(None, local),
                    value: XmlText::from(value),
                });
            }
        }
        Ok(event)
    }
}

pub fn late_state<T>(
    tag: &'static str,
    content: Option<&'static str>,
    deny_unknown: bool,
    mut payload: impl FnMut(
        &str,
        &crate::model::XmlEvent<'_, '_>,
        &mut Context,
    ) -> Result<Option<T>, Error>,
) -> impl ElementState<T> {
    let mut capture = <super::BufferedElement as super::FromXmlEvents>::element_state();
    move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
        let Some(buffer) = capture.push(event, names, context)? else {
            return Ok(None);
        };
        let mut depth = 0usize;
        let mut collecting = false;
        let mut discriminator = None;
        let mut text = String::new();
        for event in buffer.raw_events() {
            match event {
                XmlEvent::StartElement { expanded, .. } => {
                    if depth == 1 && events::matches_name(buffer.interner(), *expanded, tag, None) {
                        if discriminator.is_some() {
                            return Err(Error::DuplicateField(String::from(tag)));
                        }
                        collecting = true;
                    } else if collecting {
                        return Err(Error::mapping("enum tag must contain only text"));
                    }
                    depth += 1;
                }
                XmlEvent::Text(value) | XmlEvent::CData(value) if collecting => {
                    context.limits().check(
                        Limit::ScalarBytes,
                        text.len().saturating_add(value.as_str().len()),
                    )?;
                    text.push_str(value.as_str());
                }
                XmlEvent::EndElement { .. } => {
                    depth -= 1;
                    if
                    // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "While collecting, any nested start element is rejected immediately; therefore every reachable collected end is the discriminator's end at depth one.")]
                    collecting && depth == 1 {
                        collecting =
                            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The default bool is false, exactly the value assigned when tag collection ends.")]
                            false;
                        discriminator = Some(mem::take(&mut text));
                    }
                }
                _ => {}
            }
        }
        let discriminator = discriminator.ok_or_else(|| Error::MissingField(String::from(tag)))?;
        let mut state = state(
            tag,
            content,
            true,
            Some(discriminator),
            deny_unknown,
            &mut payload,
        );
        let mut replay = context.replay_context();
        let mut decoded = None;
        for event in buffer.raw_events() {
            replay.replay_event()?;
            replay.observe(event)?;
            decoded = state.push(event, buffer.interner(), &mut replay)?;
        }
        match decoded {
            Some(value) => Ok(Some(value)),
            None => Err(Error::mapping("incomplete late-tag payload")),
        }
    }
}

#[cfg(feature = "dom")]
pub mod dom {
    pub use super::payload_view::read_unnamed;
    use super::*;
    #[cfg(feature = "readwrite-dom")]
    use crate::dom::ElementMut;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::derive_support::dom as support;

    pub fn payload<'a, S: Navigator + ?Sized>(
        elem: ElementRef<'a, S>,
        tag: &str,
        content: Option<&str>,
        child: bool,
        deny_unknown: bool,
        accounting: &Context,
    ) -> Result<ElementRef<'a, S>, Error> {
        support::reject_nil_with_context(elem, accounting)?;
        let Some(content) = content else {
            return Ok(elem);
        };
        if deny_unknown {
            for attr in elem.attributes() {
                if (!child && attr.local_name() == tag && attr.namespace_uri().is_none())
                    || (attr.local_name() == "nil"
                        && attr.namespace_uri()
                            == Some("http://www.w3.org/2001/XMLSchema-instance"))
                {
                    continue;
                }
                return Err(Error::UnknownField(String::from(attr.local_name())));
            }
        }
        if !support::direct_text_cow(elem, accounting)?
            .bytes()
            .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        {
            return Err(Error::mapping("unexpected adjacent enum text"));
        }
        let mut result = None;
        for node in elem.as_node().child_elements() {
            if child && node.local_name() == tag && node.namespace_uri().is_none() {
                continue;
            }
            if node.local_name() != content
                || node.namespace_uri().is_some()
                || result.replace(node).is_some()
            {
                return Err(Error::mapping("expected exactly one adjacent payload"));
            }
        }
        result.ok_or_else(|| Error::MissingField(String::from(content)))
    }

    pub fn discriminator<S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        tag: &str,
        child: bool,
        late: bool,
        root_depth: usize,
        context: &Context,
    ) -> Result<String, Error> {
        if !child {
            let value = support::find_attr(elem, None, tag)
                .ok_or_else(|| Error::MissingField(String::from(tag)))?;
            context.limits().check(Limit::ScalarBytes, value.len())?;
            return Ok(value.into_owned());
        }
        let mut found = None;
        let mut payload = false;
        for node in elem.as_node().children() {
            let Some(node) = node.as_element() else {
                if matches!(node.kind(), crate::NodeKind::Text | crate::NodeKind::CData)
                    && !node
                        .string_value()
                        .bytes()
                        .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                {
                    payload = true;
                }
                continue;
            };
            if node.local_name() == tag && node.namespace_uri().is_none() {
                context
                    .limits()
                    .check(Limit::Depth, root_depth.saturating_add(1))?;
                if found.is_some() {
                    return Err(Error::DuplicateField(String::from(tag)));
                }
                if payload && !late {
                    return Err(Error::mapping("enum tag must precede payload"));
                }
                if node.as_node().child_elements().next().is_some() {
                    return Err(Error::mapping("enum tag must contain only text"));
                }
                let text = support::direct_text_cow(node, context)?;
                found = Some(text.into_owned());
            } else {
                payload = true;
            }
        }
        found.ok_or_else(|| Error::MissingField(String::from(tag)))
    }

    pub fn unit<S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        tag: &str,
        child: bool,
        context: &mut Context,
    ) -> Result<(), Error> {
        support::reject_nil_with_context(elem, context)?;
        context.enter_element()?;
        let result = (|| {
            if elem.attributes().any(|attr| {
                !(attr.local_name() == "nil"
                    && attr.namespace_uri() == Some(super::super::option::XSI))
                    && (child || attr.local_name() != tag || attr.namespace_uri().is_some())
            }) {
                return Err(Error::mapping("unit requires empty tagged payload"));
            }
            let mut text_bytes = 0usize;
            let mut seen_tag = false;
            let mut leading_whitespace = false;
            for node in elem.as_node().children() {
                if let Some(child_elem) = node.as_element() {
                    if !child
                        || child_elem.local_name() != tag
                        || child_elem.namespace_uri().is_some()
                    {
                        return Err(Error::mapping("unit requires empty tagged payload"));
                    }
                    seen_tag = true;
                } else if matches!(node.kind(), crate::NodeKind::Text | crate::NodeKind::CData) {
                    let value = node.string_value();
                    text_bytes = context.limits().add_scalar_bytes(text_bytes, value.len())?;
                    if !value.is_empty() {
                        if child
                            && !seen_tag
                            && value
                                .bytes()
                                .all(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
                        {
                            leading_whitespace = true;
                        } else {
                            return Err(Error::mapping("unit requires empty tagged payload"));
                        }
                    }
                }
            }
            if leading_whitespace && !seen_tag {
                return Err(Error::mapping("unit requires empty tagged payload"));
            }
            Ok(())
        })();
        context.leave_element();
        result
    }

    #[cfg(feature = "readwrite-dom")]
    pub fn mark(
        elem: &mut ElementMut<'_>,
        tag: &str,
        value: &str,
        child: bool,
        context: &mut Context,
    ) -> Result<(), Error> {
        if !child {
            events::validate_attribute_name(XmlName::new(tag))?;
        }
        context.limits().check(Limit::ScalarBytes, value.len())?;
        if child {
            context
                .limits()
                .check(Limit::Depth, context.depth().saturating_add(2))?;
            let mut child = elem.append_element(tag)?;
            child.append_text(value)?;
            let handle = child.handle();
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The child was just appended to this same live element, so prepending that checked child handle cannot fail.")]
            elem.prepend_child(handle)?;
        } else {
            if elem
                .as_ref()
                .attributes()
                .any(|attr| attr.local_name() == tag && attr.namespace_uri().is_none())
            {
                return Err(Error::mapping(
                    "internal enum tag collides with payload attribute",
                ));
            }
            elem.set_attribute(tag, value)?;
        }
        Ok(())
    }

    #[cfg(feature = "readwrite-dom")]
    pub fn write(
        name: XmlName<'_>,
        out: &mut String,
        tag: &str,
        value: &str,
        child: bool,
        context: &mut Context,
        payload: impl FnOnce(&mut String, &mut Context) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let start = out.len();
        if !child {
            events::validate_attribute_name(XmlName::new(tag))?;
        }
        payload(out, context)?;
        let (header_end, collision, header_default_ns) = opening_tag(&out[start..], tag)?;
        if !child && collision {
            return Err(Error::mapping(
                "internal enum tag collides with payload attribute",
            ));
        }
        let open = start + header_end;
        let mut markup = String::new();
        if child {
            context
                .limits()
                .check(Limit::Depth, context.depth().saturating_add(2))?;
            let previous_default = context.has_default_namespace();
            let active_default = header_default_ns.unwrap_or_else(|| {
                previous_default || (name.prefix.is_none() && name.namespace.is_some())
            });
            context.replace_default_namespace(active_default);
            let write_result: Result<(), Error> = (|| {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "XmlName::new(tag) has namespace: None, so scalar::write_open takes the non-namespace branch and is infallible.")]
                super::super::scalar::write_open(XmlName::new(tag), &mut markup, context)?;
                context.write_text(&value, &mut markup)?;
                super::super::scalar::write_close(XmlName::new(tag), &mut markup);
                Ok(())
            })();
            context.replace_default_namespace(previous_default);
            write_result?;
            if out.as_bytes().get(open.wrapping_sub(1)) == Some(&b'/') {
                out.replace_range(open - 1..=open, ">");
                out.insert_str(open, &markup);
                super::super::scalar::write_close(name, out);
            } else {
                out.insert_str(open + 1, &markup);
            }
        } else {
            markup.push(' ');
            markup.push_str(tag);
            markup.push_str("=\"");
            context.write_attribute(&value, &mut markup)?;
            markup.push('"');
            let position = if out.as_bytes().get(open.wrapping_sub(1)) == Some(&b'/') {
                open - 1
            } else {
                open
            };
            out.insert_str(position, &markup);
        }
        Ok(())
    }

    #[cfg(all(test, feature = "readwrite-dom"))]
    #[test]
    fn zero_campaign_payload_headers_reject_whitespace_before_the_element_name() {
        for xml in ["< root/>", "<\troot>", "< root kind='value'/>"] {
            assert!(opening_tag(xml, "kind").is_err(), "{xml}");
        }
        assert_eq!(
            opening_tag("<root kind='value'/>", "kind").expect("valid payload header"),
            (19, true, None),
        );
    }

    #[cfg(feature = "readwrite-dom")]
    fn opening_tag(xml: &str, tag: &str) -> Result<(usize, bool, Option<bool>), Error> {
        let bytes = xml.as_bytes();
        if bytes.first() != Some(&b'<') {
            return Err(Error::mapping("missing payload opening tag"));
        }
        let mut cursor =
            // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Byte zero is already known to be the opening bracket and necessarily passes this name-scanning loop condition.")]
            1;
        while bytes
            .get(cursor)
            .is_some_and(|byte| !byte.is_ascii_whitespace() && !matches!(byte, b'/' | b'>'))
        {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
            cursor +=
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                1;
        }
        let mut collision = false;
        let mut default_ns = None;
        loop {
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                cursor +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                    1;
            }
            match bytes.get(cursor) {
                Some(b'>') => return Ok((cursor, collision, default_ns)),
                Some(b'/') if bytes.get(cursor + 1) == Some(&b'>') => {
                    return Ok((cursor + 1, collision, default_ns));
                }
                None => return Err(Error::mapping("missing payload opening tag")),
                _ => {}
            }
            let start = cursor;
            while bytes
                .get(cursor)
                .is_some_and(|byte| !byte.is_ascii_whitespace() && *byte != b'=')
            {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                cursor +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                    1;
            }
            let attr_name = xml.get(start..cursor);
            collision |= attr_name == Some(tag);
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                cursor +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                    1;
            }
            if bytes.get(cursor) != Some(&b'=') {
                return Err(Error::mapping("invalid payload attribute"));
            }
            cursor += 1;
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                cursor +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                    1;
            }
            let quote = match bytes.get(cursor) {
                Some(quote @ (b'\'' | b'"')) => *quote,
                _ => return Err(Error::mapping("invalid payload attribute value")),
            };
            cursor += 1;
            let value_start = cursor;
            while bytes.get(cursor).is_some_and(|byte| *byte != quote) {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                cursor +=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "The payload-header scanner must advance its byte cursor.")]
                    1;
            }
            if bytes.get(cursor).is_none() {
                return Err(Error::mapping("unterminated payload attribute value"));
            }
            if attr_name == Some("xmlns") {
                default_ns = Some(value_start != cursor);
            }
            cursor += 1;
        }
    }
}
use super::{element_state::NativeState as _, event_source::NativeSource as _};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ExpandedName, QName};
    use alloc::string::ToString as _;

    fn start(local: crate::Atom) -> XmlEvent<'static> {
        XmlEvent::StartElement {
            name: QName::local(local),
            expanded: ExpandedName::no_namespace(local),
            attributes: Vec::new(),
            namespaces: Vec::new(),
            empty: false,
        }
    }

    fn end(local: crate::Atom) -> XmlEvent<'static> {
        XmlEvent::EndElement {
            name: QName::local(local),
            expanded: ExpandedName::no_namespace(local),
        }
    }

    #[test]
    fn a_seen_internal_tag_does_not_allow_premature_payload_completion() {
        let mut names = Interner::new();
        let root = names.intern("root");
        let tag = names.intern("kind");
        let child = names.intern("child");
        let mut context = Context::new(super::super::Limits::default());
        let mut decoder = state("kind", None, true, None, false, |_, event, _| {
            Ok(
                matches!(event.kind(), crate::model::EventKind::EndElement { name } if name.local == "child")
                    .then_some(()),
            )
        });
        for event in [
            start(root),
            start(tag),
            XmlEvent::Text(XmlText::from("chosen")),
            end(tag),
            start(child),
        ] {
            assert_eq!(
                decoder
                    .push(&event, &names, &mut context)
                    .expect("valid prefix"),
                None
            );
        }
        assert_eq!(
            decoder
                .push(&end(child), &names, &mut context)
                .expect_err("payload ended before its wrapper")
                .to_string(),
            "incomplete internal tag framing"
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn raw_tagged_payload_headers_handle_spacing_and_reject_malformed_attributes() {
        let limits = super::super::Limits::default();
        let mut context = Context::new(limits);
        for (payload, value) in [
            ("<r a = 'kept'/>", "kept"),
            ("<r a= 'kept'/>", "kept"),
            ("<r a = 'kept'></r>", "kept"),
            ("<r a=''/>", ""),
            ("<r a=\"\" b='kept'/>", ""),
        ] {
            let mut output = String::new();
            dom::write(
                XmlName::new("r"),
                &mut output,
                "kind",
                "chosen",
                false,
                &mut context,
                |out, _| {
                    out.push_str(payload);
                    Ok(())
                },
            )
            .expect("spaced header");
            let document = crate::dom::Document::parse(
                crate::stream::adapters::StringEventReader::from_str(&output),
            )
            .expect("valid tagged output");
            let root = document.document_element().expect("root");
            assert_eq!(root.attribute("a").as_deref(), Some(value));
            assert_eq!(root.attribute("kind").as_deref(), Some("chosen"));
        }
        for (payload, diagnostic) in [
            ("<r/oops>", "invalid payload attribute"),
            ("<r a 'kept'/>", "invalid payload attribute"),
            (
                "<r kind = 'old'/>",
                "internal enum tag collides with payload attribute",
            ),
        ] {
            let mut output = String::new();
            let error = dom::write(
                XmlName::new("r"),
                &mut output,
                "kind",
                "chosen",
                false,
                &mut context,
                |out, _| {
                    out.push_str(payload);
                    Ok(())
                },
            )
            .expect_err("malformed attribute");
            assert_eq!(error.to_string(), diagnostic);
        }
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn raw_tagged_output_propagates_payload_depth_and_value_errors() {
        let limits = super::super::Limits::default();
        let mut output = String::new();
        assert_eq!(
            dom::write(
                XmlName::new("r"),
                &mut output,
                "kind",
                "chosen",
                false,
                &mut Context::new(limits),
                |_, _| Err(Error::mapping("payload failed"))
            )
            .expect_err("payload error")
            .to_string(),
            "payload failed"
        );
        for maximum in [1, 2, 3] {
            let limits = super::super::Limits::default().with_depth(maximum);
            let result = dom::write(
                XmlName::new("r"),
                &mut String::new(),
                "kind",
                "chosen",
                true,
                &mut Context::new(limits),
                |out, _| {
                    out.push_str("<r/>");
                    Ok(())
                },
            );
            if maximum < 2 {
                assert!(matches!(
                    result.expect_err("child depth"),
                    Error::LimitExceeded {
                        limit: Limit::Depth,
                        maximum: 1
                    }
                ));
            } else {
                result.expect("child depth fits");
            }
        }
        for (tag, value, child, limits) in [
            (
                "t",
                "long",
                true,
                super::super::Limits::default().with_scalar_bytes(3),
            ),
            (
                "t",
                "long",
                false,
                super::super::Limits::default().with_scalar_bytes(3),
            ),
        ] {
            let result = dom::write(
                XmlName::new("r"),
                &mut String::new(),
                tag,
                value,
                child,
                &mut Context::new(limits),
                |out, _| {
                    out.push_str("<r/>");
                    Ok(())
                },
            );
            assert!(result.is_err(), "{tag} {value} {child}");
        }
    }

    #[test]
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    fn adjacent_child_tags_do_not_hide_unknown_attributes_from_strict_readers() {
        #[cfg(feature = "readwrite-dom")]
        use crate::dom::Document as TestDocument;
        #[cfg(not(feature = "readwrite-dom"))]
        use crate::dom::ReadOnlyDocument as TestDocument;

        let document = TestDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r kind='extension'><kind>chosen</kind><data/></r>",
        ))
        .expect("document");
        let root = document.document_element().expect("root");
        let limits = super::super::Limits::default();
        let context = Context::new(limits);
        let payload = dom::payload(root, "kind", Some("data"), true, false, &context)
            .expect("unknown attributes allowed");
        assert_eq!(payload.local_name(), "data");
        let error = dom::payload(root, "kind", Some("data"), true, true, &context)
            .expect_err("unknown attributes denied");
        assert!(matches!(error, Error::UnknownField(name) if name == "kind"));

        let unit_doc = TestDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><!-- ignored --><![CDATA[]]><kind>chosen</kind></r>",
        ))
        .expect("unit doc");
        let mut unit_ctx = Context::new(limits);
        dom::unit(
            unit_doc.document_element().expect("root"),
            "kind",
            true,
            &mut unit_ctx,
        )
        .expect("comments and empty CDATA are ignored in tagged unit payload");
    }

    #[test]
    fn child_tag_propagates_a_pending_payload_header_error() {
        let mut names = Interner::new();
        let root = names.intern("root");
        let tag = names.intern("kind");
        let mut context = Context::new(super::super::Limits::default());
        let mut decoder = state::<()>("kind", None, true, None, false, |_, _, _| {
            Err(Error::mapping("payload rejected header"))
        });
        for event in [
            start(root),
            start(tag),
            XmlEvent::Text(XmlText::from("chosen")),
        ] {
            assert_eq!(
                decoder
                    .push(&event, &names, &mut context)
                    .expect("tag prefix"),
                None
            );
        }
        let error = decoder
            .push(&end(tag), &names, &mut context)
            .expect_err("payload failure");
        assert_eq!(error.to_string(), "payload rejected header");
    }

    #[test]
    fn internal_payload_receives_whitespace_and_requires_complete_tag_framing() {
        let mut names = Interner::new();
        let root = names.intern("root");
        let mut context = Context::new(super::super::Limits::default());
        let mut received = Vec::new();
        {
            let mut decoder = state::<()>(
                "kind",
                None,
                true,
                Some("chosen".into()),
                false,
                |_, event, _| {
                    received.push(matches!(event.kind(), crate::model::EventKind::Text(_)));
                    Ok(None)
                },
            );
            decoder
                .push(&start(root), &names, &mut context)
                .expect("root");
            let _ = decoder
                .push(&XmlEvent::Text(XmlText::from(" \t")), &names, &mut context)
                .expect("text");
        }
        assert_eq!(received.len(), 2);
        assert!(received[1]);

        for complete_before_root_end in [false, true] {
            let mut calls = 0;
            let mut decoder = state(
                "kind",
                None,
                true,
                Some("chosen".into()),
                false,
                |_, _, _| {
                    calls += 1;
                    Ok((calls > 1).then_some(()))
                },
            );
            decoder
                .push(&start(root), &names, &mut context)
                .expect("root");
            let event = if complete_before_root_end {
                XmlEvent::Text(XmlText::from("payload"))
            } else {
                end(root)
            };
            let error = decoder
                .push(&event, &names, &mut context)
                .expect_err("incomplete framing");
            assert_eq!(error.to_string(), "incomplete internal tag framing");
        }
    }

    #[cfg(feature = "readonly-dom")]
    #[test]
    fn dom_unit_checks_xsi_nil_and_enforces_whitespace_and_scalar_budgets() {
        use crate::dom::ReadOnlyDocument as TestDocument;
        use crate::serialization::{Limit, Limits};

        // 1. xsi:nil="false" is permitted alongside attribute tag; xsi:type and unqualified nil are rejected.
        for (xml, ok) in [
            (
                "<u xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='false' kind='A'/>",
                true,
            ),
            (
                "<u xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:type='T' kind='A'/>",
                false,
            ),
            ("<u nil='false' kind='A'/>", false),
        ] {
            let doc =
                TestDocument::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                    .expect("doc");
            let mut ctx = Context::new(Limits::default());
            let res = dom::unit(
                doc.document_element().expect("root"),
                "kind",
                false,
                &mut ctx,
            );
            if ok {
                res.expect("xsi:nil='false' allowed on unit");
            } else {
                assert_eq!(
                    res.expect_err("unexpected attribute rejected").to_string(),
                    "unit requires empty tagged payload"
                );
            }
        }

        // 2. Child-tagged unit allows exact scalar_bytes whitespace (text_bytes starts at 0) and rejects excess across nodes.
        let doc_ok = TestDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<u>  <kind>A</kind></u>",
        ))
        .expect("doc");
        dom::unit(
            doc_ok.document_element().expect("root"),
            "kind",
            true,
            &mut Context::new(Limits::default().with_scalar_bytes(2)),
        )
        .expect("2-byte whitespace fits scalar_bytes(2)");

        let doc_over = TestDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<u>  <!--c-->  <kind>A</kind></u>",
        ))
        .expect("doc");
        let err = dom::unit(
            doc_over.document_element().expect("root"),
            "kind",
            true,
            &mut Context::new(Limits::default().with_scalar_bytes(3)),
        )
        .expect_err("4 bytes of whitespace across two text nodes exceeds scalar_bytes(3)");
        assert!(matches!(
            err.cause(),
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 3
            }
        ));

        // 3. Attribute-tagged unit rejects whitespace text nodes directly (not via scalar budget).
        let doc_attr_ws = TestDocument::parse(
            crate::stream::adapters::StringEventReader::from_str("<u kind='A'>  <!--c-->  </u>"),
        )
        .expect("doc");
        let err = dom::unit(
            doc_attr_ws.document_element().expect("root"),
            "kind",
            false,
            &mut Context::new(Limits::default().with_scalar_bytes(3)),
        )
        .expect_err("attribute-tagged unit rejects whitespace");
        assert_eq!(err.to_string(), "unit requires empty tagged payload");

        // 4. Child-tagged unit rejects mixed whitespace + non-whitespace text.
        let doc_non_ws = TestDocument::parse(crate::stream::adapters::StringEventReader::from_str(
            "<u> x<kind>A</kind></u>",
        ))
        .expect("doc");
        let err = dom::unit(
            doc_non_ws.document_element().expect("root"),
            "kind",
            true,
            &mut Context::new(Limits::default()),
        )
        .expect_err("non-whitespace text rejected");
        assert_eq!(err.to_string(), "unit requires empty tagged payload");
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dom_mark_and_write_validate_attribute_vs_child_tag_names() {
        use crate::serialization::Limits;

        let mut doc = crate::dom::Document::new().expect("doc");
        let mut root = doc.append_element("root").expect("root");
        dom::mark(
            &mut root,
            "xmlns",
            "A",
            true,
            &mut Context::new(Limits::default()),
        )
        .expect("child tag may be named xmlns");
        let mut doc2 = crate::dom::Document::new().expect("doc2");
        let mut root2 = doc2.append_element("root").expect("root");
        assert_eq!(
            dom::mark(
                &mut root2,
                "xmlns",
                "A",
                false,
                &mut Context::new(Limits::default()),
            )
            .expect_err("attribute tag named xmlns must fail")
            .to_string(),
            "invalid XML attribute"
        );

        let mut out = String::new();
        dom::write(
            XmlName::new("r"),
            &mut out,
            "xmlns",
            "A",
            true,
            &mut Context::new(Limits::default()),
            |out, _| {
                out.push_str("<r/>");
                Ok(())
            },
        )
        .expect("child tag xmlns writes cleanly");
        assert_eq!(out, "<r><xmlns>A</xmlns></r>");

        assert_eq!(
            dom::write(
                XmlName::new("r"),
                &mut String::new(),
                "xmlns",
                "A",
                false,
                &mut Context::new(Limits::default()),
                |out, _| {
                    out.push_str("<r/>");
                    Ok(())
                },
            )
            .expect_err("attribute tag xmlns rejected")
            .to_string(),
            "invalid XML attribute"
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dom_write_tracks_and_restores_default_namespace_context() {
        use crate::serialization::Limits;

        let write_tag = |name: XmlName<'_>, ctx: &mut Context, payload: &str| -> String {
            let mut out = String::new();
            dom::write(name, &mut out, "kind", "A", true, ctx, |out, _| {
                out.push_str(payload);
                Ok(())
            })
            .expect("dom::write succeeds");
            out
        };

        let mut ctx = Context::new(Limits::default());
        ctx.replace_default_namespace(true);
        assert_eq!(
            write_tag(XmlName::new("r"), &mut ctx, "<r/>"),
            "<r><kind xmlns=\"\">A</kind></r>"
        );
        assert!(ctx.has_default_namespace());

        let mut ctx = Context::new(Limits::default());
        assert_eq!(
            write_tag(
                XmlName {
                    local: "r",
                    prefix: None,
                    namespace: Some("urn:a"),
                },
                &mut ctx,
                "<r/>",
            ),
            "<r><kind xmlns=\"\">A</kind></r>"
        );
        assert!(
            !ctx.has_default_namespace(),
            "default namespace flag must be restored after child tag write"
        );

        let mut ctx = Context::new(Limits::default());
        assert_eq!(
            write_tag(
                XmlName {
                    local: "r",
                    prefix: Some("p"),
                    namespace: Some("urn:a"),
                },
                &mut ctx,
                "<p:r/>",
            ),
            "<p:r><kind>A</kind></p:r>"
        );

        assert_eq!(
            write_tag(
                XmlName::new("r"),
                &mut Context::new(Limits::default()),
                "<r xmlns=\"urn:a\"/>",
            ),
            "<r xmlns=\"urn:a\"><kind xmlns=\"\">A</kind></r>"
        );

        let mut ctx = Context::new(Limits::default());
        ctx.replace_default_namespace(true);
        assert_eq!(
            write_tag(XmlName::new("r"), &mut ctx, "<r xmlns=\"\"/>"),
            "<r xmlns=\"\"><kind>A</kind></r>"
        );

        assert_eq!(
            write_tag(
                XmlName::new("r"),
                &mut Context::new(Limits::default()),
                "<r foo=\"bar\"/>",
            ),
            "<r foo=\"bar\"><kind>A</kind></r>"
        );
    }
}
