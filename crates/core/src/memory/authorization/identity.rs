use crate::compact_runtime::digest::{digest_json_parts_hex, encode_hex_32};
use crate::memory::{LongTermMemoryKind, MemorySpaceId, SubjectId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{canonical, require, Decision, DenyReason};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubjectRef {
    pub space_id: MemorySpaceId,
    pub subject_id: SubjectId,
    pub incarnation: u64,
}

impl SubjectRef {
    pub fn new(
        space_id: impl Into<String>,
        subject_id: impl Into<String>,
        incarnation: u64,
    ) -> Decision<Self> {
        let value = Self {
            space_id: space_id.into(),
            subject_id: subject_id.into(),
            incarnation,
        };
        value.validate()?;
        Ok(value)
    }

    pub fn validate(&self) -> Decision<()> {
        require(
            canonical(&self.space_id) && canonical(&self.subject_id) && self.incarnation != 0,
            DenyReason::InvalidIdentity,
        )
    }

    /// Opaque, bounded owner component for physical keys. Never an authorization grant.
    pub fn storage_subject_id(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(b"bm/subject-instance/1");
        for component in [&self.space_id, &self.subject_id] {
            hash.update((component.len() as u64).to_be_bytes());
            hash.update(component.as_bytes());
        }
        hash.update(self.incarnation.to_be_bytes());
        encode_hex_32(&hash.finalize().into())
    }

    pub(super) fn in_space(&self, space: &str) -> Decision<()> {
        self.validate()?;
        require(self.space_id == space, DenyReason::InvalidIdentity)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelationshipRef {
    pub id: String,
    pub from: SubjectRef,
    pub to: SubjectRef,
    pub revision: u64,
}

impl RelationshipRef {
    pub fn validate(&self) -> Decision<()> {
        self.from.validate()?;
        self.to.in_space(&self.from.space_id)?;
        require(
            canonical(&self.id) && self.revision > 0 && self.from != self.to,
            DenyReason::InvalidIdentity,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Compartment {
    Account(SubjectRef),
    Relationship(RelationshipRef),
    Conversation {
        participant: SubjectRef,
        channel_id: String,
        conversation_id: String,
    },
    Personal(SubjectRef),
}

impl Compartment {
    pub(super) fn validate(&self, mounted: &SubjectRef) -> Decision<()> {
        match self {
            Self::Account(actor) => actor.in_space(&mounted.space_id),
            Self::Personal(actor) => require(actor == mounted, DenyReason::InvalidIdentity),
            Self::Relationship(edge) => {
                edge.validate()?;
                require(
                    &edge.from == mounted || &edge.to == mounted,
                    DenyReason::InvalidIdentity,
                )
            }
            Self::Conversation {
                participant,
                channel_id,
                conversation_id,
            } => {
                participant.in_space(&mounted.space_id)?;
                require(
                    canonical(channel_id) && canonical(conversation_id),
                    DenyReason::InvalidIdentity,
                )
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Partition {
    Private {
        subject: SubjectRef,
        compartment: Compartment,
    },
    Selected {
        sharing_domain_id: String,
    },
    Space {
        space_id: String,
    },
}

impl Partition {
    pub fn validate(&self, space: &str) -> Decision<()> {
        require(canonical(space), DenyReason::InvalidIdentity)?;
        match self {
            Self::Private {
                subject,
                compartment,
            } => {
                subject.in_space(space)?;
                compartment.validate(subject)
            }
            Self::Selected { sharing_domain_id } => {
                require(canonical(sharing_domain_id), DenyReason::InvalidIdentity)
            }
            Self::Space { space_id } => require(space_id == space, DenyReason::InvalidIdentity),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AboutRef {
    Subject(SubjectRef),
    Relationship(RelationshipRef),
    Entity(String),
    Conversation {
        participant: SubjectRef,
        channel_id: String,
        conversation_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FactSlot {
    pub space_id: MemorySpaceId,
    pub partition: Partition,
    pub isolation_key: String,
    pub about_ref: AboutRef,
    pub kind: LongTermMemoryKind,
    pub normalized_topic: String,
}

impl FactSlot {
    /// A single private compartment. More restrictive inputs must also bind
    /// their immutable controllers and original constraints in the isolation key.
    pub fn private(
        subject: SubjectRef,
        compartment: Compartment,
        kind: LongTermMemoryKind,
        normalized_topic: impl Into<String>,
    ) -> Decision<Self> {
        let about_ref = match &compartment {
            Compartment::Account(actor) | Compartment::Personal(actor) => {
                AboutRef::Subject(actor.clone())
            }
            Compartment::Relationship(edge) => AboutRef::Relationship(edge.clone()),
            Compartment::Conversation {
                participant,
                channel_id,
                conversation_id,
            } => AboutRef::Conversation {
                participant: participant.clone(),
                channel_id: channel_id.clone(),
                conversation_id: conversation_id.clone(),
            },
        };
        let space_id = subject.space_id.clone();
        let partition = Partition::Private {
            subject,
            compartment,
        };
        let isolation_key = digest_json_parts_hex(&[&"bm/private-isolation/1", &partition])
            .map_err(|_| DenyReason::InvalidContract)?;
        let slot = Self {
            space_id,
            partition,
            isolation_key,
            about_ref,
            kind,
            normalized_topic: normalized_topic.into(),
        };
        slot.validate()?;
        Ok(slot)
    }

    pub fn validate(&self) -> Decision<()> {
        self.partition.validate(&self.space_id)?;
        require(
            is_digest(&self.isolation_key) && canonical(&self.normalized_topic),
            DenyReason::InvalidContract,
        )?;
        match &self.about_ref {
            AboutRef::Subject(s) => s.in_space(&self.space_id),
            AboutRef::Entity(id) => require(canonical(id), DenyReason::InvalidIdentity),
            AboutRef::Relationship(edge) => {
                edge.validate()?;
                edge.from.in_space(&self.space_id)
            }
            AboutRef::Conversation {
                participant,
                channel_id,
                conversation_id,
            } => {
                participant.in_space(&self.space_id)?;
                require(
                    canonical(channel_id) && canonical(conversation_id),
                    DenyReason::InvalidIdentity,
                )
            }
        }
    }

    pub fn fact_id(&self) -> Decision<String> {
        self.validate()?;
        let mut hash = Sha256::new();
        let mut field = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        };
        field(b"bm/fact-slot/1");
        field(self.space_id.as_bytes());
        field(
            &crate::compact_runtime::json::to_vec(&self.partition)
                .map_err(|_| DenyReason::InvalidContract)?,
        );
        field(self.isolation_key.as_bytes());
        field(
            &crate::compact_runtime::json::to_vec(&self.about_ref)
                .map_err(|_| DenyReason::InvalidContract)?,
        );
        field(self.kind.label().as_bytes());
        field(self.normalized_topic.as_bytes());
        Ok(format!("ltm-{}", encode_hex_32(&hash.finalize().into())))
    }
}

pub(super) fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
