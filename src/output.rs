//! Verbosity-aware printing.
//!
//! Levels: 0 = quiet (errors only), 1 = normal, 2 = `-v`, 3 = `-vv`.
//! Errors are printed by `main`; everything else goes through these macros.

use std::sync::atomic::{AtomicU8, Ordering};

static LEVEL: AtomicU8 = AtomicU8::new(1);

pub fn set_level(quiet: bool, verbose: u8) {
    let level = if quiet { 0 } else { 1 + verbose.min(2) };
    LEVEL.store(level, Ordering::Relaxed);
}

pub fn level() -> u8 {
    LEVEL.load(Ordering::Relaxed)
}

/// Normal progress output (stdout). Hidden by `-q`.
macro_rules! info {
    ($($arg:tt)*) => {
        if $crate::output::level() >= 1 {
            println!($($arg)*);
        }
    };
}

/// Extra detail (stdout), shown with `-v`.
macro_rules! detail {
    ($($arg:tt)*) => {
        if $crate::output::level() >= 2 {
            println!($($arg)*);
        }
    };
}

/// Very detailed output (stdout), shown with `-vv`.
macro_rules! trace {
    ($($arg:tt)*) => {
        if $crate::output::level() >= 3 {
            println!($($arg)*);
        }
    };
}

/// Warnings (stderr). Hidden by `-q`.
macro_rules! warning {
    ($($arg:tt)*) => {
        if $crate::output::level() >= 1 {
            eprintln!("warning: {}", format_args!($($arg)*));
        }
    };
}

pub(crate) use {detail, info, trace, warning};
