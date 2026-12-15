#![cfg(all(unix, feature = "test-endpoints"))]
use bnx::listing::sha256;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    os::unix::process::ExitStatusExt,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
};
use tempfile::TempDir;

#[derive(Default)]
struct Routes {
    bodies: BTreeMap<String, Vec<u8>>,
    hits: Vec<String>,
}
struct Server {
    dir: TempDir,
    base: String,
    routes: Arc<Mutex<Routes>>,
}
impl Server {
    fn start() -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", socket.local_addr().unwrap());
        let routes = Arc::new(Mutex::new(Routes::default()));
        let state = Arc::downgrade(&routes);
        std::thread::spawn(move || {
            for stream in socket.incoming() {
                let Some(state) = state.upgrade() else { break };
                let mut stream = stream.unwrap();
                let lines: Vec<_> = BufReader::new(&stream)
                    .lines()
                    .map_while(Result::ok)
                    .take_while(|l| !l.is_empty())
                    .collect();
                let Some(path) = lines.first().and_then(|l| l.split_whitespace().nth(1)) else {
                    continue;
                };
                let mut routes = state.lock().unwrap();
                routes.hits.push(path.into());
                let bytes = routes.bodies.get(path);
                let etag = bytes.map(|b| sha256(b)).unwrap_or_default();
                let (code, body) = match bytes {
                    None => (404, &[][..]),
                    Some(_)
                        if lines
                            .iter()
                            .any(|l| l.to_lowercase() == format!("if-none-match: \"{etag}\"")) =>
                    {
                        (304, &[][..])
                    }
                    Some(b) => (200, b.as_slice()),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {code} status\r\nETag: \"{etag}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
            }
        });
        Self {
            dir: tempfile::tempdir().unwrap(),
            base,
            routes,
        }
    }
    fn serve(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.routes
            .lock()
            .unwrap()
            .bodies
            .insert(path.into(), body.into());
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_bnx"));
        c.env_remove("BNX_OFFLINE")
            .env_remove("BNX_SOURCE")
            .env("BNX_CACHE_DIR", self.dir.path())
            .env("BNX_TEST_LISTING_URL", &self.base)
            .env("BNX_TEST_CRATES_IO_URL", format!("{}/api", self.base))
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("NO_PROXY", "127.0.0.1")
            .args(args);
        c
    }
    fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }
    fn fail(&self, args: &[&str], code: i32, line: &str) {
        let o = self.run(args);
        assert_eq!(o.status.code(), Some(code), "{o:?}");
        assert!(o.stdout.is_empty());
        assert_eq!(
            String::from_utf8(o.stderr).unwrap().lines().next(),
            Some(line)
        );
    }
    fn snapshot(&self, records: Value) {
        let raw = json!({"taken":"2099-01-01T00:00:00Z","records":records}).to_string();
        let mut encoder =
            lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(0)).unwrap();
        encoder.write_all(raw.as_bytes()).unwrap();
        self.serve("/listing.json.xz", encoder.finish().unwrap());
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = TcpStream::connect(self.base.trim_start_matches("http://"));
    }
}

fn host() -> String {
    format!(
        "{}-{}",
        std::env::consts::ARCH,
        if cfg!(target_os = "macos") {
            "apple-darwin"
        } else {
            "unknown-linux-musl"
        }
    )
}
fn pin(server: &Server, bytes: &[u8], bins: Value) -> Value {
    json!({"version":"2.0.0","targets":{(host()):{"url":format!("{}/a.tar.gz",server.base),"sha256":sha256(bytes),"bins":bins}}})
}
#[test]
fn failures_and_refresh_through_the_binary() {
    let server = Server::start();
    let record = pin(&server, b"archive", json!({"grep":"bin/grep"}));
    server.snapshot(json!({"fastgrep":record,"uu_grep":record}));
    server.fail(&["grep@^2"], 64, "bnx: usage: invalid version \"^2\"");
    assert!(server.routes.lock().unwrap().hits.is_empty());
    server.fail(&["grep"], 69, "bnx: choice required: 2 matches for grep:");
    assert_eq!(server.routes.lock().unwrap().hits, ["/listing.json.xz"]);
    assert_eq!(
        server.run(&["--update"]).stdout,
        b"listing already current: 2 packages, taken 2099-01-01T00:00:00Z\n"
    );
    server.serve("/listing.json.xz", b"malformed");
    let o = server.run(&["--update"]);
    assert_eq!(o.status.code(), Some(65));
    assert!(o.stdout.is_empty());
    assert!(o.stderr.starts_with(b"bnx: integrity failure: "));
    server.fail(
        &["--offline", "fastgrep@1.0.0"],
        68,
        "bnx: version unavailable: fastgrep 1.0.0 isn't listed (newest listed: 2.0.0)",
    );
    server.serve(
        "/history/fastgrep.json",
        json!({"1.0.0":{"yanked":true,"targets":record["targets"]}}).to_string(),
    );
    server.fail(
        &["fastgrep@1.0.0"],
        68,
        "bnx: version unavailable: fastgrep 1.0.0 was yanked on crates.io (newest listed: 2.0.0)",
    );
    server.fail(
        &["rg2"],
        66,
        "bnx: not found: nothing named rg2 in the listing or on crates.io",
    );
    server.fail(
        &["--offline", "rg2"],
        66,
        "bnx: not found: nothing named rg2 in the listing",
    );
    server.serve("/api/serde", json!({"crate":{"name":"serde","default_version":"1.0.0"},"versions":[{"num":"1.0.0","bin_names":[],"has_lib":true}]}).to_string());
    server.fail(
        &["serde"],
        67,
        "bnx: no prebuilt executable: serde is a library, not a command",
    );
    server.fail(
        &["fastgrep"],
        74,
        &format!("bnx: unavailable: not available: {}/a.tar.gz", server.base),
    );
    server.serve("/a.tar.gz", b"wrong");
    server.fail(
        &["-p", "UU_Grep", "grep"],
        65,
        &format!(
            "bnx: integrity failure: SHA-256 mismatch for {}/a.tar.gz",
            server.base
        ),
    );
    assert!(!server.dir.path().join("uu_grep").exists());
    let file = server.dir.path().join("file");
    fs::write(&file, "not a directory").unwrap();
    let o = server
        .cmd(&["--list"])
        .env("BNX_CACHE_DIR", file)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(70));
    assert!(o.stderr.starts_with(b"bnx: internal: "));
    assert!(o.stdout.is_empty());
}

#[test]
fn one_atomic_fetch_then_exact_exec_and_cleanup() {
    let server = Server::start();
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for name in ["echo", "sh"] {
        tar.append_file(name, &mut fs::File::open(format!("/bin/{name}")).unwrap())
            .unwrap();
    }
    let bytes = tar.into_inner().unwrap().finish().unwrap();
    let source = server.dir.path().join("custom.json");
    fs::write(
        &source,
        json!({"sibling":pin(&server,&bytes,json!({"echo":"echo","sh":"sh"}))}).to_string(),
    )
    .unwrap();
    server.serve("/a.tar.gz", bytes);
    let mut children = vec![];
    for _ in 0..4 {
        children.push(
            server
                .cmd(&["echo", "sh", "-p", "foo"])
                .env("BNX_SOURCE", &source)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }
    for child in children {
        let o = child.wait_with_output().unwrap();
        assert!(o.status.success(), "{o:?}");
        assert_eq!(o.stdout, b"sh -p foo\n");
        assert!(o.stderr.is_empty());
    }
    assert_eq!(server.routes.lock().unwrap().hits, ["/a.tar.gz"]);
    let o = server.run(&["--offline", "sh", "-c", "echo $0; exit 68"]);
    assert_eq!(o.stdout, b"sh\n");
    assert!(o.stderr.is_empty());
    assert_eq!(o.status.code(), Some(68));
    let o = server.run(&["--offline", "sh", "-c", "kill -TERM $$"]);
    assert_eq!(o.status.signal(), Some(15));
    assert!(
        server
            .run(&["--list"])
            .stdout
            .starts_with(b"sibling 2.0.0 ")
    );
    assert!(server.run(&["--clean", "echo"]).status.success());
    assert!(server.run(&["--list"]).stdout.is_empty());
    assert!(server.run(&["--clean"]).status.success());
    assert_eq!(fs::read_dir(server.dir.path()).unwrap().count(), 0);
}
