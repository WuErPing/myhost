# myhost（简体中文）

用 Rust 管理 SwitchHosts 方案：命令行切换、网页编辑与预览，替换原程序并降低内存占用。

> 内存是昂贵的，要优先供给本地大模型。

## 特点

- 单二进制，内置网页 UI，不依赖 Node.js、Electron 或外部静态资源
- 兼容 SwitchHosts 4.x / 5.x 目录、备份及旧版数据
- 支持本地、HTTP(S) 远程、组合与文件夹
- append / overwrite 两种写入模式，含去重与回收站快照
- 常驻服务上报 RSS 内存占用，可选自动刷新订阅

## 快速开始

需要 Rust 1.89 或以上。

```sh
cargo build --release --locked
./target/release/myhost list
./target/release/myhost --sudo serve --open
```

**正式使用前退出 SwitchHosts**，避免两个程序轮流覆盖同一套方案。

## 文档

- 架构、命令、数据兼容性与本机 API：[AGENT_GUIDE.zh-CN.md](AGENT_GUIDE.zh-CN.md)
- English documentation: [AGENT_GUIDE.en.md](AGENT_GUIDE.en.md)

## 许可

见 [LICENSE](LICENSE)。