use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct P7ExpectedQuestionIdentity {
    pub(super) case_id: String,
    pub(super) dataset_index: usize,
    pub(super) question_index: usize,
    pub(super) question_id: String,
    pub(super) question: String,
    pub(super) gold_sources: Vec<String>,
}

pub(super) struct P7ExpectedDataset {
    pub(super) input_sha256: String,
    pub(super) samples_by_shard: Vec<usize>,
    pub(super) questions_by_shard: Vec<Vec<P7ExpectedQuestionIdentity>>,
}

pub(super) fn load_p7_dataset_expectation(
    file: impl Read,
    dataset: P7TrustedDataset,
    shard_count: usize,
) -> Result<P7ExpectedDataset> {
    let mut stream = P7JsonArrayObjectStream::new(file);
    let mut samples_by_shard = vec![0_usize; shard_count];
    let mut questions_by_shard = vec![Vec::new(); shard_count];
    let mut seen_question_ids = BTreeSet::new();
    let mut dataset_index = 0_usize;
    while let Some(item) = stream.next_object()? {
        let shard_index = dataset_index % shard_count;
        samples_by_shard[shard_index] = samples_by_shard[shard_index].saturating_add(1);
        let questions = if dataset.suite == "locomo" {
            p7_locomo_expected_questions(&item, dataset_index)?
        } else {
            vec![p7_longmemeval_expected_question(&item, dataset_index)?]
        };
        for question in questions {
            if !seen_question_ids.insert(question.question_id.clone()) {
                return Err(p7_provenance_error("dataset question_id is not unique"));
            }
            questions_by_shard[shard_index].push(question);
        }
        dataset_index = dataset_index.saturating_add(1);
    }
    let (input_sha256, _) = stream.finish()?;
    if input_sha256 != dataset.input_sha256 {
        return Err(p7_provenance_error("trusted input dataset bytes changed"));
    }
    Ok(P7ExpectedDataset {
        input_sha256,
        samples_by_shard,
        questions_by_shard,
    })
}

pub(super) fn p7_locomo_expected_questions(
    item: &serde_json::Value,
    dataset_index: usize,
) -> Result<Vec<P7ExpectedQuestionIdentity>> {
    let case_id = p7_required_str(item, "sample_id", "LoCoMo sample_id missing")?;
    let questions = item
        .get("qa")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| p7_provenance_error("LoCoMo qa array missing"))?;
    questions
        .iter()
        .enumerate()
        .map(|(question_index, question)| {
            Ok(P7ExpectedQuestionIdentity {
                case_id: case_id.to_string(),
                dataset_index,
                question_index,
                question_id: format!("{case_id}__q{question_index}"),
                question: p7_required_str(question, "question", "LoCoMo question missing")?
                    .to_string(),
                gold_sources: p7_string_array(
                    question
                        .get("evidence")
                        .ok_or_else(|| p7_provenance_error("LoCoMo evidence missing"))?,
                    "LoCoMo evidence must be a string array",
                )?,
            })
        })
        .collect()
}

pub(super) fn p7_longmemeval_expected_question(
    item: &serde_json::Value,
    dataset_index: usize,
) -> Result<P7ExpectedQuestionIdentity> {
    let question_id = p7_required_str(item, "question_id", "LongMemEval question_id missing")?;
    Ok(P7ExpectedQuestionIdentity {
        case_id: question_id.to_string(),
        dataset_index,
        question_index: 0,
        question_id: question_id.to_string(),
        question: p7_required_str(item, "question", "LongMemEval question missing")?.to_string(),
        gold_sources: p7_string_array(
            item.get("answer_session_ids")
                .ok_or_else(|| p7_provenance_error("LongMemEval gold sources missing"))?,
            "LongMemEval gold sources must be a string array",
        )?,
    })
}

pub(super) struct P7JsonArrayObjectStream<R> {
    pub(super) reader: BufReader<HashingReader<R>>,
    pub(super) started: bool,
    pub(super) finished: bool,
    pub(super) max_object_bytes: usize,
}

impl<R: Read> P7JsonArrayObjectStream<R> {
    pub(super) fn new(file: R) -> Self {
        Self::with_object_limit(file, P7_MAX_DATASET_OBJECT_BYTES)
    }

    pub(super) fn with_object_limit(file: R, max_object_bytes: usize) -> Self {
        Self {
            reader: BufReader::new(HashingReader::new(file)),
            started: false,
            finished: false,
            max_object_bytes,
        }
    }

    pub(super) fn next_object(&mut self) -> Result<Option<serde_json::Value>> {
        if self.finished {
            return Ok(None);
        }
        let mut byte = [0_u8; 1];
        if !self.started {
            loop {
                if self.read_byte(&mut byte)? == 0 {
                    return Err(p7_provenance_error("input dataset is empty"));
                }
                if byte[0].is_ascii_whitespace() {
                    continue;
                }
                if byte[0] != b'[' {
                    return Err(p7_provenance_error("input dataset root is not an array"));
                }
                self.started = true;
                break;
            }
        }
        loop {
            if self.read_byte(&mut byte)? == 0 {
                return Err(p7_provenance_error("unexpected input dataset EOF"));
            }
            match byte[0] {
                b',' | b' ' | b'\n' | b'\r' | b'\t' => continue,
                b']' => {
                    self.finished = true;
                    return Ok(None);
                }
                b'{' => break,
                _ => return Err(p7_provenance_error("input dataset item is not an object")),
            }
        }
        let mut bytes = vec![b'{'];
        let mut depth = 1_i32;
        let mut in_string = false;
        let mut escaped = false;
        while depth > 0 {
            if self.read_byte(&mut byte)? == 0 {
                return Err(p7_provenance_error("unexpected EOF inside dataset object"));
            }
            if bytes.len() >= self.max_object_bytes {
                return Err(p7_provenance_error(
                    "input dataset object exceeds its allocation ceiling",
                ));
            }
            let current = byte[0];
            bytes.push(current);
            if in_string {
                if escaped {
                    escaped = false;
                } else if current == b'\\' {
                    escaped = true;
                } else if current == b'"' {
                    in_string = false;
                }
                continue;
            }
            match current {
                b'"' => in_string = true,
                b'{' | b'[' => depth += 1,
                b'}' | b']' => depth -= 1,
                _ => {}
            }
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|source| Error::Other {
                source: Box::new(source),
                stage: "p7_provenance_parse_input_dataset",
            })
    }

    pub(super) fn finish(mut self) -> Result<(String, u64)> {
        if !self.finished {
            return Err(p7_provenance_error("input dataset was not fully consumed"));
        }
        let mut trailing = [0_u8; P7_FINGERPRINT_READ_BUFFER_BYTES];
        loop {
            let read = self
                .reader
                .read(&mut trailing)
                .map_err(|source| Error::Io {
                    source,
                    stage: "p7_provenance_hash_input_dataset",
                })?;
            if read == 0 {
                break;
            }
            if trailing[..read]
                .iter()
                .any(|byte| !byte.is_ascii_whitespace())
            {
                return Err(p7_provenance_error("input dataset has trailing content"));
            }
        }
        let digest = self.reader.into_inner().finish();
        Ok((digest.sha256, digest.byte_len))
    }

    pub(super) fn read_byte(&mut self, byte: &mut [u8; 1]) -> Result<usize> {
        self.reader.read(byte).map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_stream_input_dataset",
        })
    }
}

pub(super) const P7_ADDITIVE_SUMMARY_FIELDS: &[&str] = &[
    "samples",
    "questions",
    "evidence_questions",
    "any_evidence_hit",
    "all_evidence_hit",
    "write_errors",
    "recall_errors",
    "stage_hit_counts",
    "index_diagnostics",
    "w4_1_diagnostics",
    "facet_ablation",
    "p7_loss_ledger",
    "p7_production_delivery",
];

pub(super) fn accumulate_p7_shard_summary(
    aggregate: &mut serde_json::Map<String, serde_json::Value>,
    shard: &serde_json::Value,
) -> Result<()> {
    for field in P7_ADDITIVE_SUMMARY_FIELDS {
        let value = shard
            .get(*field)
            .ok_or_else(|| p7_provenance_error("shard additive field missing"))?;
        let target = aggregate
            .entry((*field).to_string())
            .or_insert(serde_json::Value::Null);
        add_p7_additive_json(target, value)?;
    }
    Ok(())
}

pub(super) fn add_p7_additive_json(
    target: &mut serde_json::Value,
    value: &serde_json::Value,
) -> Result<()> {
    if target.is_null() {
        *target = value.clone();
        return Ok(());
    }
    match (target, value) {
        (serde_json::Value::Number(left), serde_json::Value::Number(right)) => {
            let left_value = left
                .as_i64()
                .ok_or_else(|| p7_provenance_error("non-integer additive value"))?;
            let right_value = right
                .as_i64()
                .ok_or_else(|| p7_provenance_error("non-integer additive value"))?;
            *left = (left_value.saturating_add(right_value)).into();
            Ok(())
        }
        (serde_json::Value::Object(left), serde_json::Value::Object(right)) => {
            for (key, right_value) in right {
                let left_value = left.entry(key.clone()).or_insert(serde_json::Value::Null);
                add_p7_additive_json(left_value, right_value)?;
            }
            Ok(())
        }
        _ => Err(p7_provenance_error("non-additive shard summary field")),
    }
}

pub(super) fn validate_p7_additive_merge(
    summary: &W4ExternalNoisyBenchmarkSummary,
    aggregate: &serde_json::Map<String, serde_json::Value>,
) -> Result<()> {
    let merged = serde_json::to_value(summary).map_err(|source| Error::Other {
        source: Box::new(source),
        stage: "p7_provenance_serialize_merged_summary",
    })?;
    for field in P7_ADDITIVE_SUMMARY_FIELDS {
        if merged.get(*field) != aggregate.get(*field) {
            return Err(p7_provenance_error(
                "merged summary is not an exact shard merge",
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct P7DetailAggregate {
    pub(super) samples: usize,
    pub(super) questions: usize,
    pub(super) evidence_questions: usize,
    pub(super) any_evidence_hit: usize,
    pub(super) all_evidence_hit: usize,
    pub(super) write_errors: usize,
    pub(super) recall_errors: usize,
    pub(super) stage_hit_counts: W4ExternalNoisyStageHitCounts,
    pub(super) index_diagnostics: W4ExternalNoisyIndexDiagnostics,
    pub(super) w4_1_diagnostics: W4ExternalNoisyW41Diagnostics,
    pub(super) facet_ablation: W4ExternalNoisyFacetAblationDiagnostics,
    pub(super) p7_loss_ledger: W4ExternalNoisyP7LossDiagnostics,
    pub(super) p7_production_delivery: W4ExternalNoisyP7ProductionDeliveryDiagnostics,
    pub(super) source_signature_counts: BTreeMap<String, usize>,
    pub(super) streamed_bytes_read: u64,
}

impl P7DetailAggregate {
    pub(super) fn add_assign(&mut self, other: &Self) -> Result<()> {
        self.samples = self.samples.saturating_add(other.samples);
        self.questions = self.questions.saturating_add(other.questions);
        self.evidence_questions = self
            .evidence_questions
            .saturating_add(other.evidence_questions);
        self.any_evidence_hit = self.any_evidence_hit.saturating_add(other.any_evidence_hit);
        self.all_evidence_hit = self.all_evidence_hit.saturating_add(other.all_evidence_hit);
        self.write_errors = self.write_errors.saturating_add(other.write_errors);
        self.recall_errors = self.recall_errors.saturating_add(other.recall_errors);
        self.streamed_bytes_read = self
            .streamed_bytes_read
            .checked_add(other.streamed_bytes_read)
            .ok_or_else(|| p7_provenance_error("P7 detail bytes-read overflow"))?;
        add_stage_hit_counts(&mut self.stage_hit_counts, &other.stage_hit_counts);
        add_index_diagnostics(&mut self.index_diagnostics, &other.index_diagnostics);
        add_w41_diagnostics(&mut self.w4_1_diagnostics, &other.w4_1_diagnostics);
        add_facet_ablation(&mut self.facet_ablation, &other.facet_ablation);
        add_p7_loss(&mut self.p7_loss_ledger, &other.p7_loss_ledger);
        add_p7_production_delivery(
            &mut self.p7_production_delivery,
            &other.p7_production_delivery,
        );
        Ok(())
    }

    pub(super) fn refresh_source_signature_diagnostics(&mut self) {
        self.w4_1_diagnostics.source_signature_count = self.source_signature_counts.len();
        self.w4_1_diagnostics.repeated_source_signature_questions = self
            .source_signature_counts
            .values()
            .map(|count| count.saturating_sub(1))
            .sum();
    }
}

pub(super) struct P7DetailValidationContext<'a> {
    pub(super) suite: &'a str,
    pub(super) run_id: &'a str,
    pub(super) detail_schema_version: &'a str,
    pub(super) expected_questions: &'a [P7ExpectedQuestionIdentity],
    pub(super) expected_samples: usize,
}

pub(super) fn validate_p7_detail_file(
    file: impl Read,
    expected_sha256: &str,
    context: P7DetailValidationContext<'_>,
    seen_question_ids: &mut BTreeSet<String>,
    seen_identities: &mut BTreeSet<(String, usize, usize, String)>,
) -> Result<P7DetailAggregate> {
    if !p7_detail_schema_supported(context.detail_schema_version) {
        return Err(p7_provenance_error(
            "producer detail schema is not supported by this verifier",
        ));
    }
    let mut reader = BufReader::new(HashingReader::new(file));
    let mut aggregate = P7DetailAggregate {
        samples: context.expected_samples,
        ..P7DetailAggregate::default()
    };
    let mut line = Vec::new();
    let mut row_index = 0_usize;
    loop {
        let read = p7_read_bounded_line(&mut reader, &mut line, P7_MAX_DETAIL_LINE_BYTES)?;
        if read == 0 {
            break;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let expected = context
            .expected_questions
            .get(row_index)
            .ok_or_else(|| p7_provenance_error("detail contains an unexpected question"))?;
        let row =
            serde_json::from_slice::<serde_json::Value>(&line).map_err(|source| Error::Other {
                source: Box::new(source),
                stage: "p7_provenance_parse_detail_row",
            })?;
        if p7_required_str(&row, "schema_version", "detail schema version missing")?
            != context.detail_schema_version
        {
            return Err(p7_provenance_error(
                "detail row schema differs from producer provenance",
            ));
        }
        validate_p7_detail_identity(
            &row,
            context.suite,
            context.run_id,
            expected,
            seen_question_ids,
            seen_identities,
        )?;
        accumulate_p7_detail_row(&mut aggregate, &row, expected)?;
        row_index = row_index.saturating_add(1);
    }
    if row_index != context.expected_questions.len() {
        return Err(p7_provenance_error("detail row count mismatch"));
    }
    let digest = reader.into_inner().finish();
    let (actual_sha256, streamed_bytes_read) = (digest.sha256, digest.byte_len);
    if actual_sha256 != expected_sha256 {
        return Err(p7_provenance_error("shard detail digest mismatch"));
    }
    aggregate.streamed_bytes_read = streamed_bytes_read;
    Ok(aggregate)
}

pub(super) fn p7_read_bounded_line<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    max_line_bytes: usize,
) -> Result<usize> {
    line.clear();
    loop {
        let available = reader.fill_buf().map_err(|source| Error::Io {
            source,
            stage: "p7_provenance_read_detail_row",
        })?;
        if available.is_empty() {
            return Ok(line.len());
        }
        let chunk_len = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        let next_line_len = line
            .len()
            .checked_add(chunk_len)
            .ok_or_else(|| p7_provenance_error("P7 detail row length overflow"))?;
        if next_line_len > max_line_bytes {
            return Err(p7_provenance_error(
                "P7 detail row exceeds the bounded line contract",
            ));
        }
        line.extend_from_slice(&available[..chunk_len]);
        reader.consume(chunk_len);
        if line.last() == Some(&b'\n') {
            return Ok(line.len());
        }
    }
}

pub(super) fn validate_p7_detail_identity(
    row: &serde_json::Value,
    suite: &str,
    run_id: &str,
    expected: &P7ExpectedQuestionIdentity,
    seen_question_ids: &mut BTreeSet<String>,
    seen_identities: &mut BTreeSet<(String, usize, usize, String)>,
) -> Result<()> {
    let case_id = p7_required_str(row, "case_id", "detail case_id missing")?;
    let dataset_index = p7_required_usize(row, "dataset_index", "detail dataset_index missing")?;
    let question_index = p7_required_usize(row, "question_index", "detail question_index missing")?;
    let question_id = p7_required_str(row, "question_id", "detail question_id missing")?;
    let detail_gold = p7_string_array(
        row.get("gold_sources")
            .ok_or_else(|| p7_provenance_error("detail gold_sources missing"))?,
        "detail gold_sources must be a string array",
    )?;
    let detail_gold_groups = p7_canonical_groups(&detail_gold);
    if detail_gold.len() != detail_gold_groups.len()
        || detail_gold
            .iter()
            .any(|group| group != &bm_core::memory::canonical_recall_evidence_group(group))
    {
        return Err(p7_provenance_error(
            "detail gold_sources are not unique opaque canonical ids",
        ));
    }
    if p7_required_str(row, "suite", "detail suite missing")? != suite
        || p7_required_str(row, "run_id", "detail run_id missing")? != run_id
        || case_id != expected.case_id
        || dataset_index != expected.dataset_index
        || question_index != expected.question_index
        || question_id != expected.question_id
        || p7_required_str(row, "question", "detail question missing")? != expected.question
        || detail_gold_groups != p7_canonical_groups(&expected.gold_sources)
    {
        return Err(p7_provenance_error("detail question identity mismatch"));
    }
    if !seen_question_ids.insert(question_id.to_string())
        || !seen_identities.insert((
            case_id.to_string(),
            dataset_index,
            question_index,
            question_id.to_string(),
        ))
    {
        return Err(p7_provenance_error(
            "detail question identity is not unique",
        ));
    }
    Ok(())
}

pub(super) fn accumulate_p7_detail_row(
    aggregate: &mut P7DetailAggregate,
    row: &serde_json::Value,
    expected: &P7ExpectedQuestionIdentity,
) -> Result<()> {
    validate_p7_no_external_locators(row)?;
    let question_evaluation = P7QuestionEvaluationContract::from_canonical_gold_count(
        p7_canonical_groups(&expected.gold_sources).len(),
    );
    let claimed = row
        .get("question_evaluation")
        .ok_or_else(|| p7_provenance_error("detail question evaluation contract missing"))?;
    let claimed = serde_json::from_value::<P7QuestionEvaluationContract>(claimed.clone()).map_err(
        |source| Error::Other {
            source: Box::new(source),
            stage: "p7_provenance_parse_question_evaluation",
        },
    )?;
    if claimed != question_evaluation {
        return Err(p7_provenance_error(
            "detail question evaluation contract mismatch",
        ));
    }
    validate_p7_no_gold_ablation(row, question_evaluation.is_evidence_question())?;
    for field in [
        "index_diagnostics",
        "graph_index_report",
        "facet_index_report",
        "stage_diagnostics",
        "p7_loss_ledger",
        "eval_delivery_report",
        "final_projection_delivery_report",
        "sdk_projection_delivery_manifest",
        "runner_projection_digest_observation",
        "final_projection_integrity",
        "privacy_report",
    ] {
        if row.get(field).is_none_or(serde_json::Value::is_null) {
            return Err(p7_provenance_error("P7 detail proof field missing"));
        }
    }
    validate_p7_stage_candidate_reports(row)?;
    aggregate.questions = aggregate.questions.saturating_add(1);
    if question_evaluation.is_evidence_question() {
        aggregate.evidence_questions = aggregate.evidence_questions.saturating_add(1);
    }
    aggregate.write_errors = aggregate.write_errors.saturating_add(usize::from(
        !row.get("write_error")
            .is_none_or(serde_json::Value::is_null),
    ));
    aggregate.recall_errors = aggregate.recall_errors.saturating_add(usize::from(
        !row.get("recall_error")
            .is_none_or(serde_json::Value::is_null),
    ));

    let final_delivery = row
        .get("final_projection_delivery_report")
        .ok_or_else(|| p7_provenance_error("final projection delivery report missing"))?;
    let rendered_candidates = p7_rendered_candidates_from_delivery(final_delivery)?;
    let matched_gold = p7_match_gold_groups(&expected.gold_sources, &rendered_candidates);
    let gold_group_count = p7_canonical_groups(&expected.gold_sources).len();
    let any_hit = !matched_gold.is_empty();
    let all_hit = gold_group_count > 0 && matched_gold.len() == gold_group_count;
    if p7_required_bool(row, "any_evidence_hit", "detail any hit missing")? != any_hit
        || p7_required_bool(row, "all_evidence_hit", "detail all hit missing")? != all_hit
    {
        return Err(p7_provenance_error(
            "detail final rendered hit fact mismatch",
        ));
    }
    aggregate.any_evidence_hit = aggregate
        .any_evidence_hit
        .saturating_add(usize::from(any_hit));
    aggregate.all_evidence_hit = aggregate
        .all_evidence_hit
        .saturating_add(usize::from(all_hit));

    accumulate_p7_stage_hits(aggregate, row, expected)?;
    accumulate_p7_index_diagnostics(aggregate, row)?;
    accumulate_p7_w41_diagnostics(aggregate, row, expected)?;
    if question_evaluation.is_evidence_question() {
        accumulate_p7_ablation(aggregate, row, expected)?;
    }
    accumulate_p7_loss(aggregate, row, expected)?;
    accumulate_p7_production_delivery(aggregate, row)?;
    Ok(())
}

pub(super) fn validate_p7_no_gold_ablation(
    row: &serde_json::Value,
    is_evidence_question: bool,
) -> Result<()> {
    if is_evidence_question {
        return Ok(());
    }
    let report = row
        .get("ablation_report")
        .ok_or_else(|| p7_provenance_error("SDK ablation applicability missing"))?;
    let valid_no_gold_contract =
        p7_required_str(report, "method", "no-gold SDK ablation method missing")?
            == P7_ABLATION_METHOD
            && p7_row_string_array(report, "required_slices")?.is_empty()
            && p7_required_array(report, "slices", "no-gold SDK ablation slices missing")?
                .is_empty()
            && !p7_required_bool(
                report,
                "delivery_contribution_proven",
                "no-gold SDK ablation contribution flag missing",
            )?
            && p7_required_usize(
                report,
                "render_growth",
                "no-gold SDK ablation render growth missing",
            )? == 0
            && p7_row_string_array(report, "blocked_reasons")?.is_empty();
    if !valid_no_gold_contract {
        return Err(p7_provenance_error(
            "no-gold SDK ablation report is not the exact not-applicable contract",
        ));
    }
    Ok(())
}

pub(super) fn validate_p7_no_external_locators(value: &serde_json::Value) -> Result<()> {
    match value {
        serde_json::Value::String(value) if value.contains("external_eval:") => Err(
            p7_provenance_error("P7 detail exposes a raw external evaluation locator"),
        ),
        serde_json::Value::Array(values) => {
            for value in values {
                validate_p7_no_external_locators(value)?;
            }
            Ok(())
        }
        serde_json::Value::Object(values) => {
            for value in values.values() {
                validate_p7_no_external_locators(value)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub(super) fn accumulate_p7_stage_hits(
    aggregate: &mut P7DetailAggregate,
    row: &serde_json::Value,
    expected: &P7ExpectedQuestionIdentity,
) -> Result<()> {
    let final_delivery = row
        .get("final_projection_delivery_report")
        .ok_or_else(|| p7_provenance_error("final projection delivery report missing"))?;
    let rendered_sources = p7_row_string_array(row, "rendered_sources")?;
    if rendered_sources != p7_rendered_sources_from_delivery(final_delivery)? {
        return Err(p7_provenance_error(
            "rendered sources are not owned by final projection delivery",
        ));
    }
    let projection_selected_sources = p7_row_string_array(row, "projection_selected_sources")?;
    if projection_selected_sources != p7_selected_sources_from_delivery(final_delivery)? {
        return Err(p7_provenance_error(
            "projection selected sources are not owned by final projection delivery",
        ));
    }
    let stages = [
        ("source", "source"),
        ("expanded", "expanded"),
        ("reranked", "reranked"),
        ("eval_selected", "selected"),
        ("projection_selected", "projection_selected"),
        ("final_rendered", "rendered"),
    ];
    for (field, stage) in stages {
        let candidates = p7_stage_candidates(row, field)?;
        let matched = p7_matched_gold_group_set(&expected.gold_sources, &candidates);
        let gold_count = p7_canonical_groups(&expected.gold_sources).len();
        let any = usize::from(!matched.is_empty());
        let all = usize::from(gold_count > 0 && matched.len() == gold_count);
        match stage {
            "source" => {
                aggregate.stage_hit_counts.source_any_evidence_hit += any;
                aggregate.stage_hit_counts.source_all_evidence_hit += all;
            }
            "expanded" => {
                aggregate.stage_hit_counts.expanded_any_evidence_hit += any;
                aggregate.stage_hit_counts.expanded_all_evidence_hit += all;
            }
            "reranked" => {
                aggregate.stage_hit_counts.reranked_any_evidence_hit += any;
                aggregate.stage_hit_counts.reranked_all_evidence_hit += all;
            }
            "selected" => {
                aggregate.stage_hit_counts.selected_any_evidence_hit += any;
                aggregate.stage_hit_counts.selected_all_evidence_hit += all;
            }
            "projection_selected" => {
                aggregate
                    .stage_hit_counts
                    .projection_selected_any_evidence_hit += any;
                aggregate
                    .stage_hit_counts
                    .projection_selected_all_evidence_hit += all;
            }
            "rendered" => {
                aggregate.stage_hit_counts.rendered_any_evidence_hit += any;
                aggregate.stage_hit_counts.rendered_all_evidence_hit += all;
            }
            _ => unreachable!(),
        }
    }
    let canonical_groups = p7_canonical_groups(&expected.gold_sources);
    let expected_question_type = match canonical_groups.len() {
        0 => "no_gold",
        1 => "single_gold",
        _ => "multi_gold",
    };
    let typed_question_contract_present = row.get("question_evaluation").is_some();
    if (!canonical_groups.is_empty() || typed_question_contract_present)
        && row
            .get("stage_diagnostics")
            .and_then(|diagnostics| diagnostics.get("question_type"))
            .and_then(serde_json::Value::as_str)
            != Some(expected_question_type)
    {
        return Err(p7_provenance_error("detail question type mismatch"));
    }
    Ok(())
}

pub(super) fn accumulate_p7_index_diagnostics(
    aggregate: &mut P7DetailAggregate,
    row: &serde_json::Value,
) -> Result<()> {
    let claimed = row
        .get("index_diagnostics")
        .ok_or_else(|| p7_provenance_error("detail index diagnostics missing"))?;
    let derived = p7_index_diagnostics_from_raw_reports(row)?;
    let derived_value = serde_json::to_value(&derived).map_err(|source| Error::Other {
        source: Box::new(source),
        stage: "p7_provenance_serialize_recomputed_index_diagnostics",
    })?;
    if claimed != &derived_value {
        return Err(p7_provenance_error(
            "per-question index diagnostics do not match raw SDK reports",
        ));
    }
    add_index_diagnostics(&mut aggregate.index_diagnostics, &derived);
    Ok(())
}

pub(super) fn p7_index_diagnostics_from_raw_reports(
    row: &serde_json::Value,
) -> Result<W4ExternalNoisyIndexDiagnostics> {
    let graph = row
        .get("graph_index_report")
        .ok_or_else(|| p7_provenance_error("raw graph index report missing"))?;
    let facet = row
        .get("facet_index_report")
        .ok_or_else(|| p7_provenance_error("raw facet index report missing"))?;
    validate_p7_safe_graph_index_report(graph)?;
    p7_required_usize(
        graph,
        "index_doc_count",
        "graph index document count missing",
    )?;
    let matched_source_anchor_count = p7_required_usize(
        graph,
        "matched_source_anchor_count",
        "graph matched source anchor count missing",
    )?;
    let indexed_neighbor_count = p7_required_usize(
        graph,
        "indexed_neighbor_count",
        "graph indexed neighbor count missing",
    )?;
    let manifest_contract_verified = p7_required_bool(
        graph,
        "manifest_contract_verified",
        "graph manifest contract verification missing",
    )?;
    let selected_dependency_chain_verified = p7_required_bool(
        graph,
        "selected_dependency_chain_verified",
        "graph selected dependency chain verification missing",
    )?;
    let full_scope_closure_verified = p7_required_bool(
        graph,
        "full_scope_closure_verified",
        "graph full-scope closure verification missing",
    )?;
    let manifest_generation_present = p7_required_bool(
        graph,
        "manifest_generation_present",
        "graph manifest generation presence missing",
    )?;
    let graph_revision_present = p7_required_bool(
        graph,
        "graph_revision_present",
        "graph revision presence missing",
    )?;
    let scope_digest_present = p7_required_bool(
        graph,
        "scope_digest_present",
        "graph scope digest presence missing",
    )?;
    let maintenance_required = p7_required_bool(
        graph,
        "maintenance_required",
        "graph maintenance requirement missing",
    )?;
    let incident_present =
        p7_required_bool(graph, "incident_present", "graph incident presence missing")?;
    let read_path_mutation_delta = p7_required_usize(
        graph,
        "read_path_mutation_delta",
        "graph read-path mutation delta missing",
    )?;
    let graph_used = p7_required_bool(graph, "used", "graph index used claim missing")?;

    let posting_key_lookup_count = p7_required_usize(
        facet,
        "posting_key_lookup_count",
        "facet posting key lookup count missing",
    )?;
    let manifest_matched_posting_count = p7_required_usize(
        facet,
        "manifest_matched_posting_count",
        "facet manifest-matched posting count missing",
    )?;
    let posting_doc_read_count = p7_required_usize(
        facet,
        "posting_doc_read_count",
        "facet posting read count missing",
    )?;
    let owner_key_lookup_count = p7_required_usize(
        facet,
        "owner_key_lookup_count",
        "facet owner key lookup count missing",
    )?;
    let owner_doc_read_count = p7_required_usize(
        facet,
        "owner_doc_read_count",
        "facet owner read count missing",
    )?;
    p7_required_usize(
        facet,
        "manifest_owner_doc_count",
        "facet manifest owner document count missing",
    )?;
    p7_required_usize(
        facet,
        "manifest_posting_doc_count",
        "facet manifest posting document count missing",
    )?;
    p7_required_usize(facet, "render_growth", "facet render growth claim missing")?;
    let manifest_integrity_verified = p7_required_bool(
        facet,
        "manifest_integrity_verified",
        "facet manifest integrity claim missing",
    )?;
    let facet_used = p7_required_bool(facet, "used", "facet index used claim missing")?;
    let facet_failure_count =
        p7_required_usize(facet, "failure_count", "facet failure count missing")?;
    let facet_integrity_failure_count = p7_required_usize(
        facet,
        "integrity_failure_count",
        "facet integrity failure count missing",
    )?;
    if facet_integrity_failure_count > facet_failure_count {
        return Err(p7_provenance_error(
            "facet integrity failure count exceeds raw failures",
        ));
    }
    if facet_used
        && (posting_key_lookup_count == 0
            || manifest_matched_posting_count > posting_key_lookup_count)
    {
        return Err(p7_provenance_error(
            "used facet report has an invalid posting lookup proof",
        ));
    }
    if facet_used
        && manifest_integrity_verified
        && (posting_doc_read_count != manifest_matched_posting_count
            || owner_doc_read_count != owner_key_lookup_count
            || (manifest_matched_posting_count == 0
                && (owner_key_lookup_count != 0 || owner_doc_read_count != 0))
            || (manifest_matched_posting_count > 0 && owner_key_lookup_count == 0))
    {
        return Err(p7_provenance_error(
            "verified facet report has an inconsistent bounded read proof",
        ));
    }
    Ok(W4ExternalNoisyIndexDiagnostics {
        questions_with_index_report: 1,
        index_used_questions: usize::from(graph_used),
        fallback_full_scan_questions: usize::from(p7_required_bool(
            graph,
            "fallback_full_scan",
            "graph fallback claim missing",
        )?),
        source_candidate_count: p7_required_usize(
            graph,
            "source_candidate_count",
            "graph source candidate count missing",
        )?,
        matched_source_anchor_count,
        unmatched_source_anchor_count: p7_required_usize(
            graph,
            "unmatched_source_anchor_count",
            "graph unmatched source anchor count missing",
        )?,
        indexed_neighbor_count,
        filtered_node_count: p7_required_usize(
            graph,
            "filtered_node_count",
            "graph filtered node count missing",
        )?,
        filtered_edge_count: p7_required_usize(
            graph,
            "filtered_edge_count",
            "graph filtered edge count missing",
        )?,
        filtered_backlink_count: p7_required_usize(
            graph,
            "filtered_backlink_count",
            "graph filtered backlink count missing",
        )?,
        failure_count: p7_required_usize(graph, "failure_count", "graph failure count missing")?,
        graph_manifest_contract_verified_questions: usize::from(
            graph_used && manifest_contract_verified,
        ),
        graph_selected_dependency_chain_verified_questions: usize::from(
            graph_used && selected_dependency_chain_verified,
        ),
        graph_full_scope_closure_verified_questions: usize::from(
            graph_used && full_scope_closure_verified,
        ),
        graph_manifest_generation_present_questions: usize::from(
            graph_used && manifest_generation_present,
        ),
        graph_revision_present_questions: usize::from(graph_used && graph_revision_present),
        graph_scope_digest_present_questions: usize::from(graph_used && scope_digest_present),
        graph_maintenance_required_questions: usize::from(maintenance_required),
        graph_incident_questions: usize::from(incident_present),
        graph_read_path_mutation_delta: read_path_mutation_delta,
        facet_questions_with_index_report: 1,
        facet_index_used_questions: usize::from(facet_used),
        facet_report_only_questions: usize::from(p7_required_bool(
            facet,
            "report_only",
            "facet report-only claim missing",
        )?),
        facet_fallback_full_scan_questions: usize::from(p7_required_bool(
            facet,
            "fallback_full_scan",
            "facet fallback claim missing",
        )?),
        facet_source_candidate_count: p7_required_usize(
            facet,
            "source_candidate_count",
            "facet source candidate count missing",
        )?,
        facet_matched_source_candidate_count: p7_required_usize(
            facet,
            "matched_source_candidate_count",
            "facet matched source candidate count missing",
        )?,
        facet_posting_key_lookup_count: posting_key_lookup_count,
        facet_manifest_matched_posting_count: manifest_matched_posting_count,
        facet_posting_doc_read_count: posting_doc_read_count,
        facet_owner_key_lookup_count: owner_key_lookup_count,
        facet_owner_doc_read_count: owner_doc_read_count,
        facet_zero_posting_key_lookup_questions: usize::from(
            facet_used && posting_key_lookup_count == 0,
        ),
        facet_clean_zero_hit_questions: usize::from(
            facet_used
                && manifest_integrity_verified
                && manifest_matched_posting_count == 0
                && posting_doc_read_count == 0
                && owner_key_lookup_count == 0
                && owner_doc_read_count == 0,
        ),
        facet_manifest_integrity_verified_questions: usize::from(
            facet_used && manifest_integrity_verified,
        ),
        facet_manifest_integrity_failure_count: usize::from(
            facet_used && !manifest_integrity_verified,
        ),
        facet_exact_match_count: p7_required_usize(
            facet,
            "exact_facet_match_count",
            "facet exact match count missing",
        )?,
        facet_expanded_match_count: p7_required_usize(
            facet,
            "expanded_facet_match_count",
            "facet expanded match count missing",
        )?,
        facet_failure_count: facet_integrity_failure_count,
    })
}

pub(super) fn validate_p7_safe_graph_index_report(report: &serde_json::Value) -> Result<()> {
    let fields = report
        .as_object()
        .ok_or_else(|| p7_provenance_error("raw graph index report must be an object"))?;
    const FORBIDDEN_RAW_FIELDS: [&str; 8] = [
        "owner",
        "manifest_generation",
        "graph_revision",
        "scope_digest",
        "incident_token",
        "source_anchor_ids",
        "unmatched_source_anchor_ids",
        "expanded_node_ids",
    ];
    if fields.keys().any(|field| {
        FORBIDDEN_RAW_FIELDS.contains(&field.as_str())
            || field.ends_with("_id")
            || field.ends_with("_ids")
    }) {
        return Err(p7_provenance_error(
            "raw graph index report exposes a digest, token, or raw id",
        ));
    }
    if fields
        .values()
        .any(|value| !value.is_boolean() && value.as_u64().is_none())
    {
        return Err(p7_provenance_error(
            "raw graph index report must contain only safe booleans and counters",
        ));
    }
    Ok(())
}

pub(super) fn accumulate_p7_w41_diagnostics(
    aggregate: &mut P7DetailAggregate,
    row: &serde_json::Value,
    expected: &P7ExpectedQuestionIdentity,
) -> Result<()> {
    const STAGES: [&str; 5] = ["source", "expanded", "reranked", "selected", "rendered"];
    let diagnostics = row
        .get("stage_diagnostics")
        .ok_or_else(|| p7_provenance_error("stage diagnostics missing"))?;
    let gold_groups = p7_canonical_groups(&expected.gold_sources);
    let question_type = match gold_groups.len() {
        0 => "no_gold",
        1 => "single_gold",
        _ => "multi_gold",
    };
    let diagnostic_gold = p7_string_array(
        diagnostics
            .get("gold_evidence_refs")
            .ok_or_else(|| p7_provenance_error("W4.1 gold evidence refs missing"))?,
        "W4.1 gold evidence refs must be strings",
    )?;
    if p7_required_str(diagnostics, "suite", "W4.1 suite missing")?
        != p7_required_str(row, "suite", "detail suite missing")?
        || p7_required_str(diagnostics, "question_id", "W4.1 question_id missing")?
            != expected.question_id
        || p7_required_str(diagnostics, "question_type", "W4.1 question type missing")?
            != question_type
        || p7_required_usize(diagnostics, "evidence_count", "W4.1 evidence count missing")?
            != gold_groups.len()
        || p7_canonical_groups(&diagnostic_gold) != gold_groups
    {
        return Err(p7_provenance_error("W4.1 detail identity mismatch"));
    }

    let stage_candidates = [
        ("source", p7_stage_candidates(row, "source")?),
        ("expanded", p7_stage_candidates(row, "expanded")?),
        ("reranked", p7_stage_candidates(row, "reranked")?),
        ("selected", p7_stage_candidates(row, "eval_selected")?),
        ("rendered", p7_stage_candidates(row, "eval_rendered")?),
    ];
    let mut derived_matched = BTreeMap::new();
    let mut derived_missing = BTreeMap::new();
    let mut derived_ranks = BTreeMap::new();
    let mut first_any = None;
    let mut first_all = None;
    for (stage, candidates) in &stage_candidates {
        let matches = p7_match_gold_groups(&expected.gold_sources, candidates);
        let matched = matches
            .iter()
            .map(|(_, group)| group.clone())
            .collect::<BTreeSet<_>>();
        let missing = gold_groups
            .difference(&matched)
            .cloned()
            .collect::<BTreeSet<_>>();
        let ranks = matches
            .into_iter()
            .filter_map(|(candidate_id, group)| {
                candidates
                    .iter()
                    .position(|candidate| candidate.candidate_id == candidate_id)
                    .map(|rank| (group, rank + 1))
            })
            .collect::<BTreeMap<_, _>>();
        if first_any.is_none() && !matched.is_empty() {
            first_any = Some((*stage).to_string());
        }
        if first_all.is_none() && !gold_groups.is_empty() && missing.is_empty() {
            first_all = Some((*stage).to_string());
        }
        derived_matched.insert((*stage).to_string(), matched);
        derived_missing.insert((*stage).to_string(), missing);
        derived_ranks.insert((*stage).to_string(), ranks);
    }
    if p7_optional_str(
        diagnostics,
        "first_any_hit_stage",
        "W4.1 first any-hit stage missing",
    )? != first_any.as_deref()
        || p7_optional_str(
            diagnostics,
            "first_all_hit_stage",
            "W4.1 first all-hit stage missing",
        )? != first_all.as_deref()
        || p7_stage_evidence_groups(diagnostics, "matched_gold_by_stage")? != derived_matched
        || p7_stage_evidence_groups(diagnostics, "missing_gold_by_stage")? != derived_missing
    {
        return Err(p7_provenance_error(
            "W4.1 stage claims do not match detail stage sources",
        ));
    }
    let miss_after_expanded = !gold_groups.is_empty()
        && derived_missing
            .get("expanded")
            .is_some_and(|missing| !missing.is_empty());
    if p7_required_bool(
        diagnostics,
        "miss_after_expanded",
        "W4.1 expanded miss claim missing",
    )? != miss_after_expanded
    {
        return Err(p7_provenance_error(
            "W4.1 expanded miss claim does not match detail stages",
        ));
    }

    let ranks = p7_required_array(diagnostics, "gold_rank_by_stage", "W4.1 gold ranks missing")?;
    let mut seen_ranks = BTreeSet::new();
    let mut found_count = 0_usize;
    let mut missing_count = 0_usize;
    let mut rank_sum = 0_usize;
    for rank in ranks {
        let stage = p7_required_str(rank, "stage", "W4.1 gold rank stage missing")?;
        if !STAGES.contains(&stage) {
            return Err(p7_provenance_error("W4.1 gold rank stage is unknown"));
        }
        let evidence_ref =
            p7_required_str(rank, "evidence_ref", "W4.1 gold rank evidence ref missing")?;
        let evidence_groups = p7_canonical_groups(&[evidence_ref.to_string()]);
        if evidence_groups.len() != 1 {
            return Err(p7_provenance_error(
                "W4.1 gold rank evidence ref is not exact",
            ));
        }
        let evidence_group = evidence_groups
            .iter()
            .next()
            .expect("single canonical evidence group")
            .clone();
        if !gold_groups.contains(&evidence_group)
            || !seen_ranks.insert((stage.to_string(), evidence_group.clone()))
        {
            return Err(p7_provenance_error(
                "W4.1 gold rank identity is missing or duplicated",
            ));
        }
        let rank_value = match rank.get("rank") {
            Some(value) if value.is_null() => None,
            Some(value) => Some(
                value
                    .as_u64()
                    .and_then(|value| usize::try_from(value).ok())
                    .filter(|value| *value > 0)
                    .ok_or_else(|| p7_provenance_error("W4.1 gold rank is invalid"))?,
            ),
            None => return Err(p7_provenance_error("W4.1 gold rank value missing")),
        };
        let expected_rank = derived_ranks
            .get(stage)
            .and_then(|ranks| ranks.get(&evidence_group))
            .copied();
        if expected_rank != rank_value {
            return Err(p7_provenance_error(
                "W4.1 gold rank does not match candidate-bound stage evidence",
            ));
        }
        if let Some(rank_value) = rank_value {
            found_count = found_count.saturating_add(1);
            rank_sum = rank_sum.saturating_add(rank_value);
        } else {
            missing_count = missing_count.saturating_add(1);
        }
    }
    if seen_ranks.len() != STAGES.len().saturating_mul(gold_groups.len()) {
        return Err(p7_provenance_error("W4.1 gold rank matrix is incomplete"));
    }

    let w41 = &mut aggregate.w4_1_diagnostics;
    w41.questions_with_w4_1_diagnostics = w41.questions_with_w4_1_diagnostics.saturating_add(1);
    if let Some(stage) = first_any {
        p7_increment(&mut w41.first_any_hit_stage_counts, &stage, 1);
    }
    if let Some(stage) = first_all {
        p7_increment(&mut w41.first_all_hit_stage_counts, &stage, 1);
    }
    for stage in STAGES {
        p7_increment(
            &mut w41.missing_gold_by_stage_counts,
            stage,
            derived_missing.get(stage).map_or(0, BTreeSet::len),
        );
    }
    w41.miss_after_expanded_count = w41
        .miss_after_expanded_count
        .saturating_add(usize::from(miss_after_expanded));
    w41.gold_rank_found_count = w41.gold_rank_found_count.saturating_add(found_count);
    w41.gold_rank_missing_count = w41.gold_rank_missing_count.saturating_add(missing_count);
    w41.gold_rank_sum = w41.gold_rank_sum.saturating_add(rank_sum);
    w41.truncated_count = w41.truncated_count.saturating_add(p7_required_usize(
        diagnostics,
        "truncated_count",
        "W4.1 truncated count missing",
    )?);
    for reason in p7_string_array(
        diagnostics
            .get("blocked_reasons")
            .ok_or_else(|| p7_provenance_error("W4.1 blocked reasons missing"))?,
        "W4.1 blocked reasons must be strings",
    )? {
        p7_increment(&mut w41.blocked_reason_counts, &reason, 1);
    }
    p7_increment(&mut w41.question_type_counts, question_type, 1);
    p7_increment(
        &mut w41.evidence_count_buckets,
        p7_evidence_count_bucket(gold_groups.len()),
        1,
    );
    let signature = p7_stage_candidates(row, "source")?
        .into_iter()
        .map(|candidate| {
            format!(
                "{}:{}",
                candidate.candidate_id,
                candidate.canonical_evidence_groups.join(",")
            )
        })
        .collect::<Vec<_>>()
        .join("|");
    p7_increment(&mut aggregate.source_signature_counts, &signature, 1);
    aggregate.refresh_source_signature_diagnostics();
    Ok(())
}

pub(super) fn p7_stage_evidence_groups(
    diagnostics: &serde_json::Value,
    field: &str,
) -> Result<BTreeMap<String, BTreeSet<String>>> {
    const STAGES: [&str; 5] = ["source", "expanded", "reranked", "selected", "rendered"];
    let mut by_stage = BTreeMap::new();
    for entry in p7_required_array(diagnostics, field, "W4.1 stage evidence matrix missing")? {
        let stage = p7_required_str(entry, "stage", "W4.1 stage evidence name missing")?;
        if !STAGES.contains(&stage) {
            return Err(p7_provenance_error("W4.1 stage evidence name is unknown"));
        }
        let evidence_refs = p7_string_array(
            entry
                .get("evidence_refs")
                .ok_or_else(|| p7_provenance_error("W4.1 stage evidence refs missing"))?,
            "W4.1 stage evidence refs must be strings",
        )?;
        if by_stage
            .insert(stage.to_string(), p7_canonical_groups(&evidence_refs))
            .is_some()
        {
            return Err(p7_provenance_error("W4.1 stage evidence is duplicated"));
        }
    }
    if by_stage.len() != STAGES.len() {
        return Err(p7_provenance_error(
            "W4.1 stage evidence matrix is incomplete",
        ));
    }
    Ok(by_stage)
}

pub(super) fn p7_evidence_count_bucket(count: usize) -> &'static str {
    match count {
        0 => "0",
        1 => "1",
        2 | 3 => "2_3",
        _ => "4_plus",
    }
}
