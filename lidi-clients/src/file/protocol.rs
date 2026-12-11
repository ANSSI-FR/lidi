use std::{
    fmt, io,
    io::{Read, Write},
    string::FromUtf8Error,
};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    StringFormatError(FromUtf8Error),
    InvalidFileSize(usize, usize),
    InvalidHash(u128, u128),
    FilePathTooLong,
    PathNameTooLong,
    TooManyXattrs,
    XattrNameTooLong,
    XattrValueTooLong,
    InvalidMessage(u8),
}

impl fmt::Display for Error {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> Result<(), fmt::Error> {
        match self {
            Self::Io(e) => write!(fmt, "I/O error: {e}"),
            Self::StringFormatError(e) => write!(fmt, "string format error: {e}"),
            Self::InvalidFileSize(s1, s2) => write!(fmt, "invalid file size: {s1} != {s2}"),
            Self::InvalidHash(h1, h2) => write!(fmt, "invalid hash: {h1:x} != {h2:x}"),
            Self::FilePathTooLong => write!(fmt, "file path too long"),
            Self::PathNameTooLong => write!(fmt, "path name too long"),
            Self::TooManyXattrs => write!(fmt, "too many extended attributes"),
            Self::XattrNameTooLong => write!(fmt, "extended attribute name is too long"),
            Self::XattrValueTooLong => write!(fmt, "extended attribute value is too long"),
            Self::InvalidMessage(v) => write!(fmt, "unknown message {v}"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<FromUtf8Error> for Error {
    fn from(e: FromUtf8Error) -> Self {
        Self::StringFormatError(e)
    }
}

pub(crate) enum Message {
    StartDirTransfer(EntryInfo),
    EndDirTransfer,
    FileEntry(FileHeader),
    DirEntry(EntryInfo),
}

impl Message {
    const START_DIR: u8 = 0;
    const END_DIR: u8 = 1;
    const FILE_ENTRY: u8 = 2;
    const DIR_ENTRY: u8 = 3;

    pub(crate) fn serialize_to<W: Write>(&self, w: &mut W) -> Result<(), Error> {
        match self {
            Self::StartDirTransfer(info) => {
                w.write_all(&[Self::START_DIR])?;
                info.serialize_to(w)?;
            }
            Self::EndDirTransfer => {
                w.write_all(&[Self::END_DIR])?;
            }
            Self::FileEntry(header) => {
                w.write_all(&[Self::FILE_ENTRY])?;
                header.serialize_to(w)?;
            }
            Self::DirEntry(info) => {
                w.write_all(&[Self::DIR_ENTRY])?;
                info.serialize_to(w)?;
            }
        }
        Ok(())
    }

    pub(crate) fn deserialize_from<R: Read>(r: &mut R) -> Result<Self, Error> {
        let mut buf = [0u8];
        r.read_exact(&mut buf)?;
        match buf[0] {
            Self::START_DIR => Ok(Self::StartDirTransfer(EntryInfo::deserialize_from(r)?)),
            Self::END_DIR => Ok(Self::EndDirTransfer),
            Self::FILE_ENTRY => Ok(Self::FileEntry(FileHeader::deserialize_from(r)?)),
            Self::DIR_ENTRY => Ok(Self::DirEntry(EntryInfo::deserialize_from(r)?)),
            a => Err(Error::InvalidMessage(a)),
        }
    }
}

#[derive(Debug)]
pub(crate) struct EntryInfo {
    pub(crate) path: Vec<String>,
    pub(crate) mode: u32,
    pub(crate) xattrs: Vec<(String, Vec<u8>)>,
}

impl EntryInfo {
    pub(crate) fn serialize_to<W: Write>(&self, w: &mut W) -> Result<(), Error> {
        let path_len = u16::try_from(self.path.len()).map_err(|_| Error::FilePathTooLong)?;
        w.write_all(&path_len.to_le_bytes())?;

        for path in &self.path {
            let bytes = path.as_bytes();
            let path_len = u16::try_from(bytes.len()).map_err(|_| Error::PathNameTooLong)?;
            w.write_all(&path_len.to_le_bytes())?;
            w.write_all(bytes)?;
        }

        w.write_all(&self.mode.to_le_bytes())?;

        let xattrs_len = u16::try_from(self.xattrs.len()).map_err(|_| Error::TooManyXattrs)?;
        w.write_all(&xattrs_len.to_le_bytes())?;
        for (key, value) in &self.xattrs {
            let key_bytes = key.as_bytes();
            let key_len = u8::try_from(key_bytes.len()).map_err(|_| Error::XattrNameTooLong)?;
            w.write_all(&key_len.to_le_bytes())?;
            w.write_all(key_bytes)?;
            let value_len = u16::try_from(value.len()).map_err(|_| Error::XattrValueTooLong)?;
            w.write_all(&value_len.to_le_bytes())?;
            w.write_all(value)?;
        }

        Ok(())
    }

    pub(crate) fn deserialize_from<R: Read>(r: &mut R) -> Result<Self, Error> {
        let mut file_path_len = [0u8; 2];
        r.read_exact(&mut file_path_len)?;
        let file_path_len = u16::from_le_bytes(file_path_len);

        let mut file_path = Vec::new();

        for _ in 0..file_path_len {
            let mut path_len = [0u8; 2];
            r.read_exact(&mut path_len)?;
            let path_len = u16::from_le_bytes(path_len);

            let mut file_name = vec![0; usize::from(path_len)];
            r.read_exact(&mut file_name)?;
            let file_name = String::from_utf8(file_name)?;

            file_path.push(file_name);
        }

        let mut mode = [0u8; 4];
        r.read_exact(&mut mode)?;
        let mode = u32::from_le_bytes(mode);

        let mut xattrs_len = [0u8; 2];
        r.read_exact(&mut xattrs_len)?;
        let xattrs_len = u16::from_le_bytes(xattrs_len);
        let mut xattrs = vec![];
        for _ in 0..xattrs_len {
            let mut key_len = [0u8; 1];
            r.read_exact(&mut key_len)?;
            let key_len = u8::from_le_bytes(key_len);
            let mut key_bytes = vec![0; key_len as usize];
            r.read_exact(&mut key_bytes)?;
            let key = String::from_utf8(key_bytes)?;

            let mut value_len = [0u8; 2];
            r.read_exact(&mut value_len)?;
            let value_len = u16::from_le_bytes(value_len);
            let mut value = vec![0; value_len as usize];
            r.read_exact(&mut value)?;

            xattrs.push((key, value));
        }

        Ok(Self {
            path: file_path,
            mode,
            xattrs,
        })
    }
}

#[derive(Debug)]
pub(crate) struct FileHeader {
    pub(crate) info: EntryInfo,
    pub(crate) file_length: u64,
}

impl FileHeader {
    pub(crate) fn serialize_to<W: Write>(&self, w: &mut W) -> Result<(), Error> {
        self.info.serialize_to(w)?;
        w.write_all(&self.file_length.to_le_bytes())?;
        Ok(())
    }

    pub(crate) fn deserialize_from<R: Read>(r: &mut R) -> Result<Self, Error> {
        let info = EntryInfo::deserialize_from(r)?;

        let mut file_length = [0u8; 8];
        r.read_exact(&mut file_length)?;
        let file_length = u64::from_le_bytes(file_length);

        Ok(Self { info, file_length })
    }
}

pub(crate) struct Footer {
    pub(crate) hash: u128,
}

impl Footer {
    pub fn serialize_to<W: Write>(&self, w: &mut W) -> Result<(), Error> {
        w.write_all(&self.hash.to_le_bytes())?;
        Ok(())
    }

    pub fn deserialize_from<R: Read>(r: &mut R) -> Result<Self, Error> {
        let mut hash = [0u8; 16];
        r.read_exact(&mut hash)?;
        let hash = u128::from_le_bytes(hash);

        Ok(Self { hash })
    }
}
