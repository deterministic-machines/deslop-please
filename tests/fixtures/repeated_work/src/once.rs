use std::fmt::Write;

use crate::work::{
    Board, Cursor, Node, Page, Parser, Source, counted, every, fetched, first, hex, is_short,
    last, letters, listed, numbered, parsed, read_from, shorten, split, strict, taken, words,
};

macro_rules! cut {
    ($text:expr) => {
        $text.pop()
    };
}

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

pub fn given_to_what_is_unknown(text: &mut String, change: &dyn Fn(&mut String)) -> usize {
    let before = words(text).len();
    change(text);
    before + words(text).len()
}

pub fn given_to_a_macro(mut text: String) -> usize {
    let before = words(&text).len();
    cut!(text);
    before + words(&text).len()
}

pub fn a_part_each_time_to_change(text: &str) -> usize {
    let mut short = split(text).1;
    short.pop();
    let mut long = split(text).1;
    long.push("a");
    short.len() + long.len()
}

pub fn each_time_to_keep(text: &str) -> (Vec<&str>, Vec<&str>) {
    let one = words(text);
    let two = words(text);
    (one, two)
}

pub fn each_time_to_give_away<'a>(text: &'a str, all: &mut Vec<Vec<&'a str>>) -> usize {
    all.push(words(text));
    all.push(words(text));
    taken(words(text)) + taken(words(text))
}

pub fn in_a_helper_or_here(text: &str, short: bool) -> usize {
    let checked = counted(text, short);
    if short { checked } else { words(text).len() }
}

pub fn here_when_the_helper_fails(text: &str) -> usize {
    match strict(text) {
        Ok(count) => count,
        Err(_) => words(text).len(),
    }
}

pub fn on_what_others_change(node: Node, board: &Board, source: &dyn Source) -> usize {
    let before = node.bytes().len() + board.lines().len() + read_from(source, "a").len();
    node.add(1);
    before + node.bytes().len() + board.lines().len() + read_from(source, "a").len()
}

pub fn by_what_counts_its_calls(text: &str) -> bool {
    numbered(text) == numbered(text)
}

pub fn over_the_network(client: &reqwest::blocking::Client) -> bool {
    fetched(client, "a") == fetched(client, "a")
}

pub fn through_a_borrow_it_holds(mut cursor: Cursor<'_>) -> usize {
    let before = cursor.rest().len();
    cursor.step();
    before + cursor.rest().len()
}

pub fn for_another_type_of_its_own(text: &str) -> usize {
    let numbers: Parser<u8> = Parser::new(text);
    let letters: Parser<char> = Parser::new(text);
    numbers.items.len() + letters.items.len()
}
