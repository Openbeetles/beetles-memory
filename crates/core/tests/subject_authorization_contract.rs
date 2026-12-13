use bm_core::{
    feature_gate::ProfileId,
    memory::{authorization::*, LongTermMemoryKind, SubjectLifecycleState, SubjectRegistry},
};
use std::collections::BTreeSet;

#[path = "subject_authorization_contract/disclosure.rs"]
mod disclosure;

fn subject(id: &str) -> SubjectRef {
    SubjectRef::new("team", id, 1).unwrap()
}
fn effect(operation: Operation) -> Effect {
    Effect {
        operation,
        purpose: Purpose::Interaction,
        destination: Destination::Local,
        idle: false,
    }
}
fn rule(id: &str, operation: Operation) -> AccessRule {
    AccessRule {
        branch: Branch {
            recipient: Recipient::Instance(subject(id)),
            participation: Participation::SelfOnly,
            effect: effect(operation),
        },
        expires: Expiry::Until(500),
    }
}
fn rules(items: Vec<AccessRule>) -> RuleSet {
    RuleSet::new(items, 32).unwrap()
}
fn readers(ids: &[&str]) -> RuleSet {
    rules(ids.iter().map(|id| rule(id, Operation::Read)).collect())
}

#[test]
fn canonical_fact_slot_vector_separates_accounts_channels_and_incarnations() {
    let private = |member: SubjectRef, compartment| {
        FactSlot::private(member, compartment, LongTermMemoryKind::Fact, "远程").unwrap()
    };
    let a = subject("a");
    let first = private(a.clone(), Compartment::Personal(a.clone()));
    assert_eq!(
        first.fact_id().unwrap(),
        "ltm-38c04eee9df95d1254bba644f8bc532f59549fd1e0a647c88815de49862bd274"
    );
    let mut ids = BTreeSet::new();
    for member in [
        a.clone(),
        subject("b"),
        SubjectRef::new("team", "a", 2).unwrap(),
    ] {
        for (channel, chat) in [("a:b", "c"), ("a", "b:c"), ("api", "c")] {
            for participant in [subject("human1"), subject("human2")] {
                let slot = private(
                    member.clone(),
                    Compartment::Conversation {
                        participant,
                        channel_id: channel.into(),
                        conversation_id: chat.into(),
                    },
                );
                assert!(ids.insert(slot.fact_id().unwrap()));
            }
        }
    }
    assert!(SubjectRef::new("team", "a", 0).is_err());
    assert!(serde_json::from_str::<SubjectRef>(r#"{"space_id":"team","subject_id":"a"}"#).is_err());
    assert!(serde_json::from_str::<AccessEnvelope>(r#"{"scope":"all_subjects"}"#).is_err());
    let default = SubjectRegistry::single_agent_default("owner", "agent").unwrap();
    assert_eq!(
        default
            .active_ref(&default.default_agent().unwrap().subject_id)
            .unwrap()
            .incarnation,
        1
    );
}

#[test]
fn exact_predicates_are_a_bounded_meet_not_cartesian_projection() {
    let set = |n: usize| {
        readers(
            &["a", "b", "c"]
                .into_iter()
                .enumerate()
                .filter_map(|(i, id)| (n & (1 << i) != 0).then_some(id))
                .collect::<Vec<_>>(),
        )
    };
    let meet = |x: &RuleSet, y: &RuleSet| x.intersect(y, 8);
    for i in 1..8 {
        let x = set(i);
        assert_eq!(meet(&x, &x), Ok(x.clone()));
        for j in 1..8 {
            let y = set(j);
            assert_eq!(meet(&x, &y), meet(&y, &x));
            if i & j == 0 {
                assert_eq!(meet(&x, &y), Err(DenyReason::NoIntersection));
            } else {
                let both = meet(&x, &y).unwrap();
                assert!(x.covers(&both) && y.covers(&both));
                assert_eq!(both, set(i & j));
            }
            for k in 1..8 {
                let z = set(k);
                assert_eq!(
                    meet(&x, &y).and_then(|v| meet(&v, &z)),
                    meet(&y, &z).and_then(|v| meet(&x, &v))
                );
            }
        }
    }
    let mut future = rule("a", Operation::Read);
    future.branch.recipient = Recipient::SpaceMember;
    assert_eq!(meet(&set(1), &rules(vec![future.clone()])), Ok(set(1)));
    let named = rule("a", Operation::Read);
    assert_eq!(
        rules(vec![named.clone(), future.clone()]),
        rules(vec![future.clone()])
    );
    future.expires = Expiry::Until(400);
    let longer = rules(vec![named, future]);
    assert_eq!(longer.rules().len(), 2);
    assert_eq!(meet(&longer, &longer), Ok(longer));
    assert_eq!(
        set(3).intersect(&set(6), 1),
        Err(DenyReason::BudgetExceeded)
    );
    let local = rule("b", Operation::Read);
    let mut external = local.clone();
    external.branch.effect.destination = Destination::Provider("provider".into());
    let mut translation = external.clone();
    translation.branch.effect.purpose = Purpose::Disclosure;
    let original = rules(vec![local.clone(), translation]);
    assert_eq!(original.expiry(&external.branch), None);
    let mut delegated = local.clone();
    delegated.branch.participation = Participation::Scoped(Compartment::Account(subject("human1")));
    let mut other = delegated.clone();
    other.branch.participation = Participation::Scoped(Compartment::Account(subject("human2")));
    assert_eq!(rules(vec![delegated]).expiry(&other.branch), None);
    let audience = Audience::freeze_exclusions(
        "team",
        "approved".into(),
        &BTreeSet::from([subject("a"), subject("b"), subject("c")]),
        &BTreeSet::from([subject("a")]),
    )
    .unwrap();
    assert!(
        matches!(audience,Audience::Selected{recipients,..} if recipients==BTreeSet::from([subject("b"),subject("c")]))
    );
}

#[test]
fn all_sixteen_control_combinations_separate_automatic_effects_from_manual_work() {
    for mask in 0..16 {
        let controls = Some(LearningControls {
            learn_facts: mask & 1 != 0,
            learn_procedures: mask & 2 != 0,
            grow_persona: mask & 4 != 0,
            run_idle: mask & 8 != 0,
        });
        for (purpose, bit) in [
            (Purpose::LearnFacts, 1),
            (Purpose::LearnProcedures, 2),
            (Purpose::GrowPersona, 4),
            (Purpose::ExplicitWrite, 0),
        ] {
            for idle in [true, false] {
                let e = Effect {
                    purpose,
                    idle,
                    ..effect(Operation::Write)
                };
                assert_eq!(
                    LearningControls::check(controls, &e).is_ok(),
                    (bit == 0 || mask & bit != 0) && (!idle || mask & 8 != 0)
                );
            }
        }
        for op in [Operation::Read, Operation::Forget] {
            LearningControls::check(controls, &effect(op)).unwrap();
        }
    }
    assert!(LearningControls::check(None, &effect(Operation::GrowPersona)).is_err());
    assert!(LearningControls::check(None, &effect(Operation::RunIdle)).is_err());
}

fn source() -> SourceRef {
    SourceRef {
        version: VersionRef {
            space_id: "team".into(),
            plane_tag: "transcript".into(),
            owner_id: "o".into(),
            revision: 1,
            content_digest: "a".repeat(64),
        },
        origin_subject: subject("a"),
        locator: SourceLocator::Transcript {
            channel: "chat".into(),
            conversation: "c1".into(),
            turn: "turn".into(),
            message: None,
        },
        authority_generation: 1,
    }
}
fn binding(id: &str) -> Binding {
    Binding {
        principal: format!("principal-{id}"),
        credential_revision: 1,
        actor_ref: subject(id),
        mounted_ref: subject(id),
        participation: Participation::SelfOnly,
        delegation_ref: None,
        profile: ProfileId::DesktopMacosEmbeddedSdk,
    }
}

struct Fixture {
    stamp: ReadStamp,
    grants: RuleSet,
    controllers: BTreeSet<ControllerRef>,
    dependencies: BTreeSet<Dependency>,
}
impl Fixture {
    fn new() -> Self {
        Self {
            stamp: ReadStamp {
                store_incarnation: 1,
                space_id: "team".into(),
                authority_revision: 1,
                authority_digest: "a".repeat(64),
            },
            grants: rules(
                ["a", "b", "c", "d"]
                    .into_iter()
                    .flat_map(|id| {
                        [
                            Operation::Read,
                            Operation::Derive,
                            Operation::Write,
                            Operation::Share,
                            Operation::ApproveShare,
                            Operation::PublishShare,
                            Operation::Revoke,
                        ]
                        .map(|o| rule(id, o))
                    })
                    .collect(),
            ),
            controllers: ["a", "b"]
                .map(|id| ControllerRef {
                    subject: subject(id),
                    revision: 1,
                })
                .into_iter()
                .collect(),
            dependencies: BTreeSet::from([Dependency::Source(source())]),
        }
    }
    fn view<'a>(&'a self, b: &'a Binding) -> AuthoritySnapshot<'a> {
        AuthoritySnapshot {
            stamp: &self.stamp,
            binding: b,
            actor_state: SubjectLifecycleState::Active,
            mounted_state: SubjectLifecycleState::Active,
            effective_grants: &self.grants,
            controls: None,
            dependencies: &self.dependencies,
            controllers: &self.controllers,
            now: Some(10),
            limits: Limits {
                branches: 32,
                dependencies: 8,
            },
        }
    }
    fn request(&self, id: &str, operation: Operation) -> RequestContext {
        RequestContext {
            binding: binding(id),
            effect: effect(operation),
            stamp: self.stamp.clone(),
        }
    }
    fn private(&self) -> AccessEnvelope {
        AccessEnvelope {
            space_id: "team".into(),
            partition: Partition::Private {
                subject: subject("a"),
                compartment: Compartment::Personal(subject("a")),
            },
            audience: Audience::Private(subject("a")),
            rules: rules(
                [Operation::Read, Operation::Share, Operation::Derive]
                    .map(|op| rule("a", op))
                    .into(),
            ),
            controllers: self.controllers.clone(),
            dependencies: self.dependencies.clone(),
            restrictions: BTreeSet::new(),
        }
    }
    fn proposal(&self) -> ShareProposal {
        ShareProposal {
            stream_id: "stream".into(),
            operation_id: "op".into(),
            expected_stamp: self.stamp.clone(),
            expires: Expiry::Until(500),
            reason: "explicit".into(),
            output: VersionRef {
                space_id: "team".into(),
                plane_tag: "fact".into(),
                revision: 1,
                owner_id: "team".into(),
                content_digest: "b".repeat(64),
            },
            target: AccessEnvelope {
                space_id: "team".into(),
                partition: Partition::Selected {
                    sharing_domain_id: "domain".into(),
                },
                audience: Audience::Selected {
                    grant_id: "grant".into(),
                    recipients: BTreeSet::from([subject("b"), subject("c")]),
                },
                rules: readers(&["b", "c"]),
                controllers: BTreeSet::new(),
                dependencies: BTreeSet::new(),
                restrictions: BTreeSet::new(),
            },
        }
    }
}

#[test]
fn ordinary_derivation_never_widens_and_rechecks_every_dependency() {
    let mut fixture = Fixture::new();
    let a = binding("a");
    let mut original = fixture.private();
    original.restrictions.insert(Restriction::NoExternal);
    let source = source();
    let inputs = [SourceInput {
        source: &source,
        envelope: &original,
    }];
    let view = fixture.view(&a);
    let derive = fixture.request("a", Operation::Derive);
    assert_eq!(
        view.derive(&derive, &[], original.clone()),
        Err(DenyReason::MissingDependency)
    );
    assert!(view
        .derive(&derive, &inputs, fixture.proposal().target)
        .is_err());
    let mut target = original.clone();
    target.controllers.clear();
    target.restrictions.clear();
    target.dependencies.clear();
    let mut read_only = Fixture::new();
    read_only.grants = original.rules.clone();
    assert_eq!(
        read_only.view(&a).derive(&derive, &inputs, target.clone()),
        Err(DenyReason::TargetDenied)
    );
    let result = view.derive(&derive, &inputs, target).unwrap();
    assert_eq!(result, original);
    let mut read = fixture.request("a", Operation::Read);
    assert!(view.consume(&read, &result).is_ok());
    read.binding.credential_revision += 1;
    assert_eq!(
        view.consume(&read, &result),
        Err(DenyReason::StaleAuthority)
    );
    let mut new_source = source.clone();
    new_source.authority_generation += 1;
    fixture.dependencies = BTreeSet::from([Dependency::Source(new_source)]);
    assert_eq!(
        fixture
            .view(&a)
            .consume(&fixture.request("a", Operation::Read), &result),
        Err(DenyReason::Revoked)
    );
}

#[test]
fn exact_approval_output_generation_restriction_and_revocation() {
    let mut fixture = Fixture::new();
    let a = binding("a");
    let b = binding("b");
    let private = fixture.private();
    let source = source();
    let inputs = [SourceInput {
        source: &source,
        envelope: &private,
    }];
    let proposal = fixture.proposal();
    let output = proposal.output.clone();
    let mut publication = Publication::propose(
        &fixture.view(&a),
        &fixture.request("a", Operation::Share),
        proposal,
        &inputs,
    )
    .unwrap();
    let digest = publication.digest().to_string();
    let publish = fixture.request("a", Operation::PublishShare);
    let av = fixture.view(&a);
    let bv = fixture.view(&b);
    assert!(publication
        .vote(
            &av,
            &fixture.request("a", Operation::ApproveShare),
            "wrong",
            true
        )
        .is_err());
    publication
        .vote(
            &av,
            &fixture.request("a", Operation::ApproveShare),
            &digest,
            true,
        )
        .unwrap();
    assert_eq!(
        publication.publish(&av, &publish, &digest, &output, &[]),
        Err(DenyReason::ApprovalRequired)
    );
    publication
        .vote(
            &bv,
            &fixture.request("b", Operation::ApproveShare),
            &digest,
            true,
        )
        .unwrap();
    let mut changed = output.clone();
    changed.content_digest = "c".repeat(64);
    assert_eq!(
        publication.publish(&av, &publish, &digest, &changed, &[]),
        Err(DenyReason::StaleAuthority)
    );
    let published = publication
        .publish(
            &av,
            &publish,
            &digest,
            &output,
            &[fixture.view(&a), fixture.view(&b)],
        )
        .unwrap()
        .clone();
    fixture.dependencies.insert(Dependency::Grant {
        id: "grant".into(),
        generation: 1,
    });
    let read = fixture.request("b", Operation::Read);
    fixture.view(&b).consume(&read, &published).unwrap();
    assert!(fixture
        .view(&a)
        .consume(&fixture.request("a", Operation::Read), &published)
        .is_err());
    let revoke = fixture.request("a", Operation::Revoke);
    assert!(publication
        .restrict(&fixture.view(&a), &revoke, Some(readers(&["a", "b"])))
        .is_err());
    publication
        .restrict(&fixture.view(&a), &revoke, Some(readers(&["b"])))
        .unwrap();
    assert_eq!(publication.generation(), 2);
    fixture.dependencies.remove(&Dependency::Grant {
        id: "grant".into(),
        generation: 1,
    });
    fixture.dependencies.insert(Dependency::Grant {
        id: "grant".into(),
        generation: 2,
    });
    assert_eq!(
        fixture.view(&b).consume(&read, &published),
        Err(DenyReason::Revoked)
    );
    fixture
        .view(&b)
        .consume(&read, publication.published().unwrap())
        .unwrap();
    let mut untrusted = fixture.view(&b);
    untrusted.now = None;
    assert_eq!(
        untrusted.consume(&read, publication.published().unwrap()),
        Err(DenyReason::ClockUnavailable)
    );
    publication
        .restrict(&fixture.view(&a), &revoke, None)
        .unwrap();
    assert_eq!(publication.state(), PublicationState::Revoked);
    assert!(publication.published().is_err());
}

#[test]
fn explicit_space_publication_can_include_future_members_but_never_private_material() {
    let mut fixture = Fixture::new();
    let a = binding("a");
    let b = binding("b");
    let d = binding("d");
    let mut private = fixture.private();
    let source = source();
    let mut proposal = fixture.proposal();
    proposal.target.partition = Partition::Space {
        space_id: "team".into(),
    };
    proposal.target.audience = Audience::Space {
        publication_id: "public".into(),
    };
    let mut branch = rule("a", Operation::Read);
    branch.branch.recipient = Recipient::SpaceMember;
    proposal.target.rules = rules(vec![branch]);
    let propose = |private: &AccessEnvelope| {
        Publication::propose(
            &fixture.view(&a),
            &fixture.request("a", Operation::Share),
            proposal.clone(),
            &[SourceInput {
                source: &source,
                envelope: private,
            }],
        )
    };
    private.restrictions.insert(Restriction::PrivateGarden);
    assert!(propose(&private).is_err());
    private.restrictions.clear();
    let mut publication = propose(&private).unwrap();
    let digest = publication.digest().to_string();
    for (id, binding) in [("a", &a), ("b", &b)] {
        publication
            .vote(
                &fixture.view(binding),
                &fixture.request(id, Operation::ApproveShare),
                &digest,
                true,
            )
            .unwrap();
    }
    let target = publication
        .publish(
            &fixture.view(&a),
            &fixture.request("a", Operation::PublishShare),
            &digest,
            &proposal.output,
            &[fixture.view(&a), fixture.view(&b)],
        )
        .unwrap()
        .clone();
    fixture.dependencies.insert(Dependency::Grant {
        id: "public".into(),
        generation: 1,
    });
    fixture
        .view(&d)
        .consume(&fixture.request("d", Operation::Read), &target)
        .unwrap();
    let mut inactive = fixture.view(&d);
    inactive.mounted_state = SubjectLifecycleState::Retired;
    assert_eq!(
        inactive.consume(&fixture.request("d", Operation::Read), &target),
        Err(DenyReason::Revoked)
    );
    publication.expire(Some(500)).unwrap();
    assert_eq!(publication.state(), PublicationState::Expired);
}

#[test]
fn shared_evidence_can_support_private_output_only_inside_the_same_partition() {
    use bm_core::memory::{MemorySubjectVisibilityPolicy as Policy, SubjectScopedRuntime};
    let registry = SubjectRegistry::single_agent_default("owner", "a").unwrap();
    let mut runtime = SubjectScopedRuntime::single_agent_default("owner", "a", None).unwrap();
    let a = Policy::private_for(&registry, &runtime).unwrap();
    let selected = Policy::OnlySubjects(vec![runtime.mounted_subject_id.clone()]);
    let excluded = Policy::HiddenFromSubjects(vec![runtime.mounted_subject_id.clone()]);
    for shared in [Policy::AllSubjects, selected] {
        assert_eq!(a.intersection(&shared), Some(a.clone()));
        assert_eq!(shared.intersection(&a), Some(a.clone()));
        assert!(!a.is_narrowing_of(&shared));
        assert!(!shared.is_narrowing_of(&a));
    }
    assert_eq!(a.intersection(&excluded), None);
    runtime.actor_subject_id = registry.primary_human_user().unwrap().subject_id.clone();
    let other = Policy::private_for(&registry, &runtime).unwrap();
    assert_eq!(a.intersection(&other), None);
}
