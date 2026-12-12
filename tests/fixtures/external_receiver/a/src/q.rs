pub struct Q { pub(crate) len: usize, pub(crate) tag: u32, limit: usize }
impl Q { pub fn full(&self) -> bool { self.len >= self.limit } pub fn limit(&self) -> &usize { &self.limit } }
