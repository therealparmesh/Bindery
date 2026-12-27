//! A Save to disk folder can contain unrelated files and multiple books. Keep
//! the undo record in Bindery state, never trust a manifest from a removable
//! drive. Only the staged files and their backups live on the output volume.
use crate::{
    Result,
    journal::{path_inside, sync_directory, sync_tree},
    preferences,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Serialize, Deserialize)]
struct Output {
    relative: PathBuf,
    replacing: bool,
    size: u64,
    modified: SystemTime,
    // Older pending exports only recorded size and modification time.
    sha256: Option<[u8; 32]>,
}

fn checksum(path: &Path) -> Result<[u8; 32]> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hash.finalize().into());
        }
        hash.update(&buf[..n]);
    }
}

fn backup_name(index: usize) -> String {
    format!(".backup-{index}")
}

#[derive(Serialize, Deserialize)]
struct Pending {
    stage: PathBuf,
    files: Vec<Output>,
}

pub(super) struct Folder<'a> {
    _lock: fs::File,
    dir: &'a Path,
    library: &'a Path,
    record: PathBuf,
}

impl<'a> Folder<'a> {
    pub(super) fn open(dir: &'a Path, library: &'a Path) -> Result<Self> {
        let lock = preferences::acquire_path_lock("export", dir)?;
        let state = preferences::bindery_state_dir().join("exports");
        fs::create_dir_all(&state)?;
        let key = preferences::fnv1a64(dir.as_os_str().as_encoded_bytes());
        let record = state.join(format!("{key:016x}.json"));
        let folder = Self {
            _lock: lock,
            dir,
            library,
            record,
        };
        if folder.record.try_exists()? {
            let pending: Pending = serde_json::from_slice(&fs::read(&folder.record)?)?;
            folder.rollback(&pending)?;
        }
        Ok(folder)
    }

    fn prepare(&self, stage: tempfile::TempDir, files: Vec<(PathBuf, PathBuf)>) -> Result<Pending> {
        let mut outputs = Vec::with_capacity(files.len());
        for (source, target) in files {
            let stat = fs::metadata(&source)?;
            outputs.push(Output {
                relative: source.strip_prefix(stage.path())?.to_owned(),
                replacing: target.try_exists()?,
                size: stat.len(),
                modified: stat.modified()?,
                sha256: Some(checksum(&source)?),
            });
        }
        let pending = Pending {
            stage: stage.path().strip_prefix(self.dir)?.to_owned(),
            files: outputs,
        };
        sync_tree(stage.path())?;
        sync_directory(self.dir)?;
        let state = self.record.parent().unwrap();
        let mut tmp = tempfile::NamedTempFile::new_in(state)?;
        serde_json::to_writer(&mut tmp, &pending)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&self.record)?;
        // From this point a crash or a failed rollback must leave backups intact.
        let _ = stage.keep();
        sync_directory(state)?;
        Ok(pending)
    }

    pub(super) fn publish(
        &self,
        stage: tempfile::TempDir,
        saved: &mut BTreeSet<PathBuf>,
    ) -> Result<()> {
        let mut files = Vec::new();
        super::collect_outputs(stage.path(), self.dir, self.library, saved, &mut files)?;
        let pending = self.prepare(stage, files)?;
        self.install(&pending, saved)
    }

    fn install(&self, pending: &Pending, saved: &mut BTreeSet<PathBuf>) -> Result<()> {
        let staging = self.dir.join(&pending.stage);
        let install = || -> Result<Vec<PathBuf>> {
            let mut installed = Vec::new();
            for (index, file) in pending.files.iter().enumerate() {
                let target = self.target(file)?;
                if file.replacing {
                    fs::rename(&target, staging.join(backup_name(index)))?;
                    sync_directory(&staging)?;
                } else if target.try_exists()? {
                    return Err(format!("File appeared during export: {}", target.display()).into());
                }
                fs::rename(staging.join(&file.relative), &target)?;
                installed.push(target.canonicalize()?);
            }
            self.finish(pending)?;
            Ok(installed)
        };
        match install() {
            Ok(paths) => saved.extend(paths),
            Err(e) => {
                self.rollback(pending)
                    .map_err(|undo| format!("{e}. {undo}"))?;
                return Err(e);
            }
        }
        Ok(())
    }

    fn target(&self, file: &Output) -> Result<PathBuf> {
        let target = path_inside(self.dir, &file.relative)?;
        if target
            .parent()
            .unwrap()
            .canonicalize()?
            .starts_with(self.library)
            || target == self.record
            || (target.try_exists()? && !target.is_file())
        {
            return Err(format!("Invalid export destination: {}", target.display()).into());
        }
        Ok(target)
    }

    // A missing staged file has been installed. Move it back first so a second
    // interruption during rollback can safely replay the same sequence.
    fn undo(&self, staging: &Path, file: &Output, index: usize) -> Result<()> {
        let preferred = path_inside(staging, Path::new(&backup_name(index)))?;
        let backup = if preferred.try_exists()? {
            preferred
        } else {
            let legacy = path_inside(staging, Path::new(&index.to_string()))?;
            if legacy.try_exists()? && legacy.is_file() {
                legacy
            } else {
                preferred
            }
        };
        if file.replacing && !backup.try_exists()? {
            return Ok(());
        }
        let source = path_inside(staging, &file.relative)?;
        let target = self.target(file)?;
        if !source.try_exists()? && target.try_exists()? {
            let stat = fs::metadata(&target)?;
            if !stat.is_file()
                || stat.len() != file.size
                || stat.modified()? != file.modified
                || matches!(file.sha256, Some(expected) if checksum(&target)? != expected)
            {
                return Err(format!("File changed since export: {}", target.display()).into());
            }
            fs::rename(&target, source)?;
        }
        if file.replacing {
            if target.try_exists()? {
                return Err(format!("Cannot restore over {}", target.display()).into());
            }
            fs::rename(backup, target)?;
        }
        Ok(())
    }

    fn rollback(&self, pending: &Pending) -> Result<()> {
        let staging = path_inside(self.dir, &pending.stage)?;
        if !staging.is_dir() {
            return Err(format!("Missing export backups at {}", staging.display()).into());
        }
        let mut error = None;
        for (index, file) in pending.files.iter().enumerate().rev() {
            if let Err(e) = self.undo(&staging, file, index) {
                error = Some(e);
            }
        }
        if let Some(e) = error {
            return Err(format!(
                "Could not restore the full export. Backups kept in {}. {e}",
                staging.display()
            )
            .into());
        }
        self.finish(pending)
    }

    fn finish(&self, pending: &Pending) -> Result<()> {
        let mut dirs = BTreeSet::new();
        for file in &pending.files {
            for parent in file.relative.ancestors().skip(1) {
                if !dirs.insert(self.dir.join(parent)) {
                    break;
                }
                dirs.insert(self.dir.join(&pending.stage).join(parent));
            }
        }
        for dir in dirs {
            sync_directory(&dir)?;
        }
        // Removing the record commits the result. Cleanup failures past this
        // point must never initiate another rollback.
        fs::remove_file(&self.record)?;
        if sync_directory(self.record.parent().unwrap()).is_ok() {
            let _ = fs::remove_dir_all(self.dir.join(&pending.stage));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(dir: &Path) -> (tempfile::TempDir, Vec<(PathBuf, PathBuf)>) {
        let stage = tempfile::tempdir_in(dir).unwrap();
        fs::create_dir(dir.join("data")).unwrap();
        fs::create_dir(stage.path().join("data")).unwrap();
        fs::write(dir.join("Book.opf"), "old opf").unwrap();
        fs::write(dir.join("data/map"), "old map").unwrap();
        fs::write(dir.join("other"), "unrelated").unwrap();
        let files = ["Book.opf", "Book.txt", "data/map"].map(|name| {
            let source = stage.path().join(name);
            fs::write(&source, "new").unwrap();
            (source, dir.join(name))
        });
        (stage, files.into())
    }

    fn check_original(dir: &Path) {
        assert_eq!(fs::read(dir.join("Book.opf")).unwrap(), b"old opf");
        assert!(!dir.join("Book.txt").exists());
        assert_eq!(fs::read(dir.join("data/map")).unwrap(), b"old map");
        assert_eq!(fs::read(dir.join("other")).unwrap(), b"unrelated");
    }

    #[test]
    fn failed_last_rename_restores_book_and_does_not_claim_batch_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let library = dir.join("Library");
        let folder = Folder::open(&dir, &library).unwrap();
        let (stage, files) = setup(&dir);
        let missing = stage.path().join("data/map");
        let pending = folder.prepare(stage, files).unwrap();
        // Lose the last staged file after preflight so the final rename fails.
        fs::remove_file(missing).unwrap();
        let mut saved = BTreeSet::new();
        assert!(folder.install(&pending, &mut saved).is_err());
        check_original(&dir);
        assert!(saved.is_empty());
        assert!(!folder.record.exists());
    }

    #[test]
    fn reopening_recovers_interrupted_install_and_interrupted_rollback() {
        for stop in 0..=10 {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().canonicalize().unwrap();
            let library = dir.join("Library");
            let folder = Folder::open(&dir, &library).unwrap();
            let (stage, files) = setup(&dir);
            let stage_dir = stage.path().to_owned();
            folder.prepare(stage, files).unwrap();
            let moves = [
                (dir.join("Book.opf"), stage_dir.join(backup_name(0))),
                (stage_dir.join("Book.opf"), dir.join("Book.opf")),
                (stage_dir.join("Book.txt"), dir.join("Book.txt")),
                (dir.join("data/map"), stage_dir.join(backup_name(2))),
                (stage_dir.join("data/map"), dir.join("data/map")),
            ];
            for (from, to) in moves.iter().take(stop) {
                fs::rename(from, to).unwrap();
            }
            for (from, to) in moves.iter().rev().take(stop.saturating_sub(moves.len())) {
                fs::rename(to, from).unwrap();
            }
            drop(folder);
            let recovered = Folder::open(&dir, &library).unwrap();
            check_original(&dir);
            assert!(!stage_dir.exists());
            assert!(!recovered.record.exists());
        }
    }

    #[test]
    fn recovery_preserves_later_edits_and_retains_backups_for_retry() {
        // "fix" has the same length as "new". FAT can report the same
        // modification time for both writes.
        for edit in ["manual changes", "fix"] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().canonicalize().unwrap();
            let library = dir.join("Library");
            let folder = Folder::open(&dir, &library).unwrap();
            let (stage, files) = setup(&dir);
            let stage_dir = stage.path().to_owned();
            let pending = folder.prepare(stage, files).unwrap();
            let opf = dir.join("Book.opf");
            fs::rename(&opf, stage_dir.join(backup_name(0))).unwrap();
            fs::rename(stage_dir.join("Book.opf"), &opf).unwrap();
            fs::write(&opf, edit).unwrap();
            fs::File::options()
                .write(true)
                .open(&opf)
                .unwrap()
                .set_modified(pending.files[0].modified)
                .unwrap();
            drop(folder);
            assert!(Folder::open(&dir, &library).is_err());
            assert_eq!(fs::read(&opf).unwrap(), edit.as_bytes());
            assert_eq!(
                fs::read(stage_dir.join(backup_name(0))).unwrap(),
                b"old opf"
            );
            fs::rename(&opf, dir.join("manual")).unwrap();
            Folder::open(&dir, &library).unwrap();
            check_original(&dir);
        }
    }

    #[test]
    fn recovery_supports_legacy_numeric_backup_filenames() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let library = dir.join("Library");
        let folder = Folder::open(&dir, &library).unwrap();
        let (stage, files) = setup(&dir);
        let stage_dir = stage.path().to_owned();
        folder.prepare(stage, files).unwrap();
        fs::rename(dir.join("Book.opf"), stage_dir.join("0")).unwrap();
        fs::rename(stage_dir.join("Book.opf"), dir.join("Book.opf")).unwrap();
        drop(folder);
        let recovered = Folder::open(&dir, &library).unwrap();
        check_original(&dir);
        assert!(!stage_dir.exists());
        assert!(!recovered.record.exists());
    }
}
