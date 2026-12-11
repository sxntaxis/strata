<div align="center">

# Strata

**Time tracking that settles into layers.**

A fast, local-first time tracker for your terminal. Every second you track becomes a grain of sand, and every activity gets its own color, so your day literally piles up into strata.

[![CI](https://github.com/sxntaxis/strata/actions/workflows/ci.yml/badge.svg)](https://github.com/sxntaxis/strata/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/sxntaxis/strata?display_name=tag)](https://github.com/sxntaxis/strata/releases)
![Rust](https://img.shields.io/badge/built%20with-Rust-orange)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-blue)](LICENSE)

<img src="docs/media/strata-tui.gif" alt="Strata's terminal UI: colored sand falling and settling into layers as the active layer changes" width="760">

</div>

---

## Why Strata

- **See your time, don't just log it.** Sand falls in the color of whatever you are doing and settles into bands. One glance tells you what your day was made of.
- **Terminal UI and scriptable CLI.** Live in the TUI, or drive everything with `strata start`, `strata stop` and `strata report` from scripts and shell aliases.
- **Local and private.** Your data lives in one SQLite file on your machine. No account, no network, no telemetry.
- **Honest history.** Sessions are recorded as exact UTC intervals. Reports slice them at day boundaries instead of rounding, and a clock jump fails loudly instead of quietly turning into "work".
- **Easy to get out.** Export to JSON or ICS (open it in any calendar), or take a full CSV bundle of your database.

## Install

**Prebuilt binaries** for Linux, macOS and Windows are attached to each [GitHub release](https://github.com/sxntaxis/strata/releases); download the archive for your platform and put `strata` on your `PATH`.

**From crates.io** (needs a recent stable [Rust toolchain](https://rustup.rs)):

```bash
cargo install strata-time
```

**From source:**

```bash
git clone https://github.com/sxntaxis/strata
cd strata
cargo install --path .
```

The installed command is `strata`. Make sure `~/.cargo/bin` is on your `PATH`, then run `strata`.

## Quickstart

Run `strata` with no arguments to open the TUI.

1. Press **Enter** to open the layer picker.
2. Choose **+ Forge new layer…**, type a name such as `Work`, pick a color with **← / →**, and press **Enter**. Tracking starts right away.
3. Open the picker again and select another layer or `idle` whenever you switch activity. Each switch closes the previous session.
4. Press **b** to open **Balance** and see where the time went.
5. Press **d** to detach: Strata exits while tracking keeps running, and the sand catches up the next time you open it.

Prefer the shell? Layers you forged in the TUI work from the CLI too:

<p align="center">
  <img src="docs/media/strata-cli.gif" alt="Terminal recording of strata start, status, stop and report" width="720">
</p>

```bash
strata layer add Work                       # create a layer from the CLI
strata start Work --desc "Implementation"   # start or switch layers
strata status                               # what is running right now
strata stop                                 # back to idle
strata report --today                       # today's totals
strata report --from 2026-07-01 --to 2026-07-15
```

## Balance: where did the time go?

Press **b** in the TUI. Balance shows totals per layer for a day, week, month or any custom range, a signed meter for positive and negative layers, and the individual ledger entries behind each number. You can correct or add entries in place.

<p align="center">
  <img src="docs/media/strata-balance.gif" alt="Balance view switching between week and month ranges and opening a layer's entries" width="760">
</p>

## Key bindings

| Where | Key | What it does |
| --- | --- | --- |
| Main | `Enter` | Open the layer picker (switch or forge layers) |
| Main | `b` | Open Balance |
| Main | `d` | Detach (exit, keep tracking) |
| Main | `Backspace` / `Delete` | Clear idle sand / clear all sand |
| Main | `Ctrl+P` | Command palette |
| Main | `?` or `F1` | Settings and the full key list |
| Main | `q` | Quit |
| Balance | `d` `w` `m` | Day, week or month range (`t` also selects day) |
| Balance | `←` `→` | Older and newer interval |
| Balance | `[` `]` | Edit the start or end of the range |
| Layer picker | `← →` / `Ctrl+← →` | Cycle tags / change color |
| Layer picker | `Ctrl+e` / `Ctrl+x` | Rename / archive the selected layer |

Every binding can be changed in `~/.config/strata/keymap.json`. See the [full reference](docs/REFERENCE.md#settings-and-keybindings).

## Exports and backups

```bash
strata export --format json                 # structured sessions, with stable IDs
strata export --format ics > strata.ics     # import into any calendar app
strata sqlite-export --out ./strata-bundle  # full CSV bundle of the database
strata sqlite-backup --out ./backup.sqlite3 # verified standalone backup
strata sqlite-doctor                        # integrity check
```

A session that is still running is included as provisional time and marked as such; add `--completed-only` to leave it out.

## Where your data lives

Strata follows XDG paths and keeps everything in plain, inspectable files.

| What | Location |
| --- | --- |
| Database | `~/.local/share/strata/data/strata.sqlite3` |
| State | `~/.local/state/strata/` |
| Config and themes | `~/.config/strata/` |

Use `--profile /path/to/dir` or `STRATA_PROFILE` to keep a completely separate set, for example for a second project or a demo.

## Themes

Strata ships a default theme and loads your own from `~/.config/strata/themes/*.toml`. Pick one under **Settings → Appearance → Theme**. A theme is a named RGB palette, so a few lines of TOML are enough. The [theme format](docs/REFERENCE.md#themes-and-category-colors) is documented in the reference.

## Documentation

| If you want to… | Read |
| --- | --- |
| Look up any behavior, option or contract | [docs/REFERENCE.md](docs/REFERENCE.md) |
| Understand the design | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [docs/PROJECT.md](docs/PROJECT.md) |
| Know how time, reports and recovery are guaranteed | [Temporal](docs/TEMPORAL_AUTHORITY.md), [Report](docs/REPORT_AUTHORITY.md) and [Recovery](docs/RECOVERY_AUTHORITY.md) authority |
| Contribute | [CONTRIBUTING.md](CONTRIBUTING.md) |
| Work on Strata with an AI agent | [AGENTS.md](AGENTS.md) and the [notebook](notebook/README.md) |

## Status

Strata is pre-1.0 and under active development. Core tracking, Balance, reports and exports are in daily use, and the on-disk schema is still allowed to change between releases, so keep a `sqlite-backup` before upgrading.

## Contributing

Issues and pull requests are welcome. Before opening a PR, run:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
```

<details>
<summary>How the demo recordings were made</summary>

The GIFs are recordings of the real `strata` binary in a pseudo-terminal, using a demo profile seeded with two weeks of sessions. To fit a working day into a few seconds, the TUI recording runs the app on a sped-up clock while layers are switched with `strata start`, so the sand you see is real, authoritative sediment. Balance is recorded on the sand that run left behind.

</details>
