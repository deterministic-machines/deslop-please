pub struct Foo<T>(pub T);

impl Foo<u8> {
    pub fn run(&self, x: u32) -> u32 {
        step_a(x)
    }
}

impl Foo<u16> {
    pub fn run(&self, x: u32) -> u32 {
        if x > 2 { x * 5 } else { 1 }
    }
}

fn step_a(x: u32) -> u32 {
    work_a(x)
}

fn work_a(x: u32) -> u32 {
    if x > 1 { x * 3 } else { 0 }
}
