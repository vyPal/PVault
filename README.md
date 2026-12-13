# PVault

A central economy for [Pumpkin](https://github.com/Pumpkin-MC/Pumpkin), in the spirit of Bukkit's Vault: one plugin owns the balances, everyone else asks it over plugin IPC instead of shipping their own wallet.

Right now only the economy API is implemented. Chat, permissions and placeholder APIs are on the list.

## For server owners

Drop `pvault.wasm` into your server's `plugins/` folder. On first start PVault writes a `config.json` next to its data:

```json
{
  "currency_name": "coin",
  "currency_plural": "coins",
  "currency_symbol": "$",
  "fraction_digits": 2,
  "starting_balance": 0,
  "autosave_ticks": 6000,
  "log_compaction_threshold": 5000
}
```

Balances live in `economy.snapshot.json` with a `economy.log.jsonl` transaction log beside it. Both are plain text so that you can read them and the log tells you which plugin asked for every change. The log get's truncated automatically to not use up too much space.

Commands: `/balance [player]` (aliases `/bal`, `/money`), `/pay <player> <amount>`, `/eco give|take|set <player> <amount>` / `/eco reset <player>`, and `/pvault reload`. Permissions are `PVault:command.balance`, `PVault:command.balance.other`, `PVault:command.pay`, `PVault:command.eco`, and `PVault:command.reload`.

> [!NOTE]
> `/pay` only reaches players who are online.

### Language

PVault scans `plugins/data/PVault/lang/*.json` at startup and when you run `/pvault reload`. It uses each player's current client language, including separate messages for the payer and recipient. Players can change languages without reconnecting.

To add a language, copy [en_us.json](assets/lang/en_us.json) to a new file such as `ja_jp.json` in that directory. Translate the values, keep the keys and placeholders, then run `/pvault reload` in game or `pvault reload` in the console. No rebuild or server restart is needed. The permission is `PVault:command.reload` (operator level 3 by default).

A language file can also contain just a few translations. For example, this is a complete, valid `ja_jp.json` file.

```json
{
  "balance.self": "残高は {balance} です。",
  "pay.received": "{player} から {amount} を受け取りました。"
}
```

- PVault looks up each key separately. A client using `fr-CA` tries `fr_ca.json`, then `fr.json`, then `en_us.json`, then bundled English. The console uses English. Locale names are case-insensitive and treat hyphens and underscores alike.
- Use a flat JSON object with string values. Keys are case-insensitive. Keep placeholders such as `{player}`, `{amount}`, `{balance}`, `{digits}` and `{count}`. Currency formatting still comes from `config.json`.
- Reloading picks up added, edited and deleted files and keys. PVault validates the full set before switching. If any file is unreadable, malformed, over the size limit or contains duplicate keys, or two filenames represent the same locale, the current translations stay active. Check the server log for details. The limits are 256 files, 256 KiB per file and 8 MiB in total.
- Only startup creates missing bundled files, currently [en_us.json](assets/lang/en_us.json) and [zh_cn.json](assets/lang/zh_cn.json). Existing files are preserved. When upgrading from an older translation, copy any new keys you want to translate, including `reload.success` and `reload.failed`. Missing keys fall back to English.

The reload command only changes translations. It leaves the ledger, IPC and economy configuration alone. Pumpkin registers one English description per command and permission at startup, so changing those descriptions requires a restart. Pumpkin controls its own command parsing and error prefixes.

## For plugin authors

PVault listens on the IPC name `PVault` and speaks protobuf. The contract is [`proto/pvault/economy/v1/economy.proto`](proto/pvault/economy/v1/economy.proto), explained in [`docs/spec/economy-v1.md`](docs/spec/economy-v1.md). It's versioned with the plugin: same major version means you should be compatible.

With Pumpkin Wasm API `0.2.0`, await the Rust client calls in an async plugin callback.

```toml
[dependencies]
pvault-ipc = { git = "https://github.com/vyPal/PVault" }
```

```rust
use pvault_ipc::{Economy, account};

let wallet = account::player(&player.get_id());
if Economy::has(&wallet, price).await? {
    Economy::withdraw(&wallet, price, "bought a diamond pickaxe").await?;
}
```

[`examples/ipc-consumer`](examples/ipc-consumer) is a complete plugin doing this.

## Building

```sh
cargo build --release              # the plugin, for wasm32-wasip3
cargo test --workspace --locked --target x86_64-unknown-linux-gnu
```

`.cargo/config.toml` targets Wasm. Use your host target to run the workspace tests, including PVault's language tests. After editing the `.proto`, regenerate the checked-in bindings:

```sh
cargo run -p proto-gen --target x86_64-unknown-linux-gnu
```

That uses [protox](https://github.com/andrewhickman/protox), so you don't need `protoc` installed.

## Layout

| crate | what it is |
|---|---|
| `crates/pvault` | the plugin, including IPC, storage, commands and localization |
| `crates/pvault-core` | the ledger and request dispatch, unit-tested |
| `crates/pvault-proto` | generated message types, the published contract |
| `crates/pvault-ipc` | typed client for other plugins |

## License

The plugin (`crates/pvault`, `crates/pvault-core`) is GPL-3.0-or-later. Fork it and your version has to stay open.

Everything you need in order to *talk* to it — `pvault-ipc`, `pvault-proto`, the `.proto`, the spec, the example — is [0BSD](LICENSE-0BSD): public domain equivalent, no attribution required. PVault asks nothing of plugins that use it.

Note that Pumpkin itself is GPL-3.0 with no linking exception, and every plugin links `pumpkin-plugin-api`, so that question is between you and Pumpkin regardless of PVault. [`LICENSING.md`](LICENSING.md) has the details.
