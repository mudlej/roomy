//! The security chip (TPM 2.0) of a Windows guest, which Windows 11 does not install without:
//! how roomy runs swtpm, the program that plays it.

use crate::process::{DaemonFailure, KillOnDrop, spawn_listening};
use std::fs;
use std::path::Path;

pub const PROGRAM: &str = "swtpm";

/// Files swtpm keeps in its state directory.
pub const STATE_FILES: [&str; 4] = [".lock", "tpm2-00.permall", "tpm2-00.volatilestate", "tpm2-00.savestate"];

/// Starts swtpm keeping the chip's contents in `state_dir`, and waits until it has created
/// `socket`. It ends by itself when QEMU does.
pub fn start(swtpm: &Path, state_dir: &Path, socket: &Path, log: &Path) -> Result<KillOnDrop, DaemonFailure> {
    // swtpm splits its options at commas, which the name of a VM's folder may hold: it is given
    // a link beside the socket instead.
    let link = socket.with_extension("state");
    fs::create_dir_all(state_dir)
        .and_then(|()| std::os::unix::fs::symlink(state_dir, &link))
        .map_err(DaemonFailure::CannotRun)?;
    let args = [
        "socket".to_owned(),
        "--tpm2".to_owned(),
        "--tpmstate".to_owned(),
        format!("dir={}", link.display()),
        "--ctrl".to_owned(),
        format!("type=unixio,path={},mode=0600", socket.display()),
        "--terminate".to_owned(),
    ];
    spawn_listening(swtpm, &args, log, socket)
}
