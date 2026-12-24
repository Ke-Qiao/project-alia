//! Directory-relative setup writes for macOS and Linux. Every child lookup
//! rejects symbolic links, and publication keeps using the same open directory
//! even if another process replaces its pathname while setup is in progress.

use std::ffi::{CString, OsStr};
use std::fs::{File, Metadata};
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

use anyhow::{bail, ensure};

pub(super) struct Directory(File);

impl Directory {
    pub(super) fn open_root(path: &Path) -> anyhow::Result<Self> {
        ensure!(path.is_absolute(), "setup root must be absolute");
        let mut directory = Self(File::open("/")?);
        for component in path.components() {
            match component {
                Component::RootDir => {}
                Component::Normal(name) => directory = directory.open_child(name)?,
                _ => bail!("invalid setup root component"),
            }
        }
        Ok(directory)
    }

    pub(super) fn metadata(&self) -> io::Result<Metadata> {
        self.0.metadata()
    }

    pub(super) fn ensure_path(&self, relative: &Path) -> anyhow::Result<Self> {
        let mut directory = Self(self.0.try_clone()?);
        for component in relative.components() {
            let Component::Normal(name) = component else {
                bail!("invalid setup directory component")
            };
            let name_c = filename(name)?;
            // SAFETY: The directory fd and NUL-terminated name remain valid for
            // the call. mkdirat creates only a direct child of that directory.
            let result = unsafe { libc::mkdirat(directory.0.as_raw_fd(), name_c.as_ptr(), 0o777) };
            if result != 0 {
                let error = io::Error::last_os_error();
                if error.kind() != ErrorKind::AlreadyExists {
                    return Err(error.into());
                }
            }
            directory = directory.open_child(name)?;
        }
        Ok(directory)
    }

    fn open_child(&self, name: &OsStr) -> io::Result<Self> {
        self.open_file(name, libc::O_RDONLY | libc::O_DIRECTORY)
            .map(Self)
    }

    pub(super) fn create_file(&self, name: &OsStr) -> io::Result<File> {
        self.open_file(name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)
    }

    fn open_file(&self, name: &OsStr, flags: libc::c_int) -> io::Result<File> {
        let name = filename(name)?;
        // SAFETY: The directory fd and name are valid for this call. O_NOFOLLOW
        // rejects a replaced child symlink; the mode is used only with O_CREAT.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a new owned fd, transferred exactly once.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub(super) fn regular_file_exists(&self, name: &OsStr) -> anyhow::Result<Option<()>> {
        let name = filename(name)?;
        let mut metadata = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: metadata has room for a stat, and is read only after success.
        let result = unsafe {
            libc::fstatat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                metadata.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result != 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == ErrorKind::NotFound {
                Ok(None)
            } else {
                Err(error.into())
            };
        }
        // SAFETY: Successful fstatat initialized metadata.
        let metadata = unsafe { metadata.assume_init() };
        ensure!(
            metadata.st_mode & libc::S_IFMT == libc::S_IFREG,
            "setup file is a symbolic link or non-regular file"
        );
        Ok(Some(()))
    }

    pub(super) fn link_file(&self, source: &OsStr, target: &OsStr) -> io::Result<()> {
        let source = filename(source)?;
        let target = filename(target)?;
        // SAFETY: Both names and the owned directory fd are valid. linkat cannot
        // replace an existing target, including a newly inserted symlink.
        let result = unsafe {
            libc::linkat(
                self.0.as_raw_fd(),
                source.as_ptr(),
                self.0.as_raw_fd(),
                target.as_ptr(),
                0,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) fn remove_file(&self, name: &OsStr) -> io::Result<()> {
        let name = filename(name)?;
        // SAFETY: The owned fd and child name remain valid for this call.
        if unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), 0) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

fn filename(name: &OsStr) -> io::Result<CString> {
    if name.is_empty() || name == "." || name == ".." || name.as_bytes().contains(&b'/') {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "setup entry must be a single filename",
        ));
    }
    CString::new(name.as_bytes()).map_err(|error| io::Error::new(ErrorKind::InvalidInput, error))
}
