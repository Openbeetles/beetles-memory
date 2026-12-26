use super::*;
use std::sync::MutexGuard;

/// Keeps host revocation and visual handoff serialized with batch publication.
/// The private runtime borrows the mounted state by moving it, including media.
/// Undo only the per-turn changes; ordinary TTL pruning remains effective.
/// Field order is load-bearing: Rust drops fields in declaration order after
/// `Drop::drop`, so `mounted` (the `state` guard) drops BEFORE `_gate`.
pub(crate) struct BatchPerception<'a> {
    mounted: MutexGuard<'a, RuntimePerceptionState>,
    _gate: MutexGuard<'a, ()>,
    pub(crate) working: Arc<PerceptionStateCoordinator>,
    undo: Option<PerceptionUndo>,
}

struct TurnPerceptionSnapshot {
    turn_id: String,
    tainted: Option<(Vec<TaintedVisual>, u64)>,
    replay_receipt: Option<(TurnReplayReceipt, u64)>,
    manifest: Option<(
        (PerceptionHostHandle, TranscriptExternalContentManifestV1),
        u64,
    )>,
    ephemeral_finalized: Option<((), u64)>,
    suppressed: Option<((), u64)>,
}

struct PerceptionUndo {
    ephemeral: VecDeque<EphemeralVisualTurn>,
    turns: Vec<TurnPerceptionSnapshot>,
    packets: Vec<(String, PreparedPacket)>,
}

impl<'a> BatchPerception<'a> {
    pub(crate) fn begin<'id>(
        coordinator: &'a PerceptionStateCoordinator,
        turn_ids: impl Iterator<Item = &'id str>,
    ) -> Result<Self> {
        let _gate = coordinator.lock_mutation_gate()?;
        let mut mounted = coordinator.lock_state()?;
        let mut turns = Vec::new();
        let mut seen = HashSet::new();
        for id in turn_ids {
            if !seen.insert(id.to_owned()) {
                continue;
            }
            turns.push(TurnPerceptionSnapshot {
                turn_id: id.to_owned(),
                tainted: mounted.tainted_turns.snapshot_entry(id),
                replay_receipt: mounted.replay_receipts.snapshot_entry(id),
                manifest: mounted.external_content_manifests.snapshot_entry(id),
                ephemeral_finalized: mounted.ephemeral_finalized_turns.snapshot_entry(id),
                suppressed: mounted.suppressed_turns.snapshot_entry(id),
            });
        }
        let packets = mounted
            .packets
            .iter()
            .filter(|(_, packet)| seen.contains(&packet.packet.turn_id))
            .map(|(key, packet)| (key.clone(), packet.clone()))
            .collect();
        let undo = PerceptionUndo {
            ephemeral: mounted.ephemeral_turns.clone(),
            turns,
            packets,
        };
        let working = Arc::new(PerceptionStateCoordinator::from_state(std::mem::take(
            &mut *mounted,
        )));
        Ok(Self {
            mounted,
            _gate,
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
        let (mut working, was_poisoned) = self.working.lock_state_unpoisoned();
        if let Some(undo) = self.undo.take() {
            working.ephemeral_turns = undo.ephemeral;
            let batch_turn_ids: HashSet<String> =
                undo.turns.iter().map(|snap| snap.turn_id.clone()).collect();
            working
                .packets
                .retain(|_, packet| !batch_turn_ids.contains(&packet.packet.turn_id));
            for (packet_id, packet) in undo.packets {
                working.packets.insert(packet_id, packet);
            }
            for snap in undo.turns {
                let id = snap.turn_id;
                match snap.tainted {
                    Some((value, touched)) => {
                        working
                            .tainted_turns
                            .restore_entry(id.clone(), value, touched)
                    }
                    None => {
                        working.tainted_turns.remove(&id);
                    }
                }
                match snap.replay_receipt {
                    Some((value, touched)) => {
                        working
                            .replay_receipts
                            .restore_entry(id.clone(), value, touched)
                    }
                    None => {
                        working.replay_receipts.remove(&id);
                    }
                }
                match snap.manifest {
                    Some((value, touched)) => {
                        working
                            .external_content_manifests
                            .restore_entry(id.clone(), value, touched)
                    }
                    None => {
                        working.external_content_manifests.remove(&id);
                    }
                }
                match snap.ephemeral_finalized {
                    Some((value, touched)) => {
                        working
                            .ephemeral_finalized_turns
                            .restore_entry(id.clone(), value, touched)
                    }
                    None => {
                        working.ephemeral_finalized_turns.remove(&id);
                    }
                }
                match snap.suppressed {
                    Some((value, touched)) => {
                        working
                            .suppressed_turns
                            .restore_entry(id.clone(), value, touched)
                    }
                    None => {
                        working.suppressed_turns.remove(&id);
                    }
                }
            }
        }
        *self.mounted = std::mem::take(&mut *working);
        drop(working);
        if was_poisoned && !std::thread::panicking() {
            panic!("perception batch working mutex poisoned");
        }
    }
}
