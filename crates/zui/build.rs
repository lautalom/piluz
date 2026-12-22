//! Generates the UI message catalog from `i18n/` and validates every message as ICU
//! MessageFormat, so a malformed translation fails the build.

use std::env;
use std::io;
use std::path::PathBuf;

use rune_i18n::codegen::{Options, generate_with};

fn main() -> io::Result<()> {
    let manifest_dir = env::var_os("CARGO_MANIFEST_DIR")
        .ok_or_else(|| io::Error::other("CARGO_MANIFEST_DIR is not set"))?;
    let out_dir = env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("OUT_DIR is not set"))?;
    let dir = PathBuf::from(manifest_dir).join("i18n");
    generate_with(&dir, &PathBuf::from(out_dir), Options::new().with_icu(true))
}
