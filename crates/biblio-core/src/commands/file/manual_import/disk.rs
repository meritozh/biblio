use std::{
    fs::File,
    io,
    path::{Component, Path},
    time::SystemTime,
};

use cap_primitives::fs as cap;
use serde::{Deserialize, Serialize};

use crate::commands::file::folder_import::{
    FileIdentity,
    identity::{is_link, open_absolute_dir},
};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct VolumeIdentity(pub(super) String);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct Object {
    pub(crate) volume: VolumeIdentity,
    file: u64,
    created: Option<SystemTime>,
}

impl Object {
    pub(crate) fn of(file: &File) -> io::Result<Self> {
        let identity = FileIdentity::of_open_file(file)?;
        Ok(Self {
            volume: volume(file, identity)?,
            file: identity.file,
            created: file.metadata()?.created().ok(),
        })
    }

    pub(crate) fn check(&self, file: &File) -> io::Result<()> {
        if *self == Self::of(file)? {
            Ok(())
        } else {
            Err(io::Error::other("Filesystem object identity changed"))
        }
    }
}

#[cfg(target_os = "macos")]
fn volume(file: &File, identity: FileIdentity) -> io::Result<VolumeIdentity> {
    use std::os::fd::AsRawFd;
    let mut attrs = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut data = [0u32; 5];
    // fgetattrlist writes a length followed by the requested UUID.
    let result = unsafe {
        libc::fgetattrlist(
            file.as_raw_fd(),
            (&mut attrs as *mut libc::attrlist).cast(),
            data.as_mut_ptr().cast(),
            std::mem::size_of_val(&data),
            0,
        )
    };
    if result == 0 && data[0] == 20 && data[1..].iter().any(|word| *word != 0) {
        return Ok(VolumeIdentity(format!("{:08x?}", &data[1..])));
    }
    let stat = rustix::fs::fstatfs(file)?;
    Ok(VolumeIdentity(format!(
        "{}:{:?}",
        identity.volume, stat.f_fsid
    )))
}

#[cfg(target_os = "linux")]
fn volume(file: &File, identity: FileIdentity) -> io::Result<VolumeIdentity> {
    let stat = rustix::fs::fstatfs(file)?;
    Ok(VolumeIdentity(format!(
        "{}:{:?}",
        identity.volume, stat.f_fsid
    )))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn volume(_: &File, identity: FileIdentity) -> io::Result<VolumeIdentity> {
    Ok(VolumeIdentity(identity.volume.to_string()))
}

pub(crate) fn directory(path: &Path) -> io::Result<File> {
    open_absolute_dir(path).map(|(file, _)| file)
}

pub(crate) fn leaf(path: &Path) -> io::Result<&Path> {
    if matches!(
        path.components().collect::<Vec<_>>().as_slice(),
        [Component::Normal(_)]
    ) {
        Ok(path)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a single name",
        ))
    }
}

pub(crate) fn parent(path: &Path) -> io::Result<(File, &Path)> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("Path has no object name"))?;
    let directory_path = path
        .parent()
        .ok_or_else(|| io::Error::other("Path has no parent"))?;
    Ok((directory(directory_path)?, Path::new(name)))
}

pub(crate) fn open_at(dir: &File, name: &Path) -> io::Result<File> {
    let name = leaf(name)?;
    let metadata = cap::stat(dir, name, cap::FollowSymlinks::No)?;
    if is_link(&metadata) || !(metadata.is_dir() || metadata.is_file()) {
        return Err(io::Error::other("Expected a regular file or directory"));
    }
    let mut options = cap::OpenOptions::new();
    options
        .read(true)
        ._cap_fs_ext_follow(cap::FollowSymlinks::No);
    #[cfg(unix)]
    options._cap_fs_ext_nonblock(true);
    let file = if metadata.is_dir() {
        cap::open_dir_nofollow(dir, name)?
    } else {
        cap::open(dir, name, &options)?
    };
    let actual = cap::Metadata::from_file(&file)?;
    if is_link(&actual)
        || metadata.is_dir() != actual.is_dir()
        || metadata.is_file() != actual.is_file()
    {
        return Err(io::Error::other("Filesystem object changed during open"));
    }
    Ok(file)
}

pub(crate) fn open(path: &Path) -> io::Result<File> {
    let (dir, name) = parent(path)?;
    open_at(&dir, name)
}

pub(super) fn create_file(dir: &File, name: &Path) -> io::Result<File> {
    let mut options = cap::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    cap::open(dir, leaf(name)?, &options)
}

pub(super) fn create_dir(dir: &File, name: &Path, private: bool) -> io::Result<File> {
    let name = leaf(name)?;
    let mut options = cap::DirOptions::new();
    #[cfg(unix)]
    if private {
        use cap::DirBuilderExt;
        options.mode(0o700);
    }
    #[cfg(not(unix))]
    let _ = private;
    cap::create_dir(dir, name, &options)?;
    cap::open_dir_nofollow(dir, name)
}

pub(crate) fn sync(dir: &File) -> io::Result<()> {
    // Windows does not support FlushFileBuffers on directory handles.
    #[cfg(windows)]
    {
        let _ = dir;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        // Capability directory handles can be search-only (for example
        // O_PATH on Linux). Open the same directory for synchronization.
        rustix::fs::openat(
            dir,
            ".",
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY,
            rustix::fs::Mode::empty(),
        )
        .map(File::from)?
        .sync_all()
    }
}

pub(crate) fn rename_exclusive(from: &File, old: &Path, to: &File, new: &Path) -> io::Result<()> {
    let old = leaf(old)?;
    let new = leaf(new)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        rustix::fs::renameat_with(from, old, to, new, rustix::fs::RenameFlags::NOREPLACE)
            .map_err(Into::into)
    }
    #[cfg(windows)]
    {
        windows::rename(from, old, to, new)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (from, old, to, new);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This platform lacks an exclusive directory-relative rename",
        ))
    }
}

pub(crate) fn name_key(dir: &File, name: &Path) -> std::ffi::OsString {
    let Some(text) = name.to_str() else {
        return name.as_os_str().to_owned();
    };
    #[cfg(target_os = "macos")]
    let case_sensitive = {
        use std::os::fd::AsRawFd;
        // fpathconf only reads the case-sensitivity property of this open volume.
        unsafe { libc::fpathconf(dir.as_raw_fd(), libc::_PC_CASE_SENSITIVE) == 1 }
    };
    #[cfg(windows)]
    let case_sensitive = windows::case_sensitive(dir);
    #[cfg(not(any(target_os = "macos", windows)))]
    let case_sensitive = {
        let _ = dir;
        true
    };
    use unicode_normalization::UnicodeNormalization;
    if !case_sensitive {
        text.nfd()
            .flat_map(char::to_lowercase)
            .collect::<String>()
            .into()
    } else if cfg!(target_os = "macos") {
        text.nfd().collect::<String>().into()
    } else {
        name.as_os_str().to_owned()
    }
}

#[cfg(windows)]
mod windows {
    use cap_primitives::fs::{self as cap, OpenOptionsExt};
    use std::{
        fs::File,
        io,
        os::windows::{ffi::OsStrExt, io::AsRawHandle},
        path::Path,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_CASE_SENSITIVE_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
        FileCaseSensitiveInfo, FileRenameInfo, GetFileInformationByHandleEx,
        SetFileInformationByHandle,
    };

    #[repr(C)]
    struct RenameInformation {
        replace_or_flags: u32,
        destination: std::os::windows::io::RawHandle,
        name_bytes: u32,
        name: [u16; 256],
    }

    pub(super) fn rename(from: &File, old: &Path, to: &File, new: &Path) -> io::Result<()> {
        let mut name = [0; 256];
        let encoded = new.as_os_str().encode_wide().collect::<Vec<_>>();
        if encoded.len() >= name.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Destination name is too long",
            ));
        }
        name[..encoded.len()].copy_from_slice(&encoded);
        let mut options = cap::OpenOptions::new();
        options
            .access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            ._cap_fs_ext_follow(cap::FollowSymlinks::No);
        let file = cap::open(from, old, &options)?;
        let mut info = RenameInformation {
            replace_or_flags: 0,
            destination: to.as_raw_handle(),
            name_bytes: (std::mem::size_of::<u16>() * encoded.len()) as u32,
            name,
        };
        // FILE_RENAME_INFO resolves a relative filename under its open
        // RootDirectory and rejects replacement when ReplaceIfExists is false.
        let success = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileRenameInfo,
                (&mut info as *mut RenameInformation).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        };
        if success == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    pub(super) fn case_sensitive(directory: &File) -> bool {
        let mut info = FILE_CASE_SENSITIVE_INFO { Flags: 0 };
        // This only queries the comparison behavior of the open directory.
        let success = unsafe {
            GetFileInformationByHandleEx(
                directory.as_raw_handle(),
                FileCaseSensitiveInfo,
                (&mut info as *mut FILE_CASE_SENSITIVE_INFO).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        };
        success != 0 && info.Flags & 1 != 0
    }
}
