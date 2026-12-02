pub struct Foo<T>(pub T);

impl Foo<u8> {
    pub fn run(&self, x: u32) -> u32 {
        step_a(x)
    }
}

impl Foo<u16> {
    pub fn run(&self, x: u32) -> u32 {
        step_b(x)
    }
}

fn step_a(x: u32) -> u32 {
    work_a(x)
}

fn step_b(x: u32) -> u32 {
    work_b(x)
}

fn work_a(x: u32) -> u32 {
    if x > 1 { x * 3 } else { 0 }
}

fn work_b(x: u32) -> u32 {
    if x > 2 { x * 5 } else { 1 }
}
