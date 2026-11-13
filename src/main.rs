//! Entry point. The GPUI window arrives with phase 1 of docs/PLAN.md; until
//! then the binary only proves the crate builds and links.

fn main() {
    println!("chronos {}", env!("CARGO_PKG_VERSION"));
}
