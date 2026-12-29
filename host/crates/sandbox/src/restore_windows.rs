//! Putting a locked path back on Windows while the tree may still be running. Each folder from the writable root
//! down is opened without following a reparse point (junction, symlink) and held open without `FILE_SHARE_DELETE`
//! until the restore is done, so none of them can be renamed, removed or swapped for a junction meanwhile; a reparse
//! point standing where a folder was is removed, never followed. Files and folders are made with "create new", which
//! fails on anything the tree made at that name in the meantime instead of writing through it. (The sandboxed tree
//! can't make junctions or symlinks itself, measured; one moved in from elsewhere in the root is what this guards.)

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path};

use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

use crate::locks::Entry;

/// Replaces whatever is at `path` (absolute, resolved, inside `root`) with `entry`, recreating the folders between
/// `root` and it; above `root` nothing is changed.
pub(crate) fn restore(root: &Path, path: &Path, entry: &Entry) -> io::Result<()> {
    let below = path.parent().and_then(|p| p.strip_prefix(root).ok()).ok_or_else(|| invalid("outside its root"))?;
    let mut held = vec![pin(root)?];
    let mut dir = root.to_path_buf();
    for component in below.components() {
        let Component::Normal(name) = component else { return Err(invalid("a locked path must be resolved")) };
        dir.push(name);
        match kind(&dir)? {
            Kind::Dir => {}
            Kind::Missing => fs::create_dir(&dir)?,
            Kind::Other => {
                remove(&dir)?;
                fs::create_dir(&dir)?;
            }
        }
        held.push(pin(&dir)?);
    }
    remove(path)?;
    write(path, entry)
}

/// Opens a real folder (not a reparse point) so it can't be renamed or removed while the handle lives.
fn pin(dir: &Path) -> io::Result<File> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir)?;
    let attributes = file.metadata()?.file_attributes();
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(invalid("a folder above a locked path was swapped while it was restored"));
    }
    Ok(file)
}

enum Kind {
    Dir,
    Missing,
    /// A file, or a reparse point (`symlink_metadata` reports a junction as a symlink, not a folder).
    Other,
}

fn kind(path: &Path) -> io::Result<Kind> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(Kind::Dir),
        Ok(_) => Ok(Kind::Other),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Kind::Missing),
        Err(e) => Err(e),
    }
}

/// Removes `path` without following it: a junction or symlink goes, not what it points at.
fn remove(path: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let directory = meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0;
    match (meta.file_type().is_symlink(), directory) {
        (true, true) => fs::remove_dir(path),
        (true, false) => fs::remove_file(path),
        // `remove_dir_all` deletes junctions inside without following them.
        (false, true) => fs::remove_dir_all(path),
        (false, false) => {
            // A read-only file can't be deleted until the attribute is cleared.
            let mut permissions = meta.permissions();
            if permissions.readonly() {
                #[expect(clippy::permissions_set_readonly_false, reason = "Windows: only clears the attribute")]
                permissions.set_readonly(false);
                fs::set_permissions(path, permissions)?;
            }
            fs::remove_file(path)
        }
    }
}

fn write(path: &Path, entry: &Entry) -> io::Result<()> {
    match entry {
        Entry::Missing => Ok(()),
        Entry::Special => Err(invalid("a special file can't be restored")),
        Entry::Link(_) => Err(invalid("a locked link can't be restored on Windows")),
        Entry::File { bytes, .. } => OpenOptions::new().write(true).create_new(true).open(path)?.write_all(bytes),
        Entry::Dir { children, .. } => {
            fs::create_dir(path)?;
            let _held = pin(path)?;
            children.iter().try_for_each(|(name, child)| write(&path.join(name), child))
        }
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
