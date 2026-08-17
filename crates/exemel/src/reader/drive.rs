//! Internal event forwarding with reusable start-tag buffers.

use super::{DriveError, StringEventReader};
use crate::Interner;
#[cfg(test)]
use crate::sink::Sink;
#[cfg(test)]
use crate::sink::forward_event;
use crate::{Attribute, NamespaceBinding, XmlEvent};
use alloc::vec::Vec;

/// Drive `sink` to completion from `reader`, forwarding every event.
///
/// # Errors
/// Returns a parser failure or the sink's typed error.
#[cfg(test)]
pub(crate) fn drive<S: Sink>(
    reader: &mut StringEventReader<'_>,
    sink: &mut S,
) -> Result<(), DriveError<S::Error>> {
    reader.drive_raw_events(|event, interner| forward_event(event, interner, sink))
}

pub(super) fn drive_str_events<'input, E>(
    reader: &mut StringEventReader<'input>,
    mut consume: impl FnMut(&XmlEvent<'input>, &Interner) -> Result<(), E>,
) -> Result<(), DriveError<E>> {
    reader.prepare_reusing()?;
    let mut attributes =
    // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "These mutations disable only recycling empty attribute/namespace Vec storage. next_reusing allocates equivalent event buffers when None is supplied. Campaign: 283ae9bd7d81.")]
    Some(Vec::new());
    let mut namespaces =
    // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "These mutations disable only recycling empty attribute/namespace Vec storage. next_reusing allocates equivalent event buffers when None is supplied. Campaign: d7484b26d56c.")]
    Some(Vec::new());
    while let Some(event) = reader.next_reusing(&mut attributes, &mut namespaces) {
        let event = event?;
        let forwarded = consume(&event, reader.interner()).map_err(DriveError::sink);
        // #[gamma::skip(call.replace_with_default, stmt.delete_call, tag = "equivalent", reason = "These mutations disable only recycling empty attribute/namespace Vec storage. next_reusing allocates equivalent event buffers when None is supplied. Campaign: bfa7f96cdf98 573e9f3e117a.")]
        recycle_start_element(event, &mut attributes, &mut namespaces);
        forwarded?;
    }
    Ok(())
}

#[expect(
    clippy::inline_always,
    reason = "measured hot event loop; keeping buffer recycling inline avoids per-element overhead"
)]
#[inline(always)]
// #[gamma::skip(fn_value.unit, tag = "equivalent", reason = "These mutations disable only recycling empty attribute/namespace Vec storage. next_reusing allocates equivalent event buffers when None is supplied. Campaign: 1b0c4a23df75.")]
fn recycle_start_element<'a>(
    event: XmlEvent<'a>,
    attributes: &mut Option<Vec<Attribute<'a>>>,
    namespaces: &mut Option<Vec<NamespaceBinding>>,
) {
    if let XmlEvent::StartElement {
        attributes: mut event_attributes,
        namespaces: mut event_namespaces,
        ..
    } = event
    {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec10:3b956ecdd470 Only recycling start-tag allocations changes. Each next-event parse independently clears the supplied attribute/namespace buffers before filling them, and None allocates fresh buffers.")]
        event_attributes.clear();
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec10:6a04339070fb Only recycling start-tag allocations changes. Each next-event parse independently clears the supplied attribute/namespace buffers before filling them, and None allocates fresh buffers.")]
        event_namespaces.clear();
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:c2c0d7d916b8 Only recycling start-tag allocations changes. Each next-event parse independently clears the supplied attribute/namespace buffers before filling them, and None allocates fresh buffers.")]
        *attributes =
        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Dec10:261ac7a467a9 Only recycling start-tag allocations changes. Each next-event parse independently clears the supplied attribute/namespace buffers before filling them, and None allocates fresh buffers.")]
        // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Dec10:f0c290d61af5 Only recycling start-tag allocations changes. Each next-event parse independently clears the supplied attribute/namespace buffers before filling them, and None allocates fresh buffers.")]
        Some(event_attributes);
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:adc322ff1f8a Only recycling start-tag allocations changes. Each next-event parse independently clears the supplied attribute/namespace buffers before filling them, and None allocates fresh buffers.")]
        *namespaces =
        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Dec10:09f107908093 Only recycling start-tag allocations changes. Each next-event parse independently clears the supplied attribute/namespace buffers before filling them, and None allocates fresh buffers.")]
        // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Dec10:1186ea7b6298 Only recycling start-tag allocations changes. Each next-event parse independently clears the supplied attribute/namespace buffers before filling them, and None allocates fresh buffers.")]
        Some(event_namespaces);
    }
}
