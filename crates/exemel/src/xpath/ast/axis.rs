//! `XPath` axes.

/// An `XPath` axis.
///
/// [`Step`](super::Step) uses this to select an axis.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[expect(
    clippy::enum_variant_names,
    reason = "SelfAxis disambiguates the XPath self axis"
)]
pub(crate) enum Axis {
    /// `child::`
    Child,
    /// `descendant::`
    Descendant,
    /// `parent::`
    Parent,
    /// `ancestor::`
    Ancestor,
    /// `following-sibling::`
    FollowingSibling,
    /// `preceding-sibling::`
    PrecedingSibling,
    /// `following::`
    Following,
    /// `preceding::`
    Preceding,
    /// `attribute::` (`@`)
    Attribute,
    /// `namespace::`
    Namespace,
    /// `self::`
    SelfAxis,
    /// `descendant-or-self::`
    DescendantOrSelf,
    /// `ancestor-or-self::`
    AncestorOrSelf,
}
