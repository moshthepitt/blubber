#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

use blubber_codegen::{
    emit_codama_adapter, emit_typescript, load_schema_path, CodegenError, Result, TsEmitOptions,
};

const USAGE: &str = "Usage: blubber-codegen [OPTIONS] <SCHEMA.json>\n\
  --out-ts|--out-json|--out-codama <FILE>  Write TS / normalized JSON / Codama\n\
  --codama-schema-import <SPEC>            Codama import (default: ../schema.js)\n\
  --kit | --program-id <ADDR> | --check    Kit helpers / PROGRAM_ADDRESS / drift check\n\
  -h, --help | -V, --version               Show help or version\n";

fn err(m: impl Into<String>) -> CodegenError {
    CodegenError::new(m)
}

fn print_exit(s: &str) -> Result<()> {
    print!("{s}");
    Ok(())
}

fn write_or_check(path: &Path, content: &str, check: bool) -> Result<()> {
    if check {
        let cur = fs::read_to_string(path).map_err(|_| err("check: missing"))?;
        return (cur == content)
            .then_some(())
            .ok_or_else(|| err("check: out of date"));
    }
    if let Some(p) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(p).map_err(|e| err(format!("mkdir: {e}")))?;
    }
    fs::write(path, content).map_err(|e| err(format!("write: {e}")))
}

fn run() -> Result<()> {
    let mut args = env::args().skip(1);
    let (mut input, mut out_ts, mut out_json, mut out_codama, mut program_id) =
        (None, None, None, None, None);
    let (mut codama_import, mut emit_kit, mut check) = ("../schema.js".to_string(), false, false);
    while let Some(arg) = args.next() {
        let mut next = || args.next().ok_or_else(|| err("missing flag value"));
        match arg.as_str() {
            "-h" | "--help" => return print_exit(USAGE),
            "-V" | "--version" => {
                return print_exit(concat!("blubber-codegen ", env!("CARGO_PKG_VERSION"), "\n"))
            }
            "--out-ts" => out_ts = Some(PathBuf::from(next()?)),
            "--out-json" => out_json = Some(PathBuf::from(next()?)),
            "--out-codama" => out_codama = Some(PathBuf::from(next()?)),
            "--codama-schema-import" => codama_import = next()?,
            "--program-id" => {
                let p = next()?;
                if p.is_empty() {
                    return Err(err("empty --program-id"));
                }
                program_id = Some(p);
            }
            "--kit" => emit_kit = true,
            "--check" => check = true,
            f if f.starts_with('-') => return Err(err(format!("unknown `{f}`"))),
            pos if input.is_none() => input = Some(PathBuf::from(pos)),
            _ => return Err(err("expected a single input file")),
        }
    }
    let input = input.ok_or_else(|| err("missing schema JSON input"))?;
    let has_out = out_ts.is_some() || out_json.is_some() || out_codama.is_some();
    if check && !has_out {
        return Err(err("--check requires an --out-* flag"));
    }
    let doc = load_schema_path(&input)?;
    let opts = TsEmitOptions {
        emit_kit_helpers: emit_kit,
        program_id,
    };
    let ts = emit_typescript(&doc, &opts);
    if !has_out {
        return print_exit(&ts);
    }
    if let Some(p) = out_ts {
        write_or_check(&p, &ts, check)?;
    }
    if let Some(p) = out_json {
        let j = serde_json::to_string_pretty(&doc).map_err(|e| err(e.to_string()))?;
        write_or_check(&p, &(j + "\n"), check)?;
    }
    if let Some(p) = out_codama {
        write_or_check(&p, &emit_codama_adapter(&doc, &codama_import), check)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
