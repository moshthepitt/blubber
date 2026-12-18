//! Prepares standalone doctests from the user guides and crate README.

#![forbid(unsafe_code)]

use std::{env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out = PathBuf::from(env::var("OUT_DIR")?);
    for (name, source) in [
        ("readme.md", "../../README.md"),
        ("guide.md", "../../docs/guide.md"),
        ("recipes.md", "../../docs/recipes.md"),
        ("trust-model.md", "../../docs/trust-model.md"),
        ("performance.md", "../../docs/performance.md"),
        ("crates-blubber-readme.md", "../../crates/blubber/README.md"),
    ] {
        println!("cargo:rerun-if-changed={source}");
        let source = fs::read_to_string(source)?;
        fs::write(out.join(name), source)?;
    }
    Ok(())
}
