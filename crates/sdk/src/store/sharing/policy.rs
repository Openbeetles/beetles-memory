use super::*;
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
    fn request(&self, intent: &Intent, op: Operation) -> Result<RequestContext> {
        Ok(RequestContext {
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
        })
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
    pub(super) fn replay(
        &self,
        turns: &[Box<TranscriptTurnRecord>],
        now: u64,
        reader: Option<&ShareRecipient>,
    ) -> Result<Publication> {
        let i = &self.intent;
        let text = i.output(turns)?;
        let id = i.id()?;
        let expires = Expiry::Until(i.expires);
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
            requests.push(sender.request(i, Operation::Share)?);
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
                    controllers: BTreeSet::from([controller]),
                    dependencies: BTreeSet::from([dep]),
                    restrictions: BTreeSet::from([
                        Restriction::NoExternal,
                        Restriction::NoExport,
                        Restriction::NoDerivation,
                    ]),
                },
            ));
        }
        let inputs: Vec<_> = records
            .iter()
            .map(|(source, envelope)| SourceInput { source, envelope })
            .collect();
        let view_at = |index: usize| AuthoritySnapshot {
            stamp: &i.stamp,
            binding: &requests[index].binding,
            actor_state: Active,
            mounted_state: Active,
            effective_grants: &records[index].1.rules,
            controls: None,
            dependencies: &deps,
            controllers: &controllers,
            now: Some(now),
            limits: LIMITS,
        };
        let views: Vec<_> = (0..inputs.len()).map(view_at).collect();
        let target = AccessEnvelope {
            space_id: i.stamp.space_id.clone(),
            partition: Partition::Selected {
                sharing_domain_id: id.clone(),
            },
            audience: Audience::Selected {
                grant_id: id.clone(),
                recipients: i.targets.iter().map(|r| r.agent.clone()).collect(),
            },
            rules: i.targets(&i.targets)?,
            controllers: Default::default(),
            dependencies: Default::default(),
            restrictions: Default::default(),
        };
        let output = VersionRef {
            space_id: i.stamp.space_id.clone(),
            plane_tag: if i.fact.is_some() {
                "approved_local_fact"
            } else {
                "approved_message"
            }
            .into(),
            owner_id: id.clone(),
            revision: 1,
            content_digest: digest(&text)?,
        };
        let proposal = ShareProposal {
            stream_id: id.clone(),
            output: output.clone(),
            target,
            expires,
            reason: i.reason.clone(),
            operation_id: i.operation.clone(),
            expected_stamp: i.stamp.clone(),
        };
        let mut p = decide(Publication::propose_joint(
            &views, &requests, proposal, &inputs,
        ))?;
        let expected = p.digest().to_owned();
        let mut approved = std::collections::BTreeMap::new();
        for &(index, ref action) in &self.actions {
            let sender = &i.sources.get(index).ok_or_else(denied)?.sender;
            let view = view_at(index);
            match action {
                ShareAction::Approve | ShareAction::Reject => {
                    if *action == ShareAction::Approve {
                        check(approved.insert(&sender.human, index).is_none())?;
                    }
                    decide(p.vote(
                        &view,
                        &sender.request(i, Operation::ApproveShare)?,
                        &expected,
                        *action == ShareAction::Approve,
                    ))?;
                }
                ShareAction::Publish => {
                    let approvers: Vec<_> = approved.values().copied().map(view_at).collect();
                    decide(p.publish(
                        &view,
                        &sender.request(i, Operation::PublishShare)?,
                        &expected,
                        &output,
                        &approvers,
                    ))?;
                }
                ShareAction::Restrict(_) | ShareAction::Revoke => {
                    let next = if let ShareAction::Restrict(set) = action {
                        Some(i.targets(set)?)
                    } else {
                        None
                    };
                    let mut live = deps.clone();
                    live.insert(Dependency::Grant {
                        id: id.clone(),
                        generation: p.generation(),
                    });
                    decide(p.restrict(
                        &AuthoritySnapshot {
                            dependencies: &live,
                            ..view
                        },
                        &sender.request(i, Operation::Revoke)?,
                        next,
                    ))?;
                }
            }
        }
        if let Some(reader) = reader {
            let published = decide(p.published())?;
            let request = reader.request(i, Operation::Read)?;
            let mut live = deps.clone();
            live.insert(Dependency::Grant {
                id,
                generation: p.generation(),
            });
            let current = rules(vec![reader.rule(Operation::Read, expires)?])?;
            decide(
                AuthoritySnapshot {
                    binding: &request.binding,
                    dependencies: &live,
                    effective_grants: &current,
                    ..view_at(0)
                }
                .consume(&request, published),
            )?;
        }
        Ok(p)
    }
}
