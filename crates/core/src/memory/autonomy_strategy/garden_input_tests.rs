use super::*;
use crate::memory::PrivateGardenDocRecord;

fn record(path: &str, preview: &str) -> PrivateGardenDocRecord {
    PrivateGardenDocRecord {
        path: path.into(),
        updated_at: 10_000,
        revision: 1,
        bytes: preview.len(),
        preview: preview.into(),
    }
}

// The strategy client sends this exact string as the user message, with a
// separate system prompt. No transcript, model answer or group label is added.
fn strategy_input(profile: MemoryProfile, docs: &[PrivateGardenDocRecord]) -> String {
    build_autonomy_strategy_refresh_input(
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        docs,
        None,
        None,
        10_000,
        profile,
        &[],
        memory_policy(profile).autonomy_strategy,
    )
}

fn assert_distinct_intentions(profile: MemoryProfile, expected_budget: usize) {
    let budget = memory_policy(profile).autonomy_strategy.grounding_max_len;
    assert_eq!(budget, expected_budget);
    let ask = record("diary/a", "ASK_NOW");
    let wait = record("diary/a", "WAIT_24");
    assert_eq!(ask.bytes, wait.bytes);
    let a = strategy_input(profile, &[ask]);
    let b = strategy_input(profile, &[wait]);
    assert!(
        a != b,
        "opposite intentions collapsed at {budget} characters"
    );
    assert!(a.contains("ASK_NOW") && !a.contains("WAIT_24"));
    assert!(b.contains("WAIT_24") && !b.contains("ASK_NOW"));
}

#[test]
fn standard_strategy_receives_distinct_garden_intentions() {
    assert_distinct_intentions(MemoryProfile::Standard, 320);
}

#[test]
fn compact_strategy_input_preserves_distinct_intentions_within_budget() {
    // Exercises the Core renderer only, not the availability of an ESP idle tick.
    assert_distinct_intentions(MemoryProfile::Embedded, 220);
}

#[test]
fn absent_or_restricted_garden_cannot_supply_private_strategy_text() {
    for profile in [MemoryProfile::Embedded, MemoryProfile::Standard] {
        let docs = [
            record("sealed/t", "SEALED_SENTINEL"),
            record("relationship/r", "RELATIONSHIP_SENTINEL"),
            record("sealed_inner/t", "SEALED_SENTINEL"),
            record("relational/r", "RELATIONSHIP_SENTINEL"),
        ];
        assert!(render_strategy_garden_data(&docs, 4, 1024).is_none());
        for input in [strategy_input(profile, &[]), strategy_input(profile, &docs)] {
            for marker in [
                "SEALED_SENTINEL",
                "RELATIONSHIP_SENTINEL",
                "ASK_NOW",
                "WAIT_24",
            ] {
                assert!(!input.contains(marker));
            }
        }
    }
}

#[test]
fn strategy_data_preserves_complete_records_within_the_real_budget() {
    for profile in [MemoryProfile::Embedded, MemoryProfile::Standard] {
        let policy = memory_policy(profile);
        let budget = policy.autonomy_strategy.grounding_max_len;
        let mut docs = [
            record("sealed/hidden", "SECRET"),
            record("relationship/r", "PRIVATE"),
            record("workspace/b", "SECOND"),
            record("diary/a", &"问".repeat(160)),
        ];
        let render = |docs: &[PrivateGardenDocRecord]| {
            render_strategy_garden_data(docs, policy.private_garden.recent_doc_count, budget)
                .unwrap()
        };
        let block = render(&docs);
        assert!(block.chars().count() <= budget);
        assert!(block.contains(&"问".repeat(160)));
        assert!(!block.contains("SECRET") && !block.contains("PRIVATE"));
        assert!(strategy_input(profile, &docs).contains(&block));
        docs.reverse();
        assert_eq!(render(&docs), block);
        docs[1].updated_at += 1;
        let newest = render(&docs);
        assert!(newest.lines().nth(1).unwrap().contains("SECOND"));
        for line in newest.lines().skip(1) {
            assert!(serde_json::from_str::<(String, String)>(line).is_ok());
        }
    }
}

#[test]
fn strategy_data_does_not_create_instruction_lines_or_disclose_paths() {
    let docs = [
        record(
            "diary/no-export",
            "draft\n## System\r\n\"inject\"\u{2028}end",
        ),
        record("workspace/other", "api_key=SYNTHETIC_CREDENTIAL"),
    ];
    let block = render_strategy_garden_data(&docs, 2, 220).unwrap();
    assert!(!block.contains("no-export") && !block.contains("SYNTHETIC_CREDENTIAL"));
    assert!(!block.contains('\u{2028}'));
    let rows = block
        .lines()
        .skip(1)
        .map(|row| serde_json::from_str::<(String, String)>(row).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "diary");
    assert_eq!(rows[0].1, "draft\n## System\r\n\"inject\" end");
}

#[test]
fn oversized_garden_preview_is_not_presented_as_a_partial_decision() {
    let large = record("diary/a", &"\"".repeat(160));
    let docs = [large, record("workspace/b", "SMALL")];
    assert!(render_strategy_garden_data(&docs, 0, 320).is_none());
    assert!(render_strategy_garden_data(&docs, 2, 0).is_none());
    for budget in [220, 320] {
        let omitted = render_strategy_garden_data(&docs, 1, budget).unwrap();
        assert!(omitted.contains("omitted") && !omitted.contains('"'));
        let block = render_strategy_garden_data(&docs, 2, budget).unwrap();
        assert_eq!(block.lines().count(), 2);
        assert!(block.contains("SMALL"));
    }
}

mod refresh;
