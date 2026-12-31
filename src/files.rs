use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::{self, File, TryLockError},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

pub const SYSTEM_HOSTS: &str = "/etc/hosts";

#[derive(Clone, Copy, PartialEq)]
pub enum Access {
    Direct,
    Terminal,
    #[cfg(target_os = "macos")]
    Dialog,
}

pub fn lock(dir: &Path) -> Result<File> {
    fs::create_dir_all(dir)?;
    let f = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("lock"))?;
    let start = Instant::now();
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(2) => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(TryLockError::WouldBlock) => bail!("其他操作仍在保存配置，请稍后重试"),
            Err(TryLockError::Error(e)) => return Err(e).context("无法锁定配置文件"),
        }
    }
}

pub fn atomic(path: &Path, text: &str) -> Result<()> {
    let parent = path.parent().context("缺少父目录")?;
    fs::create_dir_all(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(text.as_bytes())?;
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(meta.is_file(), "拒绝替换非常规文件 {}", path.display());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, fchown};
            let created = temp.as_file().metadata()?;
            if created.uid() != meta.uid() || created.gid() != meta.gid() {
                fchown(temp.as_file(), Some(meta.uid()), Some(meta.gid()))?;
            }
        }
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

pub fn create(path: &Path, text: &str) -> Result<()> {
    let mut temp = NamedTempFile::new_in(path.parent().context("无效路径")?)?;
    temp.write_all(text.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)
        .with_context(|| format!("无法新建 {}，请检查路径或文件是否已存在", path.display()))?;
    Ok(())
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("读取 {} 失败", path.display())),
    }
}

// All inputs are rechecked after a possible network fetch or sudo prompt.
// Never elevate the HTTP server or write user-controlled configuration as root.
#[derive(Default)]
pub struct Files {
    original: BTreeMap<PathBuf, Option<String>>,
    writes: BTreeMap<PathBuf, String>,
}

impl Files {
    pub fn load(&mut self, path: &Path) -> Result<Option<&str>> {
        if !self.original.contains_key(path) {
            self.original.insert(path.to_owned(), read(path)?);
        }
        Ok(self.original[path].as_deref())
    }
    pub fn json(&mut self, path: &Path) -> Result<Value> {
        let raw = self
            .load(path)?
            .with_context(|| format!("找不到 {}", path.display()))?;
        serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .with_context(|| format!("JSON 解析失败 {}", path.display()))
    }
    pub fn stage(&mut self, path: &Path, content: String) -> Result<()> {
        if self.load(path)? != Some(&content) {
            self.writes.insert(path.to_owned(), content);
        }
        Ok(())
    }
    pub fn stage_json(&mut self, path: &Path, data: &impl serde::Serialize) -> Result<()> {
        self.stage(path, serde_json::to_string_pretty(data)?)
    }

    fn verify(&self) -> Result<()> {
        for (path, expected) in &self.original {
            ensure!(
                read(path)? == *expected,
                "{} 已被其他程序修改，请重新加载",
                path.display()
            );
        }
        Ok(())
    }

    pub fn commit(
        self,
        hosts: &Path,
        system: Option<(&str, &str)>,
        access: Access,
        lock_dir: &Path,
        state: &Path,
    ) -> Result<()> {
        let host_path = hosts.canonicalize().unwrap_or_else(|_| hosts.to_path_buf());
        ensure!(
            !self.original.contains_key(&host_path),
            "hosts 不能与配置文件相同"
        );
        let change = system.filter(|(old, new)| old != new);
        // Waiting for the human (and fetching subscriptions) must never
        // monopolize the lock. Revalidate the snapshot after that wait.
        let mut writer = Writer::prepare(
            hosts,
            if change.is_some() {
                access
            } else {
                Access::Direct
            },
        )?;
        let _lock = lock(lock_dir)?;
        self.verify()?;
        if let Some((old, new)) = change {
            ensure!(
                read(hosts)?.as_deref() == Some(old),
                "等待期间 hosts 已被修改，请重新加载"
            );
            let backup = state.join("history");
            fs::create_dir_all(&backup)?;
            let file = backup.join(format!(
                "{}.hosts",
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
            ));
            create(&file, old)?;
            writer.replace(hosts, old, new)?;
        }

        let mut done = Vec::new();
        let saved = (|| -> Result<()> {
            if change.is_some() {
                self.verify()?;
            }
            for (path, text) in &self.writes {
                atomic(path, text).with_context(|| format!("保存 {} 失败", path.display()))?;
                done.push(path);
            }
            Ok(())
        })();
        if let Err(err) = saved {
            let mut errors = Vec::new();
            for path in done.into_iter().rev() {
                let result = match &self.original[path] {
                    Some(old) => atomic(path, old),
                    None => fs::remove_file(path).map_err(Into::into),
                };
                if let Err(e) = result {
                    errors.push(e.to_string());
                }
            }
            if let Some((old, new)) = change
                && let Err(e) = writer.replace(hosts, new, old)
            {
                errors.push(e.to_string());
            }
            if !errors.is_empty() {
                bail!("{err:#}；回滚失败 {errors:?}，请检查 {}", state.display());
            }
            return Err(err);
        }
        if change.is_some()
            && let Ok(history) = backups(state)
        {
            for old in history.into_iter().skip(50) {
                let _ = fs::remove_file(old);
            }
        }
        Ok(())
    }
}

pub fn backups(state: &Path) -> Result<Vec<PathBuf>> {
    let dir = state.join("history");
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let p = entry?.path();
        if p.extension().is_some_and(|s| s == "hosts")
            && p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.parse::<u64>().is_ok())
        {
            paths.push(p);
        }
    }
    paths.sort_by(|a, b| b.cmp(a));
    Ok(paths)
}

enum Writer {
    Direct,
    Terminal,
    #[cfg(target_os = "macos")]
    Dialog(crate::macos::Session),
}

impl Writer {
    fn prepare(path: &Path, access: Access) -> Result<Self> {
        ensure!(
            access == Access::Direct || path == Path::new(SYSTEM_HOSTS),
            "管理员授权只允许写入 /etc/hosts"
        );
        match access {
            Access::Direct => Ok(Self::Direct),
            Access::Terminal => {
                ensure!(
                    Command::new("/usr/bin/sudo").arg("-v").status()?.success(),
                    "终端授权失败或已取消"
                );
                Ok(Self::Terminal)
            }
            #[cfg(target_os = "macos")]
            Access::Dialog => Ok(Self::Dialog(crate::macos::Session::authorize()?)),
        }
    }

    fn replace(&mut self, path: &Path, old: &str, new: &str) -> Result<()> {
        match self {
            Self::Direct => return replace_local(path, old, new),
            #[cfg(target_os = "macos")]
            Self::Dialog(session) => return session.replace(old, new),
            Self::Terminal => {}
        }
        let mut child = Command::new("/usr/bin/sudo")
            .arg("-n")
            .arg(std::env::current_exe()?)
            .arg("write-system-hosts")
            .stdin(Stdio::piped())
            .spawn()?;
        let sent = serde_json::to_writer(child.stdin.take().unwrap(), &(old, new));
        ensure!(child.wait()?.success(), "管理员写入失败，请检查终端授权");
        sent?;
        Ok(())
    }
}

pub fn replace_local(path: &Path, old: &str, new: &str) -> Result<()> {
    ensure!(
        read(path)?.as_deref() == Some(old),
        "hosts 已被其他程序修改或不存在"
    );
    ensure!(!new.contains('\0'), "hosts 包含 NUL 字符");
    atomic(path, new)
        .with_context(|| format!("无法写入 {}，系统 hosts 可使用 --sudo 选项", path.display()))
}

pub fn write_system_hosts() -> Result<()> {
    let (old, new): (String, String) = serde_json::from_reader(io::stdin().lock())?;
    replace_local(Path::new(SYSTEM_HOSTS), &old, &new)
}
