use alloc::boxed::Box;

use crate::model::XmlEvent;
use crate::{Interner, Result};

pub(crate) enum NormalizedEvent<'a> {
    Borrowed(&'a crate::XmlEvent<'a>, &'a Interner),
    Owned(crate::XmlEvent<'a>, &'a Interner),
}

impl NormalizedEvent<'_> {
    #[inline]
    pub(crate) fn parts(&self) -> (&crate::XmlEvent<'_>, &Interner) {
        match self {
            Self::Borrowed(event, names) => (event, names),
            Self::Owned(event, names) => (event, names),
        }
    }
}

#[expect(
    clippy::inline_always,
    reason = "fold native event normalization into the consuming parser loop"
)]
#[inline(always)]
pub(crate) fn normalize<'a>(
    event: &'a XmlEvent<'_, '_>,
    names: &'a mut Option<Box<Interner>>,
) -> Result<NormalizedEvent<'a>> {
    if let Some((event, names)) = event.lending_raw_parts() {
        return Ok(NormalizedEvent::Borrowed(event, names));
    }
    let names = names.get_or_insert_with(|| Box::new(Interner::new()));
    let event = event.to_raw(names)?;
    Ok(NormalizedEvent::Owned(event, names))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::XmlName;

    #[test]
    fn normalize_propagates_interner_capacity_errors() {
        let mut interner = Interner::new();
        interner.set_capacity_limits(interner.len(), interner.stored_bytes());
        let mut names = Some(Box::new(interner));
        let event = XmlEvent::start_element(XmlName::new("fresh_name"));
        let error = normalize(&event, &mut names)
            .err()
            .expect("full interner must fail event normalization");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
    }
}
