//! Compiler-resolved Schema IR v2 export bridge for end-to-end Rust -> codegen -> TS -> LiteSVM QA.

#![forbid(unsafe_code)]

use blubber::export_schema_json;

#[test]
fn export_demo_and_quickstart_schemas() {
    let json = export_schema_json(&[
        blubber_demo::state::MyAccount::EXPORT,
        blubber_quickstart::Queue::EXPORT,
    ])
    .expect("export compiler-resolved Schema IR v2 JSON");

    assert!(json.contains("\"version\": 3"));
    assert!(json.contains("\"name\": \"MyAccount\""));
    assert!(json.contains("\"name\": \"Queue\""));

    if let Ok(out_path) = std::env::var("BLUBBER_EXPORT_SCHEMA_OUT") {
        let path = std::path::Path::new(&out_path);
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).expect("create schema export dir");
            }
        }
        std::fs::write(path, &json).expect("write exported blubber-schema.json");
    }
}
