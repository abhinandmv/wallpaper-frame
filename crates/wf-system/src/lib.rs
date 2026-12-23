//! Windows integration: start with Windows, global hotkeys, single instance, live readings, time and date text.

pub mod clock;
pub mod hotkeys;
pub mod single_instance;
pub mod startup;
pub mod stats;

/// Unique-enough suffix for throwaway names in tests.
#[cfg(test)]
pub(crate) fn test_suffix() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}
