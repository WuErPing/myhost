mod app;
mod files;
mod hosts;
#[cfg(target_os = "macos")]
mod macos;
mod memory;
mod model;
mod server;
mod store;

use anyhow::{Context, Result, ensure};
use app::{Action, App, NewProfile};
use clap::{Parser, Subcommand};
use serde_json::json;
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};
use store::Store;

#[derive(Parser)]
#[command(version, about = "轻量的 SwitchHosts 兼容服务与命令行工具")]
struct Cli {
    /// SwitchHosts 数据目录或 JSON 备份，默认 ~/.SwitchHosts
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,
    /// 目标 hosts 文件，必须已存在
    #[arg(long,global=true,default_value=files::SYSTEM_HOSTS)]
    hosts: PathBuf,
    /// 覆盖配置中的写入模式
    #[arg(long,global=true,value_parser=["append","overwrite"])]
    mode: Option<String>,
    /// 写 /etc/hosts 时请求管理员授权，macOS 服务使用系统弹窗
    #[arg(long, global = true)]
    sudo: bool,
    /// 按域名及 IPv4/IPv6 去重
    #[arg(long, global = true)]
    dedup: bool,
    /// 对切换或编辑操作，仅打印结果，不写入
    #[arg(long, global = true)]
    dry_run: bool,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 创建一个空的 v4 JSON 备份，拒绝覆盖
    Init { path: PathBuf },
    /// 列出名称、状态与 ID
    List {
        #[arg(long)]
        json: bool,
    },
    /// 输出单个方案的内容
    Show { id: String },
    /// 查看当前方案将写入的完整 hosts
    Preview,
    /// 应用已保存的开关状态
    Apply,
    /// 启用指定方案
    Enable { id: String },
    /// 关闭指定方案
    Disable { id: String },
    /// 切换方案
    Toggle { id: String },
    /// 仅启用指定方案
    Only { id: String },
    /// 添加本地、远程、组合或文件夹，初始为关闭
    Add(NewProfile),
    /// 从文件或标准输入 (-) 更新本地方案
    Set { id: String, file: PathBuf },
    /// 修改名称
    Rename { id: String, title: String },
    /// 移至回收站
    Remove { id: String },
    /// 刷新远程 HTTP(S) 订阅
    Refresh { id: String },
    /// 导出方案，拒绝覆盖已有文件
    Export { path: PathBuf },
    /// 查看 hosts 写入前的备份列表
    History,
    /// 按文件名恢复一次 hosts 快照，保留方案配置
    Restore { name: String },
    /// 在 127.0.0.1 启动本地管理页与 API
    Serve {
        #[arg(long)]
        port: Option<u16>,
        /// 按方案的 refresh_interval 定时更新
        #[arg(long)]
        auto_refresh: bool,
        /// 启动时打开浏览器
        #[arg(long)]
        open: bool,
    },
    #[command(hide = true)]
    WriteSystemHosts {
        #[cfg(target_os = "macos")]
        #[arg(long)]
        socket: Option<PathBuf>,
    },
}

fn random_id() -> Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b)?;
    b[6] = (b[6] & 15) | 0x40;
    b[8] = (b[8] & 63) | 0x80;
    let s = format!("{:032x}", u128::from_be_bytes(b));
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &s[..8],
        &s[8..12],
        &s[12..16],
        &s[16..20],
        &s[20..]
    ))
}

fn default_config() -> Result<PathBuf> {
    let home = std::env::home_dir().context("找不到用户目录，请使用 --config")?;
    let root = home.join(".SwitchHosts");
    #[cfg(target_os = "macos")]
    let support = home.join("Library/Application Support");
    #[cfg(not(target_os = "macos"))]
    let support = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let current = support.join("net.oldj.switchhosts/data_dir.json");
    let old = support.join("SwitchHosts/swh_local/dict/local.json");
    if current.is_file() || (!root.join("manifest.json").exists() && old.is_file()) {
        let path = if current.is_file() { current } else { old };
        let data: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
        if let Some(dir) = data["data_dir"].as_str() {
            ensure!(
                Path::new(dir).is_absolute(),
                "SwitchHosts 自定义目录不是绝对路径，请用 --config 指定"
            );
            return Ok(PathBuf::from(dir));
        }
    }
    Ok(root)
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Cmd::WriteSystemHosts {
        #[cfg(target_os = "macos")]
        socket,
    } = cli.command
    {
        #[cfg(target_os = "macos")]
        if let Some(endpoint) = socket {
            return macos::helper(&endpoint);
        }
        return files::write_system_hosts();
    }
    if let Cmd::Init { path } = cli.command {
        ensure!(!cli.dry_run, "init 不支持 --dry-run");
        let doc = json!({"version":[4,2,0,6105],"data":{"dict":{},"list":{"tree":[],"trashcan":[]},"set":{},"collection":{"hosts":{"meta":{"index":0},"data":[],"index_keys":[]}}}});
        return files::create(&path, &serde_json::to_string_pretty(&doc)?);
    }
    let config = match cli.config {
        Some(path) => path,
        None => default_config()?,
    };
    let config = config
        .canonicalize()
        .with_context(|| format!("无法打开 {}，可用 --config 指定路径", config.display()))?;
    let root = if config.is_dir() {
        config.clone()
    } else {
        config.parent().unwrap().to_owned()
    };
    let mut state = root.join(".myhost");
    if config.is_file() {
        state = state.join(config.file_name().unwrap());
    }
    ensure!(
        !cli.sudo || cli.hosts == Path::new(files::SYSTEM_HOSTS),
        "--sudo 仅支持 /etc/hosts"
    );
    let lock_dir = state.clone();
    if cli.hosts != Path::new(files::SYSTEM_HOSTS) {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        std::path::absolute(&cli.hosts)?.hash(&mut hasher);
        state = state.join(format!("{:016x}", hasher.finish()));
    }
    let app = App {
        config,
        lock_dir,
        hosts: cli.hosts,
        state,
        mode: cli.mode,
        access: match (&cli.command, cli.sudo) {
            (_, false) => files::Access::Direct,
            #[cfg(target_os = "macos")]
            (Cmd::Serve { .. }, true) => files::Access::Dialog,
            _ => files::Access::Terminal,
        },
        dedup: cli.dedup,
    };
    let action = match cli.command {
        Cmd::Init { .. } | Cmd::WriteSystemHosts { .. } => unreachable!(),
        Cmd::Serve {
            port,
            auto_refresh,
            open,
        } => {
            ensure!(
                !cli.dry_run,
                "请用 --hosts 指定测试文件，serve 不支持 --dry-run"
            );
            let db = Store::catalog(&app.config)?;
            let port = port.or(db.cfg.http_api_port).unwrap_or(50761);
            drop(db);
            return tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(server::serve(app, port, auto_refresh, open));
        }
        Cmd::List { json } => {
            let list = app::listing(&Store::catalog(&app.config)?);
            if json {
                println!("{list}");
            } else {
                for n in list.as_array().unwrap() {
                    println!(
                        "{}[{}] {}  ({})  {}",
                        "  ".repeat(n["depth"].as_u64().unwrap() as usize),
                        if n["on"] == true { "x" } else { " " },
                        n["title"].as_str().unwrap(),
                        n["type"].as_str().unwrap(),
                        n["id"].as_str().unwrap()
                    );
                }
            }
            return Ok(());
        }
        Cmd::Show { id } => {
            let db = Store::open(&app.config)?;
            let id = &model::resolve(&db.tree, &id)?.id;
            print!("{}", db.aggregate(Some(id))?);
            return Ok(());
        }
        Cmd::Preview => {
            print!("{}", app.preview(&Store::open(&app.config)?)?.1);
            return Ok(());
        }
        Cmd::Apply => Action::Apply,
        Cmd::Enable { id } => Action::Enable { id },
        Cmd::Disable { id } => Action::Disable { id },
        Cmd::Toggle { id } => Action::Toggle { id },
        Cmd::Only { id } => Action::Only { id },
        Cmd::Add(spec) => Action::Add(spec),
        Cmd::Rename { id, title } => Action::Rename { id, title },
        Cmd::Remove { id } => Action::Remove { id },
        Cmd::Refresh { id } => Action::Refresh { id },
        Cmd::Set { id, file } => {
            let content = if file == Path::new("-") {
                let mut text = String::new();
                io::stdin().read_to_string(&mut text)?;
                text
            } else {
                fs::read_to_string(file)?
            };
            Action::Set {
                id,
                content,
                expected: None,
            }
        }
        Cmd::History => {
            for path in files::backups(&app.state)? {
                println!("{}", path.display());
            }
            return Ok(());
        }
        Cmd::Restore { name } => {
            ensure!(!cli.dry_run, "restore 不支持 --dry-run");
            return app.restore(&name);
        }
        Cmd::Export { path } => {
            ensure!(!cli.dry_run, "export 不支持 --dry-run");
            return files::create(
                &path,
                &serde_json::to_string_pretty(&Store::open(&app.config)?.export()?)?,
            );
        }
    };
    let result = app.run(action, cli.dry_run)?;
    if cli.dry_run {
        print!("{}", result["preview"].as_str().unwrap());
    } else if let Some(id) = result["id"].as_str() {
        println!("{id}");
    } else {
        println!("已完成");
    }
    Ok(())
}
