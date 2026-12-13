use super::*;

fn destination(channel: &str, conversation: &str, receiver: SubjectRef) -> Destination {
    Destination::Conversation {
        channel_id: channel.into(),
        conversation_id: conversation.into(),
        receiver,
    }
}

fn approved(revision: u64) -> (Fixture, RequestContext, AccessEnvelope) {
    let mut fixture = Fixture::new();
    let mut request = fixture.request("a", Operation::Disclose);
    let relationship = Compartment::Relationship(RelationshipRef {
        id: "contact".into(),
        from: subject("a"),
        to: subject("human"),
        revision,
    });
    request.binding.actor_ref = subject("human");
    request.binding.principal = "principal-human".into();
    request.binding.delegation_ref = Some("delegation-to-a".into());
    request.binding.participation = Participation::Scoped(relationship.clone());
    request.effect = Effect {
        operation: Operation::Disclose,
        purpose: Purpose::Disclosure,
        destination: destination("chat", "c1", subject("human")),
        idle: true,
    };
    let mut permit = rule("a", Operation::Disclose);
    permit.branch.participation = request.binding.participation.clone();
    permit.branch.effect = request.effect.clone();
    fixture.grants = rules(vec![permit]);
    let mut envelope = fixture.private();
    envelope.partition = Partition::Private {
        subject: subject("a"),
        compartment: relationship,
    };
    envelope.rules = fixture.grants.clone();
    (fixture, request, envelope)
}

fn live<'a>(fixture: &'a Fixture, request: &'a RequestContext) -> AuthoritySnapshot<'a> {
    AuthoritySnapshot {
        controls: Some(LearningControls::STANDARD),
        ..fixture.view(&request.binding)
    }
}

#[test]
fn conversation_is_exact_in_both_current_grant_and_source_authorization() {
    let (fixture, request, envelope) = approved(1);
    let view = live(&fixture, &request);
    assert_eq!(view.consume(&request, &envelope), Ok(()));
    for target in [
        destination("other", "c1", subject("human")),
        destination("chat", "c2", subject("human")),
        destination("chat", "c1", subject("other")),
        destination("chat", "c1", SubjectRef::new("team", "human", 2).unwrap()),
    ] {
        let mut changed = request.clone();
        changed.effect.destination = target;
        assert_eq!(
            view.consume(&changed, &envelope),
            Err(DenyReason::TargetDenied)
        );
        // Even a live alternative route cannot expand the original source.
        let mut alternative = fixture.grants.rules()[0].clone();
        alternative.branch.effect = changed.effect.clone();
        let alternative_rules = rules(vec![alternative]);
        let other = AuthoritySnapshot {
            effective_grants: &alternative_rules,
            ..live(&fixture, &request)
        };
        assert!(other.check_request(&changed).is_ok());
        assert_eq!(
            other.consume(&changed, &envelope),
            Err(DenyReason::TargetDenied)
        );
        assert_eq!(
            alternative_rules.intersect(&envelope.rules, 32),
            Err(DenyReason::NoIntersection)
        );
    }
    let mut foreign = request.clone();
    foreign.effect.destination =
        destination("chat", "c1", SubjectRef::new("other", "human", 1).unwrap());
    assert_eq!(
        view.consume(&foreign, &envelope),
        Err(DenyReason::InvalidIdentity)
    );
}

#[test]
fn disclosure_requires_current_binding_relationship_and_live_source() {
    let (mut fixture, request, envelope) = approved(1);
    assert_eq!(
        live(&fixture, &request).consume(&request, &envelope),
        Ok(())
    );
    let mut self_bound = request.clone();
    self_bound.binding = Binding {
        participation: request.binding.participation.clone(),
        ..binding("a")
    };
    assert_eq!(
        live(&fixture, &self_bound).consume(&self_bound, &envelope),
        Err(DenyReason::InvalidIdentity)
    );
    let mut rebound = request.clone();
    rebound.binding.credential_revision += 1;
    let view = live(&fixture, &rebound);
    assert_eq!(
        view.consume(&request, &envelope),
        Err(DenyReason::StaleAuthority)
    );
    assert_eq!(view.consume(&rebound, &envelope), Ok(()));

    let (updated, new_request, fresh_envelope) = approved(2);
    let refreshed = live(&updated, &new_request);
    assert_eq!(
        refreshed.consume(&request, &envelope),
        Err(DenyReason::StaleAuthority)
    );
    assert_eq!(
        refreshed.consume(&new_request, &envelope),
        Err(DenyReason::TargetDenied)
    );
    assert_eq!(refreshed.consume(&new_request, &fresh_envelope), Ok(()));

    fixture.dependencies.clear();
    assert_eq!(
        live(&fixture, &request).consume(&request, &envelope),
        Err(DenyReason::Revoked)
    );
}

#[test]
fn disclosure_stops_at_the_first_expiry_and_denies_unknown_time_or_disabled_idle() {
    let (fixture, request, mut envelope) = approved(1);
    let mut permit = envelope.rules.rules()[0].clone();
    permit.expires = Expiry::Until(100);
    envelope.rules = rules(vec![permit]);
    let mut view = live(&fixture, &request);
    view.now = Some(99);
    assert_eq!(view.consume(&request, &envelope), Ok(()));
    view.now = Some(100);
    assert!(view.check_request(&request).is_ok());
    assert_eq!(view.consume(&request, &envelope), Err(DenyReason::Expired));
    view.now = Some(500);
    assert_eq!(view.check_request(&request), Err(DenyReason::Expired));
    view.now = None;
    assert_eq!(
        view.consume(&request, &envelope),
        Err(DenyReason::ClockUnavailable)
    );
    view.now = Some(99);
    view.controls = Some(LearningControls {
        run_idle: false,
        ..LearningControls::STANDARD
    });
    assert_eq!(
        view.consume(&request, &envelope),
        Err(DenyReason::CapabilityUnavailable)
    );
    view.controls = Some(LearningControls::STANDARD);
    envelope.restrictions.insert(Restriction::NoExternal);
    assert_eq!(
        view.consume(&request, &envelope),
        Err(DenyReason::TargetDenied)
    );
}
