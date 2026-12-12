pub struct Q {
    pub(crate) tag: u32,
    limit: usize,
}
impl Q {
    pub fn new() -> Q { Q { tag: 0, limit: 8 } }
    pub fn full(&self) -> bool { self.tag as usize >= self.limit }
}
