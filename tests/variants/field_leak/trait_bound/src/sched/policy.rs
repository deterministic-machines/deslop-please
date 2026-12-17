use crate::queue::View;

pub fn admit(queue: &mut impl View, task: u32) -> bool {
    if queue.full() {
        return false;
    }
    queue.items_mut().push(task);
    true
}

pub fn next(queue: &mut impl View) -> Option<u32> {
    let task = queue.items().get(queue.head()).copied()?;
    *queue.head_mut() += 1;
    Some(task)
}
