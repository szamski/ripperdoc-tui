//! The other machines this one talks to: `$RIPPERDOC_HOME/hosts`, one `NAME URL TOKEN` per line
//! (`#` starts a comment). It holds tokens, so it is chmod 600 and replaced whole. `local` is not
//! in it: that name is always this machine's unix socket.

use std::{io::Write, os::unix::fs::OpenOptionsExt, path::Path};

/// The implicit host: the unix socket of this machine's ripd.
pub const LOCAL: &str = "local";

#[derive(Clone, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    /// `ws://host[:port]` or `wss://host[:port]`.
    pub url: String,
    pub token: String,
}

// A token must not end up in a log or a panic message.
impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("name", &self.name)
            .field("url", &self.url)
            .field("token", &"<hidden>")
            .finish()
    }
}

/// Lowercase letters, digits and `-` (not first), at most 32; `local` is taken.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name == LOCAL {
        return Err(format!("'{LOCAL}' is this machine and always exists"));
    }
    let ok = !name.is_empty()
        && name.len() <= 32
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid host name '{name}': use 1-32 of a-z, 0-9 and '-', not starting with '-'"
        ))
    }
}

pub fn validate_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("wss://"))
        .ok_or_else(|| format!("host url must start with ws:// or wss://, got '{url}'"))?;
    let host = rest.split('/').next().unwrap_or_default();
    if host.is_empty()
        || host.starts_with(':')
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!(
            "host url needs a host, e.g. wss://box.tailnet.ts.net:8443, got '{url}'"
        ));
    }
    Ok(())
}

pub fn validate_token(token: &str) -> Result<(), String> {
    if token.is_empty() || token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("the token is empty or has whitespace".into());
    }
    Ok(())
}

impl Host {
    pub fn new(name: &str, url: &str, token: &str) -> Result<Self, String> {
        validate_name(name)?;
        validate_url(url)?;
        validate_token(token)?;
        Ok(Self {
            name: name.into(),
            url: url.into(),
            token: token.into(),
        })
    }
}

/// Every line must be valid, with unique names: a typo should not silently drop a host.
pub fn parse(text: &str) -> Result<Vec<Host>, String> {
    let mut out: Vec<Host> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |e: String| format!("hosts line {}: {e}", i + 1);
        let f: Vec<&str> = line.split_whitespace().collect();
        let [name, url, token] = f[..] else {
            return Err(at("expected NAME URL TOKEN".into()));
        };
        let h = Host::new(name, url, token).map_err(at)?;
        if out.iter().any(|o| o.name == h.name) {
            return Err(at(format!("duplicate host '{}'", h.name)));
        }
        out.push(h);
    }
    Ok(out)
}

pub fn render(hosts: &[Host]) -> String {
    let mut s =
        String::from("# ripperdoc hosts: NAME URL TOKEN (tokens: keep this file private)\n");
    for h in hosts {
        s.push_str(&format!("{} {} {}\n", h.name, h.url, h.token));
    }
    s
}

pub fn path(home: &Path) -> std::path::PathBuf {
    home.join("hosts")
}

/// A missing file is no hosts.
pub fn load(home: &Path) -> Result<Vec<Host>, String> {
    match std::fs::read_to_string(path(home)) {
        Ok(t) => parse(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("reading {}: {e}", path(home).display())),
    }
}

/// Replaces the file whole (a reader never sees half of it); created with mode 600.
pub fn save(home: &Path, hosts: &[Host]) -> std::io::Result<()> {
    std::fs::create_dir_all(home)?;
    let tmp = path(home).with_extension(format!("tmp{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(render(hosts).as_bytes())?;
    f.sync_all()?;
    std::fs::rename(tmp, path(home))
}

/// Adds the host, or replaces the one of that name (a new token, a new address). Returns whether
/// it replaced one.
pub fn add(home: &Path, host: Host) -> Result<bool, String> {
    let mut all = load(home)?;
    let old = all.iter().position(|h| h.name == host.name);
    match old {
        Some(i) => all[i] = host,
        None => all.push(host),
    }
    save(home, &all).map_err(|e| e.to_string())?;
    Ok(old.is_some())
}

/// Returns whether there was such a host.
pub fn remove(home: &Path, name: &str) -> Result<bool, String> {
    let mut all = load(home)?;
    let n = all.len();
    all.retain(|h| h.name != name);
    if all.len() == n {
        return Ok(false);
    }
    save(home, &all).map_err(|e| e.to_string())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rp-hosts-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn names_are_lowercase_words_and_local_is_reserved() {
        for ok in ["mikrus", "mac-mini", "a", "box2", &"x".repeat(32)] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "local",
            "Mac",
            "a b",
            "-x",
            "a_b",
            "a/b",
            "ż",
            &"x".repeat(33),
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn urls_are_websockets_with_a_host() {
        for ok in [
            "ws://127.0.0.1:7878",
            "wss://box.ts.net:8443",
            "wss://box.ts.net/x",
        ] {
            assert!(validate_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "", "http://x", "box:1", "ws://", "ws://:80", "wss:///x", "ws://a b",
        ] {
            assert!(validate_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn parse_skips_comments_and_names_the_bad_line() {
        let ok = parse("# c\n\nb ws://1.2.3.4:1 tok\n  a wss://x.y t2  \n").unwrap();
        assert_eq!(
            ok.iter()
                .map(|h| (&*h.name, &*h.url, &*h.token))
                .collect::<Vec<_>>(),
            [("b", "ws://1.2.3.4:1", "tok"), ("a", "wss://x.y", "t2")]
        );
        for (text, why) in [
            ("a ws://x\n", "expected NAME URL TOKEN"),
            ("ok ws://x t\nBad ws://x t\n", "line 2"),
            ("a http://x t\n", "ws://"),
            ("a ws://x t\na ws://y t\n", "duplicate"),
            ("local ws://x t\n", "local"),
        ] {
            let e = parse(text).unwrap_err();
            assert!(e.contains(why), "{text:?}: {e}");
        }
    }

    #[test]
    fn debug_never_prints_the_token() {
        let h = Host::new("a", "ws://x", "secret-token").unwrap();
        assert!(!format!("{h:?}").contains("secret-token"));
    }

    #[test]
    fn add_replace_remove_roundtrip_with_a_private_file() {
        let home = tmp("rt");
        assert_eq!(load(&home).unwrap(), []);
        assert!(!add(&home, Host::new("a", "ws://x:1", "t1").unwrap()).unwrap());
        assert!(!add(&home, Host::new("b", "wss://y", "t2").unwrap()).unwrap());
        assert!(add(&home, Host::new("a", "ws://x:2", "t3").unwrap()).unwrap());
        let all = load(&home).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(
            (&*all[0].name, &*all[0].url, &*all[0].token),
            ("a", "ws://x:2", "t3")
        );
        let mode = std::fs::metadata(path(&home)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(remove(&home, "a").unwrap());
        assert!(!remove(&home, "a").unwrap());
        assert_eq!(load(&home).unwrap().len(), 1);
        // No leftover temp file.
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), 1);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_broken_file_is_an_error_not_an_empty_list() {
        let home = tmp("bad");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(path(&home), "oops\n").unwrap();
        assert!(load(&home).is_err());
        // add must not overwrite what it cannot read.
        assert!(add(&home, Host::new("a", "ws://x", "t").unwrap()).is_err());
        assert_eq!(std::fs::read_to_string(path(&home)).unwrap(), "oops\n");
        std::fs::remove_dir_all(&home).unwrap();
    }
}
