<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/brand/noema-dark.svg">
    <img alt="Noema." src=".github/assets/brand/noema-light.svg" width="600">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/Fail-Safe/Noema/actions/workflows/ci.yml"><img src="https://github.com/Fail-Safe/Noema/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/Fail-Safe/Noema/releases/latest"><img src="https://img.shields.io/github/v/release/Fail-Safe/Noema" alt="Latest Release"></a>
  <a href="https://github.com/Fail-Safe/Noema/blob/main/Cargo.toml"><img src="https://img.shields.io/badge/Rust-1.88%2B-000000?logo=rust" alt="Rust 1.88 or newer"></a>
  <a href="https://github.com/Fail-Safe/Noema/blob/main/LICENSE"><img src="https://img.shields.io/github/license/Fail-Safe/Noema" alt="License"></a>
</p>

**The intentional memory layer for your AI agents.**

Noema gives AI agents — and the humans working alongside them — a persistent, structured place to record what they know, decide, observe, and intend. Every memory is a plain markdown file. The index is a local SQLite database. Core storage and lexical retrieval run locally without an API key. Optional model integrations process data at their configured endpoints; choosing an external endpoint sends that integration's inputs to the external service.

**In short:**

- **Local-first agent memory** exposed as an [MCP](https://modelcontextprotocol.io/) server (stdio + Streamable HTTP). Works out of the box with Claude Code, GitHub Copilot, Zed, Cursor, Aider, and anything else that speaks MCP.
- **Plain markdown on disk** as the source of truth; a local SQLite database with FTS5 as the index. Core memory storage requires no cloud service or API key.
- **One cross-platform Rust binary** with SQLite and the Hermes and Obsidian plugin installers built in. Release archives cover macOS, Linux, and Windows on x86-64 and ARM64.
- **Peer-to-peer federation** across Cortexes with vector clocks, event-log audit trail, and `divergence` traces on concurrent edits.
- **Your editor is a first-class client.** A filesystem watcher turns Obsidian / VS Code / Finder / iCloud edits into real mutation events — same events as MCP-initiated writes, propagated through federation.
- **Standards-friendly.** Ships an auto-generated [`AGENTS.md`](https://agents.md/) per Cortex, a native [Hermes](https://hermes-agent.nousresearch.com/) memory-provider plugin, and SHA-256 content hashing with optional source-locking for publishers.

---

## Concepts

| Term       | Meaning                                                         |
| ---------- | --------------------------------------------------------------- |
| **Trace**  | A single memory — one markdown file + its database row          |
| **Cortex** | A named collection of Traces, stored in a directory you control |

Contributor and architecture notes:

- [Repository Guidelines](AGENTS.md)
- [Architecture](docs/architecture.md)
- [Trace citations](docs/trace-citations.md) — `noema:{id}` chat/copy form and flexible tag list inputs
- [Development Guide](docs/development.md)
- [Cross-agent continuity evaluation](docs/continuity-evaluation.md) — Codex/OpenCode benchmark evidence
- [Decision-assisted retrieval](docs/decision-retrieval.md) — current testing scope and data-processing boundaries
- [Trace citations](docs/trace-citations.md) — `noema:{id}` chat/copy form without renaming durable IDs
- [Why Noema switched to Rust](docs/why-rust.md) — benchmarked cutover rationale

A Trace has a **type** that describes its intent:

| Type          | Meaning                                                     |
| ------------- | ----------------------------------------------------------- |
| `fact`        | A discrete thing that is true                               |
| `decision`    | A choice made and why                                       |
| `preference`  | A behavioral or stylistic lean                              |
| `context`     | Situational background                                      |
| `skill`       | A learned capability or procedure                           |
| `intent`      | Something that needs to happen                              |
| `observation` | Something witnessed but not yet verified                    |
| `note`        | Anything else                                               |
| `divergence`  | A concurrent edit conflict, auto-created by federation sync |

---

## Installation

### Install script (Linux + macOS)

Install the latest stable release for amd64 or arm64 without sudo:

```sh
curl -fsSL https://noemacortex.com/install.sh | sh
```

To download and inspect the script first:

```sh
curl -fsSL https://noemacortex.com/install.sh -o install.sh
less install.sh
sh install.sh
```

The script prefers static musl builds on Linux, which avoid a system glibc
requirement and support distributions such as Debian 12, Ubuntu 22.04,
RHEL/Rocky 9, and Alpine. For older releases without a musl archive, it falls
back to the glibc archive and warns about potentially incompatible systems.
On macOS it selects the native archive and ad-hoc signs the binary when
`codesign` is available. It does not reconcile launchd services.

The installer uses curl or wget and verifies the archive against the release's
`checksums.txt` using `sha256sum` or `shasum -a 256`. It installs to
`$HOME/.local/bin`, prints PATH instructions when needed, and never edits shell
startup files. Run `sh install.sh --help` for usage.

| Environment variable | Purpose |
| --- | --- |
| `NOEMA_VERSION` | Pin a version, with or without `v`, including prereleases (for example `0.24.1` or `v0.24.1-rc.1`). Default: latest stable via GitHub's release redirect. |
| `NOEMA_INSTALL_DIR` | Override the destination directory. Default: `$HOME/.local/bin`. |
| `NOEMA_SKIP_VERIFY` | Set to `1` to permit installation when neither SHA-256 tool exists. Available verification tools still verify and reject mismatches. |

Apply environment overrides to `sh`, for example:

```sh
curl -fsSL https://noemacortex.com/install.sh | NOEMA_VERSION=0.24.1 NOEMA_INSTALL_DIR="$HOME/bin" sh
```

After installing:

```sh
noema init --name my-cortex
noema serve --transport stdio
```

See [agent setup](https://noemacortex.com/#agent-setup) to connect your client.
The repository's separate zsh `./install` script builds from source; `install.sh`
downloads published release binaries.

### With Homebrew (macOS + Linux)

The fastest path. One command taps `Fail-Safe/homebrew-tap` and
installs the cross-platform formula covering `darwin/{amd64,arm64}`
and `linux/{amd64,arm64}`:

```bash
brew install Fail-Safe/tap/noema
```

On macOS a cask is also published for users who prefer the cask
ecosystem:

```bash
brew install --cask Fail-Safe/tap/noema
```

> The formula path is the default on macOS — when a tap contains both a
> formula and a cask of the same name, `brew install` (without `--cask`)
> resolves the formula first. Pass `--cask` to opt into the cask. Linux
> users get the formula automatically.

Prefer the two-step form? It works the same:

```bash
brew tap Fail-Safe/tap
brew install noema          # formula (macOS + Linux)
brew install --cask noema   # cask (macOS only)
```

#### Beta channel

Prerelease builds (`v*-beta*`, `v*-rc*`, `v*-alpha*`) publish to a
parallel formula so you can track the edge without the stable channel
moving under you:

```bash
brew install Fail-Safe/tap/noema-beta
```

`noema-beta` installs the same `noema` binary and conflicts with the
stable formula — Homebrew will refuse to install both at once. To
switch channels:

```bash
brew uninstall noema      # (or noema-beta)
brew install Fail-Safe/tap/noema-beta   # (or noema)
```

`brew upgrade` on `noema-beta` pulls the newest prerelease; stable tags
(`v0.21.0` vs `v0.21.0-rc.1`) stay on their respective channels.

### With the AUR (Arch Linux, Omarchy)

Arch users get two packages (sources in
[`packaging/aur`](packaging/aur), with a per-release update checklist):

```bash
yay -S noema      # builds from the release source tarball
yay -S noema-bin  # prebuilt release binary, same as install.sh
```

Both install `/usr/bin/noema` plus bash/zsh/fish completions; `noema-bin`
provides/conflicts with `noema`. AUR publication is pending: Arch has paused
new AUR accounts, so until the packages land, build them from
`packaging/aur/` with `makepkg -si` (see
[packaging/aur/README.md](packaging/aur/README.md)).

### Download a pre-built binary

Grab the archive for your OS/arch from the
[Releases page](https://github.com/Fail-Safe/Noema/releases), verify it
against `checksums.txt`, and put `noema` somewhere on your `$PATH`:

```bash
# macOS (Apple Silicon) — adjust VERSION, OS, and ARCH as needed.
VERSION=0.21.3
OS=darwin
ARCH=arm64
ARCHIVE=noema_${VERSION}_${OS}_${ARCH}.tar.gz
curl -LO https://github.com/Fail-Safe/Noema/releases/download/v${VERSION}/${ARCHIVE}
curl -LO https://github.com/Fail-Safe/Noema/releases/download/v${VERSION}/checksums.txt
shasum -a 256 -c checksums.txt --ignore-missing
tar -xzf "${ARCHIVE}"
sudo mv noema /usr/local/bin/
noema version
```

Release archives bundle SQLite, so there is no separate database library to
install. Supported targets:
`darwin/amd64`, `darwin/arm64`, `linux/amd64`, `linux/arm64`,
`windows/amd64`, `windows/arm64`.

### Build from source

Building requires Rust 1.88 or newer:

```bash
git clone https://github.com/Fail-Safe/Noema.git
cd Noema
make build                # dev build with debug info  -> ./noema
make release              # stripped build for this host -> dist/noema-<os>-<arch>
make test                 # format, lint, and full Rust suite
```

Development builds retain line tables while omitting dependency debug symbols
to keep Cargo artifacts manageable. Release builds enable thin LTO, use one
codegen unit, and strip symbols. `make help` lists all targets.

> **Pre-1.0 notice.** Noema is currently on the `v0.x` line. Expect
> breaking changes between minor releases until v1.0. Cortex data on
> disk is forward-compatible via non-destructive migrations; any
> `cortex.md` version bump that requires a manual step ships with an
> explicit `noema migrate` command.

---

## Quick Start

### Set up with your AI agent

After installing Noema, tell your agent:

> Run `noema instructions quick-start` and help me follow it. Inspect existing
> setup first, ask before changing configuration, and verify memory access
> through this agent's actual MCP connection.

`noema instructions` prints an overview; `noema instructions quick-start` covers
shell completions, your first Cortex, and MCP integration. Federation is optional:
use `noema instructions federation` when you want separate Cortexes to exchange
memories. These commands only print guides embedded in the installed binary;
they work before a Cortex or configuration exists and never perform setup changes.
The same guides are readable in [docs/instructions](docs/instructions/index.md).

### Manual quick start

```bash
# Create a Cortex
noema init --name my-cortex

# Add a Trace interactively
noema add

# Add a Trace with flags
noema add --title "We chose local SQLite" --type decision --tag storage --body "Markdown remains the source of truth."

# List Traces
noema list

# Search
noema search "sqlite"

# Render bounded prompt-relevant context without a model tool call
printf '%s' "What did we decide about storage?" | noema prefetch

# View a Trace
noema get 20260329-we-chose-local-sqlite
```

> `noema init` also writes an `AGENTS.md` at the cortex root — the
> [agents.md](https://agents.md/) convention that Codex, Cursor, Aider, Zed,
> Copilot, and most other coding-agent tooling pick up automatically. Any
> agent pointed at the directory will find a complete reference for the
> Trace format and the MCP tools without any additional onboarding.

---

## CLI Reference

```
noema init --name <name> [--path <dir>]   Create a new Cortex
noema instructions                        Print the agent setup overview (read-only)
noema instructions quick-start            Print the shell, Cortex, and MCP setup guide
noema instructions federation             Print the optional federation setup guide
noema use <name>                          Set the default Cortex
noema cortex list                         List all known Cortexes
noema cortex storage <name> [--json]      Inspect database, WAL, and reusable-space statistics
noema cortex storage <name> --database <default|nosync> --backup <path>
                                          Safely change database storage with a backup
noema cortex storage <name> --resume       Finish an interrupted storage migration
noema cortex compact <name> --backup <path> [--json]
                                          Compact a stopped database with backup and integrity checks
noema cortex remove <name> [--purge] [--force]
                                          Unregister a Cortex (--purge also deletes its directory)
noema cortex backup <name> [-o <path>] [--force]
                                          Write a gzipped tarball of a Cortex
noema cortex restore <tarball> [--name <n>] [--path <dir>] [--force]
                                          Restore a Cortex from a backup tarball
noema cortex recovery-status <name>       Inspect interrupted mutation recovery without changing the Cortex
noema cortex restore-status               List durable restore transactions without exposing sensitive paths
noema cortex restore-recover <transaction-id> --action <resume|rollback>
                                          Resume or roll back an interrupted Cortex restore

noema add [flags]                         Add a Trace (interactive if flags omitted)
noema list [flags]                        List Traces
noema get <id>                            Show a Trace
noema edit <id>                           Edit a Trace in $EDITOR
noema append <id> [--content <text>]      Append to a Trace body (pipe-friendly: `echo X | noema append <id>`)
noema remove <id> [--force]               Move a Trace to recoverable trash
                                          (--force only overrides source-lock protection)
noema recover <id> [--force]              Restore a Trace from trash
                                          (--force overrides source-lock protection)
noema purge [--days N]                    Permanently delete all trashed Traces older than N days
noema search <query> [flags]              Full-text search (FTS5). --semantic / --hybrid
                                          rank by embedding similarity (needs a search: block + backfill)
noema prefetch [flags]                    Read a prompt from stdin and emit confidence-gated relevant context
                                          (`--input codex-hook --output codex-hook` for Codex hooks)
noema similar <id> [--limit N]            Find traces related to <id> (BM25; --semantic / --hybrid for embeddings)
noema embeddings status                   Show semantic-search embedding coverage (embedded / stale / missing)
noema embeddings backfill [--force] [--limit N]
                                          Embed traces that are missing or stale (for semantic search)

noema plugin list                         List plugins embedded in this binary
noema plugin status [--check] [--hermes-home PATH] [--vault PATH]
                                          Check installed plugins for drift
noema plugin hermes status [--check] [--hermes-home PATH]
noema plugin hermes install [--check] [--force] [--hermes-home PATH]
                                          Inspect or install the embedded Hermes runtime files
noema plugin obsidian status [--check] --vault PATH
noema plugin obsidian install [--check] [--force] --vault PATH
                                          Inspect or install the embedded Obsidian runtime files

noema integrate list                      List supported agent-client adapters
noema integrate status [CLIENT] [--scope user|project] [--check]
                                          Inspect installed MCP and startup-bootstrap state
noema integrate CLIENT install --scope user|project [--check] [--force]
                                          Install a local stdio integration
noema integrate CLIENT install --scope user|project --transport http --url URL
                                [--bearer-token-env ENV] [--check] [--force]
                                          Install an HTTP integration using an environment reference
noema integrate CLIENT remove --scope user|project [--check] [--force]
                                          Remove only recognized Noema integration components
noema integrate CLIENT print --scope user|project [connection flags]
                                          Print generated fragments without changing files

noema archive <id>                        Archive a Trace
noema unarchive <id>                      Restore an archived Trace
noema sync [--recover]                    Re-index trace files; --recover rebuilds missing files from the event log
noema events [trace-id] [--since] [--limit]
                                          Show the event log (audit trail) for a trace, or recent events across all traces
noema events backfill [--dry-run] [--yes]
                                          Synthesize create events for active traces missing one (e.g. traces added via `noema sync`)
noema resolve <divergence-id> --accept <origin> | --custom <body>
                                          Resolve a divergence (concurrent edit conflict)
noema verify [--backfill]                 Run integrity checks (alias for `verify traces` for back-compat);
                                          --backfill populates content_hash for old traces
noema verify traces [--backfill]          Check trace content hashes against frontmatter content_hash
noema verify cortex                       Validate manifest, config, db, access posture, and federation
noema verify drift                        Check federated traces for drift from their source hash

noema memory stats [--detailed]           Show tier counts and (with --detailed) engagement signal
noema memory health [--since 24h]         Show consolidation activity over the window, promotion-latency
                                          percentiles, and the 1-source mid leak detector
noema memory popular [--top 10]           Top traces by search popularity and top tags by aggregate engagement
noema memory promote <id> [--to mid|long] Advance a trace one tier (short→mid or mid→long)
noema memory demote <id>                  Step a mid trace back to short
noema memory purge <id> --tier <t> --reason "..." --confirm [--hard]
                                          Ceremoniously destroy a trace with audit trail (GDPR path)
noema metrics summary [--since 7d]        Compact local MCP/CLI op latency and volume summary
noema metrics report [--since 24h]        Full local op metrics (p50/p95, daily volume, modes)
noema metrics prune [--days 30] --yes     Delete local op metric rows older than the retention window
noema consolidate [flags]                 Run an LLM-backed consolidation pass
noema migrate cortex-id [--reset] [--yes] Assign or deliberately replace a Cortex federation identity

noema tags stats [--limit 50] [--output text|json]
                                          Show cortex-wide tag, visibility, tier, and engagement counts
noema tags rename <old> <new> [-i] [--dry-run] [-y]
                                          Rename a tag across active and archived traces
noema tags delete <tag> [-i] [--dry-run] [-y]
                                          Remove a tag across active and archived traces
noema tags doctor [--fix] [-y] [--output text|json]
                                          Diagnose tag hygiene and optionally apply deterministic fixes

noema federation status                   Show federation config, MCP access posture, peer sync state, and vector clock
noema federation peers                    List configured federation peers
noema federation add-peer <name> <endpoint>
                                          Add a federation peer to cortex.md
noema federation reset-peer <name>...     Clear stored state for a peer (forces a fresh handshake; use after a peer
                                          ran `noema migrate cortex-id --reset` and the syncer is now reporting an
                                          identity mismatch)
noema federation set-mode <sync|publish|subscribe>
                                          Set the cortex-level federation mode
noema federation pause-peer <name>        Pause syncing with a peer (preserves cursor + identity)
noema federation resume-peer <name>       Resume syncing with a paused peer
noema federation key fingerprint          Print the SHA-256 fingerprint of the active MCP shared key (safe to
                                          say aloud over an out-of-band channel to confirm a pairing)

noema keygen [--force]                    Generate this cortex's Ed25519 federation signing key so it can sign
                                          the events it emits (--force rotates it; peers must re-pin)

noema serve [--transport stdio|http] [--host <addr>] [--host-dynamic <addr>] [--allowed-host <name>] [--tls-cert <file> --tls-key <file>]
                                          Start the MCP server (http requires --host; endpoint is /mcp)
noema serve --print-config                Print a ready-to-use .mcp.json snippet and exit
noema serve ... --print-systemd-unit      Print a systemd service unit for the current serve flags
noema serve ... --print-launchd-plist     Print a launchd LaunchAgent plist for the current serve flags
noema tui [--theme auto|dark|light]       Open the interactive TUI
noema config get <key>                    Print a user-level setting (ui.theme, trash_days)
noema config set <key> <value>            Update and persist a user-level setting
noema config list                         List every known config key with its current value
noema completion [bash|zsh|fish|install]  Generate shell completions
noema version                             Print version, commit, and build date
```

**TUI theme priority** (highest wins):

1. `--theme` flag on `noema tui`
2. `NOEMA_THEME` environment variable
3. `ui.theme` in `~/.config/noema/config.yaml` (`noema config set ui.theme dark`)
4. `auto` — detected from the terminal's reported background color

**Common flags:**

```
--cortex <name>       Target a specific Cortex (overrides NOEMA_CORTEX env and config default)
--type <type>         Filter by Trace type
--author <name>       Filter by author
--tag <tag>           Filter by tag
--archived            Show only archived Traces
--trashed             Show only trashed Traces
--all                 Show active and archived Traces
```

**Cortex selection priority** (highest wins):

1. `--cortex` flag
2. `NOEMA_CORTEX` environment variable
3. Default set via `noema use <name>`

### Database storage in iCloud Drive

Use opt-in `nosync` storage to keep the database and its SQLite sidecar files in
`db.nosync/` while Markdown traces continue syncing. The storage command creates
a backup and safely moves an existing database. See
[database storage](docs/database-storage.md) for enabling, reversing, recovering,
and backing up this layout, including iCloud's parent-folder eviction limits.

### Database maintenance

`noema cortex storage <name>` reports database size, reusable free space, WAL size,
and compaction headroom. Add `--json` for structured output. For deliberate
compaction, stop clients and use `noema cortex compact <name> --backup <archive>`.
Noema requires a complete external backup and verifies database integrity before
and after compaction. See [database maintenance](docs/database-maintenance.md).

### Durability profiles

Noema defaults to the `standard` durability profile. It matches the mutation
and crash posture of the former Go implementation while retaining Rust's
performance and memory improvements. No environment variable is required.

Set `NOEMA_DURABILITY=strong` for processes that need Noema's opt-in recovery
journal, stable mutation locks, atomic temporary-file replacement, and explicit
flushes:

```bash
NOEMA_DURABILITY=strong noema serve --transport stdio
```

`strong` materially reduces write throughput in exchange for recovery guarantees
that were not available in the Go implementation. It has passed Noema's
process-death and macOS APFS detach/remount recovery tests; hard power-cut and
device-cache-loss qualification remains outside that claim. Unknown profile
names fail closed, and MCP runtime introspection reports the active profile as
`cortex_usage.runtime.durability_profile`. See
[Why Noema switched to Rust](docs/why-rust.md#durability-is-an-explicit-product-choice)
for measurements and the full trade-off.

---

## Agent Integrations

MCP read-only hints describe the purpose of a tool. Retrieval tools such as
`get_trace`, `search_traces`, `recall_context`, and `find_similar_traces` advertise
`readOnlyHint: true` while retaining Noema's built-in access and search-hit
tracking. These signals help Noema assess memory importance and are part of
retrieval, not a separate operation agents must remember to perform. The existing
`record_usage` argument controls explicit read counts; it does not change the
read hint or disable automatic search-hit tracking. Read hints do not promise
zero database writes: internal metrics and metrics retention also continue.
Tools that can explicitly change trace content, tags, or lifecycle remain writes.

`noema integrate` connects a Cortex to supported coding agents and installs a
small startup bootstrap for memory retrieval and preference-revision reuse. An
MCP entry without that bootstrap is callable but not reliably memory-aware after
a fresh session or compaction.

Supported clients are `codex`, `claude-code`, `cursor`, `opencode` (OpenCode v1 and v2),
and `ohmypi` (Oh My Pi / OMP). Pi is listed as planned because it needs a
first-class MCP extension rather than configuration alone; OMP has native MCP
support.

OpenCode integration selects the adapter from `opencode --version`, falling back
to the target configuration when the executable cannot be probed. Unsupported
major versions are refused before writing. V1 uses `mcp.noema`; V2 uses
`mcp.servers.noema` and a default-exported context-hook plugin at the same
`plugins/noema-session-bootstrap.ts` path. The hook supplies the canonical memory
bootstrap on model requests, including after compaction. An existing
`opencode.json` is reused when no `opencode.jsonc` exists.
V1 retains its legacy system-transform hook, which also injects the bootstrap
into compaction summary-generation requests (observed with OpenCode 1.18.31);
its bootstrap is not limited to ordinary agent requests.

On V2, installation migrates a recognized V1 Noema connection and exact managed
bootstrap without changing unrelated servers or plugins. Matching V2 servers
may omit the optional `disabled: false` field and are left untouched. Duplicate
Noema entries in both layouts are a conflict, even with `--force`. Incompatible
legacy options, including scalar `timeout`, must be resolved explicitly before
migration; Noema does not discard options or guess timeout conversions.
Customized bootstrap files are protected by drift detection. An existing
`plugins/noema-session-bootstrap/` directory is an ownership conflict, even with
`--force`: Noema neither overwrites it nor installs a duplicate flat plugin.
Resolve that directory explicitly before installing or removing the integration.
Preview migration with `noema integrate opencode install --scope user --check`
and the same transport, URL, and bearer-token environment reference as the
existing connection.

### Choosing an integration mode

Existing Noema integrations remain valid. Prefetch and capture are additive:
they do not change the Cortex format or require a new day-to-day workflow.

| Goal                                                               | Mode                                                                                                                                                                        |
| ------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Codex continuity plus normal Noema tools                           | Install Codex with `--prefetch`; relevant context arrives before the model responds, while the ordinary MCP connection remains available for reads, writes, and management. |
| Preserve a hand-managed Codex MCP connection                       | Install Codex with `--prefetch-only`; Noema adds the bounded hooks without adopting or rewriting `config.toml`.                                                             |
| Use a selectable read-only Codex session                           | Install Codex with `--continuity`, then launch `codex --profile noema-continuity`; the base MCP configuration remains unchanged.                                            |
| Deliberately record natural-language memories in Codex or OpenCode | Run `noema integrate CLIENT capture`; only the bounded capture tools are exposed to that child process, and the normal client configuration remains unchanged.              |
| Keep model-selected retrieval in any supported client              | Use the ordinary installation without a prefetch flag.                                                                                                                      |

The practical Codex default for proactive continuity is `--prefetch`.

Prompt retrieval uses the installed `noema prefetch` command directly; no separate
triage project, Python virtual environment, or evaluator wrapper is required.
Use `--prefetch-only` to add these hooks while preserving an existing MCP
configuration. Native retrieval follows Noema's configured evaluator.

Cursor user integration loads preferences through `sessionStart` and uses MCP
for task retrieval. Its `beforeSubmitPrompt` hook does not inject retrieval
context, so Noema does not install a prompt-time file bridge. OpenCode's ordinary
integration similarly uses its bootstrap and MCP rather than a separate triage
plugin. Do not keep older experimental prompt hooks alongside these adapters.
Use the capture launcher for intentional authoring sessions, not as a wrapper
around every agent invocation. A preregistered Codex/OpenCode evaluation found
that bounded prefetch preserved perfect Noema recall while removing the earlier
token and latency regression; see the
[cross-agent continuity evaluation](docs/continuity-evaluation.md) for the
measured result and its limitations.

```bash
# Preview a user-level Codex installation; exits non-zero while work is pending
noema integrate codex install --scope user --check

# Install local stdio MCP plus the SessionStart bootstrap
noema integrate codex install --scope user

# Add bounded prompt-time context to a Noema-managed Codex installation
noema integrate codex install --scope user --prefetch --check
noema integrate codex install --scope user --prefetch

# Keep an existing hand-managed MCP transport byte-for-byte unchanged
noema integrate codex install --scope user --prefetch-only --check
noema integrate codex install --scope user --prefetch-only

# Install a selectable pure-continuity profile while preserving the base MCP
noema integrate codex install --scope user --continuity --check
noema integrate codex install --scope user --continuity
codex --profile noema-continuity

# Install Cursor's local user MCP plus its structured sessionStart bootstrap
noema integrate cursor install --scope user

# Install a Cloud Agent-compatible project rule and remote MCP connection
noema integrate cursor install --scope project \
  --transport http \
  --url https://memory.example.com/mcp \
  --bearer-token-env NOEMA_MCP_KEY

# Install a remote OpenCode integration without writing a token value
noema integrate opencode install --scope user \
  --transport http \
  --url https://memory.example.com/mcp \
  --bearer-token-env NOEMA_MCP_KEY

# Install OMP's native user MCP connection and always-apply startup rule
noema integrate ohmypi install --scope user

# Configure OMP for an authenticated remote Cortex without storing the token
noema integrate ohmypi install --scope user \
  --transport http \
  --url https://memory.example.com/mcp \
  --bearer-token-env NOEMA_MCP_KEY

# Point OMP at the everyday agent surface instead of the full interface
noema integrate ohmypi install --scope user \
  --transport http \
  --url https://memory.example.com/mcp/agent \
  --bearer-token-env NOEMA_MCP_KEY

# Inspect OMP's generated fragments or installed configuration
noema integrate ohmypi print --scope user
noema integrate ohmypi status --scope user --check

# Launch an ephemeral capture-only session over an installed local connection
noema integrate codex capture --scope user
noema integrate opencode capture --scope user

# Forward normal client arguments after `--`
noema integrate codex capture --scope user -- exec "Remember this decision"

# Inspect all installed user-level adapters, or remove one recognized integration
noema integrate status --scope user --check
noema integrate claude-code remove --scope user
```

Mutation commands require an explicit `--scope`. User scope targets each
client's private configuration; project scope targets the current Git root.
`--check` never writes and exits non-zero when installation or removal work is
pending. Existing unrelated configuration, JSONC comments, and hook entries are
preserved. Codex context injection is opt-in: it loads active
`user-preference` traces once through `SessionStart`, then uses a separate
2,500-character `UserPromptSubmit` hook for task-relevant traces without
repeating the preference set on every turn. Task retrieval is confidence-gated:
exact structured identifiers qualify directly, while natural-language matches
must match the first meaningful query term and need corroborating terms covering
at least 55% of the meaningful query. Weak matches emit empty context instead
of spending the prompt budget on a distractor. Prompts stay on stdin, and both hooks fail
open with explicit unavailable-memory context if retrieval cannot run.
Use `--prefetch-only` when the MCP transport is hand-managed or contains client
settings Noema must not adopt; that mode never writes the Codex `config.toml`.
Use `--continuity` when the base configuration already contains a recognizable
`[mcp_servers.noema]` connection and ordinary sessions should reproduce the
pure-prefetch delivery profile: Noema writes a separate
`~/.codex/noema-continuity.config.toml` overlay with only `enabled = false`,
installs the same bounded hooks, and leaves the base MCP table byte-for-byte
unchanged. Launch `codex --profile noema-continuity` for read-only continuity;
launch Codex normally when MCP write and management tools are needed. Removing
the Codex integration removes the Noema-owned profile and hooks but never
removes a hand-managed MCP table.
A capture session is a process-local mode for natural memory authoring. With a
recognized installed integration, `integrate codex capture` or `integrate
opencode capture` launches the client with only `get_instructions` and
`create_traces` exposed by Noema. Client arguments may be forwarded after `--`.
The installed configuration is not rewritten, and subsequent ordinary client
sessions retain the full Noema tool set. For an installed Codex stdio connection,
the launcher reuses that local server with the bounded profile. For HTTP, it disables
the ordinary connection only inside the child client and injects a temporary
local stdio connection named `noema_capture`. Capture refuses missing or
unrecognized MCP entries.
For HTTP installations this writes to the locally selected Cortex, not the
remote endpoint; configure any required federation separately. OpenCode capture
also uses the locally selected Cortex. Codex stdio capture reuses the installed
server's Cortex selection. Verify that destination before authoring memories.
Capture profiles limit the Noema server's tools; they do not disable other
client tools or provide a workspace access-control boundary.
A named `noema` entry that is not recognizably a Noema MCP endpoint is
reported as a conflict. Drifted managed components require `--force`, except
Oh My Pi managed MCP role-URL retargets, which apply without `--force` so a
URL-only change does not depend on overwriting a customized bootstrap rule.
Oh My Pi still requires `--force` to replace a conflict MCP entry or a
customized `rules/noema.md`.

Oh My Pi user scope installs `~/.omp/agent/mcp.json` and
`~/.omp/agent/rules/noema.md`; project scope installs `.omp/mcp.json` and
`.omp/rules/noema.md` at the selected project root. The always-apply rule carries
the startup preference and revision-reuse instructions; no extension or hook is
required. OMP does **not** discover `~/.omp/mcp.json`, and the installer leaves
that legacy location untouched.

OMP user targets honor `PI_CONFIG_DIR`, `PI_CODING_AGENT_DIR`, and named profiles
selected by `OMP_PROFILE` (or `PI_PROFILE` when `OMP_PROFILE` is unset). For
example, `OMP_PROFILE=work noema integrate ohmypi install --scope user` targets
`~/.omp/profiles/work/agent/`. Named profiles ignore `PI_CODING_AGENT_DIR`;
project targets remain `.omp/` regardless of the profile. HTTP bearer headers
use OMP's `Bearer ${ENV_NAME}` interpolation, so the named variable must be
available to the OMP process. Installer status checks inspect local configuration,
not remote reachability or authentication. Restart OMP after installation to
load both the MCP connection and the startup rule.

`integrate status` is observational: it detects each installed adapter's actual
transport and checks that its MCP entry and startup bootstrap are complete and
recognized. It does not assume a desired connection. Use `integrate CLIENT
install --check` with connection flags to compare the installed files against a
specific desired configuration without writing them.

The default transport is local stdio and pins the selected Cortex in the client
configuration. HTTP mode requires an absolute URL whose path is `/mcp`.
`--bearer-token-env` accepts an environment-variable name, never a credential;
the generated client syntax resolves that variable at runtime.

Cursor user scope writes `~/.cursor/mcp.json` plus a `sessionStart` hook. The
managed hook script calls the Noema CLI to load active
`tag=user-preference` / `type=preference` traces and returns their bodies as
structured `additional_context`, so preference startup does not depend on the
model calling MCP. Cursor Cloud Agents cannot load user hooks or run
`sessionStart`, so project scope instead writes `.cursor/mcp.json` and an
always-applied `.cursor/rules/noema.mdc` rule that reminds agents to call
`get_instructions`. Project stdio remains useful for local workspaces, but
Cloud Agents require an HTTP endpoint reachable from their VM and the named
bearer-token environment variable in that environment. The project integration
does not copy a user's local Noema memory-policy file or preference traces into
the repository.

## MCP Server

Noema can run as an [MCP](https://modelcontextprotocol.io) server, giving any MCP-compatible AI tool direct access to your Cortex.

**Tools exposed:**

| Tool                                | Purpose                                                                                                                                                                                             |
| ----------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `get_instructions`                  | Concise Markdown guidance for agent use of this Cortex                                                                                                                                              |
| `cortex_usage`                      | MCP structured content for clients: Cortex identity, trace semantics, startup pattern, runtime posture, and constraints, with a JSON text fallback                                                  |
| `list_traces`                       | List traces, filterable by `type`, `author`, `tag`, `origin`, `archived`, `all`                                                                                                                     |
| `get_trace`                         | Fetch a trace's full body, origin, and lineage                                                                                                                                                      |
| `create_trace`                      | Create one trace (supports `derived_from`, `origin`)                                                                                                                                                |
| `create_traces`                     | Create 1-16 independently transactional traces with structured receipts and explicit partial failures                                                                                               |
| `update_trace`                      | Update any subset of fields on an existing trace                                                                                                                                                    |
| `append_trace`                      | Append content to an existing trace without reading it first (fire-and-forget logging)                                                                                                              |
| `set_trace_tags`                    | Replace a trace's retrieval tags without touching title, body, type, or lineage                                                                                                                     |
| `append_trace_tags`                 | Add retrieval tags idempotently without touching title, body, type, or lineage                                                                                                                      |
| `tag_stats`                         | Cortex-wide tag assignment, visibility, tier, and engagement statistics                                                                                                                             |
| `tag_doctor`                        | Diagnose tag hygiene; optionally preview or apply deterministic repairs                                                                                                                             |
| `rename_tag`                        | Preview or apply a cortex-wide exact tag rename; supports opt-in ASCII case-insensitive matching                                                                                                    |
| `delete_tag`                        | Preview or apply cortex-wide tag removal; supports opt-in ASCII case-insensitive matching                                                                                                           |
| `search_traces`                     | Search traces. `mode`: `lexical` (FTS5, default), `semantic` (embedding similarity), or `hybrid` (RRF fusion); semantic/hybrid need a configured `search:` block and fall back to lexical otherwise |
| `find_similar_traces`               | Surface traces related to one you hold. Default ranks by BM25 vocabulary overlap; `mode=semantic`/`hybrid` ranks by embedding similarity to the source trace's vector                               |
| `metrics_summary`                   | Local MCP/CLI op latency and volume for a lookback window (not federated telemetry)                                                                                                                 |
| `archive_trace` / `unarchive_trace` | Archive a trace or restore it                                                                                                                                                                       |
| `delete_trace` / `recover_trace`    | Soft-delete (move to trash) or restore from trash                                                                                                                                                   |
| `trace_history`                     | Event log (audit trail) for a trace                                                                                                                                                                 |
| `trace_lineage`                     | Derivation graph: `derived_from` + `derived_by`                                                                                                                                                     |
| `resolve_divergence`                | Resolve a concurrent edit conflict by accepting an origin or supplying a merged body                                                                                                                |
| `sync_events`                       | Pull events for federation sync (called by remote peers)                                                                                                                                            |
| `federation_status`                 | Federation config, peer sync state, vector clock, unresolved divergences                                                                                                                            |
| `announce_peer`                     | Accept a peer announcement for mutual discovery                                                                                                                                                     |

`delete_trace` moves a trace to trash (soft-delete, recoverable). Use `recover_trace` to restore it.

Call `get_instructions` first in any new agent session for concise Markdown guidance. Use `cortex_usage` when a client needs structured JSON context. MCP tool discovery and each tool's schema remain the authoritative callable tool reference.

HTTP servers expose the full tool set at `/mcp` and optional role endpoints:

| Endpoint          | Tool set                                                                          |
| ----------------- | --------------------------------------------------------------------------------- |
| `/mcp`            | All tools, including future additions; existing clients remain compatible         |
| `/mcp/agent`      | Everyday memory retrieval, capture, editing, tagging, voting, and lifecycle tools |
| `/mcp/maintainer` | Agent tools plus tag cleanup and operational diagnostics                          |
| `/mcp/curator`    | Agent tools plus consolidation candidates and distilled-memory creation           |
| `/mcp/federation` | Cortex identity, event exchange, and usage-signal exchange                        |

All endpoints share the same cortex and usage tracking. Role endpoints enforce
explicit tool allowlists for both discovery and execution; they share the existing
authentication and are not separate authorization roles. Existing clients and
federation peers can keep using `/mcp`. See [MCP tool endpoints](docs/mcp-endpoints.md)
for exact tool sets and configuration.

`noema integrate <client> install --transport http --url ...` accepts these role
paths; `/mcp` is the full compatibility surface, not the only valid integrate URL.
For stdio, `--role agent|maintainer|curator|federation|full` sets
`NOEMA_MCP_TOOL_PROFILE` (default `full`, left unset).

For **stdio** servers, `NOEMA_MCP_TOOL_PROFILE` accepts `full` (the default),
`agent`, `maintainer`, `curator`, or `federation`. The existing bounded profiles
remain available: `continuity-read` exposes only `recall_context`, and
`continuity-capture` exposes only `get_instructions` and `create_traces`.
HTTP servers reject a restricted `NOEMA_MCP_TOOL_PROFILE` at startup; unset it
and choose a role URL instead. This prevents an existing restricted configuration
from silently widening access when `/mcp` becomes the full interface.

### stdio (Claude Desktop, Claude Code, any MCP client)

Generate a ready-to-use config snippet for the current machine and cortex:

```bash
noema serve --print-config
```

This prints a `.mcp.json` block with the correct binary path and cortex already filled in. Pipe it to a file to use it:

```bash
# Claude Code (project-level)
noema serve --print-config > .mcp.json

# Claude Desktop — merge the "noema" block into ~/Library/Application Support/Claude/claude_desktop_config.json
noema serve --print-config
```

The `--cortex` flag, `NOEMA_CORTEX` env, and config default are all respected, so `--print-config` always reflects the cortex you would actually use.

**Log destination.** In stdio mode, operational logs (watcher events, federation sync status, startup messages) are written to `$XDG_STATE_HOME/noema/<cortex>.log` — defaulting to `~/.local/state/noema/<cortex>.log` — so MCP clients that inherit the spawning terminal's stderr (Claude Code, Copilot, Zed, Cursor, Aider, etc.) don't dump logs into your active terminal. The single `[serve] logs -> <path>` line printed at startup tells you exactly where to `tail -f`. Override the destination with `--log-file <path>`, or force logs back to stderr with `--log-stderr` for interactive triage.

**Background work.** Federation polling, the file watcher, trash expiry, consolidation, and embedding maintenance run in one process per cortex. The lock file is `.noema-background.lock` in the cortex directory, so HTTP `noema serve` and stdio clients share it even when each process has its own runtime directory. The first process to start owns that work. Later processes still serve MCP and log `another process owns cortex background work; serving MCP only`. They do not take over while they are running. When the owner exits or crashes, the next process to start acquires the lock. Start the HTTP server first when it should own polling.

### Streamable HTTP (remote clients, GitHub Copilot, federation peers)

Noema speaks the **Streamable HTTP** transport from the [MCP 2025-03-26 spec](https://modelcontextprotocol.io/specification/2025-03-26/basic/transports#streamable-http) — a single endpoint at `/mcp` that handles JSON-RPC requests and optional SSE streaming on the same path. This is the transport native MCP clients (Zed, Claude Desktop's HTTP support, GitHub Copilot's MCP integration) speak today; the older two-endpoint legacy SSE transport has been removed.

```bash
# Local-only listener
noema serve --cortex my-cortex --transport http --host 127.0.0.1 --port 3000

# LAN-reachable listener (for federation peers)
noema serve --cortex my-cortex --transport http --host 10.0.0.5 --port 3000

# Always serve locally; add the home-LAN listener whenever that address exists
noema serve --cortex my-cortex --transport http --host 127.0.0.1 \
            --host-dynamic 192.168.1.42 --port 3000

# HTTPS
noema serve --cortex my-cortex --transport http --host 10.0.0.5 --port 3000 \
            --tls-cert /path/server.crt --tls-key /path/server.key
```

`--host` is **required** in HTTP mode and accepts an explicit IP address or hostname — `0.0.0.0`/`::` are rejected to avoid accidentally exposing a Cortex on every interface. A static hostname is resolved once at startup and every unique resolved address is bound, so `--host localhost` covers both IPv4 and IPv6 when the host resolver supplies both. `--host-dynamic` accepts an IP address or hostname and rechecks it every five seconds: it adds the listener when an address it resolves to belongs to the machine and removes it when it no longer does, while required `--host` listeners remain available. Listener addresses, dynamic listener names, and loopback names are also accepted in HTTP `Host` headers. Add repeatable `--allowed-host <hostname-or-authority>` values when clients use another DNS name for an existing listener; this expands Host-header validation without binding another socket. Pair `--tls-cert` with `--tls-key` to serve over HTTPS. The endpoint is `/mcp` (not configurable).

When `--print-config` is used with HTTP transport, the generated client URL uses the first `--host-dynamic` value when one is present; otherwise it uses the first `--host` value. This keeps a loopback listener available to local clients while producing a configuration that remote clients can dial on the conditional network.

#### Connecting from Zed

Add the running endpoint to Zed's `settings.json`:

```json
{
  "context_servers": {
    "noema-my-cortex": {
      "url": "https://10.0.0.5:3000/mcp"
    }
  }
}
```

Any MCP client that supports Streamable HTTP works the same way — point its `url` field at `<scheme>://<host>:<port>/mcp`.

### Shared-key authentication

The HTTP endpoint can be gated behind a shared bearer key so only clients that know the secret can reach it. This is the recommended posture for any non-local deployment — federation peers, remote IDE clients, multi-host clusters. The HTTP endpoint runs in **open mode** by default, so existing deployments keep working until you opt in. Stdio is unaffected (stdio implies local-process trust).

**Two ways to configure a key** (in priority order):

1. **`NOEMA_MCP_KEY` environment variable** — the simplest form. Ideal for `systemd` with an `EnvironmentFile=` drop-in.
2. **`access.shared_key_file` in `cortex.md`** — a path (absolute or relative to the cortex directory) pointing at a sidecar file that contains the key on its first non-empty line. The file **must** be mode `0600`; Noema refuses to load a file that's group- or world-readable. Useful when you want the key to travel with the cortex directory rather than with the service environment.

If both are set, the env var wins and the server logs a warning so operators notice the override.

**TLS is required.** Keyed mode refuses to start over plaintext HTTP — a bearer token sent without TLS is stolen by the first adversary on the network path. Pair `--tls-cert` with `--tls-key`, or run in open mode.

**TLS cert lifecycle.** Cert paths can be configured once in `cortex.md` so you don't re-type them on every restart:

```yaml
access:
  shared_key_file: .access.secret
  tls_cert_path: /path/server.crt
  tls_key_path: /path/server.key
```

CLI flags still win when both are present. With paths configured, `noema serve` parses the leaf cert at startup and:

- **Refuses to start on an expired or not-yet-valid cert.** Clients reject it anyway — better to fail loud than serve a cert nothing will accept. Pass `--insecure-allow-expired` to bypass briefly for in-place rotation; the override logs a loud warning.
- **Warns at startup if the cert expires within 7 days.**
- **Runs a background cert monitor** that re-checks every hour while serving and logs a `[cert-monitor]` line as the cert crosses 90 / 30 / 7 / expired bands. Lines fire on band transitions only, not every hour.

`noema verify cortex` reads the same manifest fields, so you can audit cert health without restarting the server.

**Sidecar-file example:**

```markdown
<!-- cortex.md -->

---

name: my-cortex
purpose: Primary memory
owner: example-user
created: 2026-03-29
version: 2
access:
shared_key_file: .access.secret
---
```

```bash
openssl rand -base64 32 > /path/to/my-cortex/.access.secret
chmod 600 /path/to/my-cortex/.access.secret

noema serve --cortex my-cortex --transport http --host 10.0.0.5 \
            --tls-cert /path/server.crt --tls-key /path/server.key
```

On startup the server logs the active posture:

```
[serve] access=keyed source=file fingerprint=SHA256:8e:76:62:80:f0:85:9c:05:...
```

**Verifying a pairing.** The fingerprint is a non-secret SHA-256 of the key, safe to say aloud over an out-of-band channel. Every host in a federation ring should produce the **same** fingerprint:

```bash
noema federation key fingerprint
```

If two hosts report different fingerprints, they have different keys and will 401 each other on federation sync. If a host reports `access=open` while its peers are keyed, it will be fully isolated.

MCP clients talking to a keyed endpoint must send `Authorization: Bearer <key>`. The `.mcp.json` snippet emitted by `noema serve --print-config` already uses `"Bearer ${NOEMA_MCP_KEY}"` — clients that support env interpolation (Claude Code) resolve it at runtime; clients that don't will produce a searchable 401.

### Running as a persistent service

For ad-hoc use, backgrounding with `nohup` works fine:

```bash
nohup noema serve --cortex mycortex --transport http --host 127.0.0.1 \
  > ~/noema.log 2>&1 &
disown
```

For a real federation host you probably want a process supervisor — restart on crash, start at boot, logs aggregated. This is particularly useful on a roaming or DHCP-dependent machine: keep a stable loopback listener for local clients, then use `--host-dynamic` to expose the same server to federation only while its designated LAN address is assigned. Noema can print a ready-to-install unit/plist that mirrors the serve command you've already validated:

**Linux (systemd)**

```bash
noema serve --cortex mycortex --transport http --host 192.168.1.10 --print-systemd-unit | sudo tee /etc/systemd/system/noema-mycortex.service
sudo systemctl daemon-reload
sudo systemctl enable --now noema-mycortex
sudo journalctl -u noema-mycortex -f
```

For a machine that is not always on that LAN, retain local access and make the LAN listener conditional:

```bash
noema serve --cortex mycortex --transport http --host 127.0.0.1 \
  --host-dynamic 192.168.1.42 --port 3000 --print-systemd-unit \
  | sudo tee /etc/systemd/system/noema-mycortex.service
```

**macOS (launchd)**

```bash
noema serve --cortex mycortex --transport http --host 127.0.0.1 --print-launchd-plist > ~/Library/LaunchAgents/com.fail-safe.noema.mycortex.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.fail-safe.noema.mycortex.plist
tail -f ~/Library/Logs/noema-mycortex.log
```

The same pattern works for a LaunchAgent:

```bash
noema serve --cortex mycortex --transport http --host 127.0.0.1 \
  --host-dynamic 192.168.1.42 --port 3000 \
  --print-launchd-plist > ~/Library/LaunchAgents/com.fail-safe.noema.mycortex.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.fail-safe.noema.mycortex.plist
```

For launchd output, `--host localhost` is normalized to explicit `--host 127.0.0.1 --host ::1` arguments. This keeps the supervised listener set deterministic even if resolver ordering changes between launches.

Both flags require `--transport http` (stdio has no endpoint to supervise) and an explicit `--cortex` (the unit/plist pins exactly one cortex — NOEMA_CORTEX and the config default aren't carried into the service environment). `--host-dynamic` never replaces `--host`: at least one required listener is still needed, and the optional listener disappears if its address is no longer local. All the usual HTTP flag invariants (`--host` not `0.0.0.0`, TLS pair symmetry) are validated at preview time, so you catch misconfigurations before installing.

The emitted unit filename convention is `noema-<cortex>.service` / `com.fail-safe.noema.<cortex>.plist`, so running multiple cortexes on one host never collides.

**Keyed mode under a supervisor.** When `NOEMA_MCP_KEY` gates the endpoint, the unit/plist needs a way to reach the secret without embedding it in a world-readable file. The emitted templates don't inline keys — they leave you a seam:

- **systemd** — the unit already contains `EnvironmentFile=-%h/.config/noema/<cortex>.env` (the leading `-` makes the file optional, so open-mode installs keep working). Create the env file with `NOEMA_MCP_KEY=...`, mode `0600`, owned by the user the unit runs as, and `systemctl restart` picks it up.
- **launchd** — the plist includes an `EnvironmentVariables` dict with a commented `NOEMA_MCP_KEY` placeholder. Uncomment and fill it in, or prefer the `access.shared_key_file` sidecar path inside `cortex.md` so the secret travels with the cortex directory instead of the plist.

Either way you still need `--tls-cert`/`--tls-key` on the serve command that generated the template — the preview flag validates the TLS-for-keyed-mode rule before emitting, so you catch the footgun at install time. See [Shared-key authentication](#shared-key-authentication) above for the full rollout story.

### External edits as first-class mutations

Whenever `noema serve` is running on a cortex (under **either** `--transport stdio` or `--transport http`), a background watcher observes the `traces/`, `archive/traces/`, and `trash/traces/` directories and turns external filesystem changes into real mutation events. Edit a trace in Obsidian, drop a new `.md` into `traces/`, drag a file to the archive directory in Finder, or `rm` one from the terminal — Noema ingests the change, writes an event to the log, and (under HTTP) propagates it to federation peers. Deletes are restored to `trash/traces/` from the last event snapshot so `noema recover` still works.

```yaml
# cortex.md frontmatter fragment
watch:
  enabled: true # default; set false to opt out
  debounce_ms: 300 # default; collapse editor save bursts
```

Loopback is prevented by content hash comparison: when the watcher sees a write, it hashes the body and compares to the DB's `content_hash` — matches are skipped, so Noema's own writes don't trigger duplicate events. Source-locked foreign traces are refused on external edit and logged (the watcher will not silently circumvent a publisher's authority). Malformed drop-in files (missing frontmatter, invalid id) are skipped with a warning.

The watcher runs under both transports because stdio sessions are not always the only mutator — the user may be editing in Obsidian while Claude Code holds a stdio connection, iCloud may deliver deltas from another device, or another noema process may be writing over HTTP on the same cortex. Federation propagation still only happens under `--transport http` (peers need a network endpoint), but external-edit events land in the local log and flow outward the next time an HTTP serve is running. Without any running `serve` process, external edits sit on disk safely, but stay invisible to the DB until `noema sync` (which, by design, emits no events — federation peers won't see those edits).

---

## Semantic search (optional)

Lexical FTS5 search is always on. An **opt-in semantic layer** adds embedding-based ranking — useful when a query matches by _concept_ rather than shared words (e.g. "how do we authenticate agents" surfacing a trace titled "bearer-key posture for the MCP endpoint"). It stays true to Noema's lightweight, local-first posture: embeddings are stored as a SQLite `BLOB` and cosine similarity is computed in-process — no vector extension or external vector database. Embeddings are a **local index** (never federated), like the FTS5 index.

Enable it with a `search:` block in `cortex.md`:

```yaml
search:
  semantic_enabled: true
  embedding_model: nomic-embed-text # required — no default
  embedding_endpoint:
    http://localhost:11434/v1 # OpenAI-compatible /embeddings;
    # inherits consolidation.local_llm_endpoint if unset
  # default_mode: hybrid    # lexical | semantic | hybrid (default lexical)
  # hybrid_weight: 0.5      # vector weight in hybrid fusion (0..1)
  # max_chars: 32000        # character ceiling for title + body; not a token limit
  # max_tokens: 2048        # optional exact token budget, including special tokens
  # tokenizer_path: /tokenize # optional same-server llama.cpp-compatible tokenizer path
```

Embedding and tokenization requests require **HTTPS whenever credentials are
sent**. This includes a nonempty API key resolved from `search.api_key_env`
(or the inherited `consolidation.api_key_env`) and credentials in the endpoint
URL. There is no localhost or loopback exception: authenticated local providers
must use TLS, or remove their credentials to keep using HTTP. Credential-free
HTTP endpoints, such as the example above, remain supported. Missing or empty
API-key environment variables do not add an Authorization header. Embedding
status/backfill diagnostics do not print configured endpoint URLs, and request
errors omit URLs to keep endpoint credentials and query values out of output.
Both request types refuse redirects; configure the final provider endpoint directly.

Then build the index and search:

```sh
noema embeddings backfill            # embed existing traces (idempotent)
noema embeddings status              # coverage: embedded / stale / missing
noema search "concept query" --semantic
noema search "concept query" --hybrid   # fuse FTS5 + embeddings (reciprocal rank fusion)
noema similar <id> --semantic
```

Over MCP, `search_traces` and `find_similar_traces` take a `mode` arg (`lexical` | `semantic` | `hybrid`). If semantic search isn't configured or the embedding endpoint is unreachable, both **degrade to lexical results with a note** rather than erroring. Under `noema serve`, a background maintainer re-embeds new and edited traces on an interval, so the index stays fresh without a manual backfill.

`max_tokens` defaults to `0` (no proactive tokenization). When configured, Noema
counts the complete embedding input with the serving model's tokenizer and trims
a Unicode-safe prefix to fit. The tokenizer must implement llama.cpp's
`POST /tokenize` contract, including `add_special: true`. By default Noema derives
that path from the embedding endpoint, removing a trailing `/v1`; a custom
`tokenizer_path` stays on the same server. Character counts are never treated as
token counts. Unsupported tokenization with an explicit budget is a configuration
error, not an excuse to send unchecked input.

Recognized context-size and physical-batch-size rejections split a failed batch
to isolate the oversized trace while saving successful neighbors. An isolated
oversized input uses the server tokenizer to fit the reported context limit;
when the server omits a usable limit, recovery halves the measured token budget
with at most eight embedding retries. This changes only the derived embedding
input, never the stored trace. Providers without compatible tokenization leave
that trace unembedded and report the reason. Unrecognized errors, authentication
failures, and outages stop the pass; they are not treated as oversized traces.
Provider error bodies are not printed.

Unrecoverable size failures have a one-hour cooldown. Backfill applies that
cooldown **before** `--limit`, allowing later traces to progress. A trace edit,
model change, or preparation-policy change makes it eligible immediately;
`--force` bypasses cooldown and rebuilds all selected embeddings. The CLI reports
individual failures and exits unsuccessfully when failures or active deferrals
remain, even though successful embeddings have been saved.

`embeddings status` reports truncated current embeddings and active deferrals.
Each vector records its input hash, measured token count when available, title,
and preparation policy. Changes to the endpoint, character/token budget, or
tokenizer path mark existing vectors stale. Vectors created before this metadata
was introduced also become stale and are rebuilt by the next backfill. If the
model artifact or server limits change behind the same endpoint/model name, use
`--force` to regenerate previously truncated vectors. A truncated vector covers
only the retained prefix; later sections remain in the original trace and lexical
index, but have no separate semantic vectors.

---

## Federation

A Cortex can sync with peer Cortexes over Streamable HTTP: every mutation is recorded in an immutable event log, peers pull each other's events, and concurrent edits surface as **divergence traces** instead of silently overwriting. Federation is fully opt-in — a Cortex with no `federation` block in `cortex.md` runs exactly as before.

### Configure peers in `cortex.md`

```markdown
<!-- cortex.md -->

---

name: alpha
purpose: Primary research cortex
owner: example-user
created: 2026-03-29
version: 2
federation:
interval: 30s
peers: - name: beta
endpoint: http://192.168.1.10:3000 - name: gamma
endpoint: https://192.168.1.11:3000
ca: /etc/noema/beta-ca.pem # optional, for self-signed TLS
---
```

Or add a peer from the CLI:

```bash
noema federation add-peer beta http://192.168.1.10:3000
```

### Federation modes

The `federation.mode` field controls how a Cortex participates in the ring:

| Mode             | Syncer runs? | `sync_events` serves? | HTTP write tools? |
| ---------------- | ------------ | --------------------- | ----------------- |
| `sync` (default) | Yes          | Yes                   | Yes               |
| `publish`        | No           | Yes                   | Blocked           |
| `subscribe`      | Yes          | Blocked               | Yes               |

**Publish mode** is for source-of-truth cortexes: a company knowledgebase, a curated dataset, a reference corpus. Content is managed locally via stdio; remote peers pull events via `sync_events` but cannot write back. **Subscribe mode** is the complement: pull everything, share nothing.

```yaml
# cortex.md frontmatter fragment
federation:
  mode: publish
  interval: 30s
  peers:
    - name: consumer-1
      endpoint: https://consumer-1.example:3000
    - name: consumer-2
      endpoint: https://consumer-2.example:3000
      mode: paused # temporarily skip this peer
```

Individual peers can be paused without affecting the rest of the ring:

```bash
noema federation pause-peer consumer-2   # skip until resumed
noema federation resume-peer consumer-2  # re-enable
noema federation set-mode subscribe      # switch cortex mode
```

Changes take effect on the next `noema serve` restart.

### Consolidation coordination in a federation

When multiple peers have `consolidation.enabled`, `consolidation.llm_enabled`, and a reachable `local_llm_endpoint`, only one peer runs each consolidation cycle — without any additional configuration. Each peer advertises a random rank (1..99) on the `cortex_identity` heartbeat and refreshes it every 15 minutes. The highest-ranked eligible peer wins (cortex ID breaks ties), runs the pass, and emits `consolidation_success`/`fail` events that replicate through the standard event log. A rank has to be at least one quiet period old (twice the federation interval) and no older than that quiet period plus 30 minutes. Older ranks are ignored, so a peer that stops refreshing — a paused peer, or a machine that slept — cannot keep winning. Subscribe-mode cortexes, cortexes with consolidation disabled, and cortexes with no cron, idle, or threshold trigger advertise rank 0 and cannot win. `federation_status` shows each peer's current rank.

The cron day is remembered only in the running `noema serve` process. A start after the scheduled time still runs that day's pass, and a later restart the same day catches up again.

### Mid → long graduation

The three-tier model (short → mid → long) completes with an automatic mid→long promoter. Alongside the short→mid heuristic pass, the scheduler evaluates every mid-tier trace older than 14 days against a simple AND-gate — minimum combined read count (default 3, summing deliberate `get_trace` reads with top-N `search_traces` / `find_similar_traces` hits), optional "unmodified since creation" stability requirement, and no active downvotes. Traces clearing every threshold graduate to long and are locked by the DB-level immutability trigger. Thresholds live under `consolidation.graduation` in cortex.md:

```yaml
consolidation:
  enabled: true
  llm_enabled: true
  auto_distillation_enabled: true # run LLM distillation on every trigger
  local_llm_endpoint: http://localhost:11434/v1
  model_name: llama3.1:70b
  window_hours: 6
  graduation:
    enabled: true
    min_age_days: 14
    min_read_count: 3
    require_unmodified: true
```

Explicit curation is always available: `noema memory promote <id>` advances a trace one tier (short→mid or mid→long), and `noema memory demote <id>` steps mid→short. Long-term demotion goes through `noema memory purge` because undoing a base truth deserves the same ceremony as destroying it. Tags remain mutable retrieval metadata on every tier; retagging a long-term trace does not change its body, identity fields, content hash, or `updated` timestamp.

If `noema sync` reports that a long-tier file has drifted from its immutable
database/event history, preview the exact differences before repairing it:

```bash
noema memory reconcile <id>
noema memory reconcile <id> --apply       # prompts for confirmation
noema memory reconcile <id> --apply --yes # non-interactive
```

Reconciliation restores the canonical content-bearing event snapshot without
changing the long-tier row. Before replacement, Noema retains the exact drifted
bytes under the private `db/reconciliations/` directory and records an audited
long-term divergence resolution. Substantive revisions should remain separate
traces linked through `derived_from`; reconciliation is not an edit bypass.

### Automatic LLM distillation

By default, `consolidation.llm_enabled: true` wires up the `noema consolidate` CLI but leaves the in-process agent on cheap heuristic-only work — you'd run the CLI from a separate system cron to get clusters distilled. Set `auto_distillation_enabled: true` to fold the LLM pipeline into every scheduled trigger instead, so each cron/idle/threshold fire runs **distillation → heuristic → graduation** in sequence on the elected peer.

Requires `llm_enabled`, `local_llm_endpoint`, and `model_name` to all be set — Noema refuses to start otherwise. If the LLM endpoint is unreachable at trigger time, distillation is logged and skipped; the chained heuristic + graduation passes still run so an offline LLM doesn't block cheap maintenance.

### Content hashing and source-locking

Every trace carries a `content_hash` (SHA-256 of the body, recomputed on every write). This enables integrity verification and federation sync optimization.

Publishers can mark traces as **source-locked** — immutable on the consumer side:

```yaml
---
id: 20260329-api-rate-limits
title: API Rate Limits
type: fact
origin: company-kb
source_hash: sha256:a3f2b8c...
source_locked: true
---
```

Source-locked traces refuse `update`, `delete`, and `remove` operations when the local cortex is not the origin. `archive`/`unarchive` remain allowed (non-destructive). Use `--force` on CLI commands to override in emergencies.

```bash
noema verify traces           # check trace content hashes against frontmatter
noema verify traces --backfill # populate content_hash for old traces
noema verify cortex           # validate manifest, config, db, access, federation
noema verify drift            # check federated traces against source hashes
noema edit <id> --force       # override source-lock
```

Locally, source-locking is enforced by refusing foreign-origin mutations. Across a federation, that guarantee is only as strong as the events that carry it — which is what **event signing** (below) protects.

### Federation event signing

Content hashing proves a body matches its hash; it does not prove _who_ wrote the event. On a shared-key federation, any peer holding the key could otherwise forge events under another cortex's identity, overwrite source-locked traces, or rewrite `source_hash` so drift checks still pass. Event signing closes that gap by authenticating the originating cortex with an Ed25519 signature.

```bash
noema keygen                  # generate this cortex's Ed25519 signing key
noema keygen --force          # rotate the key (peers must re-pin)
```

Once a cortex has a key, it signs every event it emits. Peers learn its public key through the `cortex_identity` handshake and pin it per cortex id (trust-on-first-use); a later key change is refused until you run `noema federation reset-peer`. Verification of _incoming_ events is staged so a mixed-version ring never hard-partitions, controlled by `federation.verify` in `cortex.md`:

| `federation.verify` | Behavior on a bad/unsigned event                                            |
| ------------------- | --------------------------------------------------------------------------- |
| `off` (default)     | accept — no change for cortexes that haven't enabled signing                |
| `warn`              | accept, but log every unsigned/forged/unverifiable event                    |
| `enforce`           | reject — only correctly-signed events from their owning cortex are replayed |

> **Signing only protects you under `enforce`.** Generating a key and signing emitted events changes nothing about what a cortex _accepts_: in the default `off` mode no signature is checked, and `warn` logs problems but still applies the event. Until every cortex you trust is set to `verify: enforce`, the forgery and source-lock-bypass risks above remain fully open — `off`/`warn` are a rollout on-ramp, not protection. Move to `enforce` once you have confirmed the peers it talks to are signing.

Under `enforce`, source-lock enforcement extends to replay: a locked trace can only be mutated by the cortex that owns it.

Trust-on-first-use has a first-contact window. For a high-assurance peer you can skip it by hard-pinning the peer's key out-of-band — add `pubkey: ed25519:<base64>` to that peer's entry under `federation.peers` in `cortex.md`. The peer must then advertise exactly that key at the handshake or the sync is refused (overriding TOFU); to rotate, edit the pinned value.

**Rotating a key.** `noema keygen --force` retires the old key and signs future events with the new one. Peers that pinned the old key refuse the rotated cortex until they re-pin. For a peer that was already caught up, recover with `noema federation reset-peer <name> --key-rotated`: it drops only the pinned key (re-pinned on the next handshake) while keeping the cursor, so the peer pulls only post-rotation events. **Limitation under `enforce`:** a _from-scratch_ resync of a rotated cortex — a brand-new peer, or a full `reset-peer` — cannot replay that cortex's **pre-rotation** events, because they were signed with the now-retired key and there is no key history. The peer pins the new key and rejects the older events. Rotate only when forfeiting verifiable replay of pre-rotation history to peers that resync from zero is acceptable; existing caught-up peers recovered with `--key-rotated` are unaffected.

### Authentication

Federation peers share a single bearer key — the same `NOEMA_MCP_KEY` / `access.shared_key_file` described in [Shared-key authentication](#shared-key-authentication) above. When the syncer polls a peer's `sync_events` tool, it automatically attaches `Authorization: Bearer <key>` from the local host's active key; nothing peer-specific lives in `cortex.md`. This means:

- Every host in a federation ring must produce the **same** fingerprint. Verify on each box with `noema federation key fingerprint` and compare out-of-band.
- If one host rotates its key without the others, the rotated host will 401 its peers on the next sync tick. Federation status on both sides reports the failure, and the syncer falls back to exponential backoff (`2m → 4m → 8m`) until the mismatch is resolved.
- A host running in open mode while its peers are keyed — or vice versa — is effectively isolated: keyed peers reject its unauthenticated requests, and it rejects theirs. Mixed-mode rings aren't supported; roll the whole ring in one window.

Because the bearer key is required for every MCP call on a keyed endpoint, the same key also gates any human or tooling that wants to call `federation_status`, `sync_events`, or any other MCP tool over HTTP — there is no federation-only carve-out.

### How sync works

When `noema serve --transport http` starts and `cortex.md` has peers, a background syncer polls each peer's `sync_events` MCP tool (over the `/mcp` Streamable HTTP endpoint) on the configured `interval` (default 30s). New events are replayed locally — files are written, the DB is updated, and the event is stored in the local log with its original ID and origin (no event amplification).

Every event carries a **vector clock** snapshot. Each Cortex tracks one counter per peer it has heard from; on every local mutation it bumps its own counter, and on every replayed remote event it merges the remote clock into its own.

### Divergence traces

When two peers update the same trace concurrently (their vector clocks neither dominate nor are dominated), neither edit overwrites the other. The cortex that holds the applied version records a **divergence trace** with `type: divergence`, tags `[divergence, needs-resolution]`, and `derived_from: [<original-id>]`. Its body lists every conflicting version under `### Version from <origin>` headers, deterministically rendered (origins sorted by name) so every replica produces identical content. A cortex catching up on history replays that note from the log instead of writing another one. A later conflict on the same trace the same day keeps the same body format and adds a stable id suffix, so the second note cannot collide with the first.

Find unresolved divergences:

```bash
noema list --type divergence
noema federation status     # also shows the count
```

Resolve a divergence by picking a side or supplying a custom merge:

```bash
noema resolve <divergence-id> --accept beta
noema resolve <divergence-id> --custom "merged body content"
```

Either form updates the original trace, federates the resolution, and trashes the divergence trace. The MCP equivalent is the `resolve_divergence` tool.

### Audit trail and recovery

Every create / update / archive / unarchive / trash / recover / purge is recorded as an event with a ULID, timestamp, origin, and JSON snapshot. Inspect from the CLI:

```bash
noema events 20260329-why-we-chose-local-storage  # full history for one trace
noema events --limit 50                   # recent events across all traces
noema events --since 01JQXYZ...           # cursor-based pagination
```

If a trace file is lost from disk but its event log survives, `noema sync --recover` rebuilds the file from the most recent `create`/`update` event snapshot.

---

## Data Model

Traces are plain markdown files with YAML frontmatter. The markdown file is the source of truth; the SQLite database is a derived index that enables fast filtering and full-text search.

```markdown
---
id: 20260329-why-we-chose-local-storage
title: Why we chose local storage
type: decision
author: research-agent-1
tags: [storage, architecture]
derived_from: [20260328-language-candidates]
origin: research-cortex
created: 2026-03-29T14:23:00Z
updated: 2026-03-29T14:23:00Z
---

Plain markdown remains the source of truth, while local SQLite provides fast
indexing and search without putting memory data in a cloud service.
```

`derived_from` records which traces informed this one (used by `trace_lineage` to build a knowledge graph). `origin` is the name of the Cortex that created the trace — set automatically and used by federation to attribute remote traces. Both fields are optional; existing traces without them parse unchanged.

**Trace IDs and titles.** The ID is `YYYYMMDD-<slug>` — today's date prepended to a slugified title. The slug portion is capped at 100 characters (longer titles are silently truncated); aim for titles under 80 characters for scannability. Don't include the date in the title — `noema` prepends today's date automatically, and leading `YYYYMMDD-` / `YYYY-MM-DD-` prefixes in the title are stripped to prevent doubled-date IDs. Mid-title date fragments aren't stripped, so put date context in a tag (`tags: [event-2026-04-02]`) or the body instead of the title.

Titles and bodies retain their original Unicode text. IDs use lowercase ASCII letters, digits, and hyphens; other characters act as separators. If no slug remains, the ID uses `trace-` followed by a deterministic 16-digit SHA-256-derived hex suffix. Cyrillic, CJK, and emoji-only titles therefore work without changing the filename format or renaming existing traces.

**Tag conventions.** The cortex accepts any string as a tag — the constraints here are about what *renders correctly in Obsidian's tag panel* if a user is authoring through Obsidian (a common but optional surface). Non-Obsidian authoring (CLI, MCP, TUI, agent integrations) is unaffected.

- **Tags must contain at least one letter.** A pure-numeric tag like `2026` or `42` is stored, indexed, and searchable via `search_traces` / FTS5, but Obsidian silently drops it from the tag panel. Use `y2026`, `2026q1`, or `event-2026-04-02` instead.
- **Avoid dots inside a tag.** Obsidian interprets `release.candidate` as a nested tag tree (`release` / `candidate`), which is rarely the intent for a flat tag. Use hyphens: `release-candidate`.
- **No spaces.** Use hyphens or underscores: `network-troubleshooting`, not `network troubleshooting`.
- **Prefer lowercase.** Lowercase kebab-case keeps exact matching and cross-tool display predictable: `mcp-server`, not `MCP-Server`.

The Obsidian plugin's "New trace" command surfaces these as inline warnings as you type — non-blocking hints, not validation errors. The cortex still accepts the tag.

Use `noema tags doctor` to audit these conventions. `doctor --fix` only applies
deterministic repairs such as lowercasing and replacing spaces or periods with
hyphens; numeric-only tags remain report-only because Noema cannot infer the
intended replacement. Bulk rename and delete commands show a preflight plan and
prompt with `y/N` by default. Pass `--dry-run` to stop after the plan or
`--yes`/`-y` for non-interactive execution. `--ignore-case`/`-i` uses ASCII
case-insensitive matching and reports every spelling that will converge.

**Cortex layout on disk:**

```
my-cortex/
  AGENTS.md           ← agent guide (generated by noema init, see below)
  cortex.md           ← manifest: YAML frontmatter + optional prose body
  traces/             ← active Traces
  archive/
    traces/           ← archived Traces (hidden by default, fully reversible)
  trash/
    traces/           ← soft-deleted Traces (auto-purged after 30 days by default)
  db/
    noema.db          ← SQLite index (metadata, tags, FTS5)
```

The `author` field is free-form — a human username, an agent name, or omitted. Multi-agent systems use it to track which peer wrote a given Trace.

---

## Agent Access

Noema supports three access patterns, depending on what tooling an agent has available:

### MCP (preferred)

Connect via `noema serve` and use the MCP tools. Call `get_instructions` at the start of an agent session for concise Markdown guidance; call `cortex_usage` for structured JSON context such as Cortex identity, trace semantics, startup preference retrieval, and runtime posture. Use MCP tool discovery for the full callable tool reference. Changes are indexed immediately; no manual sync needed.

### `noema` binary

Use the CLI commands directly. `noema sync` re-indexes any files written directly to disk by other agents or humans.

### Filesystem only (no binary, no MCP)

Read and write markdown files directly. `AGENTS.md` at the Cortex root (generated by `noema init` — this is the [agents.md](https://agents.md/) convention picked up by Codex, Cursor, Aider, Zed, Copilot, and most other coding-agent tooling) explains the file format, directory layout, Trace types, and naming conventions for agents that arrive with only file access. After making changes, run `noema sync` when the binary next becomes available to reconcile the database.

---

Each agent identifies itself via the `author` field when creating Traces. Filter by `author` to read only a specific agent's prior work. Because Traces are plain markdown files, a human can inspect, edit, or audit the Cortex at any time without any special tooling.

---

## Hermes Integration

Noema ships a [Hermes](https://hermes-agent.nousresearch.com/) memory provider plugin in `plugins/hermes/`. It implements the Hermes `MemoryProvider` ABC so any Hermes agent can use a Noema Cortex as its memory backend — structured traces with types, tags, lineage, and full-text search, all through the standard Hermes lifecycle hooks.

**Quick setup:**

```bash
# Install the runtime files embedded in this Noema binary
noema plugin hermes install --hermes-home <hermes-install>

# Configure
hermes memory setup    # select "noema", provide your cortex name
```

The install is local and network-free. It creates only the `noema` plugin
directory, skips matching files, and refuses to replace changed managed files
unless you pass `--force`. Check an installation without changing it with
`noema plugin hermes status --check --hermes-home <hermes-install>`.

For manual or offline installation, download
`noema-hermes-plugin.tar.gz` from the matching Noema release and extract it
into `<hermes-install>/plugins/memory/noema/`.

The plugin exposes six tools to the agent (`noema_search`, `noema_remember`, `noema_recall`, `noema_list`, `noema_update`, `noema_lineage`), manages a session log trace across turns, creates a summary trace at session end, and mirrors Hermes built-in memory writes as Noema traces.

By default the plugin spawns `noema serve --transport stdio` as a subprocess — no network config needed. For remote cortexes or multi-agent setups, set `transport=http` to connect to an already-running HTTP endpoint.

See [`plugins/hermes/README.md`](plugins/hermes/README.md) for full configuration and usage details.

---

## License

MIT — see [LICENSE](LICENSE).
