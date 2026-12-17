mod ring;
pub use ring::{RunQueue, View};

pub fn fresh(limit: usize) -> RunQueue {
    RunQueue::new(limit)
}
