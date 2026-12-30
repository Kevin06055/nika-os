//! Identifies the running kernel boot, so journal entries from an earlier one
//! are not mistaken for the present state of its controls.

use std::fs::File;
use std::io::Read;
use std::path::Path;

/// Both fields are optional. Without them nothing is classified as a reboot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Boot {
    /// `/proc/sys/kernel/random/boot_id`.
    pub id: Option<String>,
    /// Seconds since the Unix epoch, from `btime` in `/proc/stat`. Dates
    /// journal entries written without a boot ID.
    pub started: Option<u64>,
}

impl Boot {
    /// `root` is `/` on a live host, or a fixture directory.
    pub fn read(root: &Path) -> Self {
        let text = |path: &str, limit: u64| {
            let mut text = String::new();
            File::open(root.join(path))
                .ok()?
                .take(limit)
                .read_to_string(&mut text)
                .ok()?;
            Some(text)
        };
        Self {
            id: text("proc/sys/kernel/random/boot_id", 64)
                .map(|value| value.trim().to_owned())
                .filter(|value| {
                    value.len() == 36
                        && value
                            .bytes()
                            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
                }),
            started: text("proc/stat", 1024 * 1024).and_then(|stat| {
                stat.lines()
                    .find_map(|line| line.strip_prefix("btime "))?
                    .trim()
                    .parse()
                    .ok()
            }),
        }
    }
}
