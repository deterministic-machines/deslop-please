pub trait Store {
    fn put(&self, units: u32) -> u32;
}

pub struct Disk;

impl Store for Disk {
    fn put(&self, units: u32) -> u32 {
        if units > 1 { units * 4 } else { 2 }
    }
}

pub struct Service {
    store: Box<dyn Store>,
}

impl Service {
    pub fn new(store: Box<dyn Store>) -> Self {
        Service { store }
    }

    pub fn put(&self, units: u32) -> u32 {
        self.save(units)
    }

    fn save(&self, units: u32) -> u32 {
        self.store.put(units)
    }
}
