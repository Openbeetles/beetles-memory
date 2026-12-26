use std::io::{self, Read};

use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StreamContentDigest {
    pub(crate) byte_len: u64,
    pub(crate) sha256: String,
}

pub(crate) struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
    byte_len: u64,
}

impl<R> HashingReader<R> {
    pub(crate) fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: Sha256::new(),
            byte_len: 0,
        }
    }

    pub(crate) fn finish(self) -> StreamContentDigest {
        StreamContentDigest {
            byte_len: self.byte_len,
            sha256: format!("{:x}", self.hasher.finalize()),
        }
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.byte_len = self
            .byte_len
            .checked_add(u64::try_from(read).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "streamed byte count overflow")
            })?)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "streamed byte count overflow")
            })?;
        self.hasher.update(&buffer[..read]);
        Ok(read)
    }
}
