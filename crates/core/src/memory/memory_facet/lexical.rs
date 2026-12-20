use std::collections::BTreeSet;

pub(super) const MAX_LONG_TERM_DERIVED_LEXICAL_FACETS: usize = 12;

const LATIN_STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "at", "be", "did", "do", "does", "for", "from", "has", "have", "in",
    "is", "it", "of", "on", "or", "the", "to", "was", "were", "what", "when", "where", "which",
    "who", "why", "with", "would",
];

const CJK_QUERY_STOP_WORDS: &[&str] = &[
    "什么",
    "多少",
    "哪天",
    "哪个",
    "哪里",
    "哪儿",
    "怎么",
    "怎样",
    "是否",
    "是不是",
    "是多少",
    "有没有",
    "记得",
    "知道",
    "请问",
    "告诉",
    "一下",
    "可以",
    "那个",
    "这个",
    "那条",
    "这条",
    "哪些",
    "为什么",
    "怎么样",
    "你还",
    "记得那",
    "你记",
    "还记",
    "我还",
    "我的",
    "你的",
    "他的",
    "她的",
    "它的",
    "我们",
    "你们",
    "他们",
    "就是",
    "一个",
    "一下吗",
    "知道吗",
    "记得吗",
    "问你",
    "那只",
    "这只",
];

const CJK_QUERY_SHELL_SUBSTRINGS: &[&str] = &["请问", "知道", "记得", "什么", "多少", "怎么"];

const CJK_DERIVED_EXTRA_STOP_WORDS: &[&str] = &[
    "用户", "喜欢", "表示", "平时", "经常", "需要", "比较", "没有", "已经", "目前", "自己", "以及",
    "因为", "所以", "如果", "但是", "并且", "而且", "通常", "一般", "主要", "基本", "非常", "特别",
    "一直", "总是", "正在", "希望", "打算", "计划", "关于", "方面", "时候", "地方", "东西", "事情",
    "问题", "生活", "日常",
];

fn is_cjk_boundary_particle(term: &str) -> bool {
    matches!(
        term.chars().last(),
        Some('吗' | '呢' | '吧' | '呀' | '啊' | '的' | '了')
    ) || matches!(
        term.chars().next(),
        Some('吗' | '呢' | '吧' | '呀' | '啊' | '的' | '了' | '么')
    )
}

fn is_cjk_stop_term(term: &str, derived_prose: bool) -> bool {
    if is_cjk_boundary_particle(term)
        || CJK_QUERY_STOP_WORDS.contains(&term)
        || CJK_QUERY_SHELL_SUBSTRINGS.iter().any(|s| term.contains(s))
    {
        return true;
    }
    derived_prose && CJK_DERIVED_EXTRA_STOP_WORDS.contains(&term)
}

fn collect_latin_and_cjk_runs(input: &str) -> (Vec<String>, Vec<Vec<char>>) {
    let mut latin_terms = Vec::new();
    let mut latin_token = String::new();
    let mut cjk_runs = Vec::<Vec<char>>::new();
    let flush_latin = |token: &mut String, out: &mut Vec<String>| {
        if token.is_empty() {
            return;
        }
        let raw = std::mem::take(token);
        let trimmed = raw
            .trim_matches(|ch: char| ch == '-' || ch == '_')
            .to_ascii_lowercase();
        let len = trimmed.chars().count();
        if (2..=64).contains(&len) && !LATIN_STOP_WORDS.contains(&trimmed.as_str()) {
            out.push(trimmed);
        }
    };
    for ch in input.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            if cjk_runs.last().is_some_and(|run| !run.is_empty()) {
                cjk_runs.push(Vec::new());
            }
            latin_token.push(ch);
        } else if crate::util::is_cjk(ch) {
            flush_latin(&mut latin_token, &mut latin_terms);
            if cjk_runs.last().is_none_or(|run| run.is_empty()) {
                cjk_runs.push(Vec::new());
            }
            cjk_runs.last_mut().expect("CJK run exists").push(ch);
        } else {
            flush_latin(&mut latin_token, &mut latin_terms);
            if cjk_runs.last().is_some_and(|run| !run.is_empty()) {
                cjk_runs.push(Vec::new());
            }
        }
    }
    (latin_terms, cjk_runs)
}

fn extract_cjk_interleaved_terms(
    active_runs: &[&Vec<char>],
    max_cjk_terms: usize,
    filter_stop_words: bool,
    derived_prose: bool,
) -> Vec<String> {
    let max_run_len = active_runs.iter().map(|run| run.len()).max().unwrap_or(0);
    let mut cjk_terms = Vec::new();
    let mut cjk_seen = BTreeSet::new();
    'cjk_outer: for distance in 0..max_run_len {
        let mut any_in_range = false;
        for run in active_runs {
            for width in [3usize, 2] {
                if run.len() < width {
                    continue;
                }
                let max_distance = (run.len() - width) / 2;
                if distance > max_distance {
                    continue;
                }
                any_in_range = true;
                let right = run.len() - width - distance;
                let left = distance;
                let starts: &[usize] = if right == left {
                    &[left]
                } else {
                    &[right, left]
                };
                for &start in starts {
                    let term = run[start..start + width].iter().collect::<String>();
                    if filter_stop_words && is_cjk_stop_term(&term, derived_prose) {
                        continue;
                    }
                    if cjk_seen.insert(term.clone()) {
                        cjk_terms.push(term);
                        if cjk_terms.len() >= max_cjk_terms {
                            break 'cjk_outer;
                        }
                    }
                }
            }
        }
        if !any_in_range {
            break;
        }
    }
    cjk_terms
}

fn extract_mixed_lexical_terms_inner(
    input: &str,
    max_terms: usize,
    derived_prose: bool,
) -> Vec<String> {
    if max_terms == 0 {
        return Vec::new();
    }
    let (latin_terms, cjk_runs) = collect_latin_and_cjk_runs(input);
    let active_runs: Vec<&Vec<char>> = cjk_runs.iter().filter(|run| run.len() >= 2).collect();
    let max_cjk_terms = max_terms.saturating_mul(2);
    let mut cjk_terms =
        extract_cjk_interleaved_terms(&active_runs, max_cjk_terms, true, derived_prose);
    if cjk_terms.is_empty() && !active_runs.is_empty() && !derived_prose {
        cjk_terms = extract_cjk_interleaved_terms(&active_runs, max_cjk_terms, false, false);
    }
    let mut seen = BTreeSet::new();
    let mut merged = Vec::with_capacity(max_terms.min(latin_terms.len() + cjk_terms.len()));
    let max_len = latin_terms.len().max(cjk_terms.len());
    for index in 0..max_len {
        for candidate in [latin_terms.get(index), cjk_terms.get(index)]
            .into_iter()
            .flatten()
        {
            if seen.insert(candidate.clone()) {
                merged.push(candidate.clone());
                if merged.len() >= max_terms {
                    return merged;
                }
            }
        }
    }
    merged
}

/// Extracts interleaved normalized Latin/alphanumeric identifiers and CJK
/// 2/3-gram terms as the single source of truth for mixed lexical retrieval.
pub fn extract_mixed_lexical_terms(input: &str, max_terms: usize) -> Vec<String> {
    extract_mixed_lexical_terms_inner(input, max_terms, false)
}

fn has_long_cjk_run(input: &str) -> bool {
    let mut run_len = 0usize;
    for ch in input.chars() {
        if crate::util::is_cjk(ch) {
            run_len += 1;
            if run_len >= 4 {
                return true;
            }
        } else {
            run_len = 0;
        }
    }
    false
}

/// Derives bounded lexical keyword facets from long (`>= 4` CJK chars) explicit
/// `keywords` (so 4-char semantic anchors match 2/3-gram free-text queries),
/// `topic` (priority), and `content`, capped at `MAX_LONG_TERM_DERIVED_LEXICAL_FACETS`.
/// Never emits `< 2`-char postings and never inspects `supporting_citations`.
pub(super) fn extract_long_term_derived_lexical_terms(
    topic: &str,
    content: &str,
    raw_keywords: &[String],
    existing_keywords: &BTreeSet<String>,
) -> Vec<String> {
    let mut out = Vec::with_capacity(MAX_LONG_TERM_DERIVED_LEXICAL_FACETS);
    let mut seen = existing_keywords.clone();
    for kw in raw_keywords {
        if out.len() >= MAX_LONG_TERM_DERIVED_LEXICAL_FACETS {
            break;
        }
        if !has_long_cjk_run(kw) {
            continue;
        }
        for term in extract_mixed_lexical_terms_inner(kw, 4, true) {
            if term.chars().count() < 2 {
                continue;
            }
            if seen.insert(term.clone()) {
                out.push(term);
                if out.len() >= MAX_LONG_TERM_DERIVED_LEXICAL_FACETS {
                    break;
                }
            }
        }
    }
    for source in [topic, content] {
        if out.len() >= MAX_LONG_TERM_DERIVED_LEXICAL_FACETS {
            break;
        }
        let budget = MAX_LONG_TERM_DERIVED_LEXICAL_FACETS.saturating_mul(2);
        for term in extract_mixed_lexical_terms_inner(source, budget, true) {
            if term.chars().count() < 2 {
                continue;
            }
            if seen.insert(term.clone()) {
                out.push(term);
                if out.len() >= MAX_LONG_TERM_DERIVED_LEXICAL_FACETS {
                    break;
                }
            }
        }
    }
    out
}
