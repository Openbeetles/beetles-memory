use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::lexer::{tokenize, Token};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ItemKind {
    Struct,
    Enum,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EnumTagging {
    External,
    Internal,
    Adjacent,
    Untagged,
}

#[derive(Debug)]
pub(super) struct ScannedType {
    pub(super) rel_path: String,
    pub(super) kind: ItemKind,
    pub(super) name: String,
    pub(super) wire_name: String,
    pub(super) named_struct: bool,
    pub(super) has_deserialize: bool,
    pub(super) has_deny_unknown_fields: bool,
    pub(super) enum_tagging: Option<EnumTagging>,
    pub(super) has_struct_variant: bool,
    pub(super) has_variant_deny_unknown_fields: bool,
    pub(super) has_serde_alias: bool,
}

#[derive(Debug)]
pub(super) struct ScanReport {
    pub(super) types: Vec<ScannedType>,
    pub(super) unadapted_macros: Vec<String>,
}

fn find_balanced_end(tokens: &[Token], open_idx: usize, open: Token, close: Token) -> usize {
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < tokens.len() {
        if tokens[i] == open {
            depth += 1;
        } else if tokens[i] == close {
            depth -= 1;
            if depth == 0 {
                return i;
            }
        }
        i += 1;
    }
    tokens.len().saturating_sub(1)
}

fn split_top_level_commas(tokens: &[Token]) -> Vec<&[Token]> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, tok) in tokens.iter().enumerate() {
        match tok {
            Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
            Token::RParen | Token::RBracket | Token::RBrace => depth = depth.saturating_sub(1),
            Token::Comma if depth == 0 => {
                if start < i {
                    out.push(&tokens[start..i]);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        out.push(&tokens[start..]);
    }
    out
}

fn is_cfg_test_only(pred: &[Token]) -> bool {
    match pred {
        [Token::Ident(id)] if id == "test" => true,
        [Token::Ident(id), Token::LParen, ..] if id == "all" || id == "any" => {
            let end = find_balanced_end(pred, 1, Token::LParen, Token::RParen);
            let args = split_top_level_commas(&pred[2..end]);
            if id == "all" {
                args.iter().any(|arg| is_cfg_test_only(arg))
            } else {
                !args.is_empty() && args.iter().all(|arg| is_cfg_test_only(arg))
            }
        }
        _ => false,
    }
}

fn attr_is_cfg_test(attr: &[Token]) -> bool {
    if !matches!(attr.first(), Some(Token::Ident(s)) if s == "cfg")
        || !matches!(attr.get(1), Some(Token::LParen))
    {
        return false;
    }
    let end = find_balanced_end(attr, 1, Token::LParen, Token::RParen);
    is_cfg_test_only(&attr[2..end])
}

fn attr_is_test_fn(attr: &[Token]) -> bool {
    matches!(attr, [Token::Ident(s)] if s == "test")
        || matches!(attr.last(), Some(Token::Ident(s)) if s == "test")
            && attr
                .iter()
                .all(|t| matches!(t, Token::Ident(_) | Token::Other))
}

fn for_each_effective_attr<'a, F: FnMut(&'a [Token])>(attr: &'a [Token], f: &mut F) {
    if matches!(attr.first(), Some(Token::Ident(s)) if s == "cfg_attr")
        && matches!(attr.get(1), Some(Token::LParen))
    {
        let end = find_balanced_end(attr, 1, Token::LParen, Token::RParen);
        let parts = split_top_level_commas(&attr[2..end]);
        if parts.len() >= 2 && !is_cfg_test_only(parts[0]) {
            for inner in &parts[1..] {
                for_each_effective_attr(inner, f);
            }
        }
        return;
    }
    f(attr);
}

fn attr_path_value(attr: &[Token]) -> Option<String> {
    if attr.len() >= 3 && matches!(&attr[0], Token::Ident(s) if s == "path") && attr[1] == Token::Eq
    {
        if let Token::Str(val) = &attr[2] {
            return Some(val.clone());
        }
    }
    None
}

fn attrs_have_cfg_test(attrs: &[Vec<Token>]) -> bool {
    attrs.iter().any(|a| attr_is_cfg_test(a))
}

fn attrs_have_test_fn(attrs: &[Vec<Token>]) -> bool {
    attrs.iter().any(|a| attr_is_test_fn(a))
}

fn attrs_have_deserialize(attrs: &[Vec<Token>]) -> bool {
    let mut found = false;
    for attr in attrs {
        for_each_effective_attr(attr, &mut |eff| {
            if matches!(eff.first(), Some(Token::Ident(s)) if s == "derive")
                && eff
                    .iter()
                    .any(|t| matches!(t, Token::Ident(s) if s == "Deserialize"))
            {
                found = true;
            }
        });
    }
    found
}

#[derive(Default)]
struct SerdeMeta {
    deny_unknown_fields: bool,
    rename: Option<String>,
    has_tag: bool,
    has_content: bool,
    untagged: bool,
    has_alias: bool,
}

fn parse_serde_meta_from_attr(attr: &[Token], meta: &mut SerdeMeta) {
    for_each_effective_attr(attr, &mut |eff| {
        if !matches!(eff.first(), Some(Token::Ident(s)) if s == "serde")
            || !matches!(eff.get(1), Some(Token::LParen))
        {
            return;
        }
        let end = find_balanced_end(eff, 1, Token::LParen, Token::RParen);
        let inner = &eff[2..end];
        let mut i = 0usize;
        let mut paren_depth = 0usize;
        while i < inner.len() {
            match &inner[i] {
                Token::LParen => paren_depth += 1,
                Token::RParen => paren_depth = paren_depth.saturating_sub(1),
                Token::Ident(id) if paren_depth == 0 => {
                    let is_eq = matches!(inner.get(i + 1), Some(Token::Eq));
                    match id.as_str() {
                        "deny_unknown_fields" if !is_eq => meta.deny_unknown_fields = true,
                        "untagged" if !is_eq => meta.untagged = true,
                        "tag" if is_eq => meta.has_tag = true,
                        "content" if is_eq => meta.has_content = true,
                        "alias" if is_eq => meta.has_alias = true,
                        "rename" if is_eq => {
                            if let Some(Token::Str(val)) = inner.get(i + 2) {
                                meta.rename = Some(val.clone());
                            }
                        }
                        "rename" if matches!(inner.get(i + 1), Some(Token::LParen)) => {
                            let ren_end =
                                find_balanced_end(inner, i + 1, Token::LParen, Token::RParen);
                            for part in split_top_level_commas(&inner[i + 2..ren_end]) {
                                if part.len() >= 3
                                    && matches!(&part[0], Token::Ident(k) if k == "deserialize")
                                    && part[1] == Token::Eq
                                {
                                    if let Token::Str(val) = &part[2] {
                                        meta.rename = Some(val.clone());
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            i += 1;
        }
    });
}

fn parse_serde_meta(attrs: &[Vec<Token>]) -> SerdeMeta {
    let mut meta = SerdeMeta::default();
    for attr in attrs {
        parse_serde_meta_from_attr(attr, &mut meta);
    }
    meta
}

pub(super) fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn resolve_mod_file(file: &Path, mod_name: &str, explicit_path: Option<&str>) -> Option<PathBuf> {
    let parent = file.parent()?;
    let stem = file.file_stem()?.to_str()?;
    let mut candidates = Vec::new();
    if let Some(rel) = explicit_path {
        candidates.push(parent.join(rel));
        if stem != "mod" && stem != "lib" && stem != "main" {
            candidates.push(parent.join(stem).join(rel));
        }
    } else {
        candidates.push(parent.join(format!("{mod_name}.rs")));
        candidates.push(parent.join(mod_name).join("mod.rs"));
        if stem != "mod" && stem != "lib" && stem != "main" {
            candidates.push(parent.join(stem).join(format!("{mod_name}.rs")));
            candidates.push(parent.join(stem).join(mod_name).join("mod.rs"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn is_test_file_path(rel: &str) -> bool {
    rel.contains("/tests/")
        || rel.ends_with("/tests.rs")
        || rel.ends_with("_tests.rs")
        || rel.ends_with("_test.rs")
}

fn collect_excluded_test_files(
    root: &Path,
    tokenized: &[(PathBuf, Vec<Token>)],
) -> BTreeSet<PathBuf> {
    let mut excluded = BTreeSet::new();
    let mut edges: Vec<(PathBuf, bool, PathBuf)> = Vec::new();

    for (file, tokens) in tokenized {
        let rel = file
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if is_test_file_path(&rel) {
            excluded.insert(file.clone());
        }
        let mut i = 0usize;
        let mut pending: Vec<Vec<Token>> = Vec::new();
        while i < tokens.len() {
            if tokens[i] == Token::Pound && matches!(tokens.get(i + 1), Some(Token::LBracket)) {
                let end = find_balanced_end(&tokens, i + 1, Token::LBracket, Token::RBracket);
                pending.push(tokens[i + 2..end].to_vec());
                i = end + 1;
                continue;
            }
            if tokens[i] == Token::Pound
                && matches!(tokens.get(i + 1), Some(Token::Bang))
                && matches!(tokens.get(i + 2), Some(Token::LBracket))
            {
                let end = find_balanced_end(&tokens, i + 2, Token::LBracket, Token::RBracket);
                i = end + 1;
                continue;
            }
            if let Token::Ident(w) = &tokens[i] {
                if w == "pub" {
                    i += 1;
                    if matches!(tokens.get(i), Some(Token::LParen)) {
                        i = find_balanced_end(&tokens, i, Token::LParen, Token::RParen) + 1;
                    }
                    continue;
                }
                if w == "mod" {
                    if let Some(Token::Ident(mname)) = tokens.get(i + 1) {
                        if matches!(tokens.get(i + 2), Some(Token::Semi)) {
                            let is_test = attrs_have_cfg_test(&pending);
                            let explicit = pending.iter().find_map(|a| attr_path_value(a));
                            if let Some(target) = resolve_mod_file(file, mname, explicit.as_deref())
                            {
                                edges.push((file.clone(), is_test, target));
                            }
                            i += 3;
                            pending.clear();
                            continue;
                        }
                    }
                }
            }
            if matches!(tokens[i], Token::LBrace | Token::RBrace | Token::Semi)
                || matches!(
                    &tokens[i],
                    Token::Ident(w)
                        if matches!(
                            w.as_str(),
                            "struct" | "enum" | "fn" | "impl" | "trait" | "type" | "const" | "static" | "use" | "mod" | "macro_rules"
                        )
                )
            {
                pending.clear();
            }
            i += 1;
        }
    }

    loop {
        let mut changed = false;
        for (parent, is_test, target) in &edges {
            if (*is_test || excluded.contains(parent)) && excluded.insert(target.clone()) {
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    excluded
}

fn scan_body_serde_flags(body: &[Token], is_enum: bool) -> (bool, bool, bool) {
    let mut has_struct_variant = false;
    let mut has_variant_deny_unknown = false;
    let mut has_serde_alias = false;
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < body.len() {
        if body[i] == Token::Pound && matches!(body.get(i + 1), Some(Token::LBracket)) {
            let end = find_balanced_end(body, i + 1, Token::LBracket, Token::RBracket);
            let mut meta = SerdeMeta::default();
            parse_serde_meta_from_attr(&body[i + 2..end], &mut meta);
            if meta.has_alias {
                has_serde_alias = true;
            }
            if is_enum && depth == 0 && meta.deny_unknown_fields {
                has_variant_deny_unknown = true;
            }
            i = end + 1;
            continue;
        }
        match body[i] {
            Token::LBrace => {
                if is_enum && depth == 0 {
                    has_struct_variant = true;
                }
                depth += 1;
            }
            Token::LParen | Token::LBracket => depth += 1,
            Token::RBrace | Token::RParen | Token::RBracket => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }
    (
        has_struct_variant,
        has_variant_deny_unknown,
        has_serde_alias,
    )
}

fn macro_body_has_serde_deny_or_alias(body: &[Token]) -> bool {
    let mut i = 0usize;
    while i < body.len() {
        if body[i] == Token::Pound && matches!(body.get(i + 1), Some(Token::LBracket)) {
            let end = find_balanced_end(body, i + 1, Token::LBracket, Token::RBracket);
            let mut meta = SerdeMeta::default();
            parse_serde_meta_from_attr(&body[i + 2..end], &mut meta);
            if meta.deny_unknown_fields || meta.has_alias {
                return true;
            }
            i = end + 1;
            continue;
        }
        i += 1;
    }
    false
}

fn scan_production_types_in_file(rel_path: &str, tokens: &[Token], report: &mut ScanReport) {
    let mut i = 0usize;
    let mut brace_depth = 0usize;
    let mut test_depths: Vec<usize> = Vec::new();
    let mut pending: Vec<Vec<Token>> = Vec::new();

    while i < tokens.len() {
        if tokens[i] == Token::Pound && matches!(tokens.get(i + 1), Some(Token::LBracket)) {
            let end = find_balanced_end(tokens, i + 1, Token::LBracket, Token::RBracket);
            pending.push(tokens[i + 2..end].to_vec());
            i = end + 1;
            continue;
        }
        if tokens[i] == Token::Pound
            && matches!(tokens.get(i + 1), Some(Token::Bang))
            && matches!(tokens.get(i + 2), Some(Token::LBracket))
        {
            let end = find_balanced_end(tokens, i + 2, Token::LBracket, Token::RBracket);
            i = end + 1;
            continue;
        }
        match &tokens[i] {
            Token::LBrace => {
                brace_depth += 1;
                pending.clear();
                i += 1;
            }
            Token::RBrace => {
                if test_depths.last().copied() == Some(brace_depth) {
                    test_depths.pop();
                }
                brace_depth = brace_depth.saturating_sub(1);
                pending.clear();
                i += 1;
            }
            Token::Semi => {
                pending.clear();
                i += 1;
            }
            Token::Ident(w) if w == "pub" => {
                i += 1;
                if matches!(tokens.get(i), Some(Token::LParen)) {
                    i = find_balanced_end(tokens, i, Token::LParen, Token::RParen) + 1;
                }
            }
            Token::Ident(w) if matches!(w.as_str(), "unsafe" | "async" | "extern" | "default") => {
                i += 1;
            }
            Token::Ident(w) if w == "const" => {
                if !matches!(
                    tokens.get(i + 1),
                    Some(Token::Ident(next)) if matches!(next.as_str(), "fn" | "unsafe" | "extern")
                ) {
                    pending.clear();
                }
                i += 1;
            }
            Token::Ident(w) if w == "macro_rules" => {
                let is_test = !test_depths.is_empty() || attrs_have_cfg_test(&pending);
                pending.clear();
                i += 1;
                if matches!(tokens.get(i), Some(Token::Bang)) {
                    i += 1;
                }
                let mname = match tokens.get(i) {
                    Some(Token::Ident(n) | Token::RawIdent(n)) => {
                        i += 1;
                        n.clone()
                    }
                    _ => String::new(),
                };
                if let Some(open) = tokens.get(i).cloned() {
                    let close = match open {
                        Token::LBrace => Some(Token::RBrace),
                        Token::LParen => Some(Token::RParen),
                        Token::LBracket => Some(Token::RBracket),
                        _ => None,
                    };
                    if let Some(close) = close {
                        let end = find_balanced_end(tokens, i, open, close);
                        if !is_test
                            && mname != "typed_recall_index"
                            && macro_body_has_serde_deny_or_alias(&tokens[i + 1..end])
                        {
                            report
                                .unadapted_macros
                                .push(format!("{mname} ({rel_path})"));
                        }
                        i = end + 1;
                    }
                }
            }
            Token::Ident(w)
                if w == "typed_recall_index" && matches!(tokens.get(i + 1), Some(Token::Bang)) =>
            {
                let is_test = !test_depths.is_empty() || attrs_have_cfg_test(&pending);
                pending.clear();
                i += 2;
                if let Some(open) = tokens.get(i).cloned() {
                    let close = match open {
                        Token::LParen => Some(Token::RParen),
                        Token::LBrace => Some(Token::RBrace),
                        Token::LBracket => Some(Token::RBracket),
                        _ => None,
                    };
                    if let Some(close) = close {
                        let end = find_balanced_end(tokens, i, open, close);
                        if !is_test {
                            if let Some(Token::Ident(name) | Token::RawIdent(name)) =
                                tokens.get(i + 1)
                            {
                                report.types.push(ScannedType {
                                    rel_path: rel_path.to_string(),
                                    kind: ItemKind::Struct,
                                    name: name.clone(),
                                    wire_name: name.clone(),
                                    named_struct: true,
                                    has_deserialize: true,
                                    has_deny_unknown_fields: true,
                                    enum_tagging: None,
                                    has_struct_variant: false,
                                    has_variant_deny_unknown_fields: false,
                                    has_serde_alias: false,
                                });
                            }
                        }
                        i = end + 1;
                    }
                }
            }
            Token::Ident(w) if w == "mod" => {
                let is_test = attrs_have_cfg_test(&pending);
                pending.clear();
                i += 1;
                if matches!(tokens.get(i), Some(Token::Ident(_) | Token::RawIdent(_))) {
                    i += 1;
                }
                if matches!(tokens.get(i), Some(Token::LBrace)) {
                    brace_depth += 1;
                    if is_test {
                        test_depths.push(brace_depth);
                    }
                    i += 1;
                } else if matches!(tokens.get(i), Some(Token::Semi)) {
                    i += 1;
                }
            }
            Token::Ident(w) if w == "fn" || w == "impl" => {
                let is_test =
                    attrs_have_cfg_test(&pending) || (w == "fn" && attrs_have_test_fn(&pending));
                pending.clear();
                i += 1;
                if is_test {
                    while i < tokens.len() && !matches!(tokens[i], Token::LBrace | Token::Semi) {
                        i += 1;
                    }
                    if matches!(tokens.get(i), Some(Token::LBrace)) {
                        brace_depth += 1;
                        test_depths.push(brace_depth);
                        i += 1;
                    }
                }
            }
            Token::Ident(w) if w == "struct" || w == "enum" => {
                let kind = if w == "struct" {
                    ItemKind::Struct
                } else {
                    ItemKind::Enum
                };
                let attrs = std::mem::take(&mut pending);
                i += 1;
                let Some(Token::Ident(name) | Token::RawIdent(name)) = tokens.get(i).cloned()
                else {
                    continue;
                };
                i += 1;
                let mut angle = 0usize;
                let mut paren = 0usize;
                let mut in_where = false;
                while i < tokens.len() {
                    match &tokens[i] {
                        Token::LAngle => angle += 1,
                        Token::RAngle => angle = angle.saturating_sub(1),
                        Token::Ident(kw) if kw == "where" && angle == 0 && paren == 0 => {
                            in_where = true;
                        }
                        Token::LParen if !in_where && angle == 0 && paren == 0 => break,
                        Token::LParen => paren += 1,
                        Token::RParen => paren = paren.saturating_sub(1),
                        Token::LBrace | Token::Semi if angle == 0 && paren == 0 => break,
                        _ => {}
                    }
                    i += 1;
                }
                if i >= tokens.len() {
                    break;
                }
                let (named_struct, body_slice, next_i) = match tokens[i] {
                    Token::LBrace => {
                        let end = find_balanced_end(tokens, i, Token::LBrace, Token::RBrace);
                        (true, &tokens[i + 1..end], end + 1)
                    }
                    Token::LParen => {
                        let end = find_balanced_end(tokens, i, Token::LParen, Token::RParen);
                        let mut after = end + 1;
                        while after < tokens.len() && tokens[after] != Token::Semi {
                            after += 1;
                        }
                        if after < tokens.len() {
                            after += 1;
                        }
                        (false, &tokens[i + 1..end], after)
                    }
                    _ => (false, &tokens[0..0], i + 1),
                };
                i = next_i;

                if !test_depths.is_empty() || attrs_have_cfg_test(&attrs) {
                    continue;
                }
                let serde_meta = parse_serde_meta(&attrs);
                let has_deserialize = attrs_have_deserialize(&attrs);
                let enum_tagging = (kind == ItemKind::Enum).then(|| {
                    if serde_meta.untagged {
                        EnumTagging::Untagged
                    } else if serde_meta.has_tag && serde_meta.has_content {
                        EnumTagging::Adjacent
                    } else if serde_meta.has_tag {
                        EnumTagging::Internal
                    } else {
                        EnumTagging::External
                    }
                });
                let (has_struct_variant, has_variant_deny_unknown_fields, has_serde_alias) =
                    scan_body_serde_flags(body_slice, kind == ItemKind::Enum);
                let wire_name = serde_meta.rename.unwrap_or_else(|| name.clone());
                report.types.push(ScannedType {
                    rel_path: rel_path.to_string(),
                    kind,
                    name,
                    wire_name,
                    named_struct,
                    has_deserialize,
                    has_deny_unknown_fields: serde_meta.deny_unknown_fields,
                    enum_tagging,
                    has_struct_variant,
                    has_variant_deny_unknown_fields,
                    has_serde_alias,
                });
            }
            Token::Ident(w) if matches!(w.as_str(), "trait" | "type" | "static" | "use") => {
                pending.clear();
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
}

pub(super) fn scan_source_for_test(src: &str) -> ScanReport {
    let tokens = tokenize(src);
    let mut report = ScanReport {
        types: Vec::new(),
        unadapted_macros: Vec::new(),
    };
    scan_production_types_in_file("<synthetic>", &tokens, &mut report);
    report
}

pub(super) fn scan_workspace_production_types(root: &Path) -> ScanReport {
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates/core/src"), &mut files);
    collect_rs_files(&root.join("crates/sdk/src"), &mut files);
    let tokenized: Vec<(PathBuf, Vec<Token>)> = files
        .into_iter()
        .map(|file| {
            let src = fs::read_to_string(&file).expect("read source file");
            let tokens = tokenize(&src);
            (file, tokens)
        })
        .collect();
    let excluded = collect_excluded_test_files(root, &tokenized);

    let mut report = ScanReport {
        types: Vec::new(),
        unadapted_macros: Vec::new(),
    };
    for (file, tokens) in &tokenized {
        if excluded.contains(file) {
            continue;
        }
        let rel = file
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        scan_production_types_in_file(&rel, tokens, &mut report);
    }
    report
}
