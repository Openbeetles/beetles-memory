//! Paged-Flash (`EmbeddedStorageIo`) tests for `H-03` & `H-05` (`NV-13`):
//! verifies real Flash B-Tree multi-leaf splits, direct `Active -> Reseed` root wipe &
//! future `source_asserted_at` rejection, cold Flash reopen persistence, sibling preservation,
//! and `Pages::keys` SRAM byte-budget fail-closed enforcement.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use bm_core::memory::{
    default_agent_subject_id, default_memory_space_id, primary_human_subject_id,
    system_governor_subject_id, RelationshipAccessConstraintV1, RelationshipDisclosureCeilingV1,
    RelationshipSourceClausesV1, RelationshipSourceControlAuthorityV1,
    RelationshipSourceControlErrorKeyV1, RelationshipSourceControlIntentActionV1,
    RelationshipSourceControlIntentV1, RelationshipSourceExpectedStateV1,
    RelationshipSourceReadRequestV1, RelationshipSourceReadSelectorV1, SubjectLifecycleState,
    SubjectSoulLifecycleActionV1, SubjectSoulLifecycleErrorKey,
    SubjectSoulLifecycleMutationRequestV1, SubjectSoulProvisionIntentV1,
    SubjectSoulTerminalActionV1,
};
use bm_core::orchestrator::PressureLevel;
use bm_core::resource::{
    RuntimeResourceObservation, RuntimeResourceProbe, RuntimeResourceUnavailableReason,
};

use crate::runtime::esp_compact::soul_lifecycle_tests::{
    build_rt, dest_auth, exact_expected, founding_charter, seed_private_records, test_esp_profile,
    two_subject_registry,
};
use crate::runtime::esp_compact::soul_lineage::soul_subject_prefix;
use crate::runtime::esp_compact::soul_ops::{
    bare_hex_sha256, NS_PG_DOC, NS_REL_SRC, NS_SOUL_CONST, NS_SOUL_INWARD, NS_SOUL_REL,
};
use crate::runtime::esp_compact::store::{CompactEspStore, CompactMutation};
use crate::runtime::esp_compact::MemoryRuntime;
use crate::{EmbeddedFileWriteCost, EmbeddedStorageIo, MemoryStoreHandle, StoreBackendConfig};

#[derive(Default)]
struct MemFlash {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl MemFlash {
    fn physical(len: usize) -> u64 {
        128 + (len as u64).div_ceil(128) * 128
    }

    fn contains_bytes(&self, needle: &[u8]) -> bool {
        self.files
            .lock()
            .unwrap()
            .values()
            .any(|v| v.windows(needle.len()).any(|w| w == needle))
    }
}

impl EmbeddedStorageIo for MemFlash {
    fn file_write_cost(&self, len: usize) -> bm_core::Result<Option<EmbeddedFileWriteCost>> {
        let used: u64 = self
            .files
            .lock()
            .unwrap()
            .values()
            .map(|v| Self::physical(v.len()))
            .sum();
        Ok(Some(EmbeddedFileWriteCost {
            available_bytes: (12 * 1024 * 1024u64).saturating_sub(used),
            max_additional_bytes: Self::physical(len),
        }))
    }

    fn ensure_dir(&self, _: &str) -> bm_core::Result<()> {
        Ok(())
    }

    fn file_exists(&self, rel_path: &str) -> bm_core::Result<bool> {
        Ok(self.files.lock().unwrap().contains_key(rel_path))
    }

    fn read_file_optional(
        &self,
        rel_path: &str,
        max_bytes: usize,
    ) -> bm_core::Result<Option<Vec<u8>>> {
        let guard = self.files.lock().unwrap();
        let Some(data) = guard.get(rel_path) else {
            return Ok(None);
        };
        if data.len() > max_bytes {
            return Err(bm_core::Error::config_code("mem_flash", "file_too_large"));
        }
        Ok(Some(data.clone()))
    }

    fn write_file_durable(&self, rel_path: &str, bytes: &[u8], _: bool) -> bm_core::Result<()> {
        self.files
            .lock()
            .unwrap()
            .insert(rel_path.to_owned(), bytes.to_vec());
        Ok(())
    }

    fn write_file_atomic(
        &self,
        staging_rel: &str,
        final_rel: &str,
        bytes: &[u8],
        _: bool,
    ) -> bm_core::Result<()> {
        let mut guard = self.files.lock().unwrap();
        guard.remove(staging_rel);
        guard.insert(final_rel.to_owned(), bytes.to_vec());
        Ok(())
    }

    fn append_file_durable(&self, rel_path: &str, bytes: &[u8], _: bool) -> bm_core::Result<()> {
        self.files
            .lock()
            .unwrap()
            .entry(rel_path.to_owned())
            .or_default()
            .extend_from_slice(bytes);
        Ok(())
    }

    fn remove_file_if_present(&self, rel_path: &str) -> bm_core::Result<()> {
        self.files.lock().unwrap().remove(rel_path);
        Ok(())
    }

    fn list_files_optional(&self, rel_dir: &str) -> bm_core::Result<Vec<String>> {
        let prefix = if rel_dir.is_empty() || rel_dir == "." {
            String::new()
        } else {
            format!("{}/", rel_dir.trim_end_matches('/'))
        };
        let mut out: Vec<String> = self
            .files
            .lock()
            .unwrap()
            .keys()
            .filter_map(|k| {
                if prefix.is_empty() {
                    Some(k.clone())
                } else {
                    k.strip_prefix(&prefix).map(ToOwned::to_owned)
                }
            })
            .collect();
        out.sort();
        Ok(out)
    }
}

struct TestFirmwareProbe;
impl RuntimeResourceProbe for TestFirmwareProbe {
    fn probe(&self, now: u64) -> bm_core::Result<RuntimeResourceObservation> {
        let mut obs = RuntimeResourceObservation::unavailable(
            now,
            RuntimeResourceUnavailableReason::ProbeNotConfigured,
        );
        obs.unavailable_reason = None;
        obs.pressure = PressureLevel::Normal;
        obs.ttl_ms = 120_000;
        obs.internal_heap_free_bytes = Some(224 * 1024);
        obs.internal_heap_minimum_free_bytes = Some(160 * 1024);
        obs.internal_heap_largest_block_bytes = Some(128 * 1024);
        obs.storage_total_bytes = Some(16 * 1024 * 1024);
        obs.storage_available_bytes = Some(12 * 1024 * 1024);
        Ok(obs)
    }
}

#[test]
fn nv13_direct_active_reseed_clears_root_and_paged_flash_btree_split_erases_cleanly() {
    let owner = "owner-flash";
    let space = default_memory_space_id(owner);
    let (reg, graph) = two_subject_registry(&space, owner);
    let gov = system_governor_subject_id(owner);
    let human_a = primary_human_subject_id(owner);
    let human_b = format!("subject:human:{owner}:guest");
    let agent_a = default_agent_subject_id("agent-alpha");
    let agent_b = default_agent_subject_id("agent-beta");

    let flash = Arc::new(MemFlash::default());
    let probe = Arc::new(TestFirmwareProbe);
    let open = || {
        let cfg = StoreBackendConfig::embedded_persistent("/esp-nv13-flash", test_esp_profile())
            .unwrap()
            .with_embedded_storage_io(flash.clone());
        MemoryStoreHandle::open_with_firmware_resource_probe(cfg, probe.clone()).unwrap()
    };

    let s1 = open();
    let rt_a = build_rt(
        s1.clone(),
        "agent-alpha",
        owner,
        &human_a,
        reg.clone(),
        graph.clone(),
        1_800_000_000,
    );
    let rt_a2p = build_rt(
        s1.clone(),
        "agent-alpha",
        owner,
        &human_b,
        reg.clone(),
        graph.clone(),
        1_800_000_000,
    );
    let rt_b = build_rt(
        s1,
        "agent-beta",
        owner,
        &human_a,
        reg.clone(),
        graph.clone(),
        1_800_000_000,
    );
    for (rt, op_id, name) in [(&rt_a, "op-fl-a", "Alpha"), (&rt_b, "op-fl-b", "Beta")] {
        rt.provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
            operation_id: op_id.into(),
            human_actor_subject_id: human_a.clone(),
            charter: Box::new(founding_charter(name)),
            source_asserted_at: Some(1_800_000_000),
        })
        .unwrap();
    }

    // Dirty gen-1 root fields, then populate 48 Alpha records across 2 FactPartitions (forcing
    // real paged-Flash B-Tree leaf splits) + 12 Beta sibling records.
    let owner_a = rt_a
        .mounted_soul_owner(crate::ops::SubjectSoulSdkOperation::Read)
        .unwrap();
    let mut st = rt_a.load_soul_const(&owner_a).unwrap().unwrap();
    st.root.autonomy_strategy = Some(Box::default());
    st.root.world_sense = Some(Box::default());
    let put_st = CompactEspStore::put_json_serialized(
        NS_SOUL_CONST,
        &MemoryRuntime::soul_const_key(&owner_a),
        &*st,
    )
    .unwrap();
    rt_a.config
        .store
        .commit_records("tx-dirty-root", vec![put_st], Vec::new())
        .unwrap();
    let mut beta_pg_keys = Vec::new();
    for i in 0..24 {
        seed_private_records(
            &rt_a,
            &rt_a.config.fact_partition,
            "soul-alpha",
            &format!("a1-{i:02}"),
        );
        seed_private_records(
            &rt_a,
            &rt_a2p.config.fact_partition,
            "soul-alpha",
            &format!("a2-{i:02}"),
        );
    }
    for i in 0..12 {
        let (pg_k, _, _) = seed_private_records(
            &rt_b,
            &rt_b.config.fact_partition,
            "soul-beta",
            &format!("b1-{i:02}"),
        );
        beta_pg_keys.push(pg_k);
    }
    assert!(flash.contains_bytes(b"secret-garden-a1-00"));
    assert!(flash.contains_bytes(b"secret-garden-b1-00"));

    // Future source_asserted_at must be rejected by Reseed provenance validation.
    let exp1 = exact_expected(&rt_a, &agent_a);
    let auth = dest_auth(
        &gov,
        &human_a,
        &agent_a,
        1,
        SubjectSoulTerminalActionV1::Reseed,
        "direct_reseed",
    );
    let future_err = rt_a
        .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: "op-fl-reseed-future".into(),
            target_subject_id: agent_a.clone(),
            expected_state: exp1.clone(),
            authority: auth.clone(),
            action: SubjectSoulLifecycleActionV1::Reseed {
                reason_code: "direct_reseed".into(),
                charter: Box::new(founding_charter("Alpha Gen2")),
                source_asserted_at: Some(1_800_000_999),
            },
        })
        .unwrap_err();
    assert_eq!(future_err.key, SubjectSoulLifecycleErrorKey::RepairRequired);

    // Direct Active -> Reseed atomically erases all 48 Alpha private records across both partitions
    // and replaces st.root wholesale (zero leaked autonomy_strategy / world_sense).
    let reseeded = rt_a
        .mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: "op-fl-reseed-ok".into(),
            target_subject_id: agent_a.clone(),
            expected_state: exp1,
            authority: auth,
            action: SubjectSoulLifecycleActionV1::Reseed {
                reason_code: "direct_reseed".into(),
                charter: Box::new(founding_charter("Alpha Gen2")),
                source_asserted_at: Some(1_800_000_000),
            },
        })
        .unwrap();
    assert_eq!(reseeded.generation, 2);
    drop((rt_a, rt_a2p, rt_b));

    // Reopen paged Flash cold and verify 0 Alpha keys, clean root, intact Beta keys/values,
    // and Pages::keys SRAM byte-budget fail-closed enforcement.
    let rt_a2 = build_rt(
        open(),
        "agent-alpha",
        owner,
        &human_a,
        reg,
        graph,
        1_800_000_000,
    );
    let post = rt_a2.load_soul_const(&owner_a).unwrap().unwrap();
    assert!(post.root.autonomy_strategy.is_none());
    assert!(post.root.world_sense.is_none());
    assert!(post.root.core_revision_ledger.is_some());
    let (pref_a, pref_b) = (
        soul_subject_prefix(&space, &agent_a),
        soul_subject_prefix(&space, &agent_b),
    );
    for (ns, exp_b) in [(NS_PG_DOC, 12), (NS_SOUL_REL, 12), (NS_SOUL_INWARD, 1)] {
        assert!(rt_a2
            .config
            .store
            .list_keys_prefix(ns, &pref_a)
            .unwrap()
            .is_empty());
        assert_eq!(
            rt_a2
                .config
                .store
                .list_keys_prefix(ns, &pref_b)
                .unwrap()
                .len(),
            exp_b
        );
    }
    for key in &beta_pg_keys {
        let raw = rt_a2
            .config
            .store
            .get_raw(NS_PG_DOC, key)
            .unwrap()
            .expect("sibling Beta private garden record must survive Flash reopen");
        assert!(std::str::from_utf8(&raw)
            .unwrap()
            .contains("secret-garden-b1-"));
    }
    let budget_err = rt_a2
        .config
        .store
        .flash_keys_with_limit(NS_PG_DOC, &pref_b, 32)
        .unwrap_err();
    assert!(
        budget_err
            .to_string()
            .contains("page_results_exceed_working_set"),
        "expected page_results_exceed_working_set, got {budget_err}"
    );
}

#[test]
fn nv13_public_rel_authority_guard_corrupt_pristine_and_stale_registry_fail_closed() {
    let owner = "owner-auth-r2";
    let space = default_memory_space_id(owner);
    let (reg, graph) = two_subject_registry(&space, owner);
    let gov = system_governor_subject_id(owner);
    let human_a = primary_human_subject_id(owner);
    let agent_a = default_agent_subject_id("agent-alpha");

    let flash = Arc::new(MemFlash::default());
    let probe = Arc::new(TestFirmwareProbe);
    let cfg = StoreBackendConfig::embedded_persistent("/esp-nv13-auth", test_esp_profile())
        .unwrap()
        .with_embedded_storage_io(flash.clone());
    let store = MemoryStoreHandle::open_with_firmware_resource_probe(cfg, probe.clone()).unwrap();
    let rt = build_rt(
        store.clone(),
        "agent-alpha",
        owner,
        &human_a,
        reg,
        graph,
        1_800_000_000,
    );
    rt.provision_subject_soul(SubjectSoulProvisionIntentV1::Founding {
        operation_id: "op-r2-seed".into(),
        human_actor_subject_id: human_a.clone(),
        charter: Box::new(founding_charter("Alpha")),
        source_asserted_at: Some(1_800_000_000),
    })
    .unwrap();

    let clauses = RelationshipSourceClausesV1 {
        disclosure_ceiling: RelationshipDisclosureCeilingV1::GovernedSummary,
        access_constraints: vec![RelationshipAccessConstraintV1::NoPrivateRaw],
        truth_commitments: vec!["verify facts".into()],
        mutual_boundary_commitments: vec!["keep secrets".into()],
        repair_commitments: vec!["escalate cleanly".into()],
    };
    let make_intent = |op_id: &str, authority: RelationshipSourceControlAuthorityV1| {
        RelationshipSourceControlIntentV1 {
            operation_id: op_id.into(),
            memory_space_id: space.clone(),
            relationship_id: "rel-alpha-human".into(),
            mounted_subject_id: agent_a.clone(),
            counterparty_subject_ids: vec![human_a.clone()],
            expected_state: RelationshipSourceExpectedStateV1::PristineAbsent,
            authority,
            action: RelationshipSourceControlIntentActionV1::Create {
                clauses: clauses.clone(),
                source_asserted_at: Some(1_800_000_000),
                evidence_digest: "c".repeat(64),
            },
        }
    };

    // 1. Public control_relationship_source MUST reject SystemGovernor & MountedAgentPersona.
    let forged_gov_digest = bare_hex_sha256(
        "relationship_source_policy_capability_v1",
        &[space.as_bytes(), agent_a.as_bytes(), gov.as_bytes()],
    );
    for (op_id, auth) in [
        (
            "op-r2-forged-gov",
            RelationshipSourceControlAuthorityV1::SystemGovernor {
                actor_subject_id: gov.clone(),
                policy_capability_digest: forged_gov_digest,
            },
        ),
        (
            "op-r2-forged-agent",
            RelationshipSourceControlAuthorityV1::MountedAgentPersona {
                actor_subject_id: agent_a.clone(),
                self_governance_capability_digest: rt.self_governance_capability_digest(),
            },
        ),
    ] {
        assert_eq!(
            rt.control_relationship_source(make_intent(op_id, auth))
                .unwrap_err()
                .key,
            RelationshipSourceControlErrorKeyV1::AuthorityDenied
        );
    }

    // 2. Corrupt NS_REL_SRC causes pristine_expected_state to fail closed with RepairRequired.
    let rel_key = format!(
        "rs:{}",
        &bare_hex_sha256(
            "rel_src",
            &[space.as_bytes(), agent_a.as_bytes(), b"rel-alpha-human"]
        )[..24]
    );
    rt.config
        .store
        .commit_records(
            "tx-r2-corrupt",
            vec![CompactMutation::PutJson {
                namespace: NS_REL_SRC.into(),
                key: rel_key,
                raw_json: b"{\"bad\":1}".to_vec(),
            }],
            Vec::new(),
        )
        .unwrap();
    assert_eq!(
        rt.relationship_source_pristine_expected_state("rel-alpha-human")
            .unwrap_err()
            .key,
        RelationshipSourceControlErrorKeyV1::RepairRequired
    );

    // 3. After compare_exchange_subject_registry revokes authority, mounted runtime returns
    //    AuthorityDenied (never RepairRequired) on soul & relationship operations.
    let exp = exact_expected(&rt, &agent_a);
    let root_before = store.subject_authority_root(&space).unwrap().unwrap();
    let mut updated_reg = root_before.registry.clone();
    let mut actor_desc = updated_reg.subject(&human_a).unwrap().clone();
    actor_desc.lifecycle_state = SubjectLifecycleState::Suspended;
    updated_reg.upsert_subject(actor_desc).unwrap();
    store
        .compare_exchange_subject_registry(&root_before, updated_reg)
        .unwrap();

    assert_eq!(
        rt.mutate_subject_soul(SubjectSoulLifecycleMutationRequestV1 {
            operation_id: "op-r2-stale-reset".into(),
            target_subject_id: agent_a.clone(),
            expected_state: exp,
            authority: dest_auth(
                &gov,
                &human_a,
                &agent_a,
                1,
                SubjectSoulTerminalActionV1::Reset,
                "stale_test",
            ),
            action: SubjectSoulLifecycleActionV1::Reset {
                reason_code: "stale_test".into(),
            },
        })
        .unwrap_err()
        .key,
        SubjectSoulLifecycleErrorKey::AuthorityDenied
    );
    assert_eq!(
        rt.relationship_source_pristine_expected_state("rel-alpha-human")
            .unwrap_err()
            .key,
        RelationshipSourceControlErrorKeyV1::AuthorityDenied
    );
    assert_eq!(
        rt.control_relationship_source(make_intent(
            "op-r2-stale-rel",
            RelationshipSourceControlAuthorityV1::HumanUser {
                actor_subject_id: human_a.clone(),
            },
        ))
        .unwrap_err()
        .key,
        RelationshipSourceControlErrorKeyV1::AuthorityDenied
    );
    assert_eq!(
        rt.read_relationship_source(RelationshipSourceReadRequestV1 {
            memory_space_id: space,
            relationship_id: "rel-alpha-human".into(),
            mounted_subject_id: agent_a,
            selector: RelationshipSourceReadSelectorV1::Current,
        })
        .unwrap_err()
        .key,
        RelationshipSourceControlErrorKeyV1::AuthorityDenied
    );
}
