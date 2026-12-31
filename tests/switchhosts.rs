use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Command, Stdio},
    thread,
};
use tempfile::TempDir;

struct Fixture(TempDir);

impl Fixture {
    fn new() -> Self {
        let tmp = Self(tempfile::tempdir().unwrap());
        tmp.put("hosts", "127.0.0.1 localhost\n");
        tmp
    }
    fn put(&self, path: &str, data: &str) {
        let file = self.0.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }
    fn json(&self, path: &str, value: Value) {
        self.put(path, &value.to_string())
    }
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.path().join(path)).unwrap()
    }
    fn value(&self, path: &str) -> Value {
        serde_json::from_str(&self.read(path)).unwrap()
    }
    fn cmd(&self, config: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_myhost"));
        cmd.current_dir(self.0.path())
            .args(["--config", config, "--hosts", "hosts"]);
        cmd
    }
    fn ok(&self, config: &str, args: &[&str]) -> String {
        let result = self.cmd(config).args(args).output().unwrap();
        assert!(
            result.status.success(),
            "{:?}: {}",
            args,
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap()
    }
    fn fail(&self, config: &str, args: &[&str]) {
        let result = self.cmd(config).args(args).output().unwrap();
        assert!(!result.status.success());
        assert!(!String::from_utf8_lossy(&result.stderr).contains("panicked"));
    }
    fn example(&self) {
        self.put("swh.json", include_str!("../examples/swh_data.json"));
    }
    fn potdb(&self) {
        self.json(
            "data/list/tree.json",
            json!([
                {"id":"a","title":"A","on":true,"unknown":[1,2]},
                {"id":"b","title":"B","on":false}
            ]),
        );
        self.json("data/collection/hosts/ids.json", json!(["8", "3", "2"]));
        self.json(
            "data/collection/hosts/data/3.json",
            json!({"_id":"3","id":"a","content":"::1 a.test","extra":true}),
        );
        self.json(
            "data/collection/hosts/data/8.json",
            json!({"_id":"8","id":"b","content":"::1 b.test"}),
        );
        self.json(
            "data/collection/hosts/data/2.json",
            json!({"_id":"2","id":"0","content":"# original"}),
        );
        self.json(
            "config/dict/cfg.json",
            json!({"choice_mode":1,"write_mode":"append"}),
        );
    }
}

#[test]
fn potdb_lookup_choice_metadata_export_and_new_record() {
    let f = Fixture::new();
    f.potdb();
    f.ok(".", &["enable", "B"]);
    assert!(!f.read("hosts").contains("a.test"));
    assert!(f.read("hosts").contains("b.test"));
    let tree = f.value("data/list/tree.json");
    assert_eq!(tree[0]["unknown"], json!([1, 2]));
    assert_eq!(tree[0]["on"], false);
    f.put("in", "::1 updated.test");
    f.ok("data", &["set", "a", "in"]);
    assert_eq!(f.value("data/collection/hosts/data/3.json")["extra"], true);
    assert!(!f.read("hosts").contains("updated.test"));
    let id = f.ok(".", &["add", "C", "--content", "::1 c.test"]);
    assert_eq!(
        f.value("data/collection/hosts/data/9.json")["id"],
        id.trim()
    );
    assert_eq!(f.value("data/collection/hosts/meta.json")["index"], 9);
    f.ok(".", &["export", "backup.json"]);
    assert_eq!(f.ok("backup.json", &["show", "C"]), "::1 c.test");
    assert_eq!(f.ok("backup.json", &["preview"]), f.read("hosts"));
    f.fail(".", &["export", "backup.json"]);
}

#[test]
fn backup_toggle_group_exclusive_folder_dry_run_and_recovery() {
    let f = Fixture::new();
    f.example();
    let original = f.read("hosts");
    let config = f.read("swh.json");
    let preview = f.ok("swh.json", &["--dry-run", "enable", "staging"]);
    assert!(preview.contains("192.0.2.20"));
    assert!(!preview.contains("127.0.0.1    api"));
    assert_eq!(f.read("hosts"), original);
    assert_eq!(f.read("swh.json"), config);
    f.ok("swh.json", &["enable", "staging"]);
    assert_eq!(f.read("hosts"), preview);
    f.ok("swh.json", &["apply"]);
    let history = f.ok("swh.json", &["history"]);
    assert_eq!(history.lines().count(), 1);
    f.ok("swh.json", &["only", "bundle"]);
    assert!(f.read("hosts").contains("# file: 本地开发"));
    assert!(f.read("hosts").contains("api.example.test"));
    assert!(!f.read("hosts").contains("192.0.2.20"));
    f.fail("swh.json", &["remove", "dev"]);
    let backup = Path::new(history.trim())
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    f.ok("swh.json", &["restore", backup]);
    assert_eq!(f.read("hosts"), original);
}

#[test]
fn v5_disk_nested_options_and_flat_backup() {
    let f = Fixture::new();
    f.json("manifest.json",json!({"format":"switchhosts-data","schemaVersion":1,"extra":33,"root":[
        {"id":"g","title":"组合","type":"group","on":true,"group":{"include":["a","b"]}},
        {"id":"a","title":"本地","on":true,"contentFile":"entries/a.hosts"},
        {"id":"b","type":"remote","on":false,"source":{"url":"https://example.invalid/","refreshIntervalSec":3600}}
    ]}));
    f.put("entries/a.hosts", "::1 one.test");
    f.put("entries/b.hosts", "::1 two.test");
    let out = f.ok(".", &["preview"]);
    assert_eq!(out.matches("one.test").count(), 1);
    assert!(out.contains("two.test"));
    assert_eq!(f.value("manifest.json")["extra"], 33);
    f.ok(".", &["toggle", "a"]);
    assert_eq!(f.read("hosts"), out);
    f.ok(".", &["export", "v5.json"]);
    assert_eq!(f.ok("v5.json", &["preview"]), out);
    f.ok("v5.json", &["disable", "g"]);
    assert_eq!(f.read("hosts"), "127.0.0.1 localhost\n");
    let backup = f.value("v5.json");
    assert_eq!(
        backup["manifest"]["root"][2]["source"]["refreshIntervalSec"],
        3600
    );
    assert_eq!(backup["manifest"]["extra"], 33);
}

#[test]
fn legacy_v3_preserves_inline_contents_and_unknown_fields() {
    let f = Fixture::new();
    f.json("v3.json",json!({"version":[3,5,0],"list":[{"id":"a","where":"local","content":"::1 legacy.test","ext":42}]}));
    f.ok("v3.json", &["enable", "a"]);
    assert!(f.read("hosts").contains("legacy.test"));
    assert_eq!(f.value("v3.json")["list"][0]["ext"], 42);
    f.ok("v3.json", &["remove", "a"]);
    assert_eq!(f.value("v3.json")["trashcan"][0]["data"]["id"], "a");
}

#[test]
fn reject_cycles_ambiguous_names_invalid_data_and_traversal() {
    let f = Fixture::new();
    let original = f.read("hosts");
    f.json(
        "bad.json",
        json!([
            {"id":"g","type":"group","title":"dup","include":["x"]},
            {"id":"x","type":"group","title":"dup","include":["g"]}
        ]),
    );
    f.fail("bad.json", &["toggle", "dup"]);
    f.fail("bad.json", &["enable", "g"]);
    f.json(
        "manifest.json",
        json!({"root":[{"id":"../hosts","on":true}]}),
    );
    f.fail(".", &["apply"]);
    f.put("bad.json", "{");
    f.fail("bad.json", &["apply"]);
    assert_eq!(f.read("hosts"), original);
}

#[cfg(unix)]
#[test]
fn config_commit_failure_rolls_back_hosts_and_earlier_writes() {
    let f = Fixture::new();
    f.potdb();
    let before = f.read("hosts");
    let original = f.read("data/list/tree.json");
    let target = f.0.path().join("data/list/tree.json");
    fs::rename(&target, target.with_extension("real")).unwrap();
    std::os::unix::fs::symlink("tree.real", &target).unwrap();
    f.fail(".", &["remove", "a"]);
    assert_eq!(f.read("hosts"), before);
    assert_eq!(f.read("data/list/tree.json"), original);
    assert!(!f.0.path().join("data/list/trashcan.json").exists());
}

#[test]
fn write_failure_keeps_configuration() {
    let f = Fixture::new();
    f.example();
    let original = f.read("swh.json");
    fs::remove_file(f.0.path().join("hosts")).unwrap();
    f.fail("swh.json", &["toggle", "dev"]);
    assert_eq!(f.read("swh.json"), original);
    assert!(!f.0.path().join("hosts").exists());
}

#[test]
fn remote_refresh_uses_new_content_and_preserves_cache_on_http_failure() {
    let f = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hosts", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        for status in ["200 OK", "500 Error"] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0; 2048];
            let _ = stream.read(&mut buf).unwrap();
            let body = "::1 remote.test";
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    f.json(
        "remote.json",
        json!([{"id":"sub","type":"remote","url":url,"on":true,"content":"old"}]),
    );
    f.ok("remote.json", &["refresh", "sub"]);
    assert!(f.read("hosts").contains("remote.test"));
    let state = f.read("remote.json");
    assert!(state.contains("last_refresh_ms"));
    f.fail("remote.json", &["refresh", "sub"]);
    assert_eq!(f.read("remote.json"), state);
    server.join().unwrap();
}

#[test]
fn authenticated_loopback_get_post_and_stale_edit() {
    let f = Fixture::new();
    f.example();
    let mut server = f
        .cmd("swh.json")
        .args(["serve", "--port", "0"])
        .env_remove("MYHOST_TOKEN")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut url = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut url)
        .unwrap();
    let (addr, token) = url
        .trim()
        .strip_prefix("http://")
        .unwrap()
        .split_once("/#")
        .unwrap();
    let send = |method: &str, path: &str, auth: &str, body: &str| {
        let mut s = TcpStream::connect(addr).unwrap();
        write!(s,"{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {auth}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        let mut response = String::new();
        s.read_to_string(&mut response).unwrap();
        response
    };
    let denied = send("GET", "/api/toggle?id=test", "invalid", "");
    let list = send("GET", "/api/list", token, "");
    let switched = send("GET", "/api/toggle?id=test", token, "");
    let stale = send(
        "POST",
        "/api/action",
        token,
        r#"{"action":"set","id":"test","expected":"stale","content":"wrong"}"#,
    );
    // The status bar must still work if the profile is temporarily unreadable.
    f.put("swh.json", "invalid JSON");
    let private = send("GET", "/api/memory", "invalid", "");
    let memory = send("GET", "/api/memory", token, "");
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(private.starts_with("HTTP/1.1 401"));
    assert!(memory.starts_with("HTTP/1.1 200"));
    let sample: Value = serde_json::from_str(memory.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(sample["pid"], server.id());
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert!(sample["rss_bytes"].as_u64().is_some_and(|bytes| bytes > 0));
    assert!(denied.starts_with("HTTP/1.1 401"));
    assert!(list.contains("本地开发"));
    assert!(switched.ends_with("\r\n\r\nok"));
    assert!(stale.starts_with("HTTP/1.1 400"));
    assert!(f.read("hosts").contains("192.0.2.11"));
}

#[test]
fn sparse_potdb_and_numeric_references_are_supported() {
    let f = Fixture::new();
    f.json(
        "sparse.json",
        json!({"version":[4,2],"data":{"list":{"tree":[
        {"id":42,"title":"数字 ID","on":true},
        {"id":43,"title":"空白","on":false},
        {"id":44,"type":"group","include":[42,43]}
    ]},"collection":{"hosts":{"data":[{"id":42,"_id":"9","content":"::1 numeric.test"}]}}}}),
    );
    assert!(
        f.ok("sparse.json", &["show", "44"])
            .contains("numeric.test")
    );
    f.put("new", "::1 numeric2.test");
    f.ok("sparse.json", &["set", "43", "new"]);
    assert_eq!(f.ok("sparse.json", &["show", "43"]), "::1 numeric2.test");
    f.ok("sparse.json", &["set", "42", "new"]);
    assert_eq!(
        f.value("sparse.json")["data"]["collection"]["hosts"]["data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    f.json(
        "incomplete.json",
        json!({"version":[4],"data":{"list":{"tree":[{"id":"a","on":true}]}}}),
    );
    f.fail("incomplete.json", &["apply"]);
}

#[test]
fn creates_and_edits_empty_backup_and_respects_write_mode() {
    let f = Fixture::new();
    f.ok(".", &["init", "empty.json"]);
    let id = f.ok(
        "empty.json",
        &["add", "开发", "--content", "::1 example.test"],
    );
    f.ok("empty.json", &["enable", id.trim(), "--mode", "overwrite"]);
    assert_eq!(f.read("hosts"), "::1 example.test\n");
    f.fail("empty.json", &["disable", id.trim(), "--mode", "overwrite"]);
    assert_eq!(f.read("hosts"), "::1 example.test\n");
    assert_eq!(f.value("empty.json")["data"]["list"]["tree"][0]["on"], true);
}

#[test]
fn pending_download_releases_lock_and_cannot_overwrite_a_later_edit() {
    let f = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/hosts", listener.local_addr().unwrap());
    f.json(
        "remote.json",
        json!([
            {"id":"sub","type":"remote","url":url,"on":true,"content":"::1 old.test"},
            {"id":"local","type":"local","on":false,"content":"::1 local.test"}
        ]),
    );
    let mut refresh = f
        .cmd("remote.json")
        .args(["refresh", "sub"])
        .env("no_proxy", "127.0.0.1")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut stream, _) = listener.accept().unwrap();
    let mut buf = [0; 2048];
    assert!(stream.read(&mut buf).unwrap() > 0);
    let switch = f
        .cmd("remote.json")
        .args(["enable", "local"])
        .output()
        .unwrap();
    let body = "::1 remote.test";
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    drop(stream);
    assert!(!refresh.wait().unwrap().success());
    let mut error = String::new();
    refresh
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut error)
        .unwrap();
    assert!(switch.status.success());
    assert!(error.contains("其他程序修改"), "{error}");
    assert_eq!(f.value("remote.json")[1]["on"], true);
    assert!(f.read("hosts").contains("local.test"));
    assert!(!f.read("hosts").contains("remote.test"));
    assert_eq!(f.value("remote.json")[0]["content"], "::1 old.test");
}
