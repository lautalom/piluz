//! Refuses an unknown `PILUZ_UPDATE_CHANNEL`, then embeds the Piluz icon in `piluz.exe`, where
//! Explorer and the taskbar look for it. Builds for other targets skip the icon. Without `rc.exe` a
//! Windows build only warns, unless `PILUZ_REQUIRE_WIN_ICON=1`, which the release workflow sets,
//! makes that an error.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[path = "src/update_channel.rs"]
mod update_channel;

fn main() -> ExitCode {
    println!("cargo:rerun-if-changed=../../packaging/icons/app.piluz.client.ico");
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");
    println!("cargo:rerun-if-env-changed=PILUZ_REQUIRE_WIN_ICON");
    println!("cargo:rerun-if-env-changed=PILUZ_UPDATE_CHANNEL");
    // Any other name compiles, but such a build could never install an update.
    if let Err(err) = update_channel::check(env::var_os("PILUZ_UPDATE_CHANNEL").as_deref()) {
        eprintln!("{err}");
        return ExitCode::FAILURE;
    }
    let env_is = |name: &str, value: &str| env::var(name).is_ok_and(|v| v == value);
    if !env_is("CARGO_CFG_TARGET_OS", "windows") || !env_is("CARGO_CFG_TARGET_ENV", "msvc") {
        return ExitCode::SUCCESS;
    }
    let Some(rc) = find_rc() else {
        if env_is("PILUZ_REQUIRE_WIN_ICON", "1") {
            eprintln!(
                "rc.exe not found, and PILUZ_REQUIRE_WIN_ICON=1 requires the Windows executable icon"
            );
            return ExitCode::FAILURE;
        }
        println!(
            "cargo:warning=rc.exe not found; piluz.exe will not embed the Windows executable icon"
        );
        return ExitCode::SUCCESS;
    };
    match compile_icon(&rc) {
        Ok(res) => {
            println!("cargo:rustc-link-arg-bin=piluz={}", res.display());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("could not embed the Windows executable icon: {err}");
            ExitCode::FAILURE
        }
    }
}

/// `rc.exe` from `PATH`, else from the newest Windows 10 or 11 SDK that has one.
fn find_rc() -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    let on_path = env::split_paths(&path)
        .map(|dir| dir.join("rc.exe"))
        .find(|rc| rc.is_file());
    if on_path.is_some() {
        return on_path;
    }
    // rc.exe runs on the building machine, whose architecture is this script's own.
    let arch = match env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return None,
    };
    let sdk = env::var_os("WindowsSdkDir").map(PathBuf::from);
    let program_files = env::var_os("ProgramFiles(x86)")
        .map(|dir| PathBuf::from(dir).join("Windows Kits").join("10"));
    [sdk, program_files]
        .into_iter()
        .flatten()
        .find_map(|kit| newest_rc(&kit.join("bin"), arch))
}

/// `<bin>\10.*\<arch>\rc.exe` with the highest version, compared number by number.
fn newest_rc(bin: &Path, arch: &str) -> Option<PathBuf> {
    fs::read_dir(bin)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version = name
                .to_str()?
                .split('.')
                .map(|part| part.parse::<u32>().ok())
                .collect::<Option<Vec<_>>>()?;
            let rc = entry.path().join(arch).join("rc.exe");
            (version.first() == Some(&10) && rc.is_file()).then_some((version, rc))
        })
        .max()
        .map(|(_, rc)| rc)
}

/// Compiles the icon to a `.res` file the MSVC linker takes as an input.
fn compile_icon(rc: &Path) -> Result<PathBuf, String> {
    let dir_from = |name: &str| {
        env::var_os(name)
            .map(PathBuf::from)
            .ok_or_else(|| format!("{name} is not set"))
    };
    let manifest_dir = dir_from("CARGO_MANIFEST_DIR")?;
    let out_dir = dir_from("OUT_DIR")?;
    let icon = manifest_dir
        .ancestors()
        .nth(2)
        .ok_or("the workspace root was not found")?
        .join("packaging")
        .join("icons")
        .join("app.piluz.client.ico");
    let icon = icon
        .to_str()
        .ok_or_else(|| format!("the icon path is not valid Unicode: {}", icon.display()))?;
    if icon.chars().any(|c| c == '"' || c.is_control()) {
        return Err(format!(
            "the icon path has a quote or control character: {icon:?}"
        ));
    }

    let script = out_dir.join("piluz.rc");
    let res = out_dir.join("piluz.res");
    // rc.exe reads the file in the system's code page unless told that it is UTF-8.
    let source = format!(
        "#pragma code_page(65001)\n1 ICON \"{}\"\n",
        icon.replace('\\', "\\\\")
    );
    fs::write(&script, source).map_err(|err| format!("writing {}: {err}", script.display()))?;
    let output = Command::new(rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&script)
        .output()
        .map_err(|err| format!("starting {}: {err}", rc.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} failed with {}\n{}{}",
            rc.display(),
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(res)
}
