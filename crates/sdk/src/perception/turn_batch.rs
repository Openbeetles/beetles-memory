use super::*;
use std::sync::{Mutex, MutexGuard};

/// Keeps host revocation and visual handoff serialized with batch publication.
/// The private runtime borrows the mounted state by moving it, including media.
/// Undo only the per-turn changes; ordinary TTL pruning remains effective.
pub(crate) struct BatchPerception<'a> {
    mounted: MutexGuard<'a, RuntimePerceptionState>,
    pub(crate) working: Arc<Mutex<RuntimePerceptionState>>,
    undo: Option<PerceptionUndo>,
}

struct PerceptionUndo {
    ephemeral: VecDeque<EphemeralVisualTurn>,
    turns: Vec<(String, bool, bool)>,
    manifests: Vec<(
        String,
        (PerceptionHostHandle, TranscriptExternalContentManifestV1),
    )>,
}

impl<'a> BatchPerception<'a> {
    pub(crate) fn begin<'id>(
        mounted: &'a Mutex<RuntimePerceptionState>,
        turn_ids: impl Iterator<Item = &'id str>,
    ) -> Result<Self> {
        let mut mounted = mounted
            .lock()
            .map_err(|_| invalid("perception state poisoned"))?;
        let mut turns = Vec::new();
        let mut manifests = Vec::new();
        for id in turn_ids {
            turns.push((
                id.to_owned(),
                mounted.ephemeral_finalized_turns.contains(id),
                mounted.suppressed_turns.contains(id),
            ));
            if let Some(manifest) = mounted.external_content_manifests.get(id) {
                manifests.push((id.to_owned(), manifest.clone()));
            }
        }
        let undo = PerceptionUndo {
            ephemeral: mounted.ephemeral_turns.clone(),
            turns,
            manifests,
        };
        let working = Arc::new(Mutex::new(std::mem::take(&mut *mounted)));
        Ok(Self {
            mounted,
            working,
            undo: Some(undo),
        })
    }

    pub(crate) fn commit(&mut self) {
        self.undo = None;
    }
}

impl Drop for BatchPerception<'_> {
    fn drop(&mut self) {
        let mut working = self
            .working
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(undo) = self.undo.take() {
            working.ephemeral_turns = undo.ephemeral;
            working.external_content_manifests.extend(undo.manifests);
            for (id, finalized, suppressed) in undo.turns {
                if !finalized {
                    working.ephemeral_finalized_turns.remove(&id);
                }
                if !suppressed {
                    working.suppressed_turns.remove(&id);
                }
            }
        }
        *self.mounted = std::mem::take(&mut *working);
    }
}
