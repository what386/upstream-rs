use anyhow::{Context, Result, bail};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
    process, thread,
    time::{Duration, Instant},
};

use crate::{
    application::cancellation,
    utils::{filesystem::atomic_ops::write_atomic, static_paths::UpstreamPaths},
};

#[derive(Debug)]
pub struct LockStorage {
    file: File,
    owner_path: PathBuf,
}

const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(100);
const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(30);

impl LockStorage {
    pub fn acquire(paths: &UpstreamPaths, operation: &str) -> Result<Self> {
        Self::acquire_at(&paths.state.lock_file, operation, LOCK_WAIT_LIMIT)
    }

    fn acquire_at(lock_path: &Path, operation: &str, limit: Duration) -> Result<Self> {
        let parent = lock_path.parent().context("Invalid lock path")?;
        fs::create_dir_all(parent)?;
        // Keep the same file in place so every process locks the same inode.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .with_context(|| format!("Failed to open lock '{}'", lock_path.display()))?;

        // A separate file lets waiters read the owner on Windows while the lock is held.
        let owner_path = lock_path.with_extension("owner");
        let started = Instant::now();
        let mut announced = false;

        loop {
            cancellation::check()?;
            match file.try_lock() {
                Ok(()) => {
                    let guard = Self { file, owner_path };
                    let holder = format!("{operation} (PID {})", process::id());
                    write_atomic(&guard.owner_path, holder.as_bytes())?;
                    return Ok(guard);
                }
                Err(TryLockError::WouldBlock) => {
                    if started.elapsed() >= limit || !announced {
                        let holder = fs::read_to_string(&owner_path)
                            .unwrap_or_else(|_| "another Upstream process".to_string());

                        if started.elapsed() >= limit {
                            bail!("Timed out waiting for the Upstream lock held by {holder}");
                        }

                        eprintln!("Waiting for the Upstream lock held by {holder}...");
                        announced = true;
                    }

                    thread::sleep(LOCK_POLL_INTERVAL.min(limit.saturating_sub(started.elapsed())));
                }
                Err(TryLockError::Error(error)) => {
                    return Err(error).context("Failed to lock Upstream");
                }
            }
        }
    }
}

impl Drop for LockStorage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.owner_path);
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_acquisition_times_out_and_names_the_owner() {
        let root = crate::utils::test_support::temp_root("upstream-lock", "timeout");
        let path = root.join("lock");
        let guard = LockStorage::acquire_at(&path, "install", Duration::ZERO).unwrap();
        let error =
            LockStorage::acquire_at(&path, "upgrade", Duration::from_millis(20)).unwrap_err();

        assert!(
            error
                .to_string()
                .contains(&format!("install (PID {})", process::id()))
        );

        drop(guard);
        assert!(!path.with_extension("owner").exists());
        assert!(path.exists());
        drop(LockStorage::acquire_at(&path, "upgrade", Duration::ZERO).unwrap());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn lock_waits_for_concurrent_acquire_to_finish() {
        let root = crate::utils::test_support::temp_root("upstream-lock", "wait");
        let path = root.join("lock");
        let guard = LockStorage::acquire_at(&path, "first", Duration::ZERO).unwrap();
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            drop(guard);
        });

        drop(LockStorage::acquire_at(&path, "second", Duration::from_secs(2)).unwrap());
        release.join().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stale_metadata_does_not_block_acquisition() {
        let root = crate::utils::test_support::temp_root("upstream-lock", "stale");
        let path = root.join("lock");
        fs::create_dir(&root).unwrap();
        fs::write(path.with_extension("owner"), "previous install (PID 123)").unwrap();
        drop(LockStorage::acquire_at(&path, "second", Duration::ZERO).unwrap());
        fs::remove_dir_all(root).unwrap();
    }
}
