//! Single-source governance model provider binding specification, immutable snapshot,
//! and revision index types shared across `bm-core`, `bm-sdk`, and `bm-entry`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Error, Result};

use super::post_turn_governance::{is_sha256_digest, push_receipt_field};

pub const POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_NAMESPACE: &str =
    "post_turn_governance_binding_snapshots";
pub const POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_SCHEMA_VERSION: u32 = 1;
pub const POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_NAMESPACE: &str =
    "post_turn_governance_binding_revision_indexes";
pub const POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_SCHEMA_VERSION: u32 = 1;
pub const MAX_POST_TURN_GOVERNANCE_BINDING_REVISIONS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PostTurnGovernanceProviderProtocolV1 {
    OpenAiCompatible,
    OpenAiResponses,
    OllamaNative,
    AnthropicMessages,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GovernanceBindingSpecV1 {
    pub source_owner_id: String,
    pub source_config_id: String,
    pub source_revision: u64,
    pub protocol: PostTurnGovernanceProviderProtocolV1,
    pub endpoint: String,
    pub model_id: String,
    pub credential_reference: Option<String>,
    pub request_timeout_ms: u64,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    pub provider_permission_generation: u64,
}

impl GovernanceBindingSpecV1 {
    pub fn validate(&self) -> Result<()> {
        self.validate_with_stage("post_turn_governance_binding_snapshot")
    }

    pub fn validate_with_stage(&self, stage: &'static str) -> Result<()> {
        if !is_canonical_governance_text(&self.source_owner_id)
            || !is_canonical_governance_text(&self.source_config_id)
            || self.source_revision == 0
            || !is_canonical_governance_text(&self.endpoint)
            || !is_canonical_governance_text(&self.model_id)
            || self
                .credential_reference
                .as_deref()
                .is_some_and(|value| !is_canonical_governance_text(value))
            || self.request_timeout_ms == 0
            || self.max_input_tokens == 0
            || self.max_output_tokens == 0
            || self.provider_permission_generation == 0
        {
            return Err(Error::invalid_input(
                stage,
                "binding identity, revision, endpoint, model, timeout, and budgets must be exact",
            ));
        }
        Ok(())
    }

    pub fn binding_id(&self) -> Result<String> {
        governance_binding_id(&self.source_owner_id, &self.source_config_id)
    }

    pub fn canonical_digest(&self) -> Result<String> {
        if !is_canonical_governance_text(&self.source_owner_id)
            || !is_canonical_governance_text(&self.source_config_id)
        {
            return Err(Error::invalid_input(
                "post_turn_governance_binding_snapshot",
                "binding source identity must be canonical",
            ));
        }
        let mut payload = b"bm-governance-binding-snapshot-v1\0".to_vec();
        for value in [
            self.source_owner_id.as_bytes(),
            self.source_config_id.as_bytes(),
            self.endpoint.as_bytes(),
            self.model_id.as_bytes(),
            self.credential_reference
                .as_deref()
                .unwrap_or("")
                .as_bytes(),
        ] {
            push_receipt_field(&mut payload, value);
        }
        payload.extend_from_slice(&self.source_revision.to_be_bytes());
        payload.push(match self.protocol {
            PostTurnGovernanceProviderProtocolV1::OpenAiCompatible => 1,
            PostTurnGovernanceProviderProtocolV1::OllamaNative => 2,
            PostTurnGovernanceProviderProtocolV1::AnthropicMessages => 3,
            PostTurnGovernanceProviderProtocolV1::OpenAiResponses => 4,
        });
        payload.extend_from_slice(&self.request_timeout_ms.to_be_bytes());
        payload.extend_from_slice(&self.max_input_tokens.to_be_bytes());
        payload.extend_from_slice(&self.max_output_tokens.to_be_bytes());
        payload.extend_from_slice(&self.provider_permission_generation.to_be_bytes());
        Ok(format!("sha256:{:x}", Sha256::digest(payload)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostTurnGovernanceBindingSnapshotV1 {
    pub schema_version: u32,
    pub binding_id: String,
    pub binding_revision: u64,
    pub spec: GovernanceBindingSpecV1,
    pub canonical_digest: String,
    pub created_at: u64,
}

impl PostTurnGovernanceBindingSnapshotV1 {
    pub fn from_spec(spec: GovernanceBindingSpecV1, created_at: u64) -> Result<Self> {
        let binding_id = spec.binding_id()?;
        let binding_revision = spec.source_revision;
        let canonical_digest = spec.canonical_digest()?;
        let snapshot = Self {
            schema_version: POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_SCHEMA_VERSION,
            binding_id,
            binding_revision,
            spec,
            canonical_digest,
            created_at,
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    pub fn storage_key(&self) -> String {
        format!("{}:{}", self.binding_id, self.binding_revision)
    }

    pub fn validate(&self) -> Result<()> {
        self.spec.validate()?;
        if self.schema_version != POST_TURN_GOVERNANCE_BINDING_SNAPSHOT_SCHEMA_VERSION
            || self.binding_id != self.spec.binding_id()?
            || self.binding_revision == 0
            || self.binding_revision != self.spec.source_revision
            || self.created_at == 0
            || self.canonical_digest != self.spec.canonical_digest()?
        {
            return Err(Error::invalid_input(
                "post_turn_governance_binding_snapshot",
                "binding snapshot identity, source, budgets, or digest is invalid",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostTurnGovernanceBindingRevisionRefV1 {
    pub binding_revision: u64,
    pub canonical_digest: String,
    pub created_at: u64,
    pub referenced: bool,
}

impl PostTurnGovernanceBindingRevisionRefV1 {
    pub fn from_snapshot(snapshot: &PostTurnGovernanceBindingSnapshotV1) -> Self {
        Self {
            binding_revision: snapshot.binding_revision,
            canonical_digest: snapshot.canonical_digest.clone(),
            created_at: snapshot.created_at,
            referenced: false,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.binding_revision == 0
            || !is_sha256_digest(&self.canonical_digest)
            || self.created_at == 0
        {
            return Err(Error::invalid_input(
                "post_turn_governance_binding_revision_ref",
                "binding revision reference is invalid",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostTurnGovernanceBindingRevisionIndexV1 {
    pub schema_version: u32,
    pub binding_id: String,
    pub source_owner_id: String,
    pub source_config_id: String,
    pub revisions: Vec<PostTurnGovernanceBindingRevisionRefV1>,
    pub index_revision: u64,
    pub updated_at: u64,
}

impl PostTurnGovernanceBindingRevisionIndexV1 {
    pub fn empty(snapshot: &PostTurnGovernanceBindingSnapshotV1) -> Self {
        Self {
            schema_version: POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_SCHEMA_VERSION,
            binding_id: snapshot.binding_id.clone(),
            source_owner_id: snapshot.spec.source_owner_id.clone(),
            source_config_id: snapshot.spec.source_config_id.clone(),
            revisions: Vec::new(),
            index_revision: 1,
            updated_at: snapshot.created_at,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != POST_TURN_GOVERNANCE_BINDING_REVISION_INDEX_SCHEMA_VERSION
            || self.binding_id
                != governance_binding_id(&self.source_owner_id, &self.source_config_id)?
            || self.revisions.is_empty()
            || self.revisions.len() > MAX_POST_TURN_GOVERNANCE_BINDING_REVISIONS
            || self.index_revision == 0
            || self.updated_at == 0
        {
            return Err(Error::invalid_input(
                "post_turn_governance_binding_revision_index",
                "binding revision index identity, capacity, or revision is invalid",
            ));
        }
        let mut previous = 0_u64;
        for revision in &self.revisions {
            revision.validate()?;
            if revision.binding_revision <= previous {
                return Err(Error::invalid_input(
                    "post_turn_governance_binding_revision_index",
                    "binding revisions must be unique and ascending",
                ));
            }
            previous = revision.binding_revision;
        }
        Ok(())
    }
}

fn governance_binding_id(source_owner_id: &str, source_config_id: &str) -> Result<String> {
    if !is_canonical_governance_text(source_owner_id)
        || !is_canonical_governance_text(source_config_id)
    {
        return Err(Error::invalid_input(
            "post_turn_governance_binding_snapshot",
            "binding source identity must be canonical",
        ));
    }
    let mut payload = b"bm-governance-binding-owner-v1\0".to_vec();
    push_receipt_field(&mut payload, source_owner_id.as_bytes());
    push_receipt_field(&mut payload, source_config_id.as_bytes());
    Ok(format!("govbind1:{:x}", Sha256::digest(payload)))
}

fn is_canonical_governance_text(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.chars().count() <= 2048
        && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec(protocol: PostTurnGovernanceProviderProtocolV1) -> GovernanceBindingSpecV1 {
        GovernanceBindingSpecV1 {
            source_owner_id: "owner-1".to_string(),
            source_config_id: "config-1".to_string(),
            source_revision: 1,
            protocol,
            endpoint: "https://api.example.com/v1".to_string(),
            model_id: "gpt-5.4-mini".to_string(),
            credential_reference: Some("OPENAI_API_KEY".to_string()),
            request_timeout_ms: 10_000,
            max_input_tokens: 4096,
            max_output_tokens: 1024,
            provider_permission_generation: 1,
        }
    }

    #[test]
    fn governance_binding_spec_matches_hardcoded_golden_vectors() {
        let cases = [
            (
                PostTurnGovernanceProviderProtocolV1::OpenAiCompatible,
                "sha256:7b807dd66dc245aee558e3fe7e927634734cb22c8d42aae83fbff35e79dcae6a",
            ),
            (
                PostTurnGovernanceProviderProtocolV1::OllamaNative,
                "sha256:6e476468fe307ceac4f2b2b6dc07964ee24e76b2ff2a6d2d9846e221555deef3",
            ),
            (
                PostTurnGovernanceProviderProtocolV1::AnthropicMessages,
                "sha256:3431ebfead776b07ac9869fcf7b4feac90a7954aaea0d7140d36ea383e42b4b4",
            ),
            (
                PostTurnGovernanceProviderProtocolV1::OpenAiResponses,
                "sha256:bb4060ccca9a61c1220d75e4eed4a8c6c6f0ec232aa286f1f56c2fcf0db8f051",
            ),
        ];
        let expected_id =
            "govbind1:d5d9604a96def59337ae1f1ab87353d6d859757ee13e54df04ab355c45c24929";
        for (protocol, expected_digest) in cases {
            let spec = sample_spec(protocol);
            assert_eq!(spec.binding_id().expect("binding id"), expected_id);
            assert_eq!(
                spec.canonical_digest().expect("canonical digest"),
                expected_digest
            );
            let snap =
                PostTurnGovernanceBindingSnapshotV1::from_spec(spec, 100).expect("valid snapshot");
            assert_eq!(snap.binding_id, expected_id);
            assert_eq!(snap.canonical_digest, expected_digest);
        }
    }

    #[test]
    fn governance_binding_snapshot_rejects_outer_and_inner_unknown_fields() {
        let snap = PostTurnGovernanceBindingSnapshotV1::from_spec(
            sample_spec(PostTurnGovernanceProviderProtocolV1::OpenAiCompatible),
            100,
        )
        .expect("snapshot");
        let mut outer = serde_json::to_value(&snap).expect("to value");
        outer
            .as_object_mut()
            .expect("outer object")
            .insert("unexpectedOuter".to_string(), serde_json::json!(true));
        assert!(serde_json::from_value::<PostTurnGovernanceBindingSnapshotV1>(outer).is_err());

        let mut inner = serde_json::to_value(&snap).expect("to value");
        inner["spec"]
            .as_object_mut()
            .expect("inner spec object")
            .insert("unexpectedInner".to_string(), serde_json::json!(true));
        assert!(serde_json::from_value::<PostTurnGovernanceBindingSnapshotV1>(inner).is_err());
    }

    #[test]
    fn governance_binding_spec_validate_with_stage_preserves_caller_stage() {
        let mut bad = sample_spec(PostTurnGovernanceProviderProtocolV1::OpenAiCompatible);
        bad.model_id = "  padded  ".to_string();
        let err_core = bad.validate().expect_err("must reject padded model_id");
        assert_eq!(err_core.stage(), "post_turn_governance_binding_snapshot");
        let err_learning = bad
            .validate_with_stage("memory_learning_binding")
            .expect_err("must reject with custom stage");
        assert_eq!(err_learning.stage(), "memory_learning_binding");
    }
}
