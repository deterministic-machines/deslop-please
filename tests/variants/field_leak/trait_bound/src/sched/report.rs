use crate::queue::View;

pub fn backlog(queue: &impl View) -> usize {
    queue.items().len() - queue.head()
}

pub fn drained(queue: &impl View) -> bool {
    queue.head() == queue.items().len()
}
