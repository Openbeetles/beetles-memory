use super::*;

pub(crate) fn scoped_projection_root_addresses(
    json_namespaces: &[String],
    scope: &crate::StoreScopedProjectionScope,
) -> Result<Vec<(String, String)>> {
    let namespaces = json_namespaces
        .iter()
        .map(String::as_str)
        .collect_btree_set();
    let mut addresses = BTreeSet::new();
    let runtime_skill_selected = namespaces.contains(RUNTIME_SKILL_RECORD_NAMESPACE)
        || namespaces.contains(RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE);
    if runtime_skill_selected {
        if !namespaces.contains(RUNTIME_SKILL_RECORD_NAMESPACE)
            || !namespaces.contains(RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE)
        {
            return Err(Error::config(
                "store_scoped_projection",
                "runtime-skill projection requires its scope manifest and owner-record namespaces",
            ));
        }
        addresses.insert((
            RUNTIME_SKILL_SCOPE_MANIFEST_NAMESPACE.to_string(),
            runtime_skill_scope_manifest_key(
                &scope.memory_space_id,
                &scope.runtime_skill_owning_scope(),
            )?,
        ));
    }
    let Some(mounted_subject_id) = scope.mounted_subject_id() else {
        return Ok(addresses.into_iter().collect());
    };
    let experience_namespaces = [
        AGENT_TOOL_EXPERIENCE_MATERIAL_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_HEAD_NAMESPACE,
        AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE,
    ];
    if experience_namespaces
        .iter()
        .any(|namespace| namespaces.contains(namespace))
    {
        if !experience_namespaces
            .iter()
            .all(|namespace| namespaces.contains(namespace))
        {
            return Err(Error::config(
                "store_scoped_projection",
                "Agent Tool projection requires material, head, and scope namespaces",
            ));
        }
        addresses.insert((
            AGENT_TOOL_EXPERIENCE_SCOPE_MANIFEST_NAMESPACE.into(),
            agent_tool_experience_scope_manifest_key(
                &scope.memory_space_id,
                &AgentToolExperienceOwningScopeV1::Subject {
                    mounted_subject_id: mounted_subject_id.to_string(),
                },
            )?,
        ));
    }
    let long_term_owner_id = scope.memory_space_id.as_str();
    let long_term_selected = namespaces.contains(LONG_TERM_VERSION_MATERIAL_NAMESPACE)
        || namespaces.contains(LONG_TERM_HEAD_MANIFEST_NAMESPACE)
        || namespaces.contains(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE);
    if long_term_selected {
        if !namespaces.contains(LONG_TERM_VERSION_MATERIAL_NAMESPACE)
            || !namespaces.contains(LONG_TERM_HEAD_MANIFEST_NAMESPACE)
            || !namespaces.contains(LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE)
        {
            return Err(Error::config(
                "store_scoped_projection",
                "long-term projection requires scope-manifest, head-manifest, and material namespaces",
            ));
        }
        addresses.insert((
            LONG_TERM_VERSION_SCOPE_MANIFEST_NAMESPACE.to_string(),
            long_term_version_scope_manifest_key(&scope.memory_space_id, long_term_owner_id)?,
        ));
    }
    if namespaces.contains(MEMORY_FACET_POSTING_NAMESPACE) {
        for facet_scope_id in [long_term_owner_id, mounted_subject_id] {
            addresses.insert((
                MEMORY_FACET_POSTING_NAMESPACE.to_string(),
                memory_facet_manifest_key(&scope.memory_space_id, facet_scope_id)
                    .map_err(|error| Error::config("store_scoped_projection", error.to_string()))?,
            ));
        }
    }
    if namespaces.contains("memory_graph_manifests") {
        addresses.insert((
            "memory_graph_manifests".to_string(),
            memory_graph_scope_manifest_key(&scope.memory_space_id, mounted_subject_id),
        ));
    }
    if namespaces.contains(GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE) {
        addresses.insert((
            GOVERNED_EVIDENCE_SOURCE_CLAIM_MANIFEST_NAMESPACE.to_string(),
            governed_evidence_source_claim_manifest_key(
                &scope.memory_space_id,
                mounted_subject_id,
            )?,
        ));
    }
    if namespaces.contains(CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE) {
        addresses.insert((
            CONTROL_PLANE_SCOPE_MANIFEST_NAMESPACE.to_string(),
            control_plane_scope_manifest_key(&scope.memory_space_id, long_term_owner_id)?,
        ));
    }
    let transcript_query_selected = [
        TRANSCRIPT_CATALOG_HEAD_NAMESPACE,
        TRANSCRIPT_CATALOG_STATE_NAMESPACE,
        crate::store_internal::message_index::NAMESPACE,
        TRANSCRIPT_QUERY_KEYRING_NAMESPACE,
    ]
    .into_iter()
    .any(|namespace| namespaces.contains(namespace));
    if transcript_query_selected {
        addresses.insert((
            TRANSCRIPT_CATALOG_STATE_NAMESPACE.to_string(),
            catalog_state_key(&scope.memory_space_id, mounted_subject_id, None),
        ));
        addresses.insert((
            TRANSCRIPT_QUERY_KEYRING_NAMESPACE.to_string(),
            keyring_key(&scope.memory_space_id),
        ));
    }
    Ok(addresses.into_iter().collect())
}
