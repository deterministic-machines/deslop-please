use crate::Ready;

pub fn backlog(queue: &Ready) -> usize {
    queue.items.len() - queue.head
}

pub fn drained(queue: &Ready) -> bool {
    queue.head == queue.items.len()
}
