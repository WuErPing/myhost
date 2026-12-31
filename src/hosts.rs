use anyhow::{Result, ensure};
use std::collections::HashSet;

const START: &str = "# --- SWITCHHOSTS_CONTENT_START ---";
const END: &str = "# --- SWITCHHOSTS_CONTENT_END ---";

fn normalized(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(|line| line.trim_start_matches('\u{feff}'))
        .collect::<Vec<_>>()
        .join("\n")
}

fn dedup(text: &str) -> String {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in text.split('\n') {
        let (body, comment) = line.split_once('#').unwrap_or((line, ""));
        let mut words = body.split_whitespace();
        let ip = words.next().unwrap_or("");
        let (keep, repeated): (Vec<_>, Vec<_>) =
            words.partition(|name| seen.insert((ip.contains(':'), *name)));
        if repeated.is_empty() {
            out.push(line.to_owned());
        } else {
            if !keep.is_empty() {
                let mut kept = format!("{ip} {}", keep.join(" "));
                if !comment.trim().is_empty() {
                    kept.push_str(&format!(" # {}", comment.trim()));
                }
                out.push(kept);
            }
            out.push(format!(
                "# invalid hosts (repeated): {ip} {}",
                repeated.join(" ")
            ));
        }
    }
    out.join("\n")
}

// v4 owns everything from START to EOF. v5 also defines an END boundary.
// https://github.com/oldj/SwitchHosts/blob/master/test/fixtures/hosts_append_cases.json
fn append(previous: &str, content: &str) -> String {
    let mut lines = previous.lines();
    let head = lines
        .by_ref()
        .take_while(|s| s.trim() != START)
        .collect::<Vec<_>>()
        .join("\n");
    let tail = lines
        .skip_while(|s| s.trim() != END)
        .skip(1)
        .collect::<Vec<_>>()
        .join("\n");
    let mut parts = Vec::new();
    if !head.trim_end().is_empty() {
        parts.push(head.trim_end());
    }
    if !content.is_empty() || !tail.trim().is_empty() {
        parts.push(START);
        if !content.is_empty() {
            parts.push(content);
        }
        parts.push(END);
    }
    if !tail.trim().is_empty() {
        parts.push(tail.trim());
    }
    parts.join("\n\n") + "\n"
}

pub fn render(
    old: &str,
    payload: &str,
    overwrite: bool,
    remove_duplicates: bool,
) -> Result<String> {
    ensure!(
        !old.contains('\0') && !payload.contains('\0'),
        "hosts 含 NUL 字符，需使用 UTF-8 文本"
    );
    let mut body = normalized(payload)
        .lines()
        .filter(|s| !matches!(s.trim(), START | END))
        .collect::<Vec<_>>()
        .join("\n");
    if remove_duplicates {
        body = dedup(&body);
    }
    let result = if overwrite {
        ensure!(!body.trim().is_empty(), "拒绝用空内容覆盖整个 hosts 文件");
        format!("{}\n", body.trim_end())
    } else {
        append(&normalized(old), body.trim())
    };
    Ok(if old.contains("\r\n") {
        result.replace('\n', "\r\n")
    } else {
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserve_other_tools_and_strip_payload_markers() {
        let old = format!("localhost\n{START}\nold\n{END}\n# Docker\n");
        let expected = format!("localhost\n\n{START}\n\nnew\n\n{END}\n\n# Docker\n");
        let once = render(&old, &format!("new\n{END}"), false, false).unwrap();
        assert_eq!(once, expected);
        assert_eq!(render(&once, "new", false, false).unwrap(), once);
        assert_eq!(
            render(&once, "", false, false).unwrap(),
            expected.replace("new\n\n", "")
        );
    }
    #[test]
    fn legacy_crlf_and_overwrite() {
        let old = format!("head\r\n{START}\r\nold\r\n");
        assert_eq!(render(&old, "", false, false).unwrap(), "head\r\n");
        assert_eq!(render(&old, "new", true, false).unwrap(), "new\r\n");
        assert!(render("head", "", true, false).is_err());
    }
    #[test]
    fn partial_duplicates_are_per_address_family() {
        assert_eq!(
            dedup("1.1.1.1 a\n::1 a\n2.2.2.2 a b # hello"),
            "1.1.1.1 a\n::1 a\n2.2.2.2 b # hello\n# invalid hosts (repeated): 2.2.2.2 a"
        );
    }
}
