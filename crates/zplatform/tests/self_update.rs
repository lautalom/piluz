//! Installs signed releases over a scratch install, from the manifest to the swap.
//!
//! Each case has a loopback HTTP server, an archive from `scripts/package-linux.sh` holding a
//! mock `piluz`, and a manifest signed with a new Ed25519 key. The old version runs as a child
//! process, because the update helper replaces the install only once that process has exited.
//! This binary is the child and the update helper too, so it has its own `main`.

#![forbid(unsafe_code)]

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "self_update/linux.rs"]
mod linux;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() {
    linux::main();
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() {
    println!("self_update: skipped, scripts/package-linux.sh only packages Linux x86_64");
}
