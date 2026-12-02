pub async fn quote(units: u32) -> u32 {
    route(units).await
}

async fn route(units: u32) -> u32 {
    total(units).await
}

async fn total(units: u32) -> u32 {
    if units > 3 { units * 4 } else { units + 1 }
}
