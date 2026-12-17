//! Headless CLI integration tests for the built `ferrite` binary.
//!
//! Each launch gets its own temporary home/config/cache/runtime directories and
//! opts out of single-instance claiming so tests are isolated from a running app
//! and from each other. Only GPU-free commands are exercised.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(15);
const EXPECTED_SCENES: &[&str] = &[
    "logged-out",
    "library",
    "playing",
    "search",
    "devices",
    "account-menu",
    "home",
    "context-menu",
    "queue-popover",
    "showcase",
    "lyrics",
    "lyrics-full",
    "settings",
    "create-playlist",
    "paused",
    "pending",
    "eq",
    "detail",
    "detail-artist",
    "live-playlists",
    "live-albums",
    "live-artists",
];

static NEXT_SANDBOX: AtomicU64 = AtomicU64::new(0);

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let id = NEXT_SANDBOX.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "ferrite-cli-{}-{}-{}",
            std::process::id(),
            label,
            id
        ));
        let _ = fs::remove_dir_all(&root);
        for dir in ["home", "config", "cache", "data", "state", "runtime", "tmp"] {
            fs::create_dir_all(root.join(dir)).expect("create sandbox directory");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.join("runtime"), fs::Permissions::from_mode(0o700))
                .expect("set runtime directory permissions");
        }
        Self { root }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn command(sandbox: &Sandbox, args: &[&str]) -> Command {
    let home = sandbox.dir("home");
    let config = sandbox.dir("config");
    let cache = sandbox.dir("cache");
    let data = sandbox.dir("data");
    let state = sandbox.dir("state");
    let runtime = sandbox.dir("runtime");
    let tmp = sandbox.dir("tmp");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ferrite"));
    cmd.args(args)
        .env("FERRITE_TEST_DISABLE_SINGLE_INSTANCE", "1")
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_CACHE_HOME", &cache)
        .env("XDG_DATA_HOME", &data)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("APPDATA", &config)
        .env("LOCALAPPDATA", &cache)
        .env("TMPDIR", &tmp)
        .env("TEMP", &tmp)
        .env("TMP", &tmp)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn wait_with_timeout(mut child: Child, args: &[&str]) -> Output {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() >= TIMEOUT => {
                let _ = child.kill();
                let output = child.wait_with_output().expect("collect timed-out child");
                panic!(
                    "ferrite {args:?} timed out after {TIMEOUT:?}\nstdout:\n{}\nstderr:\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(error) => panic!("failed to wait for ferrite {args:?}: {error}"),
        }
    }
    child
        .wait_with_output()
        .expect("collect ferrite process output")
}

fn run(sandbox: &Sandbox, args: &[&str]) -> Output {
    let child = command(sandbox, args)
        .spawn()
        .expect("spawn ferrite binary");
    wait_with_timeout(child, args)
}

fn assert_success(output: &Output, args: &[&str]) {
    assert!(
        output.status.success(),
        "ferrite {args:?} failed with {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stdout_text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn stderr_text(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

fn assert_dir_empty(path: &Path) {
    let entries: Vec<_> = fs::read_dir(path)
        .unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
        .map(|entry| entry.expect("directory entry").file_name())
        .collect();
    assert!(
        entries.is_empty(),
        "expected {} to stay empty, found {entries:?}",
        path.display()
    );
}

fn assert_isolated(sandbox: &Sandbox) {
    assert_dir_empty(&sandbox.dir("config"));
    assert_dir_empty(&sandbox.dir("cache"));
}

#[test]
fn help_exits_zero_and_documents_headless_flags() {
    let sandbox = Sandbox::new("help");
    let output = run(&sandbox, &["--help"]);
    assert_success(&output, &["--help"]);
    let text = stderr_text(&output);
    assert!(text.contains("usage:"), "missing usage in help:\n{text}");
    for flag in [
        "--list-scenes",
        "--list-windows",
        "--scene NAME",
        "--snap OUT.png",
        "--tree OUT.json",
        "--size WxH",
    ] {
        assert!(text.contains(flag), "help missing {flag:?}:\n{text}");
    }
    assert_isolated(&sandbox);
}

#[test]
fn list_scenes_prints_deterministic_fixture_scenes() {
    let sandbox = Sandbox::new("list-scenes");
    let output = run(&sandbox, &["--list-scenes"]);
    assert_success(&output, &["--list-scenes"]);
    let text = stdout_text(&output);
    let scenes: Vec<&str> = text.lines().collect();
    assert_eq!(scenes, EXPECTED_SCENES);
    assert!(scenes.contains(&"lyrics-full"));
    assert!(scenes.contains(&"live-playlists"));
    assert!(scenes.contains(&"live-albums"));
    assert!(scenes.contains(&"live-artists"));
    let mut unique = scenes.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), scenes.len(), "scene names must be unique");
    assert_isolated(&sandbox);
}

#[test]
fn list_scenes_json_matches_plain_output() {
    let sandbox = Sandbox::new("list-scenes-json");
    let output = run(&sandbox, &["--list-scenes", "--json"]);
    assert_success(&output, &["--list-scenes", "--json"]);
    let scenes: Vec<String> =
        serde_json::from_str(&stdout_text(&output)).expect("valid JSON scene list");
    assert_eq!(scenes, EXPECTED_SCENES);
    assert_isolated(&sandbox);
}

#[test]
fn invalid_scene_exits_two_and_lists_available_scenes() {
    let sandbox = Sandbox::new("invalid-scene");
    let snap = sandbox.path("invalid-scene.png");
    let snap_arg = snap.to_str().expect("UTF-8 temp path");
    let args = ["--snap", snap_arg, "--scene", "definitely-not-a-scene"];
    let output = run(&sandbox, &args);
    assert_eq!(
        output.status.code(),
        Some(2),
        "invalid scene should exit 2\nstdout:\n{}\nstderr:\n{}",
        stdout_text(&output),
        stderr_text(&output)
    );
    assert!(
        output.stdout.is_empty(),
        "unexpected stdout: {:?}",
        output.stdout
    );
    let err = stderr_text(&output);
    assert!(
        err.contains("no scene \"definitely-not-a-scene\""),
        "missing invalid-scene message:\n{err}"
    );
    for scene in [
        "lyrics-full",
        "live-playlists",
        "live-albums",
        "live-artists",
    ] {
        assert!(
            err.contains(scene),
            "error should list scene {scene:?}:\n{err}"
        );
    }
    assert!(!snap.exists(), "invalid scene must not write a snapshot");
    assert_isolated(&sandbox);
}

#[test]
fn missing_flag_value_exits_two() {
    let sandbox = Sandbox::new("missing-value");
    let output = run(&sandbox, &["--scene"]);
    assert_eq!(output.status.code(), Some(2));
    let err = stderr_text(&output);
    assert!(
        err.contains("--scene needs a value"),
        "unexpected error output:\n{err}"
    );
    assert_isolated(&sandbox);
}

#[test]
fn list_windows_prints_primary_window() {
    let sandbox = Sandbox::new("list-windows");
    let output = run(&sandbox, &["--list-windows"]);
    assert_success(&output, &["--list-windows"]);
    assert_eq!(stdout_text(&output), "main\n");
    assert_isolated(&sandbox);
}
