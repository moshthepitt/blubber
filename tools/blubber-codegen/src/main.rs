#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use blubber_codegen::{
    emit_codama_adapter, emit_typescript, load_schema_path, CodegenError, Result, TsEmitOptions,
};

struct CliArgs {
    input: PathBuf,
    out_ts: Option<PathBuf>,
    out_json: Option<PathBuf>,
    out_codama: Option<PathBuf>,
    codama_schema_import: String,
    emit_kit: bool,
    check: bool,
}

fn usage() -> &'static str {
    "blubber-codegen - generate blubber-client TypeScript schemas and Codama adapters from blubber-schema.json

USAGE:
  blubber-codegen [OPTIONS] <SCHEMA.json>

OPTIONS:
  --out-ts <FILE>                  Write TypeScript schema module (default: stdout if no --out-* is given)
  --out-json <FILE>                Write normalised canonical blubber-schema.json IR
  --out-codama <FILE>              Write Codama custom-account-data adapter module
  --codama-schema-import <SPEC>    Import specifier used by Codama adapter (default: ../schema.js)
  --kit                            Emit typed @solana/kit wrapper helpers in --out-ts
  --check                          Fail with non-zero status if any target file differs from generated output
  -h, --help                       Show this help
  -V, --version                    Show version"
}

fn parse_cli() -> Result<Option<CliArgs>> {
    let mut args = env::args().skip(1);
    let mut input: Option<PathBuf> = None;
    let mut out_ts = None;
    let mut out_json = None;
    let mut out_codama = None;
    let mut codama_schema_import = "../schema.js".to_string();
    let mut emit_kit = false;
    let mut check = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{}", usage());
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("blubber-codegen {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--out-ts" => {
                out_ts = Some(PathBuf::from(next_value(&mut args, "--out-ts")?));
            }
            "--out-json" => {
                out_json = Some(PathBuf::from(next_value(&mut args, "--out-json")?));
            }
            "--out-codama" => {
                out_codama = Some(PathBuf::from(next_value(&mut args, "--out-codama")?));
            }
            "--codama-schema-import" => {
                codama_schema_import = next_value(&mut args, "--codama-schema-import")?;
            }
            "--kit" => emit_kit = true,
            "--check" => check = true,
            flag if flag.starts_with('-') => {
                return Err(CodegenError::new(format!("unknown option `{flag}`")));
            }
            pos => {
                if input.is_some() {
                    return Err(CodegenError::new(
                        "expected a single blubber-schema.json input file (run with --help for usage)",
                    ));
                }
                input = Some(PathBuf::from(pos));
            }
        }
    }

    let Some(input) = input else {
        return Err(CodegenError::new(
            "expected a blubber-schema.json input file (run with --help for usage)",
        ));
    };
    if check && out_ts.is_none() && out_json.is_none() && out_codama.is_none() {
        return Err(CodegenError::new(
            "--check requires at least one of --out-ts, --out-json, or --out-codama",
        ));
    }
    Ok(Some(CliArgs {
        input,
        out_ts,
        out_json,
        out_codama,
        codama_schema_import,
        emit_kit,
        check,
    }))
}

fn next_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String> {
    args.next()
        .ok_or_else(|| CodegenError::new(format!("{flag} requires a value")))
}

fn write_or_check(path: &Path, content: &str, check: bool) -> Result<()> {
    if check {
        let existing = fs::read_to_string(path).map_err(|_| {
            CodegenError::new(format!(
                "--check failed: `{}` does not exist (re-run without --check)",
                path.display()
            ))
        })?;
        if existing != content {
            return Err(CodegenError::new(format!(
                "--check failed: `{}` is out of date (re-run blubber-codegen)",
                path.display()
            )));
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                CodegenError::new(format!(
                    "failed to create directory `{}`: {e}",
                    parent.display()
                ))
            })?;
        }
    }
    fs::write(path, content)
        .map_err(|e| CodegenError::new(format!("failed to write `{}`: {e}", path.display())))
}

fn run() -> Result<()> {
    let Some(cli) = parse_cli()? else {
        return Ok(());
    };
    let doc = load_schema_path(&cli.input)?;
    let ts = emit_typescript(
        &doc,
        &TsEmitOptions {
            emit_kit_helpers: cli.emit_kit,
        },
    );
    if cli.out_ts.is_none() && cli.out_json.is_none() && cli.out_codama.is_none() {
        print!("{ts}");
        return Ok(());
    }
    if let Some(path) = &cli.out_ts {
        write_or_check(path, &ts, cli.check)?;
    }
    if let Some(path) = &cli.out_json {
        let mut json = serde_json::to_string_pretty(&doc)
            .map_err(|e| CodegenError::new(format!("failed to serialize IR JSON: {e}")))?;
        json.push('\n');
        write_or_check(path, &json, cli.check)?;
    }
    if let Some(path) = &cli.out_codama {
        let codama = emit_codama_adapter(&doc, &cli.codama_schema_import);
        write_or_check(path, &codama, cli.check)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
