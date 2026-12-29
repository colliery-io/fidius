// Copyright 2026 Colliery, Inc.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! File work that the file backend and the local cache share.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::CatalogError;

/// The lock file of a folder. The names of a backend never start with a dot, so
/// this one and the temporary ones cannot clash.
const LOCK: &str = ".lock";

/// The start of the name of an unfinished file or folder.
pub(crate) const TEMPORARY: &str = ".tmp-";

/// Run blocking file work off the async threads.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CatalogError> + Send + 'static,
) -> Result<T, CatalogError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| CatalogError::storage("run file work", e))?
}

pub(crate) fn failed(action: &str, path: &Path) -> impl FnOnce(io::Error) -> CatalogError {
    let action = format!("{action} {}", path.display());
    move |e| CatalogError::storage(action, e)
}

/// Put the names in a folder on the disk. Without it, a power loss can undo a
/// rename or a new folder.
pub(crate) fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Make a folder and its parents, on the disk.
pub(crate) fn make_dir(dir: &Path) -> Result<(), CatalogError> {
    if dir.is_dir() {
        return Ok(());
    }
    let parent = match dir.parent() {
        Some(parent) if parent != Path::new("") => parent,
        _ => Path::new("."),
    };
    make_dir(parent)?;
    match fs::create_dir(dir) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => Err(e),
        _ => sync_dir(parent),
    }
    .map_err(failed("make the folder", dir))
}

/// Open a lock file, and make it if it does not exist.
pub(crate) fn open_lock(path: &Path) -> Result<File, CatalogError> {
    // A shared lock on NFS needs the right to read.
    File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(failed("open", path))
}

/// Lock `dir` until the file drops. Makes the folder.
pub(crate) fn lock(dir: &Path) -> Result<File, CatalogError> {
    make_dir(dir)?;
    let path = dir.join(LOCK);
    let file = open_lock(&path)?;
    file.lock().map_err(failed("lock", &path))?;
    Ok(file)
}

/// Write `bytes` to a temporary file in `dir`, on the disk.
pub(crate) fn write_temporary(
    dir: &Path,
    bytes: &[u8],
) -> Result<tempfile::NamedTempFile, CatalogError> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(TEMPORARY);
    // Like a normal new file: a host with a different user can read the store
    // when the umask allows it.
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let write = || {
        let mut file = builder.tempfile_in(dir)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        Ok(file)
    };
    write().map_err(failed("write a file in", dir))
}

/// Give a temporary file its name, in one step.
pub(crate) fn persist(file: tempfile::NamedTempFile, path: &Path) -> Result<(), CatalogError> {
    file.persist(path)
        .map_err(|e| failed("write", path)(e.error))?;
    path.parent()
        .map_or(Ok(()), sync_dir)
        .map_err(failed("write", path))
}

/// The files or folders in `dir`, by name. Empty when it does not exist. Leaves
/// out the files that start with a dot.
pub(crate) fn read_dir(dir: &Path) -> Result<Vec<(String, PathBuf)>, CatalogError> {
    let list = match fs::read_dir(dir) {
        Ok(list) => list,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed("read", dir)(e)),
    };
    let mut found = Vec::new();
    for item in list {
        let item = item.map_err(failed("read", dir))?;
        let name = item.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') {
            found.push((name, item.path()));
        }
    }
    found.sort();
    Ok(found)
}

/// The bytes of a file. `None` when it does not exist.
pub(crate) fn read_if_present(path: &Path) -> Result<Option<Vec<u8>>, CatalogError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed("read", path)(e)),
    }
}

/// How long ago a file changed. `None` when it does not exist. A time in the
/// future is not old.
pub(crate) fn age(path: &Path) -> Result<Option<Duration>, CatalogError> {
    match fs::metadata(path).and_then(|m| m.modified()) {
        Ok(modified) => Ok(Some(modified.elapsed().unwrap_or_default())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failed("read", path)(e)),
    }
}

/// Gives whether the file was there.
pub(crate) fn delete_file(path: &Path) -> Result<bool, CatalogError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(failed("delete", path)(e)),
    }
}
