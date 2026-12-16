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
    let mut found_any = false;
    let mut mismatches = Vec::new();

    for (start, _) in ts_source.match_indices(&needle) {
        found_any = true;
        let tail = &ts_source[start..];
        let Some(contract_pos) = tail.find(".assertContract({") else {
            mismatches.push(format!(
                "missing `.assertContract({{ ... }})` at byte offset {start}"
            ));
            continue;
        };
        let contract_tail = &tail[contract_pos..];
        let Some(end_pos) = contract_tail.find("});") else {
            mismatches.push(format!(
                "unterminated `.assertContract({{ ... }})` at byte offset {start}"
            ));
            continue;
        };
        let block = &contract_tail[..end_pos];

        let Some(actual_disc) = extract_quoted(block, "discriminatorHex:") else {
            mismatches.push(format!(
                "missing `discriminatorHex` in `.assertContract` at byte offset {start}"
            ));
            continue;
        };
        let Some(actual_min) = extract_u32(block, "minAccountLen:") else {
            mismatches.push(format!(
                "missing `minAccountLen` in `.assertContract` at byte offset {start}"
            ));
            continue;
        };

        if actual_disc.to_ascii_lowercase() == expected_disc && actual_min == expected_min {
            return Ok(());
        }
        mismatches.push(format!(
            "discriminatorHex={actual_disc}, minAccountLen={actual_min}"
        ));
    }

    if !found_any {
        return Err(CodegenError::new(format!(
            "generated TypeScript does not contain `{needle}`"
        )));
    }
    Err(CodegenError::new(format!(
        "TypeScript contract mismatch for `{}`: expected discriminatorHex={expected_disc}, minAccountLen={expected_min}; saw [{}]",
        A::NAMESPACE,
        mismatches.join("; ")
    )))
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
