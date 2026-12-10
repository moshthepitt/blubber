//! Compiler-anchored contract verification helper (`assert_ts_contract`).
//!
//! Breaks any circularity between the standalone `syn` frontend and `rustc`:
//! program tests call `assert_ts_contract::<MyAccount>(include_str!("../ts/schema.ts"))`
//! to prove the generated TypeScript `.assertContract(...)` block matches the
//! exact `DISCRIMINATOR` and `MIN_ACCOUNT_LEN` computed by `blubber-derive`.

use blubber::AccountSchema;

use crate::emit_ts::js_string;
use crate::ir::{format_hex, CodegenError, Result};

/// Verify that `ts_source` contains an `.assertContract({ discriminatorHex, minAccountLen })`
/// call matching `A::DISCRIMINATOR` and `A::MIN_ACCOUNT_LEN` from `rustc`.
///
/// Matches by `A::NAMESPACE` (`b.account('<namespace>', ...)`).
pub fn assert_ts_contract<A: AccountSchema>(ts_source: &str) -> Result<()> {
    let expected_disc = format_hex(&A::DISCRIMINATOR);
    let expected_min = A::MIN_ACCOUNT_LEN;
    let needle = format!("b.account({},", js_string(A::NAMESPACE));
    let Some(start) = ts_source.find(&needle) else {
        return Err(CodegenError::new(format!(
            "generated TypeScript does not contain `{needle}`"
        )));
    };
    let tail = &ts_source[start..];
    let Some(contract_pos) = tail.find(".assertContract({") else {
        return Err(CodegenError::new(format!(
            "account `{}` is missing `.assertContract({{ ... }})` in generated TypeScript",
            A::NAMESPACE
        )));
    };
    let contract_tail = &tail[contract_pos..];
    let Some(end_pos) = contract_tail.find("});") else {
        return Err(CodegenError::new(format!(
            "unterminated `.assertContract({{ ... }})` for `{}`",
            A::NAMESPACE
        )));
    };
    let block = &contract_tail[..end_pos];

    let actual_disc = extract_quoted(block, "discriminatorHex:").ok_or_else(|| {
        CodegenError::new(format!(
            "missing `discriminatorHex` in `.assertContract` for `{}`",
            A::NAMESPACE
        ))
    })?;
    let actual_min = extract_u32(block, "minAccountLen:").ok_or_else(|| {
        CodegenError::new(format!(
            "missing `minAccountLen` in `.assertContract` for `{}`",
            A::NAMESPACE
        ))
    })?;

    if actual_disc.to_ascii_lowercase() != expected_disc || actual_min != expected_min {
        return Err(CodegenError::new(format!(
            "TypeScript contract mismatch for `{}`: expected discriminatorHex={expected_disc}, minAccountLen={expected_min}; got discriminatorHex={actual_disc}, minAccountLen={actual_min}",
            A::NAMESPACE
        )));
    }
    Ok(())
}

fn extract_quoted<'a>(block: &'a str, key: &str) -> Option<&'a str> {
    let pos = block.find(key)?;
    let rest = block[pos + key.len()..].trim_start();
    let quote = rest.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let inner = &rest[1..];
    let end = inner.find(quote)?;
    Some(&inner[..end])
}

fn extract_u32(block: &str, key: &str) -> Option<u32> {
    let pos = block.find(key)?;
    let rest = block[pos + key.len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}
