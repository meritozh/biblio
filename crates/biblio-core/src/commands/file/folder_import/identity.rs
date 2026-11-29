use cap_primitives::{ambient_authority, fs as cap_fs};
use std::{
    fs::File,
    io,
    path::{Component, Path},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct FileIdentity {
    pub volume: u64,
    pub file: u64,
}

impl FileIdentity {
    #[cfg(unix)]
    pub(in crate::commands::file) fn from_metadata(metadata: &cap_fs::Metadata) -> io::Result<Self> {
        use cap_fs::MetadataExt;
        Ok(Self {
            volume: metadata.dev(),
            file: metadata.ino(),
        })
    }

    #[cfg(windows)]
    pub(in crate::commands::file) fn from_metadata(metadata: &cap_fs::Metadata) -> io::Result<Self> {
        use cap_fs::_WindowsByHandle;
        let (Some(volume), Some(file)) = (metadata.volume_serial_number(), metadata.file_index())
        else {
            return Err(io::Error::other("Source object identity is unavailable"));
        };
        Ok(Self {
            volume: volume.into(),
            file,
        })
    }

    pub fn of_open_file(file: &File) -> io::Result<Self> {
        Self::from_metadata(&cap_fs::Metadata::from_file(file)?)
    }
}

pub(in crate::commands::file) fn is_link(metadata: &cap_fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use cap_fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

pub(in crate::commands::file) fn checked_open(
    parent: &File,
    name: &Path,
    identity: FileIdentity,
    directory: bool,
) -> io::Result<File> {
    let file = if directory {
        cap_fs::open_dir_nofollow(parent, name)?
    } else {
        let mut options = cap_fs::OpenOptions::new();
        options
            .read(true)
            ._cap_fs_ext_follow(cap_fs::FollowSymlinks::No);
        // Opening a FIFO substituted for a regular file must never wait for a writer.
        #[cfg(unix)]
        options._cap_fs_ext_nonblock(true);
        cap_fs::open(parent, name, &options)?
    };
    let metadata = cap_fs::Metadata::from_file(&file)?;
    let expected_type = if directory {
        metadata.is_dir()
    } else {
        metadata.is_file()
    };
    if !expected_type || is_link(&metadata) || FileIdentity::from_metadata(&metadata)? != identity {
        return Err(io::Error::other("Source object changed since scanning"));
    }
    Ok(file)
}

/// Reopen a canonical directory by descending one component at a time from
/// the filesystem root. A no-follow open on a full path only protects its
/// last component, which would let a swapped ancestor redirect that open.
pub(in crate::commands::file) fn open_absolute_dir(path: &Path) -> io::Result<(File, Vec<FileIdentity>)> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected an absolute path",
        ));
    }
    let root = path.ancestors().last().expect("absolute path has a root");
    let relative = path.strip_prefix(root).expect("root is a path prefix");
    let mut dir = cap_fs::open_ambient_dir(root, ambient_authority())?;
    let mut identities = vec![FileIdentity::of_open_file(&dir)?];
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Expected a canonical path",
            ));
        };
        dir = cap_fs::open_dir_nofollow(&dir, Path::new(name))?;
        let metadata = cap_fs::Metadata::from_file(&dir)?;
        if is_link(&metadata) {
            return Err(io::Error::other("Source directory was replaced by a link"));
        }
        identities.push(FileIdentity::from_metadata(&metadata)?);
    }
    Ok((dir, identities))
}

pub(in crate::commands::file) fn reopen_directory(path: &Path, identity: FileIdentity) -> io::Result<File> {
    let (dir, identities) = open_absolute_dir(path)?;
    if identities.last() != Some(&identity) {
        return Err(io::Error::other("Source directory changed since scanning"));
    }
    Ok(dir)
}
