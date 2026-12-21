//! Embeds `assets/logo.ico` as icon resource 1 (the exe's icon; also what the tray and the
//! manager window load).

include!("resources.rs");

fn main() {
    embed(None);
}
