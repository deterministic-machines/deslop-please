use std::fmt::Write;

use crate::work::{
    Page, every, first, hex, is_short, last, letters, listed, parsed, shorten, words,
};

pub fn changed_by_a_method(mut text: String) -> usize {
    let before = words(&text).len();
    text.push('a');
    before + words(&text).len()
}

pub fn changed_by_a_macro(mut text: String) -> usize {
    let before = words(&text).len();
    write!(text, " {before}").unwrap();
    before + words(&text).len()
}

pub fn changed_by_a_call(text: &mut String) -> usize {
    let before = words(text).len();
    shorten(text);
    before + words(text).len()
}

pub fn changed_through_a_borrow(page: &mut Page) -> usize {
    let before = words(&page.text).len();
    let text = &mut page.text;
    text.push('a');
    before + words(&page.text).len()
}

pub fn changed_through_a_pattern(page: &mut Page) -> usize {
    let before = words(&page.text).len();
    let Page { text, .. } = page;
    text.push('a');
    before + words(&page.text).len()
}

pub fn changed_in_a_loop(texts: &mut [String]) -> usize {
    let mut sum = 0;
    for text in texts.iter_mut() {
        sum += words(text).len();
        text.push('a');
        sum += words(text).len();
    }
    sum
}

pub fn changed_each_turn(mut text: String) -> usize {
    let before = words(&text).len();
    let mut sum = before;
    while sum < 9 {
        sum += words(&text).len();
        text.pop();
    }
    sum
}

pub fn assigned<'a>(mut text: &'a str, other: &'a str) -> usize {
    let before = words(text).len();
    text = other;
    before + words(text).len()
}

pub fn under_a_name_an_if_let_had(mut text: String, other: &Option<String>) -> usize {
    if let Some(text) = other {
        return text.len();
    }
    let before = words(&text).len();
    text.push('a');
    before + words(&text).len()
}

pub fn in_one_arm_or_the_other(text: &str, short: bool) -> usize {
    if short { words(text).len() } else { first(text).len() }
}

pub fn in_an_arm_and_after_it(text: &str, short: bool) -> usize {
    let mut sum = 0;
    if short {
        sum += words(text).len();
    }
    sum + words(text).len()
}

pub fn each_time_to_change(text: &str) -> usize {
    let mut short = words(text);
    short.pop();
    let mut long = words(text);
    long.push("a");
    short.len() + long.len()
}

pub fn again_to_say_what_failed(text: &str) -> Result<usize, String> {
    if !is_short(text) {
        return Err(words(text).join(", "));
    }
    Ok(text.len())
}

pub fn in_helpers_that_only_sometimes_do(text: &str) -> usize {
    last(text).len() + last(text).len()
}

pub fn in_a_debug_build(text: &str) -> usize {
    debug_assert!(is_short(text));
    words(text).len()
}

pub fn on_what_changes_by_itself(page: &Page, path: &str) -> usize {
    page.unseen().len() + page.unseen().len() + listed(path).len() + listed(path).len()
}

pub fn on_what_is_never_long(digest: &[u8; 32]) -> bool {
    hex(digest).len() == hex(digest).len() && words("a b").len() == words("a b").len()
}

pub fn for_another_type(text: &str) -> usize {
    let numbers: Vec<u8> = parsed(text);
    let letters: Vec<char> = parsed(text);
    numbers.len() + letters.len() + every::<8>(text).len() + every::<16>(text).len()
}

pub fn by_an_iterator(text: &str) -> usize {
    letters(text).count() + letters(text).count()
}
