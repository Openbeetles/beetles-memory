#![allow(unused_imports)]
use super::*;
use std::fmt::Write as _;

impl MemoryRuntime {
    // A cascade rewrites sibling manifests internally. Its caller cannot use
    // the initiating actor's disclosure decision to delete sibling anchors.
    // Read views and graphs on this mount still require actor-level clearance.
    fn graph_owner_retained_for_subject(
        &self,
        policy: &MemorySubjectVisibilityPolicy,
        mounted_subject_id: &str,
    ) -> Result<bool> {
        // The same mounted agent may serve multiple humans. Maintenance
        // preserves their anchors too, even when the actor initiating it differs.
        self.validate_subject_visibility_policy_registry_membership(policy)?;
        let registry = &self.config.subject_registry;
        let Ok(mounted) = registry.active_ref(mounted_subject_id) else {
            return Ok(false);
        };
        if let Some(scope) = policy.private_scope() {
            return Ok(scope.mounted() == &mounted
                && registry.active_ref(&scope.actor().subject_id).as_ref().ok()
                    == Some(scope.actor()));
        }
        Ok(policy.decision_for_subject(mounted_subject_id)?
            == MemorySubjectVisibilityDecision::Allowed)
    }

    pub(super) fn graph_owner_bindings_from_store_for_subject(
        &self,
        inner: &dyn LongTermMemoryReadStore,
        facet_store: Option<&StorePlatform>,
        memberships: &[MemoryGraphNodeMembership],
        mounted_subject_id: &str,
    ) -> Result<Vec<MemoryGraphOwnerBinding>> {
        let mut bindings = Vec::new();
        for membership in memberships {
            match membership.owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => {
                    let owner_id = &membership.owner_ref.owner_id;
                    let Some(owner) = inner.get(owner_id)? else {
                        continue;
                    };
                    bindings.push(MemoryGraphOwnerBinding {
                        node_id: membership.node_id.clone(),
                        owner_ref: membership.owner_ref.clone(),
                        owner_revision: owner.owner_revision,
                        visible: owner.privacy.projection_content_allowed()
                            && self.graph_owner_retained_for_subject(
                                &owner.subject_visibility,
                                mounted_subject_id,
                            )?,
                    });
                }
                GovernedMemoryOwnerPlane::EvidenceDocument => {
                    let Some(store) = facet_store else {
                        continue;
                    };
                    let Some(document) = self.read_evidence_document_from_platform(
                        store,
                        &membership.owner_ref.owner_id,
                    )?
                    else {
                        continue;
                    };
                    bindings.push(MemoryGraphOwnerBinding {
                        node_id: membership.node_id.clone(),
                        owner_ref: membership.owner_ref.clone(),
                        owner_revision: document.owner_revision,
                        // Physical maintenance must retain every valid anchor in
                        // this scope, including one owned by a retired instance.
                        // Read views below still require the active incarnation.
                        visible: document.memory_space_id == self.config.memory_space_id
                            && document.mounted_subject_id == mounted_subject_id
                            && document.privacy.projection_content_allowed(),
                    });
                }
                _ => {}
            }
        }
        Ok(bindings)
    }

    pub(super) fn graph_owner_bindings_from_read_view(
        &self,
        inner: &dyn LongTermMemoryReadStore,
        read_view: &RecallReadView,
        memberships: &[MemoryGraphNodeMembership],
    ) -> Result<Vec<MemoryGraphOwnerBinding>> {
        let mut bindings = Vec::new();
        for membership in memberships {
            match membership.owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => {
                    let owner_id = &membership.owner_ref.owner_id;
                    let Some(owner) = inner.get(owner_id)? else {
                        continue;
                    };
                    bindings.push(MemoryGraphOwnerBinding {
                        node_id: membership.node_id.clone(),
                        owner_ref: membership.owner_ref.clone(),
                        owner_revision: owner.owner_revision,
                        visible: owner.privacy.projection_content_allowed()
                            && self.fact_visibility(
                                &owner.subject_visibility,
                                owner.source_scope,
                                owner.source_chat_id.as_deref(),
                            )? == MemorySubjectVisibilityDecision::Allowed,
                    });
                }
                GovernedMemoryOwnerPlane::EvidenceDocument => {
                    let Some(document) = self.read_evidence_document_from_view(
                        read_view,
                        &membership.owner_ref.owner_id,
                    )?
                    else {
                        continue;
                    };
                    bindings.push(MemoryGraphOwnerBinding {
                        node_id: membership.node_id.clone(),
                        owner_ref: membership.owner_ref.clone(),
                        owner_revision: document.owner_revision,
                        visible: self.evidence_document_visible_to_runtime(&document),
                    });
                }
                _ => {}
            }
        }
        Ok(bindings)
    }

    pub(super) fn graph_owner_bindings_for_refs(
        &self,
        node_owners: Vec<TemporalMemoryGraphNodeOwnerRef>,
    ) -> Result<Vec<MemoryGraphOwnerBinding>> {
        let inner = self.config.long_term_memory_read_store.as_ref();
        let facet_store = self.config.store_platform.as_ref();
        let governed = GovernedLongTermMemoryReadView {
            runtime: self,
            inner,
            facet_store,
        };
        let mut node_owners_by_id = BTreeMap::new();
        for input in node_owners {
            if input.node_id.trim().is_empty()
                || !input.owner_ref.is_valid()
                || node_owners_by_id
                    .insert(input.node_id.clone(), input.owner_ref)
                    .is_some()
            {
                return Err(Error::config(
                    "memory_graph_owner_binding",
                    "graph nodes require one unique valid typed owner ref",
                ));
            }
        }
        let mut bindings = Vec::new();
        for (node_id, owner_ref) in node_owners_by_id {
            match owner_ref.owner_plane {
                GovernedMemoryOwnerPlane::LongTerm => {
                    let Some(owner) = inner.get(&owner_ref.owner_id)? else {
                        continue;
                    };
                    bindings.push(MemoryGraphOwnerBinding {
                        node_id,
                        owner_ref: owner_ref.clone(),
                        owner_revision: owner.owner_revision,
                        visible: governed.get(&owner_ref.owner_id)?.is_some(),
                    });
                }
                GovernedMemoryOwnerPlane::EvidenceDocument => {
                    let Some(store) = facet_store else {
                        continue;
                    };
                    let Some(document) =
                        self.read_evidence_document_from_platform(store, &owner_ref.owner_id)?
                    else {
                        continue;
                    };
                    bindings.push(MemoryGraphOwnerBinding {
                        node_id,
                        owner_ref,
                        owner_revision: document.owner_revision,
                        visible: self.evidence_document_visible_to_runtime(&document),
                    });
                }
                _ => {
                    return Err(Error::config(
                        "memory_graph_owner_binding",
                        "graph node owner plane is not projection-backed",
                    ));
                }
            }
        }
        Ok(bindings)
    }

    pub(super) fn load_current_graph_closure_for_mutation(
        &self,
    ) -> std::result::Result<Option<LoadedMemoryGraphClosure>, Vec<String>> {
        self.load_graph_closure_for_mutation(&self.config.scoped_runtime.mounted_subject_id)
    }

    pub(super) fn load_graph_closure_for_mutation(
        &self,
        mounted_subject_id: &str,
    ) -> std::result::Result<Option<LoadedMemoryGraphClosure>, Vec<String>> {
        let store = self
            .config
            .store_platform
            .as_ref()
            .ok_or_else(|| vec!["memory_graph_transactional_store_unavailable".to_string()])?;
        let memory_space_id = self.config.memory_space_id.as_str();
        let mounted_subject_id = mounted_subject_id.trim();
        let Some(manifest) =
            read_memory_graph_scope_manifest(store, memory_space_id, mounted_subject_id)?
        else {
            return Ok(None);
        };
        let closure = load_memory_graph_closure(store, &manifest, &manifest.recall_indexes, None)?;
        let structural_owners = closure
            .node_memberships
            .iter()
            .map(|membership| MemoryGraphOwnerBinding {
                node_id: membership.node_id.clone(),
                owner_ref: membership.owner_ref.clone(),
                owner_revision: membership.owner_revision,
                visible: true,
            })
            .collect::<Vec<_>>();
        let mut failures = validate_memory_graph_read_chain(
            &closure.manifest,
            &closure.indexes,
            &closure.node_memberships,
            &closure.edge_memberships,
            &closure.backlink_memberships,
            &closure.nodes,
            &closure.edges,
            &closure.backlinks,
            &structural_owners,
        )
        .failures;
        failures.extend(
            validate_memory_graph_revision_doc(&closure.manifest, &closure.revision).failures,
        );
        failures.sort();
        failures.dedup();
        if failures.is_empty() {
            Ok(Some(closure))
        } else {
            Err(failures)
        }
    }

    pub(super) fn plan_graph_closure_removal(
        &self,
        closure: &LoadedMemoryGraphClosure,
        removed_node_ids: &BTreeSet<String>,
    ) -> Result<GraphClosureRewritePlan> {
        self.plan_graph_closure_removal_for_subject(
            closure,
            removed_node_ids,
            &closure.manifest.mounted_subject_id,
        )
    }

    pub(super) fn plan_graph_closure_removal_for_subject(
        &self,
        closure: &LoadedMemoryGraphClosure,
        removed_node_ids: &BTreeSet<String>,
        mounted_subject_id: &str,
    ) -> Result<GraphClosureRewritePlan> {
        let retained_nodes = closure
            .nodes
            .iter()
            .filter(|node| !removed_node_ids.contains(&node.node_id))
            .cloned()
            .collect::<Vec<_>>();
        let retained_node_ids = retained_nodes
            .iter()
            .map(|node| node.node_id.clone())
            .collect::<BTreeSet<_>>();
        let retained_edges = closure
            .edges
            .iter()
            .filter(|edge| {
                retained_node_ids.contains(&edge.from_node_id)
                    && retained_node_ids.contains(&edge.to_node_id)
            })
            .cloned()
            .collect::<Vec<_>>();
        let retained_edge_ids = retained_edges
            .iter()
            .map(|edge| edge.edge_id.clone())
            .collect::<BTreeSet<_>>();
        let retained_evidence_refs = retained_nodes
            .iter()
            .flat_map(|node| node.evidence_refs.iter().cloned())
            .chain(
                retained_edges
                    .iter()
                    .flat_map(|edge| edge.evidence_refs.iter().cloned()),
            )
            .collect::<BTreeSet<_>>();
        let retained_backlinks = closure
            .backlinks
            .iter()
            .filter(|backlink| retained_evidence_refs.contains(&backlink.source_id))
            .cloned()
            .collect::<Vec<_>>();
        let removed_evidence_refs = closure
            .nodes
            .iter()
            .filter(|node| removed_node_ids.contains(&node.node_id))
            .flat_map(|node| node.evidence_refs.iter().cloned())
            .chain(
                closure
                    .edges
                    .iter()
                    .filter(|edge| !retained_edge_ids.contains(&edge.edge_id))
                    .flat_map(|edge| edge.evidence_refs.iter().cloned()),
            )
            .collect::<BTreeSet<_>>();
        let retained_shared_backlink_count = retained_backlinks
            .iter()
            .filter(|backlink| removed_evidence_refs.contains(&backlink.source_id))
            .count();
        let removed_backlink_count = closure
            .backlinks
            .len()
            .saturating_sub(retained_backlinks.len());
        let scope_digest = closure.manifest.scope_digest.clone();
        if retained_nodes.is_empty() {
            return Ok(GraphClosureRewritePlan {
                mutations: memory_graph_closure_delete_mutations(closure),
                manifest_generation: None,
                graph_revision: None,
                scope_digest,
                removed_node_count: closure.nodes.len(),
                removed_edge_count: closure.edges.len(),
                removed_backlink_count: closure.backlinks.len(),
                retained_shared_backlink_count: 0,
            });
        }

        let retained_memberships = closure
            .node_memberships
            .iter()
            .filter(|membership| retained_node_ids.contains(&membership.node_id))
            .cloned()
            .collect::<Vec<_>>();
        let owner_bindings = self.graph_owner_bindings_from_store_for_subject(
            self.config.long_term_memory_read_store.as_ref(),
            self.config.store_platform.as_ref(),
            &retained_memberships,
            mounted_subject_id,
        )?;
        let graph_plan = plan_temporal_memory_graph_write(
            "memory_graph.maintain",
            retained_nodes,
            retained_edges,
            retained_backlinks,
        );
        if !graph_plan.accepted {
            return Err(Error::config(
                "memory_graph_closure_rewrite",
                graph_plan.gate_failures.join(","),
            ));
        }
        let persistence = build_memory_graph_persistence_plan(
            closure.manifest.memory_space_id.clone(),
            closure.manifest.mounted_subject_id.clone(),
            closure.manifest.manifest_generation.saturating_add(1),
            graph_plan.nodes.clone(),
            graph_plan.edges.clone(),
            graph_plan.backlinks.clone(),
            owner_bindings,
        );
        if !persistence.accepted {
            return Err(Error::config(
                "memory_graph_closure_rewrite",
                persistence.failures.join(","),
            ));
        }
        let planned =
            temporal_memory_graph_plan_mutations(&graph_plan, &persistence, Some(closure))?;
        Ok(GraphClosureRewritePlan {
            mutations: planned.mutations,
            manifest_generation: Some(planned.manifest_generation),
            graph_revision: Some(planned.graph_revision),
            scope_digest: planned.scope_digest,
            removed_node_count: closure.nodes.len().saturating_sub(graph_plan.nodes.len()),
            removed_edge_count: closure.edges.len().saturating_sub(graph_plan.edges.len()),
            removed_backlink_count,
            retained_shared_backlink_count,
        })
    }

    pub(super) fn invalid_graph_owner_ids(
        &self,
        closure: &LoadedMemoryGraphClosure,
    ) -> Result<BTreeSet<String>> {
        self.invalid_graph_owner_ids_for_subject(
            closure,
            &self.config.scoped_runtime.mounted_subject_id,
        )
    }

    pub(super) fn invalid_graph_owner_ids_for_subject(
        &self,
        closure: &LoadedMemoryGraphClosure,
        mounted_subject_id: &str,
    ) -> Result<BTreeSet<String>> {
        let current = self
            .graph_owner_bindings_from_store_for_subject(
                self.config.long_term_memory_read_store.as_ref(),
                self.config.store_platform.as_ref(),
                &closure.node_memberships,
                mounted_subject_id,
            )?
            .into_iter()
            .map(|binding| {
                (
                    (binding.node_id.clone(), binding.owner_ref.clone()),
                    binding,
                )
            })
            .collect::<BTreeMap<_, _>>();
        Ok(closure
            .node_memberships
            .iter()
            .filter(|membership| {
                !current
                    .get(&(membership.node_id.clone(), membership.owner_ref.clone()))
                    .is_some_and(|binding| {
                        binding.visible && binding.owner_revision == membership.owner_revision
                    })
            })
            .map(|membership| membership.node_id.clone())
            .collect())
    }

    pub fn write_temporal_memory_graph(
        &self,
        request: TemporalMemoryGraphWriteRequest,
    ) -> Result<TemporalMemoryGraphMutationReport> {
        self.ensure_visible("write.memory_graph", self.capabilities.write)?;
        let operation = if request.operation.trim().is_empty() {
            "memory_graph.write"
        } else {
            request.operation.trim()
        };
        if operation != "memory_graph.write" {
            return Err(Error::config(
                "temporal_memory_graph_write",
                format!("unsupported temporal memory graph operation {operation}"),
            ));
        }
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
        );
        let node_owners = request.node_owners;
        let mut plan = plan_temporal_memory_graph_write(
            "memory_graph.write",
            request.nodes,
            request.edges,
            request.backlinks,
        );
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let scope_digest =
            memory_graph_scope_digest(&self.config.memory_space_id, mounted_subject_id);
        let previous = if plan.accepted {
            match self.load_current_graph_closure_for_mutation() {
                Ok(previous) => previous,
                Err(failures) => {
                    plan.gate_failures.extend(failures);
                    plan.accepted = false;
                    None
                }
            }
        } else {
            None
        };
        let manifest_generation = previous
            .as_ref()
            .map(|closure| closure.manifest.manifest_generation.saturating_add(1))
            .unwrap_or(1);
        let persistence = if plan.accepted {
            let owner_bindings = self.graph_owner_bindings_for_refs(node_owners)?;
            let persistence = build_memory_graph_persistence_plan(
                self.config.memory_space_id.clone(),
                mounted_subject_id.to_string(),
                manifest_generation,
                plan.nodes.clone(),
                plan.edges.clone(),
                plan.backlinks.clone(),
                owner_bindings,
            );
            if !persistence.accepted {
                plan.gate_failures.extend(persistence.failures.clone());
                plan.accepted = false;
            }
            Some(persistence)
        } else {
            None
        };
        plan.gate_failures.sort();
        plan.gate_failures.dedup();
        if !plan.accepted {
            let lifecycle_report = self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::Noop,
                false,
                "temporal_memory_graph_write_rejected",
            )?;
            return Ok(TemporalMemoryGraphMutationReport {
                accepted: false,
                operation: plan.operation,
                node_count: plan.node_count,
                edge_count: plan.edge_count,
                backlink_count: plan.backlink_count,
                revision_count: plan.revision_count,
                index_count: 0,
                manifest_generation: None,
                graph_revision: None,
                scope_digest,
                gate_failures: plan.gate_failures,
                transaction: None,
                lifecycle_report,
            });
        }

        let persistence = persistence.expect("accepted graph persistence plan");
        let planned = temporal_memory_graph_plan_mutations(&plan, &persistence, previous.as_ref())?;
        let TemporalMemoryGraphPlannedMutations {
            mutations,
            index_count,
            manifest_generation,
            graph_revision,
            scope_digest,
        } = planned;
        let changed_count = mutations.len();
        let preconditions = memory_graph_closure_preconditions(
            previous.as_ref(),
            &self.config.memory_space_id,
            mounted_subject_id,
        )?;
        let extra_payload = [
            ("node_count", plan.node_count.to_string()),
            ("edge_count", plan.edge_count.to_string()),
            ("backlink_count", plan.backlink_count.to_string()),
            ("revision_count", plan.revision_count.to_string()),
            ("index_count", index_count.to_string()),
            ("manifest_generation", manifest_generation.to_string()),
            ("graph_revision", graph_revision.clone()),
            ("scope_digest", scope_digest.clone()),
            ("gate_failures", plan.gate_failures.join(",")),
        ];
        let (lifecycle_report, transaction) =
            self.commit_memory_write_transaction(MemoryWriteTransactionCommit {
                lifecycle,
                operation: "memory_graph.write",
                lifecycle_kind: RuntimeLifecycleEventKind::RuntimeLifecycle,
                lifecycle_effect: RuntimeLifecycleEffect::RunMaintenance,
                changed: true,
                summary: "temporal_memory_graph_write_committed".to_string(),
                extra_payload: &extra_payload,
                plan: MemoryStoreMutationPlan {
                    mutations,
                    preconditions,
                    blob_preconditions: Vec::new(),
                },
                changed_count,
            })?;

        Ok(TemporalMemoryGraphMutationReport {
            accepted: true,
            operation: plan.operation,
            node_count: plan.node_count,
            edge_count: plan.edge_count,
            backlink_count: plan.backlink_count,
            revision_count: plan.revision_count,
            index_count,
            manifest_generation: Some(manifest_generation),
            graph_revision: Some(graph_revision),
            scope_digest,
            gate_failures: plan.gate_failures,
            transaction: Some(transaction),
            lifecycle_report,
        })
    }
}

impl MemoryRuntime {
    pub fn run_graph_integrity_maintenance(
        &self,
        request: MemoryGraphIntegrityMaintenanceRequest,
    ) -> Result<MemoryGraphIntegrityMaintenanceReport> {
        self.ensure_visible("maintain.memory_graph", self.capabilities.maintenance)?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Maintain,
            RuntimeLifecycleTrigger::SdkCall,
            RuntimeLifecycleModeInput::default(),
        );
        let store = self.config.store_platform.as_ref().ok_or_else(|| {
            Error::config(
                "memory_write_transaction_unavailable",
                "graph maintenance requires StorePlatform-backed runtime",
            )
        })?;
        let memory_space_id = self.config.memory_space_id.as_str();
        let mounted_subject_id = self.config.scoped_runtime.mounted_subject_id.trim();
        let scope_digest = memory_graph_scope_digest(memory_space_id, mounted_subject_id);
        let manifest =
            match read_memory_graph_scope_manifest(store, memory_space_id, mounted_subject_id) {
                Ok(Some(manifest)) => manifest,
                Ok(None) => {
                    let accepted = request.expected_manifest_generation == 0;
                    let failures = if accepted {
                        Vec::new()
                    } else {
                        vec!["memory_graph_manifest_generation_drift".to_string()]
                    };
                    let lifecycle_report = self.finish_lifecycle_success(
                        lifecycle,
                        RuntimeLifecycleEventKind::RuntimeLifecycle,
                        RuntimeLifecycleEffect::Noop,
                        false,
                        "memory_graph_integrity_maintenance_no_manifest",
                    )?;
                    return Ok(MemoryGraphIntegrityMaintenanceReport {
                        accepted,
                        committed: false,
                        manifest_integrity_verified: accepted,
                        expected_manifest_generation: request.expected_manifest_generation,
                        observed_manifest_generation: None,
                        manifest_generation: None,
                        graph_revision: None,
                        scope_digest,
                        maintenance_required: !accepted,
                        incident_token: None,
                        removed_node_count: 0,
                        removed_edge_count: 0,
                        removed_backlink_count: 0,
                        retained_shared_backlink_count: 0,
                        failures,
                        transaction: None,
                        lifecycle_report,
                    });
                }
                Err(mut failures) => {
                    failures.sort();
                    failures.dedup();
                    let incident_token =
                        memory_graph_integrity_incident_token(&scope_digest, None, None, &failures);
                    let lifecycle_report = self.finish_lifecycle_success(
                        lifecycle,
                        RuntimeLifecycleEventKind::RuntimeLifecycle,
                        RuntimeLifecycleEffect::Noop,
                        false,
                        "memory_graph_integrity_maintenance_manifest_rejected",
                    )?;
                    return Ok(MemoryGraphIntegrityMaintenanceReport {
                        accepted: false,
                        committed: false,
                        manifest_integrity_verified: false,
                        expected_manifest_generation: request.expected_manifest_generation,
                        observed_manifest_generation: None,
                        manifest_generation: None,
                        graph_revision: None,
                        scope_digest,
                        maintenance_required: true,
                        incident_token: Some(incident_token),
                        removed_node_count: 0,
                        removed_edge_count: 0,
                        removed_backlink_count: 0,
                        retained_shared_backlink_count: 0,
                        failures,
                        transaction: None,
                        lifecycle_report,
                    });
                }
            };
        if request.expected_manifest_generation != manifest.manifest_generation {
            let lifecycle_report = self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::Noop,
                false,
                "memory_graph_integrity_maintenance_generation_drift",
            )?;
            return Ok(MemoryGraphIntegrityMaintenanceReport {
                accepted: false,
                committed: false,
                manifest_integrity_verified: true,
                expected_manifest_generation: request.expected_manifest_generation,
                observed_manifest_generation: Some(manifest.manifest_generation),
                manifest_generation: Some(manifest.manifest_generation),
                graph_revision: Some(manifest.graph_revision),
                scope_digest,
                maintenance_required: true,
                incident_token: None,
                removed_node_count: 0,
                removed_edge_count: 0,
                removed_backlink_count: 0,
                retained_shared_backlink_count: 0,
                failures: vec!["memory_graph_manifest_generation_drift".to_string()],
                transaction: None,
                lifecycle_report,
            });
        }

        let closure =
            match load_memory_graph_closure(store, &manifest, &manifest.recall_indexes, None) {
                Ok(closure) => closure,
                Err(mut failures) => {
                    failures.sort();
                    failures.dedup();
                    let incident_token = memory_graph_integrity_incident_token(
                        &scope_digest,
                        Some(manifest.manifest_generation),
                        Some(&manifest.graph_revision),
                        &failures,
                    );
                    let lifecycle_report = self.finish_lifecycle_success(
                        lifecycle,
                        RuntimeLifecycleEventKind::RuntimeLifecycle,
                        RuntimeLifecycleEffect::Noop,
                        false,
                        "memory_graph_integrity_maintenance_closure_rejected",
                    )?;
                    return Ok(MemoryGraphIntegrityMaintenanceReport {
                        accepted: false,
                        committed: false,
                        manifest_integrity_verified: false,
                        expected_manifest_generation: request.expected_manifest_generation,
                        observed_manifest_generation: Some(manifest.manifest_generation),
                        manifest_generation: Some(manifest.manifest_generation),
                        graph_revision: Some(manifest.graph_revision),
                        scope_digest,
                        maintenance_required: true,
                        incident_token: Some(incident_token),
                        removed_node_count: 0,
                        removed_edge_count: 0,
                        removed_backlink_count: 0,
                        retained_shared_backlink_count: 0,
                        failures,
                        transaction: None,
                        lifecycle_report,
                    });
                }
            };
        let structural_owners = closure
            .node_memberships
            .iter()
            .map(|membership| MemoryGraphOwnerBinding {
                node_id: membership.node_id.clone(),
                owner_ref: membership.owner_ref.clone(),
                owner_revision: membership.owner_revision,
                visible: true,
            })
            .collect::<Vec<_>>();
        let structural = validate_memory_graph_read_chain(
            &closure.manifest,
            &closure.indexes,
            &closure.node_memberships,
            &closure.edge_memberships,
            &closure.backlink_memberships,
            &closure.nodes,
            &closure.edges,
            &closure.backlinks,
            &structural_owners,
        );
        if !structural.verified {
            let incident_token = memory_graph_integrity_incident_token(
                &scope_digest,
                Some(manifest.manifest_generation),
                Some(&manifest.graph_revision),
                &structural.failures,
            );
            let lifecycle_report = self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::Noop,
                false,
                "memory_graph_integrity_maintenance_structure_rejected",
            )?;
            return Ok(MemoryGraphIntegrityMaintenanceReport {
                accepted: false,
                committed: false,
                manifest_integrity_verified: false,
                expected_manifest_generation: request.expected_manifest_generation,
                observed_manifest_generation: Some(manifest.manifest_generation),
                manifest_generation: Some(manifest.manifest_generation),
                graph_revision: Some(manifest.graph_revision),
                scope_digest,
                maintenance_required: true,
                incident_token: Some(incident_token),
                removed_node_count: 0,
                removed_edge_count: 0,
                removed_backlink_count: 0,
                retained_shared_backlink_count: 0,
                failures: structural.failures,
                transaction: None,
                lifecycle_report,
            });
        }

        let current_owners = self.graph_owner_bindings(&closure.node_memberships)?;
        let owner_validation = validate_memory_graph_read_chain(
            &closure.manifest,
            &closure.indexes,
            &closure.node_memberships,
            &closure.edge_memberships,
            &closure.backlink_memberships,
            &closure.nodes,
            &closure.edges,
            &closure.backlinks,
            &current_owners,
        );
        if owner_validation.verified {
            let lifecycle_report = self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::Noop,
                false,
                "memory_graph_integrity_maintenance_verified",
            )?;
            return Ok(MemoryGraphIntegrityMaintenanceReport {
                accepted: true,
                committed: false,
                manifest_integrity_verified: true,
                expected_manifest_generation: request.expected_manifest_generation,
                observed_manifest_generation: Some(manifest.manifest_generation),
                manifest_generation: Some(manifest.manifest_generation),
                graph_revision: Some(manifest.graph_revision),
                scope_digest,
                maintenance_required: false,
                incident_token: None,
                removed_node_count: 0,
                removed_edge_count: 0,
                removed_backlink_count: 0,
                retained_shared_backlink_count: 0,
                failures: Vec::new(),
                transaction: None,
                lifecycle_report,
            });
        }
        let current_incident_token = memory_graph_integrity_incident_token(
            &scope_digest,
            Some(manifest.manifest_generation),
            Some(&manifest.graph_revision),
            &owner_validation.failures,
        );
        if request
            .incident_token
            .as_deref()
            .is_some_and(|provided| provided != current_incident_token)
        {
            let lifecycle_report = self.finish_lifecycle_success(
                lifecycle,
                RuntimeLifecycleEventKind::RuntimeLifecycle,
                RuntimeLifecycleEffect::Noop,
                false,
                "memory_graph_integrity_maintenance_incident_drift",
            )?;
            return Ok(MemoryGraphIntegrityMaintenanceReport {
                accepted: false,
                committed: false,
                manifest_integrity_verified: false,
                expected_manifest_generation: request.expected_manifest_generation,
                observed_manifest_generation: Some(manifest.manifest_generation),
                manifest_generation: Some(manifest.manifest_generation),
                graph_revision: Some(manifest.graph_revision),
                scope_digest,
                maintenance_required: true,
                incident_token: Some(current_incident_token),
                removed_node_count: 0,
                removed_edge_count: 0,
                removed_backlink_count: 0,
                retained_shared_backlink_count: 0,
                failures: vec!["memory_graph_incident_token_drift".to_string()],
                transaction: None,
                lifecycle_report,
            });
        }
        let removed_node_ids = self.invalid_graph_owner_ids(&closure)?;
        let rewrite = self.plan_graph_closure_removal(&closure, &removed_node_ids)?;

        let current_manifest =
            read_memory_graph_scope_manifest(store, memory_space_id, mounted_subject_id)
                .map_err(|failures| {
                    Error::config("memory_graph_maintenance_cas", failures.join(","))
                })?
                .ok_or_else(|| {
                    Error::config(
                        "memory_graph_maintenance_cas",
                        "manifest disappeared before commit",
                    )
                })?;
        if current_manifest.manifest_generation != request.expected_manifest_generation {
            return Err(Error::config(
                "memory_graph_maintenance_cas",
                "manifest generation changed before commit",
            ));
        }
        let changed_count = rewrite.mutations.len();
        let extra_payload = [
            (
                "expected_manifest_generation",
                request.expected_manifest_generation.to_string(),
            ),
            ("removed_node_count", rewrite.removed_node_count.to_string()),
            ("removed_edge_count", rewrite.removed_edge_count.to_string()),
            (
                "removed_backlink_count",
                rewrite.removed_backlink_count.to_string(),
            ),
        ];
        let (lifecycle_report, transaction) =
            self.commit_graph_integrity_repair_transaction(MemoryWriteTransactionCommit {
                lifecycle,
                operation: "memory_graph.integrity_maintenance",
                lifecycle_kind: RuntimeLifecycleEventKind::RuntimeLifecycle,
                lifecycle_effect: RuntimeLifecycleEffect::RunMaintenance,
                changed: true,
                summary: "memory_graph_integrity_maintenance_committed".to_string(),
                extra_payload: &extra_payload,
                plan: MemoryStoreMutationPlan {
                    mutations: rewrite.mutations,
                    preconditions: memory_graph_closure_preconditions(
                        Some(&closure),
                        memory_space_id,
                        mounted_subject_id,
                    )?,
                    blob_preconditions: Vec::new(),
                },
                changed_count,
            })?;
        Ok(MemoryGraphIntegrityMaintenanceReport {
            accepted: true,
            committed: true,
            manifest_integrity_verified: true,
            expected_manifest_generation: request.expected_manifest_generation,
            observed_manifest_generation: Some(manifest.manifest_generation),
            manifest_generation: rewrite.manifest_generation,
            graph_revision: rewrite.graph_revision,
            scope_digest: rewrite.scope_digest,
            maintenance_required: false,
            incident_token: None,
            removed_node_count: rewrite.removed_node_count,
            removed_edge_count: rewrite.removed_edge_count,
            removed_backlink_count: rewrite.removed_backlink_count,
            retained_shared_backlink_count: rewrite.retained_shared_backlink_count,
            failures: Vec::new(),
            transaction: Some(transaction),
            lifecycle_report,
        })
    }

    pub fn project(&self, request: MemoryProjectionRequest) -> Result<MemoryProjectionOutput> {
        self.project_with_options(request, crate::MemoryProjectionOptions::default())
    }

    /// Projects governed memory with composable optional inputs: registered perception host,
    /// exact Subject Soul selector (`None` selects Current only for a Current temporal operation;
    /// historical requests without an exact Soul selector omit Soul material fail closed),
    /// and read-only caller-supplied external RAG snippets.
    pub fn project_with_options(
        &self,
        request: MemoryProjectionRequest,
        options: crate::MemoryProjectionOptions<'_>,
    ) -> Result<MemoryProjectionOutput> {
        let selector = options.resolved_soul_selector(request.temporal_operation)?;
        self.project_with_perception_host_and_brief(
            request,
            selector,
            options.perception_host,
            None,
            options.external_grounded_snippets,
        )
    }

    pub fn project_safe_with_options(
        &self,
        request: MemoryProjectionRequest,
        options: crate::MemoryProjectionOptions<'_>,
    ) -> Result<MemoryProjectionReport> {
        self.project_with_options(request, options)
            .map(|output| output.into_parts().1)
    }
}

impl MemoryRuntime {
    pub(super) fn project_with_perception_host_and_brief(
        &self,
        request: MemoryProjectionRequest,
        subject_soul_selector: Option<SubjectSoulReadSelectorV1>,
        perception_host: Option<&crate::PerceptionHostHandle>,
        brief_spec: Option<(usize, usize, bool)>,
        external_snippets: &[bm_core::memory::ExternalGroundedSnippetV1],
    ) -> Result<MemoryProjectionOutput> {
        if RuntimeBudgetLease::active_report(&self.config.runtime_budget_authority).is_none() {
            let lease = self.acquire_runtime_budget_lease()?;
            return self.execute_with_runtime_budget_lease(&lease, || {
                self.project_with_perception_host_and_brief(
                    request,
                    subject_soul_selector,
                    perception_host,
                    brief_spec,
                    external_snippets,
                )
            });
        }
        self.validate_projection_request_and_binding(&request, external_snippets)?;
        let lifecycle = self.start_lifecycle(
            RuntimeLifecycleOperation::Project,
            RuntimeLifecycleTrigger::SdkCall,
            self.mode_input_for_request(request.mode_input, request.pressure),
        );
        let runtime_budget = self.runtime_budget();
        let mut loaded = self.load_projection_recall_and_context(
            &request,
            &lifecycle,
            &runtime_budget,
            subject_soul_selector.as_ref(),
            brief_spec,
        )?;
        let render_max_chars =
            runtime_budget.projection_render_chars_for_request(request.system_max_len, None);
        let assembled = self.assemble_runtime_projection_and_attachments(
            &request,
            &lifecycle,
            &runtime_budget,
            &mut loaded,
            perception_host,
            brief_spec,
            external_snippets,
            render_max_chars,
        )?;
        let system_memory_block = assembled.runtime_projection.rendered_block.clone();
        if system_memory_block.is_empty() {
            return Err(Error::config(
                "memory_projection",
                "required subject, privacy, and work boundaries exceed the render budget",
            ));
        }
        let delivery_digest_manifest = build_projection_delivery_digest_manifest(
            &assembled.runtime_projection,
            &loaded.recall_delivery_report,
            &loaded.procedural_projection_items,
            &system_memory_block,
            render_max_chars,
        );
        if !delivery_digest_manifest.exact_render_match
            || !delivery_digest_manifest.integrity_failures.is_empty()
        {
            return Err(Error::config(
                "memory_projection",
                "provider projection failed its canonical delivery digest contract",
            ));
        }
        let selection_receipt = self.build_turn_selection_receipt(
            &request,
            loaded.authority.operation_time,
            loaded.subject_soul.as_ref(),
            &loaded.context,
            &loaded.procedural_projection_items,
            &assembled,
            &system_memory_block,
            delivery_digest_manifest.system_memory_block_sha256.as_str(),
            render_max_chars,
        )?;
        let audit_bundle = self.build_projection_safe_audit_views(
            &request,
            &lifecycle,
            &runtime_budget,
            &loaded,
            &assembled.runtime_projection,
            &assembled.inhabited_subject_projection,
            assembled.agent_skill_audit,
            assembled.agent_tool_selection.audit,
            &system_memory_block,
            &delivery_digest_manifest,
            render_max_chars,
        );
        self.audit("project", true, "projection_completed");
        let lifecycle_report = self.finish_lifecycle_success_with_payload(
            lifecycle,
            RuntimeLifecycleEventKind::RuntimeLifecycle,
            RuntimeLifecycleEffect::RefreshProjection,
            false,
            "projection_completed",
            &audit_bundle.telemetry_payload,
        )?;
        let prompt_carry = self.finalize_projection_carry_and_visual_replay(
            &request,
            &loaded.long_term_recall_closure,
            loaded.subject_soul.as_ref(),
            loaded.checkpoint.as_ref(),
            &loaded.recall_delivery_report,
            &assembled.runtime_projection,
            loaded.context,
            render_max_chars,
        )?;
        let visual_delivery = self.prepare_visual_for_project(&request.binding, perception_host)?;
        if let (Some(host), Some(packet)) = (perception_host, visual_delivery.as_ref()) {
            if packet.parts.iter().any(|part| {
                part.source_key.host_id != host.host_id()
                    || part.source_key.device_id.as_deref() != host.device_id()
            }) {
                return Err(Error::config(
                    "visual_project_host",
                    "visual media packet is outside the executing host device",
                ));
            }
        }
        if loaded.checkpoint.is_some()
            && self.projection_compaction(&loaded.checkpoint_key, request.temporal_operation)?
                != loaded.checkpoint
        {
            return Err(crate::store_internal::compaction::conflict());
        }
        let provider_payload = ProviderProjectionPayload {
            system_memory_block,
            recent_messages: prompt_carry.recent_messages,
            agent_tool_hints: assembled.runtime_projection.agent_tool_hints.clone(),
            visual_delivery,
        };
        let (governed_public_report, governed_operator_report) = build_governed_safe_reports(
            &loaded.authority,
            &loaded.immutable_session,
            &loaded.long_term_recall_closure,
            &loaded.procedural_projection_items,
            &loaded.recall_delivery_report,
        )?;
        let report = MemoryProjectionReport {
            selection_receipt,
            temporal_operation: request.temporal_operation,
            ui_api_chars: audit_bundle.projection_surfaces.ui_api.chars().count(),
            ui_api_projection: audit_bundle.projection_surfaces.ui_api,
            operator_projection: audit_bundle.projection_surfaces.operator_raw,
            shared_fact_projection: audit_bundle.projection_surfaces.shared_fact_surface,
            agent_tool_hints: assembled.runtime_projection.agent_tool_hints,
            audit: audit_bundle.safe_audit,
            gateway_audit: audit_bundle.gateway_audit,
            procedural_delivery_reports: assembled.procedural_delivery_reports,
            recall_delivery: audit_bundle.recall_delivery,
            lifecycle_report,
            governed_public_report,
            governed_operator_report,
        };
        self.ensure_subject_authority()?;
        Ok(MemoryProjectionOutput {
            provider_payload,
            report,
        })
    }

    fn validate_projection_request_and_binding(
        &self,
        request: &MemoryProjectionRequest,
        external_snippets: &[bm_core::memory::ExternalGroundedSnippetV1],
    ) -> Result<()> {
        self.ensure_operation_visibility("project", self.capabilities.projection)?;
        if !external_snippets.is_empty() {
            if request.temporal_operation != crate::MemoryRecallTemporalOperation::Current {
                return Err(Error::config(
                    "external_grounded_snippets",
                    "external_grounded_snippets_require_current_temporal_operation",
                ));
            }
            let _ = bm_core::memory::normalize_external_grounded_snippets(external_snippets)?;
        }
        if let bm_core::memory::ProceduralProjectionBindingV1::Turn { turn_id } = &request.binding {
            if !self
                .capabilities
                .procedural_learning
                .selection_receipt
                .visible
            {
                return Err(Error::Other {
                    stage: "procedural_projection_binding",
                    source: Box::new(crate::ProceduralLearningSdkError {
                        operation: crate::ProceduralLearningSdkOperation::Project,
                        key: crate::ProceduralLearningErrorKeyV1::CapabilityUnavailable,
                        disposition:
                            crate::ProceduralLearningSdkErrorDisposition::AuthorityRejected,
                    }),
                });
            }
            if turn_id.is_empty()
                || turn_id.trim() != turn_id
                || request.temporal_operation != crate::MemoryRecallTemporalOperation::Current
            {
                return Err(Error::config(
                    "procedural_projection_binding",
                    "execution projections require a canonical turn id and current read",
                ));
            }
        }
        Ok(())
    }

    fn load_projection_recall_and_context(
        &self,
        request: &MemoryProjectionRequest,
        lifecycle: &RuntimeLifecycleReport,
        runtime_budget: &bm_core::budget::RuntimeBudgetReport,
        subject_soul_selector: Option<&SubjectSoulReadSelectorV1>,
        brief_spec: Option<(usize, usize, bool)>,
    ) -> Result<LoadedProjectionRecallContext> {
        let default_recall_limit = runtime_budget
            .recall_delivery_budget
            .max_selected_candidates;
        let project_recall_limit = brief_spec.map_or(default_recall_limit, |(_, facts, _)| {
            facts.max(1).min(default_recall_limit)
        });
        let recall_flags = RecallFeatureFlags {
            render_capsule: brief_spec.is_none_or(|(_, facts, _)| facts > 0),
            ..RecallFeatureFlags::default()
        };
        let authority = self.build_recall_operation_authority_snapshot(
            lifecycle,
            request.temporal_operation,
            project_recall_limit,
            runtime_budget,
        )?;
        let recall_closure = self.recall_closure_with_feature_flags(
            MemoryRecallRequest {
                temporal_operation: request.temporal_operation,
                query: request.user_query.clone(),
                limit: project_recall_limit,
                structured_query_facets: request.structured_query_facets.clone(),
                tool_registry_refs: request.tool_registry_refs.clone(),
            },
            recall_flags,
            RecallReadPurpose::SubjectProjection,
            RuntimeLifecycleTrigger::ProjectionDependency,
            Some(authority),
            subject_soul_selector.cloned(),
        )?;
        let ProductionRecallClosure {
            agent_tool_selection_bindings,
            report: recall_report,
            agent_tool_audit,
            long_term: long_term_recall_closure,
            procedural: procedural_projection_items,
            authority,
            immutable_session,
            runtime_skill_materializer_dispatch,
            subject_soul,
            conversation_key: checkpoint_key,
            compaction_checkpoint: checkpoint,
            subject_working_continuity,
            #[cfg(feature = "nonproduction-replay-harness")]
                p8_no_execution_authority: _,
        } = recall_closure;
        self.runtime_skill_materializer_resolver
            .validate_dispatch_for_operation(
                request.temporal_operation,
                &authority,
                runtime_skill_materializer_dispatch.as_ref(),
            )?;
        if recall_report.governed_public_report.is_some()
            || recall_report.governed_operator_report.is_some()
        {
            return Err(Error::config(
                "memory_projection",
                "projection dependency finalized governed safe reports before render",
            ));
        }
        if recall_report.temporal_operation != request.temporal_operation {
            return Err(Error::config(
                "memory_projection",
                "projection and recall temporal operations differ",
            ));
        }
        immutable_session.validate_for(request.temporal_operation)?;
        validate_materialized_long_term_recall_closure(
            &long_term_recall_closure,
            request.temporal_operation,
            &recall_report.delivery_report,
        )?;
        let recall_procedural_hit_count = recall_report
            .procedural_delivery_reports
            .iter()
            .filter(|report| report.selected)
            .count();
        let graph_used = recall_report.graph_index_report.used;
        let graph_maintenance_required = recall_report.graph_index_report.maintenance_required;
        let graph_read_path_mutation_delta =
            recall_report.graph_index_report.read_path_mutation_delta;
        let user_local_time = crate::local_time::resolve(
            self.config.user_local_time_provider.as_ref(),
            authority.operation_time,
        )?;
        let host_environment = crate::host_environment::resolve(
            self.config.host_environment_provider.as_ref(),
            authority.operation_time,
        )?;
        let context = self.load_projection_context(ProjectionContextInput {
            checkpoint: checkpoint.as_ref(),
            request,
            lifecycle,
            runtime_budget,
            operation_time: authority.operation_time,
            user_local_time: user_local_time.as_ref(),
            host_environment: host_environment.as_ref(),
            subject_soul_selector,
            subject_soul_read: subject_soul.as_ref(),
            subject_working_continuity: subject_working_continuity.as_ref(),
            brief_episodic_pulses: brief_spec.map(|(pulses, _, _)| pulses),
        })?;
        if context.relationship_constitution.is_some()
            && context
                .relationship_constitution_text
                .as_deref()
                .is_none_or(|text| text.trim().is_empty())
        {
            return Err(Error::config(
                "memory_projection",
                "relationship boundaries could not be rendered as complete subject constraints",
            ));
        }
        Ok(LoadedProjectionRecallContext {
            agent_tool_selection_bindings,
            agent_tool_hints: recall_report.agent_tool_hints,
            tool_experience_status: Some(recall_report.tool_experience_status),
            agent_tool_audit: Some(agent_tool_audit),
            agent_skill_hits: recall_report.agent_skill_hits,
            recall_delivery_report: recall_report.delivery_report,
            recall_procedural_hit_count,
            graph_used,
            graph_maintenance_required,
            graph_read_path_mutation_delta,
            long_term_recall_closure,
            procedural_projection_items,
            authority,
            immutable_session,
            subject_soul,
            user_local_time,
            checkpoint_key,
            checkpoint,
            context,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble_runtime_projection_and_attachments(
        &self,
        request: &MemoryProjectionRequest,
        lifecycle: &RuntimeLifecycleReport,
        runtime_budget: &bm_core::budget::RuntimeBudgetReport,
        loaded: &mut LoadedProjectionRecallContext,
        perception_host: Option<&crate::PerceptionHostHandle>,
        brief_spec: Option<(usize, usize, bool)>,
        external_snippets: &[bm_core::memory::ExternalGroundedSnippetV1],
        render_max_chars: usize,
    ) -> Result<AssembledRuntimeProjection> {
        let runtime_awareness = render_runtime_awareness_block(
            self.config.profile,
            request.pressure,
            runtime_budget.resource_snapshot.pressure,
        );
        let runtime_private_context_allowed =
            self.config.privacy_policy.private_plane_projection_allowed
                && lifecycle.admission.private_depth_allowed;
        let perception_capabilities = self.current_perception_capabilities(perception_host)?;
        let inhabited_subject_projection =
            compile_inhabited_subject_projection(InhabitedSubjectProjectionInput {
                context: &loaded.context,
                perception_capabilities: &perception_capabilities,
                mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.as_str(),
                now_secs: loaded.authority.operation_time,
                platform: runtime_awareness_profile_label(self.config.profile),
                // A mounted subject id is not a device identity. No trusted device
                // identity is available on this projection path.
                device_identity: "",
                channel: self.config.scope.channel.as_str(),
                chat_id: self.config.scope.chat_id.as_str(),
                pressure: request.pressure,
                render_budget_chars: render_max_chars,
                runtime_private_context_allowed,
                foreground_disclosure_allowed: false,
                user_query: request.user_query.as_str(),
            });
        let agent_skill_hits = std::mem::take(&mut loaded.agent_skill_hits);
        let agent_skill_projection_budget = render_max_chars.saturating_div(6).clamp(320, 1600);
        let (agent_skill_hints, mut agent_skill_audit) = build_projected_agent_skill_hints(
            &self.config.agent_skill_registry,
            &agent_skill_hits,
            agent_skill_projection_budget,
        );
        let agent_tool_audit = loaded
            .agent_tool_audit
            .take()
            .ok_or_else(|| Error::config("memory_projection", "agent tool audit consumed twice"))?;
        let tool_experience_status = loaded.tool_experience_status.take().ok_or_else(|| {
            Error::config("memory_projection", "tool experience status consumed twice")
        })?;
        let mut agent_tool_selection = AgentToolSelectionReport {
            selection_bindings: std::mem::take(&mut loaded.agent_tool_selection_bindings),
            tool_hints: std::mem::take(&mut loaded.agent_tool_hints),
            tool_experience_status,
            audit: agent_tool_audit,
        };
        let mut runtime_projection = build_llm_runtime_projection_envelope(
            projection_id(self, request),
            &loaded.context,
            &runtime_awareness,
            loaded.user_local_time.as_ref(),
            &inhabited_subject_projection,
            render_max_chars,
        );
        super::conversation_compaction::protect_summary(
            loaded.checkpoint.as_ref(),
            &mut runtime_projection,
        );
        let required_subject_boundaries = [
            runtime_projection
                .boundary_protocol
                .disclosure_rule
                .as_str(),
            runtime_projection.work_integrity.task_goal.as_str(),
            runtime_projection.work_integrity.evidence_ceiling.as_str(),
            runtime_projection
                .work_integrity
                .tool_permission_boundary
                .as_str(),
            runtime_projection.work_integrity.uncertainty_rule.as_str(),
            runtime_projection
                .work_integrity
                .no_obstruction_rule
                .as_str(),
        ];
        if required_subject_boundaries
            .iter()
            .any(|boundary| boundary.trim().is_empty())
        {
            return Err(Error::config(
                "memory_projection",
                "required subject boundaries are unavailable",
            ));
        }
        let include_proc = brief_spec.is_none_or(|(_, _, proc_hints)| proc_hints);
        attach_recall_evidence_capsules_to_runtime_projection(
            &mut runtime_projection,
            &mut loaded.recall_delivery_report,
            render_max_chars,
        );
        if include_proc {
            attach_runtime_skill_projection_materials(
                &mut runtime_projection,
                &mut loaded.procedural_projection_items,
                render_max_chars,
            )?;
            attach_agent_skill_hints_to_runtime_projection(
                &mut runtime_projection,
                agent_skill_hints,
                &mut agent_skill_audit,
                render_max_chars,
            );
            attach_agent_tool_hints_to_runtime_projection(
                &mut runtime_projection,
                agent_tool_selection.tool_hints.clone(),
                &mut agent_tool_selection.audit,
                render_max_chars,
            );
        } else {
            loaded.procedural_projection_items.clear();
            agent_skill_audit.selected.clear();
            agent_tool_selection.audit.selected.clear();
        }
        attach_external_grounded_snippets_to_runtime_projection(
            &mut runtime_projection,
            external_snippets,
            render_max_chars,
        )?;
        let procedural_delivery_reports =
            public_safe_runtime_skill_delivery_views(&loaded.procedural_projection_items)?;
        Ok(AssembledRuntimeProjection {
            inhabited_subject_projection,
            agent_skill_audit,
            agent_tool_selection,
            runtime_projection,
            procedural_delivery_reports,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn build_turn_selection_receipt(
        &self,
        request: &MemoryProjectionRequest,
        operation_time: u64,
        subject_soul: Option<&SubjectSoulVerifiedStoreRead>,
        context: &crate::PromptMemoryContext,
        procedural_projection_items: &[MaterializedRuntimeSkillProjection],
        assembled: &AssembledRuntimeProjection,
        system_memory_block: &str,
        system_memory_block_sha256: &str,
        render_max_chars: usize,
    ) -> Result<Option<bm_core::memory::MemoryTurnProjectionReceiptV2>> {
        let bm_core::memory::ProceduralProjectionBindingV1::Turn { turn_id } = &request.binding
        else {
            return Ok(None);
        };
        use bm_core::memory::{
            MemoryTurnProjectionReceiptV2, ProceduralProjectionIdentityV1, RuntimeSkillSelectionV1,
            StandardAgentSkillSelectionV1,
        };
        let mut receipt = MemoryTurnProjectionReceiptV2 {
            soul_source_admission: subject_soul
                .map(SubjectSoulVerifiedStoreRead::turn_source_admission)
                .transpose()
                .map_err(|error| {
                    Error::config("turn_projection_soul_admission", error.to_string())
                })?
                .flatten(),
            schema_version: bm_core::memory::PROCEDURAL_SELECTION_RECEIPT_SCHEMA_VERSION,
            receipt_ref: String::new(),
            signing_key_id: String::new(),
            issued_at: operation_time,
            expires_at: operation_time.checked_add(24 * 60 * 60).ok_or_else(|| {
                Error::config("procedural_projection_binding", "receipt expiry overflow")
            })?,
            identity: ProceduralProjectionIdentityV1 {
                projection_id: assembled.runtime_projection.projection_id.clone(),
                memory_space_id: self.config.memory_space_id.clone(),
                mounted_subject_id: self.config.scoped_runtime.mounted_subject_id.clone(),
                channel: self.config.scope.channel.clone(),
                chat_id: self.config.scope.chat_id.clone(),
                conversation_id: self.config.scope.conversation_id_or_chat_id().to_string(),
                turn_id: turn_id.clone(),
            },
            applicability: self.procedural_applicability_for_conversation(
                self.config.scope.conversation_id_or_chat_id(),
            )?,
            standard_agent_skills: assembled
                .runtime_projection
                .agent_skill_hints
                .iter()
                .map(|hint| StandardAgentSkillSelectionV1 {
                    package_id: hint.package_id.clone(),
                    package_fingerprint: hint.fingerprint.clone(),
                    package_binding: hint.package_binding().to_string(),
                    scope: hint.scope.clone(),
                    trust: hint.trust,
                })
                .collect(),
            runtime_skills: procedural_projection_items
                .iter()
                .filter(|item| {
                    item.report.rendered
                        && item
                            .plan
                            .owner_binding()
                            .privacy_class
                            .projection_content_allowed()
                })
                .map(|item| RuntimeSkillSelectionV1 {
                    locator: item.plan.locator(),
                    content_digest: item.plan.owner_binding().content_digest.clone(),
                })
                .collect(),
            task_learnings: delivered_task_learning_selections(
                context.task_recall_text.as_deref().unwrap_or_default(),
                &context.task_recall_bindings,
                &assembled.runtime_projection,
                system_memory_block,
                render_max_chars,
            ),
            agent_tool_experiences: assembled
                .agent_tool_selection
                .selection_bindings
                .iter()
                .filter(|binding| {
                    assembled
                        .runtime_projection
                        .agent_tool_hints
                        .iter()
                        .any(|hint| hint.experience_id == binding.experience_owner_id)
                })
                .cloned()
                .collect(),
            selection_digest: String::new(),
            delivery_digest: format!("sha256:{system_memory_block_sha256}"),
            authority_tag: String::new(),
        };
        self.config
            .procedural_selection_signer
            .get()
            .ok_or_else(|| {
                Error::config(
                    crate::store_internal::error::STORE_MEDIUM_CAPACITY_STAGE,
                    "selection signing authority awaits writable storage",
                )
            })?
            .sign(&mut receipt)?;
        Ok(Some(receipt))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_projection_safe_audit_views(
        &self,
        request: &MemoryProjectionRequest,
        lifecycle: &RuntimeLifecycleReport,
        runtime_budget: &bm_core::budget::RuntimeBudgetReport,
        loaded: &LoadedProjectionRecallContext,
        runtime_projection: &LLMRuntimeProjectionEnvelope,
        inhabited_subject_projection: &InhabitedSubjectProjection,
        agent_skill_audit: AgentSkillProjectionAudit,
        agent_tool_audit: AgentToolProjectionAudit,
        system_memory_block: &str,
        delivery_digest_manifest: &MemoryProjectionDeliveryDigestManifest,
        render_max_chars: usize,
    ) -> ProjectionSafeAuditBundle {
        let hit_count = prompt_context_hit_count(&loaded.context)
            .saturating_add(loaded.recall_delivery_report.rendered_capsules.len())
            .saturating_add(loaded.recall_procedural_hit_count)
            .saturating_add(runtime_projection.agent_skill_hints.len())
            .saturating_add(runtime_projection.agent_tool_hints.len());
        let system_memory_chars = system_memory_block.chars().count();
        let projection_audit = build_projection_audit(ProjectionAuditInput {
            runtime: self,
            context: &loaded.context,
            lifecycle,
            render_budget_chars: render_max_chars,
            system_memory_chars,
            injected: !system_memory_block.trim().is_empty(),
            runtime_projection,
            recall_delivery_report: &loaded.recall_delivery_report,
            agent_skill_audit,
            agent_tool_audit,
        });
        let subject_projection = build_subject_projection_report(
            &projection_audit,
            request,
            system_memory_block,
            runtime_projection,
            Some(inhabited_subject_projection),
        );
        let projection_faithfulness = build_projection_faithfulness_check(
            &subject_projection,
            runtime_projection,
            system_memory_block,
        );
        let projection_surfaces = build_projection_surface_set(runtime_projection);
        let private_disclosure_integrity = build_private_disclosure_integrity_report(
            &projection_audit,
            runtime_projection,
            &projection_surfaces,
        );
        let telemetry_payload = [
            ("memory_hit", (hit_count > 0).to_string()),
            ("hit_count", hit_count.to_string()),
            ("system_memory_chars", system_memory_chars.to_string()),
            (
                "projection_source_max_chars",
                runtime_budget
                    .projection_source_budget
                    .context_assembly_max_chars
                    .to_string(),
            ),
            ("projection_render_max_chars", render_max_chars.to_string()),
            ("budget_report_id", runtime_budget.report_id.clone()),
            ("budget_limited_by", runtime_budget.limited_by.join(",")),
            (
                "projection_injected",
                (!system_memory_block.trim().is_empty()).to_string(),
            ),
        ];
        let safe_audit = MemoryProjectionSafeAuditReport {
            projection_id: projection_audit.projection_id.clone(),
            source_budget_chars: projection_audit.source_budget_chars,
            render_budget_chars: projection_audit.render_budget_chars,
            injected: projection_audit.injected,
            truncated: projection_audit.truncated,
            runtime_private_context_allowed: projection_audit
                .private_gate
                .runtime_private_context_allowed,
            foreground_disclosure_allowed: projection_audit
                .private_gate
                .foreground_disclosure_allowed,
            private_gate_reason: projection_audit.private_gate.reason.clone(),
            evidence_ref_count: subject_projection.evidence_refs.len(),
            budget_decision_count: subject_projection.budget_decisions.len(),
            privacy_decision_count: subject_projection.privacy_decisions.len(),
            dropped_candidate_count: subject_projection.dropped_candidates.len(),
            faithfulness_passed: projection_faithfulness.passed,
            unsupported_claim_count: projection_faithfulness.unsupported_claims.len(),
            disclosure_integrity_passed: private_disclosure_integrity.passed,
            raw_private_violation_count: private_disclosure_integrity.raw_private_violation_count,
            graph_used: loaded.graph_used,
            graph_maintenance_required: loaded.graph_maintenance_required,
            graph_read_path_mutation_delta: loaded.graph_read_path_mutation_delta,
            delivery_digest_verified: delivery_digest_manifest.exact_render_match
                && delivery_digest_manifest.integrity_failures.is_empty(),
            delivery_digest_candidate_count: delivery_digest_manifest
                .candidate_receipts
                .len()
                .saturating_add(delivery_digest_manifest.procedural_candidate_receipts.len()),
            agent_skill_selected_count: projection_audit.agent_skills.selected.len(),
            agent_tool_selected_count: projection_audit.agent_tools.selected.len(),
            agent_tool_cold_start_selection_used: projection_audit
                .agent_tools
                .cold_start_selection_used,
            agent_tool_rejection_count: projection_audit.agent_tools.rejected.len(),
        };
        let gateway_audit = MemoryProjectionGatewayAuditView {
            projection_id: projection_audit.projection_id.clone(),
            provider_projection_chars: system_memory_chars,
            block: projection_surfaces.gateway_raw_audit.clone(),
            redacted: projection_surfaces.gateway_raw_audit != system_memory_block
                || !private_disclosure_integrity.redacted_source_ids.is_empty(),
            redacted_source_count: private_disclosure_integrity.redacted_source_ids.len(),
        };
        let recall_delivery = MemoryRecallDeliverySafeView {
            selected_count: loaded.recall_delivery_report.selected_candidate_ids.len(),
            rendered_count: loaded.recall_delivery_report.rendered_capsules.len(),
            redacted_candidate_count: loaded.recall_delivery_report.redacted_candidate_count,
            rendered_chars: loaded.recall_delivery_report.rendered_chars,
            render_growth: loaded.recall_delivery_report.render_growth,
            integrity_failures: loaded.recall_delivery_report.integrity_failures.clone(),
            delivery_drop_reasons: loaded.recall_delivery_report.delivery_drop_reasons.clone(),
        };
        ProjectionSafeAuditBundle {
            telemetry_payload,
            projection_surfaces,
            safe_audit,
            gateway_audit,
            recall_delivery,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_projection_carry_and_visual_replay(
        &self,
        request: &MemoryProjectionRequest,
        long_term_recall_closure: &MaterializedLongTermRecallClosure,
        subject_soul: Option<&SubjectSoulVerifiedStoreRead>,
        checkpoint: Option<&crate::store_internal::compaction::StoredCheckpoint>,
        recall_delivery_report: &MemoryRecallDeliveryReport,
        runtime_projection: &LLMRuntimeProjectionEnvelope,
        context: crate::PromptMemoryContext,
        render_max_chars: usize,
    ) -> Result<bm_core::memory::PromptRuntimeCarry> {
        let mut prompt_carry = context.into_runtime_carry();
        let (ephemeral_messages, ephemeral_source_keys) = self.ephemeral_visual_context()?;
        prompt_carry
            .recent_message_lineage
            .extend(ephemeral_messages.iter().map(|message| {
                bm_core::memory::SessionMessageReplayLineage {
                    message_id: message.message_id.clone(),
                    transcript_ref: None,
                    perception_sources: Vec::new(),
                }
            }));
        prompt_carry.recent_messages.extend(ephemeral_messages);
        if prompt_carry.recent_messages.len() > request.recent_messages_limit {
            let excess = prompt_carry.recent_messages.len() - request.recent_messages_limit;
            prompt_carry.recent_messages.drain(..excess);
            prompt_carry.recent_message_lineage.drain(..excess);
        }
        prompt_carry
            .validate_replay_lineage()
            .map_err(|error| Error::config("visual_replay_lineage", error.to_string()))?;
        let ephemeral_delivered = prompt_carry
            .recent_messages
            .iter()
            .any(|message| message.message_id.starts_with("visual-ephemeral:"));
        if let bm_core::memory::ProceduralProjectionBindingV1::Turn { turn_id } = &request.binding {
            let mut long_term_visual_lineage = prompt_carry.long_term_visual_lineage.clone();
            for capsule in &recall_delivery_report.rendered_capsules {
                if capsule.owner_ref.owner_plane != GovernedMemoryOwnerPlane::LongTerm {
                    continue;
                }
                let state = long_term_recall_closure
                    .owner_states
                    .get(&capsule.owner_ref)
                    .ok_or_else(|| {
                        Error::config(
                            "visual_replay_lineage",
                            "rendered visual owner lacks request-pinned long-term state",
                        )
                    })?;
                let entry = state.projection.material.to_current_projection()?;
                if !entry.perception_sources.is_empty() {
                    long_term_visual_lineage.push(bm_core::memory::LongTermVisualReplayLineage {
                        owner_id: capsule.owner_ref.owner_id.clone(),
                        owner_revision: state.projection.material.owner_revision,
                        perception_sources: entry.perception_sources,
                    });
                }
            }
            let subject_visual_sources = subject_soul
                .and_then(|read| read.selected_material.as_ref())
                .map(|material| {
                    material
                        .source_lineage
                        .iter()
                        .filter_map(|source| match source {
                            bm_core::memory::SubjectSoulSourceRefV1::Perception(source) => {
                                Some(source.clone())
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let mut transcript_lineage = prompt_carry.recent_message_lineage.clone();
            super::conversation_compaction::append_visible_sources(
                checkpoint,
                runtime_projection,
                render_max_chars,
                &mut transcript_lineage,
            )?;
            self.record_visual_projection_replay(
                turn_id,
                &transcript_lineage,
                &long_term_visual_lineage,
                if ephemeral_delivered {
                    &ephemeral_source_keys
                } else {
                    &[]
                },
                &subject_visual_sources,
            )?;
        }
        Ok(prompt_carry)
    }

    pub fn project_safe(&self, request: MemoryProjectionRequest) -> Result<MemoryProjectionReport> {
        self.project_safe_with_options(request, crate::MemoryProjectionOptions::default())
    }
}

struct LoadedProjectionRecallContext {
    agent_tool_selection_bindings: Vec<bm_core::memory::AgentToolExperienceSelectionV1>,
    agent_tool_hints: Vec<bm_core::skills::AgentToolHint>,
    tool_experience_status: Option<bm_core::skills::AgentToolExperienceStatusReport>,
    agent_tool_audit: Option<AgentToolProjectionAudit>,
    agent_skill_hits: Vec<bm_core::skills::AgentSkillRecallHit>,
    recall_delivery_report: MemoryRecallDeliveryReport,
    recall_procedural_hit_count: usize,
    graph_used: bool,
    graph_maintenance_required: bool,
    graph_read_path_mutation_delta: usize,
    long_term_recall_closure: MaterializedLongTermRecallClosure,
    procedural_projection_items: Vec<MaterializedRuntimeSkillProjection>,
    authority: RecallOperationAuthoritySnapshot,
    immutable_session: RecallImmutableSessionBinding,
    subject_soul: Option<SubjectSoulVerifiedStoreRead>,
    user_local_time: Option<crate::UserLocalTimeContext>,
    checkpoint_key: ConversationKey,
    checkpoint: Option<crate::store_internal::compaction::StoredCheckpoint>,
    context: crate::PromptMemoryContext,
}

struct AssembledRuntimeProjection {
    inhabited_subject_projection: InhabitedSubjectProjection,
    agent_skill_audit: AgentSkillProjectionAudit,
    agent_tool_selection: AgentToolSelectionReport,
    runtime_projection: LLMRuntimeProjectionEnvelope,
    procedural_delivery_reports: Vec<ProceduralMemoryDeliveryView>,
}

struct ProjectionSafeAuditBundle {
    telemetry_payload: [(&'static str, String); 8],
    projection_surfaces: MemoryProjectionSurfaceSet,
    safe_audit: MemoryProjectionSafeAuditReport,
    gateway_audit: MemoryProjectionGatewayAuditView,
    recall_delivery: MemoryRecallDeliverySafeView,
}
