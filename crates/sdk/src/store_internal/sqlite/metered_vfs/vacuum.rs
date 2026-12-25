//! VACUUM INTO opens an attached output DB synchronously via xOpen. Bind
//! that exact filename to an admitted meter. Other threads are unaffected.
use super::*;
use std::cell::RefCell;
use std::ffi::CStr;
use std::num::NonZeroU64;
use std::os::unix::ffi::OsStrExt;

struct Output {
    path: Vec<u8>,
    meter: Option<Meter>,
}

thread_local! {static OUTPUT: RefCell<Option<Output>> = const {RefCell::new(None)};}

struct Scope;
impl Drop for Scope {
    fn drop(&mut self) {
        OUTPUT.with(|out| out.take());
    }
}

pub(super) fn candidate(name: &CStr) -> std::result::Result<Option<Meter>, ()> {
    OUTPUT.with(|slot| {
        let mut out = slot.try_borrow_mut().map_err(|_| ())?;
        let Some(output) = out.as_mut() else {
            return Ok(None);
        };
        if name.to_bytes() != output.path {
            return Err(());
        }
        output.meter.take().map(Some).ok_or(())
    })
}

pub(in super::super) fn copy(
    db: &Connection,
    path: &Path,
    limit: u64,
    unit: NonZeroU64,
) -> Result<u64> {
    let filename = path
        .to_str()
        .ok_or_else(|| Error::config_code(STAGE, "invalid_output_path"))?;
    let meter = Meter::default();
    meter.begin(0, limit, unit)?;
    #[cfg(test)]
    if std::env::var("BM_SQLITE_TEST_CRASH").as_deref() == Ok("candidate_write") {
        meter.trace(|t| t.exit_after_main_write = true);
    }
    OUTPUT.with(|slot| {
        let mut out = slot.borrow_mut();
        if out.is_some() {
            return Err(Error::config_code(STAGE, "nested_vacuum"));
        }
        *out = Some(Output {
            path: path.as_os_str().as_bytes().to_vec(),
            meter: Some(meter.clone()),
        });
        Ok(())
    })?;
    let _scope = Scope;
    db.execute("VACUUM INTO ?1", [filename])
        .map_err(|e| super::super::map_sqlite_storage_error(STAGE, e))?;
    let usage = meter.report()?;
    if usage.main_growth_bytes == 0 || usage.peak_allocated_growth_bytes > limit {
        return Err(Error::config_code(STAGE, "unmetered_vacuum"));
    }
    Ok(usage.peak_allocated_growth_bytes)
}
