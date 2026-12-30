//! Bounds on what the user writes in the chart.

use anyhow::{Result, ensure};

/// `value` is at most `max` characters on one line.
pub fn line(what: &str, value: &str, max: usize) -> Result<()> {
    ensure!(value.chars().count() <= max, "A {what} can be at most {max} characters.");
    ensure!(!value.chars().any(char::is_control), "A {what} can't contain control characters.");
    Ok(())
}

/// `value` is at most `max` characters, on as many lines as it likes.
pub fn block(what: &str, value: &str, max: usize) -> Result<()> {
    ensure!(value.chars().count() <= max, "A {what} can be at most {max} characters.");
    ensure!(
        !value.chars().any(|c| c.is_control() && c != '\n' && c != '\t'),
        "A {what} can't contain control characters."
    );
    Ok(())
}
