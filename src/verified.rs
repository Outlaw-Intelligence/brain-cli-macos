//! Open the listed file relative to its verified parent, not the original path.
use anyhow::{ensure, Context, Result};
use rustix::fs::{openat, Mode, OFlags};
use std::{
    fs::File,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
};

pub(crate) fn open(path: &Path, parent: (u64, u64), ino: u64) -> Result<File> {
    let dir = directory(path, parent)?;
    Ok(leaf(&dir, path, parent, ino)?.0)
}
pub(crate) fn directory(path: &Path, parent: (u64, u64)) -> Result<File> {
    let dir = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW_ANY | libc::O_DIRECTORY | libc::O_NONBLOCK)
        .open(path.parent().context("missing parent")?)?;
    let meta = dir.metadata()?;
    ensure!(
        (meta.dev(), meta.ino()) == parent,
        "directory identity changed"
    );
    Ok(dir)
}
pub(crate) fn leaf(dir: &File, path: &Path, parent: (u64, u64), ino: u64) -> Result<(File, u64)> {
    let name = path.file_name().context("missing file name")?;
    let file = File::from(openat(
        dir,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    let md = file.metadata()?;
    ensure!(
        md.is_file() && md.dev() == parent.0 && md.ino() == ino,
        "file identity changed"
    );
    Ok((file, md.len()))
}
