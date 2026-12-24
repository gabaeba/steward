//! The program itself, without opening its window: every start here ends before that.

#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use std::process::{Command, Stdio};

const PROGRAM: &str = env!("CARGO_BIN_EXE_steward-gui");

/// A console program gets a terminal of its own from Windows when it is started from Explorer or the Start menu.
#[test]
#[cfg(windows)]
fn it_is_a_window_program() {
    const WINDOW: u16 = 2;
    let bytes = std::fs::read(PROGRAM).unwrap();
    let start = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    assert_eq!(&bytes[start..start + 4], b"PE\0\0");
    let subsystem = start + 24 + 68;
    let subsystem = u16::from_le_bytes(bytes[subsystem..subsystem + 2].try_into().unwrap());
    assert_eq!(subsystem, WINDOW);
}

#[test]
fn its_options_still_answer_in_text() {
    for (option, code, says) in [
        ("--help", 0, "Usage: steward-gui"),
        (
            "--version",
            0,
            concat!("steward-gui ", env!("CARGO_PKG_VERSION")),
        ),
        (
            "--no-such-option",
            2,
            "unexpected argument '--no-such-option'",
        ),
    ] {
        let mut program = Command::new(PROGRAM);
        let out = program.arg(option).stdin(Stdio::null()).output().unwrap();
        let text = [out.stdout, out.stderr].concat();
        let text = String::from_utf8_lossy(&text);
        assert_eq!(out.status.code(), Some(code), "{option}: {text}");
        assert!(text.contains(says), "{option}: {text}");
    }
}
