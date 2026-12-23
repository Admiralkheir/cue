pub fn format_usd(cost: f64) -> String {
    if cost == 0.0 {
        "$0.00".into()
    } else if cost < 0.0001 {
        "<$0.0001".into()
    } else if cost < 0.01 {
        format!("${cost:.4}")
    } else {
        format!("${cost:.2}")
    }
}
