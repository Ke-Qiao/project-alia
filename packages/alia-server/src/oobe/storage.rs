//! A setup destination selected by the server before accepting HTTP requests.

use std::fs;
#[cfg(not(unix))]
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

#[cfg(not(unix))]
use anyhow::bail;
use anyhow::{Context, ensure};

use super::bootstrap::EXAMPLE_CONFIG_FRAGMENTS;

#[cfg(unix)]
mod unix;

#[derive(Clone)]
pub(crate) struct ConfigDestination {
    configured_path: PathBuf,
    pub(crate) path: PathBuf,
    root: PathBuf,
    #[cfg(unix)]
    root_handle: std::sync::Arc<unix::Directory>,
}

impl ConfigDestination {
    pub(crate) fn freeze(target: &Path) -> anyhow::Result<Self> {
        let configured_path = std::path::absolute(target)?;
        let filename = configured_path
            .file_name()
            .context("setup configuration must name a file")?
            .to_os_string();
        let parent = configured_path
            .parent()
            .context("configuration has no directory")?;
        // The configured directory itself must not redirect setup writes. Existing
        // ancestors are server-selected, and may include OS aliases such as /tmp.
        if let Ok(metadata) = fs::symlink_metadata(parent) {
            ensure!(
                !metadata.file_type().is_symlink(),
                "setup directory is a symbolic link"
            );
        }
        let mut ancestor = parent;
        let mut suffix = Vec::new();
        while !ancestor.try_exists()? {
            suffix.push(
                ancestor
                    .file_name()
                    .context("setup directory has no existing ancestor")?,
            );
            ancestor = ancestor
                .parent()
                .context("setup directory has no existing ancestor")?;
        }
        let root = ancestor.canonicalize()?;
        ensure!(root.is_dir(), "setup ancestor is not a directory");
        let mut directory = root.clone();
        for component in suffix.into_iter().rev() {
            ensure!(
                component != "..",
                "setup directory traversal is not allowed"
            );
            directory.push(component);
        }
        Ok(Self {
            configured_path,
            path: directory.join(filename),
            #[cfg(unix)]
            root_handle: std::sync::Arc::new(unix::Directory::open_root(&root)?),
            root,
        })
    }

    pub(crate) fn accepts_requested_path(&self, requested: Option<&str>) -> bool {
        let Some(requested) = requested else {
            return true;
        };
        let path = Path::new(requested);
        if path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return false;
        }
        std::path::absolute(path)
            .is_ok_and(|path| path == self.configured_path || path == self.path)
    }

    pub(crate) fn save(&self, contents: &str) -> anyhow::Result<PathBuf> {
        self.ensure_directory(
            self.path
                .parent()
                .context("configuration has no directory")?,
        )?;
        ensure!(
            self.regular_file_exists(&self.path)?.is_none(),
            "setup configuration already exists"
        );
        let fragments = self.path.with_extension("d");
        // Check every destination before publishing any file. Existing regular
        // fragments belong to the operator and are preserved.
        for (name, _) in EXAMPLE_CONFIG_FRAGMENTS {
            let path = fragments.join(name);
            self.ensure_directory(path.parent().context("fragment has no directory")?)?;
            self.regular_file_exists(&path)?;
        }
        for (name, contents) in EXAMPLE_CONFIG_FRAGMENTS {
            self.publish_new_file(&fragments.join(name), contents.as_bytes(), true)?;
        }
        // Publish the main configuration last so an interrupted setup can retry.
        self.publish_new_file(&self.path, contents.as_bytes(), false)?;
        Ok(self.path.clone())
    }

    fn ensure_directory(&self, path: &Path) -> anyhow::Result<()> {
        let relative = path
            .strip_prefix(&self.root)
            .context("setup path escapes its directory")?;
        self.verify_root()?;
        #[cfg(unix)]
        {
            self.root_handle.ensure_path(relative).map(|_| ())
        }
        #[cfg(not(unix))]
        {
            let mut current = self.root.clone();
            for component in relative.components() {
                let Component::Normal(component) = component else {
                    bail!("invalid setup directory component")
                };
                current.push(component);
                match fs::create_dir(&current) {
                    Ok(()) => {}
                    Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error.into()),
                }
                let metadata = fs::symlink_metadata(&current)?;
                ensure!(
                    metadata.is_dir() && !metadata.file_type().is_symlink(),
                    "setup directory contains a symbolic link or non-directory"
                );
                ensure!(
                    current.canonicalize()?.starts_with(&self.root),
                    "setup directory escapes its root"
                );
            }
            Ok(())
        }
    }

    fn verify_root(&self) -> anyhow::Result<()> {
        let root_metadata = fs::symlink_metadata(&self.root)?;
        ensure!(
            root_metadata.is_dir() && !root_metadata.file_type().is_symlink(),
            "setup root changed"
        );
        ensure!(
            self.root.canonicalize()? == self.root,
            "setup root was redirected"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let frozen_metadata = self.root_handle.metadata()?;
            ensure!(
                root_metadata.dev() == frozen_metadata.dev()
                    && root_metadata.ino() == frozen_metadata.ino(),
                "setup root was replaced"
            );
        }
        Ok(())
    }

    #[cfg(unix)]
    fn directory_handle(&self, path: &Path) -> anyhow::Result<unix::Directory> {
        self.verify_root()?;
        self.root_handle.ensure_path(
            path.strip_prefix(&self.root)
                .context("setup path escapes its directory")?,
        )
    }

    fn regular_file_exists(&self, path: &Path) -> anyhow::Result<Option<()>> {
        ensure!(
            path.starts_with(&self.root),
            "setup file escapes its directory"
        );
        #[cfg(unix)]
        {
            self.directory_handle(path.parent().context("setup file has no directory")?)?
                .regular_file_exists(path.file_name().context("setup file has no name")?)
        }
        #[cfg(not(unix))]
        {
            match fs::symlink_metadata(path) {
                Ok(metadata) => {
                    ensure!(
                        metadata.is_file() && !metadata.file_type().is_symlink(),
                        "setup file is a symbolic link or non-regular file"
                    );
                    Ok(Some(()))
                }
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.into()),
            }
        }
    }

    fn publish_new_file(
        &self,
        path: &Path,
        contents: &[u8],
        keep_existing: bool,
    ) -> anyhow::Result<()> {
        let parent = path.parent().context("setup file has no directory")?;
        self.ensure_directory(parent)?;
        #[cfg(unix)]
        let directory = self.directory_handle(parent)?;
        if self.regular_file_exists(path)?.is_some() {
            ensure!(keep_existing, "setup configuration already exists");
            return Ok(());
        }
        let temporary = parent.join(format!(".alia-setup-{}.tmp", uuid::Uuid::new_v4()));
        let result = (|| -> anyhow::Result<()> {
            #[cfg(test)]
            test_checkpoint("before_temporary_open", parent);
            #[cfg(unix)]
            let mut file = directory.create_file(temporary.file_name().unwrap())?;
            #[cfg(not(unix))]
            let mut file = {
                let mut options = OpenOptions::new();
                options.write(true).create_new(true);
                options.open(&temporary)?
            };
            file.write_all(contents)?;
            file.sync_all()?;
            #[cfg(test)]
            test_checkpoint("after_temporary_write", parent);
            self.ensure_directory(parent)?;
            // Unlike rename, hard_link cannot replace an existing destination,
            // including a dangling symlink or a concurrently saved config.
            #[cfg(unix)]
            let published = directory.link_file(
                temporary.file_name().unwrap(),
                path.file_name().context("setup file has no name")?,
            );
            #[cfg(not(unix))]
            let published = fs::hard_link(&temporary, path);
            match published {
                Ok(()) => Ok(()),
                Err(error) if keep_existing && error.kind() == ErrorKind::AlreadyExists => {
                    self.regular_file_exists(path)?;
                    Ok(())
                }
                Err(error) => Err(error.into()),
            }
        })();
        #[cfg(unix)]
        let _ = directory.remove_file(temporary.file_name().unwrap());
        #[cfg(not(unix))]
        let _ = fs::remove_file(&temporary);
        result
    }
}

#[cfg(test)]
type WriteCheckpoint = Box<dyn FnMut(&str, &Path)>;

#[cfg(test)]
thread_local! {
    static WRITE_CHECKPOINT: std::cell::RefCell<Option<WriteCheckpoint>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn test_checkpoint(stage: &str, path: &Path) {
    WRITE_CHECKPOINT.with_borrow_mut(|checkpoint| {
        if let Some(checkpoint) = checkpoint {
            checkpoint(stage, path);
        }
    });
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::os::unix::fs::symlink;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn directory_replacement_during_publication_cannot_leak_setup_contents() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("alia-oobe-race-{}", uuid::Uuid::new_v4()));
        let target = base.join("config/server.toml");
        let outside = base.join("outside");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::create_dir(&outside).unwrap();
        let destination = ConfigDestination::freeze(&target).unwrap();
        let leaked = Rc::new(Cell::new(false));
        let observed_leak = leaked.clone();
        let observed_outside = outside.clone();
        let replaced = Rc::new(Cell::new(false));
        let observed_replacement = replaced.clone();
        WRITE_CHECKPOINT.with_borrow_mut(|checkpoint| {
            *checkpoint = Some(Box::new(move |stage, parent| {
                if stage == "before_temporary_open" && !observed_replacement.get() {
                    fs::rename(parent, parent.with_file_name("held-directory")).unwrap();
                    symlink(&observed_outside, parent).unwrap();
                    observed_replacement.set(true);
                }
                if stage == "after_temporary_write" {
                    observed_leak.set(fs::read_dir(&observed_outside).unwrap().count() > 0);
                }
            }));
        });
        let result = destination.save("# private setup contents");
        WRITE_CHECKPOINT.with_borrow_mut(|checkpoint| *checkpoint = None);
        let main_exists = target.exists();
        fs::remove_dir_all(base).unwrap();
        assert!(
            replaced.get(),
            "test must reach the publication race window"
        );
        assert!(result.is_err(), "directory replacement must stop setup");
        assert!(!main_exists);
        assert!(
            !leaked.get(),
            "setup wrote a temporary file outside its selected directory"
        );
    }
}
