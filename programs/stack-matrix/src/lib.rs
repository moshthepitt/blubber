//! SBF stack acceptance across depth-16 nesting, wide fixed values, and edit families.

#![cfg_attr(target_os = "solana", no_std)]
#![forbid(unsafe_code)]

// The overflow control deliberately omits the typed fixture call graph.
#[cfg(feature = "overflow")]
use blubber as _;

use pinocchio::{error::ProgramError, AccountView, Address, ProgramResult};

#[cfg(target_os = "solana")]
pinocchio::program_entrypoint!(process_instruction, 1);
#[cfg(all(target_os = "solana", not(feature = "alloc")))]
pinocchio::no_allocator!();
#[cfg(all(target_os = "solana", feature = "alloc"))]
pinocchio::default_allocator!();
#[cfg(target_os = "solana")]
pinocchio::nostd_panic_handler!();

/// Runs one family against a depth-16 nested schema, or the intentional overflow control.
pub fn process_instruction(id: &Address, accounts: &mut [AccountView], ix: &[u8]) -> ProgramResult {
    #[cfg(feature = "overflow")]
    {
        let _ = (id, accounts);
        let mut frame = [0u8; 8192];
        frame.fill(ix.first().copied().unwrap_or(1));
        core::hint::black_box(&mut frame);
        if frame[4096] == 255 {
            return Err(ProgramError::InvalidInstructionData);
        }
        Ok(())
    }
    #[cfg(not(feature = "overflow"))]
    {
        fixture::run(id, accounts, ix)
    }
}

#[cfg(not(feature = "overflow"))]
mod fixture;
