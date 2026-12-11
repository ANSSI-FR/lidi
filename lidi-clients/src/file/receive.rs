use crate::file::{self, EntryType, protocol};
#[cfg(feature = "hash")]
use crate::hash;
#[cfg(feature = "tls")]
use crate::tls;
#[cfg(feature = "tcp")]
use std::net;
#[cfg(feature = "unix")]
use std::os::unix;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    fs,
    io::{self, Read, Write},
    path, thread,
};

#[cfg(unix)]
const DEFAULT_ALIGNMENT: usize = 4096;

fn aligned_zeroed_buffer<D>(
    config: &super::Config<D>,
    file: &fs::File,
) -> aligned_vec::AVec<u8, aligned_vec::RuntimeAlign> {
    let mut align = 0;

    #[cfg(unix)]
    if config.direct {
        match file
            .metadata()
            .map(|md| md.blksize())
            .map_err(|e| e.to_string())
            .and_then(|block_size| usize::try_from(block_size).map_err(|e| e.to_string()))
        {
            Ok(block_size) => {
                log::debug!("aligning buffer to filesystem block size == {block_size}");
                align = block_size;
            }
            Err(e) => {
                log::warn!(
                    "failed to get filesystem block size: {e}, defaulting to {DEFAULT_ALIGNMENT}"
                );
                align = DEFAULT_ALIGNMENT;
            }
        }

        if !align.is_power_of_two() {
            align = align.next_power_of_two();
            log::warn!("changing buffer alignment to {align} (next power of 2)");
        }
    }

    let mut res = aligned_vec::AVec::new(align);

    let mut buffer_size = config.buffer_size;

    if align != 0 && !buffer_size.is_multiple_of(align) {
        buffer_size = buffer_size.next_multiple_of(align);
        log::warn!("changing buffer size to {buffer_size} (a multiple of {align})");
    }

    res.resize(buffer_size, 0);
    res
}

/// Applies the transferred Unix permission bits to `path`. A no-op on platforms without a
/// POSIX permission model (e.g. Windows).
#[cfg(unix)]
fn set_path_mode(path: &path::Path, mode: u32) -> io::Result<()> {
    log::debug!("setting mode to {mode}");
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}
#[cfg(not(unix))]
fn set_path_mode(_path: &path::Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Applies the transferred Unix permission bits to an open `file`. A no-op on platforms without
/// a POSIX permission model (e.g. Windows).
#[cfg(unix)]
fn set_file_mode(file: &fs::File, mode: u32) -> io::Result<()> {
    log::debug!("setting mode to {mode}");
    file.set_permissions(fs::Permissions::from_mode(mode))
}
#[cfg(not(unix))]
fn set_file_mode(_file: &fs::File, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Applies the transferred Unix extended attributes. A no-op on platforms
/// without xattrs (e.g. Windows).
#[cfg(unix)]
fn set_xattrs(path: &path::Path, xattrs: &[(String, Vec<u8>)]) -> Result<(), file::Error> {
    log::debug!("setting {} xattrs", xattrs.len());
    for (key, val) in xattrs {
        xattr::set(path, key, val)?;
    }
    Ok(())
}
#[cfg(not(unix))]
fn set_xattrs(_path: &path::Path, _xattrs: &[(String, Vec<u8>)]) -> Result<(), file::Error> {
    Ok(())
}

struct CompletedTransfer {
    size: u64,
    entry_type: file::EntryType,
    path: path::PathBuf,
}

/// Struct containing an [`Error`] and the path of the file that was being
/// received while the error occurred
///
/// [`Error`]: crate::file::Error
struct ErrorWithPath {
    pub error: file::Error,
    pub path: Option<file::SplitPath>,
}

impl<T> From<T> for ErrorWithPath
where
    T: Into<file::Error>,
{
    fn from(e: T) -> Self {
        Self {
            error: e.into(),
            path: None,
        }
    }
}

/// # Errors
///
/// Will return `Err` if `output_dir` is not a directory.
pub fn receive_files(
    config: &file::Config<crate::DiodeReceive>,
    output_dir: &path::Path,
) -> Result<(), file::Error> {
    if !output_dir.is_dir() {
        return Err(file::Error::Other(String::from(
            "output_directory is not a directory",
        )));
    }

    thread::scope(|scope| -> Result<(), file::Error> {
        #[cfg(feature = "tcp")]
        if let Some(from_tcp) = &config.diode.from_tcp {
            let server = net::TcpListener::bind(from_tcp)?;
            thread::Builder::new().spawn_scoped(scope, move || {
                receive_tcp_loop(config, output_dir, scope, &server)
            })?;
        }

        #[cfg(feature = "tls")]
        if let Some(from_tls) = &config.diode.from_tls {
            let server = tls::TcpListener::bind(&config.tls, from_tls)?;
            thread::Builder::new().spawn_scoped(scope, move || {
                receive_tls_loop(config, output_dir, scope, &server)
            })?;
        }

        #[cfg(feature = "unix")]
        if let Some(from_unix) = &config.diode.from_unix {
            crate::remove_stale_unix_socket(from_unix).map_err(|e| {
                file::Error::Other(format!(
                    "Unix socket path '{}' already exists and cannot be deleted: {e}",
                    from_unix.display()
                ))
            })?;

            let server = unix::net::UnixListener::bind(from_unix)?;
            thread::Builder::new().spawn_scoped(scope, move || {
                receive_unix_loop(config, output_dir, scope, &server)
            })?;
        }

        Ok(())
    })
}

#[cfg(feature = "tcp")]
fn receive_tcp_loop<'a>(
    config: &'a file::Config<crate::DiodeReceive>,
    output_dir: &'a path::Path,
    scope: &'a thread::Scope<'a, '_>,
    server: &net::TcpListener,
) -> Result<(), file::Error> {
    let mut count = 0;

    loop {
        if config.max_files != 0 && count >= config.max_files {
            return Ok(());
        }
        count += 1;
        let (client, client_addr) = server.accept()?;
        log::debug!("new TCP client ({client_addr}) connected");
        scope.spawn(|| match receive_message(config, client, output_dir) {
            Ok(transfer) => log::info!(
                "{} \"{}\" received, {} bytes received",
                transfer.entry_type,
                transfer.path.display(),
                transfer.size
            ),
            Err(e) => {
                log::error!("failed to receive file or directory: {}", e.error);
                if let Some(path) = e.path {
                    file::try_move_to_quarantine(config, &path, true);
                }
            }
        });
    }
}

#[cfg(feature = "tls")]
fn receive_tls_loop<'a>(
    config: &'a file::Config<crate::DiodeReceive>,
    output_dir: &'a path::Path,
    scope: &'a thread::Scope<'a, '_>,
    server: &tls::TcpListener,
) -> Result<(), file::Error> {
    let mut count = 0;

    loop {
        if config.max_files != 0 && count >= config.max_files {
            return Ok(());
        }
        count += 1;
        let (client, client_addr) = server.accept()??;
        log::info!("new TLS client ({client_addr}) connected");
        scope.spawn(|| match receive_message(config, client, output_dir) {
            Ok(transfer) => log::info!(
                "{} \"{}\" received, {} bytes received",
                transfer.entry_type,
                transfer.path.display(),
                transfer.size
            ),
            Err(e) => {
                log::error!("failed to receive file or directory: {}", e.error);
                if let Some(path) = e.path {
                    file::try_move_to_quarantine(config, &path, true);
                }
            }
        });
    }
}

#[cfg(feature = "unix")]
fn receive_unix_loop<'a>(
    config: &'a file::Config<crate::DiodeReceive>,
    output_dir: &'a path::Path,
    scope: &'a thread::Scope<'a, '_>,
    server: &unix::net::UnixListener,
) -> Result<(), file::Error> {
    let mut count = 0;

    loop {
        if config.max_files != 0 && count >= config.max_files {
            return Ok(());
        }
        count += 1;
        let (client, client_addr) = server.accept()?;
        log::info!(
            "new Unix client ({}) connected",
            client_addr
                .as_pathname()
                .map_or_else(|| String::from("unknown"), |p| p.display().to_string())
        );
        scope.spawn(|| match receive_message(config, client, output_dir) {
            Ok(transfer) => log::info!(
                "{} \"{}\" received, {} bytes received",
                transfer.entry_type,
                transfer.path.display(),
                transfer.size
            ),
            Err(e) => {
                log::error!("failed to receive file or directory: {}", e.error);
                if let Some(path) = e.path {
                    file::try_move_to_quarantine(config, &path, true);
                }
            }
        });
    }
}

fn receive_message<D>(
    config: &file::Config<crate::DiodeReceive>,
    mut diode: D,
    output_dir: &path::Path,
) -> Result<CompletedTransfer, ErrorWithPath>
where
    D: Read,
{
    match file::protocol::Message::deserialize_from(&mut diode)? {
        file::protocol::Message::StartDirTransfer(info) => {
            let relative_path = path::PathBuf::from_iter(&info.path);
            let tmp_path = get_writing_path(config, output_dir, &relative_path)?;
            receive_messages_in_dir(config, &mut diode, &tmp_path.to_absolute(), &info)
                .and_then(|size| {
                    Ok(CompletedTransfer {
                        size,
                        entry_type: EntryType::Directory,
                        path: move_to_final_path(config, &tmp_path, output_dir)?,
                    })
                })
                .map_err(|e| ErrorWithPath {
                    error: e,
                    path: Some(tmp_path),
                })
        }
        file::protocol::Message::FileEntry(header) => {
            let relative_path = path::PathBuf::from_iter(&header.info.path);
            let tmp_path = get_writing_path(config, output_dir, &relative_path)?;
            receive_file(config, &mut diode, &tmp_path.to_absolute(), &header)
                .and_then(|size| {
                    Ok(CompletedTransfer {
                        size: size as u64,
                        entry_type: EntryType::File,
                        path: move_to_final_path(config, &tmp_path, output_dir)?,
                    })
                })
                .map_err(|e| ErrorWithPath {
                    error: e,
                    path: Some(tmp_path),
                })
        }
        file::protocol::Message::EndDirTransfer => Err(file::Error::Other(
            "invalid \"End directory transfer\" message: no directory transfer in progress"
                .to_owned(),
        )
        .into()),
        file::protocol::Message::DirEntry(_) => Err(file::Error::Other(
            "invalid \"Dir entry\" message: no directory transfer in progress".to_owned(),
        )
        .into()),
    }
}

fn get_writing_path(
    config: &file::Config<crate::DiodeReceive>,
    output_dir: &path::Path,
    relative_path: &path::Path,
) -> Result<file::SplitPath, file::Error> {
    // Create in the tmp dir if configured, else directly in the output dir
    let base_dir = config
        .tmp_dir
        .as_ref()
        .map_or(output_dir, |tmp_dir| tmp_dir);
    let tmp_path = base_dir.join(relative_path);
    // We want to overwrite files in the temp dir even if config.overwrite == false
    let overwrite = config.overwrite || config.tmp_dir.is_some();
    check_overwrite(&tmp_path, overwrite)?;
    Ok(file::SplitPath {
        base_dir: base_dir.to_owned(),
        relative_path: relative_path.to_owned(),
    })
}

fn move_to_final_path(
    config: &file::Config<crate::DiodeReceive>,
    tmp_path: &file::SplitPath,
    output_dir: &path::Path,
) -> Result<path::PathBuf, file::Error> {
    // move from tmp dir to output dir if configured as so
    if config.tmp_dir.is_some() {
        let final_dest = output_dir.join(&tmp_path.relative_path);
        check_overwrite(&final_dest, config.overwrite)?;
        fs::rename(tmp_path.to_absolute(), &final_dest)?;
        return Ok(final_dest);
    }
    Ok(tmp_path.to_absolute())
}

fn check_overwrite(path: &path::Path, overwrite: bool) -> Result<(), file::Error> {
    let Ok(metadata) = fs::metadata(path) else {
        // dest does not exist -> create parent dir if necessary
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        return Ok(());
    };

    // dest exists -> error or delete depending on the configuration
    if overwrite {
        log::info!("overwriting \"{}\"", path.display());
        if metadata.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
        Ok(())
    } else {
        Err(file::Error::Other(format!(
            "\"{}\" already exists",
            path.display()
        )))
    }
}

fn receive_messages_in_dir<D>(
    config: &file::Config<crate::DiodeReceive>,
    mut diode: D,
    dir_path: &path::Path,
    info: &protocol::EntryInfo,
) -> Result<u64, file::Error>
where
    D: Read,
{
    log::info!("receiving directory \"{}\"", dir_path.display());
    fs::create_dir(dir_path)?;
    set_xattrs(dir_path, &info.xattrs)?;
    set_path_mode(dir_path, info.mode)?;

    let mut total_size = 0;
    loop {
        match file::protocol::Message::deserialize_from(&mut diode)? {
            file::protocol::Message::StartDirTransfer(_) => {
                return Err(file::Error::Other(
                    "invalid \"Start directory transfer\" message: a directory transfer is already in progress"
                .to_owned(),
                ));
            }
            file::protocol::Message::EndDirTransfer => break,
            file::protocol::Message::FileEntry(header) => {
                let file_path = dir_path.join(path::PathBuf::from_iter(&header.info.path));
                total_size += receive_file(config, &mut diode, &file_path, &header)? as u64;
            }
            file::protocol::Message::DirEntry(info) => {
                let rel_path = path::PathBuf::from_iter(&info.path);
                log::info!("receiving subdirectory \"{}\"", rel_path.display());
                let subdir = dir_path.join(rel_path);
                fs::create_dir(&subdir)?;
                set_xattrs(&subdir, &info.xattrs)?;
                set_path_mode(&subdir, info.mode)?;
            }
        }
    }
    Ok(total_size)
}

fn receive_file<D>(
    config: &file::Config<crate::DiodeReceive>,
    diode: &mut D,
    file_path: &path::Path,
    header: &file::protocol::FileHeader,
) -> Result<usize, file::Error>
where
    D: Read,
{
    log::info!(
        "receiving file \"{}\" ({} bytes)",
        file_path.display(),
        header.file_length
    );

    let mut file = fs::OpenOptions::new();

    file.read(false).write(true).create(true).truncate(true);

    #[cfg(unix)]
    if config.direct {
        file.custom_flags(libc::O_DIRECT);
    };

    let mut file = file.open(file_path)?;

    set_file_mode(&file, header.info.mode)?;
    set_xattrs(file_path, &header.info.xattrs)?;

    let mut buffer = aligned_zeroed_buffer(config, &file);
    let mut cursor = 0;
    let mut remaining = usize::try_from(header.file_length)?;

    #[cfg(feature = "hash")]
    let mut hasher = if config.hash {
        Some(hash::StreamHasher::default())
    } else {
        None
    };

    loop {
        let end = if remaining >= (config.buffer_size - cursor) {
            config.buffer_size
        } else {
            cursor + remaining
        };
        match diode.read(&mut buffer[cursor..end])? {
            0 => {
                if 0 < cursor {
                    #[cfg(feature = "hash")]
                    if let Some(hasher) = hasher.as_mut() {
                        hasher.update(&buffer[..cursor]);
                    }
                    if config.direct {
                        // Need to write the complete buffer
                        // Padding with 0, truncate file later
                        buffer[cursor..].fill(0);
                        file.write_all(&buffer)?;
                    } else {
                        file.write_all(&buffer[..cursor])?;
                    }
                }

                let received = usize::try_from(header.file_length)? - remaining;

                if remaining != 0 {
                    return Err(file::Error::Diode(file::protocol::Error::InvalidFileSize(
                        usize::try_from(header.file_length)?,
                        received,
                    )));
                }

                #[cfg(unix)]
                if config.direct {
                    file.set_len(header.file_length)?;
                }

                #[allow(unused_variables)]
                let footer = file::protocol::Footer::deserialize_from(diode)?;
                #[cfg(feature = "hash")]
                if let Some(hasher) = hasher.as_mut() {
                    let hash = hasher.finalize();
                    if footer.hash != hash {
                        return Err(file::Error::Diode(file::protocol::Error::InvalidHash(
                            hash,
                            footer.hash,
                        )));
                    }
                }

                return Ok(received);
            }
            nread => {
                remaining -= nread;
                if (cursor + nread) < config.buffer_size {
                    cursor += nread;
                    continue;
                }

                #[cfg(feature = "hash")]
                if let Some(hasher) = hasher.as_mut() {
                    hasher.update(&buffer);
                }

                file.write_all(&buffer)?;

                cursor = 0;
            }
        }
    }
}
