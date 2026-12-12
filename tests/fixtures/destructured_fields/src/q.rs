pub struct Item { pub v: u32 }
pub struct Inner { pub n: u32 }
impl Inner { pub fn bump(&mut self) { self.n += 1; } }
pub struct Q {
    pub(crate) items: Vec<Item>,
    pub(crate) count: usize,
    pub(crate) inner: Inner,
    pub(crate) tag: u32,
    pub(crate) flag: bool,
    pub(crate) log: Vec<Item>,
    limit: usize,
}
impl Q {
    pub fn new() -> Q { Q { items: Vec::new(), count: 0, inner: Inner { n: 0 }, tag: 0, flag: false, log: Vec::new(), limit: 8 } }
    pub fn full(&self) -> bool { self.items.len() + self.count + self.inner.n as usize + self.log.len() >= self.limit }
}
