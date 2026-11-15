//! Entry point: the calendar window (`ui`). Everything testable without a
//! window lives in the library (`src/lib.rs`).

mod ui;

fn main() {
    ui::run();
}
