//! Request macOS authorization without taking the configuration lock. The
//! short-lived helper connects only after authorization, and receives no
//! content until the caller has locked and revalidated the original files.
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::Permissions,
    io::{self, BufRead, BufReader, BufWriter, Write},
    net::Shutdown,
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::Path,
    process::{Child, Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

const PROMPT_TIMEOUT: Duration = Duration::from_secs(60);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
static PROMPT: Mutex<()> = Mutex::new(());

// Pass arguments separately and quote both paths. Hosts content and credentials
// never appear in AppleScript or command arguments.
// https://developer.apple.com/library/archive/technotes/tn2065/_index.html
const AUTHORIZE: &str = r#"on run argv
    set helper to quoted form of (item 1 of argv)
    set endpoint to quoted form of (item 2 of argv)
    set cmd to "exec " & helper & " write-system-hosts --socket " & endpoint
    do shell script cmd with administrator privileges
end run"#;

pub struct Session {
    socket: BufReader<UnixStream>,
    child: Child,
}

fn configure(stream: &UnixStream) -> io::Result<()> {
    // On Darwin an accepted socket can inherit O_NONBLOCK from the listener.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(())
}

fn wait_for_helper(
    listener: &UnixListener,
    child: &mut Child,
    timeout: Duration,
) -> Result<UnixStream> {
    let start = Instant::now();
    listener.set_nonblocking(true)?;
    loop {
        match listener.accept() {
            Ok((socket, _)) => return Ok(socket),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        if child.try_wait()?.is_some() {
            bail!("系统授权已取消或未能启动写入程序，未修改 hosts");
        }
        if start.elapsed() >= timeout {
            bail!("等待 macOS 授权超时，未修改 hosts，请重试");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

impl Session {
    pub fn authorize() -> Result<Self> {
        let _pending = PROMPT
            .try_lock()
            .map_err(|_| anyhow::anyhow!("已有请求正在等待 macOS 授权，请先处理系统弹窗"))?;
        // A short, private path also fits Darwin's sockaddr_un limit.
        let dir = tempfile::Builder::new()
            .prefix("myhost-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let endpoint = dir.path().join("writer");
        let listener = UnixListener::bind(&endpoint)?;
        let mut child = Command::new("/usr/bin/osascript")
            .args(["-e", AUTHORIZE])
            .arg(std::env::current_exe()?)
            .arg(&endpoint)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .context("无法打开 macOS 授权弹窗")?;
        match wait_for_helper(&listener, &mut child, PROMPT_TIMEOUT).and_then(|s| {
            configure(&s)?;
            Ok(BufReader::new(s))
        }) {
            Ok(socket) => Ok(Self { socket, child }),
            Err(err) => {
                // Invalidate the endpoint before killing osascript. Even a
                // delayed authorization cannot apply an abandoned request.
                drop(listener);
                let _ = child.kill();
                let _ = child.wait();
                Err(err)
            }
        }
    }

    pub fn replace(&mut self, old: &str, new: &str) -> Result<()> {
        exchange(&mut self.socket, old, new)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.socket.get_ref().shutdown(Shutdown::Both);
        let _ = self.child.wait();
    }
}

fn exchange(stream: &mut BufReader<UnixStream>, old: &str, new: &str) -> Result<()> {
    let mut out = BufWriter::new(stream.get_ref());
    serde_json::to_writer(&mut out, &(old, new))?;
    out.flush()?;
    drop(out);
    let mut reply = String::new();
    ensure!(
        stream.read_line(&mut reply)? > 0,
        "系统写入程序意外退出，请核对 hosts"
    );
    if let Some(err) = serde_json::from_str::<Option<String>>(&reply)? {
        bail!("{err}");
    }
    Ok(())
}

pub fn helper(endpoint: &Path) -> Result<()> {
    handle(UnixStream::connect(endpoint)?, |old, new| {
        crate::files::replace_local(Path::new(crate::files::SYSTEM_HOSTS), old, new)
    })
}

fn handle(socket: UnixStream, write: impl Fn(&str, &str) -> Result<()>) -> Result<()> {
    // Darwin rejects setsockopt on a disconnected stream with EINVAL.
    // Cancellation before the request is sent needs no response or write.
    if let Err(err) = configure(&socket) {
        if socket.peer_addr().is_err() {
            return Ok(());
        }
        return Err(err.into());
    }
    let reader = BufReader::new(socket);
    let mut output = reader.get_ref().try_clone()?;
    let mut requests =
        serde_json::Deserializer::from_reader(reader).into_iter::<(String, String)>();
    let Some(request) = requests.next() else {
        return Ok(());
    };
    let (old, new) = request?;
    let result = write(&old, &new);
    respond(&mut output, &result)?;
    result?;
    // Only the inverse operation is allowed if committing the tree fails.
    if let Some(request) = requests.next() {
        let (expected, restore) = request?;
        ensure!(
            expected == new && restore == old,
            "回滚数据和本次写入不匹配"
        );
        let result = write(&new, &old);
        respond(&mut output, &result)?;
        result?;
    }
    Ok(())
}

fn respond(output: &mut UnixStream, result: &Result<()>) -> Result<()> {
    serde_json::to_writer(
        &mut *output,
        &result.as_ref().err().map(|e| format!("{e:#}")),
    )?;
    output.write_all(b"\n")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn writer_can_commit_and_undo_only_the_same_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts");
        fs::write(&path, "original\n").unwrap();
        let (client, server) = UnixStream::pair().unwrap();
        configure(&client).unwrap();
        let mut client = BufReader::new(client);
        let target = path.clone();
        let worker = thread::spawn(move || {
            handle(server, |old, new| {
                crate::files::replace_local(&target, old, new)
            })
        });
        let new = "127.0.0.1 local.test\n".repeat(12000);
        exchange(&mut client, "original\n", &new).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), new);
        exchange(&mut client, &new, "original\n").unwrap();
        worker.join().unwrap().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "original\n");
    }

    #[test]
    fn disconnect_before_commit_never_writes() {
        let (client, server) = UnixStream::pair().unwrap();
        drop(client);
        handle(server, |_, _| panic!("cancelled request wrote hosts")).unwrap();
    }

    #[test]
    fn cancelled_and_expired_prompts_return_clear_errors() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let listener = UnixListener::bind(dir.path().join("test")).unwrap();
        let mut cancelled = Command::new("/usr/bin/false").spawn().unwrap();
        let error = wait_for_helper(&listener, &mut cancelled, Duration::from_secs(2)).unwrap_err();
        assert!(error.to_string().contains("取消"));
        cancelled.wait().unwrap();
        let mut delayed = Command::new("/bin/sleep").arg("2").spawn().unwrap();
        let error =
            wait_for_helper(&listener, &mut delayed, Duration::from_millis(70)).unwrap_err();
        let _ = delayed.kill();
        delayed.wait().unwrap();
        assert!(error.to_string().contains("超时"));
    }
}
