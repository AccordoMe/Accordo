# Wallet export — a folder in, an import file out

One tool, one folder, one file: it reads the vault a browser wallet keeps on this machine,
decrypts it with the password you type, and writes the JSON that
**Wallet Portfolio → Import Key → Load from external wallets** reads.

It is deliberately *not* part of the app. An app that asks for another wallet's password and reads
its browser profile looks exactly like a stealer, and trains people to type that password into
strangers' software. Here the person runs it on their own machine, on their own profile, and hands
the app only the result.

## Build

```sh
cd scripts/wallet-export/ldbpeek
cargo build --release
```
Two binaries in `target/release/`: `wallet-export` (the tool) and `ldbpeek` (inspection).

## Use

```sh
./target/release/wallet-export ~/.config/google-chrome/Default --out ~/accordo_wallets.json
```

The path may be any of these — all three resolve:

- the browser profile: `~/.config/google-chrome/Default`
- its storage folder: `~/.config/google-chrome/Default/Local Extension Settings`
- the wallet's own folder: `…/nkbihfbeogaeaoehlefnkodbefgpgknn`

Which wallet it is comes from the storage key inside, not the folder name, so a renamed copy works
too. It prompts for the password on the terminal (not stored, not logged), then prints:

```
MetaMask
seed phrase: yes, 4 account(s)
imported keys: 16
skipped 16 account(s) in a 'snap' keyring — open that wallet itself to export them
wrote /home/you/accordo_wallets.json (mode 600) — it holds private keys, delete it after the import
```

Then in Accordo: **Import Key → Load from external wallets → Choose file…**, tick the accounts,
**Import**. Keys are sealed with your Accordo master password on save; the file can go.

## What lands in the file

```json
{ "accordo_wallet_import": 1, "source": "MetaMask", "seed": "…", "derive": 4, "private_keys": ["0x…"] }
```

- `seed` + `derive` — the HD keyring's phrase and how many accounts it had. Accordo derives the
  same addresses itself (BIP-39, `m/44'/60'/0'/0/i`), so the phrase is never retyped by hand.
- `private_keys` — accounts imported into the other wallet one by one. Nothing restores those but
  the keys.
- Snap and hardware keyrings (Solana/Bitcoin in MetaMask, Ledger) are reported as skipped: their
  keys are not in the vault, and a Ledger has no exportable key at all.

## Phantom

```sh
./target/release/phantom-export ~/.config/google-chrome/Default/"Local Extension Settings"/bfnaelmomeimhlpmgjnjophhpkkoljpa --out ~/Downloads/phantom.json
```

Phantom seals differently: scrypt from the password to a master key, then a second scrypt layer from
that key to every stored secret, with NaCl secretbox (XSalsa20-Poly1305) both times. Each blob carries
its own `salt`, `nonce` and `kdf`, but **not** scrypt's N/r/p — only `iterations: 10000`, which no
scrypt accepts (N must be a power of two). So the tool tries the usual presets (N=16384 r=8 p=1 first)
and prints the one that opened:

```
scrypt N=16384 r=8 p=1 opened the vault
```

Only 32-byte keys that give an EVM address are exported; Solana's ed25519 keys are counted and skipped,
because Accordo's wallet list is EVM-only.

## Supported

| wallet | storage key | crypto |
| --- | --- | --- |
| MetaMask | `KeyringController` | PBKDF2-SHA256 (10k → 600k by version) + AES-256-GCM |
| Rabby | `keyringState` | same, via `@metamask/browser-passworder` |
| Phantom | — | scrypt + NaCl secretbox: **not supported**, export in Phantom itself |

Formats drift (MetaMask moved the vault out of a top-level `data` key into `KeyringController` and
raised the iteration count twice). When one breaks, `ldbpeek` shows what is actually stored:

```sh
./target/release/ldbpeek <copy of the storage folder>            # every key + value size
./target/release/ldbpeek <copy of the storage folder> KeyringController   # that entry's shape
```

`ldbpeek` prints field names only, never values.
