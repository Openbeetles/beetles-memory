use crate::store_internal::archive_volume::allowance;
use std::io::{self, Write};
use std::path::Path;

pub(super) fn checkpoint(path: &Path) -> bm_core::Result<()> {
    let (room, unit) = allowance(path).map_err(|e| bm_core::Error::io(super::STAGE, e))?;
    if room < unit {
        return Err(bm_core::Error::config_code(
            super::STAGE,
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
        let (room, unit) = allowance(self.directory)?;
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
