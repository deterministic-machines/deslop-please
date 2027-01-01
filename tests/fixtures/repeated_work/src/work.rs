use std::cell::Cell;
use std::str::FromStr;

pub struct Page {
    pub text: String,
    pub seen: Cell<usize>,
}

impl Page {
    /// Answers otherwise the next time.
    pub fn unseen(&self) -> Vec<&str> {
        self.seen.set(self.seen.get() + 1);
        self.text.lines().skip(self.seen.get()).collect()
    }
}

pub fn words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    for word in text.split(' ') {
        words.push(word);
    }
    words
}

pub fn is_short(text: &str) -> bool {
    words(text).len() < 10
}

pub fn first(text: &str) -> &str {
    words(text)[0]
}

/// Does its work for some texts only.
pub fn last(text: &str) -> &str {
    if text.is_empty() { text } else { words(text)[0] }
}

pub fn hex(digest: &[u8; 32]) -> String {
    let mut hex = String::new();
    for byte in digest {
        hex.push(char::from(*byte));
    }
    hex
}

pub fn parsed<T: FromStr>(text: &str) -> Vec<T> {
    text.split(' ').filter_map(|word| word.parse().ok()).collect()
}

pub fn every<const N: usize>(text: &str) -> Vec<char> {
    text.chars().step_by(N).collect()
}

pub fn listed(path: &str) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

pub fn letters(text: &str) -> impl Iterator<Item = char> {
    text.chars().filter(|letter| letter.is_alphabetic())
}

pub fn shorten(text: &mut String) {
    text.pop();
}
