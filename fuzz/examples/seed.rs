//! Recreates the small checked-in Wire v2 seed set without running libFuzzer.
#![forbid(unsafe_code)]

fn main() -> std::io::Result<()> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus");
    for (target, seeds) in [
        ("validate", blubber_fuzz::validation_seeds()),
        ("edit", blubber_fuzz::edit_seeds()),
    ] {
        std::fs::create_dir_all(root.join(target))?;
        for (name, bytes) in seeds {
            std::fs::write(root.join(target).join(format!("seed-{name}")), bytes)?;
        }
    }
    Ok(())
}
