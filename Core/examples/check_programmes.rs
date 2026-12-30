fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut paths = std::env::args().skip(1);
    let package = std::fs::read_to_string(paths.next().ok_or("missing pack")?)?;
    let cases = std::fs::read_to_string(paths.next().ok_or("missing cases")?)?;
    iptv_core::verify_examples(&package, &cases)?;
    Ok(())
}
