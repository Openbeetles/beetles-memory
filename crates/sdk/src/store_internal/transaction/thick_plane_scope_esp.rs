use bm_core::{Error, Result};

use super::{
    StoreGovernedEvidenceExactReadRequest, StoreGovernedEvidenceExactReadResult,
    StoreImmutableReadSession,
};
use crate::{StoreScopedProjectionReplaceRequest, StoreScopedProjectionScope};

#[allow(dead_code)]
pub fn read_governed_evidence_exact_in_session(
    _session: &mut dyn StoreImmutableReadSession,
    _request: &StoreGovernedEvidenceExactReadRequest,
) -> Result<StoreGovernedEvidenceExactReadResult> {
    Err(Error::config_code(
        "governed_evidence_exact_read",
        "unsupported_plane_on_esp",
    ))
}

pub(super) fn thick_plane_json_belongs_to_scope(
    _namespace: &str,
    _key: &str,
    _value: &serde_json::Value,
    _scope: &StoreScopedProjectionScope,
    _mounted_subject_id: &str,
    _long_term_owner_id: &str,
) -> Option<bool> {
    None
}

pub(crate) fn validate_visual_archive_import_against_live(
    request: &StoreScopedProjectionReplaceRequest,
    _read_json: impl FnMut(&str, &str) -> Result<Option<serde_json::Value>>,
) -> Result<()> {
    if request
        .json_docs
        .iter()
        .any(|d| d.namespace == super::super::perception::PERCEPTION_EPISODE_NAMESPACE)
    {
        return Err(Error::config_code(
            "visual_archive_import",
            "unsupported_plane_on_esp",
        ));
    }
    Ok(())
}

pub(super) fn append_thick_scoped_projection_addresses(
    _namespace: &str,
    _key: &str,
    _value: &serde_json::Value,
    _scope: &StoreScopedProjectionScope,
    _namespaces: &std::collections::BTreeSet<&str>,
    _addresses: &mut std::collections::BTreeSet<(String, String)>,
) -> Result<bool> {
    Ok(false)
}

pub(crate) fn scoped_long_term_addresses_from_facet_docs(
    _scoped_json: &std::collections::BTreeMap<(String, String), serde_json::Value>,
    _scope: &StoreScopedProjectionScope,
) -> Result<Vec<(String, String)>> {
    Ok(Vec::new())
}
