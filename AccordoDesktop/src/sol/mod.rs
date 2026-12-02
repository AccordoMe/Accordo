// SPDX-License-Identifier: GPL-3.0-or-later
//! Solana, read-only: what an address holds. No transaction building, no signing — the desktop
//! client shows balances and nothing else, so a bug here can never move funds.
//!
//! `rpc` talks JSON-RPC to one endpoint (`getBalance`, `getTokenAccountsByOwner`, `getSlot`) and
//! keeps the reply parsing separate, so it is tested against the real shapes without a network.

pub mod rpc;

pub use rpc::{Rpc, TokenBalance};

/// Lamports in one SOL.
pub const LAMPORTS: u64 = 1_000_000_000;

/// "1.2345" out of lamports, without float rounding surprises.
pub fn sol(lamports: u64) -> String {
    let whole = lamports / LAMPORTS;
    let frac = lamports % LAMPORTS;
    if frac == 0 {
        return whole.to_string();
    }
    let mut text = format!("{frac:09}");
    while text.ends_with('0') {
        text.pop();
    }
    format!("{whole}.{text}")
}

/// A token amount with its decimals applied, trimmed the same way.
pub fn amount(raw: u128, decimals: u8) -> String {
    if decimals == 0 {
        return raw.to_string();
    }
    let scale = 10u128.pow(decimals as u32);
    let whole = raw / scale;
    let frac = raw % scale;
    if frac == 0 {
        return whole.to_string();
    }
    let mut text = format!("{:0width$}", frac, width = decimals as usize);
    while text.ends_with('0') {
        text.pop();
    }
    format!("{whole}.{text}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lamports_become_sol_without_trailing_zeros() {
        assert_eq!(sol(0), "0");
        assert_eq!(sol(1), "0.000000001");
        assert_eq!(sol(1_500_000_000), "1.5");
        assert_eq!(sol(LAMPORTS), "1");
        assert_eq!(sol(1_234_567_890), "1.23456789");
    }

    #[test]
    fn token_amounts_apply_decimals() {
        assert_eq!(amount(1_000_000, 6), "1");
        assert_eq!(amount(1_500_000, 6), "1.5");
        assert_eq!(amount(42, 0), "42");
        assert_eq!(amount(123, 3), "0.123");
    }
}
