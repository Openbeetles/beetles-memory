use super::*;
use bm_sdk::{DeferredDestination as Destination, DeferredEffect, DeferredSourceProof as Proof};

fn effect() -> DeferredEffect<'static> {
    DeferredEffect {
        operation_id: "test-operation-1",
        destination: &Destination::Local,
        payload_digest: [42; 32],
        not_before: DUE + 10,
        expires_at: NEXT,
    }
}

#[derive(Default)]
struct Schedule {
    bytes: Mutex<Vec<u8>>,
    calls: AtomicUsize,
    network: AtomicUsize,
    scenario: &'static str,
    doc: Option<MemoryEvidenceDocumentView>,
    recipient: Option<Destination>,
}

impl SubjectCognition for Schedule {
    fn authorize(&self, _: &SubjectCognitionScope<'_>, boundary: Boundary<'_>) -> Result<()> {
        if let Boundary::Network { tools, url, .. } = boundary {
            assert!(tools.is_empty());
            assert_eq!(url, "https://example.invalid/public");
            self.network.fetch_add(1, Ordering::SeqCst);
            if self.scenario == "network" {
                return Err(Error::config("test", "network refused"));
            }
        }
        Ok(())
    }
    fn authorize_deferred(
        &self,
        _: &SubjectCognitionScope<'_>,
        call: &ToolCall,
        e: &DeferredEffect<'_>,
    ) -> Result<()> {
        if call.name != "prepare"
            || call.input != "{}"
            || e.operation_id != effect().operation_id
            || e.destination != self.recipient.as_ref().unwrap_or(effect().destination)
            || e.payload_digest != effect().payload_digest
            || self.scenario == "policy"
        {
            return Err(Error::config("test", "unapproved operation"));
        }
        Ok(())
    }
    fn run(&self, turn: &mut SubjectCognitionTurn<'_>) -> Result<()> {
        let request = |name: &str| ToolSpec {
            name: name.to_owned(),
            description: "test".into(),
            parameters_json: r#"{"type":"object","additionalProperties":false}"#.into(),
        };
        if let Some(d) = &self.doc {
            assert_eq!(turn.chat(&[request("read")])?, Step::Tool);
            turn.with_tool(|_, guard| {
                if self.scenario == "temporary" {
                    return Ok(SubjectToolResult::Ephemeral("unverifiable".into()));
                }
                Ok(SubjectToolResult::Evidence(guard.evidence_document(
                    DOC,
                    d.owner_revision,
                    d.source_revision,
                    &d.content_digest,
                )?))
            })?;
        }
        assert_eq!(turn.chat(&[request("prepare")])?, Step::Tool);
        turn.with_tool(|_, guard| {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let net = guard.check_network("https://example.invalid/public");
            if self.scenario == "network" {
                assert!(net.is_err());
            } else {
                net?;
            }
            let mut e = DeferredEffect {
                destination: self.recipient.as_ref().unwrap_or(effect().destination),
                ..effect()
            };
            if self.scenario == "invalid-window" {
                e.expires_at = e.not_before;
            }
            let proof = guard.attest_deferred(&e);
            if matches!(
                self.scenario,
                "policy" | "network" | "temporary" | "invalid-window"
            ) {
                assert!(proof.is_err());
                assert!(guard.check().is_err());
            } else {
                *self.bytes.lock().unwrap() = proof?.as_bytes().to_vec();
                if self.scenario == "twice" {
                    assert!(guard.attest_deferred(&e).is_err());
                }
                if self.scenario == "lost" {
                    return Err(Error::config("test", "lost after preparation"));
                }
            }
            Ok(SubjectToolResult::Control("prepared".into()))
        })?;
        assert_eq!(turn.chat(&[])?, Step::Finished);
        Ok(())
    }
}

fn attempt(f: &Fixture, scenario: &'static str, release: bool) -> (Result<()>, Vec<u8>, u64) {
    let doc = upsert(&f.mount(DUE), 1, 82);
    let rev = doc.owner_revision;
    let driver = Arc::new(Schedule {
        doc: Some(doc),
        scenario,
        ..Default::default()
    });
    let reader = Arc::new(Reader {
        answer: release.then_some(r#"{"review":{"action":"release"}}"#),
        ..Default::default()
    });
    let rt = build(f, DUE, reader, None)
        .subject_cognition(driver.clone())
        .build()
        .unwrap();
    let result = run(&rt);
    assert_eq!(driver.calls.load(Ordering::SeqCst), 1);
    assert_eq!(driver.network.load(Ordering::SeqCst), 1);
    let raw = driver.bytes.lock().unwrap().clone();
    (result, raw, rev)
}

#[test]
fn proof_reopens_after_revision_or_release_and_binds_exact_effect() {
    for release in [false, true] {
        let f = seed(Some(INITIAL));
        let (result, bytes, _) = attempt(&f, "ok", release);
        result.unwrap();
        assert!(!bytes.windows(DOC.len()).any(|w| w == DOC.as_bytes()));
        let proof = Proof::from_bytes(&bytes).unwrap();
        for time in [0, DUE + 9, NEXT] {
            assert!(f
                .mount(time)
                .check_deferred_sources(&effect(), &proof)
                .is_err());
        }
        let rt = f.mount(DUE + 10);
        rt.check_deferred_sources(&effect(), &proof).unwrap();
        let changed = Destination::Tool("other".into());
        for e in [
            DeferredEffect {
                operation_id: "other",
                ..effect()
            },
            DeferredEffect {
                payload_digest: [2; 32],
                ..effect()
            },
            DeferredEffect {
                destination: &changed,
                ..effect()
            },
            DeferredEffect {
                not_before: DUE + 9,
                ..effect()
            },
            DeferredEffect {
                expires_at: NEXT + 1,
                ..effect()
            },
        ] {
            assert!(rt.check_deferred_sources(&e, &proof).is_err());
        }
        let mut changed = bytes;
        changed[20] ^= 1;
        assert!(rt
            .check_deferred_sources(&effect(), &Proof::from_bytes(&changed).unwrap())
            .is_err());
        drop(rt);
        let other = f.scoped(
            DUE + 10,
            "another-chat",
            &bm_sdk::default_agent_subject_id("idle-agent"),
        );
        assert!(other.check_deferred_sources(&effect(), &proof).is_err());
    }
}

#[test]
fn source_checks_outlive_focus_but_never_outlive_withdrawal_or_reset() {
    for case in ["delete", "revise", "mask", "reset"] {
        let f = seed(Some(INITIAL));
        let (result, bytes, rev) = attempt(&f, "ok", true);
        result.unwrap();
        let proof = Proof::from_bytes(&bytes).unwrap();
        let rt = f.mount(DUE + 11);
        rt.check_deferred_sources(&effect(), &proof).unwrap();
        match case {
            "delete" => delete(&rt, rev),
            "revise" => {
                upsert(&rt, 2, 32);
            }
            "mask" => super::super::super::standard_idle::future::withdraw(&rt),
            _ => super::super::super::standard_idle::future::reset(&rt),
        }
        drop(rt);
        assert!(
            f.mount(DUE + 12)
                .check_deferred_sources(&effect(), &proof)
                .is_err(),
            "{case}"
        );
    }
}

#[test]
fn refusals_stick_and_preparation_alone_cannot_indicate_success() {
    for scenario in [
        "network",
        "policy",
        "temporary",
        "invalid-window",
        "twice",
        "lost",
    ] {
        let f = seed(Some(INITIAL));
        let (result, bytes, _) = attempt(&f, scenario, false);
        assert!(result.is_err(), "{scenario}");
        assert_eq!(
            !bytes.is_empty(),
            matches!(scenario, "twice" | "lost"),
            "{scenario}"
        );
    }
}

#[test]
fn exact_conversation_and_current_incarnation_are_required_after_reopen() {
    let f = seed(Some(INITIAL));
    let rt = f.mount(DUE);
    let id = rt.subject_registry().active_ref(rt.subject_id()).unwrap();
    let destination = Destination::Conversation {
        channel_id: "local".into(),
        conversation_id: "idle-contract".into(),
        receiver: id.clone(),
    };
    let driver = Arc::new(Schedule {
        recipient: Some(destination.clone()),
        ..Default::default()
    });
    drop(rt);
    let model = Arc::new(Reader {
        answer: Some("{}"),
        ..Default::default()
    });
    let rt = build(&f, DUE, model, None)
        .subject_cognition(driver.clone())
        .build()
        .unwrap();
    run(&rt).unwrap();
    let proof = Proof::from_bytes(&driver.bytes.lock().unwrap()).unwrap();
    drop(rt);
    let e = DeferredEffect {
        destination: &destination,
        ..effect()
    };
    let rt = f.mount(DUE + 12);
    rt.check_deferred_sources(&e, &proof).unwrap();
    let other = rt.subject_registry().active_ref("sibling").unwrap();
    let changed = Destination::Conversation {
        channel_id: "local".into(),
        conversation_id: "idle-contract".into(),
        receiver: other,
    };
    assert!(rt
        .check_deferred_sources(
            &DeferredEffect {
                destination: &changed,
                ..effect()
            },
            &proof
        )
        .is_err());
    assert!(f
        .scoped(DUE + 12, "idle-contract", "sibling")
        .check_deferred_sources(&e, &proof)
        .is_err());
    let relationship = bm_core::memory::RelationshipScope {
        relationship_id: "relation:unrelated".into(),
        channel: "local".into(),
        conversation_id: Some("idle-contract".into()),
    };
    let other = build(&f, DUE + 12, Arc::new(Reader::default()), None)
        .scoped_runtime(
            bm_sdk::SubjectScopedRuntime::single_agent_default(
                "idle-owner",
                "idle-agent",
                Some(relationship),
            )
            .unwrap(),
        )
        .build()
        .unwrap();
    assert!(other.check_deferred_sources(&e, &proof).is_err());
    drop(other);
    upsert(&rt, 1, 47);
    rt.check_deferred_sources(&e, &proof).unwrap();
    let store = f.store();
    let root = store
        .subject_authority_root(rt.memory_space_id())
        .unwrap()
        .unwrap();
    let original = root.registry.subject(rt.subject_id()).unwrap().clone();
    let mut retired = original.clone();
    retired.lifecycle_state = bm_sdk::SubjectLifecycleState::Retired;
    let mut registry = root.registry.clone();
    registry.upsert_subject(retired).unwrap();
    let root = store
        .compare_exchange_subject_registry(&root, registry)
        .unwrap();
    assert!(rt.check_deferred_sources(&e, &proof).is_err());
    let mut registry = root.registry.clone();
    let fresh = registry.recreate_subject(&id, original).unwrap();
    store
        .compare_exchange_subject_registry(&root, registry)
        .unwrap();
    drop(rt);
    drop(store);
    let new = f.mount(DUE + 13);
    assert_eq!(
        new.subject_registry().active_ref(new.subject_id()).unwrap(),
        fresh
    );
    assert!(new.check_deferred_sources(&e, &proof).is_err());
}

#[test]
fn transcript_lineage_proof_passes_and_fails_closed_on_delete_raw_or_tamper() {
    // 1. Positive case + DeleteRaw negative case: a Store v33 turn producing a Soul revision
    //    with `kind = transcript` source_lineage passes attest_deferred and check_deferred_sources,
    //    and fails closed as soon as the source turn is raw-deleted.
    {
        let f = seed(Some(INITIAL));
        let (result, bytes, _) = attempt(&f, "ok", true);
        result.unwrap();
        let proof = Proof::from_bytes(&bytes).unwrap();
        let rt = f.mount(DUE + 11);
        rt.check_deferred_sources(&effect(), &proof).unwrap();
        super::super::super::standard_idle::future::delete_raw(&rt);
        drop(rt);
        assert!(f
            .mount(DUE + 12)
            .check_deferred_sources(&effect(), &proof)
            .is_err());
    }

    // 2. Direct SQLite tamper and row deletion on `conversation_transcript_turn` fail closed.
    #[cfg(feature = "sqlite-store")]
    for mode in ["tamper_digest", "delete_row"] {
        let f = seed(Some(INITIAL));
        let (result, bytes, _) = attempt(&f, "ok", true);
        result.unwrap();
        let proof = Proof::from_bytes(&bytes).unwrap();
        let rt = f.mount(DUE + 11);
        rt.check_deferred_sources(&effect(), &proof).unwrap();
        let turn_id = format!("{}-turn-2", rt.subject_id());
        drop(rt);

        let conn = rusqlite::Connection::open(f.sqlite_path()).unwrap();
        let affected = match mode {
            "tamper_digest" => conn
                .execute(
                    "UPDATE bm_kv_rows \
                     SET value_json = json_set(value_json, '$.canonical_turn_digest', ?1) \
                     WHERE rowid IN ( \
                         SELECT rowid FROM bm_kv \
                         WHERE namespace = 'conversation_transcript_turn' \
                           AND json_extract(value_json, '$.turn_id') = ?2 \
                     )",
                    rusqlite::params!["0".repeat(64), turn_id],
                )
                .unwrap(),
            "delete_row" => conn
                .execute(
                    "DELETE FROM bm_kv_rows \
                     WHERE rowid IN ( \
                         SELECT rowid FROM bm_kv \
                         WHERE namespace = 'conversation_transcript_turn' \
                           AND json_extract(value_json, '$.turn_id') = ?1 \
                     )",
                    rusqlite::params![turn_id],
                )
                .unwrap(),
            _ => unreachable!(),
        };
        assert_eq!(affected, 1, "expected exactly 1 turn header row for {mode}");
        drop(conn);

        assert!(
            f.mount(DUE + 12)
                .check_deferred_sources(&effect(), &proof)
                .is_err(),
            "{mode} must fail closed"
        );
    }
}

#[test]
fn new_incarnation_deferred_proof_reopens_and_expires_on_its_own_withdrawal() {
    let f = seed(Some("retired focus"));
    let (old, bytes, _) = attempt(&f, "ok", true);
    old.unwrap();
    let retired_proof = Proof::from_bytes(&bytes).unwrap();
    super::super::super::standard_idle::future::recreate_and_seed(&f, INITIAL);
    let (result, bytes, rev) = attempt(&f, "ok", true);
    result.unwrap();
    let proof = Proof::from_bytes(&bytes).unwrap();
    let rt = f.mount(DUE + 10);
    assert!(rt
        .check_deferred_sources(&effect(), &retired_proof)
        .is_err());
    rt.check_deferred_sources(&effect(), &proof).unwrap();
    delete(&rt, rev);
    assert!(rt.check_deferred_sources(&effect(), &proof).is_err());
}
