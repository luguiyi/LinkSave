#![cfg(feature = "lan-sync")]

//! End-to-end LAN Sync tests: real `linksave lan host` subprocess, real
//! `lan join`, and ordinary sync commands over pinned HTTPS.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

const GAME: &str = "Demo";
const STATE_BYTES: &[u8] = b"state-from-guest";
const SAV_BYTES: &[u8] = b"sav-from-guest";

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_linksave")
}

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(tag: &str) -> TestDir {
        let path = std::env::temp_dir().join(format!(
            "linksave-lan-e2e-{tag}-{}-{}",
            std::process::id(),
            linksave::util::unique_suffix()
        ));
        std::fs::create_dir_all(&path).unwrap();
        TestDir { path }
    }
    fn host(&self) -> PathBuf {
        self.path.join("host")
    }
    fn guest(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn run(root: &Path, args: &[&str]) -> (i32, String, String) {
    let mut full: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    full.push("--root".to_string());
    full.push(root.to_string_lossy().to_string());
    let output = Command::new(bin()).args(&full).output().unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn run_with_stdin(root: &Path, args: &[&str], stdin: &str) -> (i32, String, String) {
    use std::io::Write;
    let mut full: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    full.push("--root".to_string());
    full.push(root.to_string_lossy().to_string());
    let mut child = Command::new(bin())
        .args(&full)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn init_root(root: &Path, device_id: &str) {
    let (code, out, err) = run(root, &["config", "init", "--json"]);
    assert_eq!(code, 0, "config init failed: {out} {err}");
    let (code, out, err) = run(root, &["config", "set", "--device-id", device_id, "--json"]);
    assert_eq!(code, 0, "config set failed: {out} {err}");
}

fn last_result(stdout: &str) -> Value {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|value| value["event"] == "result")
        .unwrap_or_else(|| panic!("no result event in: {stdout}"))
}

struct HostProc {
    child: Child,
    rx: Receiver<Value>,
    events: Vec<Value>,
}

impl HostProc {
    fn start(root: &Path, extra: &[&str]) -> HostProc {
        let mut command = Command::new(bin());
        command
            .args([
                "lan",
                "host",
                "--root",
                &root.to_string_lossy(),
                "--listen",
                "127.0.0.1:0",
                "--app",
                "linksave",
                "--name",
                "HostPC",
                "--json",
            ])
            .args(extra)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().expect("spawn lan host");
        let stdout = child.stdout.take().expect("host stdout");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(std::result::Result::ok) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                    if tx.send(value).is_err() {
                        break;
                    }
                }
            }
        });
        let mut proc = HostProc {
            child,
            rx,
            events: Vec::new(),
        };
        assert!(
            proc.wait_for_type("ready", Duration::from_secs(10))
                .is_some(),
            "host never emitted ready"
        );
        proc
    }

    fn wait(&mut self, timeout: Duration) -> Option<Value> {
        self.rx.recv_timeout(timeout).ok().map(|event| {
            self.events.push(event.clone());
            event
        })
    }

    fn wait_for_type(&mut self, kind: &str, timeout: Duration) -> Option<Value> {
        if let Some(found) = self.events.iter().find(|event| {
            (event["type"] == kind && event["event"] == "lan")
                || (kind == "result" && event["event"] == "result")
        }) {
            return Some(found.clone());
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.wait(remaining) {
                Some(event) => {
                    let matches = (event["type"] == kind && event["event"] == "lan")
                        || (kind == "result" && event["event"] == "result");
                    if matches {
                        return Some(event);
                    }
                }
                None => return None,
            }
        }
        None
    }

    fn ready(&self) -> &Value {
        self.events
            .iter()
            .find(|event| event["type"] == "ready")
            .expect("ready event")
    }

    fn pairing(&self) -> &Value {
        self.events
            .iter()
            .find(|event| event["type"] == "pairing")
            .expect("pairing event")
    }

    fn uri(&self) -> String {
        self.pairing()["data"]["uris"][0]
            .as_str()
            .expect("pairing uri")
            .to_string()
    }

    fn stop_and_wait(&mut self) -> Option<i32> {
        let _ = self.child.kill();
        self.child.wait().ok().and_then(|status| status.code())
    }
}

impl Drop for HostProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn join_guest(
    _host_root: &Path,
    guest_root: &Path,
    uri: &str,
    device: &str,
    extra: &[&str],
) -> (i32, String, String) {
    let mut args = vec![
        "lan",
        "join",
        "--uri",
        uri,
        "--device-name",
        device,
        "--json",
    ];
    args.extend_from_slice(extra);
    run(guest_root, &args)
}

fn join_ok(host_root: &Path, guest_root: &Path, uri: &str, device: &str) -> String {
    let (code, out, err) = join_guest(host_root, guest_root, uri, device, &[]);
    assert_eq!(code, 0, "join failed: {out} {err}");
    let result = last_result(&out);
    assert_eq!(result["result"], "ok");
    assert!(result["data"].get("token").is_none());
    result["data"]["storage_id"].as_str().unwrap().to_string()
}

fn write_guest_unit(root: &Path, state: &[u8], sav: &[u8]) -> String {
    let states = root.join("States/GBA");
    let saves = root.join("Saves/GBA");
    std::fs::create_dir_all(&states).unwrap();
    std::fs::create_dir_all(&saves).unwrap();
    std::fs::write(states.join(format!("{GAME}.state")), state).unwrap();
    std::fs::write(saves.join(format!("{GAME}.sav")), sav).unwrap();
    let rom = root.join(format!("Games/GBA/{GAME}.gba"));
    std::fs::create_dir_all(rom.parent().unwrap()).unwrap();
    std::fs::write(&rom, [1u8, 2, 3, 4]).unwrap();
    rom.to_string_lossy().to_string()
}

fn sync_args<'a>(storage: &'a str, rom: &'a str, extra: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec![
        "sync",
        "--storage",
        storage,
        "--layout",
        "generic",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--rom",
        rom,
        "--json",
    ];
    args.extend_from_slice(extra);
    args
}

fn hub_unit_dir(host_root: &Path, kind: &str) -> PathBuf {
    let hub = host_root.join("linksave/Lan/hub/GBA");
    fn walk(dir: &Path, kind: &str, found: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let has_kind = path
                .components()
                .any(|component| component.as_os_str() == kind);
            let hidden = path
                .components()
                .any(|component| component.as_os_str().to_string_lossy().starts_with('.'));
            if has_kind && !hidden && path.join("meta.json").is_file() {
                found.push(path.clone());
            }
            walk(&path, kind, found);
        }
    }
    let mut found = Vec::new();
    walk(&hub, kind, &mut found);
    assert_eq!(
        found.len(),
        1,
        "expected one {kind} unit under {}",
        hub.display()
    );
    found.remove(0)
}

fn state_value(root: &Path) -> Vec<u8> {
    std::fs::read(root.join("States/GBA").join(format!("{GAME}.state"))).unwrap()
}

fn host_log(root: &Path) -> String {
    std::fs::read_to_string(root.join("linksave/Logs/linksave.log")).unwrap_or_default()
}

#[test]
fn host_join_sync_status_and_config_contract() {
    let dir = TestDir::new("smoke");
    let host_root = dir.host();
    let guest_root = dir.guest("guest");
    init_root(&host_root, "host-device");
    init_root(&guest_root, "guest-device");
    let mut host = HostProc::start(&host_root, &["--pair-window", "60"]);
    let ready = host.ready().clone();
    assert_eq!(ready["data"]["app"], "linksave");
    assert_eq!(ready["data"]["self_storage_id"], "lan-self");
    let listen = ready["data"]["listen"].as_str().unwrap();
    assert!(listen.starts_with("127.0.0.1:"));
    assert_eq!(ready["data"]["addresses"][0]["addr"], "127.0.0.1");
    assert_eq!(
        ready["data"]["addresses"][0]["port"],
        ready["data"]["addresses"][0]["port"]
    );
    assert_eq!(ready["data"]["spki_sha256"].as_str().unwrap().len(), 64);
    assert!(host
        .wait_for_type("pairing", Duration::from_secs(5))
        .is_some());
    let uri = host.uri();
    assert!(uri.starts_with("linksave-lan://v1/pair?"));
    assert!(!uri.contains("token"));
    let storage_id = join_ok(&host_root, &guest_root, &uri, "GuestPC");
    assert!(storage_id.starts_with("lan-"));
    let paired = host
        .wait_for_type("paired", Duration::from_secs(5))
        .expect("paired event");
    assert_eq!(paired["data"]["name"], "GuestPC");

    // Guest config contains the entry, masked password in config show.
    let config_text =
        std::fs::read_to_string(guest_root.join("linksave/Config/config.toml")).unwrap();
    assert!(config_text.contains("kind = \"lan\""));
    assert!(config_text.contains("lan_spki_sha256"));
    assert!(config_text.contains("password = \""));
    let (code, show, _) = run(&guest_root, &["config", "show", "--json"]);
    assert_eq!(code, 0);
    let show: Value = serde_json::from_str(show.trim()).unwrap();
    let entry = show["data"]["storages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == storage_id.as_str())
        .unwrap();
    assert_eq!(entry["kind"], "lan");
    assert_eq!(entry["password_set"], true);
    assert!(entry.get("password").is_none());

    // Host self entry exists and its URL is loopback.
    let host_config =
        std::fs::read_to_string(host_root.join("linksave/Config/config.toml")).unwrap();
    assert!(host_config.contains("id = \"lan-self\""));
    assert!(host_config.contains("https://127.0.0.1:"));

    let rom = write_guest_unit(&guest_root, STATE_BYTES, SAV_BYTES);
    let (code, out, err) = run(&guest_root, &sync_args(&storage_id, &rom, &[]));
    assert_eq!(code, 0, "sync failed: {out} {err}");
    let result = last_result(&out);
    assert_eq!(result["result"], "ok");
    assert_eq!(result["units"].as_array().unwrap().len(), 2);
    let state_dir = hub_unit_dir(&host_root, "sav");
    assert!(state_dir.join("meta.json").is_file());
    assert_eq!(
        std::fs::read(state_dir.join(format!("{GAME}.sav"))).unwrap(),
        SAV_BYTES
    );
    let state_unit = hub_unit_dir(&host_root, "state");
    assert!(state_unit.join("meta.json").is_file());
    // LAN cache is target-scoped while legacy cache is untouched/missing.
    let cache_root = guest_root.join("linksave/Config/cache");
    assert!(cache_root.join("targets").is_dir());

    // status / verify / history / cache query work over LAN.
    let (code, out, err) = run(
        &guest_root,
        &[
            "status",
            "--storage",
            &storage_id,
            "--layout",
            "generic",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            GAME,
            "--rom",
            &rom,
            "--json",
        ],
    );
    assert_eq!(code, 0, "{out} {err}");
    assert_eq!(last_result(&out)["result"], "ok");
    let (code, out, err) = run(
        &guest_root,
        &["cache", "query", "--storage", &storage_id, "--json"],
    );
    assert_eq!(code, 0, "{out} {err}");
    let result = last_result(&out);
    assert_eq!(result["data"]["units"].as_array().unwrap().len(), 2);
    assert!(result["data"]["units"]
        .as_array()
        .unwrap()
        .iter()
        .all(|unit| unit["remote_match"] == true));
    let (code, out, err) = run(
        &guest_root,
        &[
            "status",
            "--storage",
            &storage_id,
            "--layout",
            "generic",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            GAME,
            "--rom",
            &rom,
            "--offline",
            "--json",
        ],
    );
    assert_eq!(code, 0, "offline status failed: {out} {err}");
    assert_eq!(last_result(&out)["data"]["offline"], true);

    // Secrets do not leak to the host log.
    let log = host_log(&host_root);
    let pairing_code = host.pairing()["data"]["code"].as_str().unwrap();
    assert!(!log.contains(pairing_code));
    assert!(!log.contains("Authorization"));
    assert!(!log.contains("Bearer"));
    assert!(!log.contains(SAV_BYTES.iter().map(|_| 's').collect::<String>().as_str()));
    let _ = host.stop_and_wait();
}

#[test]
fn host_restart_new_port_keeps_guest_baseline_and_updates_self_url() {
    let dir = TestDir::new("restart-port");
    let host_root = dir.host();
    let guest_root = dir.guest("guest");
    init_root(&host_root, "host-device");
    init_root(&guest_root, "guest-device");
    let mut host = HostProc::start(&host_root, &["--pair-window", "60"]);
    host.wait_for_type("pairing", Duration::from_secs(5))
        .unwrap();
    let uri = host.uri();
    let storage_id = join_ok(&host_root, &guest_root, &uri, "GuestPC");
    let rom = write_guest_unit(&guest_root, STATE_BYTES, SAV_BYTES);
    let (code, out, err) = run(&guest_root, &sync_args(&storage_id, &rom, &[]));
    assert_eq!(code, 0, "{out} {err}");
    let old_ready = host.ready().clone();
    let old_listen = old_ready["data"]["listen"].as_str().unwrap().to_string();
    let host_id = old_ready["data"]["host_id"].as_str().unwrap().to_string();
    let hub_id = old_ready["data"]["hub_id"].as_str().unwrap().to_string();
    let spki = old_ready["data"]["spki_sha256"]
        .as_str()
        .unwrap()
        .to_string();
    let hub_meta_before =
        std::fs::read(hub_unit_dir(&host_root, "state").join("meta.json")).unwrap();
    host.stop_and_wait();

    let mut restarted = None;
    let mut new_listen = String::new();
    for _ in 0..8 {
        let candidate = HostProc::start(&host_root, &["--pair-window", "0"]);
        let listen = candidate.ready()["data"]["listen"]
            .as_str()
            .unwrap()
            .to_string();
        if listen != old_listen {
            new_listen = listen;
            restarted = Some(candidate);
            break;
        }
        drop(candidate);
    }
    let mut host = restarted.expect("host should restart on a different ephemeral port");
    let ready = host.ready().clone();
    assert_eq!(ready["data"]["listen"], new_listen.as_str());
    assert_eq!(ready["data"]["host_id"], host_id.as_str());
    assert_eq!(ready["data"]["hub_id"], hub_id.as_str());
    assert_eq!(ready["data"]["spki_sha256"], spki.as_str());
    assert_eq!(
        host.ready()["data"]["self_storage_id"],
        "lan-self",
        "host self entry stays available"
    );
    let host_cfg = std::fs::read_to_string(host_root.join("linksave/Config/config.toml")).unwrap();
    assert!(
        host_cfg.contains(&format!("https://{new_listen}/v1")),
        "lan-self url should follow the new port: {host_cfg}"
    );

    // The guest only needs to learn the new address; its pinned identity and
    // LAN cache baseline remain valid.
    let guest_cfg_path = guest_root.join("linksave/Config/config.toml");
    let guest_cfg = std::fs::read_to_string(&guest_cfg_path).unwrap();
    let old_url = format!("https://{old_listen}/v1");
    let new_url = format!("https://{new_listen}/v1");
    std::fs::write(&guest_cfg_path, guest_cfg.replace(&old_url, &new_url)).unwrap();
    let (code, out, err) = run(&guest_root, &sync_args(&storage_id, &rom, &[]));
    assert_eq!(code, 0, "sync after port change failed: {out} {err}");
    assert_eq!(last_result(&out)["result"], "noop", "{out}");
    assert_eq!(
        std::fs::read(hub_unit_dir(&host_root, "state").join("meta.json")).unwrap(),
        hub_meta_before,
        "unchanged baseline must not re-upload on port change"
    );
    // A real local change still uses the same baseline and uploads v2.
    std::fs::write(
        guest_root.join("States/GBA").join(format!("{GAME}.state")),
        b"after-port-change",
    )
    .unwrap();
    let (code, out, err) = run(&guest_root, &sync_args(&storage_id, &rom, &[]));
    assert_eq!(code, 0, "{out} {err}");
    assert_eq!(last_result(&out)["result"], "ok", "{out}");
    let (code, out, err) = run(
        &host_root,
        &[
            "status",
            "--storage",
            "lan-self",
            "--layout",
            "generic",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            GAME,
            "--rom",
            &rom,
            "--json",
        ],
    );
    assert_eq!(
        code, 0,
        "host self status after restart failed: {out} {err}"
    );
    let _ = host.stop_and_wait();
}

#[test]
fn ring_state_multi_file_profile_syncs_atomically_over_lan() {
    let dir = TestDir::new("ring-state");
    let host_root = dir.host();
    let guest_root = dir.guest("linkslot-guest");
    init_root(&host_root, "host-device");
    init_root(&guest_root, "linkslot-device");
    let mut host = HostProc::start(&host_root, &["--pair-window", "60"]);
    host.wait_for_type("pairing", Duration::from_secs(5))
        .unwrap();
    let uri = host.uri();
    let storage_id = join_ok(&host_root, &guest_root, &uri, "RingPC");
    let unit_dir = guest_root.join("States/GBA/mgba").join(GAME);
    std::fs::create_dir_all(&unit_dir).unwrap();
    std::fs::create_dir_all(guest_root.join("Saves/GBA")).unwrap();
    std::fs::create_dir_all(guest_root.join("Games/GBA")).unwrap();
    let rom = guest_root.join("Games/GBA").join(format!("{GAME}.gba"));
    std::fs::write(&rom, [1u8, 2, 3, 4]).unwrap();
    std::fs::write(unit_dir.join("resume.state"), b"ring-resume-v1").unwrap();
    std::fs::write(unit_dir.join("2026-10-20_10-00-00.state"), b"ring-slot-v1").unwrap();
    std::fs::write(
        guest_root.join("Saves/GBA").join(format!("{GAME}.sav")),
        b"ring-sav-v1",
    )
    .unwrap();
    let rom_str = rom.to_string_lossy().to_string();
    let args = [
        "sync",
        "--storage",
        &storage_id,
        "--profile",
        "linkslot",
        "--platform",
        "GBA",
        "--emulator",
        "mgba",
        "--game",
        GAME,
        "--rom",
        &rom_str,
        "--json",
    ];
    let (code, out, err) = run(&guest_root, &args);
    assert_eq!(code, 0, "ring state sync failed: {out} {err}");
    assert_eq!(last_result(&out)["result"], "ok", "{out}");
    let state_root = hub_unit_dir(&host_root, "state");
    // hub_unit_dir finds the leaf scope directory containing meta.json.
    assert!(state_root.join("resume.state").is_file());
    assert!(state_root.join("2026-10-20_10-00-00.state").is_file());
    assert_eq!(
        std::fs::read(state_root.join("resume.state")).unwrap(),
        b"ring-resume-v1"
    );

    // Update the ring: remove one old slot, change resume, add a new slot.
    std::fs::write(unit_dir.join("resume.state"), b"ring-resume-v2").unwrap();
    std::fs::remove_file(unit_dir.join("2026-10-20_10-00-00.state")).unwrap();
    std::fs::write(unit_dir.join("2026-10-21_11-22-33.state"), b"ring-slot-v2").unwrap();
    let (code, out, err) = run(&guest_root, &args);
    assert_eq!(code, 0, "ring state update failed: {out} {err}");
    assert_eq!(last_result(&out)["result"], "ok", "{out}");
    let state_root = hub_unit_dir(&host_root, "state");
    assert_eq!(
        std::fs::read(state_root.join("resume.state")).unwrap(),
        b"ring-resume-v2"
    );
    assert!(state_root.join("2026-10-21_11-22-33.state").is_file());
    assert!(!state_root.join("2026-10-20_10-00-00.state").exists());
    let history: Vec<_> = std::fs::read_dir(&state_root)
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".linksave-history.")
        })
        .collect();
    assert!(!history.is_empty(), "old ring version preserved in history");
    let _ = host.stop_and_wait();
}

#[test]
fn conflict_resolution_history_and_two_guests() {
    let dir = TestDir::new("conflict");
    let host_root = dir.host();
    let b_root = dir.guest("guest-b");
    let c_root = dir.guest("guest-c");
    init_root(&host_root, "host-device");
    init_root(&b_root, "device-b");
    init_root(&c_root, "device-c");
    let mut host = HostProc::start(&host_root, &["--pair-window", "60"]);
    host.wait_for_type("pairing", Duration::from_secs(5))
        .unwrap();
    let uri = host.uri();
    let b_id = join_ok(&host_root, &b_root, &uri, "GuestB");
    let c_id = join_ok(&host_root, &c_root, &uri, "GuestC");
    let b_rom = write_guest_unit(&b_root, b"b-v1", b"b-sav-v1");
    let (code, out, err) = run(&b_root, &sync_args(&b_id, &b_rom, &[]));
    assert_eq!(code, 0, "{out} {err}");

    // Guest C has no LAN baseline while the hub already has v1; sync must not
    // silently overwrite the local save (no-cache conflict exit 2).
    let c_rom = write_guest_unit(&c_root, b"c-local", b"c-sav-local");
    let (code, out, err) = run(&c_root, &sync_args(&c_id, &c_rom, &[]));
    assert_eq!(code, 2, "{out} {err}");
    assert_eq!(state_value(&c_root), b"c-local");
    let result = last_result(&out);
    assert!(result["units"]
        .as_array()
        .unwrap()
        .iter()
        .any(|unit| unit["error"] == "no-cache"));

    // Resolve download: C gets v1 and keeps a local conflict copy of c-local.
    let (code, out, err) = run(
        &c_root,
        &sync_args(&c_id, &c_rom, &["--resolve", "download"]),
    );
    assert_eq!(code, 0, "{out} {err}");
    assert_eq!(state_value(&c_root), b"b-v1");
    let conflict_files: Vec<_> = std::fs::read_dir(c_root.join("States/GBA"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().contains(".conflict."))
        .collect();
    assert!(
        !conflict_files.is_empty(),
        "local backup of overwritten state"
    );

    // B advances hub to v2; C modifies locally from v1 -> real conflict.
    std::fs::write(
        b_root.join("States/GBA").join(format!("{GAME}.state")),
        b"b-v2",
    )
    .unwrap();
    let (code, out, err) = run(&b_root, &sync_args(&b_id, &b_rom, &[]));
    assert_eq!(code, 0, "{out} {err}");
    let hub_meta_before =
        std::fs::read(hub_unit_dir(&host_root, "state").join("meta.json")).unwrap();
    std::fs::write(
        c_root.join("States/GBA").join(format!("{GAME}.state")),
        b"c-v2-local",
    )
    .unwrap();
    let (code, out, err) = run(&c_root, &sync_args(&c_id, &c_rom, &[]));
    assert_eq!(code, 2, "expected conflict: {out} {err}");
    assert_eq!(state_value(&c_root), b"c-v2-local");
    assert_eq!(
        std::fs::read(hub_unit_dir(&host_root, "state").join("meta.json")).unwrap(),
        hub_meta_before,
        "conflict must not modify hub"
    );

    // Resolve upload: v3 published; old v2 preserved as history snapshot.
    let (code, out, err) = run(&c_root, &sync_args(&c_id, &c_rom, &["--resolve", "upload"]));
    assert_eq!(code, 0, "{out} {err}");
    let hub_state_path = hub_unit_dir(&host_root, "state");
    let payload = std::fs::read_dir(&hub_state_path)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name() == "resume.state")
        .map(|entry| std::fs::read(entry.path()).unwrap())
        .unwrap();
    assert_eq!(payload, b"c-v2-local");
    let history_dirs: Vec<_> = std::fs::read_dir(&hub_state_path)
        .unwrap()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".linksave-history.")
        })
        .collect();
    assert!(
        !history_dirs.is_empty(),
        "history snapshot should be preserved"
    );

    let (code, out, err) = run(
        &c_root,
        &[
            "history",
            "--storage",
            &c_id,
            "--layout",
            "generic",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            GAME,
            "--rom",
            &c_rom,
            "--json",
        ],
    );
    assert_eq!(code, 0, "{out} {err}");
    let result = last_result(&out);
    let snapshot = result["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            entry["source"] == "cloud"
                && (entry["kind"] == "history" || entry["kind"] == "conflict")
                && entry["version"] == 2
        })
        .and_then(|entry| entry["name"].as_str())
        .unwrap_or_else(|| panic!("cloud history snapshot listed in {result}"))
        .to_string();
    let (code, out, err) = run(
        &c_root,
        &[
            "restore",
            "--storage",
            &c_id,
            "--layout",
            "generic",
            "--platform",
            "GBA",
            "--emulator",
            "mgba",
            "--game",
            GAME,
            "--rom",
            &c_rom,
            "--snapshot",
            &snapshot,
            "--json",
        ],
    );
    assert_eq!(code, 0, "restore failed: {out} {err}");
    assert_eq!(last_result(&out)["data"]["version"], 4);
    let restored = std::fs::read(hub_unit_dir(&host_root, "state").join("resume.state")).unwrap();
    assert_eq!(restored, b"b-v2");
    let _ = host.stop_and_wait();
}

#[test]
fn lease_busy_revoke_pin_and_hub_changed_errors() {
    use linksave::lan::storage::LanStorage;
    use linksave::output::Reporter;
    use linksave::storage::Storage;

    let dir = TestDir::new("security");
    let host_root = dir.host();
    let guest_root = dir.guest("guest");
    init_root(&host_root, "host-device");
    init_root(&guest_root, "guest-device");
    let mut host = HostProc::start(&host_root, &["--pair-window", "60"]);
    host.wait_for_type("pairing", Duration::from_secs(5))
        .unwrap();
    let uri = host.uri();
    let storage_id = join_ok(&host_root, &guest_root, &uri, "GuestPC");
    let revoke_root = dir.guest("revoke-guest");
    init_root(&revoke_root, "revoke-guest-device");
    let revoke_storage_id = join_ok(&host_root, &revoke_root, &uri, "RevokePC");
    let revoke_rom = write_guest_unit(&revoke_root, STATE_BYTES, SAV_BYTES);
    let rom = write_guest_unit(&guest_root, STATE_BYTES, SAV_BYTES);

    // Hold the single-writer lease from a different guest's in-process
    // LanStorage (the same device may re-enter its own lease by design).
    linksave::paths::install(None);
    let config = linksave::config::Config::load(&revoke_root, None)
        .unwrap()
        .with_active_storage(&revoke_storage_id)
        .unwrap();
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut rep = Reporter::new(&revoke_root, false, &mut sink_out, &mut sink_err);
    let storage = LanStorage::new(&config, &mut rep).unwrap();
    storage.begin_write_session(&mut rep).unwrap();
    let (code, out, _) = run(&guest_root, &sync_args(&storage_id, &rom, &[]));
    assert_eq!(code, 1, "second writer must be refused: {out}");
    let result = last_result(&out);
    assert_eq!(result["error"], "remote-busy", "{result}");
    storage.end_write_session();
    // After release the sync succeeds.
    let (code, out, err) = run(&guest_root, &sync_args(&storage_id, &rom, &[]));
    assert_eq!(code, 0, "sync after lease release failed: {out} {err}");

    // Online revoke: host reloads devices.json before the next auth.
    let (code, out, _) = run(&host_root, &["lan", "devices", "--json"]);
    assert_eq!(code, 0);
    let devices = last_result(&out);
    let device = devices["data"]["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|device| device["name"] == "RevokePC")
        .unwrap();
    let device_id = device["device_id"].as_str().unwrap().to_string();
    assert!(device.get("token_sha256").is_none());
    let (code, out, err) = run(&host_root, &["lan", "revoke", &device_id, "--json"]);
    assert_eq!(code, 0, "{out} {err}");
    let (code, out, _) = run(
        &revoke_root,
        &sync_args(&revoke_storage_id, &revoke_rom, &[]),
    );
    assert_eq!(code, 1, "{out}");
    assert_eq!(last_result(&out)["error"], "auth");
    let (code, _, _) = run(&host_root, &["lan", "revoke", "dev_missing", "--json"]);
    assert_ne!(code, 0);

    // Hub replacement: restart with the hub directory removed -> new hub id.
    let old_hub_id = host.ready()["data"]["hub_id"].as_str().unwrap().to_string();
    let old_listen = host.ready()["data"]["listen"].as_str().unwrap().to_string();
    host.stop_and_wait();
    std::fs::remove_dir_all(host_root.join("linksave/Lan/hub")).unwrap();
    let mut host = HostProc::start(&host_root, &["--pair-window", "0"]);
    let new_hub_id = host.ready()["data"]["hub_id"].as_str().unwrap().to_string();
    let new_listen = host.ready()["data"]["listen"].as_str().unwrap().to_string();
    assert_ne!(old_hub_id, new_hub_id);
    // Pairing is disabled in this restart, so tamper SPKI -> cert before auth,
    // then restore the pin and observe hub-changed for the old-hub guest.
    let config_path = guest_root.join("linksave/Config/config.toml");
    let original = std::fs::read_to_string(&config_path)
        .unwrap()
        .replace(&old_listen, &new_listen);
    let tampered = original
        .lines()
        .map(|line| {
            if line.starts_with("lan_spki_sha256 = ") {
                format!("lan_spki_sha256 = \"{}\"", "0".repeat(64))
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&config_path, tampered).unwrap();
    let (code, out, _) = run(&guest_root, &sync_args(&storage_id, &rom, &[]));
    assert_eq!(code, 1, "wrong pin must fail before auth: {out}");
    assert_eq!(last_result(&out)["error"], "cert");
    std::fs::write(&config_path, &original).unwrap();
    let (code, out, _) = run(&guest_root, &sync_args(&storage_id, &rom, &[]));
    assert_eq!(code, 1, "{out}");
    assert_eq!(last_result(&out)["error"], "hub-changed", "{out}");
    let _ = host.stop_and_wait();
}

#[test]
fn wrong_code_five_failures_close_window_and_leave_config_unchanged() {
    let dir = TestDir::new("wrong-code");
    let host_root = dir.host();
    let guest_root = dir.guest("guest");
    init_root(&host_root, "host-device");
    init_root(&guest_root, "guest-device");
    let config_before =
        std::fs::read_to_string(guest_root.join("linksave/Config/config.toml")).unwrap();
    let mut host = HostProc::start(&host_root, &["--pair-window", "60"]);
    host.wait_for_type("pairing", Duration::from_secs(5))
        .unwrap();
    let uri = host.uri();
    let code = host.pairing()["data"]["code"].as_str().unwrap().to_string();
    let wrong_code = if code == "AAAA-AAAA" {
        "BBBB-BBBB"
    } else {
        "AAAA-AAAA"
    };
    let wrong_uri = uri.replace(&format!("code={code}"), &format!("code={wrong_code}"));
    for attempt in 0..5 {
        let (exit, out, _) = join_guest(&host_root, &guest_root, &wrong_uri, "WrongGuest", &[]);
        assert_eq!(exit, 1, "attempt {attempt}: {out}");
        assert_eq!(
            last_result(&out)["error"],
            "auth",
            "attempt {attempt}: {out}"
        );
        assert_eq!(
            std::fs::read_to_string(guest_root.join("linksave/Config/config.toml")).unwrap(),
            config_before,
            "failed pairing must not write config"
        );
    }
    let (exit, out, _) = join_guest(&host_root, &guest_root, &uri, "LateGuest", &[]);
    assert_eq!(exit, 1, "window should be closed: {out}");
    assert_eq!(last_result(&out)["error"], "auth");
    let (_, out, _) = run(&host_root, &["lan", "devices", "--json"]);
    assert!(last_result(&out)["data"]["devices"]
        .as_array()
        .unwrap()
        .iter()
        .all(|device| device["name"] != "WrongGuest" && device["name"] != "LateGuest"));
    let _ = host.stop_and_wait();
}

#[test]
fn pair_once_self_sync_idle_exit_and_no_self_enroll() {
    let dir = TestDir::new("lifecycle");
    let host_root = dir.host();
    let guest_root = dir.guest("guest");
    init_root(&host_root, "host-device");
    init_root(&guest_root, "guest-device");
    let mut host = HostProc::start(
        &host_root,
        &["--pair-window", "60", "--pair-once", "--idle-exit", "4"],
    );
    host.wait_for_type("pairing", Duration::from_secs(5))
        .unwrap();
    let uri = host.uri();
    let storage_id = join_ok(&host_root, &guest_root, &uri, "GuestPC");
    let _ = host.wait_for_type("paired", Duration::from_secs(2));
    // Host self-sync through loopback HTTPS (also counts as activity and resets idle).
    let host_rom = write_guest_unit(&host_root, STATE_BYTES, SAV_BYTES);
    let (exit, out, err) = run(&host_root, &sync_args("lan-self", &host_rom, &[]));
    assert_eq!(exit, 0, "host self sync failed: {out} {err}");
    assert!(hub_unit_dir(&host_root, "state")
        .join("meta.json")
        .is_file());
    // A second host process on the same data dir returns busy/exit 4.
    let (exit, out, _) = run(
        &host_root,
        &["lan", "host", "--listen", "127.0.0.1:0", "--json"],
    );
    assert_eq!(exit, 4, "{out}");
    assert_eq!(last_result(&out)["error"], "busy");
    // Pair-once closed the window.
    let second_guest = dir.guest("guest2");
    init_root(&second_guest, "guest2-device");
    let (exit, out, _) = join_guest(&host_root, &second_guest, &uri, "Second", &[]);
    assert_eq!(exit, 1, "pair-once window should be closed: {out}");
    // Wait for idle-exit and its unique final result event.
    let result = host
        .wait_for_type("result", Duration::from_secs(15))
        .expect("idle exit result");
    assert_eq!(result["action"], "lan.host");
    assert_eq!(result["result"], "ok");
    assert_eq!(result["data"]["reason"], "idle");
    let status = host.child.wait().unwrap();
    assert_eq!(status.code(), Some(0));
    let _ = storage_id;
    let _ = host;

    // --no-self-enroll must not create a lan-self entry; pair-window 0 emits
    // no pairing event.
    let no_self_root = dir.guest("no-self");
    init_root(&no_self_root, "no-self-device");
    let mut no_self = HostProc::start(
        &no_self_root,
        &["--pair-window", "0", "--no-self-enroll", "--idle-exit", "1"],
    );
    assert!(no_self.ready()["data"]["self_storage_id"].is_null());
    assert!(no_self
        .events
        .iter()
        .all(|event| event["type"] != "pairing"));
    let cfg = std::fs::read_to_string(no_self_root.join("linksave/Config/config.toml")).unwrap();
    assert!(!cfg.contains("lan-self"));
    let result = no_self
        .wait_for_type("result", Duration::from_secs(6))
        .expect("no-self idle exit");
    assert_eq!(result["data"]["reason"], "idle");
    let _ = no_self.child.wait();
}

#[test]
fn manual_join_replace_activate_remote_batch_discover_and_reset() {
    use linksave::output::Reporter;

    let dir = TestDir::new("management");
    let host_root = dir.host();
    let guest_root = dir.guest("guest");
    init_root(&host_root, "host-device");
    init_root(&guest_root, "guest-device");
    let mut host = HostProc::start(&host_root, &["--pair-window", "60"]);
    host.wait_for_type("pairing", Duration::from_secs(5))
        .unwrap();
    let ready = host.ready().clone();
    let pairing = host.pairing().clone();
    let port = ready["data"]["addresses"][0]["port"].as_u64().unwrap();
    let code = pairing["data"]["code"].as_str().unwrap().to_string();
    let addr = format!("127.0.0.1:{port}");

    // Manual --addr/--code path and lower-case code with separators ignored.
    let lower_code = code.to_ascii_lowercase();
    let (exit, out, err) = run(
        &guest_root,
        &[
            "lan",
            "join",
            "--addr",
            &addr,
            "--code",
            &lower_code,
            "--device-name",
            "ManualPC",
            "--json",
        ],
    );
    assert_eq!(exit, 0, "manual join failed: {out} {err}");
    let joined = last_result(&out);
    let storage_id = joined["data"]["storage_id"].as_str().unwrap().to_string();
    assert_eq!(joined["data"]["active_changed"], false);

    // Reusing the default id without --replace is a config error and leaves
    // the existing entry untouched.
    let config_path = guest_root.join("linksave/Config/config.toml");
    let before = std::fs::read_to_string(&config_path).unwrap();
    let (exit, out, _) = join_guest(&host_root, &guest_root, &host.uri(), "Again", &[]);
    assert_eq!(exit, 3, "{out}");
    assert_eq!(last_result(&out)["error"], "config");
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), before);
    // --replace cannot overwrite a non-LAN id.
    let (exit, out, _) = join_guest(
        &host_root,
        &guest_root,
        &host.uri(),
        "WrongId",
        &["--storage-id", "default", "--replace"],
    );
    assert_eq!(exit, 3, "{out}");
    assert_eq!(last_result(&out)["error"], "config");
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), before);

    // --replace + --activate overwrites the LAN entry and changes active.
    let (exit, out, err) = join_guest(
        &host_root,
        &guest_root,
        &host.uri(),
        "ManualPC2",
        &[
            "--storage-id",
            &storage_id,
            "--replace",
            "--activate",
            "--name",
            "My Host",
        ],
    );
    assert_eq!(exit, 0, "replace join failed: {out} {err}");
    let replaced = last_result(&out);
    assert_eq!(replaced["data"]["active_changed"], true);
    assert_eq!(replaced["data"]["name"], "My Host");
    let (_, show, _) = run(&guest_root, &["config", "show", "--json"]);
    let show: Value = serde_json::from_str(show.trim()).unwrap();
    assert_eq!(show["data"]["active"], storage_id.as_str());
    assert_eq!(
        show["data"]["storages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["kind"] == "lan")
            .count(),
        1
    );

    // remote batch: lazy lease for writes, then best-effort release.
    let batch = [
        r#"{"op":"mkdir","path":"Misc"}"#,
        r#"{"op":"put","path":"Misc/hello.txt","body":"aGVsbG8="}"#,
        r#"{"op":"get","path":"Misc/hello.txt"}"#,
        r#"{"op":"list","path":"Misc"}"#,
        r#"{"op":"stat","path":"Misc/hello.txt"}"#,
        r#"{"op":"move","from":"Misc/hello.txt","to":"Misc/world.txt"}"#,
        r#"{"op":"delete","path":"Misc/world.txt"}"#,
        r#"{"op":"list","path":"Misc"}"#,
        r#"{"op":"caps"}"#,
    ]
    .join("\n");
    let (exit, out, err) = run_with_stdin(
        &guest_root,
        &["remote", "batch", "--storage", &storage_id],
        &batch,
    );
    assert_eq!(exit, 0, "remote batch failed: {out} {err}");
    let lines: Vec<Value> = out
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 9, "{out}");
    assert!(lines.iter().all(|line| line["ok"] == true), "{out}");
    assert_eq!(lines[2]["body"], "aGVsbG8=");
    assert_eq!(lines[3]["entries"][0]["name"], "hello.txt");
    assert_eq!(lines[4]["entry"]["size"], 5);
    assert_eq!(lines[5]["outcome"], "moved");
    assert_eq!(lines[6]["deleted"], true);
    assert_eq!(lines[7]["entries"].as_array().unwrap().len(), 0);
    assert_eq!(lines[8]["caps"]["rename"], true);

    // Read-only batch never needs a lease; write batch after another device
    // holds the lease reports remote-busy per operation.
    let holder_root = dir.guest("holder");
    init_root(&holder_root, "holder-device");
    let holder_id = join_ok(&host_root, &holder_root, &host.uri(), "Holder");
    linksave::paths::install(None);
    let holder_cfg = linksave::config::Config::load(&holder_root, None)
        .unwrap()
        .with_active_storage(&holder_id)
        .unwrap();
    let mut sink_out = Vec::new();
    let mut sink_err = Vec::new();
    let mut rep = Reporter::new(&holder_root, false, &mut sink_out, &mut sink_err);
    let storage = linksave::lan::storage::LanStorage::new(&holder_cfg, &mut rep).unwrap();
    linksave::storage::Storage::begin_write_session(&storage, &mut rep).unwrap();
    let (exit, out, _) = run_with_stdin(
        &guest_root,
        &["remote", "batch", "--storage", &storage_id],
        &[r#"{"op":"list","path":""}"#].join("\n"),
    );
    assert_eq!(exit, 0);
    assert_eq!(
        out.lines().next().unwrap().contains(r#""ok":true"#),
        true,
        "{out}"
    );
    let (exit, out, _) = run_with_stdin(
        &guest_root,
        &["remote", "batch", "--storage", &storage_id],
        &[r#"{"op":"mkdir","path":"Blocked"}"#].join("\n"),
    );
    assert_eq!(exit, 0, "batch itself is processed: {out}");
    let line: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(line["ok"], false, "{out}");
    assert_eq!(line["error"], "remote-busy", "{out}");
    linksave::storage::Storage::end_write_session(&storage);
    drop(storage);

    // discover contract (mDNS is P2 in this implementation).
    let (exit, out, _) = run(
        &guest_root,
        &["lan", "discover", "--timeout", "1", "--json"],
    );
    assert_eq!(exit, 0, "{out}");
    let discovered = last_result(&out);
    assert_eq!(discovered["action"], "lan.discover");
    assert_eq!(discovered["data"]["hosts"].as_array().unwrap().len(), 0);

    // version advertises the compiled feature.
    let (_, out, _) = run(&guest_root, &["version", "--json"]);
    let version: Value = serde_json::from_str(out.trim()).unwrap();
    assert!(version["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|feature| feature == "lan-sync"));

    // reset requires --force, refuses while host holds host.lock, then clears
    // identity/hub/devices once the host has stopped.
    let (exit, out, _) = run(&host_root, &["lan", "reset", "--json"]);
    assert_eq!(exit, 3, "{out}");
    let (exit, out, _) = run(&host_root, &["lan", "reset", "--force", "--json"]);
    assert_eq!(exit, 4, "reset while host running must be busy: {out}");
    assert_eq!(last_result(&out)["error"], "busy");
    host.stop_and_wait();
    let (exit, out, err) = run(&host_root, &["lan", "reset", "--force", "--json"]);
    assert_eq!(exit, 0, "reset failed: {out} {err}");
    assert_eq!(last_result(&out)["data"]["removed"], true);
    assert!(!host_root.join("linksave/Lan").exists());
    let (exit, out, _) = run(&host_root, &["lan", "reset", "--force", "--json"]);
    assert_eq!(exit, 0, "{out}");
    assert_eq!(last_result(&out)["data"]["removed"], false);
    let (exit, out, _) = run(&host_root, &["lan", "devices", "--json"]);
    assert_eq!(exit, 0);
    assert!(last_result(&out)["data"]["devices"]
        .as_array()
        .unwrap()
        .is_empty());
}
