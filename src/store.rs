use crate::{
    files::Files,
    model::{self, Node, Settings},
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    PotDb,
    Manifest,
    Backup4,
    Backup5,
    Inline,
    Array,
}

pub struct Store {
    pub tree: Vec<Node>,
    pub cfg: Settings,
    pub contents: HashMap<String, String>,
    pub files: Files,
    layout: Layout,
    path: PathBuf,
    envelope: Value,
    records: HashMap<String, PathBuf>,
    dirty: HashSet<String>,
}

fn valid_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty() && !id.contains(['/', '\\', '\0']) && !id.contains(".."),
        "无效方案 ID"
    );
    Ok(())
}

fn read_optional(files: &mut Files, path: &Path, default: Value) -> Result<Value> {
    if files.load(path)?.is_some() {
        files.json(path)
    } else {
        Ok(default)
    }
}

// Both the PotDB directory and the v4 export use record.id for a profile,
// not record._id (the numeric filename). Only consult the live ids index.
// https://github.com/oldj/SwitchHosts/blob/master/src-tauri/src/migration/potdb.rs
impl Store {
    pub fn open(input: &Path) -> Result<Self> {
        Self::load(input, true)
    }

    // For directory-backed stores, listing and scheduler checks need only the
    // tree and preferences, even for subscriptions with millions of records.
    pub fn catalog(input: &Path) -> Result<Self> {
        Self::load(input, false)
    }

    fn load(input: &Path, with_content: bool) -> Result<Self> {
        let mut files = Files::default();
        let path = if input.is_dir() {
            [
                "manifest.json",
                "data/list/tree.json",
                "list/tree.json",
                "data.json",
            ]
            .iter()
            .map(|s| input.join(s))
            .find(|p| p.is_file())
            .context("目录中未找到 SwitchHosts 配置")?
        } else {
            input.to_path_buf()
        };
        let mut envelope = files.json(&path)?;
        let layout = if envelope.is_array() && path.ends_with("list/tree.json") {
            Layout::PotDb
        } else if envelope["format"] == "switchhosts-backup" {
            Layout::Backup5
        } else if envelope["format"] == "switchhosts-data" || envelope["root"].is_array() {
            Layout::Manifest
        } else if envelope.pointer("/data/list/tree").is_some() {
            Layout::Backup4
        } else if envelope["list"].is_array() {
            Layout::Inline
        } else if envelope.is_array() {
            Layout::Array
        } else {
            bail!("不支持的 SwitchHosts 数据格式")
        };
        match layout {
            Layout::Manifest | Layout::Backup5 => {
                ensure!(
                    envelope.get("schemaVersion").is_none_or(|v| v == 1),
                    "无法识别 v5 schemaVersion"
                );
                if layout == Layout::Backup5 {
                    ensure!(
                        envelope
                            .pointer("/manifest/root")
                            .is_some_and(Value::is_array)
                            && envelope["entries"].is_object(),
                        "备份缺少 manifest.root 或 entries"
                    );
                }
            }
            Layout::Backup4 => {
                ensure!(
                    envelope["data"]["list"]["tree"].is_array(),
                    "无效的 v4 方案树"
                );
                if let Some(hosts) = envelope.pointer("/data/collection/hosts") {
                    ensure!(
                        hosts.is_object() && hosts.get("meta").is_none_or(Value::is_object),
                        "无效的 hosts 集合"
                    );
                }
            }
            _ => {}
        }
        let parent = path.parent().context("无效配置路径")?;
        let mut records = HashMap::new();
        let mut contents = HashMap::new();
        let mut cfg = json!({});
        let mut sparse = false;
        let mut tree_json = match layout {
            Layout::PotDb => {
                let data = parent.parent().context("无效的 data 目录")?;
                let config = data.parent().unwrap_or(data).join("config/dict/cfg.json");
                cfg = read_optional(&mut files, &config, cfg)?;
                if with_content {
                    let dir = data.join("collection/hosts");
                    let ids_file = dir.join("ids.json");
                    sparse = files.load(&ids_file)?.is_some();
                    let ids = read_optional(&mut files, &ids_file, json!([]))?;
                    for key in ids.as_array().context("损坏的 ids.json")? {
                        let key = key.as_str().context("无效的 PotDB 索引")?;
                        valid_id(key)?;
                        let file = dir.join(format!("data/{key}.json"));
                        let record = files.json(&file)?;
                        let id = read_record(&record, &mut contents)?;
                        records.insert(id, file);
                    }
                }
                envelope.take()
            }
            Layout::Manifest => {
                cfg = read_optional(&mut files, &parent.join("internal/config.json"), cfg)?;
                envelope["root"].take()
            }
            Layout::Backup4 => {
                let records = &envelope["data"]["collection"]["hosts"]["data"];
                if with_content && let Some(records) = records.as_array() {
                    sparse = true;
                    for record in records {
                        read_record(record, &mut contents)?;
                    }
                }
                envelope["data"]["list"]["tree"].take()
            }
            Layout::Backup5 => envelope["manifest"]["root"].take(),
            Layout::Inline => envelope["list"].take(),
            Layout::Array => envelope.take(),
        };
        normalize_ids(&mut tree_json);
        let tree: Vec<Node> = serde_json::from_value(tree_json).context("解析方案树失败")?;
        let mut ids = HashSet::new();
        for n in model::flatten(&tree) {
            valid_id(&n.id)?;
            ensure!(ids.insert(&n.id), "重复的方案 ID {}", n.id);
            if !with_content || n.system() || !matches!(n.kind(), "local" | "remote") {
                continue;
            }
            let content = match layout {
                Layout::Manifest => files.load(&parent.join(format!("entries/{}.hosts", n.id)))?,
                Layout::Backup5 => envelope["entries"][&n.id].as_str(),
                Layout::Array | Layout::Inline => n.fields.get("content").and_then(Value::as_str),
                _ => None,
            };
            if let Some(text) = content {
                contents.insert(n.id.clone(), text.into());
            } else if sparse || layout == Layout::Inline {
                // Empty v4 profiles have no corresponding PotDB row until edited.
                contents.entry(n.id.clone()).or_default();
            } else if matches!(layout, Layout::Backup4 | Layout::Backup5) {
                bail!("备份缺少方案内容 {}", n.id);
            }
        }
        Ok(Self {
            tree,
            path,
            files,
            cfg: serde_json::from_value(cfg)?,
            layout,
            contents,
            envelope,
            records,
            dirty: HashSet::new(),
        })
    }

    pub fn v5(&self) -> bool {
        matches!(self.layout, Layout::Manifest | Layout::Backup5)
    }

    pub fn aggregate(&self, target: Option<&str>) -> Result<String> {
        model::aggregate(&self.tree, &self.contents, &self.cfg, self.v5(), target)
    }

    pub fn update(&mut self, id: &str, text: String) -> Result<()> {
        ensure!(!text.contains('\0'), "方案中不能包含 NUL 字符");
        if self.contents.get(id) != Some(&text) {
            self.contents.insert(id.into(), text);
            self.dirty.insert(id.into());
        }
        Ok(())
    }

    pub fn add(&mut self, spec: crate::app::NewProfile) -> Result<String> {
        let crate::app::NewProfile {
            title,
            kind,
            parent,
            url,
            interval,
            include,
            content: text,
        } = spec;
        let kind = kind.as_str();
        ensure!(
            !title.trim().is_empty() && !title.contains(['\n', '\r']),
            "请输入有效名称"
        );
        ensure!(
            matches!(kind, "local" | "remote" | "folder" | "group"),
            "类型错误"
        );
        let id = crate::random_id()?;
        let mut item = json!({"id":id, "title":title.trim(),"on":false,"type":kind});
        if kind == "remote" {
            let url = url.context("远程方案需要 URL")?;
            ensure!(
                url.starts_with("https://") || url.starts_with("http://"),
                "仅支持 HTTP(S)"
            );
            if self.layout == Layout::Manifest {
                item["source"] = json!({"url":url,"refreshIntervalSec":interval});
            } else {
                item["url"] = json!(url);
                item["refresh_interval"] = json!(interval);
            }
        }
        if kind == "group" {
            let members = include
                .iter()
                .map(|s| model::resolve(&self.tree, s).map(|n| n.id.clone()))
                .collect::<Result<Vec<_>>>()?;
            if self.layout == Layout::Manifest {
                item["group"] = json!({"include":members});
            } else {
                item["include"] = json!(members);
            }
        }
        if matches!(kind, "local" | "remote") {
            if self.layout == Layout::Manifest {
                item["contentFile"] = json!(format!("entries/{id}.hosts"));
            }
            self.update(&id, text)?;
        }
        if self.layout == Layout::Inline && self.envelope["version"][0] == 3 {
            item["where"] = json!(kind);
            item.as_object_mut().unwrap().remove("type");
            if kind == "remote" {
                item["refresh_interval"] = json!(interval / 3600);
            }
        }
        let dest = if let Some(parent) = parent {
            let folder = model::find_mut(&mut self.tree, &parent).context("不存在的父目录")?;
            ensure!(folder.kind() == "folder", "父节点必须是文件夹");
            &mut folder.children
        } else {
            &mut self.tree
        };
        dest.push(serde_json::from_value(item)?);
        Ok(id)
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        ensure!(
            !model::flatten(&self.tree)
                .iter()
                .any(|n| n.includes().any(|item| item == id)),
            "该方案仍被组合引用"
        );
        fn take(
            nodes: &mut Vec<Node>,
            id: &str,
            parent: Option<String>,
        ) -> Option<(Node, Option<String>)> {
            if let Some(idx) = nodes.iter().position(|n| n.id == id) {
                return Some((nodes.remove(idx), parent));
            }
            nodes
                .iter_mut()
                .find_map(|n| take(&mut n.children, id, Some(n.id.clone())))
        }
        let (mut item, parent) = take(&mut self.tree, id, None).context("未找到方案")?;
        ensure!(item.children.is_empty(), "请先移除文件夹中的条目");
        item.on = false;
        let row = json!({"data":item,"parent_id":parent,"add_time_ms":chrono::Utc::now().timestamp_millis()});
        let dir = self.path.parent().unwrap();
        let (mut trash, location) = match self.layout {
            Layout::PotDb => {
                let path = dir.join("trashcan.json");
                (
                    read_optional(&mut self.files, &path, json!([]))?,
                    Some(path),
                )
            }
            Layout::Manifest => {
                let path = dir.join("trashcan.json");
                (
                    read_optional(
                        &mut self.files,
                        &path,
                        json!({"format":"switchhosts-trashcan","schemaVersion":1,"items":[]}),
                    )?,
                    Some(path),
                )
            }
            Layout::Backup4 => (self.envelope["data"]["list"]["trashcan"].take(), None),
            Layout::Backup5 | Layout::Inline => (self.envelope["trashcan"].take(), None),
            Layout::Array => bail!("纯数组没有回收站，请手动移除条目"),
        };
        if trash.is_null() {
            trash = if self.v5() {
                json!({"format":"switchhosts-trashcan","schemaVersion":1,"items":[]})
            } else {
                json!([])
            };
        }
        let items = if self.v5() {
            ensure!(trash.is_object(), "回收站格式无效");
            &mut trash["items"]
        } else {
            &mut trash
        };
        items.as_array_mut().context("回收站格式无效")?.push(row);
        if let Some(path) = location {
            self.files.stage_json(&path, &trash)?;
        } else if self.layout == Layout::Backup4 {
            self.envelope["data"]["list"]["trashcan"] = trash;
        } else {
            self.envelope["trashcan"] = trash;
        }
        Ok(())
    }

    fn new_record(&mut self, id: &str) -> Result<PathBuf> {
        let dir = self
            .path
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("collection/hosts");
        let ids_path = dir.join("ids.json");
        let meta_path = dir.join("meta.json");
        let mut ids = read_optional(&mut self.files, &ids_path, json!([]))?;
        let mut meta = read_optional(&mut self.files, &meta_path, json!({}))?;
        ensure!(meta.is_object(), "无效的 PotDB 元数据");
        let mut index = next_index(&ids, &meta)?;
        while dir.join(format!("data/{index}.json")).exists() {
            index = index.checked_add(1).context("索引超出范围")?;
        }
        meta["index"] = json!(index);
        ids.as_array_mut().unwrap().push(json!(index.to_string()));
        self.files.stage_json(&ids_path, &ids)?;
        self.files.stage_json(&meta_path, &meta)?;
        let record = dir.join(format!("data/{index}.json"));
        self.records.insert(id.into(), record.clone());
        Ok(record)
    }

    // Operations mutate at most one content record and the tree in a transaction.
    pub fn prepare(mut self) -> Result<Files> {
        for id in std::mem::take(&mut self.dirty) {
            match self.layout {
                Layout::PotDb => {
                    let path = match self.records.get(&id) {
                        Some(p) => p.clone(),
                        None => self.new_record(&id)?,
                    };
                    let mut doc = read_optional(
                        &mut self.files,
                        &path,
                        json!({"id":id,"_id":path.file_stem().unwrap().to_str()}),
                    )?;
                    doc["content"] = json!(self.contents[&id]);
                    self.files.stage_json(&path, &doc)?;
                }
                Layout::Manifest => {
                    let path = self
                        .path
                        .parent()
                        .unwrap()
                        .join(format!("entries/{id}.hosts"));
                    self.files
                        .stage(&path, self.contents.remove(&id).unwrap())?;
                }
                Layout::Backup4 => {
                    let collection = &mut self.envelope["data"]["collection"]["hosts"];
                    if collection.is_null() {
                        *collection = json!({"data":[],"meta":{},"index_keys":[]});
                    }
                    let records = collection["data"].as_array().context("损坏的 hosts 集合")?;
                    if let Some(i) = records
                        .iter()
                        .position(|v| id_string(&v["id"]).as_ref() == Some(&id))
                    {
                        collection["data"][i]["content"] = json!(self.contents[&id]);
                    } else {
                        let ids = Value::Array(records.iter().map(|r| r["_id"].clone()).collect());
                        let index = next_index(&ids, &collection["meta"])?;
                        collection["meta"]["index"] = json!(index);
                        collection["data"].as_array_mut().unwrap().push(
                            json!({"_id":index.to_string(),"id":id,"content":self.contents[&id]}),
                        );
                    }
                }
                Layout::Backup5 => self.envelope["entries"][&id] = json!(self.contents[&id]),
                Layout::Inline | Layout::Array => {
                    let n = model::find_mut(&mut self.tree, &id).context("找不到方案")?;
                    n.fields.insert("content".into(), json!(self.contents[&id]));
                }
            }
        }
        let tree = serde_json::to_value(self.tree)?;
        match self.layout {
            Layout::PotDb | Layout::Array => self.envelope = tree,
            Layout::Manifest => self.envelope["root"] = tree,
            Layout::Backup4 => self.envelope["data"]["list"]["tree"] = tree,
            Layout::Backup5 => self.envelope["manifest"]["root"] = tree,
            Layout::Inline => self.envelope["list"] = tree,
        }
        self.files.stage_json(&self.path, &self.envelope)?;
        Ok(self.files)
    }

    pub fn export(mut self) -> Result<Value> {
        let tree = serde_json::to_value(&self.tree)?;
        match self.layout {
            Layout::PotDb => {
                let data = self.path.parent().unwrap().parent().unwrap();
                let mut records = Vec::new();
                let dir = data.join("collection/hosts");
                let ids = read_optional(&mut self.files, &dir.join("ids.json"), json!([]))?;
                for key in ids.as_array().context("无效的 PotDB 索引")? {
                    let key = key.as_str().context("无效的 PotDB 索引")?;
                    valid_id(key)?;
                    records.push(self.files.json(&dir.join(format!("data/{key}.json")))?);
                }
                let trash =
                    read_optional(&mut self.files, &data.join("list/trashcan.json"), json!([]))?;
                let meta = read_optional(
                    &mut self.files,
                    &data.join("collection/hosts/meta.json"),
                    json!({}),
                )?;
                Ok(
                    json!({"version":[4,2,0,6105],"data":{"dict":{},"list":{"tree":tree,"trashcan":trash},"set":{},
                    "collection":{"hosts":{"data":records,"meta":meta,"index_keys":[]}}}}),
                )
            }
            Layout::Manifest => {
                self.envelope["root"] = tree;
                let trash = read_optional(
                    &mut self.files,
                    &self.path.parent().unwrap().join("trashcan.json"),
                    json!({"format":"switchhosts-trashcan","schemaVersion":1,"items":[]}),
                )?;
                Ok(
                    json!({"format":"switchhosts-backup","schemaVersion":1,"version":[5,0,0,0],
                    "exportedAt":chrono::Utc::now().to_rfc3339(),"manifest":self.envelope,"entries":self.contents,"trashcan":trash}),
                )
            }
            Layout::Backup4 => {
                self.envelope["data"]["list"]["tree"] = tree;
                Ok(self.envelope)
            }
            Layout::Backup5 => {
                self.envelope["manifest"]["root"] = tree;
                Ok(self.envelope)
            }
            Layout::Inline => {
                self.envelope["list"] = tree;
                Ok(self.envelope)
            }
            Layout::Array => Ok(tree),
        }
    }
}

fn id_string(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

// Old exports also used numeric identifiers. Normalize both ends of a reference.
fn normalize_ids(tree: &mut Value) {
    let Some(nodes) = tree.as_array_mut() else {
        return;
    };
    for node in nodes {
        if node["id"].is_number() {
            node["id"] = json!(node["id"].to_string());
        }
        for ptr in ["/include", "/group/include"] {
            if let Some(Value::Array(refs)) = node.pointer_mut(ptr) {
                for id in refs {
                    if id.is_number() {
                        *id = json!(id.to_string());
                    }
                }
            }
        }
        if let Some(children) = node.get_mut("children") {
            normalize_ids(children);
        }
    }
}

fn read_record(record: &Value, contents: &mut HashMap<String, String>) -> Result<String> {
    let id = id_string(&record["id"]).context("无效的 hosts 记录 ID")?;
    let content = record["content"].as_str().context("hosts 记录缺少文本")?;
    ensure!(
        contents.insert(id.clone(), content.into()).is_none(),
        "重复的 hosts 记录 {id}"
    );
    Ok(id)
}

fn next_index(ids: &Value, meta: &Value) -> Result<u64> {
    let max = ids
        .as_array()
        .context("无效索引")?
        .iter()
        .filter_map(|s| s.as_str()?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    max.max(meta["index"].as_u64().unwrap_or(0))
        .checked_add(1)
        .context("索引超出范围")
}
