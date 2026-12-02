pub struct Pricing;

impl Pricing {
    pub fn quote(units: u32) -> u32 {
        Self::route(units)
    }

    fn route(units: u32) -> u32 {
        Self::total(units)
    }

    fn total(units: u32) -> u32 {
        if units > 3 { units * 4 } else { units + 1 }
    }
}
