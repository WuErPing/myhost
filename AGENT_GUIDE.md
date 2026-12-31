# 使用方式（面向 Agent）

Replace SwitchHosts with a memory-efficient Rust application.

用 Rust 管理 SwitchHosts 方案。既可以执行一次命令后退出，也可以启动本机 HTTP 服务，用浏览器切换、编辑和预览。网页已编入二进制文件，不需要 Node.js、Electron 或外部静态资源。

## 架构

```mermaid
flowchart TD
    subgraph entry[入口层]
        CLI[CLI 子命令<br/>main.rs]
        UI[内置网页 UI<br/>web/]
    end

    subgraph server_layer[服务层 · 仅 serve]
        SRV[HTTP 服务 127.0.0.1<br/>server.rs · 令牌鉴权]
        MEM[memory.rs · RSS 上报]
        MACOS[macos.rs · 提权弹窗]
    end

    APP[业务层 · app.rs<br/>Action / preview / refresh]

    subgraph data[数据层]
        STORE[(store.rs<br/>v4 / v5 Store)]
        MODEL[model.rs<br/>Node 树 · 开关传播]
    end

    subgraph persist[持久层]
        HOSTS[hosts.rs<br/>渲染 · append/overwrite · 去重]
        FILES[files.rs<br/>锁 · 原子写入 · 快照]
        CONF[(~/.SwitchHosts 配置)]
        SYS[(目标 hosts 文件)]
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

所有写路径共用同一条链：选择方案 → 聚合内容 → 渲染 hosts → 锁内校验后原子写入，并在改写前保存快照用于 `restore`。

## 在 macOS 上使用

需要 Rust 1.89 或以上。先执行只读检查。

```sh
cargo build --release --locked
./target/release/myhost list
./target/release/myhost preview
```

默认读取 `~/.SwitchHosts`。**正式使用前退出 SwitchHosts**，避免两个程序轮流覆盖同一套方案。建议首次切换前先导出方案备份。

```sh
./target/release/myhost export "$HOME/swh-backup-$(date +%Y%m%d-%H%M%S).json"
./target/release/myhost --sudo serve --open
```

服务只监听 `127.0.0.1`，默认端口为 `50761`。如果端口冲突可加 `--port 50762`，或用 `--port 0` 自动选取。启动时会打印带访问令牌的链接，请勿分享。关闭页面后服务仍在运行，回到终端按 Ctrl+C 停止。

- 启动服务本身不会改写 hosts。切换开关立即应用，编辑本地方案后按 ⌘/Ctrl+S 保存，内容影响当前选择时同步更新 hosts。点击「预览」查看已保存方案将生成的完整文件。
- 使用 `--sudo serve` 时，macOS 在需要改写 `/etc/hosts` 时弹出系统授权框。**在系统弹窗中授权或取消**。等待 60 秒后请求超时，超时或取消不会提交开关。无需在网页输入密码。单次命令行操作和 Linux 服务仍通过终端 sudo 授权。服务始终以当前用户身份运行，请勿使用 `sudo myhost serve`。
- 网页提供方案搜索、文件夹、组合、订阅刷新、行号、语法高亮、⌘/Ctrl+F 查找替换、⌘/Ctrl+/ 切换注释和备份导出。新建方案默认关闭。新建远程订阅后先点击「刷新」。
- 管理页右下角显示 myhost 服务进程当前的常驻内存（RSS，单位 MiB），不计入浏览器或下载子进程。页面可见时每 5 秒刷新，切到后台暂停。悬停可查看进程 ID，读取失败时显示「—」。
- 需要自动刷新时加 `serve --auto-refresh`。启用后启动即检查到期订阅，之后每 15 秒检查一次，包括未开启的订阅。刷新间隔为 0 的订阅只手动刷新。

### 先用隔离数据试运行

以下命令只操作临时目录中的示例和 hosts 副本。单独使用 `--hosts` 只改变写入目标，切换状态仍会保存到 `--config` 指向的配置。

```sh
demo="$(mktemp -d)"
cp examples/swh_data.json "$demo/profiles.json"
cp /etc/hosts "$demo/hosts"
./target/release/myhost --config "$demo/profiles.json" --hosts "$demo/hosts" serve --port 0 --open
```

也可以用 `./target/release/myhost export "$HOME/swh-backup-$(date +%Y%m%d-%H%M%S).json"` 替代复制示例的步骤，试用自己的方案。导出不会覆盖已有文件。

## 命令行

以完整 ID 或唯一的标题选择方案。重名时使用 ID。下例使用上面的临时目录。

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
myhost_demo add "代理测试" --content '127.0.0.1 proxy.example.test'
printf '%s\n' '::1 proxy.example.test' | myhost_demo set "代理测试" -
myhost_demo rename "代理测试" "本地代理"
myhost_demo add "本地组合" --kind group --include dev,api
myhost_demo add "实验" --kind folder
myhost_demo add "订阅" --kind remote --url https://example.org/hosts --interval 3600
myhost_demo preview
myhost_demo apply
myhost_demo history
```

- `init 文件.json` 新建空的 v4 备份。将文件传给 `--config` 即可直接管理其中的方案，写操作会更新该文件。
- `add --parent 文件夹ID` 在指定文件夹下创建。使用 `refresh 方案` 拉取远程文本，`set 方案 文件路径` 更新本地文本。
- `remove 方案` 移入配置的回收站。非空文件夹和被组合引用的方案需先解除依赖。需要恢复已删除的条目时使用 SwitchHosts 的回收站或原备份。
- `--mode append` 保留系统原有条目，使用 SwitchHosts 管理区。旧文件只有 START 标记时，从该行到文件末尾均视作原管理区。新写入会同时使用 START 和 END，保留 END 后面的条目。如果旧版 START 后有手工追加的内容，先在预览中核对。
- `--mode overwrite` 会替换**整个目标文件**。程序拒绝用空内容覆盖。未指定模式时沿用目录偏好，缺省为 append。使用 `--dedup` 或原配置的 `remove_duplicate_records`，按 IPv4 / IPv6 分开保留同域名的首条记录。
- `--dry-run` 可以预演切换或编辑，不保存配置。对 `refresh` 预演仍会访问订阅地址。

## 数据兼容性

| 输入 | 支持范围 |
| --- | --- |
| SwitchHosts 4.x 目录 | `data/list/tree.json`、`data/collection/hosts/ids.json`、`data/collection/hosts/data/*.json`、`config/dict/cfg.json` |
| v4 备份 | `version`、`data.list.tree`、`data.collection.hosts.data`，按记录 `id` 关联内容，区分 PotDB 的 `_id` |
| v5 目录 | `manifest.json`、`entries/<id>.hosts`、`internal/config.json` 和嵌套的 `source`、`group`、`folder` 字段 |
| v5 备份 | `switchhosts-backup` 的 `manifest.root` 和 `entries`，兼容扁平和嵌套节点字段 |
| 旧版数据 | v3 风格的 `list`、`where`、行内 `content` 以及含行内内容的 JSON 数组。纯数组没有回收站 |

支持本地、HTTP(S) 远程、组合、文件夹、单选和多选。读取 `choice_mode`、`folder_mode` 和 `multi_chose_folder_switch_all`。v4 组合包含成员名称注释，v5 组合按首次引用顺序合并。系统记录 ID 0 不参与合并。保存时会重新排版 JSON，旧版数字 ID 统一为字符串，未识别的节点字段会保留。目录导出以方案和关联内容为主，完整迁移偏好及历史时请另行备份整个数据目录。

**范围与限制**  本项目以 macOS 为主要运行环境。未实现原生菜单栏、全局快捷键、跨平台提权、v5 DNS 解析源、自定义证书和应用后执行任意命令。现有 DNS 源只使用已保存的正文。远程下载使用 `/usr/bin/curl`，只允许 HTTP(S)，超时 20 秒，单份限制 16 MiB。网页请求体上限 4 MiB，长文本可通过 CLI 的 `set` 从文件导入。仅处理 UTF-8 文本。

## 写入和恢复

- 下载和等待授权时不持有配置锁。确认写入前重新加锁，校验原始配置和目标 hosts。若其他操作已更改文件，旧请求会中止，请重新加载后再操作。锁随文件句柄关闭自动释放，磁盘上的空 `lock` 文件可以保留。不要手动删除锁文件。
- 每次操作从磁盘加载配置。修改前检查文件是否已变，使用同目录临时文件替换并保留普通 Unix 权限及所属用户和组。需对目标目录有写入权限。目标必须为现有常规文件。
- 改写前先在配置旁的 `.myhost/` 保存目标 hosts 快照，正常写入后保留最近 50 份。使用 `history` 查看路径，再运行 `restore 文件名`。对于系统文件，使用 `./target/release/myhost --sudo restore 快照文件名`。恢复仅影响目标 hosts，不改变方案开关。下一次应用会按当前选择重新生成。
- 系统写入失败时不提交开关。配置提交失败时尝试恢复已修改的文件。多个文件之间不保证断电或强制终止时的原子性。不要让多个程序同时管理同一配置或 hosts。

## 本机 API

脚本可以复用原有的查询、开关和刷新路径。所有数据接口都要求 `Authorization: Bearer <令牌>`。终端链接中 `#` 后是令牌，网页打开后会从地址栏移除。可通过 `MYHOST_TOKEN` 指定至少 24 位的随机令牌，字符限字母、数字和 `-_.`。调用时使用实际端口，不要将令牌写入代码仓库。

```sh
curl -H "Authorization: Bearer $MYHOST_TOKEN" http://127.0.0.1:50761/api/list
```

| 请求 | 返回 |
| --- | --- |
| `GET /api/list` | 方案列表、目标路径与写入模式 |
| `GET /api/memory` | 服务进程的 `pid` 和 `rss_bytes`（字节），无法读取时后者为 `null` |
| `GET /api/show?id=…` | 单个方案内容 |
| `GET /api/preview` | 完整写入预览及是否有变化 |
| `GET /api/export` | 方案备份 JSON |
| `GET /api/toggle?id=…` | 实际切换并写入，成功返回文本 `ok` |
| `GET /api/refresh?id=…` | 下载并保存远程方案 |
| `POST /api/action` | JSON 操作，例如 `{"action":"enable","id":"dev"}` 或 `{"action":"apply"}` |

## 验证与参考

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

测试只在临时目录写入，远程刷新测试使用回环 HTTP 服务。可通过 `ps -o rss= -p <PID>` 在 macOS 上查看服务的 RSS，单位为 KiB。大文件合并、浏览器页面和下载子进程会另外消耗内存。只需要偶尔切换时可直接使用单次命令，无需常驻。

格式与行为参考 [SwitchHosts 使用指南](https://github.com/oldj/SwitchHosts/blob/master/docs/guide.zh_hans.md)、[PotDB 布局](https://github.com/oldj/SwitchHosts/blob/master/src-tauri/src/migration/potdb.rs)、[v5 节点格式](https://github.com/oldj/SwitchHosts/blob/master/src-tauri/src/storage/tree_format.rs)、[备份解析](https://github.com/oldj/SwitchHosts/blob/master/src-tauri/src/import_export/preview.rs)及[追加模式行为用例](https://github.com/oldj/SwitchHosts/blob/master/test/fixtures/hosts_append_cases.json)。
