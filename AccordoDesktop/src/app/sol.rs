// SPDX-License-Identifier: GPL-3.0-or-later
//! Solana balances, read-only: `getBalance` + `getTokenAccountsByOwner` for the active wallet, kept
//! here so the drawer's line and the top bar can show them. Nothing is signed — no key is read in
//! this module, only the public address.
//!
//! Only the **active** wallet is read: a public endpoint allows a handful of requests a second, and
//! nineteen Solana wallets in one drawer would be nineteen balances nobody asked for.

use std::time::{Duration, Instant};

use iced::Task;

use super::{App, Message};
use crate::sol::TokenBalance;

/// A balance older than this is read again (the drawer is open).
pub const FRESH: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct Holding {
    /// Depends on the network: None while the first read is in flight.
    pub lamports: Option<u64>,
    pub tokens: Vec<TokenBalance>,
    pub at: Option<Instant>,
    pub error: Option<String>,
}

impl Holding {
    pub fn fresh(&self) -> bool {
        self.at.is_some_and(|at| at.elapsed() < FRESH)
    }
}

impl App {
    /// The Solana network to read: the selected one if it is Solana, else the first Solana chain the
    /// server offers. Its RPC is the user's own endpoint when set (`rpc_urls` already merges them).
    fn solana_chain(&self) -> Option<&crate::api::data::Chain> {
        self.chains.iter().find(|c| c.solana && c.id == self.chain_id).or_else(|| self.chains.iter().find(|c| c.solana))
    }

    /// Reads the active wallet's Solana balance, unless it is fresh and `force` is false.
    pub(super) fn sol_refresh(&mut self, force: bool) -> Task<Message> {
        let Some(wallet) = self.active_wallet() else { return Task::none() };
        if crate::wallets::chain_of(&wallet.address) != "Solana" {
            return Task::none();
        }
        let address = wallet.address.clone();
        if !force && self.sol_holdings.get(&address).is_some_and(Holding::fresh) {
            return Task::none();
        }
        let Some(rpc) = self.solana_chain().and_then(|c| self.rpc_urls(c).into_iter().next()).and_then(|url| crate::sol::Rpc::new(&url).ok()) else {
            return Task::none();
        };
        // Shown at once as "…"; the answer replaces it.
        self.sol_holdings
            .entry(address.clone())
            .and_modify(|h| h.error = None)
            .or_insert(Holding { lamports: None, tokens: Vec::new(), at: None, error: None });
        let asked = address.clone();
        Task::perform(
            async move {
                let lamports = rpc.balance(&address).await?;
                let tokens = rpc.tokens(&address).await.unwrap_or_default();
                Ok::<_, String>((lamports, tokens))
            },
            move |r| Message::SolArrived(asked.clone(), r),
        )
    }

    pub(super) fn sol_arrived(&mut self, address: String, result: Result<(u64, Vec<TokenBalance>), String>) {
        let holding = self.sol_holdings.entry(address).or_insert(Holding { lamports: None, tokens: Vec::new(), at: None, error: None });
        match result {
            Ok((lamports, tokens)) => {
                holding.lamports = Some(lamports);
                holding.tokens = tokens;
                holding.at = Some(Instant::now());
                holding.error = None;
            }
            Err(e) => {
                holding.error = Some(e);
                holding.lamports = None;
                holding.at = Some(Instant::now());
            }
        }
    }

    /// The active wallet's balance, for the drawer and the header.
    pub fn sol_holding(&self) -> Option<&Holding> {
        let wallet = self.active_wallet()?;
        self.sol_holdings.get(&wallet.address)
    }
}
