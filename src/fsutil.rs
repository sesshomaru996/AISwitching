#[cfg(test)]
pub(crate) struct TestDir(pub std::path::PathBuf);

#[cfg(test)]
impl TestDir {
    pub(crate) fn new() -> Self {
        let path = std::env::current_dir().unwrap()
            .join("target").join("test-data").join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

#[cfg(test)]
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_and_failed_transaction_restores() {
        let root = TestDir::new();
        let first = root.0.join("first");
        let created = root.0.join("created");
        atomic_write(&first, b"original").unwrap();
        atomic_write(&first, b"replacement").unwrap();
        let mut tx = Transaction::default();
        tx.file(&first, Some(b"new".to_vec())).unwrap();
        tx.file(&created, Some(b"new".to_vec())).unwrap();
        tx.step(|| anyhow::bail!("injected failure"), || Ok(()));
        assert!(tx.commit().is_err());
        assert_eq!(std::fs::read(first).unwrap(), b"replacement");
        assert!(!created.exists());
    }
}

use anyhow::{Context, Result, anyhow};
use serde::Serialize;
use std::{fs, io::{self, Write}, os::windows::ffi::OsStrExt, path::Path};
use uuid::Uuid;
use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};

pub fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context(crate::i18n::t("fsutil.read")),
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    write_if_unchanged(path, None, bytes).map(|_| ())
}

pub fn compare_write(path: &Path, expected: &[u8], bytes: &[u8]) -> Result<bool> {
    write_if_unchanged(path, Some(expected), bytes)
}

fn write_if_unchanged(path: &Path, expected: Option<&[u8]>, bytes: &[u8]) -> Result<bool> {
    let parent = path.parent().context(crate::i18n::t("fsutil.parent"))?;
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".aiswitching-{}.tmp", Uuid::new_v4()));
    let result = (|| -> Result<bool> {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // MoveFileExW needs verbatim paths beyond MAX_PATH, unlike std::fs.
        let (from, to) = if temp.as_os_str().len().max(path.as_os_str().len()) >= 260 {
            let dir = parent.canonicalize()?;
            (wide(&dir.join(temp.file_name().unwrap())), wide(&dir.join(path.file_name().unwrap())))
        } else {
            (wide(&temp), wide(path))
        };
        if let Some(expected) = expected
            && read(path)?.as_deref() != Some(expected)
        {
            return Ok(false);
        }
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(true)
    })();
    if !matches!(result, Ok(true)) {
        let _ = fs::remove_file(&temp);
    }
    result.context(crate::i18n::t("fsutil.replace"))
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn replace(path: &Path, value: Option<&[u8]>) -> Result<()> {
    if let Some(bytes) = value {
        return atomic_write(path, bytes);
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).context(crate::i18n::t("fsutil.delete")),
    }
}

type Action<'a> = Box<dyn FnOnce() -> Result<()> + 'a>;

#[derive(Default)]
pub struct Transaction<'a> {
    steps: Vec<(Action<'a>, Action<'a>)>,
    originals: Vec<Original>,
}

#[derive(Serialize)]
struct Original {
    kind: &'static str,
    location: String,
    bytes: Option<Vec<u8>>,
}

impl<'a> Transaction<'a> {
    pub fn file(&mut self, path: &Path, new: Option<Vec<u8>>) -> Result<()> {
        let old = read(path)?;
        self.file_from(path, old, new);
        Ok(())
    }

    pub fn file_from(&mut self, path: &Path, old: Option<Vec<u8>>, new: Option<Vec<u8>>) {
        if old == new {
            return;
        }
        let path = path.to_owned();
        let rollback_path = path.clone();
        self.original("file", path.to_string_lossy().into_owned(), old.clone());
        let old_for_rollback = old.clone();
        self.step(
            move || {
                if read(&path)? != old {
                    return Err(anyhow!(crate::i18n::t("fsutil.changed")));
                }
                replace(&path, new.as_deref())
            },
            move || replace(&rollback_path, old_for_rollback.as_deref()),
        );
    }

    pub fn original(&mut self, kind: &'static str, location: String, bytes: Option<Vec<u8>>) {
        self.originals.push(Original { kind, location, bytes });
    }

    pub fn backup_bytes(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&self.originals)?)
    }

    pub fn step(
        &mut self,
        apply: impl FnOnce() -> Result<()> + 'a,
        rollback: impl FnOnce() -> Result<()> + 'a,
    ) {
        self.steps.push((Box::new(apply), Box::new(rollback)));
    }

    pub fn commit(self) -> Result<()> {
        let mut applied: Vec<Action<'a>> = Vec::new();
        for (apply, rollback) in self.steps {
            if let Err(error) = apply() {
                let failures: Vec<_> = applied.into_iter().rev().filter_map(|undo| undo().err()).collect();
                if failures.is_empty() {
                    return Err(error);
                }
                return Err(anyhow!(tr!("fsutil.rollback", error=format!("{error:#}"), count=crate::numbers::integer(failures.len()))));
            }
            applied.push(rollback);
        }
        Ok(())
    }
}

