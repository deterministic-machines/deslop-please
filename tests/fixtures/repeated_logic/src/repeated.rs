//! Logic that is the same each time, however it is written.

use std::collections::HashMap;

const PAGE: usize = 4096;

pub struct Registers {
    rip: usize,
    rsp: usize,
}

pub fn page_of(at: usize) -> usize {
    at - at % PAGE
}

pub fn of_a_field(registers: &Registers) -> usize {
    let page = registers.rip - registers.rip % PAGE;
    page + 1
}

pub fn through_a_local(registers: &Registers, end: usize) -> bool {
    let stack = registers.rsp;
    end > stack - (stack % PAGE)
}

#[derive(PartialEq)]
pub enum State {
    Idle,
    Busy,
    Failed(u32),
    Done,
}

pub struct Task {
    state: State,
    owner: Option<u64>,
    left: u32,
}

pub fn stop(task: &mut Task) {
    if task.state == State::Idle && task.owner.is_none() && task.left > 0 {
        task.left = 0;
    }
}

pub fn in_another_order(task: &Task) -> u32 {
    let left = task.left;
    if 0 < left && task.owner.is_none() && State::Idle == task.state {
        left
    } else {
        1
    }
}

pub fn is_waiting(task: &Task) -> bool {
    !(task.state == State::Idle && task.owner.is_none() && task.left > 0)
}

pub struct Socket {
    closing: bool,
    queue: Vec<u8>,
}

pub struct Sockets {
    by_id: HashMap<u64, Socket>,
    gone: Vec<u64>,
}

impl Sockets {
    pub fn sent(&mut self, id: u64, count: usize) {
        let socket = self.by_id.get_mut(&id).unwrap();
        socket.queue.drain(..count);
        if socket.closing && socket.queue.is_empty() {
            self.by_id.remove(&id);
            self.gone.push(id);
        }
    }

    pub fn close(&mut self, id: u64) {
        let socket = self.by_id.get_mut(&id).unwrap();
        socket.closing = true;
        if socket.closing && socket.queue.is_empty() {
            self.by_id.remove(&id);
            self.gone.push(id);
        }
    }
}

pub struct Sleeper {
    until: u64,
    woken: u32,
}

impl Sleeper {
    fn until(&mut self, at: u64) -> u32 {
        self.until = at;
        self.woken
    }

    fn for_good(&self) -> u32 {
        self.woken
    }

    // What a pattern binds is nothing that a function has to be given.
    pub fn nap(&mut self, end: Option<u64>) -> u32 {
        let woken = match end {
            Some(end) => self.until(end),
            None => self.for_good(),
        };
        woken + 1
    }

    pub fn sleep(&mut self, deadline: Option<u64>) -> Vec<u32> {
        vec![match deadline {
            Some(deadline) => self.until(deadline),
            None => self.for_good(),
        }]
    }

    pub fn rest(&mut self, morning: Option<u64>) -> Option<u32> {
        Some(match morning {
            Some(morning) => self.until(morning),
            None => self.for_good(),
        })
    }
}

// Too little for a call to be less to read, but one of the two can go.
pub fn first_name(names: &[String]) -> Option<String> {
    let name = names.first()?.trim();
    name.split(' ').next().map(str::to_lowercase)
}

pub fn first_word(lines: &[String]) -> Option<String> {
    let line = lines.first()?.trim();
    line.split(' ').next().map(str::to_lowercase)
}

pub fn is_over(state: &State, left: u32) -> bool {
    left == 0 || matches!(state, State::Idle | State::Failed(_) | State::Done)
}

pub fn is_worth_a_look(task: &Task) -> bool {
    !matches!(task.state, State::Idle | State::Failed(_) | State::Done)
}

pub fn left_of(task: &Task) -> Option<u32> {
    let rests = matches!(&task.state, State::Idle | State::Failed(_) | State::Done);
    rests.then_some(task.left)
}
