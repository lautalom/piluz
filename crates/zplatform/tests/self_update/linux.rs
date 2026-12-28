#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune_update::packaging::manifest::{
    ManifestBuildInput, TargetArtifactInput, build_and_sign_manifest, generate_keypair,
    sha256_checksum,
};
use serde_json::{Value, json};
use zplatform::updater::{HttpRequest, HttpResponse, Transport, TransportError};
use zplatform::{InstallOverride, RuneUpdater, StageCancel, StageStep, UpdateConfig, Updater};

/// Holds the settings of the child that plays the running old version, as JSON.
const OLD_VERSION_ENV: &str = "PILUZ_SELF_UPDATE_TEST";
const OLD: &str = "piluz 0.1.0 (stable)";
const NEW: &str = "piluz 0.2.0 (stable)";
const ASSET_TOKEN: &str = "asset-query-secret-77";
const TIMEOUT: Duration = Duration::from_secs(60);
/// The targets `.github/workflows/release.yml` signs the Linux archive for.
const TARGETS: [&str; 3] = ["linux-x86_64", "linux-x86_64-zst", "linux-x64-zst"];

type Case = (&'static str, fn(&Mocks));

pub fn main() {
    // Exits when this process is the update helper.
    zplatform::updater::run_apply_helper_if_asked("0.1.0", "stable");
    if let Some(settings) = std::env::var_os(OLD_VERSION_ENV) {
        run_old_version(&settings);
        return;
    }
    let cases: [Case; 20] = [
        ("installs_a_signed_release", installs_a_signed_release),
        (
            "a_cancelled_download_installs_nothing",
            a_cancelled_download_installs_nothing,
        ),
        (
            "refuses_an_untrusted_signature",
            refuses_an_untrusted_signature,
        ),
        ("refuses_a_changed_archive", refuses_a_changed_archive),
        (
            "a_failed_download_names_no_url",
            a_failed_download_names_no_url,
        ),
        (
            "refuses_an_archive_without_piluz",
            refuses_an_archive_without_piluz,
        ),
        (
            "refuses_staged_files_that_changed",
            refuses_changed_staged_files,
        ),
        ("refuses_a_lower_sequence", refuses_a_lower_sequence),
        (
            "refuses_a_wrong_version_banner",
            refuses_a_wrong_version_banner,
        ),
        (
            "refuses_a_manifest_without_an_installer_target",
            refuses_a_missing_target,
        ),
        (
            "restores_the_old_version_when_the_new_one_exits_at_start",
            restores_after_early_exit,
        ),
        (
            "restores_the_old_version_when_the_new_one_shows_no_frame",
            restores_after_late_exit,
        ),
        (
            "updates_an_install_made_by_install_linux",
            updates_an_install_linux_install,
        ),
        (
            "install_linux_registers_menu_icons_and_uninstalls_them",
            install_linux_registers_menu_icons_and_uninstalls_them,
        ),
        (
            "updates_xdg_icons_on_self_update",
            updates_xdg_icons_on_self_update,
        ),
        (
            "refuses_a_release_that_changes_between_checks",
            refuses_a_changing_release,
        ),
        (
            "an_appimage_needs_its_own_file",
            an_appimage_needs_its_own_file,
        ),
        (
            "never_replaces_another_apps_appimage",
            never_replaces_another_appimage,
        ),
        ("never_replaces_dot_local", never_replaces_dot_local),
        (
            "never_replaces_other_installs",
            never_replaces_other_installs,
        ),
    ];
    let filter = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
    let mocks = Mocks::build();
    for (name, case) in cases {
        if filter.as_ref().is_some_and(|f| !name.contains(f.as_str())) {
            continue;
        }
        // A failed assertion ends the process with a panic message and exit code 101.
        case(&mocks);
        println!("self_update: {name} ... ok");
    }
}

/// What the installed old version does when it finds an update: check, stage, apply, and exit.
/// Prints the results as one JSON line.
fn run_old_version(settings: &OsString) {
    let subscriber = zplatform::logging::build_redacting_subscriber(
        io::stderr,
        tracing::level_filters::LevelFilter::TRACE,
    );
    tracing::subscriber::set_global_default(subscriber).unwrap();
    let settings: Value = serde_json::from_str(settings.to_str().unwrap()).unwrap();
    let text = |key: &str| settings[key].as_str().unwrap().to_owned();
    let config = UpdateConfig {
        manifest_url: text("manifest_url"),
        current_version: "0.1.0".to_owned(),
        channel: "stable".to_owned(),
        app_name: "piluz".to_owned(),
        artifact_name: "desktop".to_owned(),
        public_keys: vec![text("public_key")],
        state_path: PathBuf::from(text("state_path")),
        allow_loopback_http: true,
        install_override: settings["exe"].as_str().map(|exe| InstallOverride {
            exe: PathBuf::from(exe),
            helper_exe: None,
        }),
    };
    let updater = RuneUpdater::new(config, Arc::new(LoopbackTransport)).unwrap();
    let can = updater.can_self_update();
    // The notice asks again once it knows the release.
    let offer = can.then(|| updater.check_for_updates());
    let can_install_offer = matches!(offer, Some(Ok(_))) && updater.can_self_update();
    let offered = offer.and_then(Result::ok).flatten();
    let cancelled = (settings["cancel_first"] == true).then(|| {
        let cancel = StageCancel::new();
        let result = updater.stage_update(&cancel, &|_| cancel.cancel());
        assert!(!updater.has_staged_update());
        result.map_err(|e| e.to_string())
    });
    let progress = RefCell::new(Vec::new());
    let staged = updater
        .stage_update(&StageCancel::new(), &|p| progress.borrow_mut().push(p))
        .map(|info| info.version);
    assert_eq!(updater.has_staged_update(), staged.is_ok());
    let progress = progress.into_inner();
    let mut steps: Vec<_> = progress.iter().map(|p| format!("{:?}", p.step)).collect();
    steps.dedup();
    let download = progress.iter().filter(|p| p.step == StageStep::Downloading);
    let percents: Vec<_> = download.map(|p| p.percent()).collect();
    if let Some(path) = settings["append_to_staged"].as_str() {
        let updates = PathBuf::from(text("state_path")).with_file_name("updates");
        let ready = fs::read_dir(updates).unwrap().flatten().map(|e| e.path());
        let mut staged = ready.map(|dir| dir.join(path)).filter(|p| p.is_file());
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(staged.next().unwrap());
        file.as_mut().unwrap().write_all(b"x").unwrap();
    }
    let applied = staged
        .is_ok()
        .then(|| updater.apply_staged_update().map_err(|e| e.to_string()));
    let blocked_now = applied
        .as_ref()
        .is_some_and(Result::is_err)
        .then(|| updater.check_for_updates().ok().flatten())
        .flatten();
    // A failed apply that dropped the release leaves nothing to apply again.
    let retry = applied.as_ref().is_some_and(Result::is_err).then(|| {
        let staged = updater.stage_update(&StageCancel::new(), &|_| ());
        staged.map_err(|e| e.to_string())
    });
    println!(
        "{}",
        json!({
            "can": can,
            "can_install_offer": can_install_offer,
            "offered": offered.as_ref().map(|info| &info.version),
            "blocked": offered.as_ref().map(|info| info.blocked_after_rollback),
            "blocked_after_apply": blocked_now.map(|info| info.blocked_after_rollback),
            "staged": staged.as_ref().ok(),
            "stage_error": staged.as_ref().err().map(ToString::to_string),
            "applied": matches!(applied, Some(Ok(()))),
            "apply_error": applied.and_then(Result::err),
            "retry_error": retry.and_then(Result::err),
            "cancel_error": cancelled.and_then(Result::err),
            "steps": steps,
            "percent": percents.last(),
            // Not when a second target is tried after a changed archive.
            "percent_only_rises": percents.is_sorted(),
        })
    );
}

/// Plain HTTP GET over a socket.
struct LoopbackTransport;

impl Transport for LoopbackTransport {
    fn get(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        let failed = |_| TransportError::Network("test request failed".into());
        let rest = req.url.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let mut stream = TcpStream::connect(host).map_err(failed)?;
        write!(stream, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").map_err(failed)?;
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).map_err(failed)?;
        let status = line.split(' ').nth(1).unwrap().parse().unwrap();
        // More than a transport should say, to check that it goes no further.
        if status != 200 {
            return Err(TransportError::Network(format!("{} failed", req.url)));
        }
        while line != "\r\n" {
            line.clear();
            reader.read_line(&mut line).map_err(failed)?;
        }
        Ok(HttpResponse {
            status,
            headers: Vec::new(),
            body: Box::new(reader),
        })
    }
}

/// The mock binaries, compiled once.
struct Mocks {
    dir: tempfile::TempDir,
    archives: Mutex<HashMap<String, Vec<u8>>>,
}

impl Mocks {
    fn build() -> Self {
        let mocks = Self {
            dir: tempfile::tempdir().unwrap(),
            archives: Mutex::default(),
        };
        for (name, banner, mode) in [
            ("old", OLD, "run"),
            ("new", NEW, "run"),
            ("other-version", "piluz 0.2.1 (stable)", "run"),
            ("no-channel", "piluz 0.2.0", "run"),
            ("exits-at-start", NEW, "exit-at-start"),
            ("exits-before-frame", NEW, "exit-before-frame"),
        ] {
            mocks.compile(name, banner, mode);
        }
        mocks
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The mock `name` packaged as 0.2.0, the way the release job does it.
    fn archive(&self, name: &str) -> Vec<u8> {
        let mut archives = self.archives.lock().unwrap();
        archives
            .entry(name.to_owned())
            .or_insert_with(|| {
                let out = self.path(&format!("dist-{name}"));
                let script =
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/package-linux.sh");
                let output = Command::new(script)
                    .arg("--bin")
                    .arg(self.path(name))
                    .args(["--version", "0.2.0", "--out"])
                    .arg(&out)
                    .output()
                    .unwrap();
                assert_ok(&output, "package-linux.sh");
                fs::read(out.join("piluz-0.2.0-linux-x86_64.tar.zst"))
                    .expect("package-linux.sh needs zstd for the .tar.zst")
            })
            .clone()
    }

    fn compile(&self, name: &str, banner: &str, mode: &str) {
        let cargo = Path::new(env!("CARGO"));
        let rustc = Some(cargo.with_file_name("rustc"))
            .filter(|rustc| rustc.is_file())
            .unwrap_or_else(|| PathBuf::from("rustc"));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/self_update/mock_piluz.rs");
        let output = Command::new(rustc)
            .args(["--edition", "2021", "-o"])
            .arg(self.path(name))
            .arg(source)
            .env("MOCK_BANNER", banner)
            .env("MOCK_MODE", mode)
            .output()
            .unwrap();
        assert_ok(&output, "rustc");
    }
}

fn assert_ok(output: &Output, what: &str) {
    assert!(
        output.status.success(),
        "{what} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A home directory with Piluz 0.1.0 in `apps/piluz`, a data directory, and an update server.
struct Bench {
    dir: tempfile::TempDir,
    root: PathBuf,
    base: String,
    files: Files,
    key: rune_update::packaging::manifest::Ed25519Keypair,
    /// Extra environment for the old version.
    env: Vec<(&'static str, String)>,
    /// A staged file to change before the update is applied.
    append_to_staged: Option<&'static str>,
    /// Cancel a download before the one that is kept.
    cancel_first: bool,
}

/// A path and its body.
type File = (String, Vec<u8>);

/// What the server answers with, and the paths it was asked for.
#[derive(Clone, Default)]
struct Files {
    served: Arc<Mutex<Vec<File>>>,
    once: Arc<Mutex<Vec<File>>>,
    requested: Arc<Mutex<Vec<String>>>,
}

impl Files {
    fn serve(&self, path: &str, body: Vec<u8>) {
        let mut served = self.served.lock().unwrap();
        served.retain(|(p, _)| p != path);
        served.push((path.to_owned(), body));
    }

    /// Answers the next request for `path` with `body`, then goes on as before.
    fn serve_once(&self, path: &str, body: Vec<u8>) {
        self.once.lock().unwrap().push((path.to_owned(), body));
    }

    fn requested(&self) -> Vec<String> {
        self.requested.lock().unwrap().clone()
    }

    fn answer(&self, stream: TcpStream) -> io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
        while !line.trim_end().is_empty() {
            line.clear();
            reader.read_line(&mut line)?;
        }
        let mut once = self.once.lock().unwrap();
        let next = once.iter().position(|(p, _)| *p == path);
        let next = next.map(|i| once.remove(i).1);
        drop(once);
        let served = self.served.lock().unwrap();
        let usual = served.iter().find(|(p, _)| *p == path).map(|(_, b)| b);
        let body = next.as_ref().or(usual);
        self.requested.lock().unwrap().push(path);
        let stream = reader.get_mut();
        let status = if body.is_some() {
            "200 OK"
        } else {
            "404 Not Found"
        };
        let body = body.map_or(&[][..], Vec::as_slice);
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )?;
        stream.write_all(body)
    }
}

impl Bench {
    fn new(mocks: &Mocks) -> Self {
        Self::with_root(mocks, "home/apps/piluz")
    }

    fn with_root(mocks: &Mocks, root: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join(root);
        fs::create_dir_all(root.join("bin")).unwrap();
        // Shared group write access would make the installer refuse the directory.
        for part in root.ancestors().take_while(|p| *p != dir.path()) {
            fs::set_permissions(part, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::copy(mocks.path("old"), root.join("bin/piluz")).unwrap();
        fs::write(
            root.join("install.json"),
            r#"{"schema":1,"channel":"stable","installed_at":1,"xdg_registered":false,"installed_icons":[]}"#,
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let files = Files::default();
        let server = files.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = server.answer(stream);
            }
        });
        Self {
            dir,
            root,
            base,
            files,
            key: generate_keypair().unwrap(),
            env: Vec::new(),
            append_to_staged: None,
            cancel_first: false,
        }
    }

    fn state_path(&self) -> PathBuf {
        self.dir.path().join("data/update_state.json")
    }

    fn updates(&self) -> PathBuf {
        self.dir.path().join("data/updates")
    }

    /// Packages the mock `name` as 0.2.0 and serves it with a manifest for `sequence` signed by
    /// the key the old version trusts.
    fn publish(&self, mocks: &Mocks, name: &str, sequence: u64) {
        self.publish_for(mocks, name, sequence, &TARGETS, &self.key);
    }

    fn publish_for(
        &self,
        mocks: &Mocks,
        name: &str,
        sequence: u64,
        targets: &[&str],
        key: &rune_update::packaging::manifest::Ed25519Keypair,
    ) {
        self.publish_archive(mocks.archive(name), sequence, targets, key);
    }

    fn publish_archive(
        &self,
        archive: Vec<u8>,
        sequence: u64,
        targets: &[&str],
        key: &rune_update::packaging::manifest::Ed25519Keypair,
    ) {
        let asset = format!("/piluz-0.2.0-linux-x86_64.tar.zst?tok={ASSET_TOKEN}");
        let manifest = ManifestBuildInput {
            app: "piluz".into(),
            artifact: "desktop".into(),
            channel: "stable".into(),
            sequence,
            version: "0.2.0".into(),
            rollout_percent: 100,
            required: false,
            notes: None,
            targets: targets
                .iter()
                .map(|target| TargetArtifactInput {
                    target_key: (*target).into(),
                    url: format!("{}{asset}", self.base),
                    size: archive.len() as u64,
                    checksum: sha256_checksum(&archive),
                    patches: Vec::new(),
                })
                .collect(),
        };
        let manifest = build_and_sign_manifest(&manifest, Some(key.secret_key())).unwrap();
        self.files.serve("/latest.json", manifest.into_bytes());
        self.files.serve(&asset, archive);
    }

    /// Like [`Self::run_old_version`], with the installed copy of this binary as the old version
    /// and no word on which install to update.
    fn run_installed_copy(&self) -> Value {
        self.run(&self.root.join("bin/piluz"), None)
    }

    /// Runs the old version once and returns what it printed. Its errors and its log must not
    /// name a directory, the server, or the query of the archive URL.
    fn run_old_version(&self) -> Value {
        self.run_old_version_at(&self.root.join("bin/piluz"))
    }

    fn run_old_version_at(&self, exe: &Path) -> Value {
        self.run(&std::env::current_exe().unwrap(), Some(exe))
    }

    fn run(&self, program: &Path, exe: Option<&Path>) -> Value {
        let dir = self.dir.path();
        let settings = json!({
            "manifest_url": format!("{}/latest.json", self.base),
            "public_key": self.key.public_key_base64(),
            "state_path": self.state_path(),
            "exe": exe,
            "append_to_staged": self.append_to_staged,
            "cancel_first": self.cancel_first,
        });
        let output = Command::new(program)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", dir.join("home"))
            .env("XDG_RUNTIME_DIR", dir)
            .env(OLD_VERSION_ENV, settings.to_string())
            .envs(self.env.iter().map(|(k, v)| (k, v)))
            .current_dir(dir)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_ok(&output, "the old version");
        let printed = String::from_utf8(output.stdout).unwrap();
        let logged = String::from_utf8_lossy(&output.stderr);
        for secret in [dir.to_str().unwrap(), "127.0.0.1", ASSET_TOKEN] {
            assert!(!printed.contains(secret), "{printed}");
            // rune-update prints some lines to stderr itself, and those can name a directory.
            let logged = logged.lines().filter(|line| {
                secret == ASSET_TOKEN || secret == "127.0.0.1" || !line.starts_with("updater: ")
            });
            for line in logged {
                assert!(!line.contains(secret), "{line}");
            }
        }
        serde_json::from_str(&printed).unwrap()
    }

    /// Waits for the update helper to finish and returns whether it reported success.
    fn helper_result(&self) -> bool {
        let report = self.updates().join("apply-timing.json");
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Ok(bytes) = fs::read(&report) {
                let report: Value = serde_json::from_slice(&bytes).unwrap();
                return report["ok"].as_bool().unwrap();
            }
            assert!(
                Instant::now() < deadline,
                "the update helper never finished"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_started(&self, banner: &str) {
        let marker = self.root.with_file_name(format!("started-{banner}"));
        let deadline = Instant::now() + TIMEOUT;
        while !marker.exists() {
            assert!(Instant::now() < deadline, "{banner} never started");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn installed_banner(&self) -> String {
        let output = Command::new(self.root.join("bin/piluz"))
            .arg("--version")
            .output()
            .unwrap();
        assert_ok(&output, "the installed piluz");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn recorded_sequence(&self) -> Option<u64> {
        let state = fs::read(self.state_path()).ok()?;
        let state: Value = serde_json::from_slice(&state).unwrap();
        state["last_sequence"].as_u64()
    }

    /// The old version is still installed and nothing was recorded or left ready to install.
    fn assert_untouched(&self, sequence: Option<u64>) {
        assert_eq!(self.installed_banner(), OLD);
        assert_eq!(self.recorded_sequence(), sequence);
        let ready: Vec<PathBuf> = fs::read_dir(self.updates())
            .map(|dir| dir.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        assert!(
            !ready.iter().any(|p| p.join("unpacked").exists()),
            "{ready:?}"
        );
    }

    fn requested_archive(&self) -> bool {
        self.files
            .requested()
            .iter()
            .any(|p| p.contains(".tar.zst"))
    }
}

#[track_caller]
fn assert_stage_error(result: &Value, expected: &str) {
    assert_eq!(result["can"], true, "{result}");
    assert_eq!(result["staged"], Value::Null, "{result}");
    assert_eq!(result["applied"], false, "{result}");
    let error = result["stage_error"].as_str().unwrap();
    assert!(error.contains(expected), "{error}");
}

fn a_cancelled_download_installs_nothing(mocks: &Mocks) {
    let mut bench = Bench::new(mocks);
    bench.publish(mocks, "new", 7);
    bench.cancel_first = true;
    let old = bench.run_old_version();
    assert_eq!(old["cancel_error"], "update cancelled");
    // The next click starts over and shows how far it has come.
    assert_eq!(old["staged"], "0.2.0", "{old}");
    assert_eq!(
        old["steps"],
        json!(["Downloading", "Unpacking", "Verifying"])
    );
    assert_eq!(old["percent"], 100);
    assert_eq!(old["percent_only_rises"], true);
    assert_eq!(old["applied"], true, "{old}");
    assert!(bench.helper_result());
    assert_eq!(bench.installed_banner(), NEW);
}

fn installs_a_signed_release(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    let receipt = fs::read(bench.root.join("install.json")).unwrap();
    assert_eq!(bench.installed_banner(), OLD);
    bench.publish(mocks, "new", 7);

    let result = bench.run_old_version();
    assert_eq!(result["can"], true, "{result}");
    assert_eq!(result["staged"], "0.2.0", "{result}");
    assert_eq!(result["applied"], true, "{result}");
    assert!(bench.helper_result());

    assert_eq!(bench.installed_banner(), NEW);
    assert_eq!(bench.recorded_sequence(), Some(7));
    // The new version was started, and the archive's other files came along.
    bench.wait_started(NEW);
    let desktop = "share/applications/app.piluz.client.desktop";
    assert!(bench.root.join(desktop).is_file());
    // The next update needs the receipt, which the archive does not have.
    let kept: Value =
        serde_json::from_slice(&fs::read(bench.root.join("install.json")).unwrap()).unwrap();
    let before: Value = serde_json::from_slice(&receipt).unwrap();
    assert_eq!(kept["schema"], before["schema"]);
    assert_eq!(kept["channel"], before["channel"]);
    // The old copy is gone.
    let mut left: Vec<String> = fs::read_dir(bench.root.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    left.sort();
    assert_eq!(left, ["piluz".to_owned(), format!("started-{NEW}")]);
}

fn refuses_an_untrusted_signature(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    bench.publish_for(mocks, "new", 7, &TARGETS, &generate_keypair().unwrap());
    assert_stage_error(&bench.run_old_version(), "update manifest rejected");
    assert!(!bench.requested_archive());
    bench.assert_untouched(None);

    // Signed by the right key, then changed to offer another version.
    bench.publish(mocks, "new", 7);
    let served = bench.files.served.lock().unwrap().clone();
    let (path, manifest) = served.iter().find(|(p, _)| p == "/latest.json").unwrap();
    let changed = String::from_utf8(manifest.clone())
        .unwrap()
        .replace("0.2.0\"", "0.3.0\"");
    assert_ne!(changed.as_bytes(), manifest.as_slice());
    bench.files.serve(path, changed.into_bytes());
    assert_stage_error(&bench.run_old_version(), "update manifest rejected");
    assert!(!bench.requested_archive());
    bench.assert_untouched(None);
}

fn refuses_a_changed_archive(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    bench.publish(mocks, "new", 7);
    let served = bench.files.served.lock().unwrap().clone();
    let (path, archive) = served.iter().find(|(p, _)| p.contains(".zst")).unwrap();
    let mut changed = archive.clone();
    let middle = changed.len() / 2;
    changed[middle] ^= 1;
    bench.files.serve(path, changed);
    assert_stage_error(&bench.run_old_version(), "signed checksum");
    assert!(bench.requested_archive());
    bench.assert_untouched(None);
}

/// `run_old_version` checks that neither the error nor the log has the URL or a path.
fn a_failed_download_names_no_url(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    bench.publish(mocks, "new", 7);
    let mut served = bench.files.served.lock().unwrap();
    served.retain(|(path, _)| path == "/latest.json");
    drop(served);
    assert_stage_error(&bench.run_old_version(), "the download could not start");
    assert!(bench.requested_archive());
    bench.assert_untouched(None);
}

/// The installer's error for this one names the staging directory.
fn refuses_an_archive_without_piluz(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    let files = bench.dir.path().join("files");
    fs::create_dir_all(files.join("share")).unwrap();
    fs::write(files.join("share/readme"), "no program here").unwrap();
    let archive = bench.dir.path().join("files.tar.zst");
    let output = Command::new("tar")
        .args(["--zstd", "-cf"])
        .arg(&archive)
        .arg("-C")
        .arg(&files)
        .arg("share")
        .output()
        .unwrap();
    assert_ok(&output, "tar");
    bench.publish_archive(fs::read(archive).unwrap(), 7, &TARGETS, &bench.key);
    assert_stage_error(&bench.run_old_version(), "update not installed");
    bench.assert_untouched(None);
}

fn refuses_changed_staged_files(mocks: &Mocks) {
    let mut bench = Bench::new(mocks);
    bench.publish(mocks, "new", 7);
    bench.append_to_staged = Some("unpacked/bin/piluz");
    let result = bench.run_old_version();
    assert_eq!(result["staged"], "0.2.0", "{result}");
    assert_eq!(result["applied"], false, "{result}");
    let error = result["apply_error"].as_str().unwrap();
    assert!(error.contains("could not replace"), "{error}");
    assert_eq!(bench.installed_banner(), OLD);
}

fn refuses_a_lower_sequence(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    fs::create_dir_all(bench.state_path().parent().unwrap()).unwrap();
    fs::write(
        bench.state_path(),
        json!({"last_sequence": 8, "last_digest": format!("sha256:{}", "ab".repeat(32))})
            .to_string(),
    )
    .unwrap();
    fs::set_permissions(bench.state_path(), fs::Permissions::from_mode(0o600)).unwrap();
    bench.publish(mocks, "new", 7);
    assert_stage_error(&bench.run_old_version(), "rollback rejected (7 < 8)");
    // The same number for other files is refused too.
    bench.publish(mocks, "new", 8);
    assert_stage_error(
        &bench.run_old_version(),
        "already used for a different payload",
    );
    assert!(!bench.requested_archive());
    bench.assert_untouched(Some(8));
}

fn refuses_a_wrong_version_banner(mocks: &Mocks) {
    for name in ["other-version", "no-channel"] {
        let bench = Bench::new(mocks);
        bench.publish(mocks, name, 7);
        assert_stage_error(&bench.run_old_version(), "--version check");
        assert!(bench.requested_archive());
        bench.assert_untouched(None);
    }
}

fn refuses_a_missing_target(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    bench.publish_for(mocks, "new", 7, &["linux-x86_64"], &bench.key);
    assert_stage_error(&bench.run_old_version(), "update not installed");
    assert!(!bench.requested_archive());
    bench.assert_untouched(None);
}

/// `--install-linux` is how a user of the tarball gets an install that can update itself.
fn updates_an_install_linux_install(mocks: &Mocks) {
    let mut bench = Bench::new(mocks);
    fs::remove_dir_all(&bench.root).unwrap();
    let home = bench.dir.path().join("home");
    // This binary has the same helper entry point as the real one.
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--install-linux", "--no-xdg"])
        .env_clear()
        .env("HOME", &home)
        .output()
        .unwrap();
    assert_ok(&output, "--install-linux");
    bench.root = home.join(".local/lib/piluz");
    assert!(bench.root.join("install.json").is_file());
    let link = home.join(".local/bin/piluz");
    assert_eq!(
        link.canonicalize().unwrap(),
        bench.root.canonicalize().unwrap().join("bin/piluz")
    );

    bench.publish(mocks, "new", 7);
    // A debug build does not replace itself unasked.
    let result = bench.run_installed_copy();
    assert_eq!(result["can"], false, "{result}");
    assert_eq!(bench.files.requested(), Vec::<String>::new());
    // As the user starts it, through the link.
    let result = bench.run_old_version_at(&link);
    assert_eq!(result["applied"], true, "{result}");
    assert!(bench.helper_result());
    assert_eq!(bench.installed_banner(), NEW);
    assert!(link.exists());
}

fn install_linux_registers_menu_icons_and_uninstalls_them(mocks: &Mocks) {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("archive.tar.zst");
    fs::write(&archive, mocks.archive("new")).unwrap();
    let extracted = dir.path().join("extracted");
    fs::create_dir_all(&extracted).unwrap();
    let output = Command::new("tar")
        .args(["--zstd", "-xf"])
        .arg(&archive)
        .arg("-C")
        .arg(&extracted)
        .output()
        .unwrap();
    assert_ok(&output, "tar");

    assert!(
        fs::symlink_metadata(extracted.join("share/applications/app.piluz.client.desktop"))
            .is_ok_and(|m| m.is_file())
    );
    assert!(
        fs::symlink_metadata(
            extracted.join("share/icons/hicolor/scalable/apps/app.piluz.client.svg")
        )
        .is_ok_and(|m| m.is_file())
    );
    for size in [128, 256, 512] {
        for name in ["app.piluz.client", "piluz"] {
            let icon = extracted.join(format!("share/icons/hicolor/{size}x{size}/apps/{name}.png"));
            assert!(
                fs::symlink_metadata(&icon).is_ok_and(|m| m.is_file()),
                "missing regular icon {}",
                icon.display()
            );
        }
    }

    let installer = extracted.join("bin/piluz");
    fs::copy(std::env::current_exe().unwrap(), &installer).unwrap();
    fs::set_permissions(&installer, fs::Permissions::from_mode(0o755)).unwrap();

    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();

    let output = Command::new(&installer)
        .args(["--install-linux"])
        .env_clear()
        .env("HOME", &home)
        .output()
        .unwrap();
    assert_ok(&output, "--install-linux");

    let prefix = home.join(".local/lib/piluz");
    let desktop_path = home.join(".local/share/applications/app.piluz.client.desktop");
    let desktop = fs::read_to_string(&desktop_path).unwrap();
    assert!(desktop.contains("\nIcon=piluz\n"), "{desktop}");

    let mut expected_icons = Vec::new();
    for size in [128, 256, 512] {
        let staged_icon = prefix.join(format!("share/icons/hicolor/{size}x{size}/apps/piluz.png"));
        assert!(
            fs::symlink_metadata(&staged_icon).is_ok_and(|m| m.is_file()),
            "missing {}",
            staged_icon.display()
        );
        let xdg_icon = home.join(format!(
            ".local/share/icons/hicolor/{size}x{size}/apps/piluz.png"
        ));
        assert!(
            fs::symlink_metadata(&xdg_icon).is_ok_and(|m| m.is_file()),
            "missing {}",
            xdg_icon.display()
        );
        expected_icons.push(xdg_icon.to_string_lossy().into_owned());
    }
    expected_icons.sort();

    let receipt: Value =
        serde_json::from_slice(&fs::read(prefix.join("install.json")).unwrap()).unwrap();
    assert_eq!(receipt["xdg_registered"], true, "{receipt}");
    let mut recorded_icons: Vec<String> = receipt["installed_icons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    recorded_icons.sort();
    assert_eq!(recorded_icons, expected_icons, "{receipt}");

    let output = Command::new(&installer)
        .args(["--uninstall-linux"])
        .env_clear()
        .env("HOME", &home)
        .output()
        .unwrap();
    assert_ok(&output, "--uninstall-linux");

    assert!(!prefix.exists());
    assert!(fs::symlink_metadata(home.join(".local/bin/piluz")).is_err());
    assert!(!desktop_path.exists());
    for size in [128, 256, 512] {
        let xdg_icon = home.join(format!(
            ".local/share/icons/hicolor/{size}x{size}/apps/piluz.png"
        ));
        assert!(fs::symlink_metadata(&xdg_icon).is_err());
    }
}

fn updates_xdg_icons_on_self_update(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    fs::write(
        bench.root.join("install.json"),
        r#"{"schema":1,"channel":"stable","installed_at":1,"xdg_registered":true,"installed_icons":[]}"#,
    )
    .unwrap();
    bench.publish(mocks, "new", 7);

    let result = bench.run_old_version();
    assert_eq!(result["applied"], true, "{result}");
    assert!(bench.helper_result());
    bench.wait_started(NEW);

    let home = bench.dir.path().join("home");
    let desktop =
        fs::read_to_string(home.join(".local/share/applications/app.piluz.client.desktop"))
            .unwrap();
    assert!(desktop.contains("\nIcon=piluz\n"), "{desktop}");

    let mut expected_icons = Vec::new();
    for size in [128, 256, 512] {
        let icon = home.join(format!(
            ".local/share/icons/hicolor/{size}x{size}/apps/piluz.png"
        ));
        assert!(
            fs::symlink_metadata(&icon).is_ok_and(|m| m.is_file()),
            "missing {}",
            icon.display()
        );
        expected_icons.push(icon.to_string_lossy().into_owned());
    }
    expected_icons.sort();

    let receipt: Value =
        serde_json::from_slice(&fs::read(bench.root.join("install.json")).unwrap()).unwrap();
    assert_eq!(receipt["xdg_registered"], true, "{receipt}");
    let mut recorded_icons: Vec<String> = receipt["installed_icons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    recorded_icons.sort();
    assert_eq!(recorded_icons, expected_icons, "{receipt}");
}

fn restores_after_early_exit(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    bench.publish(mocks, "exits-at-start", 7);
    let result = bench.run_old_version();
    assert_eq!(result["staged"], "0.2.0", "{result}");
    assert_eq!(result["applied"], false, "{result}");
    assert_eq!(result["blocked"], false, "{result}");
    let error = result["apply_error"].as_str().unwrap();
    assert!(error.contains("did not start the last time"), "{error}");
    assert_eq!(result["blocked_after_apply"], true, "{result}");
    let retry = result["retry_error"].as_str().unwrap();
    assert!(retry.contains("did not start the last time"), "{retry}");
    assert!(!bench.helper_result());
    // The archive passed every check, so its sequence stays recorded.
    bench.assert_untouched(Some(7));

    // A fixed release with another archive installs.
    fs::remove_file(bench.updates().join("apply-timing.json")).unwrap();
    bench.publish(mocks, "new", 8);
    let result = bench.run_old_version();
    // The same version from another archive is not the release that failed.
    assert_eq!(result["offered"], "0.2.0", "{result}");
    assert_eq!(result["blocked"], false, "{result}");
    assert_eq!(result["applied"], true, "{result}");
    assert!(bench.helper_result());
    assert_eq!(bench.installed_banner(), NEW);
}

fn restores_after_late_exit(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    bench.publish(mocks, "exits-before-frame", 7);
    let result = bench.run_old_version();
    // The old version has quit by the time the new one fails, so the helper starts it again.
    assert_eq!(result["applied"], true, "{result}");
    assert!(!bench.helper_result());
    bench.wait_started(OLD);
    bench.assert_untouched(Some(7));
    let result = bench.run_old_version();
    // The check already says so, before anyone clicks.
    assert_eq!(result["offered"], "0.2.0", "{result}");
    assert_eq!(result["blocked"], true, "{result}");
    assert_stage_error(&result, "did not start the last time");
}

#[track_caller]
fn assert_not_replaceable(bench: &Bench, exe: &Path) {
    let result = bench.run_old_version_at(exe);
    assert_eq!(result["can"], false, "{result}");
    let error = result["stage_error"].as_str().unwrap();
    assert!(error.contains("cannot update itself"), "{error}");
    assert_eq!(bench.files.requested(), Vec::<String>::new());
    assert!(!bench.updates().exists());
    bench.assert_untouched(None);
}

/// Piluz checks the manifest, then rune-update's installer reads it again.
fn refuses_a_changing_release(mocks: &Mocks) {
    let bench = Bench::new(mocks);
    let manifest = || {
        let served = bench.files.served.lock().unwrap();
        let (_, body) = served.iter().find(|(p, _)| p == "/latest.json").unwrap();
        body.clone()
    };
    bench.publish(mocks, "new", 7);
    let first = manifest();
    bench.publish(mocks, "new", 8);
    assert_ne!(first, manifest());
    // One for the notice and one for the first check of the install.
    bench.files.serve_once("/latest.json", first.clone());
    bench.files.serve_once("/latest.json", first);
    assert_stage_error(&bench.run_old_version(), "changed during the check");
    assert!(!bench.requested_archive());
    bench.assert_untouched(None);
}

fn an_appimage_needs_its_own_file(mocks: &Mocks) {
    let mut bench = Bench::new(mocks);
    let image = bench.dir.path().join("home/apps/Piluz.AppImage");
    fs::copy(mocks.path("old"), &image).unwrap();
    bench.env = vec![
        ("APPIMAGE", image.to_str().unwrap().to_owned()),
        ("APPDIR", bench.root.to_str().unwrap().to_owned()),
    ];
    bench.publish(mocks, "new", 7);
    let result = bench.run_old_version();
    assert_eq!(result["can"], true, "{result}");
    assert_eq!(result["can_install_offer"], false, "{result}");
    assert_eq!(result["staged"], Value::Null, "{result}");
    assert!(!bench.requested_archive());

    let targets = [&TARGETS[..], &["linux-x64-appimage"]].concat();
    bench.publish_for(mocks, "new", 7, &targets, &bench.key);
    let result = bench.run_old_version();
    assert_eq!(result["can_install_offer"], true, "{result}");
    // The test signs the .tar.zst for that target, which is not an AppImage.
    assert_eq!(result["staged"], Value::Null, "{result}");
    assert_eq!(
        fs::read(&image).unwrap(),
        fs::read(mocks.path("old")).unwrap()
    );
    bench.assert_untouched(None);
}

/// A terminal that runs as an AppImage passes its variables on to the programs started in it.
fn never_replaces_another_appimage(mocks: &Mocks) {
    let mut bench = Bench::new(mocks);
    let terminal = bench.dir.path().join("home/apps/Terminal.AppImage");
    fs::copy(mocks.path("old"), &terminal).unwrap();
    let mounted = bench.dir.path().join("mounted");
    fs::create_dir(&mounted).unwrap();
    bench.publish(mocks, "new", 7);
    let exe = bench.root.join("bin/piluz");
    bench.env = vec![("APPIMAGE", terminal.to_str().unwrap().to_owned())];
    assert_not_replaceable(&bench, &exe);
    bench
        .env
        .push(("APPDIR", mounted.to_str().unwrap().to_owned()));
    assert_not_replaceable(&bench, &exe);
    // Everything runs from below the root directory.
    for root in ["/", "//", "/."] {
        bench.env.pop();
        bench.env.push(("APPDIR", root.to_owned()));
        assert_not_replaceable(&bench, &exe);
    }
}

fn never_replaces_dot_local(mocks: &Mocks) {
    let bench = Bench::with_root(mocks, "home/.local");
    bench.publish(mocks, "new", 7);
    let exe = bench.root.join("bin/piluz");
    // Refused even with a receipt, since the swap would replace all of `~/.local`.
    assert_not_replaceable(&bench, &exe);
    fs::remove_file(bench.root.join("install.json")).unwrap();
    assert_not_replaceable(&bench, &exe);
}

fn never_replaces_other_installs(mocks: &Mocks) {
    let mut bench = Bench::new(mocks);
    bench.publish(mocks, "new", 7);
    let exe = bench.root.join("bin/piluz");
    // A sandbox updates its own apps.
    bench.env = vec![("FLATPAK_ID", "app.piluz.client".to_owned())];
    assert_not_replaceable(&bench, &exe);
    bench.env.clear();
    // Installed for another channel, or not by the installer.
    let receipt = bench.root.join("install.json");
    let stable = fs::read_to_string(&receipt).unwrap();
    fs::write(&receipt, stable.replace("stable", "beta")).unwrap();
    assert_not_replaceable(&bench, &exe);
    fs::remove_file(&receipt).unwrap();
    assert_not_replaceable(&bench, &exe);

    // The data directory is inside the install directory, so a swap would remove it.
    let bench = Bench::with_root(mocks, "data");
    bench.publish(mocks, "new", 7);
    assert_not_replaceable(&bench, &bench.root.join("bin/piluz"));
}
