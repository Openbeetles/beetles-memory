//! Same-volume headroom checks reusing `storage::sqlite::capacity`.

use std::io::{self, Write};
use std::path::Path;

use bm_core::{Error, Result};

use crate::storage::sqlite::capacity::volume_growth_allowance_with_unit;

fn allowance(path: &Path) -> Result<(u64, u64)> {
    volume_growth_allowance_with_unit(path)
}

pub(super) fn checkpoint(path: &Path) -> Result<()> {
    let (room, unit) = allowance(path)?;
    if room < unit {
        return Err(Error::config_code(
            super::types::ARCHIVE_STREAM_STAGE,
            "archive_volume_reserve_reached",
        ));
    }
    Ok(())
}

pub(super) struct VolumeWriter<'a> {
    pub file: &'a std::fs::File,
    pub directory: &'a Path,
    pub position: u64,
}

impl Write for VolumeWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let (room, unit) =
            allowance(self.directory).map_err(|e| io::Error::other(e.to_string()))?;
        let end = self
            .position
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("archive size overflow"))?;
        let growth = (end.div_ceil(unit) - self.position.div_ceil(unit)).saturating_mul(unit);
        if growth > room {
            return Err(io::Error::other("archive volume reserve reached"));
        }
        let written = self.file.write(bytes)?;
        self.position += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
