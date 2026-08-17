//! Reader type `EntityStack`.

use alloc::string::String;
use alloc::vec::Vec;

/// The names of the general entities being expanded, innermost last. The names share one buffer,
/// so expanding an entity does not allocate once the buffer has grown.
#[derive(Debug, Default)]
pub(super) struct EntityStack {
    names: String,
    ends: Vec<usize>,
}

impl EntityStack {
    pub(super) fn len(&self) -> usize {
        self.ends.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        let mut start = 0;
        self.ends.iter().any(|&end| {
            let found = self.names.get(start..end) == Some(name);
            start = end;
            found
        })
    }

    pub(super) fn push(&mut self, name: &str) {
        self.names.push_str(name);
        self.ends.push(self.names.len());
    }

    pub(super) fn pop(&mut self) {
        if self.ends.pop().is_some() {
            self.names.truncate(self.ends.last().copied().unwrap_or(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::EntityStack;

    #[test]
    fn names_are_found_only_while_pushed() {
        let mut stack = EntityStack::default();
        stack.push("ab");
        stack.push("c");
        stack.push("abc");
        assert_eq!(stack.len(), 3);
        assert!(stack.contains("ab") && stack.contains("c") && stack.contains("abc"));
        assert!(!stack.contains("a") && !stack.contains("bc") && !stack.contains(""));
        stack.pop();
        assert!(!stack.contains("abc") && stack.contains("c"));
        stack.pop();
        stack.pop();
        assert!(stack.is_empty() && !stack.contains("ab"));
        stack.pop();
        stack.push("ab");
        assert!(stack.contains("ab") && !stack.contains("abab"));
    }

    #[test]
    fn interrupted_campaign_popping_then_pushing_reuses_the_remaining_prefix() {
        let mut stack = EntityStack::default();
        stack.push("outer");
        stack.push("inner");
        stack.pop();
        stack.push("replacement");
        assert!(stack.contains("outer"));
        assert!(stack.contains("replacement"));
        assert!(!stack.contains("inner"));
        stack.pop();
        stack.pop();
        stack.push("fresh");
        assert_eq!(stack.len(), 1);
        assert!(stack.contains("fresh"));
        assert!(!stack.contains("outer"));
    }
}
