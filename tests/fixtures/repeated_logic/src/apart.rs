//! Logic that reads alike and isn't the same, or that no function could say
//! for both.

use std::cell::{Ref, RefCell};

pub struct Ring {
    tail: usize,
    size: usize,
    cells: Vec<u64>,
    rows: Vec<Vec<u64>>,
}

impl Ring {
    fn grow(&mut self) {
        self.size *= 2;
    }

    pub fn read_before_a_change(&mut self) -> usize {
        let size = self.size;
        self.grow();
        (self.tail + size) % self.size + 1
    }

    pub fn read_after_a_change(&mut self) -> usize {
        self.grow();
        let size = self.size;
        (self.tail + size) % self.size + 1
    }

    pub fn read_a_cell(&self, at: usize) -> u64 {
        self.rows[at / self.size + 1][at % self.size]
    }

    pub fn write_a_cell(&mut self, at: usize, to: u64) {
        self.rows[at / self.size + 1][at % self.size] = to;
    }
}

pub struct Row {
    id: u64,
    live: bool,
}

pub struct Table {
    rows: Vec<Row>,
    first: u64,
}

impl Table {
    pub fn row(&self, id: u64) -> Option<&Row> {
        let mut rows = self.rows.iter();
        rows.find(|row| row.live && row.id == id + self.first)
    }

    pub fn row_mut(&mut self, id: u64) -> Option<&mut Row> {
        let mut rows = self.rows.iter_mut();
        rows.find(|row| row.live && row.id == id + self.first)
    }
}

pub enum Token {
    Open,
    Close,
    Word(u32),
    Number(u32),
}

pub struct Tokens {
    all: Vec<Token>,
    at: usize,
}

impl Tokens {
    pub fn words(&self) -> usize {
        let word = matches!(self.all[self.at + 1], Token::Open | Token::Word(_));
        if word { 1 } else { 2 }
    }

    pub fn numbers(&self) -> usize {
        let number = matches!(self.all[self.at + 1], Token::Close | Token::Number(_));
        if number { 3 } else { 4 }
    }
}

pub struct Shared {
    cells: RefCell<Vec<u64>>,
}

impl Shared {
    fn held(&self) -> Ref<'_, Vec<u64>> {
        self.cells.borrow()
    }

    // A function can't return what it borrows from a borrow of its own.
    pub fn ones(&self, at: usize) -> u32 {
        self.held()
            .iter()
            .skip(at + 1)
            .max()
            .expect("a cell")
            .count_ones()
    }

    pub fn zeros(&self, at: usize) -> u32 {
        self.held()
            .iter()
            .skip(at + 1)
            .max()
            .expect("a cell")
            .count_zeros()
    }
}

pub fn opens(pairs: &[(usize, usize)], at: usize) -> bool {
    pairs.iter().any(|(open, _)| open % 4 + 1 == at)
}

pub fn closes(pairs: &[(usize, usize)], at: usize) -> bool {
    pairs.iter().any(|(_, close)| close % 4 + 1 == at)
}

pub fn first_line(id: u64) -> Option<String> {
    let text = format!("line {id}\n");
    text.lines().next().map(str::to_uppercase)
}

pub fn first_page(id: u64) -> Option<String> {
    let text = format!("page {id}\n");
    text.lines().next().map(str::to_uppercase)
}

pub fn names_a_byte(line: &str) -> bool {
    line.split('=').nth(1).is_some_and(|it| it.parse::<u8>().is_ok())
}

pub fn names_a_word(line: &str) -> bool {
    line.split('=').nth(1).is_some_and(|it| it.parse::<u64>().is_ok())
}

use Token::{Close, Open};

pub fn opens_at(tokens: &Tokens, at: usize) -> usize {
    match tokens.all[tokens.at + at] {
        Open => at + 1,
        _ => at * 2,
    }
}

pub fn closes_at(tokens: &Tokens, at: usize) -> usize {
    match tokens.all[tokens.at + at] {
        Close => at + 1,
        _ => at * 2,
    }
}

pub fn after(bytes: &[u8], at: usize) -> &[u8] {
    &bytes[at * 2 + 1..]
}

pub fn before(bytes: &[u8], at: usize) -> &[u8] {
    &bytes[..at * 2 + 1]
}

pub fn filled(size: usize, rows: usize) -> Vec<usize> {
    vec![size * 2 + 1; rows * size]
}

pub fn listed(size: usize, rows: usize) -> Vec<usize> {
    vec![size * 2 + 1, rows * size]
}

pub struct Turn<'a>(&'a RefCell<Vec<u64>>);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.borrow_mut().pop();
    }
}

fn turn(cells: &RefCell<Vec<u64>>) -> Turn<'_> {
    cells.borrow_mut().push(0);
    Turn(cells)
}

// Each holds its turn until it returns.
pub fn first_in_turn(shared: &Shared, at: usize) -> u64 {
    let _turn = turn(&shared.cells);
    assert!(at < shared.held().len(), "no such cell");
    shared.held()[at]
}

pub fn last_in_turn(shared: &Shared, at: usize) -> usize {
    let _turn = turn(&shared.cells);
    assert!(at < shared.held().len(), "no such cell");
    shared.held().len() - at
}

const SPACE: u8 = b' ';
const TAB: u8 = b'\t';
const LINE: u8 = b'\n';

pub fn is_blank(byte: u8) -> bool {
    byte == SPACE || byte == TAB
}

// Two of three cases are no test of their own.
pub fn is_gap(byte: u8) -> bool {
    byte == SPACE || byte == TAB || byte == LINE
}

// That one of four values is zero says nothing of what they are.
pub fn room(rows: u32, columns: u32, left: u32, top: u32) -> u32 {
    if rows == 0 || columns == 0 || left == 0 || top == 0 {
        return 1;
    }
    2
}

pub fn wait(first: u32, next: u32, last: u32, most: u32) -> u32 {
    if first == 0 || next == 0 || last == 0 || most == 0 {
        return 3;
    }
    4
}

pub struct Door {
    open: bool,
    locked_by: Option<u64>,
    width: u32,
}

// Two places are too few for a name of so little.
pub fn enter(door: &Door) -> u32 {
    if door.open && door.locked_by.is_none() && door.width > 0 {
        return 5;
    }
    6
}

pub fn look_in(door: &Door) -> Option<u64> {
    let free = door.open && door.locked_by.is_none() && door.width > 0;
    free.then_some(7)
}
