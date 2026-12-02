// SPDX-License-Identifier: GPL-3.0-or-later
//! The Solana JSON-RPC calls this client makes: `getBalance`, `getTokenAccountsByOwner`, `getSlot`.
//! Reads only — there is no `sendTransaction` here on purpose.
//!
//! Replies are parsed by pure functions (`parse_balance`, `parse_tokens`), so the shapes are checked
//! against real fixtures in tests and no network is needed to be sure the parsing is right.

use std::time::Duration;

use serde_json::{json, Value};

const TIMEOUT: Duration = Duration::from_secs(12);
/// The SPL token program: `getTokenAccountsByOwner` needs it to list token accounts.
pub const TOKEN_PROGRAM: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";

/// One token account of an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenBalance {
    pub mint: String,
    /// Raw amount, decimals not applied.
    pub amount: u128,
    pub decimals: u8,
}

/// A JSON-RPC endpoint.
#[derive(Debug, Clone)]
pub struct Rpc {
    url: String,
    client: reqwest::Client,
}

impl Rpc {
    pub fn new(url: &str) -> Result<Self, String> {
        let url = url.trim().trim_end_matches('/').to_string();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(format!("{url} is not an http(s) Solana endpoint"));
        }
        let client = reqwest::Client::builder().timeout(TIMEOUT).build().map_err(|e| e.to_string())?;
        Ok(Self { url, client })
    }

    /// The endpoint, for messages (no secrets in it).
    #[allow(dead_code)]
    fn url_of(&self) -> &str {
        &self.url
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let reply = self.client.post(&self.url).json(&body).send().await.map_err(|e| format!("Can't reach {}: {e}", self.url))?;
        let status = reply.status();
        let text = reply.text().await.map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("{method} failed: HTTP {status}"));
        }
        let value: Value = serde_json::from_str(&text).map_err(|_| format!("{method} answered something that isn't JSON"))?;
        if let Some(error) = value.get("error") {
            let message = error.get("message").and_then(Value::as_str).unwrap_or("unknown error");
            return Err(format!("{method}: {message}"));
        }
        value.get("result").cloned().ok_or_else(|| format!("{method} answered without a result"))
    }

    /// Lamports held by `address`.
    pub async fn balance(&self, address: &str) -> Result<u64, String> {
        let value = self.call("getBalance", json!([address])).await?;
        parse_balance(&value)
    }

    /// Every SPL token account of `address`, zero balances dropped.
    pub async fn tokens(&self, address: &str) -> Result<Vec<TokenBalance>, String> {
        let value = self
            .call("getTokenAccountsByOwner", json!([address, { "programId": TOKEN_PROGRAM }, { "encoding": "jsonParsed" }]))
            .await?;
        Ok(parse_tokens(&value))
    }

    /// The current slot — what `probe` reports as the endpoint's height, and what the network badge
    /// will show. Read by the live test today.
    #[allow(dead_code)]
    pub async fn slot(&self) -> Result<u64, String> {
        let value = self.call("getSlot", json!([])).await?;
        value.as_u64().ok_or_else(|| "getSlot answered something that isn't a number".to_string())
    }
}

/// `{"context":{…},"value":123}` → 123.
pub fn parse_balance(value: &Value) -> Result<u64, String> {
    value.get("value").and_then(Value::as_u64).ok_or_else(|| "getBalance answered without a number".to_string())
}

/// `{"value":[{"account":{"data":{"parsed":{"info":{"mint":…,"tokenAmount":{"amount":"…","decimals":…}}}}}}]}`
/// → the non-zero balances, biggest first.
pub fn parse_tokens(value: &Value) -> Vec<TokenBalance> {
    let mut out: Vec<TokenBalance> = value
        .get("value")
        .and_then(Value::as_array)
        .map(|accounts| {
            accounts
                .iter()
                .filter_map(|account| {
                    let info = account.get("account")?.get("data")?.get("parsed")?.get("info")?;
                    let mint = info.get("mint")?.as_str()?.to_string();
                    let token = info.get("tokenAmount")?;
                    // The API hands the amount as a string, because it does not fit in a double.
                    let amount: u128 = token.get("amount")?.as_str().or_else(|| token.get("amount")?.as_u64().map(|_| "")).and_then(|s| s.parse().ok()).or_else(|| token.get("amount")?.as_u64().map(u128::from))?;
                    let decimals = token.get("decimals")?.as_u64()? as u8;
                    (amount > 0).then_some(TokenBalance { mint, amount, decimals })
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|t| std::cmp::Reverse(t.amount));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real `getBalance` reply (trimmed to the fields that matter).
    #[test]
    fn a_balance_reply_is_read() {
        let reply: Value = serde_json::from_str(r#"{"context":{"slot":312345678},"value":1500000000}"#).unwrap();
        assert_eq!(parse_balance(&reply).unwrap(), 1_500_000_000);
        assert!(parse_balance(&json!({"context":{}})).is_err());
    }

    /// A real `getTokenAccountsByOwner` reply: two tokens, one of them zero and dropped.
    #[test]
    fn token_accounts_are_read_and_zero_balances_dropped() {
        let reply: Value = serde_json::from_str(
            r#"{"context":{"slot":312345678},"value":[
                {"pubkey":"A1","account":{"data":{"program":"spl-token","parsed":{"type":"account","info":{
                    "mint":"EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
                    "owner":"9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM",
                    "tokenAmount":{"amount":"1500000","decimals":6,"uiAmount":1.5}}}}}},
                {"pubkey":"A2","account":{"data":{"program":"spl-token","parsed":{"type":"account","info":{
                    "mint":"So11111111111111111111111111111111111111112",
                    "owner":"9WzDXwBbmkg8ZTbNMqUxvQRAyrZzDsGYdLVL9zYtAWWM",
                    "tokenAmount":{"amount":"0","decimals":9,"uiAmount":null}}}}}}]}"#,
        )
        .unwrap();
        let tokens = parse_tokens(&reply);
        assert_eq!(tokens.len(), 1, "a zero balance is not a holding");
        assert_eq!(tokens[0].mint, "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v");
        assert_eq!(tokens[0].amount, 1_500_000);
        assert_eq!(tokens[0].decimals, 6);
        assert_eq!(super::super::amount(tokens[0].amount, tokens[0].decimals), "1.5");
    }

    /// The whole chain, end to end: the server's list gives Solana (with `vm`), the RPC in that
    /// entry answers, and the address the user's wallet holds is readable. Run with the backend up:
    /// `cargo test sol::rpc -- --ignored`.
    #[tokio::test]
    #[ignore = "needs the backend on 127.0.0.1:8000 and the public Solana RPC"]
    async fn the_served_chain_list_has_a_working_solana_network() {
        let api = accordo_core::api::client::Api::guest("http://127.0.0.1:8000");
        let chains = accordo_core::api::data::chains(api).await.expect("the server answers");
        let sol = chains.iter().find(|c| c.solana).expect("a Solana network in the list");
        assert_eq!(sol.native_symbol, "SOL");
        assert!(sol.evm_id().is_none(), "a Solana network is not an EVM chain id");
        let rpc = Rpc::new(sol.rpc_urls.first().expect("an endpoint")).expect("a usable endpoint");
        assert!(rpc.slot().await.unwrap() > 0, "{} answers", rpc.url_of());
        println!("{} → {} (slot {})", sol.name, sol.rpc_urls[0], rpc.slot().await.unwrap());
    }

    /// The live endpoint, run by hand: `cargo test sol::rpc -- --ignored`.
    #[tokio::test]
    #[ignore = "talks to the public Solana RPC"]
    async fn live_mainnet_reads_what_it_says_it_does() {
        let rpc = Rpc::new("https://api.mainnet-beta.solana.com").unwrap();
        // The incinerator: a real account whose SOL is zeroed on arrival.
        let who = "1nc1nerator11111111111111111111111111111111";
        assert_eq!(rpc.balance(who).await.unwrap(), 0, "the incinerator holds no SOL");
        let tokens = rpc.tokens(who).await.unwrap();
        assert!(!tokens.is_empty(), "…but it still owns the token accounts people sent to it");
        assert!(tokens.iter().all(|t| t.amount > 0));
        assert!(rpc.slot().await.unwrap() > 0);
        println!("{} token account(s), first mint {}", tokens.len(), tokens[0].mint);
    }

    #[test]
    fn a_bad_endpoint_is_refused_before_any_request() {
        assert!(Rpc::new("ftp://example.com").is_err());
        assert!(Rpc::new("  ").is_err());
        assert!(Rpc::new("https://api.mainnet-beta.solana.com/").is_ok());
    }
}
