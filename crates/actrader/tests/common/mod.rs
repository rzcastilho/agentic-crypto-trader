//! Shared helpers for process-level tests: temporary `ACTRADER_HOME`, spawning `actrader start`,
//! reading its startup summary, and a tiny raw-socket HTTP client (research R17). Loopback only.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tempfile::TempDir;

pub const BIN: &str = env!("CARGO_BIN_EXE_actrader");

/// A temporary `ACTRADER_HOME`.
pub struct Home {
    dir: TempDir,
}

impl Home {
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("temp home"),
        }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(BIN);
        cmd.env("ACTRADER_HOME", self.path())
            .env_remove("ACTRADER_LOG");
        cmd
    }

    /// Spawn `actrader start <args...>` and wait for the startup summary.
    pub fn start(&self, args: &[&str]) -> Started {
        Started::wait(self.spawn(args))
    }

    /// Spawn without waiting, so several starts can race.
    pub fn spawn(&self, args: &[&str]) -> Spawned {
        let began = Instant::now();
        let mut cmd = self.command();
        cmd.arg("start")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Spawned {
            child: Guard(Some(cmd.spawn().expect("spawn actrader"))),
            began,
        }
    }
}

/// Kills the child when dropped so a failing test leaves nothing running.
pub struct Guard(Option<Child>);

impl Guard {
    pub fn child(&mut self) -> &mut Child {
        self.0.as_mut().expect("child present")
    }

    pub fn kill(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.kill();
    }
}

pub struct Spawned {
    child: Guard,
    began: Instant,
}

/// A started Instance whose summary has been read.
pub struct Started {
    pub guard: Guard,
    pub summary: String,
    pub id: String,
    pub address: SocketAddr,
    pub url: String,
    /// Time from spawn until the summary was read.
    pub startup: Duration,
}

impl Started {
    pub fn wait(mut spawned: Spawned) -> Self {
        let stdout = spawned.child.child().stdout.take().expect("stdout piped");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut lines = BufReader::new(stdout).lines();
            while let Some(Ok(line)) = lines.next() {
                let done = line.starts_with("Press Ctrl-C");
                let _ = tx.send(line);
                if done {
                    break;
                }
            }
        });
        let mut summary = String::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(line) => {
                    summary.push_str(&line);
                    summary.push('\n');
                    if line.starts_with("Press Ctrl-C") {
                        break;
                    }
                }
                Err(_) => {
                    let mut stderr = String::new();
                    if let Some(mut e) = spawned.child.child().stderr.take() {
                        spawned.child.kill();
                        let _ = e.read_to_string(&mut stderr);
                    }
                    panic!("no startup summary; got {summary:?}; stderr {stderr:?}");
                }
            }
        }
        let startup = spawned.began.elapsed();
        let first = summary.lines().next().expect("summary line");
        let id = first
            .strip_prefix("Instance ")
            .and_then(|r| r.split(' ').next())
            .expect("id in first line")
            .to_owned();
        let url = summary
            .lines()
            .find_map(|l| l.strip_prefix("Dashboard: "))
            .expect("dashboard line")
            .trim()
            .to_owned();
        let address: SocketAddr = url
            .strip_prefix("http://")
            .and_then(|r| r.strip_suffix('/'))
            .expect("http url")
            .parse()
            .expect("socket address");
        Self {
            guard: spawned.child,
            summary,
            id,
            address,
            url,
            startup,
        }
    }

    pub fn get(&self, path: &str) -> Response {
        request(self.address, "GET", path)
    }
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub head: String,
    pub body: String,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<String> {
        let prefix = format!("{}:", name.to_ascii_lowercase());
        self.head.lines().skip(1).find_map(|l| {
            l.to_ascii_lowercase()
                .starts_with(&prefix)
                .then(|| l[prefix.len()..].trim().to_owned())
        })
    }

    /// The text inside the element carrying `data-field="<name>"`.
    pub fn field(&self, name: &str) -> String {
        let marker = format!("data-field=\"{name}\">");
        let start = self
            .body
            .find(&marker)
            .unwrap_or_else(|| panic!("no data-field {name} in {}", self.body))
            + marker.len();
        let end = self.body[start..].find("</td>").expect("closing tag") + start;
        self.body[start..end].to_owned()
    }
}

pub fn request(addr: SocketAddr, method: &str, path: &str) -> Response {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .expect("write request");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read response");
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status code");
    Response {
        status,
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

/// A port nothing is listening on right now (a small race is acceptable in tests).
pub fn free_port() -> u16 {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    l.local_addr().expect("addr").port()
}

pub fn can_connect(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
}
