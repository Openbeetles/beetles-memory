use super::*;
use bm_core::compact_runtime::CompactBTreeExt;
use bm_core::memory::SubjectLifecycleState::Active;

const LIMITS: Limits = Limits {
    branches: MAX_TARGETS,
    dependencies: MAX_SOURCES + 1,
};
fn effect(operation: Operation) -> Effect {
    Effect {
        operation,
        purpose: Purpose::Interaction,
        destination: Destination::Local,
        idle: false,
    }
}
impl ShareRecipient {
    fn compartment(&self) -> Result<Compartment> {
        Ok(Compartment::Conversation {
            participant: self.human.clone(),
            channel_id: self.channel.clone(),
            conversation_id: digest(&(&self.chat, &self.conversation))?,
        })
    }
    fn rule(&self, op: Operation, expires: Expiry) -> Result<AccessRule> {
        Ok(AccessRule {
            branch: Branch {
                recipient: Recipient::Instance(self.agent.clone()),
                participation: Participation::Scoped(self.compartment()?),
                effect: effect(op),
            },
            expires,
        })
    }
    #[inline(never)]
    fn request(&self, intent: &Intent, op: Operation) -> Result<Box<RequestContext>> {
        Ok(Box::new(RequestContext {
            stamp: intent.stamp.clone(),
            effect: effect(op),
            binding: Binding {
                principal: self.human.subject_id.clone(),
                credential_revision: intent.stamp.authority_revision,
                actor_ref: self.human.clone(),
                mounted_ref: self.agent.clone(),
                participation: Participation::Scoped(self.compartment()?),
                delegation_ref: Some(digest(&(self, &intent.stamp))?),
                profile: intent.profile,
            },
        }))
    }
}
fn rules(rules: Vec<AccessRule>) -> Result<RuleSet> {
    decide(RuleSet::new(rules, LIMITS.branches))
}
impl Intent {
    fn targets(&self, set: &BTreeSet<ShareRecipient>) -> Result<RuleSet> {
        check(!set.is_empty() && set.is_subset(&self.targets))?;
        rules(
            set.iter()
                .map(|r| r.rule(Operation::Read, Expiry::Until(self.expires)))
                .collect::<Result<_>>()?,
        )
    }
}
impl Source {
    fn source(&self, stamp: &ReadStamp, t: &TranscriptTurnRecord) -> Result<SourceRef> {
        self.body(t)?;
        check(digest(t)? == self.source_digest)?;
        Ok(SourceRef {
            version: VersionRef {
                space_id: stamp.space_id.clone(),
                plane_tag: "conversation_transcript".into(),
                owner_id: digest(&(&self.key, &self.sender, &self.turn_id))?,
                revision: self.sequence,
                content_digest: self.source_digest.clone(),
            },
            origin_subject: self.sender.agent.clone(),
            authority_generation: stamp.authority_revision,
            locator: SourceLocator::Transcript {
                channel: self.key.channel_id.clone(),
                conversation: self.key.conversation_id.clone(),
                turn: self.turn_id.clone(),
                message: Some(t.input_messages[0].message_id.clone()),
            },
        })
    }
}
impl Journal {
    #[inline(never)]
    pub(super) fn replay(
        &self,
        turns: &[Box<TranscriptTurnRecord>],
        now: u64,
        reader: Option<&ShareRecipient>,
    ) -> Result<Box<Publication>> {
        let i = &self.intent;
        let id = i.id()?;
        let expires = Expiry::Until(i.expires);
        let state = Self::prepare_replay_state_boxed(i, turns, &id, expires)?;
        let proposal = Self::build_share_proposal_boxed(i, &state, &id, expires)?;
        let mut p = Self::propose_replay_publication_boxed(i, &state, proposal, now)?;
        Self::apply_replay_actions(i, &self.actions, &state, &id, now, &mut p)?;
        if let Some(reader) = reader {
            Self::verify_replay_reader(i, &state, &id, expires, now, reader, &p)?;
        }
        Ok(p)
    }

    #[inline(never)]
    fn prepare_replay_state_boxed(
        i: &Intent,
        turns: &[Box<TranscriptTurnRecord>],
        id: &str,
        expires: Expiry,
    ) -> Result<Box<ReplayState>> {
        let text = i.output(turns)?;
        let mut deps = BTreeSet::new();
        let mut controllers = BTreeSet::new();
        let mut records = Vec::new();
        let mut requests = Vec::new();
        for (input, t) in i.sources.iter().zip(turns) {
            let src = input.source(&i.stamp, t)?;
            let sender = &input.sender;
            let controller = ControllerRef {
                subject: sender.human.clone(),
                revision: i.stamp.authority_revision,
            };
            controllers.insert(controller.clone());
            let dep = Dependency::Source(src.clone());
            check(deps.insert(dep.clone()))?;
            let grants = rules(
                [
                    Operation::Share,
                    Operation::ApproveShare,
                    Operation::PublishShare,
                    Operation::Revoke,
                    Operation::Read,
                ]
                .into_iter()
                .map(|op| sender.rule(op, expires))
                .collect::<Result<_>>()?,
            )?;
            requests.push(*sender.request(i, Operation::Share)?);
            records.push((
                src,
                AccessEnvelope {
                    space_id: i.stamp.space_id.clone(),
                    partition: Partition::Private {
                        subject: sender.agent.clone(),
                        compartment: sender.compartment()?,
                    },
                    audience: Audience::Private(sender.agent.clone()),
                    rules: grants,
                    controllers: [controller].into_iter().collect_btree_set(),
                    dependencies: [dep].into_iter().collect_btree_set(),
                    restrictions: [
                        Restriction::NoExternal,
                        Restriction::NoExport,
                        Restriction::NoDerivation,
                    ]
                    .into_iter()
                    .collect_btree_set(),
                },
            ));
        }
        let output = VersionRef {
            space_id: i.stamp.space_id.clone(),
            plane_tag: if i.fact.is_some() {
                "approved_local_fact"
            } else {
                "approved_message"
            }
            .into(),
            owner_id: id.to_owned(),
            revision: 1,
            content_digest: digest(&text)?,
        };
        Ok(Box::new(ReplayState {
            deps,
            controllers,
            records,
            requests,
            output,
        }))
    }

    #[inline(never)]
    fn build_share_proposal_boxed(
        i: &Intent,
        state: &ReplayState,
        id: &str,
        expires: Expiry,
    ) -> Result<Box<ShareProposal>> {
        let target = AccessEnvelope {
            space_id: i.stamp.space_id.clone(),
            partition: Partition::Selected {
                sharing_domain_id: id.to_owned(),
            },
            audience: Audience::Selected {
                grant_id: id.to_owned(),
                recipients: i
                    .targets
                    .iter()
                    .map(|r| r.agent.clone())
                    .collect_btree_set(),
            },
            rules: i.targets(&i.targets)?,
            controllers: Default::default(),
            dependencies: Default::default(),
            restrictions: Default::default(),
        };
        Ok(Box::new(ShareProposal {
            stream_id: id.to_owned(),
            output: state.output.clone(),
            target,
            expires,
            reason: i.reason.clone(),
            operation_id: i.operation.clone(),
            expected_stamp: i.stamp.clone(),
        }))
    }

    #[inline(never)]
    fn propose_replay_publication_boxed(
        i: &Intent,
        state: &ReplayState,
        proposal: Box<ShareProposal>,
        now: u64,
    ) -> Result<Box<Publication>> {
        let inputs: Vec<_> = state
            .records
            .iter()
            .map(|(source, envelope)| SourceInput { source, envelope })
            .collect();
        let views: Vec<_> = (0..inputs.len())
            .map(|index| state.view_at(i, index, now))
            .collect();
        Ok(Box::new(decide(Publication::propose_joint(
            &views,
            &state.requests,
            *proposal,
            &inputs,
        ))?))
    }

    #[inline(never)]
    fn apply_replay_actions(
        i: &Intent,
        actions: &[(usize, ShareAction)],
        state: &ReplayState,
        id: &str,
        now: u64,
        p: &mut Publication,
    ) -> Result<()> {
        let expected = p.digest().to_owned();
        let mut approved = std::collections::BTreeMap::new();
        for &(index, ref action) in actions {
            let sender = &i.sources.get(index).ok_or_else(denied)?.sender;
            match action {
                ShareAction::Approve | ShareAction::Reject => {
                    let is_approve = *action == ShareAction::Approve;
                    if is_approve {
                        check(approved.insert(&sender.human, index).is_none())?;
                    }
                    Self::apply_replay_vote(
                        i, sender, state, index, now, &expected, is_approve, p,
                    )?;
                }
                ShareAction::Publish => {
                    Self::apply_replay_publish(
                        i, sender, state, index, now, &expected, &approved, p,
                    )?;
                }
                ShareAction::Restrict(set) => {
                    Self::apply_replay_restrict(i, sender, state, index, id, now, Some(set), p)?;
                }
                ShareAction::Revoke => {
                    Self::apply_replay_restrict(i, sender, state, index, id, now, None, p)?;
                }
            }
        }
        Ok(())
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn apply_replay_vote(
        i: &Intent,
        sender: &ShareRecipient,
        state: &ReplayState,
        index: usize,
        now: u64,
        expected: &str,
        is_approve: bool,
        p: &mut Publication,
    ) -> Result<()> {
        let view = state.view_at(i, index, now);
        decide(p.vote(
            &view,
            &*sender.request(i, Operation::ApproveShare)?,
            expected,
            is_approve,
        ))
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn apply_replay_publish(
        i: &Intent,
        sender: &ShareRecipient,
        state: &ReplayState,
        index: usize,
        now: u64,
        expected: &str,
        approved: &std::collections::BTreeMap<&SubjectRef, usize>,
        p: &mut Publication,
    ) -> Result<()> {
        let view = state.view_at(i, index, now);
        let approvers: Vec<_> = approved
            .values()
            .copied()
            .map(|idx| state.view_at(i, idx, now))
            .collect();
        decide(p.publish(
            &view,
            &*sender.request(i, Operation::PublishShare)?,
            expected,
            &state.output,
            &approvers,
        ))?;
        Ok(())
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn apply_replay_restrict(
        i: &Intent,
        sender: &ShareRecipient,
        state: &ReplayState,
        index: usize,
        id: &str,
        now: u64,
        restrict_to: Option<&BTreeSet<ShareRecipient>>,
        p: &mut Publication,
    ) -> Result<()> {
        let view = state.view_at(i, index, now);
        let next = match restrict_to {
            Some(set) => Some(i.targets(set)?),
            None => None,
        };
        let mut live = state.deps.clone();
        live.insert(Dependency::Grant {
            id: id.to_owned(),
            generation: p.generation(),
        });
        decide(p.restrict(
            &AuthoritySnapshot {
                dependencies: &live,
                ..view
            },
            &*sender.request(i, Operation::Revoke)?,
            next,
        ))
    }

    #[inline(never)]
    fn verify_replay_reader(
        i: &Intent,
        state: &ReplayState,
        id: &str,
        expires: Expiry,
        now: u64,
        reader: &ShareRecipient,
        p: &Publication,
    ) -> Result<()> {
        let published = decide(p.published())?;
        let request = reader.request(i, Operation::Read)?;
        let mut live = state.deps.clone();
        live.insert(Dependency::Grant {
            id: id.to_owned(),
            generation: p.generation(),
        });
        let current = rules(vec![reader.rule(Operation::Read, expires)?])?;
        decide(
            AuthoritySnapshot {
                binding: &request.binding,
                dependencies: &live,
                effective_grants: &current,
                ..state.view_at(i, 0, now)
            }
            .consume(&request, published),
        )?;
        Ok(())
    }
}

struct ReplayState {
    deps: BTreeSet<Dependency>,
    controllers: BTreeSet<ControllerRef>,
    records: Vec<(SourceRef, AccessEnvelope)>,
    requests: Vec<RequestContext>,
    output: VersionRef,
}

impl ReplayState {
    fn view_at<'a>(&'a self, i: &'a Intent, index: usize, now: u64) -> AuthoritySnapshot<'a> {
        AuthoritySnapshot {
            stamp: &i.stamp,
            binding: &self.requests[index].binding,
            actor_state: Active,
            mounted_state: Active,
            effective_grants: &self.records[index].1.rules,
            controls: None,
            dependencies: &self.deps,
            controllers: &self.controllers,
            now: Some(now),
            limits: LIMITS,
        }
    }
}
