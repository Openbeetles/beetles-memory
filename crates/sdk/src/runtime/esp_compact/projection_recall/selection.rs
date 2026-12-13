//! Admit complete items into the provider block before publishing any delivery evidence.
use super::*;
use bm_core::skills::{RuntimeSkillDeliveryDropReason, RuntimeSkillProceduralContent};

#[derive(Default)]
pub(super) struct Selection {
    pub standard: Vec<StandardAgentSkillSelectionV1>,
    pub runtime: Vec<RuntimeSkillSelectionV1>,
    pub delivery: Vec<ProceduralMemoryDeliveryView>,
    pub dropped: usize,
    pub dropped_entries: usize,
    pub truncated: bool,
}

// Count parts before copying. Embedded callers should not buffer discarded material.
fn append_item(block: &mut String, room: &mut usize, header: &mut &str, parts: &[&str]) -> bool {
    let chars = header.chars().count() + parts.iter().map(|p| p.chars().count()).sum::<usize>();
    if chars > *room {
        return false;
    }
    *room -= chars;
    block.push_str(header);
    *header = "";
    for part in parts {
        block.push_str(part);
    }
    true
}

impl MemoryRuntime {
    #[inline(never)]
    pub(super) fn append_memory_and_skill_blocks(
        &self,
        query: &str,
        max_len: usize,
        applicability: Option<&bm_core::memory::ProceduralApplicabilityContextV1>,
        entries: &mut Vec<LongTermMemoryEntry>,
        rskills: &[(RuntimeSkillOwnerLocator, RuntimeSkillOwnerRecord)],
        blocks: (&mut String, &mut String),
    ) -> Box<Selection> {
        let (system, ui) = blocks;
        let mut out = Box::<Selection>::default();
        out.truncated = truncate_esp_block_at_line_boundary(system, max_len);
        let mut room = if out.truncated {
            0
        } else {
            max_len - system.chars().count()
        };
        let mut header = "What I remember and notice:\n";
        let mut ui_header = header;
        entries.retain(|entry| {
            if !append_item(
                system,
                &mut room,
                &mut header,
                &["- I remember (", &entry.topic, "): ", &entry.content, "\n"],
            ) {
                out.dropped_entries += 1;
                return false;
            }
            if entry.privacy.shared_fact_surface_allowed() {
                ui.push_str(ui_header);
                ui_header = "";
                let _ = writeln!(ui, "- {}: {}", entry.topic, entry.content);
            }
            true
        });
        out.dropped = out.dropped_entries;
        out.truncated |= out.dropped > 0;
        let Some(applicability) = applicability else {
            return out;
        };
        let hits = self.visible_agent_skill_hits(query, applicability);
        if !hits.is_empty() {
            let registry = &self.config.agent_skill_registry;
            let (hints, audit) = build_projected_agent_skill_hints(registry, &hits, max_len / 3);
            out.truncated |= audit.budget_limited;
            let mut header = "Methods I can use when permitted:\n";
            for hint in hints {
                if !append_item(
                    system,
                    &mut room,
                    &mut header,
                    &["- ", &hint.name, ": ", &hint.prompt_snippet, "\n"],
                ) {
                    out.truncated = true;
                    continue;
                }
                out.standard.push(StandardAgentSkillSelectionV1 {
                    package_binding: hint.package_binding().to_owned(),
                    package_id: hint.package_id,
                    package_fingerprint: hint.fingerprint,
                    scope: hint.scope,
                    trust: hint.trust,
                });
            }
            out.dropped += hits.len() - out.standard.len();
        }
        let mut header = "Methods I have learned:\n";
        // Scope order is stable (subject first). Before sorting, delivery
        // retains exactly one row per input including budget drops.
        for (index, (locator, rec)) in rskills.iter().enumerate() {
            let duplicate =
                rskills[..index]
                    .iter()
                    .zip(&out.delivery)
                    .any(|((_, prior), delivery)| {
                        delivery.rendered
                            && skill_bytes(&prior.procedural_content)
                                .eq(skill_bytes(&rec.procedural_content))
                    });
            if duplicate {
                out.record_delivery(
                    &rec.content_digest,
                    Some(RuntimeSkillDeliveryDropReason::DuplicateProviderContent),
                );
                continue;
            }
            out.append_runtime_skill(
                system,
                &mut room,
                &mut header,
                locator,
                &rec.procedural_content,
                &rec.content_digest,
            );
        }
        out.delivery
            .compact_sort_by(|a, b| a.candidate_ref.cmp(&b.candidate_ref));
        out
    }
}

fn skill_parts(content: &RuntimeSkillProceduralContent) -> [&str; 5] {
    [
        "- I have learned this method (",
        &content.title,
        "): ",
        &content.procedure,
        "\n",
    ]
}

fn skill_bytes(content: &RuntimeSkillProceduralContent) -> impl Iterator<Item = u8> + '_ {
    skill_parts(content).into_iter().flat_map(str::bytes)
}

impl Selection {
    fn append_runtime_skill(
        &mut self,
        system: &mut String,
        room: &mut usize,
        header: &mut &str,
        locator: &RuntimeSkillOwnerLocator,
        content: &RuntimeSkillProceduralContent,
        digest: &str,
    ) {
        let dropped = if append_item(system, room, header, &skill_parts(content)) {
            self.runtime.push(RuntimeSkillSelectionV1 {
                locator: locator.clone(),
                content_digest: digest.to_owned(),
            });
            None
        } else {
            self.truncated = true;
            Some(RuntimeSkillDeliveryDropReason::RenderBudgetExceeded)
        };
        self.record_delivery(digest, dropped);
    }

    fn record_delivery(&mut self, digest: &str, dropped: Option<RuntimeSkillDeliveryDropReason>) {
        self.dropped += usize::from(dropped.is_some());
        self.delivery.push(ProceduralMemoryDeliveryView {
            candidate_ref: format!(
                "runtime_skill_projection_candidate:sha256:{}",
                domain_separated_sha256("esp_rskill_cand_v1", &[digest.as_bytes()])
            ),
            matched: true,
            selected: true,
            rendered: dropped.is_none(),
            drop_reasons: dropped.into_iter().collect(),
        });
    }
}

#[test]
fn projection_budget_admits_runtime_skill_only_as_a_whole() {
    let mut selected = Selection::default();
    let locator = RuntimeSkillOwnerLocator::try_new(
        bm_core::skills::RuntimeSkillOwningScope::SharedProgram,
        format!("runtime_skill:sha256:{}", "a".repeat(64)),
        1,
    )
    .unwrap();
    let digest = format!("sha256:{}", "b".repeat(64));
    let content = RuntimeSkillProceduralContent {
        title: "marker".into(),
        topic: "sensor".into(),
        summary: "summary".into(),
        procedure: "第一步检查。\n第二步确认。".into(),
    };
    let mut block = String::new();
    let mut room = 64;
    let mut header = "Methods I have learned:\n";
    selected.append_runtime_skill(
        &mut block,
        &mut room,
        &mut header,
        &locator,
        &content,
        &digest,
    );
    assert!(block.is_empty());
    assert!(selected.runtime.is_empty());
    assert!(!selected.delivery[0].rendered);
    assert_eq!(
        selected.delivery[0].drop_reasons,
        [RuntimeSkillDeliveryDropReason::RenderBudgetExceeded]
    );
    assert_eq!(selected.dropped, 1);
    let mut selected = Selection::default();
    room = 128;
    selected.append_runtime_skill(
        &mut block,
        &mut room,
        &mut header,
        &locator,
        &content,
        &digest,
    );
    assert!(block.contains(&content.procedure));
    assert_eq!(selected.runtime[0].locator, locator);
    assert_eq!(selected.runtime[0].content_digest, digest);
    assert!(selected.delivery[0].rendered);
    assert_eq!(selected.dropped, 0);
}
