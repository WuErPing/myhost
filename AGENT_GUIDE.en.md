# Usage (for Agents)

A memory-efficient Rust application for managing SwitchHosts profiles. Run a one-shot command and exit, or start a local HTTP server and switch, edit, and preview in the browser. The web UI is embedded in the binary — no Node.js, Electron, or external static assets required.

## Architecture

```mermaid
flowchart TD
    subgraph entry[Entry layer]
        CLI[CLI subcommands<br/>main.rs]
        UI[Embedded web UI<br/>web/]
    end

    subgraph server_layer[Server layer · serve only]
        SRV[HTTP server 127.0.0.1<br/>server.rs · token auth]
        MEM[memory.rs · RSS reporting]
        MACOS[macos.rs · privilege prompts]
    end

    APP[Business layer · app.rs<br/>action / preview / refresh]

    subgraph data[Data layer]
        STORE[(store.rs<br/>v4 / v5 Store)]
        MODEL[model.rs<br/>Node tree · toggle propagation]
    end

    subgraph persist[Persistence layer]
        HOSTS[hosts.rs<br/>render · append/overwrite · dedup]
        FILES[files.rs<br/>locks · atomic writes · snapshots]
        CONF[(~/.SwitchHosts config)]
        SYS[(target hosts file)]
    end

    CLI --> APP
    UI --> SRV --> APP
    MEM -.-> SRV
    MACOS -.-> SRV
    APP --> STORE
    STORE --> MODEL
    APP --> HOSTS
    HOSTS --> FILES
    FILES --> CONF
    FILES --> SYS
```

All write paths share the same chain: select a profile → aggregate content → render hosts → validate under the lock, then atomic write, saving a snapshot before rewriting for `restore`.

## Using on macOS

Rust 1.89 or later is required. Start with a read-only check.

```sh
cargo build --release --locked
./target/release/myhost list
./target/release/myhost preview
```

It reads `~/.SwitchHosts` by default. **Quit SwitchHosts before real use** to avoid two programs alternately overwriting the same set of profiles. Export a profile backup before the first switch.

```sh
./target/release/myhost export "$HOME/swh-backup-$(date +%Y%m%d-%H%M%S).json"
./target/release/myhost --sudo serve --open
```

The server only listens on `127.0.0.1`, default port `50761`. On a port conflict, use `--port 50762`, or `--port 0` to pick one automatically. Startup prints a link with the access token — do not share it. The server keeps running after you close the page; stop it with Ctrl+C in the terminal.

- Starting the server alone does not rewrite hosts. Toggles apply immediately. After editing a local profile, press ⌘/Ctrl+S to save; when the content affects the current selection, hosts is updated in sync. Click "Preview" to see the full file a saved profile would produce.
- With `--sudo serve`, macOS shows a system authorization prompt when `/etc/hosts` needs rewriting. **Confirm or cancel in the system dialog.** Requests time out after 60 seconds; a timeout or cancel does not commit the toggle. No password is entered in the browser. One-shot CLI operations and the Linux server still authorize via terminal sudo. The server always runs as the current user — never run `sudo myhost serve`.
- The web UI offers profile search, folders, groups, subscription refresh, line numbers, syntax highlighting, ⌘/Ctrl+F find-and-replace, ⌘/Ctrl+/ comment toggle, and backup export. New profiles are off by default. After adding a new remote subscription, click "Refresh" first.
- The bottom-right of the admin page shows the current resident memory (RSS, in MiB) of the myhost service process, excluding the browser and download subprocesses. It refreshes every 5 seconds while the page is visible and pauses in the background. Hover to see the process ID; it shows "—" when unreadable.
- Add `serve --auto-refresh` for automatic refreshes. When enabled, due subscriptions are checked at startup and every 15 seconds afterward, including disabled subscriptions. Subscriptions with a 0 refresh interval can only be refreshed manually.

### Try it first with isolated data

These commands only touch an example profile and a hosts copy in a temporary directory. Using `--hosts` alone only changes the write target; toggle state still saves to the config pointed to by `--config`.

```sh
demo="$(mktemp -d)"
cp examples/swh_data.json "$demo/profiles.json"
cp /etc/hosts "$demo/hosts"
./target/release/myhost --config "$demo/profiles.json" --hosts "$demo/hosts" serve --port 0 --open
```

You can also try your own profiles with `./target/release/myhost export "$HOME/swh-backup-$(date +%Y%m%d-%H%M%S).json"` instead of copying the example. Export never overwrites an existing file.

## Command line

Select profiles by full ID or unique title; use IDs on duplicates. The following uses the temporary directory above.

```sh
myhost_demo() {
  ./target/release/myhost -c "$demo/profiles.json" --hosts "$demo/hosts" "$@"
}

myhost_demo list --json
myhost_demo show dev
myhost_demo --dry-run only staging
myhost_demo enable test
myhost_demo disable test
myhost_demo toggle dev
myhost_demo only bundle
myhost_demo add "Proxy test" --content '127.0.0.1 proxy.example.test'
printf '%s\n' '::1 proxy.example.test' | myhost_demo set "Proxy test" -
myhost_demo rename "Proxy test" "Local proxy"
myhost_demo add "My group" --kind group --include dev,api
myhost_demo add "Experiment" --kind folder
myhost_demo add "Subscription" --kind remote --url https://example.org/hosts --interval 3600
myhost_demo preview
myhost_demo apply
myhost_demo history
```

- `init file.json` creates an empty v4 backup. Pass the file to `--config` to manage the profiles in it directly; write operations update the file.
- `add --parent folder-ID` creates inside the given folder. Use `refresh profile` to pull remote text; `set profile file-path` updates local text.
- `remove profile` moves it to the config's recycle bin. Non-empty folders and profiles referenced by groups must first drop their dependencies. To recover deleted entries, use SwitchHosts' recycle bin or the original backup.
- `--mode append` keeps existing system entries and uses the SwitchHosts managed zone. In old files with only a START marker, everything from that line to the end of the file counts as the original managed zone. New writes use both START and END and preserve entries after END. If an old START is followed by manually appended content, verify in Preview first.
- `--mode overwrite` replaces the **entire target file**. The program refuses to overwrite with empty content. Without an explicit mode, the directory preference applies; the default is append. With `--dedup` or `remove_duplicate_records` in the original config, dedup keeps the first record per domain, split by IPv4 / IPv6.
- `--dry-run` rehearses toggles or edits without saving config. Rehearsing `refresh` still accesses the subscription URL.

## Data compatibility

| Input | Supported scope |
| --- | --- |
| SwitchHosts 4.x directory | `data/list/tree.json`, `data/collection/hosts/ids.json`, `data/collection/hosts/data/*.json`, `config/dict/cfg.json` |
| v4 backup | `version`, `data.list.tree`, `data.collection.hosts.data`, records keyed by `id`, with PotDB's `_id` distinguished |
| v5 directory | `manifest.json`, `entries/<id>.hosts`, `internal/config.json`, and nested `source`, `group`, `folder` fields |
| v5 backup | `switchhosts-backup` `manifest.root` and `entries`, compatible with flat and nested node fields |
| Legacy data | v3-style `list`, `where`, inline `content`, and JSON arrays with inline content. Pure arrays have no recycle bin |

Local, HTTP(S) remote, group, folder, single- and multi-select are supported. `choice_mode`, `folder_mode`, and `multi_chose_folder_switch_all` are read. v4 groups include member-name comments; v5 groups merge in first-reference order. System record ID 0 is not merged. JSON is re-laid out on save, legacy numeric IDs become strings, and unrecognized node fields are kept. Directory export focuses on profiles and associated content; back up the whole data directory to migrate preferences and history completely.

**Scope and limitations** — This project primarily targets macOS. Not implemented: native menu bar, global shortcuts, cross-platform privilege escalation, v5 DNS resolution source, custom certificates, and arbitrary command execution after apply. The existing DNS source only uses saved content. Remote downloads use `/usr/bin/curl`, allow HTTP(S) only, with a 20-second timeout and a 16 MiB per-file limit. Web request bodies are capped at 4 MiB; import long text from a file via CLI `set`. Only UTF-8 text is handled.

## Writing and restoring

- Downloads and authorization waits do not hold the config lock. The lock is re-acquired before committing writes, validating the original config and target hosts. If another operation has already changed the file, the in-flight request aborts — reload and retry. Locks release automatically when the file handle closes; an empty `lock` file on disk can stay. Never delete lock files manually.
- Every operation loads config from disk. Before modification, the file is checked for changes; replacement uses a temp file in the same directory, preserving regular Unix permissions and owner/group. Write access to the target directory is required. The target must be an existing regular file.
- Before rewriting, a snapshot of the target hosts is saved to `.myhost/` next to the config; the 50 most recent are kept after a normal write. Use `history` to list paths, then run `restore filename`. For system files, use `./target/release/myhost --sudo restore snapshot-filename`. Restore only affects the target hosts, not profile toggles. The next apply regenerates from the current selection.
- When system writes fail, toggles are not committed. When config commit fails, changed files are rolled back. Atomicity across multiple files is not guaranteed under power loss or forced termination. Never let multiple programs manage the same config or hosts.

## Local API

Scripts can reuse the existing query, toggle, and refresh paths. All data endpoints require `Authorization: Bearer <token>`. In terminal links the token follows `#`; the web UI removes it from the address bar after opening. Set `MYHOST_TOKEN` to a random token of at least 24 characters, limited to letters, digits, and `-_.`. Use the actual port when calling, and never commit tokens to code repositories.

```sh
curl -H "Authorization: Bearer $MYHOST_TOKEN" http://127.0.0.1:50761/api/list
```

| Request | Returns |
| --- | --- |
| `GET /api/list` | Profile list, target path and write mode |
| `GET /api/memory` | The service process's `pid` and `rss_bytes` (bytes); `null` when unreadable |
| `GET /api/show?id=…` | Content of a single profile |
| `GET /api/preview` | Full write preview and whether anything changed |
| `GET /api/export` | Profile backup JSON |
| `GET /api/toggle?id=…` | Actually toggles and writes; returns text `ok` on success |
| `GET /api/refresh?id=…` | Downloads and saves a remote profile |
| `POST /api/action` | JSON operation, e.g. `{"action":"enable","id":"dev"}` or `{"action":"apply"}` |

## Verification and references

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Tests write only to temporary directories; remote refresh tests use a loopback HTTP server. On macOS, `ps -o rss= -p <PID>` shows the service's RSS in KiB. Large-file merging, browser pages, and download subprocesses consume memory separately. For occasional switching, use one-shot commands directly — no resident process needed.

Format and behavior references: [SwitchHosts user guide](https://github.com/oldj/SwitchHosts/blob/master/docs/guide.en.md), [PotDB layout](https://github.com/oldj/SwitchHosts/blob/master/src-tauri/src/migration/potdb.rs), [v5 node format](https://github.com/oldj/SwitchHosts/blob/master/src-tauri/src/storage/tree_format.rs), [backup parsing](https://github.com/oldj/SwitchHosts/blob/master/src-tauri/src/import_export/preview.rs), and [append-mode behavior cases](https://github.com/oldj/SwitchHosts/blob/master/test/fixtures/hosts_append_cases.json).