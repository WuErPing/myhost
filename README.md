# myhost

[简体中文](README.zh-CN.md)

A memory-efficient Rust application for managing SwitchHosts profiles: switch from the CLI, edit and preview in the browser — replacing the original program and lowering memory usage.

> Memory is expensive; it should go first to the local LLM.

## Highlights

- Single binary with an embedded web UI — no Node.js, Electron, or external static assets
- Compatible with SwitchHosts 4.x / 5.x directories, backups, and legacy data
- Local, HTTP(S) remote, group, and folder support
- append / overwrite write modes with dedup and recycle-bin snapshots
- The resident server reports RSS memory usage, with optional subscription auto-refresh

## Quick start

Rust 1.89 or later is required.

```sh
cargo build --release --locked
./target/release/myhost list
./target/release/myhost --sudo serve --open
```

**Quit SwitchHosts before real use** to avoid two programs alternately overwriting the same set of profiles.

## Documentation

- Architecture, commands, data compatibility, and local API: [AGENT_GUIDE.en.md](AGENT_GUIDE.en.md)
- 中文文档：[AGENT_GUIDE.zh-CN.md](AGENT_GUIDE.zh-CN.md)

## License

See [LICENSE](LICENSE).