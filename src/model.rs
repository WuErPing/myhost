use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub choice_mode: u8,
    pub multi_chose_folder_switch_all: bool,
    pub remove_duplicate_records: bool,
    pub write_mode: String,
    pub http_api_port: Option<u16>,
}

// Keep unrecognized SwitchHosts fields on every write, including UI state.
#[derive(Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub on: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Node>,
    #[serde(flatten)]
    pub fields: Map<String, Value>,
}

impl Node {
    pub fn kind(&self) -> &str {
        self.fields
            .get("type")
            .or_else(|| self.fields.get("where"))
            .and_then(Value::as_str)
            .unwrap_or(if self.children.is_empty() {
                "local"
            } else {
                "folder"
            })
    }

    pub fn system(&self) -> bool {
        self.id == "0"
            || ["isSys", "is_sys"]
                .iter()
                .any(|k| self.fields.get(*k) == Some(&Value::Bool(true)))
    }

    pub fn field(&self, key: &str, nested: &str, name: &str) -> &Value {
        self.fields
            .get(nested)
            .and_then(|v| v.get(name))
            .or_else(|| self.fields.get(key))
            .unwrap_or(&Value::Null)
    }

    pub fn includes(&self) -> impl Iterator<Item = &str> {
        self.field("include", "group", "include")
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
    }

    pub fn url(&self) -> Option<&str> {
        self.field("url", "source", "url").as_str()
    }

    pub fn interval(&self) -> u64 {
        let seconds = self
            .field("refresh_interval", "source", "refreshIntervalSec")
            .as_u64()
            .unwrap_or(0);
        if self.fields.contains_key("where") {
            seconds.saturating_mul(3600)
        } else {
            seconds
        }
    }

    pub fn stamp(&mut self) {
        let now = chrono::Local::now();
        let time = json!(now.format("%Y-%m-%d %H:%M:%S").to_string());
        let ms = json!(now.timestamp_millis());
        if let Some(Value::Object(source)) = self.fields.get_mut("source") {
            source.insert("lastRefresh".into(), time);
            source.insert("lastRefreshMs".into(), ms);
        } else {
            self.fields.insert("last_refresh".into(), time);
            self.fields.insert("last_refresh_ms".into(), ms);
        }
    }

    pub fn mode(&self) -> u64 {
        self.field("folder_mode", "folder", "mode")
            .as_u64()
            .unwrap_or(0)
    }

    fn switch(&mut self, on: bool, cascade: bool) {
        if self.system() {
            return;
        }
        self.on = on;
        if cascade && self.kind() == "folder" && self.mode() != 1 {
            for child in &mut self.children {
                child.switch(on, true);
            }
        }
    }
}

pub fn flatten(nodes: &[Node]) -> Vec<&Node> {
    fn walk<'a>(nodes: &'a [Node], out: &mut Vec<&'a Node>) {
        for n in nodes {
            out.push(n);
            walk(&n.children, out);
        }
    }
    let mut out = Vec::new();
    walk(nodes, &mut out);
    out
}

pub fn find_mut<'a>(nodes: &'a mut [Node], id: &str) -> Option<&'a mut Node> {
    for node in nodes {
        if node.id == id {
            return Some(node);
        }
        if let Some(child) = find_mut(&mut node.children, id) {
            return Some(child);
        }
    }
    None
}

pub fn resolve<'a>(tree: &'a [Node], selector: &str) -> Result<&'a Node> {
    let nodes = flatten(tree);
    if let Some(n) = nodes.iter().find(|n| n.id == selector) {
        return Ok(n);
    }
    let mut matches = nodes.into_iter().filter(|n| n.title == selector);
    let node = matches.next().context("找不到方案，请检查名称或 ID")?;
    ensure!(matches.next().is_none(), "方案重名，请用 ID 指定");
    Ok(node)
}

pub fn select(tree: &mut [Node], id: &str, on: bool, cfg: &Settings, mode: u64) -> bool {
    let cascade = cfg.multi_chose_folder_switch_all;
    if let Some(idx) = tree.iter().position(|n| n.id == id) {
        tree[idx].switch(on, cascade);
        if on && (mode == 1 || (mode == 0 && cfg.choice_mode == 1)) {
            for (i, n) in tree.iter_mut().enumerate() {
                if i != idx {
                    n.switch(false, cascade);
                }
            }
        }
        return true;
    }
    for n in tree {
        let mode = n.mode();
        if select(&mut n.children, id, on, cfg, mode) {
            if cascade && mode != 1 {
                n.on = n.children.iter().all(|child| child.on);
            }
            return true;
        }
    }
    false
}

// v4 groups include named sections. v5 emits each leaf once, in first-use order.
// https://github.com/oldj/SwitchHosts/blob/master/src-tauri/src/hosts_apply/aggregate.rs
pub fn aggregate(
    tree: &[Node],
    contents: &HashMap<String, String>,
    cfg: &Settings,
    v5: bool,
    target: Option<&str>,
) -> Result<String> {
    struct Collector<'a> {
        nodes: HashMap<&'a str, &'a Node>,
        contents: &'a HashMap<String, String>,
        seen: HashSet<&'a str>,
        visiting: HashSet<&'a str>,
        output: String,
        count: usize,
        v5: bool,
        cascade: bool,
        visits: usize,
    }
    impl<'a> Collector<'a> {
        fn visit(&mut self, node: &'a Node, named: bool, depth: usize) -> Result<()> {
            self.visits += 1;
            ensure!(self.visits <= 1_000_000, "组合引用数量超出限制");
            ensure!(
                depth < 64 && !self.visiting.contains(node.id.as_str()),
                "组合循环引用或层级过深"
            );
            if node.system() || (self.v5 && !self.seen.insert(&node.id)) {
                return Ok(());
            }
            self.visiting.insert(&node.id);
            match node.kind() {
                "group" => {
                    for id in node.includes() {
                        let n = self.nodes.get(id).context("组合引用了不存在的方案")?;
                        self.visit(n, true, depth + 1)?;
                    }
                }
                "folder" => {
                    if !self.v5 && (!self.cascade || node.mode() == 1) {
                        for n in &node.children {
                            self.visit(n, true, depth + 1)?;
                        }
                    }
                }
                "local" | "remote" => {
                    let content = self
                        .contents
                        .get(&node.id)
                        .with_context(|| format!("缺少方案 {} 的内容，未写入", node.id))?;
                    ensure!(
                        self.output.len() + content.len() + node.title.len() + 16
                            <= 64 * 1024 * 1024,
                        "合并后的内容过大"
                    );
                    if self.count > 0 {
                        self.output.push_str("\n\n");
                    }
                    self.count += 1;
                    if named && !self.v5 {
                        self.output.push_str("# file: ");
                        self.output.push_str(&node.title.replace(['\r', '\n'], " "));
                        self.output.push('\n');
                    }
                    self.output.push_str(content);
                }
                other => bail!("不支持的方案类型 {other}"),
            }
            self.visiting.remove(node.id.as_str());
            Ok(())
        }
    }
    let nodes = flatten(tree);
    let mut collector = Collector {
        nodes: nodes.iter().map(|&n| (n.id.as_str(), n)).collect(),
        contents,
        seen: HashSet::new(),
        visiting: HashSet::new(),
        output: String::new(),
        count: 0,
        v5,
        cascade: cfg.multi_chose_folder_switch_all,
        visits: 0,
    };
    for n in nodes {
        if target.map_or(n.on, |id| id == n.id) {
            collector.visit(n, false, 0)?;
        }
    }
    Ok(collector.output)
}
