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

//! The local cache: files that a host loads plugins from.
//!
//! Each entry is a folder named by its digest. A lock file beside it says that
//! a process uses the entry: a process holds a shared lock from the load until
//! it ends, and a prune needs an exclusive one. The lock files stay, because a
//! prune that deletes one can race with a process that opens it.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::files::{age, failed, make_dir, open_lock, read_dir, TEMPORARY};
use crate::{CatalogError, Digest};

const LOCK_SUFFIX: &str = ".lock";

/// An unfinished folder that is younger can be of a load that runs now.
const UNFINISHED: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone)]
pub(crate) struct Cache {
    dir: PathBuf,
}

/// Keeps an entry of the cache from a prune until it drops.
#[derive(Debug)]
#[allow(dead_code)] // The load (FIDIUS-T-0233) holds it.
pub(crate) struct Hold(File);

impl Cache {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The folder of an entry. It exists only when the entry is in the cache.
    #[allow(dead_code)] // The load (FIDIUS-T-0233) calls it.
    pub(crate) fn path(&self, digest: &Digest) -> PathBuf {
        self.dir.join(digest.to_hex())
    }

    fn open_lock(&self, digest: &Digest) -> Result<(File, PathBuf), CatalogError> {
        make_dir(&self.dir)?;
        let path = self.dir.join(format!("{}{LOCK_SUFFIX}", digest.to_hex()));
        Ok((open_lock(&path)?, path))
    }

    /// Use an entry, before its folder is read or made. Waits for a prune of
    /// it to end.
    #[allow(dead_code)] // The load (FIDIUS-T-0233) calls it.
    pub(crate) fn hold(&self, digest: &Digest) -> Result<Hold, CatalogError> {
        let (file, path) = self.open_lock(digest)?;
        file.lock_shared().map_err(failed("lock", &path))?;
        file.set_modified(SystemTime::now())
            .map_err(failed("write", &path))?;
        Ok(Hold(file))
    }

    /// Delete the entries that no process holds and that were last used at
    /// least `min_age` ago. Gives their digests.
    pub(crate) fn prune(&self, min_age: Duration) -> Result<Vec<Digest>, CatalogError> {
        let mut deleted = Vec::new();
        for (name, path) in read_dir(&self.dir)? {
            let Some(digest) = Digest::from_hex(&name) else {
                continue; // A lock file, or not of the cache.
            };
            let (lock, lock_path) = self.open_lock(&digest)?;
            match lock.try_lock() {
                Ok(()) => {}
                Err(fs::TryLockError::WouldBlock) => continue, // In use.
                Err(fs::TryLockError::Error(e)) => return Err(failed("lock", &lock_path)(e)),
            }
            // It can be gone: a different prune was faster.
            if !path.exists() || age(&lock_path)?.is_some_and(|age| age < min_age) {
                continue;
            }
            remove_entry(&self.dir, &path)?;
            deleted.push(digest);
        }
        self.clean_up(min_age.max(UNFINISHED))?;
        Ok(deleted)
    }

    /// Delete the unfinished folders that a crash left.
    fn clean_up(&self, min_age: Duration) -> Result<(), CatalogError> {
        let list = match fs::read_dir(&self.dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            list => list.map_err(failed("read", &self.dir))?,
        };
        for item in list {
            let path = item.map_err(failed("read", &self.dir))?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with(TEMPORARY) && age(&path)?.is_some_and(|age| age >= min_age) {
                match fs::remove_dir_all(&path) {
                    Err(e) if e.kind() != ErrorKind::NotFound => {
                        return Err(failed("delete", &path)(e))
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// Delete an entry. It gets a different name first, so a crash leaves no entry
/// with a part of its files.
fn remove_entry(dir: &Path, path: &Path) -> Result<(), CatalogError> {
    let trash = tempfile::Builder::new()
        .prefix(TEMPORARY)
        .tempdir_in(dir)
        .map_err(failed("make a folder in", dir))?;
    fs::rename(path, trash.path().join("entry")).map_err(failed("delete", path))?;
    trash.close().map_err(failed("delete", path))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    fn add(cache: &Cache, content: &str) -> Digest {
        let digest = Digest::of(content.as_bytes());
        drop(cache.hold(&digest).unwrap());
        fs::create_dir(cache.path(&digest)).unwrap();
        fs::write(cache.path(&digest).join("plugin"), content).unwrap();
        digest
    }

    #[test]
    fn a_prune_keeps_the_entries_in_use() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = Cache::new(tmp.path().join("cache"));
        assert!(cache.prune(Duration::ZERO).unwrap().is_empty());
        let (used, unused) = (add(&cache, "used"), add(&cache, "unused"));

        // A different value for the same folder, as a second process has.
        let hold = Cache::new(tmp.path().join("cache")).hold(&used).unwrap();
        assert_eq!(cache.prune(Duration::ZERO).unwrap(), [unused]);
        assert!(!cache.path(&unused).exists());
        assert!(cache.path(&used).join("plugin").exists());

        drop(hold);
        assert_eq!(cache.prune(Duration::ZERO).unwrap(), [used]);
        assert!(!cache.path(&used).exists());
    }

    #[test]
    fn a_prune_keeps_what_was_used_after_the_age() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = Cache::new(tmp.path().to_path_buf());
        let (new, old) = (add(&cache, "new"), add(&cache, "old"));
        let (lock, _) = cache.open_lock(&old).unwrap();
        lock.set_modified(SystemTime::now() - 2 * HOUR).unwrap();
        drop(lock);
        assert_eq!(cache.prune(HOUR).unwrap(), [old]);
        assert!(cache.path(&new).exists());
    }

    #[test]
    fn prunes_at_the_same_time_do_not_fail() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = Cache::new(tmp.path().to_path_buf());
        let added = 40;
        for i in 0..added {
            add(&cache, &i.to_string());
        }
        let deleted: usize = std::thread::scope(|scope| {
            let prunes: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| cache.prune(Duration::ZERO).unwrap().len()))
                .collect();
            prunes.into_iter().map(|p| p.join().unwrap()).sum()
        });
        // One prune can skip an entry while a different one looks at it.
        assert!(deleted <= added);
        assert!(deleted + cache.prune(Duration::ZERO).unwrap().len() == added);
    }

    #[test]
    fn a_prune_deletes_old_unfinished_folders() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = Cache::new(tmp.path().to_path_buf());
        let folder = |name: &str| {
            let path = tmp.path().join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("part"), "x").unwrap();
            path
        };
        let (old, young) = (folder(".tmp-old"), folder(".tmp-young"));
        let time = SystemTime::now() - 2 * HOUR;
        File::open(&old).unwrap().set_modified(time).unwrap();
        cache.prune(Duration::ZERO).unwrap();
        assert!(!old.exists());
        assert!(young.exists(), "a load can be in progress");
    }
}
