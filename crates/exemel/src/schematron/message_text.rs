use alloc::string::String;

use crate::Result;
use crate::xpath::MaterializationBudget;

#[derive(Default)]
pub(super) struct MessageText {
    text: String,
    raw_bytes: usize,
    pending_space: bool,
}

impl MessageText {
    pub(super) fn push_str(&mut self, value: &str, budget: &MaterializationBudget) -> Result<()> {
        budget.charge(value.len())?;
        self.raw_bytes = self.raw_bytes.saturating_add(value.len());
        self.text.reserve(value.len());
        #[cfg(all(test, feature = "std"))]
        let reserved_capacity = self.text.capacity();
        if value.starts_with(char::is_whitespace) {
            self.pending_space = !self.text.is_empty();
        }
        for word in value.split_whitespace() {
            if self.pending_space {
                self.text.push(' ');
            }
            self.text.push_str(word);
            self.pending_space = true;
        }
        if value.ends_with(|c: char| !c.is_whitespace()) {
            self.pending_space = false;
        }
        #[cfg(all(test, feature = "std"))]
        if self.text.capacity() != reserved_capacity {
            crate::dom::campaign_work::record(
                crate::dom::campaign_work::Work::SchematronMessageGrowth,
            );
        }
        Ok(())
    }

    pub(super) fn finish(self, budget: &MaterializationBudget) -> Result<String> {
        // Keep the original joined-text charge even though no raw buffer is built.
        budget.charge(self.raw_bytes)?;
        Ok(self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "std")]
    use alloc::vec;
    use alloc::vec::Vec;

    #[cfg(feature = "std")]
    #[test]
    fn multiword_messages_reserve_before_copying_their_individual_words() {
        let input = vec!["word"; 512].join(" ");
        let mut text = MessageText::default();
        let budget = MaterializationBudget::default();
        let ((), work) =
            crate::dom::campaign_work::observe(|| text.push_str(&input, &budget).expect("message"));
        assert_eq!(text.finish(&budget).expect("joined message"), input);
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::SchematronMessageGrowth));
    }

    #[test]
    fn fragments_preserve_word_boundaries_and_original_materialization_charges() {
        for text in [
            "",
            "abc",
            " a  b ",
            "\u{2003}a\u{a0}b c\u{2009}",
            "a \u{2003} b",
        ] {
            let expected = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let cuts: Vec<_> = (0..=text.len())
                .filter(|&i| text.is_char_boundary(i))
                .collect();
            for &first in &cuts {
                for &second in cuts.iter().filter(|&&i| i >= first) {
                    let mut rendered = MessageText::default();
                    let budget = MaterializationBudget::new(100);
                    for part in [&text[..first], &text[first..second], &text[second..]] {
                        rendered.push_str(part, &budget).expect("enough budget");
                    }
                    assert_eq!(rendered.finish(&budget).expect("enough budget"), expected);
                    assert_eq!(budget.remaining(), 100 - 2 * text.len());
                }
            }
        }
    }

    #[test]
    fn both_append_and_join_charges_fail_before_exceeding_the_allowance() {
        let short = MaterializationBudget::new(2);
        assert!(MessageText::default().push_str("abc", &short).is_err());
        let budget = MaterializationBudget::new(5);
        let mut rendered = MessageText::default();
        rendered
            .push_str("abc", &budget)
            .expect("first charge fits");
        rendered
            .finish(&budget)
            .expect_err("finished text exceeds budget");
    }
}
