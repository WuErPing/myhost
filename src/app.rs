use crate::{
    files, hosts,
    model::{self, Node},
    store::Store,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
};

#[derive(Clone)]
pub struct App {
    pub config: PathBuf,
    pub hosts: PathBuf,
    pub state: PathBuf,
    pub lock_dir: PathBuf,
    pub mode: Option<String>,
    pub access: files::Access,
    pub dedup: bool,
}

#[derive(Deserialize, clap::Args)]
pub struct NewProfile {
    pub title: String,
    #[arg(long, default_value = "local")]
    pub kind: String,
    #[arg(long)]
    pub parent: Option<String>,
    #[arg(long)]
    pub url: Option<String>,
    #[arg(long, default_value_t = 0)]
    #[serde(default)]
    pub interval: u64,
    #[arg(long, value_delimiter = ',')]
    #[serde(default)]
    pub include: Vec<String>,
    #[arg(long, default_value = "")]
    #[serde(default)]
    pub content: String,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum Action {
    Apply,
    Toggle {
        id: String,
    },
    Enable {
        id: String,
    },
    Disable {
        id: String,
    },
    Only {
        id: String,
    },
    Set {
        id: String,
        content: String,
        expected: Option<String>,
    },
    Refresh {
        id: String,
    },
    Add(NewProfile),
    Rename {
        id: String,
        title: String,
    },
    Remove {
        id: String,
    },
}

fn profile<'a>(tree: &'a [Node], selector: &str) -> Result<&'a Node> {
    let n = model::resolve(tree, selector)?;
    ensure!(!n.system(), "系统 hosts 不是可切换的方案");
    Ok(n)
}

pub fn listing(db: &Store) -> Value {
    let mut list = Vec::new();
    fn walk(nodes: &[Node], depth: usize, list: &mut Vec<Value>, cascade: bool) {
        for n in nodes {
            if n.system() {
                continue;
            }
            list.push(json!({"id":n.id,"title":n.title,"type":n.kind(),"on":n.on,"depth":depth,
                "switchable":n.kind()!="folder" || (cascade && n.mode()!=1),
                "url":n.url(),"refresh_interval":n.interval(),"include":n.includes().collect::<Vec<_>>(),
                "last_refresh_ms":n.field("last_refresh_ms","source","lastRefreshMs")}));
            walk(&n.children, depth + 1, list, cascade);
        }
    }
    walk(&db.tree, 0, &mut list, db.cfg.multi_chose_folder_switch_all);
    Value::Array(list)
}

impl App {
    pub fn mode<'a>(&'a self, db: &'a Store) -> &'a str {
        self.mode
            .as_deref()
            .unwrap_or(if db.cfg.write_mode.is_empty() {
                "append"
            } else {
                &db.cfg.write_mode
            })
    }

    pub fn preview(&self, db: &Store) -> Result<(String, String)> {
        let old = fs::read_to_string(&self.hosts)
            .with_context(|| format!("读取 {} 失败", self.hosts.display()))?;
        let mode = self.mode(db);
        ensure!(
            matches!(mode, "append" | "overwrite"),
            "未知的写入模式 {mode}"
        );
        let new = hosts::render(
            &old,
            &db.aggregate(None)?,
            mode == "overwrite",
            self.dedup || db.cfg.remove_duplicate_records,
        )?;
        Ok((old, new))
    }

    pub fn run(&self, action: Action, dry_run: bool) -> Result<Value> {
        let mut db = {
            let _lock = if dry_run {
                None
            } else {
                Some(files::lock(&self.lock_dir)?)
            };
            Store::open(&self.config)?
        };
        let mut detail = json!({"success":true});
        let force = matches!(
            action,
            Action::Apply
                | Action::Toggle { .. }
                | Action::Enable { .. }
                | Action::Disable { .. }
                | Action::Only { .. }
        );
        let save = !matches!(action, Action::Apply);
        let before = if force { None } else { db.aggregate(None).ok() };
        match action {
            Action::Apply => {}
            Action::Toggle { ref id }
            | Action::Enable { ref id }
            | Action::Disable { ref id }
            | Action::Only { ref id } => {
                let node = profile(&db.tree, id)?;
                ensure!(
                    node.kind() != "folder"
                        || !db.v5()
                        || (db.cfg.multi_chose_folder_switch_all && node.mode() != 1),
                    "请切换文件夹内的方案"
                );
                let id = node.id.clone();
                let on = match action {
                    Action::Disable { .. } => false,
                    Action::Toggle { .. } => !node.on,
                    _ => true,
                };
                if matches!(action, Action::Only { .. }) {
                    fn clear(tree: &mut [Node]) {
                        for n in tree {
                            if !n.system() {
                                n.on = false;
                            }
                            clear(&mut n.children);
                        }
                    }
                    clear(&mut db.tree);
                }
                model::select(&mut db.tree, &id, on, &db.cfg, 0);
                detail["id"] = json!(id);
                detail["on"] = json!(on);
            }
            Action::Set {
                id,
                content,
                expected,
            } => {
                let n = profile(&db.tree, &id)?;
                ensure!(n.kind() == "local", "仅本地方案可编辑");
                if let Some(previous) = expected {
                    ensure!(
                        db.contents.get(&n.id) == Some(&previous),
                        "方案已被其他程序修改，请重新加载"
                    );
                }
                let id = n.id.clone();
                db.update(&id, content)?;
            }
            Action::Rename { id, title } => {
                ensure!(
                    !title.trim().is_empty() && !title.contains(['\n', '\r']),
                    "名称无效"
                );
                let id = profile(&db.tree, &id)?.id.clone();
                model::find_mut(&mut db.tree, &id).unwrap().title = title.trim().into();
            }
            Action::Refresh { id } => {
                let n = profile(&db.tree, &id)?;
                ensure!(n.kind() == "remote", "仅远程方案可刷新");
                let id = n.id.clone();
                let content = fetch(n.url().context("配置缺少远程 URL")?)?;
                detail["changed"] = json!(db.contents.get(&id) != Some(&content));
                db.update(&id, content)?;
                let node = model::find_mut(&mut db.tree, &id).unwrap();
                node.stamp();
                detail["data"] = serde_json::to_value(node)?;
            }
            Action::Add(spec) => {
                detail["id"] = json!(db.add(spec)?);
            }
            Action::Remove { id } => {
                let id = profile(&db.tree, &id)?.id.clone();
                db.remove(&id)?;
            }
        }
        let apply = force || before.as_ref() != Some(&db.aggregate(None)?);
        if dry_run {
            return Ok(json!({"preview":self.preview(&db)?.1}));
        }
        let system = if apply {
            Some(self.preview(&db)?)
        } else {
            None
        };
        detail["hosts_changed"] = json!(system.as_ref().is_some_and(|(a, b)| a != b));
        let files = if save { db.prepare()? } else { db.files };
        files.commit(
            &self.hosts,
            system.as_ref().map(|(a, b)| (a.as_str(), b.as_str())),
            self.access,
            &self.lock_dir,
            &self.state,
        )?;
        Ok(detail)
    }

    pub fn restore(&self, name: &str) -> Result<()> {
        let path = files::backups(&self.state)?
            .into_iter()
            .find(|p| p.as_os_str() == name || p.file_name().is_some_and(|n| n == name))
            .context("找不到该历史记录")?;
        let old = fs::read_to_string(&self.hosts)?;
        let snapshot = fs::read_to_string(path)?;
        files::Files::default().commit(
            &self.hosts,
            Some((&old, &snapshot)),
            self.access,
            &self.lock_dir,
            &self.state,
        )
    }

    pub fn refresh_due(&self) -> Result<()> {
        let db = Store::catalog(&self.config)?;
        let now = chrono::Utc::now().timestamp_millis() as u64;
        let ids = model::flatten(&db.tree)
            .into_iter()
            .filter(|node| {
                let last = node
                    .field("last_refresh_ms", "source", "lastRefreshMs")
                    .as_u64()
                    .unwrap_or(0);
                node.kind() == "remote"
                    && node.interval() > 0
                    && now.saturating_sub(last) / 1000 >= node.interval()
            })
            .map(|n| n.id.clone())
            .collect::<Vec<_>>();
        drop(db);
        for id in ids {
            if let Err(e) = self.run(Action::Refresh { id }, false) {
                eprintln!("自动刷新失败 {e:#}");
            }
        }
        Ok(())
    }
}

// Use the system CA store via curl. No shell, curlrc, URL globbing or file://.
// https://curl.se/docs/manpage.html#--proto
fn fetch(url: &str) -> Result<String> {
    const LIMIT: u64 = 16 * 1024 * 1024;
    ensure!(
        url.starts_with("https://") || url.starts_with("http://"),
        "只允许 HTTP(S) 订阅"
    );
    let mut child = Command::new("/usr/bin/curl")
        .args([
            "-q",
            "--fail",
            "--silent",
            "--location",
            "--globoff",
            "--proto",
            "=http,https",
            "--proto-redir",
            "=http,https",
            "--max-redirs",
            "4",
            "--connect-timeout",
            "5",
            "--max-time",
            "20",
            "--max-filesize",
            &LIMIT.to_string(),
            "--",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .context("无法启动 /usr/bin/curl")?;
    let mut bytes = Vec::new();
    let result = child
        .stdout
        .take()
        .unwrap()
        .take(LIMIT + 1)
        .read_to_end(&mut bytes);
    let status = child.wait()?;
    result?;
    ensure!(
        status.success() && bytes.len() <= LIMIT as usize,
        "订阅下载失败或超过 16 MiB，已保留旧内容"
    );
    let text = String::from_utf8(bytes).context("订阅不是 UTF-8 文本")?;
    ensure!(
        !text.trim().is_empty() && !text.trim_start().starts_with('<'),
        "订阅为空或返回了网页，已保留旧内容"
    );
    Ok(text)
}
