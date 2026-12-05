use super::super::archive_documents::SubjectArchiveDisclosure;
use super::*;
use crate::MemorySpacePrivateMaterialPolicy;

impl SqliteStoreEngine {
    // Incoming public history was already validated at the archive boundary. A target
    // can have withdrawn an owner since that archive was created. Recheck only its
    // exact addresses using the target's current disclosure, then carry local history.
    fn check_public_event_addresses(
        &self,
        id: i64,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        disclosure: &SubjectArchiveDisclosure,
        mut checkpoint: impl FnMut() -> Result<()>,
    ) -> Result<()> {
        if !disclosure.removed_governed_owners() {
            return Ok(());
        }
        let mut after = String::new();
        loop {
            let next=self.read_at_target_stamp(&expected,scope,|db|{
                let record=pending(db,id,scope,expected)?;
                let mut query=db.prepare_cached("SELECT event_id,event_json->>'$.plane',event_json->>'$.record_key' FROM bm_event_rows WHERE address=?1 AND generation=?2 AND event_id>?3 ORDER BY event_id LIMIT 64").map_err(sql)?;
                let mut rows=query.query(params![record.address,id,after]).map_err(sql)?;
                let mut last=None;
                while let Some(row)=rows.next().map_err(sql)?{
                    if !disclosure.permits_public_address(row.get_ref(1).map_err(sql)?.as_str().map_err(|e|Error::storage(STAGE,e))?,row.get_ref(2).map_err(sql)?.as_str().map_err(|e|Error::storage(STAGE,e))?)?{
                        return Err(Error::config_code(STAGE,"event_outside_current_disclosure"))
                    }
                    last=Some(row.get::<_,String>(0).map_err(sql)?)
                }
                Ok(last)
            })?;
            let Some(last) = next else { return Ok(()) };
            after = last;
            checkpoint()?;
        }
    }

    pub(super) fn retain_undisclosed_archive_events(
        &self,
        id: i64,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        disclosure: &SubjectArchiveDisclosure,
        mut admission: impl FnMut() -> Result<StoreTransactionAdmission>,
    ) -> Result<u64> {
        self.check_public_event_addresses(id, scope, expected, disclosure, || {
            admission().map(|_| ())
        })?;
        let mut after = 0;
        let mut kept = 0u64;
        loop {
            let budget = admission()?;
            let cap = budget.operation_capacity();
            let page = self.read_at_target_stamp(&expected, scope, |db| {
                super::super::scoped_events::read_page(
                    db,
                    scope,
                    cap,
                    after,
                    128.min(cap.event_log_max_items),
                    cap.snapshot_max_bytes.min(256 * 1024),
                    cap.snapshot_max_bytes.min(cap.export_max_bytes),
                )
            })?;
            let mut preserve = Vec::new();
            for event in page.events {
                if !crate::store_internal::event_is_protected_owner(&event)
                    && !disclosure
                        .permits(&event, MemorySpacePrivateMaterialPolicy::ExcludePrivate)?
                {
                    preserve.push(event);
                }
            }
            kept = kept
                .checked_add(preserve.len() as u64)
                .ok_or_else(|| Error::config_code(STAGE, "event_count_overflow"))?;
            self.stage_archive_events(id, scope, expected, &preserve, &budget)?;
            let Some(next) = page.next else {
                break;
            };
            after = next;
        }
        Ok(kept)
    }

    pub(crate) fn publish_shared_archive_events(
        &self,
        id: i64,
        scope: &StoreScopedProjectionScope,
        expected: Stamp,
        events: u64,
        policy: MemorySpacePrivateMaterialPolicy,
        mut admission: impl FnMut() -> Result<StoreTransactionAdmission>,
    ) -> Result<()> {
        if scope.mounted_subject_id().is_some() {
            return Err(Error::config_code(STAGE, "shared_program_required"));
        }
        let kept = if policy.includes_private() {
            0
        } else {
            self.retain_undisclosed_archive_events(
                id,
                scope,
                expected,
                &Default::default(),
                &mut admission,
            )?
        };
        let events = events
            .checked_add(kept)
            .ok_or_else(|| Error::config_code(STAGE, "event_count_overflow"))?;
        self.archive_write(&admission()?, |db| {
            publish_events(db, scope, expected, id, events, false)?;
            store_root::advance_logical(db)?;
            Ok(())
        })
    }
}
