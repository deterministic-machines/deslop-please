use std::sync::{Arc, Mutex, RwLock};

pub struct Bank {
    accounts: Mutex<Vec<u64>>,
    log: RwLock<Vec<String>>,
}

pub struct Table;
impl Table {
    pub fn lock(&self) -> u32 { 0 }
}

impl Bank {
    pub fn transfer(&self, n: u64) {
        let mut accounts = self.accounts.lock().unwrap();
        accounts.push(n);
        self.note("moved");
    }

    fn note(&self, text: &str) {
        let mut log = self.log.write().unwrap();
        log.push(text.to_owned());
    }

    pub fn audit(&self) -> usize {
        let log = self.log.read().unwrap();
        {
            let accounts = self.accounts.lock().unwrap();
            accounts.len() + log.len()
        }
    }
}

pub fn shared(bank: Arc<Bank>, table: &Table) -> u32 {
    let b = bank.clone();
    let guard = b.accounts.lock().unwrap();
    drop(guard);
    let t = table;
    t.lock()
}

pub fn continued(value: &Mutex<u32>) {
    let _guard = value
        .lock().unwrap();
}

pub struct Source {
    pub value: u32,
}

pub struct Target {
    pub value: u32,
}

pub fn convert(source: Source) -> Target {
    Target { value: std::hint::black_box(source).value }
}
