//! Regenerates the directed v0.5 fuzz corpus seeds without requiring libFuzzer or a C++ compiler.
#![forbid(unsafe_code)]

fn main() -> std::io::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("fuzz")
        .join("corpus");
    for (target, seeds) in [
        ("validate", blubber_fuzz_replay::validation_seeds()),
        ("edit", blubber_fuzz_replay::edit_seeds()),
    ] {
        std::fs::create_dir_all(root.join(target))?;
        for (name, bytes) in seeds {
            std::fs::write(root.join(target).join(format!("v05-{name}")), bytes)?;
        }
    }
    Ok(())
}
