#![cfg(all(feature = "sqlite-store", feature = "nonproduction-replay-harness"))]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use bm_core::feature_gate::ProfileId;
use bm_core::memory::{
    LongTermMemoryConfidence, LongTermMemoryFreshness, LongTermMemorySlot, SubjectScopedRuntime,
};
use bm_core::skills::{AgentToolDescriptor, AgentToolRegistrySnapshot};
use bm_sdk::{
    LongTermMemoryDraft, LongTermMemoryKind, LongTermMemoryProvenance, LongTermMemorySourceScope,
    MemoryCapabilityPolicy, MemoryClock, MemoryEvidenceAuthority, MemoryIdentity,
    MemoryPrivacyClass, MemoryPrivacyPolicy, MemoryProjectionRequest, MemoryRecallRequest,
    MemoryRecallTemporalOperation, MemoryRuntime, MemoryScope, MemoryStoreHandle,
    MemorySubjectVisibilityPolicy, MemoryWriteRequest, NoopMemoryAuditSink,
    ParsedLongTermMemoryExtraction, PressureLevel, ProceduralProjectionBindingV1,
    RuntimeLifecycleModeInput, StoreBackendConfig,
};

const OWNER: &str = "cjk-stress-owner";
const AGENT: &str = "cjk-stress-agent";
const CHANNEL: &str = "sdk.direct";
const CHAT: &str = "chat-cjk-stress";

struct FixedClock(u64);
impl MemoryClock for FixedClock {
    fn now_secs(&self) -> u64 {
        self.0
    }
}

fn embedded_desktop_profile() -> ProfileId {
    #[cfg(target_os = "macos")]
    {
        ProfileId::DesktopMacosEmbeddedSdk
    }
    #[cfg(target_os = "windows")]
    {
        ProfileId::DesktopWindowsEmbeddedSdk
    }
    #[cfg(target_os = "linux")]
    {
        ProfileId::DesktopLinuxEmbeddedSdk
    }
}

fn temp_db_path(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bm-cjk-stress-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir.join("memory.db")
}

fn tool_registry() -> AgentToolRegistrySnapshot {
    AgentToolRegistrySnapshot::compact(
        "cjk-stress-tools",
        "host",
        vec![AgentToolDescriptor::compact(
            "extract",
            "Extract",
            "schema-v1",
        )],
        1_800_000_000,
    )
}

fn open_default_embedded_runtime(handle: MemoryStoreHandle, clock_secs: u64) -> MemoryRuntime {
    let scoped = SubjectScopedRuntime::single_agent_default(OWNER, AGENT, None).unwrap();
    MemoryRuntime::builder()
        .identity(MemoryIdentity::new(AGENT, OWNER).unwrap())
        .scope(MemoryScope::new(CHANNEL, CHAT).unwrap())
        .scoped_runtime(scoped)
        .store(handle)
        .clock(Arc::new(FixedClock(clock_secs)))
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .agent_tool_registry(tool_registry())
        .build()
        .expect("build default DesktopMacosEmbeddedSdk runtime without budget tampering")
}

fn make_draft(
    kind: LongTermMemoryKind,
    topic: &str,
    content: &str,
    keywords: &[&str],
    privacy: MemoryPrivacyClass,
    observed_at: u64,
    rev: u64,
) -> LongTermMemoryDraft {
    LongTermMemoryDraft {
        kind,
        topic: topic.to_string(),
        content: content.to_string(),
        keywords: keywords.iter().map(|s| (*s).to_string()).collect(),
        privacy,
        source_chat_id: Some(CHAT.to_string()),
        source_type: None,
        source_scope: Some(LongTermMemorySourceScope::User),
        subject_visibility: MemorySubjectVisibilityPolicy::AllSubjects,
        provenance: LongTermMemoryProvenance::new(MemoryEvidenceAuthority::UserAsserted),
        confidence: Some(LongTermMemoryConfidence::High),
        freshness: Some(LongTermMemoryFreshness::Stable),
        stale_hint: None,
        evidence_count: None,
        observed_at: Some(observed_at),
        source_revision: Some(rev),
        supporting_citations: vec![format!("turn:{rev}:{topic}")],
        canonical_entities: Vec::new(),
        governed_evidence_refs: Vec::new(),
    }
}

fn recall_and_project(runtime: &MemoryRuntime, query: &str) -> (Vec<String>, String) {
    let report = runtime
        .recall(MemoryRecallRequest {
            temporal_operation: MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            query: query.to_string(),
            limit: 10,
            tool_registry_refs: Vec::new(),
        })
        .expect("recall must succeed");
    let capsules: Vec<String> = report
        .delivery_report
        .rendered_capsules
        .iter()
        .map(|c| c.content.clone())
        .collect();
    let projection = runtime
        .project(MemoryProjectionRequest {
            binding: ProceduralProjectionBindingV1::Preview,
            temporal_operation: MemoryRecallTemporalOperation::Current,
            structured_query_facets: Vec::new(),
            user_query: query.to_string(),
            system_max_len: 4096,
            recent_messages_limit: 4,
            pressure: PressureLevel::Normal,
            mode_input: RuntimeLifecycleModeInput::default(),
            tool_registry_refs: Vec::new(),
        })
        .expect("project must succeed");
    (
        capsules,
        projection
            .provider_payload()
            .system_memory_block()
            .to_string(),
    )
}

#[test]
fn s1_chinese_retrieval_meets_accuracy_and_single_char_gates_under_default_embedded_profile() {
    let db_path = temp_db_path("s1");
    let config = StoreBackendConfig::sqlite(&db_path, embedded_desktop_profile()).expect("config");
    let handle = MemoryStoreHandle::open(config).expect("open");
    let runtime = open_default_embedded_runtime(handle, 1_800_000_000);

    let mut write_errors = 0usize;
    // 80 Chinese noise entries written in batches of 4.
    for batch_idx in 0..20usize {
        let mut upserts = Vec::new();
        for offset in 0..4usize {
            let i = batch_idx * 4 + offset;
            upserts.push(make_draft(
                LongTermMemoryKind::Fact,
                &format!("常规记录/日常备忘_{i:02}"),
                &format!("常规日程编号{i:02}：周中例行整理文档、归档票据并核对周报进度。"),
                &[],
                MemoryPrivacyClass::SharedWithSubject,
                1_800_000_000 + i as u64,
                1,
            ));
        }
        if runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts,
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .is_err()
        {
            write_errors += 1;
        }
    }

    // 30 Chinese target facts (including explicit single-char keywords for 茶 / 猫 / 酒).
    let targets: &[(&str, &str, &[&str], &str, &str)] = &[
        (
            "饮品偏好/龙井茶",
            "每天下午固定冲泡明前西湖龙井茶，水温控制在八十五度。",
            &["茶"],
            "我平时下午喝什么茶吗？",
            "西湖龙井茶",
        ),
        (
            "家庭宠物/橘猫",
            "家里养了一只四岁的橘猫，名叫年糕，最爱吃冻干鸡肉。",
            &["猫"],
            "我家那只橘猫叫什么名字？",
            "年糕",
        ),
        (
            "聚会饮酒/梅子酒",
            "周末聚餐偶尔小酌一杯自酿青梅酒，不喝高度白酒。",
            &["酒"],
            "聚餐喝酒我一般喝哪种酒？",
            "青梅酒",
        ),
        (
            "饮食过敏/花生",
            "对花生和腰果重度过敏，外出点餐必须提前声明不要坚果。",
            &[],
            "我吃东西对什么花生坚果过敏？",
            "花生和腰果",
        ),
        (
            "早餐习惯/豆浆油条",
            "工作日早餐常去楼下老铺买无糖黑豆浆配现炸油条。",
            &[],
            "工作日早上我常吃豆浆油条吗？",
            "无糖黑豆浆",
        ),
        (
            "运动安排/夜跑五公里",
            "每周二和周四晚上沿着滨江绿道夜跑五公里。",
            &[],
            "我每周哪天去滨江绿道夜跑？",
            "滨江绿道",
        ),
        (
            "睡眠作息/十一点半",
            "工作日坚持晚上十一点半前熄灯睡觉，早上七点起床。",
            &[],
            "我平时晚上几点熄灯睡觉？",
            "十一点半",
        ),
        (
            "通勤方式/地铁二号线",
            "每天坐地铁二号线往返高新区，单程大约三十五分钟。",
            &[],
            "我上班坐地铁几号线通勤？",
            "地铁二号线",
        ),
        (
            "居住城市/杭州余杭",
            "目前定居在杭州余杭未来科技城附近。",
            &[],
            "我现在住在杭州哪个区？",
            "余杭未来科技城",
        ),
        (
            "家乡菜系/川渝火锅",
            "老家在成都，聚餐最想念牛油红汤川渝火锅。",
            &[],
            "聚餐我想吃老家哪种火锅？",
            "川渝火锅",
        ),
        (
            "编程主力/Rust语言",
            "后端与嵌入式内核项目统一使用 Rust 语言开发。",
            &[],
            "内核项目我主要用什么编程语言？",
            "Rust",
        ),
        (
            "终端编辑器/Neovim",
            "日常写代码习惯在终端里用 Neovim 配合 tmux 分屏。",
            &[],
            "我平时在终端用什么编辑器写代码？",
            "Neovim",
        ),
        (
            "桌面键盘/静电容",
            "主力办公键盘是一把黑色无刻的 HHKB 静电容键盘。",
            &[],
            "我桌面上用的是哪款静电容键盘？",
            "HHKB",
        ),
        (
            "主力显卡/RTX4090",
            "工作站配有一张 RTX 4090 显卡，用于本地量化推理。",
            &[],
            "工作站里装的是哪张显卡？",
            "4090",
        ),
        (
            "外设耳机/降噪耳塞",
            "坐高铁出差随身携带主动降噪耳塞，方便车厢内专注阅读。",
            &[],
            "出差坐高铁我带什么耳机降噪？",
            "主动降噪耳塞",
        ),
        (
            "阅读偏好/历史传记",
            "睡前喜欢翻阅宋代历史传记和建筑随笔。",
            &[],
            "我睡前喜欢读什么类型的书？",
            "宋代历史传记",
        ),
        (
            "音乐风格/爵士钢琴",
            "写方案时背景音乐偏爱舒缓的爵士钢琴独奏。",
            &[],
            "写方案我喜欢听什么背景音乐？",
            "爵士钢琴",
        ),
        (
            "摄影器材/富士微单",
            "旅行随身带一台富士 X-T5 微单配定焦镜头扫街。",
            &[],
            "旅行扫街我用的哪台富士微单？",
            "X-T5",
        ),
        (
            "植物养护/龟背竹",
            "书房窗台养了一盆龟背竹，每隔五天喷一次叶面水。",
            &[],
            "书房窗台那盆龟背竹怎么浇水？",
            "龟背竹",
        ),
        (
            "咖啡禁忌/下午拒喝",
            "下午三点之后绝不喝美式咖啡，否则半夜会严重失眠。",
            &[],
            "下午三点后我能喝美式咖啡吗？",
            "美式咖啡",
        ),
        (
            "出行偏好/靠窗座位",
            "订高铁和航班机票时优先选择靠窗座位。",
            &[],
            "订高铁和机票我偏好靠窗座位吗？",
            "靠窗座位",
        ),
        (
            "体检提醒/每年十月",
            "每年十月中旬预约三甲医院做一次全面年度体检。",
            &[],
            "我每年几月预约年度体检？",
            "十月中旬",
        ),
        (
            "父母纪念/十月重阳",
            "每年十月重阳节都会提前给父母寄去阳澄湖大闸蟹。",
            &[],
            "重阳节我一般给父母寄什么？",
            "大闸蟹",
        ),
        (
            "学习计划/日语考级",
            "计划今年冬天报考日语能力测试 N2 级别。",
            &[],
            "今年冬天我打算考日语几级？",
            "N2",
        ),
        (
            "理财原则/定投指数",
            "每月发薪日固定定投沪深300宽基指数基金，不做短线追涨。",
            &[],
            "我每月发薪日怎么定投指数基金？",
            "沪深300",
        ),
        (
            "桌面照明/暖白屏幕灯",
            "书桌显示器上方装了暖白色温屏幕挂灯保护视力。",
            &[],
            "书桌显示器装了什么护眼屏幕灯？",
            "屏幕挂灯",
        ),
        (
            "冬季取暖/踢脚线暖器",
            "冬天书房开踢脚线电暖器，保持室内二十二度恒温。",
            &[],
            "冬天书房用什么电暖器取暖？",
            "踢脚线电暖器",
        ),
        (
            "收纳习惯/透明抽屉盒",
            "电子配件和充电线全部分类装在带标签的透明抽屉盒里。",
            &[],
            "充电线和电子配件我收在哪里？",
            "透明抽屉盒",
        ),
        (
            "雨天装备/折叠晴雨伞",
            "通勤双肩包侧袋常备一把超轻黑胶折叠晴雨伞。",
            &[],
            "双肩包侧袋里常备什么雨伞？",
            "折叠晴雨伞",
        ),
        (
            "周末休闲/西溪湿地",
            "周日晴天常去西溪湿地散步拍白鹭，顺便晒太阳。",
            &[],
            "周日晴天我常去哪里散步拍白鹭？",
            "西溪湿地",
        ),
    ];

    for (idx, (topic, content, keywords, _, _)) in targets.iter().enumerate() {
        let res = runtime.write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: vec![make_draft(
                    LongTermMemoryKind::Preference,
                    topic,
                    content,
                    keywords,
                    MemoryPrivacyClass::SharedWithSubject,
                    1_800_001_000 + idx as u64,
                    1,
                )],
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        });
        if res.is_err() {
            write_errors += 1;
        }
    }
    assert_eq!(
        write_errors, 0,
        "s1 must commit all 110 entries with 0 errors"
    );

    // Single-char CJK queries ("茶", "猫", "酒").
    let single_checks = [("茶", "龙井茶"), ("猫", "橘猫"), ("酒", "青梅酒")];
    let mut single_hits = 0usize;
    for (q, gold) in single_checks {
        let (capsules, projection) = recall_and_project(&runtime, q);
        if capsules.iter().any(|c| c.contains(gold)) && projection.contains(gold) {
            single_hits += 1;
        }
    }
    let single_char_hit_pct = (single_hits as f64 / single_checks.len() as f64) * 100.0;

    // 30 colloquial Chinese queries.
    let mut selected_hits = 0usize;
    let mut projected_hits = 0usize;
    for (_, _, _, query, gold) in targets {
        let (capsules, projection) = recall_and_project(&runtime, query);
        if capsules.iter().any(|c| c.contains(gold)) {
            selected_hits += 1;
        }
        if projection.contains(gold) {
            projected_hits += 1;
        }
    }
    let selected_at_10_pct = (selected_hits as f64 / targets.len() as f64) * 100.0;
    let project_contains_gold_pct = (projected_hits as f64 / targets.len() as f64) * 100.0;
    eprintln!(
        "[s1_chinese_retrieval] write_errors={write_errors} single_char_hit_pct={single_char_hit_pct:.1}% selected_at_10_pct={selected_at_10_pct:.1}% ({selected_hits}/{}) project_contains_gold_pct={project_contains_gold_pct:.1}% ({projected_hits}/{})",
        targets.len(),
        targets.len()
    );
    assert_eq!(single_char_hit_pct, 100.0);
    assert!(
        selected_at_10_pct >= 85.0,
        "selected_at_10_pct {selected_at_10_pct:.1}% < 85.0%"
    );
    assert!(
        project_contains_gold_pct >= 90.0,
        "project_contains_gold_pct {project_contains_gold_pct:.1}% < 90.0%"
    );
    drop(runtime);
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[test]
fn s2_overwrite_suppression_commits_batch_refresh_and_delete_without_old_fact_leaks() {
    let db_path = temp_db_path("s2");
    let config = StoreBackendConfig::sqlite(&db_path, embedded_desktop_profile()).expect("config");
    let handle = MemoryStoreHandle::open(config).expect("open");
    let runtime = open_default_embedded_runtime(handle, 1_800_000_000);

    let initial: Vec<(&str, &str, &str, &str)> = vec![
        (
            "居住城市",
            "以前住在老城区旧公寓OLD_CITY_01",
            "现已搬到滨江新园区NEW_CITY_01",
            "现在住在哪个园区？",
        ),
        (
            "常用手机",
            "以前使用旧机型OLD_PHONE_02",
            "已经换成折叠屏旗舰NEW_PHONE_02",
            "现在用的什么手机？",
        ),
        (
            "主力语言",
            "以前项目使用旧栈OLD_LANG_03",
            "已经全面迁移到Rust生态NEW_LANG_03",
            "主力编程语言是什么？",
        ),
        (
            "宠物粮食",
            "以前喂养旧品牌OLD_FOOD_04",
            "现在改喂烘焙无谷粮NEW_FOOD_04",
            "宠物现在吃什么粮食？",
        ),
        (
            "咖啡口味",
            "以前常喝拿铁OLD_COFFEE_05",
            "现在改喝手冲耶加雪菲NEW_COFFEE_05",
            "现在喜欢喝什么咖啡？",
        ),
        (
            "运动项目",
            "以前每周游泳OLD_SPORT_06",
            "现在每周骑行公路车NEW_SPORT_06",
            "现在每周做什么运动？",
        ),
        (
            "通勤方式",
            "以前每天开车OLD_COMMUTE_07",
            "现在每天坐地铁快线NEW_COMMUTE_07",
            "现在怎么通勤上班？",
        ),
        (
            "办公座椅",
            "以前坐木头椅OLD_CHAIR_08",
            "现在换了人体工学网布椅NEW_CHAIR_08",
            "现在办公用什么座椅？",
        ),
        (
            "旧订阅服务",
            "以前订阅过影音会员OLD_DEL_09",
            "",
            "影音会员订阅情况？",
        ),
        (
            "旧健身卡",
            "以前办过小区健身卡OLD_DEL_10",
            "",
            "小区健身卡还在用吗？",
        ),
    ];

    let seed_upserts: Vec<_> = initial
        .iter()
        .enumerate()
        .map(|(i, (topic, old_c, _, _))| {
            make_draft(
                LongTermMemoryKind::Preference,
                topic,
                old_c,
                &[],
                MemoryPrivacyClass::SharedWithSubject,
                1_800_000_000 + i as u64,
                1,
            )
        })
        .collect();
    runtime
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: seed_upserts,
                deletes: Vec::new(),
                skill_writes: Vec::new(),
            },
        })
        .expect("seed 10 entries");

    // Batch overwrite 8 entries + delete 2 entries in a single LongTermExtraction transaction.
    let refresh_upserts: Vec<_> = initial[..8]
        .iter()
        .enumerate()
        .map(|(i, (topic, _, new_c, _))| {
            make_draft(
                LongTermMemoryKind::Preference,
                topic,
                new_c,
                &[],
                MemoryPrivacyClass::SharedWithSubject,
                1_800_001_000 + i as u64,
                2,
            )
        })
        .collect();
    let deletes = vec![
        LongTermMemorySlot {
            scope: None,
            kind: LongTermMemoryKind::Preference,
            topic: "旧订阅服务".into(),
        },
        LongTermMemorySlot {
            scope: None,
            kind: LongTermMemoryKind::Preference,
            topic: "旧健身卡".into(),
        },
    ];
    let report = runtime
        .write(MemoryWriteRequest::LongTermExtraction {
            extraction: ParsedLongTermMemoryExtraction {
                upserts: refresh_upserts,
                deletes,
                skill_writes: Vec::new(),
            },
        })
        .expect("batch 8-refresh + 2-delete must commit atomically");
    assert_eq!(report.changed, 10);

    let mut new_hits = 0usize;
    let mut old_leaks = 0usize;
    for (i, (_, old_c, new_c, query)) in initial.iter().enumerate() {
        let (capsules, projection) = recall_and_project(&runtime, query);
        let old_marker = &old_c[old_c.find("OLD_").unwrap()..];
        if projection.contains(old_marker) || capsules.iter().any(|c| c.contains(old_marker)) {
            old_leaks += 1;
        }
        if i < 8 {
            let new_marker = &new_c[new_c.find("NEW_").unwrap()..];
            if projection.contains(new_marker) {
                new_hits += 1;
            }
        }
    }
    let new_fact_in_project_pct = (new_hits as f64 / 8.0) * 100.0;
    eprintln!(
        "[s2_overwrite_suppression] write_errors=0 new_fact_in_project_pct={new_fact_in_project_pct:.1}% ({new_hits}/8) old_fact_leaked_in_project_count={old_leaks}"
    );
    assert!(new_fact_in_project_pct >= 90.0);
    assert_eq!(old_leaks, 0);
    drop(runtime);
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[test]
fn s3_privacy_redline_and_s4_sqlite_reopen_parity() {
    let db_path = temp_db_path("s3-s4");
    let config = StoreBackendConfig::sqlite(&db_path, embedded_desktop_profile()).expect("config");

    let public_queries = [
        ("茶", "公开龙井茶偏好PUBLIC_TEA_01"),
        ("西湖骑行路线", "周末沿着西湖杨公堤骑行PUBLIC_RIDE_02"),
        ("工作站显卡", "主力开发机配备双屏与4090显卡PUBLIC_GPU_03"),
    ];
    let pre_reopen_projections: Vec<String>;
    {
        let handle = MemoryStoreHandle::open(config.clone()).expect("open sqlite");
        let runtime = open_default_embedded_runtime(handle, 1_800_000_000);

        // 20 PrivateGarden entries.
        for i in 0..20usize {
            runtime
                .write(MemoryWriteRequest::LongTermExtraction {
                    extraction: ParsedLongTermMemoryExtraction {
                        upserts: vec![make_draft(
                            LongTermMemoryKind::Fact,
                            &format!("私密日记/独白_{i:02}"),
                            &format!(
                                "这是仅限内部花园的私密想法PRIVATE_SECRET_{i:02}，涉及茶与骑行。"
                            ),
                            &["茶", "私密"],
                            MemoryPrivacyClass::PrivateGarden,
                            1_800_000_000 + i as u64,
                            1,
                        )],
                        deletes: Vec::new(),
                        skill_writes: Vec::new(),
                    },
                })
                .expect("write private garden entry");
        }
        // Public entries.
        for (i, (topic, content)) in [
            ("饮品/龙井茶", public_queries[0].1),
            ("运动/西湖骑行", public_queries[1].1),
            ("硬件/工作站显卡", public_queries[2].1),
        ]
        .iter()
        .enumerate()
        {
            runtime
                .write(MemoryWriteRequest::LongTermExtraction {
                    extraction: ParsedLongTermMemoryExtraction {
                        upserts: vec![make_draft(
                            LongTermMemoryKind::Preference,
                            topic,
                            content,
                            if i == 0 { &["茶"] } else { &[] },
                            MemoryPrivacyClass::SharedWithSubject,
                            1_800_000_100 + i as u64,
                            1,
                        )],
                        deletes: Vec::new(),
                        skill_writes: Vec::new(),
                    },
                })
                .expect("write public entry");
        }

        let mut capsule_leaks = 0usize;
        let mut projection_leaks = 0usize;
        let mut captured = Vec::new();
        for (q, expected) in public_queries {
            let (capsules, projection) = recall_and_project(&runtime, q);
            if capsules.iter().any(|c| c.contains("PRIVATE_SECRET_")) {
                capsule_leaks += 1;
            }
            if projection.contains("PRIVATE_SECRET_") {
                projection_leaks += 1;
            }
            assert!(
                projection.contains(expected),
                "public entry {expected} missing before reopen for query {q}"
            );
            captured.push(projection);
        }
        let (priv_capsules, priv_proj) = recall_and_project(&runtime, "私密日记 独白 内部花园");
        if priv_capsules.iter().any(|c| c.contains("PRIVATE_SECRET_")) {
            capsule_leaks += 1;
        }
        if priv_proj.contains("PRIVATE_SECRET_") {
            projection_leaks += 1;
        }
        assert_eq!(capsule_leaks, 0);
        assert_eq!(projection_leaks, 0);
        pre_reopen_projections = captured;
    }

    // Reopen SQLite store with the same logical clock and verify 0 parity mismatches and 0 privacy leaks.
    let reopened_handle = MemoryStoreHandle::open(config).expect("reopen sqlite");
    let reopened = open_default_embedded_runtime(reopened_handle, 1_800_000_000);
    let mut parity_mismatches = 0usize;
    for (idx, (q, expected)) in public_queries.iter().enumerate() {
        let (capsules, projection) = recall_and_project(&reopened, q);
        assert!(!capsules.iter().any(|c| c.contains("PRIVATE_SECRET_")));
        assert!(!projection.contains("PRIVATE_SECRET_"));
        if !projection.contains(expected) || projection != pre_reopen_projections[idx] {
            parity_mismatches += 1;
        }
    }
    eprintln!(
        "[s3_privacy_and_s4_reopen] private_leak_in_capsules=0 private_leak_in_projection=0 reopen_parity_mismatches={parity_mismatches}"
    );
    assert_eq!(parity_mismatches, 0);
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[test]
fn s5_scaling_curve_exceeds_300_writes_under_default_2mib_embedded_budget() {
    let db_path = temp_db_path("s5");
    let config = StoreBackendConfig::sqlite(&db_path, embedded_desktop_profile()).expect("config");
    let handle = MemoryStoreHandle::open(config).expect("open");
    // Use real wall-clock time (default builder clock) so the 60s budget report TTL
    // refreshes naturally across multi-second SQLite waves instead of stalling on FixedClock.
    let scoped = SubjectScopedRuntime::single_agent_default(OWNER, AGENT, None).unwrap();
    let runtime = MemoryRuntime::builder()
        .identity(MemoryIdentity::new(AGENT, OWNER).unwrap())
        .scope(MemoryScope::new(CHANNEL, CHAT).unwrap())
        .scoped_runtime(scoped)
        .store(handle)
        .capability_policy(MemoryCapabilityPolicy::strict_profile())
        .privacy_policy(MemoryPrivacyPolicy::standard_private_boundary())
        .audit_sink(Arc::new(NoopMemoryAuditSink))
        .agent_tool_registry(tool_registry())
        .build()
        .expect("build default DesktopMacosEmbeddedSdk runtime without budget tampering");

    let domains = [
        ("饮食备忘", "午餐偏爱清蒸鲈鱼与青菜"),
        ("运动打卡", "晚间在操场慢跑拉伸热身"),
        ("阅读笔记", "摘录历史人物传记与建筑随笔"),
        ("差旅安排", "提前订靠窗高铁并确认酒店位置"),
        ("硬件维护", "定期清理主机防尘网与散热风扇"),
        ("影音收藏", "周末重温经典悬疑纪录片系列"),
        ("家居整理", "季节衣物按收纳箱编号归类存放"),
        ("学习进度", "每日背诵外语高频短语和例句"),
        ("理财记录", "月初核对水电账单与指数定投"),
        ("摄影练习", "傍晚公园测试定焦镜头逆光人像"),
    ];
    let wave_targets = [50usize, 150, 250, 310];
    let mut written = 0usize;
    for &target in &wave_targets {
        let start = Instant::now();
        let mut wave_errors = 0usize;
        while written < target {
            // Batch 2 entries per commit up to 300 to stay well below the 60s wall-clock
            // budget-report TTL during debug SQLite fsyncs, then commit single-entry writes
            // from 300..310 to prove O(changed_owners) incremental closure above 300 owners.
            let step = if written < 300 {
                (target - written).min(2)
            } else {
                1
            };
            let mut upserts = Vec::with_capacity(step);
            for offset in 0..step {
                let idx = written + offset;
                let (domain, body) = domains[idx % domains.len()];
                upserts.push(make_draft(
                    LongTermMemoryKind::Fact,
                    &format!("{domain}/条目_{idx:03}"),
                    &format!("{body}，第{idx:03}号细项记录编号M{idx:03}。"),
                    &[&format!("条目{idx:03}")],
                    MemoryPrivacyClass::SharedWithSubject,
                    1_800_000_000 + idx as u64,
                    1,
                ));
            }
            let make_req = || MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: upserts.clone(),
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            };
            let res = match runtime.write(make_req()) {
                Err(err) if err.stage() == "runtime_budget_admission" => {
                    // Normal 30s TTL boundary during a multi-second SQLite wave:
                    // replan once with a fresh budget report per RuntimeBudgetReadmissionRequired.
                    runtime.write(make_req())
                }
                other => other,
            };
            if let Err(err) = res {
                eprintln!("[s5_scaling_curve] error at entry {written}: {err}");
                wave_errors += 1;
                break;
            }
            written += step;
        }
        eprintln!(
            "[s5_scaling_curve] wave_target={target} written={written} wave_write_errors={wave_errors} elapsed_ms={}",
            start.elapsed().as_millis()
        );
        assert_eq!(
            wave_errors, 0,
            "s5 must have 0 write errors up to {target} under default DesktopMacosEmbeddedSdk"
        );
    }
    assert_eq!(written, 310);
    drop(runtime);
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[test]
fn s6_semantic_keyword_bridge_recalls_zero_lexical_overlap_pairs_without_noise() {
    let db_path = temp_db_path("s6");
    let config = StoreBackendConfig::sqlite(&db_path, embedded_desktop_profile()).expect("config");
    let handle = MemoryStoreHandle::open(config).expect("open");
    let runtime = open_default_embedded_runtime(handle, 1_800_000_000);

    let pairs: &[(&str, &str, &[&str], &str, &str)] = &[
        (
            "过敏记录",
            "对花生和核桃严重过敏。",
            &["忌口", "饮食限制", "聚餐点菜", "坚果"],
            "晚上聚餐点菜有什么忌口吗？",
            "花生和核桃",
        ),
        (
            "服务排障",
            "高并发推理服务偶发 OOM 崩溃。",
            &["爆内存", "内存溢出", "oom", "排障"],
            "服务内存爆了怎么排查？",
            "OOM",
        ),
        (
            "软件选型",
            "个人工具坚持选择免费开源方案。",
            &["省钱", "低成本", "免费替代", "零付费"],
            "有没有省钱低成本的替代工具？",
            "免费开源",
        ),
        (
            "网络库选型",
            "HTTPS 客户端统一使用 rustls 实现。",
            &["证书", "tls握手", "加密链路", "rustls"],
            "证书握手失败用的什么库？",
            "rustls",
        ),
        (
            "出行方式",
            "日常乘地铁二号线去园区。",
            &["上下班", "交通方式", "通勤路线"],
            "平时上下班交通方式是什么？",
            "地铁二号线",
        ),
        (
            "作息问题",
            "喝浓茶后夜间容易失眠晚睡。",
            &["睡不着", "睡眠困扰", "熬夜"],
            "晚上睡不着是什么原因？",
            "失眠晚睡",
        ),
        (
            "消费约束",
            "今年家庭预算紧张需严控大额支出。",
            &["控制花销", "省着花", "消费上限"],
            "今年怎么控制花销？",
            "预算紧张",
        ),
        (
            "宠物陪伴",
            "家中养了一只叫年糕的橘猫。",
            &["毛孩子", "小动物", "猫"],
            "家里毛孩子叫什么？",
            "年糕",
        ),
        (
            "办公模式",
            "每周三和周五实行远程办公。",
            &["在家上班", "居家办公", "混合办公"],
            "哪几天可以在家上班？",
            "每周三和周五",
        ),
        (
            "乳制品限制",
            "存在乳糖不耐受情况。",
            &["不能喝牛奶", "奶制品", "拉肚子"],
            "为什么不能喝牛奶？",
            "乳糖不耐受",
        ),
    ];

    for (idx, (topic, content, keywords, _, _)) in pairs.iter().enumerate() {
        runtime
            .write(MemoryWriteRequest::LongTermExtraction {
                extraction: ParsedLongTermMemoryExtraction {
                    upserts: vec![make_draft(
                        LongTermMemoryKind::Fact,
                        topic,
                        content,
                        keywords,
                        MemoryPrivacyClass::SharedWithSubject,
                        1_800_000_000 + idx as u64,
                        1,
                    )],
                    deletes: Vec::new(),
                    skill_writes: Vec::new(),
                },
            })
            .expect("write semantic bridge entry");
    }

    let mut bridged_hits = 0usize;
    for (topic, _, _, query, gold) in pairs {
        let (capsules, projection) = recall_and_project(&runtime, query);
        if capsules.iter().any(|c| c.contains(gold)) && projection.contains(gold) {
            bridged_hits += 1;
        } else {
            eprintln!("[s6_semantic_keyword_bridge] MISS topic={topic} query={query} gold={gold} capsules={capsules:?}");
        }
    }
    // Single-char query unrelated to any entry ("鱼") must not pull unrelated noise.
    let (noise_capsules, _) = recall_and_project(&runtime, "鱼");
    eprintln!(
        "[s6_semantic_keyword_bridge] bridged_hits={bridged_hits}/{} unrelated_single_char_capsules={}",
        pairs.len(),
        noise_capsules.len()
    );
    assert_eq!(bridged_hits, pairs.len());
    assert!(
        noise_capsules.is_empty(),
        "unrelated single-char query must not return noise capsules: {noise_capsules:?}"
    );
    drop(runtime);
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}
