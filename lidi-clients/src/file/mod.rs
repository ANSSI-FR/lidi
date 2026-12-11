//! Module for sending/receiving entire files into/from Lidi TCP or Unix sockets

#[cfg(feature = "tls")]
use crate::tls;
use std::{fmt, fs, io, num, path};

/// On-the-wire framing of the file transfer protocol.
pub mod protocol;
/// Receiving side of the file transfer protocol.
pub mod receive;
/// Sending side of the file (and directory) transfer protocol.
pub mod send;

const FILENAME_PATTERN: &str = "{filename}";
const TIMESTAMP_PATTERN: &str = "{timestamp}";

/// Configuration of a file transfer client, parameterized by the diode connection type `D`
/// ([`crate::DiodeSend`] when sending, [`crate::DiodeReceive`] when receiving).
#[allow(clippy::struct_excessive_bools)]
pub struct Config<D> {
    /// The diode endpoint to connect to (sending) or listen on (receiving).
    pub diode: D,
    /// Size in bytes of the client read/write buffer.
    pub buffer_size: usize,
    /// Open files with `O_DIRECT` flag (receiving only).
    pub direct: bool,
    /// Compute (sending) or verify (receiving) the hash of file content.
    #[cfg(feature = "hash")]
    pub hash: bool,
    /// Stop after this many files (`0` means unlimited).
    pub max_files: usize,
    /// Overwrite existing files (receiving side).
    pub overwrite: bool,
    /// Write to a temporary directory and move files on completion (receiving side).
    pub tmp_dir: Option<path::PathBuf>,
    /// Regex of file names to ignore (directory sending).
    pub ignore: Option<regex::Regex>,
    /// Recurse into sub-directories (directory sending).
    pub recursive: bool,
    /// Send new directories instead of watching them (directory sending)
    pub static_watch: bool,
    /// Watch the directory for new files (directory sending).
    pub watch: bool,
    /// TLS material for `tls:` connections.
    pub tls: crate::Tls,
    pub delete: bool,
    /// Preserve extended attributes on transferred files and directories
    pub xattr: bool,
    /// Directory where to move in-flight file when an error occurs
    pub quarantine: Option<path::PathBuf>,
    /// Pattern used to rename files sent in quarantine. Can include {filename} and {timestamp}
    pub quarantine_rename: Option<String>,
}

enum EntryType {
    File,
    Directory,
}

impl fmt::Display for EntryType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File => write!(f, "file"),
            Self::Directory => write!(f, "directory"),
        }
    }
}

/// Errors returned by the file transfer client.
#[derive(Debug)]
pub enum Error {
    /// An underlying I/O operation failed.
    Io(io::Error),
    /// A file transfer protocol error occurred.
    Diode(protocol::Error),
    /// A TLS error occurred.
    #[cfg(feature = "tls")]
    Tls(tls::Error),
    /// Any other error, with a human-readable message.
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> Result<(), fmt::Error> {
        match self {
            Self::Io(e) => write!(fmt, "I/O error: {e}"),
            Self::Diode(e) => write!(fmt, "diode error: {e}"),
            #[cfg(feature = "tls")]
            Self::Tls(e) => write!(fmt, "TLS error: {e}"),
            Self::Other(e) => write!(fmt, "{e}"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<protocol::Error> for Error {
    fn from(e: protocol::Error) -> Self {
        Self::Diode(e)
    }
}

impl From<num::TryFromIntError> for Error {
    fn from(e: num::TryFromIntError) -> Self {
        Self::Other(e.to_string())
    }
}

#[cfg(feature = "tls")]
impl From<tls::Error> for Error {
    fn from(e: tls::Error) -> Self {
        Self::Tls(e)
    }
}

/// Path represented as a base dir and a path relative to this dir
pub struct SplitPath {
    pub base_dir: path::PathBuf,
    pub relative_path: path::PathBuf,
}

impl SplitPath {
    fn to_absolute(&self) -> path::PathBuf {
        self.base_dir.join(&self.relative_path)
    }
}

pub fn try_move_to_quarantine<C>(config: &Config<C>, path: &SplitPath, or_delete: bool) {
    if let Err(e) = move_to_quarantine(config, path, or_delete) {
        log::error!(
            "failed to move {} to quarantine: {e}",
            path.to_absolute().display()
        );
    }
}

pub fn move_to_quarantine<C>(
    config: &Config<C>,
    path: &SplitPath,
    or_delete: bool,
) -> Result<(), Error> {
    let Some(quarantine) = &config.quarantine else {
        if or_delete {
            try_delete(&path.to_absolute());
        }
        return Ok(());
    };

    let Some(filename) = path.relative_path.file_name() else {
        return Err(Error::Other("cannot determine filename".to_owned()));
    };

    // build the new name following the pattern if present, or use the filename
    let new_name = config.quarantine_rename.as_ref().map_or_else(
        || filename.to_owned(),
        |pattern| {
            let timestamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            pattern
                .replace(TIMESTAMP_PATTERN, timestamp.as_str())
                .replace(FILENAME_PATTERN, &filename.to_string_lossy())
                .into()
        },
    );

    let mut new_rel_path = path.relative_path.clone();
    new_rel_path.set_file_name(new_name);
    let path_in_quarantine = quarantine.join(new_rel_path);
    log::info!(
        "moving {} to quarantine at {}",
        path.to_absolute().display(),
        path_in_quarantine.display()
    );

    fs::create_dir_all(path_in_quarantine.parent().unwrap_or(quarantine))?;
    let abs_path = path.to_absolute();
    if let Err(e) = fs::rename(&abs_path, &path_in_quarantine) {
        if e.kind() == io::ErrorKind::CrossesDevices {
            log::debug!("quarantine is on a different filesystem, falling back to copy + delete");
            recursive_copy(&abs_path, &path_in_quarantine)?;
            try_delete(&abs_path);
        } else {
            return Err(e.into());
        }
    }
    Ok(())
}

fn recursive_copy(src: &path::Path, dest: &path::Path) -> Result<(), Error> {
    let metadata = src.metadata()?;
    if metadata.is_file() {
        fs::copy(src, dest)?;
        Ok(())
    } else if metadata.is_dir() {
        fs::create_dir(dest)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let entry_path = entry.path();
            let dest_subpath = dest.join(entry.file_name());
            recursive_copy(&entry_path, &dest_subpath)?;
        }
        Ok(())
    } else {
        Err(Error::Other(format!(
            "cannot copy {}: not a file nor a dir",
            src.display()
        )))
    }
}

fn try_delete(path: &path::Path) {
    if path.is_dir() {
        if let Err(remove_err) = fs::remove_dir_all(path)
            && remove_err.kind() != io::ErrorKind::NotFound
        {
            log::warn!(
                "failed to remove directory \"{}\": {remove_err}",
                path.display()
            );
        }
    } else if let Err(remove_err) = fs::remove_file(path)
        && remove_err.kind() != io::ErrorKind::NotFound
    {
        log::warn!("failed to remove file \"{}\": {remove_err}", path.display());
    }
}
