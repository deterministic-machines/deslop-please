use std::cell::Cell;
use std::num::ParseIntError;
use std::ptr::NonNull;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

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

pub fn parsed<Item: FromStr>(text: &str) -> Vec<Item> {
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

pub fn split(text: &str) -> (usize, Vec<&str>) {
    let words = words(text);
    (words.len(), words.into_iter().collect())
}

pub fn taken(mut words: Vec<&str>) -> usize {
    words.pop();
    words.len()
}

pub fn counted(text: &str, short: bool) -> usize {
    if short { words(text).len() } else { 0 }
}

pub fn strict(text: &str) -> Result<usize, ParseIntError> {
    let most: usize = text.parse()?;
    Ok(most.min(words(text).len()))
}

#[derive(Clone, Copy)]
pub struct Node(NonNull<Vec<u8>>);

impl Node {
    pub fn bytes(self) -> Vec<u8> {
        unsafe { self.0.as_ref() }.to_vec()
    }

    pub fn add(self, byte: u8) {
        unsafe { (*self.0.as_ptr()).push(byte) }
    }
}

type Shared = Arc<Mutex<Vec<String>>>;

pub struct Board {
    shared: Shared,
}

impl Board {
    pub fn lines(&self) -> Vec<String> {
        self.shared.lock().unwrap().to_vec()
    }
}

pub trait Source {
    fn read(&self, name: &str) -> String;
}

pub struct Disk;

impl Source for Disk {
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(name).unwrap_or_default()
    }
}

pub fn read_from(source: &dyn Source, name: &str) -> Vec<String> {
    source.read(name).lines().map(str::to_owned).collect()
}

thread_local! {
    static CALLS: Cell<usize> = const { Cell::new(0) };
}

pub fn numbered(text: &str) -> Vec<String> {
    CALLS.set(CALLS.get() + 1);
    text.lines().map(|line| format!("{} {line}", CALLS.get())).collect()
}

pub fn fetched(client: &reqwest::blocking::Client, url: &str) -> Vec<String> {
    let text = client.get(url).send().and_then(|answer| answer.text());
    text.unwrap_or_default().lines().map(str::to_owned).collect()
}

pub struct Cursor<'a> {
    pub at: &'a mut usize,
    pub text: &'a str,
}

impl Cursor<'_> {
    pub fn step(&mut self) {
        *self.at += 1;
    }

    pub fn rest(&self) -> Vec<&str> {
        self.text.split(' ').skip(*self.at).collect()
    }
}

pub struct Parser<T> {
    pub items: Vec<T>,
}

impl<T: FromStr> Parser<T> {
    pub fn new(text: &str) -> Self {
        Parser { items: parsed::<T>(text) }
    }
}
