//! The lines that one run of a member was given, by the number that their sender gave them. They live with its
//! process ([`crate::pty::Run`]) and are all kept as long as it does: for a number of this run it is always known
//! whether its line was typed. Nothing is remembered about another run; a line meant for that one is not typed at all.

use std::collections::HashMap;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

#[derive(Default)]
pub struct Numbers(HashMap<String, Given>);

struct Given {
    text: u64,
    handed_over: bool,
}

/// What is known of a number.
#[derive(Debug, PartialEq, Eq)]
pub enum Known {
    /// The process has the line.
    HandedOver,
    /// It was written, or its write was begun, and nobody can say whether the process has it.
    Unconfirmed,
    /// The number was given to other words.
    OtherText,
}

fn digest(text: &str) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(text)
}

impl Numbers {
    pub fn find(&self, id: &str, text: &str) -> Option<Known> {
        self.0.get(id).map(|given| match given {
            given if given.text != digest(text) => Known::OtherText,
            given if given.handed_over => Known::HandedOver,
            _ => Known::Unconfirmed,
        })
    }

    /// Before the write: should it never be told how it ended, the number is not taken for a new one.
    pub fn begin(&mut self, id: &str, text: &str) {
        self.0.insert(id.into(), Given { text: digest(text), handed_over: false });
    }

    pub fn handed_over(&mut self, id: &str) {
        if let Some(given) = self.0.get_mut(id) {
            given.handed_over = true;
        }
    }

    /// Nothing was written: the line may be sent again under its number.
    pub fn forget(&mut self, id: &str) {
        self.0.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_never_forgotten_unless_nothing_was_written() {
        let mut numbers = Numbers::default();
        for n in 0..1000 {
            numbers.begin(&format!("a-{n}"), "one");
        }
        numbers.handed_over("a-0");
        numbers.forget("a-1");
        assert_eq!(numbers.find("a-0", "one"), Some(Known::HandedOver));
        assert_eq!(numbers.find("a-0", "two"), Some(Known::OtherText));
        assert_eq!(numbers.find("a-1", "one"), None);
        assert_eq!(numbers.find("a-2", "one"), Some(Known::Unconfirmed));
    }
}
