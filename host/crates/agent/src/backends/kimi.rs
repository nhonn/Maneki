//! Kimi Code's `kimi` and the archived Kimi CLI that also installed a `kimi`.

use std::io::Read;
use std::path::Path;

/// How much of a `kimi` is read to tell which one it is: Kimi Code's installer reads as much.
const SNIFF_BYTES: u64 = 4096;

/// `path` is the archived Kimi CLI (Moonshot's Python `kimi-cli`, replaced by Kimi Code), told apart as Kimi Code's
/// installer does before renaming it to `kimi-legacy`: its launcher names the `kimi_cli` package near the top.
// ponytail: its standalone binary (a GitHub release) and uv's Windows `kimi.exe` launcher don't name it there, and
// run as Kimi Code would, as they would after Kimi Code's own installer.
pub(super) fn archived(path: &Path) -> bool {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if dirs::home_dir().is_some_and(|home| real.starts_with(home.join(".kimi-code"))) {
        return false;
    }
    let mut head = Vec::new();
    let read = std::fs::File::open(&real).and_then(|file| file.take(SNIFF_BYTES).read_to_end(&mut head));
    read.is_ok() && head.windows(b"kimi_cli".len()).any(|w| w == b"kimi_cli")
}
