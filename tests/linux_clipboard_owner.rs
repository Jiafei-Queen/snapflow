#![cfg(target_os = "linux")]

use std::path::Path;

use snapflow::platform::linux::clipboard::spawn_clipboard_owner;

#[test]
fn clipboard_owner_subcommand_confirms_takeover_over_pipe() {
    let exe = Path::new(env!("CARGO_BIN_EXE_snapflow"));
    spawn_clipboard_owner(
        exe,
        "hello from snapflow test",
        &["--dry-run", "--timeout-secs=1"],
    )
    .expect("clipboard-owner should confirm takeover");
}
