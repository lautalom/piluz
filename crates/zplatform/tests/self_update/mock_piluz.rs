//! Stands in for an installed Piluz. `self_update.rs` compiles it with `rustc` once per version,
//! passing the `--version` line and the behavior at build time.
//!
//! Started by the update helper, it answers the way Rune does: `M` on entering `main`, then it
//! waits for `G`, which says the old process is gone, then `R` for the first frame. It then
//! leaves the file `started-<BANNER>` next to the install directory.

use std::io::{Read, Write};

fn main() {
    if std::env::args().any(|arg| arg == "--version") {
        println!("{}", env!("MOCK_BANNER"));
        return;
    }
    let mode = env!("MOCK_MODE");
    if mode == "exit-at-start" {
        std::process::exit(3);
    }
    let fd = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|n| format!("/proc/self/fd/{n}"))
    };
    if let (Some(ready), Some(wait)) = (fd("RUNE_UPDATE_READY_FD"), fd("RUNE_UPDATE_WAIT_FD")) {
        let mut ready = std::fs::OpenOptions::new().write(true).open(ready).unwrap();
        ready.write_all(b"M").unwrap();
        let mut go = [0u8];
        std::fs::File::open(wait)
            .unwrap()
            .read_exact(&mut go)
            .unwrap();
        assert_eq!(&go, b"G");
        if mode == "exit-before-frame" {
            std::process::exit(4);
        }
        ready.write_all(b"R").unwrap();
    }
    let exe = std::env::current_exe().unwrap();
    let apps = exe.ancestors().nth(3).unwrap();
    std::fs::write(apps.join(format!("started-{}", env!("MOCK_BANNER"))), "").unwrap();
}
