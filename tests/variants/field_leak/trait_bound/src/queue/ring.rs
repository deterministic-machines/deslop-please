pub struct RunQueue {
    items: Vec<u32>,
    head: usize,
    limit: usize,
}

impl RunQueue {
    pub fn new(limit: usize) -> RunQueue {
        RunQueue {
            items: Vec::new(),
            head: 0,
            limit,
        }
    }

    pub fn full(&self) -> bool {
        self.items.len() - self.head >= self.limit
    }
}

pub trait View {
    fn full(&self) -> bool;
    fn items(&self) -> &Vec<u32>;
    fn items_mut(&mut self) -> &mut Vec<u32>;
    fn head(&self) -> usize;
    fn head_mut(&mut self) -> &mut usize;
}

impl View for RunQueue {
    fn full(&self) -> bool {
        RunQueue::full(self)
    }

    fn items(&self) -> &Vec<u32> {
        &self.items
    }

    fn items_mut(&mut self) -> &mut Vec<u32> {
        &mut self.items
    }

    fn head(&self) -> usize {
        self.head
    }

    fn head_mut(&mut self) -> &mut usize {
        &mut self.head
    }
}
