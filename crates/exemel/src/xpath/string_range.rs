//! The `XPointer` `string-range` function and its supporting point/range types.
//!

use alloc::vec::Vec;

use crate::NodeKind;
#[cfg(all(test, feature = "readwrite-dom"))]
use crate::dom::Document;
use crate::dom::{Navigator, NodeHandle};

/// A position between two characters in a text node.
///
/// The point is [`offset`](XPointerPoint::offset) characters into the text of
/// [`node`](XPointerPoint::node), just before the character at that offset. Offset 0 is the start
/// of the text. An offset equal to the text length is the point after the last character. Offsets
/// count Unicode scalar values (`char` values), not bytes. The node handle belongs to the navigator
/// that gave the point, and the point does not keep that navigator alive.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xpath::{XPath, string_range};
///
/// let doc = Document::parse(StringEventReader::from_str("<p>ab<b>cd</b></p>"))?;
/// let texts = XPath::compile("//text()")?.select_nodes(doc.root().as_node())?;
/// let holder = doc.document_element().ok_or("missing p")?.as_node();
///
/// // The match "bc" starts in the text "ab" and ends in the text "cd".
/// let ranges = string_range(holder, "bc", None, None);
/// let range = ranges.first().ok_or("no match")?;
/// let start = range.start();
/// assert_eq!(start.node(), texts[0]);
/// assert_eq!(start.offset(), 1);
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct XPointerPoint {
    /// The text node the point lies within (or at the edge of).
    node: NodeHandle,
    /// The character offset within `node`'s text.
    offset: usize,
}

impl XPointerPoint {
    /// Returns the handle of the text node that contains the point.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::{XPath, string_range};
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<p>ab<b>cd</b></p>"))?;
    /// let texts = XPath::compile("//text()")?.select_nodes(doc.root().as_node())?;
    /// let holder = doc.document_element().ok_or("missing p")?.as_node();
    ///
    /// // The match "bc" starts in the text "ab" and ends in the text "cd".
    /// let ranges = string_range(holder, "bc", None, None);
    /// let range = ranges.first().ok_or("no match")?;
    /// assert_eq!(range.end().node(), texts[1]);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub const fn node(&self) -> NodeHandle {
        self.node
    }

    /// Returns the number of characters before the point in its text node.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::string_range;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<p>ab<b>cd</b></p>"))?;
    /// let holder = doc.document_element().ok_or("missing p")?.as_node();
    ///
    /// // The match "bc" starts in the text "ab" and ends in the text "cd".
    /// let ranges = string_range(holder, "bc", None, None);
    /// let range = ranges.first().ok_or("no match")?;
    /// assert_eq!(range.end().offset(), 1);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.offset
    }
}

/// A run of text from a start point to an end point.
///
/// This type is the result of the `XPointer` `range` and `string-range` functions. The text starts
/// at [`start`](XPointerRange::start) and stops just before [`end`](XPointerRange::end). If the two
/// points are equal, the range holds no text. A range can span many text nodes. It does not keep
/// its document alive.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xpath::{XPath, string_range};
///
/// let doc = Document::parse(StringEventReader::from_str("<p>ab<b>cd</b></p>"))?;
/// let texts = XPath::compile("//text()")?.select_nodes(doc.root().as_node())?;
/// let holder = doc.document_element().ok_or("missing p")?.as_node();
///
/// // The match "bc" starts in the text "ab" and ends in the text "cd".
/// let ranges = string_range(holder, "bc", None, None);
/// let range = ranges.first().ok_or("no match")?;
/// assert_eq!((range.start().node(), range.start().offset()), (texts[0], 1));
/// assert_eq!((range.end().node(), range.end().offset()), (texts[1], 1));
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct XPointerRange {
    /// The inclusive start point.
    start: XPointerPoint,
    /// The exclusive end point.
    end: XPointerPoint,
}

impl XPointerRange {
    /// Returns the first point of the range, which is part of the range.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::string_range;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<p>ab<b>cd</b></p>"))?;
    /// let holder = doc.document_element().ok_or("missing p")?.as_node();
    ///
    /// // The match "bc" starts in the text "ab" and ends in the text "cd".
    /// let ranges = string_range(holder, "bc", None, None);
    /// let range = ranges.first().ok_or("no match")?;
    /// assert_eq!(range.start().offset(), 1);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub const fn start(&self) -> XPointerPoint {
        self.start
    }

    /// Returns the point just after the last character of the range.
    ///
    /// The end point is not part of the range.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::Document;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyDocument as Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xpath::string_range;
    ///
    /// let doc = Document::parse(StringEventReader::from_str("<p>ab<b>cd</b></p>"))?;
    /// let holder = doc.document_element().ok_or("missing p")?.as_node();
    ///
    /// // The match "bc" starts in the text "ab" and ends in the text "cd".
    /// let ranges = string_range(holder, "bc", None, None);
    /// let range = ranges.first().ok_or("no match")?;
    /// assert_eq!(range.end().offset(), 1);
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[must_use]
    pub const fn end(&self) -> XPointerPoint {
        self.end
    }
}

/// Finds each occurrence of `search` in the text inside `holder`, as the `XPointer` `string-range()` function does.
///
/// The full function is `string-range(location, search, offset, length)`, and `holder` is the
/// single location. The search covers the text and CDATA content of `holder` and its descendants,
/// joined in document order. Attributes, comments, and processing instructions do not count.
/// A match can span text nodes. The result has one range for each match, in document order, and
/// matches do not overlap.
///
/// The `offset` and `length` arguments select part of each match:
///
/// - The `offset` is the start of the range, counted from 1 at the first character of the match.
///   `None` and `Some(0)` both mean 1.
/// - The `length` is the number of characters in the range. `None` means the length of `search`.
///   `Some(0)` gives a range with no text.
/// - With both set to `None`, each range covers exactly the matched text.
///
/// A range does not extend past the end of the text, and a match whose range starts past the end
/// is left out. Offsets count Unicode scalar values (`char` values), not UTF-8 bytes. An empty
/// `search` gives no ranges. The specification instead selects every point in this case.
///
/// # Examples
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xpath::string_range;
///
/// let doc = Document::parse(StringEventReader::from_str("<p>café café</p>"))?;
/// let holder = doc.document_element().ok_or("missing p")?.as_node();
///
/// let ranges = string_range(holder, "café", None, None);
/// assert_eq!(ranges.len(), 2);
/// assert_eq!((ranges[0].start().offset(), ranges[0].end().offset()), (0, 4));
/// assert_eq!((ranges[1].start().offset(), ranges[1].end().offset()), (5, 9));
///
/// // Select the two characters "af" in each match.
/// let inner = string_range(holder, "café", Some(2), Some(2));
/// assert_eq!((inner[1].start().offset(), inner[1].end().offset()), (6, 8));
///
/// assert!(string_range(holder, "", None, None).is_empty());
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
#[must_use]
pub fn string_range(
    holder: crate::dom::NodeRef<'_, impl Navigator + ?Sized>,
    search: impl AsRef<str>,
    offset: Option<usize>,
    length: Option<usize>,
) -> Vec<XPointerRange> {
    let search = search.as_ref();
    let needle: Vec<char> = search.chars().collect();
    if
    // #[gamma::skip(cond.always_false, tag = "outofmem", reason = "An empty needle matches forever without advancing and appends unbounded ranges.")]
    needle.is_empty() {
        return Vec::new();
    }

    // Flatten the subtree's text into a character stream with a map back to (text node, local
    // character offset) for each character.
    let mut chars: Vec<char> = Vec::new();
    let mut map: Vec<(NodeHandle, usize)> = Vec::new();
    let push_text = |node: crate::dom::NodeRef<'_, _>,
                     chars: &mut Vec<char>,
                     map: &mut Vec<(NodeHandle, usize)>| {
        if matches!(node.kind(), NodeKind::Text | NodeKind::CData)
            && let Some(text) = node.node_text()
        {
            for (local, ch) in text.chars().enumerate() {
                chars.push(ch);
                map.push((node.handle(), local));
            }
        }
    };
    push_text(holder, &mut chars, &mut map);
    for d in holder.descendants() {
        push_text(d, &mut chars, &mut map);
    }

    let off = offset.unwrap_or_default().max(1);
    let len = length.unwrap_or(needle.len());
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= chars.len() {
        if chars[i..i + needle.len()] == needle[..] {
            let rs = i.saturating_add(off).saturating_sub(1);
            let re = rs.saturating_add(len);
            if rs <= chars.len() {
                out.push(XPointerRange {
                    start: point_at(&map, holder.handle(), rs),
                    end: point_at(
                        &map,
                        holder.handle(),
                        re.min(
                            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "This increments only the end-point clamp passed to point_at, not the match loop or start-bound guard. Each flattened character appends exactly one map entry, so map.len()==chars.len()==N. min(re,N) and min(re,N+1) differ only for re>=N+1, producing N versus N+1. Both map.get indices are out of range and point_at returns the identical final text-node end point. Vec<char> length is bounded by isize::MAX/size_of(char), so N+1 cannot overflow. The change adds fixed arithmetic only.")]
                            chars.len(),
                        ),
                    ),
                });
            }
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "A successful match must advance before another range is appended.")]
            i += needle.len();
        } else {
            // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "A nonmatching position must advance to avoid an endless search.")]
            i += 1;
        }
    }
    out
}

/// Map a global character index to a concrete point.
/// Indices past the last character resolve to the point just after the final character.
/// An empty stream resolves to the start of `holder`.
fn point_at(map: &[(NodeHandle, usize)], holder: NodeHandle, idx: usize) -> XPointerPoint {
    if let Some(&(node, offset)) = map.get(idx) {
        XPointerPoint { node, offset }
    } else if let Some(&(node, offset)) = map.last() {
        XPointerPoint {
            node,
            offset: offset + 1,
        }
    } else {
        XPointerPoint {
            node: holder,
            offset: 0,
        }
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test fixtures are expected to parse")]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use core::hash;

    #[test]
    fn points_and_ranges_are_hashable() {
        fn assert_hash<T: hash::Hash>() {}
        assert_hash::<XPointerPoint>();
        assert_hash::<XPointerRange>();
    }

    #[test]
    fn string_range_does_not_admit_a_start_one_character_after_the_holder() {
        let document = Document::parse(StringEventReader::from_str("<r>ab</r>")).unwrap();
        let holder = document.document_element().unwrap().as_node();
        assert_eq!(string_range(holder, "a", Some(4), Some(0)).len(), 0);
        let boundary = string_range(holder, "a", Some(3), Some(0));
        assert_eq!(boundary.len(), 1);
        assert_eq!(boundary[0].start(), boundary[0].end());
    }

    #[test]
    fn point_at_empty_stream_returns_holder_start() {
        let d = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let holder = d
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        assert_eq!(
            point_at(&[], holder, 10),
            XPointerPoint {
                node: holder,
                offset: 0,
            }
        );
    }

    #[test]
    fn string_range_covers_boundaries_offsets_and_non_overlapping_matches() {
        let doc = Document::parse(StringEventReader::from_str("<r>abababa</r>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let holder = doc.cursor_children(root).next().unwrap();
        let whole = string_range(
            crate::dom::NavigatorExt::node(&doc, holder).expect("retained source position"),
            "ba",
            None,
            None,
        );
        assert_eq!(whole.len(), 3);
        assert_eq!(whole[0].start().offset(), 1);
        assert_eq!(whole[0].end().offset(), 3);

        let collapsed = string_range(
            crate::dom::NavigatorExt::node(&doc, holder).expect("retained source position"),
            "ba",
            Some(3),
            Some(0),
        );
        assert_eq!(collapsed.len(), 3);
        assert_eq!(collapsed[0].start(), collapsed[0].end());

        let clamped = string_range(
            crate::dom::NavigatorExt::node(&doc, holder).expect("retained source position"),
            "ba",
            Some(0),
            Some(1),
        );
        assert_eq!(clamped[0].start().offset(), 1);
        assert_eq!(clamped[0].end().offset(), 2);
        assert_eq!(
            (string_range(
                crate::dom::NavigatorExt::node(&doc, holder).expect("retained source position"),
                "",
                None,
                None
            ))
            .len(),
            0
        );

        let overlaps = Document::parse(StringEventReader::from_str("<r>aaaa</r>")).unwrap();
        let overlaps_root = overlaps
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let overlaps_text = overlaps.cursor_children(overlaps_root).next().unwrap();
        assert_eq!(
            string_range(
                crate::dom::NavigatorExt::node(&overlaps, overlaps_text)
                    .expect("retained source position"),
                "aa",
                None,
                None
            )
            .len(),
            2
        );
    }
}
