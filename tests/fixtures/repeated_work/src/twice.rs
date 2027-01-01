use crate::work::{Page, first, is_short, words};

pub fn by_itself(text: &str) -> usize {
    words(text).len() + words(text)[0].len()
}

pub fn after_a_check(text: &str) -> usize {
    if !is_short(text) {
        return 0;
    }
    words(text).len()
}

pub fn through_two_helpers(page: &Page) -> usize {
    let text = &page.text;
    if is_short(text) { first(&page.text).len() } else { 0 }
}

pub fn before_a_change(mut text: String) -> String {
    let long = !is_short(&text);
    let count = words(&text).len();
    text.truncate(count);
    if long { String::new() } else { text }
}

pub fn for_each_line(text: &str) -> usize {
    let mut sum = 0;
    for line in text.lines() {
        sum += words(line).len() + first(line).len();
    }
    sum
}

pub fn in_a_match(text: Option<&str>) -> usize {
    match text {
        Some(text) if is_short(text) => words(text).len(),
        _ => 0,
    }
}
