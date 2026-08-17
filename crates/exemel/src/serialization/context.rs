use alloc::{string::String, sync::Arc, vec::Vec};
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicUsize, Ordering};

use smallvec::SmallVec;

use super::{Error, Limit, Limits};
use crate::XmlEvent;
#[cfg(feature = "readwrite-dom")]
use crate::XmlName;
use crate::sync::OnceSlot;
#[cfg(feature = "readwrite-dom")]
use core::mem;

#[derive(Clone, Copy)]
enum WorkLimit {
    VariantTrials,
    ReplayEvents,
}

#[derive(Debug)]
struct WorkBudget {
    variant_trials: AtomicUsize,
    replay_events: AtomicUsize,
    max_variant_trials: usize,
    max_replay_events: usize,
    parent: Option<Arc<Self>>,
}

impl WorkBudget {
    const fn new(limits: Limits, parent: Option<Arc<Self>>) -> Self {
        Self {
            variant_trials: AtomicUsize::new(0),
            replay_events: AtomicUsize::new(0),
            max_variant_trials: limits.variant_trials(),
            max_replay_events: limits.replay_events(),
            parent,
        }
    }

    fn charge(&self, work_limit: WorkLimit) -> Result<(), Error> {
        let (limit, counter, maximum) = match work_limit {
            WorkLimit::VariantTrials => (
                Limit::VariantTrials,
                &self.variant_trials,
                self.max_variant_trials,
            ),
            WorkLimit::ReplayEvents => (
                Limit::ReplayEvents,
                &self.replay_events,
                self.max_replay_events,
            ),
        };
        counter
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |previous| {
                previous.checked_add(1).filter(|&next| next <= maximum)
            })
            .map_err(|_previous| Error::LimitExceeded { limit, maximum })?;
        if let Some(parent) = &self.parent
            && let Err(error) = parent.charge(work_limit)
        {
            counter.fetch_sub(1, Ordering::Relaxed);
            return Err(error);
        }
        Ok(())
    }
}

/// The resource counters of one mapping operation, shared by all nested values.
///
/// The library creates one context for each operation and passes it to every nested mapping.
/// The context counts the element depth, the scalar bytes, and the collection entries, and compares them with the [`Limits`].
/// A custom mapping uses the context to apply the same limits as the library.
/// The context also formats scalar values with the scalar limit.
///
/// # Examples
///
/// ```
/// use exemel::serialization::{Context, Limits};
///
/// let limits = Limits::default().with_depth(2).with_collection_entries(3);
/// let mut context = Context::new(limits);
/// context.enter_element()?;
/// context.enter_element()?;
/// assert_eq!(context.depth(), 2);
/// assert!(context.enter_element().is_err());
/// context.leave_element();
/// context.leave_element();
/// assert_eq!(context.depth(), 0);
///
/// assert!(context.collection_entries(3).is_ok());
/// assert!(context.collection_entries(4).is_err());
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Debug)]
pub struct Context {
    pub(crate) foreign_names: Option<crate::Interner>,
    limits: Limits,
    text_bytes: SmallVec<[usize; 8]>,
    work: OnceSlot<Arc<WorkBudget>>,
    parent_work: Option<Arc<WorkBudget>>,
    #[cfg(feature = "readwrite-dom")]
    default_namespace: bool,
}

impl Context {
    /// Creates a context with new counters for one mapping operation.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            foreign_names: None,
            limits,
            text_bytes: SmallVec::new(),
            work: OnceSlot::new(),
            parent_work: None,
            #[cfg(feature = "readwrite-dom")]
            default_namespace: false,
        }
    }

    pub(super) fn replay_context(&self) -> Self {
        let work = OnceSlot::new();
        // Initialize the parent too, so forks made before the first charge share its budget.
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        work.get_or_init(|| Arc::clone(self.shared_work()));
        Self {
            foreign_names: None,
            limits: self.limits,
            text_bytes: self.text_bytes.clone(),
            work,
            parent_work: self.parent_work.clone(),
            #[cfg(feature = "readwrite-dom")]
            default_namespace: self.default_namespace,
        }
    }

    /// Creates a fresh per-value context whose `VariantTrials` and `ReplayEvents` charges also
    /// debit this enclosing context's cumulative work budget.
    pub(super) fn child_context(&self, limits: Limits) -> Self {
        Self {
            foreign_names: None,
            limits,
            text_bytes: SmallVec::new(),
            work: OnceSlot::new(),
            parent_work: Some(Arc::clone(self.shared_work())),
            #[cfg(feature = "readwrite-dom")]
            default_namespace: false,
        }
    }

    fn shared_work(&self) -> &Arc<WorkBudget> {
        self.work
            .get_or_init(|| Arc::new(WorkBudget::new(self.limits, self.parent_work.clone())))
    }

    /// Charges one untagged enum candidate against the shared operation budget.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LimitExceeded`] when no candidate budget remains.
    #[doc(hidden)]
    pub fn variant_trial(&self) -> Result<(), Error> {
        self.shared_work().charge(WorkLimit::VariantTrials)
    }

    pub(super) fn replay_event(&self) -> Result<(), Error> {
        self.shared_work().charge(WorkLimit::ReplayEvents)
    }

    /// Keeps at most four candidate failures, replacing nested variant trees with a summary.
    #[doc(hidden)]
    pub fn retain_variant_failure(failures: &mut Vec<Error>, error: Error) {
        if failures.len() < 4 {
            failures.push(if matches!(error.cause(), Error::NoMatchingVariant(_)) {
                Error::mapping("nested enum variants did not match")
            } else {
                error
            });
        }
    }

    /// Returns the limits of this operation.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Checks the size of one collection, before you add or produce its next entry.
    ///
    /// Pass the number of entries that the collection will have after the next entry.
    ///
    /// # Errors
    ///
    /// Returns a collection-entry limit error if `count` is more than the limit.
    pub fn collection_entries(&self, count: usize) -> Result<(), Error> {
        self.limits.check(Limit::CollectionEntries, count)
    }

    /// Counts one more element level, before you allocate the content of the element.
    ///
    /// Call [`Self::leave_element`] when the element ends.
    ///
    /// # Errors
    ///
    /// Returns a depth-limit error if the new depth is more than the limit.
    pub fn enter_element(&mut self) -> Result<(), Error> {
        self.limits
            .check(Limit::Depth, self.text_bytes.len().saturating_add(1))?;
        self.text_bytes.push(0);
        Ok(())
    }

    /// Removes the current element level, after the element succeeds or fails.
    pub fn leave_element(&mut self) {
        self.text_bytes.pop();
    }

    /// Returns the current number of element levels.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.text_bytes.len()
    }

    #[cfg(feature = "readwrite-dom")]
    #[doc(hidden)]
    pub fn replace_default_namespace(&mut self, active: bool) -> bool {
        mem::replace(&mut self.default_namespace, active)
    }

    #[cfg(feature = "readwrite-dom")]
    #[doc(hidden)]
    #[must_use]
    pub const fn has_default_namespace(&self) -> bool {
        self.default_namespace
    }

    #[cfg(feature = "readwrite-dom")]
    pub(super) fn replace_element_namespace(&mut self, name: XmlName<'_>) -> bool {
        let previous = self.default_namespace;
        if name.prefix.is_none() {
            self.default_namespace = name.namespace.is_some();
        }
        previous
    }

    pub(super) fn observe_text(&mut self, text: &str) -> Result<(), Error> {
        if let Some(bytes) = self.text_bytes.last_mut() {
            *bytes = self.limits.add_scalar_bytes(*bytes, text.len())?;
        }
        Ok(())
    }

    /// Formats a scalar value and adds it to `out` as escaped XML text.
    ///
    /// The method does not clear `out`. After an error, `out` can contain part of the escaped value.
    /// The scalar limit applies to the unescaped text of this one value.
    ///
    /// # Errors
    ///
    /// Returns an error for a character that XML forbids, too many scalar bytes, or a formatting error.
    #[cfg(feature = "readwrite-dom")]
    pub fn write_text(&self, value: &impl fmt::Display, out: &mut String) -> Result<(), Error> {
        self.write_escaped(value, out, false)
    }

    /// Formats a scalar value and adds it to `out` as an escaped XML attribute value.
    ///
    /// The method does not clear `out`. After an error, `out` can contain part of the escaped value.
    ///
    /// # Errors
    ///
    /// Returns an error for a character that XML forbids, too many scalar bytes, or a formatting error.
    #[cfg(feature = "readwrite-dom")]
    pub fn write_attribute(
        &self,
        value: &impl fmt::Display,
        out: &mut String,
    ) -> Result<(), Error> {
        self.write_escaped(value, out, true)
    }

    #[cfg(feature = "readwrite-dom")]
    fn write_escaped(
        &self,
        value: &impl fmt::Display,
        out: &mut String,
        attribute: bool,
    ) -> Result<(), Error> {
        let mut writer = EscapedWriter {
            out,
            maximum: self.limits.scalar_bytes(),
            count: 0,
            error: None,
            attribute,
        };
        let formatted = write!(&mut writer, "{value}");
        if let Some(error) = writer.error {
            return Err(error);
        }
        formatted.map_err(Error::Format)
    }

    /// Formats one scalar value into `out` and stops at the scalar limit.
    ///
    /// The method clears `out` first. After success, `out` contains only this value.
    /// After an error, `out` can contain part of the value, even when the formatter itself fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::{Context, Limits};
    /// # fn main() -> Result<(), exemel::serialization::Error> {
    /// let context = Context::new(Limits::default());
    /// let mut out = String::from("old");
    /// context.format(&"new", &mut out)?;
    /// assert_eq!(out, "new");
    /// # #[cfg(feature = "readwrite-dom")]
    /// {
    /// context.write_text(&"&", &mut out)?;
    /// assert_eq!(out, "new&amp;");
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the formatting error unchanged.
    /// Also returns an error for a character that XML forbids or for too many scalar bytes.
    pub fn format(&self, value: &impl fmt::Display, out: &mut String) -> Result<(), Error> {
        out.clear();
        let mut writer = ScalarWriter {
            out,
            maximum: self.limits.scalar_bytes(),
            error: None,
        };
        let formatted = write!(&mut writer, "{value}");
        if let Some(error) = writer.error {
            return Err(error);
        }
        formatted.map_err(Error::Format)
    }

    pub(crate) fn observe(&mut self, event: &XmlEvent<'_>) -> Result<(), Error> {
        match event {
            XmlEvent::StartElement { attributes, .. } => {
                self.limits
                    .check(Limit::Depth, self.text_bytes.len().saturating_add(1))?;
                for attr in attributes {
                    self.limits
                        .check(Limit::ScalarBytes, attr.value.as_str().len())?;
                }
                self.text_bytes.push(0);
            }
            XmlEvent::Text(text) | XmlEvent::CData(text) => {
                self.observe_text(text.as_str())?;
            }
            XmlEvent::EndElement { .. } => {
                self.text_bytes.pop();
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(feature = "readwrite-dom")]
struct EscapedWriter<'a> {
    out: &'a mut String,
    maximum: usize,
    count: usize,
    error: Option<Error>,
    attribute: bool,
}

#[cfg(feature = "readwrite-dom")]
impl Write for EscapedWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let text = s;
        if self.error.is_some() {
            return Err(fmt::Error);
        }
        if !crate::chars::is_xml_text_10(text) {
            self.error = Some(Error::mapping("scalar contains an XML-forbidden character"));
            return Err(fmt::Error);
        }
        if text.len() > self.maximum.saturating_sub(self.count) {
            self.error = Some(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: self.maximum,
            });
            return Err(fmt::Error);
        }
        self.count += text.len();
        if self.attribute {
            crate::dom::derive_support::esc_attr(text, self.out);
        } else {
            crate::dom::derive_support::esc_text(text, self.out);
        }
        Ok(())
    }
}

struct ScalarWriter<'a> {
    out: &'a mut String,
    maximum: usize,
    error: Option<Error>,
}

impl Write for ScalarWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let text = s;
        if self.error.is_some() {
            return Err(fmt::Error);
        }
        if !crate::chars::is_xml_text_10(text) {
            self.error = Some(Error::mapping("scalar contains an XML-forbidden character"));
            return Err(fmt::Error);
        }
        if text.len() > self.maximum.saturating_sub(self.out.len()) {
            self.error = Some(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: self.maximum,
            });
            return Err(fmt::Error);
        }
        self.out.push_str(text);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Context, Error, Limit, Limits};

    #[test]
    fn replay_forks_share_budgets_before_and_after_the_first_charge() -> Result<(), Error> {
        let limits = Limits::default()
            .with_variant_trials(2)
            .with_replay_events(2);
        let context = Context::new(limits);
        let before = context.replay_context();
        context.variant_trial()?;
        let after = context.replay_context();
        before.variant_trial()?;
        let nested = before.replay_context();
        for context in [&context, &before, &after, &nested] {
            assert!(matches!(
                context.variant_trial(),
                Err(Error::LimitExceeded {
                    limit: Limit::VariantTrials,
                    maximum: 2,
                })
            ));
        }
        before.replay_event()?;
        after.replay_event()?;
        for context in [&context, &before, &after, &nested] {
            assert!(matches!(
                context.replay_event(),
                Err(Error::LimitExceeded {
                    limit: Limit::ReplayEvents,
                    maximum: 2,
                })
            ));
        }
        Ok(())
    }

    #[test]
    fn cumulative_text_overflow_preserves_the_previous_accounting() -> Result<(), Error> {
        let mut context = Context::new(Limits::default().with_scalar_bytes(usize::MAX));
        context.enter_element()?;
        // Represent a long-running stream without processing an address space of input.
        context.text_bytes[0] = usize::MAX - 1;
        assert!(matches!(
            context.observe_text("ab"),
            Err(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: usize::MAX
            }),
        ));
        assert_eq!(context.text_bytes[0], usize::MAX - 1);
        context.observe_text("a")?;
        assert_eq!(context.text_bytes[0], usize::MAX);
        assert!(matches!(
            context.observe_text("a"),
            Err(Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: usize::MAX
            }),
        ));
        assert_eq!(context.text_bytes[0], usize::MAX);
        Ok(())
    }

    #[test]
    fn child_work_budget_rolls_back_counter_when_parent_rejects_charge() {
        use core::sync::atomic::Ordering;

        let parent = Context::new(Limits::default().with_variant_trials(1));
        let child = parent.child_context(Limits::default().with_variant_trials(3));
        child.variant_trial().expect("first charge fits both");
        assert_eq!(
            child.shared_work().variant_trials.load(Ordering::Relaxed),
            1
        );
        let error = child
            .variant_trial()
            .expect_err("second charge exceeds parent budget");
        assert!(matches!(
            error,
            Error::LimitExceeded {
                limit: Limit::VariantTrials,
                maximum: 1,
            }
        ));
        assert_eq!(
            child.shared_work().variant_trials.load(Ordering::Relaxed),
            1,
            "failed parent charge must roll back child counter by exactly one"
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn replay_context_preserves_default_namespace_flag() {
        let mut context = Context::new(Limits::default());
        assert!(!context.replay_context().has_default_namespace());
        context.replace_default_namespace(true);
        assert!(context.replay_context().has_default_namespace());
    }

    #[test]
    fn retain_variant_failure_summarizes_nested_variant_errors_and_keeps_others() {
        use alloc::string::ToString;
        use alloc::vec;

        let mut failures = alloc::vec::Vec::new();
        Context::retain_variant_failure(
            &mut failures,
            Error::NoMatchingVariant(vec![Error::mapping("inner")]).at_field("nested"),
        );
        Context::retain_variant_failure(&mut failures, Error::mapping("leaf"));
        assert_eq!(failures.len(), 2);
        assert_eq!(
            failures[0].to_string(),
            "nested enum variants did not match"
        );
        assert_eq!(failures[1].to_string(), "leaf");
    }
}
