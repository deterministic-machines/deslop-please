// Move the declarations below without renaming them.

mod booking;

pub fn quote(units: u32) -> u32 {
    route(units)
}

fn route(units: u32) -> u32 {
    booking::total(units)
}

pub fn guarded_quote(units: u32) -> u32 {
    if units == 0 {
        return 1;
    }
    booking::total(units)
}
