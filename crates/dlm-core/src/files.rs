//! Changing small text files without the risk of losing them.

use std::fs::File;
use std::io::Write;
use std::path::Path;

/// Replaces the contents of `path`, or creates it with its folder. Writes to
/// a file next to it and renames that, so neither a crash nor a full disk
/// leaves half a file. A symlink stays, and so do an existing file's
/// permissions.
pub fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    // Of a symlink, the file it points to: renaming would replace the link.
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(folder) = real.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut tmp = real.clone().into_os_string();
    tmp.push(".tmp");
    let mut file = File::create(&tmp)?;
    if let Ok(old) = std::fs::metadata(&real) {
        file.set_permissions(old.permissions())?;
    }
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&tmp, &real)
}
