use bm_sdk::{
    platform_capability_snapshot, platform_capability_snapshot_file_name,
    platform_profile_feature_id, resolve_memory_capabilities, MemoryCapabilityPolicy,
    MemoryPrivacyPolicy, ProfileId, RoleFeature, TargetFeature,
    PLATFORM_CAPABILITY_SNAPSHOT_SCHEMA,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn active_profile_feature() -> Option<ProfileId> {
    if cfg!(feature = "profile-esp-standalone-memory") {
        Some(ProfileId::EspStandaloneMemory)
    } else if cfg!(feature = "profile-esp-embedded-sdk") {
        Some(ProfileId::EspEmbeddedSdk)
    } else if cfg!(feature = "profile-linux-device-standalone-memory") {
        Some(ProfileId::LinuxDeviceStandaloneMemory)
    } else if cfg!(feature = "profile-linux-device-embedded-sdk") {
        Some(ProfileId::LinuxDeviceEmbeddedSdk)
    } else if cfg!(feature = "profile-desktop-macos-standalone-memory") {
        Some(ProfileId::DesktopMacosStandaloneMemory)
    } else if cfg!(feature = "profile-desktop-macos-embedded-sdk") {
        Some(ProfileId::DesktopMacosEmbeddedSdk)
    } else if cfg!(feature = "profile-desktop-macos-dev-full") {
        Some(ProfileId::DesktopMacosDevFull)
    } else if cfg!(feature = "profile-desktop-linux-embedded-sdk") {
        Some(ProfileId::DesktopLinuxEmbeddedSdk)
    } else if cfg!(feature = "profile-desktop-windows-embedded-sdk") {
        Some(ProfileId::DesktopWindowsEmbeddedSdk)
    } else if cfg!(feature = "profile-desktop-windows-dev-full") {
        Some(ProfileId::DesktopWindowsDevFull)
    } else if cfg!(feature = "profile-server-linux-memory-gateway") {
        Some(ProfileId::ServerLinuxMemoryGateway)
    } else if cfg!(feature = "profile-server-linux-dev-full") {
        Some(ProfileId::ServerLinuxDevFull)
    } else {
        None
    }
}

fn verify_capability_fixture_directory(dir: &Path) -> Result<(), String> {
    let expected: BTreeSet<String> = ProfileId::ALL
        .iter()
        .map(|profile| format!("{}.json", platform_capability_snapshot_file_name(*profile)))
        .collect();
    let mut actual = BTreeSet::new();
    let entries = std::fs::read_dir(dir)
        .map_err(|err| format!("failed to read fixture dir {}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("failed to read dir entry: {err}"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".DS_Store" {
            continue;
        }
        if !name.ends_with(".json") {
            return Err(format!("unexpected non-json entry in fixture dir: {name}"));
        }
        actual.insert(name);
    }
    if actual != expected {
        return Err(format!(
            "capability fixture set mismatch: expected={expected:?}, actual={actual:?}"
        ));
    }
    Ok(())
}

#[test]
fn platform_capability_snapshots_match_committed_fixtures() {
    let policy = MemoryCapabilityPolicy::strict_profile();
    let privacy = MemoryPrivacyPolicy::standard_private_boundary();
    let fixture_root = workspace_root().join("fixtures/platform/capabilities");
    verify_capability_fixture_directory(&fixture_root).expect("exact 12-profile fixture set");
    let active_profile = active_profile_feature();

    for profile in ProfileId::ALL {
        let expected = std::fs::read_to_string(fixture_root.join(format!(
            "{}.json",
            platform_capability_snapshot_file_name(profile)
        )))
        .expect("committed snapshot fixture");
        let expected_json: serde_json::Value =
            serde_json::from_str(&expected).expect("fixture json");
        assert_eq!(expected_json["schema"], PLATFORM_CAPABILITY_SNAPSHOT_SCHEMA);
        assert_eq!(
            expected_json["profile"],
            platform_capability_snapshot_file_name(profile)
        );

        if Some(profile) != active_profile {
            continue;
        }

        let catalog =
            resolve_memory_capabilities(profile, &policy, &privacy).expect("capability catalog");
        let snapshot = platform_capability_snapshot(&catalog);
        let actual = serde_json::to_string_pretty(&snapshot).expect("snapshot json");

        assert_eq!(
            actual.trim(),
            expected.trim(),
            "capability snapshot drifted for {}",
            platform_capability_snapshot_file_name(profile)
        );
    }
}

fn strip_toml_comment_outside_quotes(line: &str) -> &str {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
        } else if ch == '"' {
            in_quotes = true;
        } else if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn parse_toml_string_array(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| format!("expected TOML array, got: {trimmed}"))?;
    let mut items = Vec::new();
    let mut chars = inner.chars().peekable();
    loop {
        while matches!(chars.peek(), Some(c) if c.is_whitespace() || *c == ',') {
            chars.next();
        }
        let Some(&next) = chars.peek() else {
            break;
        };
        if next != '"' {
            return Err(format!("expected quoted string in TOML array: {trimmed}"));
        }
        chars.next();
        let mut value = String::new();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                let esc = chars
                    .next()
                    .ok_or_else(|| format!("unterminated escape in TOML string: {trimmed}"))?;
                value.push(esc);
            } else if ch == '"' {
                closed = true;
                break;
            } else {
                value.push(ch);
            }
        }
        if !closed {
            return Err(format!(
                "unterminated quoted string in TOML array: {trimmed}"
            ));
        }
        items.push(value);
        while matches!(chars.peek(), Some(c) if c.is_whitespace()) {
            chars.next();
        }
        match chars.peek() {
            Some(',') => {
                chars.next();
            }
            None => break,
            Some(other) => {
                return Err(format!(
                    "expected ',' or ']' after TOML array element, got '{other}': {trimmed}"
                ));
            }
        }
    }
    Ok(items)
}

fn bracket_delta_outside_quotes(s: &str) -> Result<isize, String> {
    let mut delta: isize = 0;
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in s.chars() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quotes = false;
            }
        } else {
            match ch {
                '"' => in_quotes = true,
                '[' => delta += 1,
                ']' => delta -= 1,
                _ => {}
            }
        }
    }
    if in_quotes {
        return Err(format!("unterminated quoted string on line: {s}"));
    }
    Ok(delta)
}

fn parse_toml_string_array_map(
    toml: &str,
    target_section: &str,
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let mut result = BTreeMap::new();
    let mut in_target = false;
    let mut pending_key: Option<String> = None;
    let mut pending_val = String::new();
    let mut bracket_depth: isize = 0;

    for raw_line in toml.lines() {
        let line = strip_toml_comment_outside_quotes(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(key) = pending_key.as_ref() {
            pending_val.push(' ');
            pending_val.push_str(line);
            bracket_depth += bracket_delta_outside_quotes(line)?;
            if bracket_depth < 0 {
                return Err(format!("unbalanced ']' in key '{key}'"));
            }
            if bracket_depth == 0 {
                let key = pending_key.take().unwrap();
                let parsed = parse_toml_string_array(&pending_val)?;
                if result.insert(key.clone(), parsed).is_some() {
                    return Err(format!("duplicate key '{key}' in [{target_section}]"));
                }
                pending_val.clear();
            }
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_target = line == format!("[{target_section}]");
            continue;
        }
        if !in_target {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            return Err(format!(
                "expected key = [...] in [{target_section}], got: {line}"
            ));
        };
        let key = lhs.trim().trim_matches('"').to_string();
        let rhs = rhs.trim();
        if !rhs.starts_with('[') {
            continue;
        }
        bracket_depth = bracket_delta_outside_quotes(rhs)?;
        if bracket_depth < 0 {
            return Err(format!("unbalanced ']' in key '{key}'"));
        }
        if bracket_depth == 0 {
            let parsed = parse_toml_string_array(rhs)?;
            if result.insert(key.clone(), parsed).is_some() {
                return Err(format!("duplicate key '{key}' in [{target_section}]"));
            }
        } else {
            pending_key = Some(key);
            pending_val.clear();
            pending_val.push_str(rhs);
        }
    }

    if let Some(key) = pending_key {
        return Err(format!("unclosed '[' array for key '{key}' at EOF"));
    }
    Ok(result)
}

fn parse_bin_required_features(toml: &str, bin_name: &str) -> Result<Vec<String>, String> {
    let mut in_bin = false;
    let mut current_name: Option<String> = None;
    let mut current_req: Option<Vec<String>> = None;
    let mut pending_req = String::new();
    let mut bracket_depth: isize = 0;

    let flush = |name: &mut Option<String>, req: &mut Option<Vec<String>>| -> Option<Vec<String>> {
        let matched = name.as_deref() == Some(bin_name);
        *name = None;
        let out = req.take();
        if matched {
            out
        } else {
            None
        }
    };

    for raw_line in toml.lines() {
        let line = strip_toml_comment_outside_quotes(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if bracket_depth > 0 {
            pending_req.push(' ');
            pending_req.push_str(line);
            bracket_depth += bracket_delta_outside_quotes(line)?;
            if bracket_depth < 0 {
                return Err("unbalanced ']' in [[bin]] required-features".into());
            }
            if bracket_depth == 0 {
                current_req = Some(parse_toml_string_array(&pending_req)?);
                pending_req.clear();
            }
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if in_bin {
                if let Some(found) = flush(&mut current_name, &mut current_req) {
                    return Ok(found);
                }
            }
            in_bin = line == "[[bin]]";
            continue;
        }
        if !in_bin {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let key = lhs.trim();
        let rhs = rhs.trim();
        if key == "name" {
            current_name = Some(rhs.trim_matches('"').to_string());
        } else if key == "required-features" {
            bracket_depth = bracket_delta_outside_quotes(rhs)?;
            if bracket_depth < 0 {
                return Err("unbalanced ']' in [[bin]] required-features".into());
            }
            if bracket_depth == 0 {
                current_req = Some(parse_toml_string_array(rhs)?);
            } else {
                pending_req.clear();
                pending_req.push_str(rhs);
            }
        }
    }
    if bracket_depth != 0 {
        return Err("unclosed '[' in [[bin]] required-features at EOF".into());
    }
    if in_bin {
        if let Some(found) = flush(&mut current_name, &mut current_req) {
            return Ok(found);
        }
    }
    Err(format!(
        "missing [[bin]] '{bin_name}' with required-features"
    ))
}

fn require_feature_entry(
    crate_label: &str,
    features: &BTreeMap<String, Vec<String>>,
    key: &str,
    required: &str,
) -> Result<(), String> {
    let entries = features
        .get(key)
        .ok_or_else(|| format!("{crate_label}: missing feature '{key}'"))?;
    if !entries.iter().any(|item| item == required) {
        return Err(format!(
            "{crate_label}: feature '{key}' missing required '{required}' (got {entries:?})"
        ));
    }
    Ok(())
}

fn forbid_feature_entry(
    crate_label: &str,
    features: &BTreeMap<String, Vec<String>>,
    key: &str,
    forbidden: &str,
) -> Result<(), String> {
    if let Some(entries) = features.get(key) {
        if entries.iter().any(|item| item == forbidden) {
            return Err(format!(
                "{crate_label}: feature '{key}' must not include '{forbidden}'"
            ));
        }
    }
    Ok(())
}

fn declared_profile_keys(features: &BTreeMap<String, Vec<String>>) -> BTreeSet<String> {
    features
        .keys()
        .filter(|key| key.starts_with("profile-"))
        .cloned()
        .collect()
}

fn all_twelve_profile_keys() -> BTreeSet<String> {
    ProfileId::ALL
        .iter()
        .map(|profile| platform_profile_feature_id(*profile).to_string())
        .collect()
}

fn validate_core_features(features: &BTreeMap<String, Vec<String>>) -> Result<(), String> {
    if declared_profile_keys(features) != all_twelve_profile_keys() {
        return Err(format!(
            "crates/core: expected exact 12 profile features, got {:?}",
            declared_profile_keys(features)
        ));
    }
    for profile in ProfileId::ALL {
        let fid = platform_profile_feature_id(profile);
        require_feature_entry("crates/core", features, fid, profile.target().as_str())?;
        require_feature_entry("crates/core", features, fid, profile.role().as_str())?;
        if profile.role() == RoleFeature::DevFull {
            require_feature_entry("crates/core", features, fid, "nonproduction-replay-harness")?;
        } else {
            forbid_feature_entry("crates/core", features, fid, "nonproduction-replay-harness")?;
        }
    }
    Ok(())
}

fn validate_sdk_features(features: &BTreeMap<String, Vec<String>>) -> Result<(), String> {
    if declared_profile_keys(features) != all_twelve_profile_keys() {
        return Err(format!(
            "crates/sdk: expected exact 12 profile features, got {:?}",
            declared_profile_keys(features)
        ));
    }
    for profile in ProfileId::ALL {
        let fid = platform_profile_feature_id(profile);
        require_feature_entry("crates/sdk", features, fid, &format!("bm-core/{fid}"))?;
        forbid_feature_entry(
            "crates/sdk",
            features,
            fid,
            "bm-core/nonproduction-replay-harness",
        )?;
        match profile.target() {
            TargetFeature::Esp => {
                require_feature_entry("crates/sdk", features, fid, "target-esp")?;
                require_feature_entry("crates/sdk", features, fid, "embedded-store")?;
                forbid_feature_entry("crates/sdk", features, fid, "sqlite-store")?;
                forbid_feature_entry("crates/sdk", features, fid, "desktop-system-time")?;
            }
            TargetFeature::LinuxDevice => {
                require_feature_entry("crates/sdk", features, fid, "sqlite-store")?;
                forbid_feature_entry("crates/sdk", features, fid, "desktop-system-time")?;
            }
            TargetFeature::DesktopMacos
            | TargetFeature::DesktopLinux
            | TargetFeature::DesktopWindows => {
                require_feature_entry("crates/sdk", features, fid, "sqlite-store")?;
                require_feature_entry("crates/sdk", features, fid, "desktop-system-time")?;
            }
            TargetFeature::ServerLinux => {
                require_feature_entry("crates/sdk", features, fid, "sqlite-store")?;
                forbid_feature_entry("crates/sdk", features, fid, "desktop-system-time")?;
            }
        }
        if profile.role() == RoleFeature::DevFull {
            require_feature_entry("crates/sdk", features, fid, "nonproduction-replay-harness")?;
        } else {
            forbid_feature_entry("crates/sdk", features, fid, "nonproduction-replay-harness")?;
        }
    }
    Ok(())
}

fn validate_protocol_shell_features(
    crate_label: &str,
    features: &BTreeMap<String, Vec<String>>,
) -> Result<(), String> {
    if declared_profile_keys(features) != all_twelve_profile_keys() {
        return Err(format!(
            "{crate_label}: expected exact 12 profile features, got {:?}",
            declared_profile_keys(features)
        ));
    }
    require_feature_entry(
        crate_label,
        features,
        "nonproduction-replay-harness",
        "bm-adapter/nonproduction-replay-harness",
    )?;
    require_feature_entry(
        crate_label,
        features,
        "nonproduction-replay-harness",
        "bm-entry?/nonproduction-replay-harness",
    )?;
    for (key, entries) in features {
        for entry in entries {
            if entry == "bm-entry" {
                return Err(format!(
                    "{crate_label}: feature '{key}' must use 'dep:bm-entry', not bare 'bm-entry'"
                ));
            }
            if entry.starts_with("bm-core/") || entry.starts_with("bm-sdk/profile-") {
                return Err(format!(
                    "{crate_label}: feature '{key}' must not bypass bm-adapter via '{entry}'"
                ));
            }
        }
    }
    for profile in ProfileId::ALL {
        let fid = platform_profile_feature_id(profile);
        require_feature_entry(crate_label, features, fid, &format!("bm-adapter/{fid}"))?;
        require_feature_entry(crate_label, features, fid, &format!("bm-entry?/{fid}"))?;
        if let Some(entries) = features.get(fid) {
            for entry in entries {
                if entry == "dep:bm-entry" || entry.starts_with("bm-entry/") {
                    return Err(format!(
                        "{crate_label}: profile '{fid}' must not eagerly enable bm-entry via '{entry}'"
                    ));
                }
            }
        }
        if profile.role() == RoleFeature::DevFull {
            require_feature_entry(crate_label, features, fid, "nonproduction-replay-harness")?;
        } else {
            forbid_feature_entry(crate_label, features, fid, "nonproduction-replay-harness")?;
            forbid_feature_entry(
                crate_label,
                features,
                fid,
                "bm-adapter/nonproduction-replay-harness",
            )?;
            forbid_feature_entry(
                crate_label,
                features,
                fid,
                "bm-entry?/nonproduction-replay-harness",
            )?;
        }
    }
    Ok(())
}

fn validate_linear_forwarding_crate(
    crate_label: &str,
    features: &BTreeMap<String, Vec<String>>,
    target_dep: &str,
    forbid_sdk_profile_bypass: bool,
) -> Result<(), String> {
    if declared_profile_keys(features) != all_twelve_profile_keys() {
        return Err(format!(
            "{crate_label}: expected exact 12 profile features, got {:?}",
            declared_profile_keys(features)
        ));
    }
    for (key, entries) in features {
        for entry in entries {
            if entry.starts_with("bm-core/")
                || (forbid_sdk_profile_bypass && entry.starts_with("bm-sdk/profile-"))
            {
                return Err(format!(
                    "{crate_label}: feature '{key}' has forbidden bypass '{entry}'"
                ));
            }
        }
    }
    for profile in ProfileId::ALL {
        let fid = platform_profile_feature_id(profile);
        require_feature_entry(crate_label, features, fid, &format!("{target_dep}/{fid}"))?;
        if profile.role() == RoleFeature::DevFull {
            require_feature_entry(crate_label, features, fid, "nonproduction-replay-harness")?;
        } else {
            forbid_feature_entry(crate_label, features, fid, "nonproduction-replay-harness")?;
        }
    }
    Ok(())
}

fn validate_cli_features(features: &BTreeMap<String, Vec<String>>) -> Result<(), String> {
    if declared_profile_keys(features) != all_twelve_profile_keys() {
        return Err(format!(
            "crates/cli: expected exact 12 profile features, got {:?}",
            declared_profile_keys(features)
        ));
    }
    for (key, entries) in features {
        for entry in entries {
            if entry.starts_with("bm-core/") || entry.starts_with("bm-sdk/profile-") {
                return Err(format!(
                    "crates/cli: feature '{key}' has forbidden bypass '{entry}'"
                ));
            }
        }
    }
    for profile in ProfileId::ALL {
        let fid = platform_profile_feature_id(profile);
        require_feature_entry("crates/cli", features, fid, &format!("bm-entry/{fid}"))?;
        if profile.target() == TargetFeature::Esp {
            forbid_feature_entry("crates/cli", features, fid, "local-knowledge-sync")?;
        } else {
            require_feature_entry("crates/cli", features, fid, "local-knowledge-sync")?;
        }
    }
    Ok(())
}

fn validate_llm_gateway_manifest(manifest: &str) -> Result<(), String> {
    let features = parse_toml_string_array_map(manifest, "features")?;
    let policy = MemoryCapabilityPolicy::strict_profile();
    let privacy = MemoryPrivacyPolicy::standard_private_boundary();
    let mut allowed_profiles = Vec::new();
    for profile in ProfileId::ALL {
        let catalog = resolve_memory_capabilities(profile, &policy, &privacy)
            .map_err(|err| format!("capability catalog failed for {profile:?}: {err}"))?;
        if catalog.entry.llm_gateway_server.profile_allowed {
            allowed_profiles.push(profile);
        }
    }
    if allowed_profiles.len() != 5 {
        return Err(format!(
            "expected 5 llm-gateway allowed profiles from catalog, got {}",
            allowed_profiles.len()
        ));
    }
    let expected_keys: BTreeSet<String> = allowed_profiles
        .iter()
        .map(|profile| platform_profile_feature_id(*profile).to_string())
        .collect();
    if declared_profile_keys(&features) != expected_keys {
        return Err(format!(
            "crates/llm-gateway: expected profiles {expected_keys:?}, got {:?}",
            declared_profile_keys(&features)
        ));
    }
    for profile in allowed_profiles {
        let fid = platform_profile_feature_id(profile);
        require_feature_entry(
            "crates/llm-gateway",
            &features,
            fid,
            &format!("bm-entry/{fid}"),
        )?;
        if profile.role() == RoleFeature::DevFull {
            require_feature_entry(
                "crates/llm-gateway",
                &features,
                fid,
                "nonproduction-replay-harness",
            )?;
        } else {
            forbid_feature_entry(
                "crates/llm-gateway",
                &features,
                fid,
                "nonproduction-replay-harness",
            )?;
        }
    }
    let bin_req = parse_bin_required_features(manifest, "bm-llm-gateway")?;
    for required in ["server-async", "client-reqwest-no-tls-provider"] {
        if !bin_req.iter().any(|item| item == required) {
            return Err(format!(
                "crates/llm-gateway: [[bin]] bm-llm-gateway required-features missing '{required}' (got {bin_req:?})"
            ));
        }
    }
    Ok(())
}

fn validate_workspace_members_classification(members: &[String]) -> Result<(), String> {
    let expected: BTreeSet<&str> = [
        "crates/core",
        "crates/sdk",
        "crates/adapter",
        "crates/entry",
        "crates/cli",
        "crates/http",
        "crates/wss",
        "crates/mcp",
        "crates/a2a",
        "crates/llm-gateway",
        "apps/desktop/src-tauri",
        "crates/store-contract-tests",
        "crates/replay",
        "crates/eval-certification",
        "crates/evolve",
        "crates/ollama-transparent",
    ]
    .into_iter()
    .collect();
    let actual: BTreeSet<&str> = members.iter().map(String::as_str).collect();
    if actual != expected {
        return Err(format!(
            "workspace members drifted from classified forwarding matrix: expected={expected:?}, actual={actual:?}"
        ));
    }
    Ok(())
}

fn read_manifest(root: &Path, member: &str) -> Result<String, String> {
    let path = root.join(member).join("Cargo.toml");
    std::fs::read_to_string(&path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))
}

fn validate_workspace_profile_forwarding_matrix(root: &Path) -> Result<(), String> {
    let root_toml = std::fs::read_to_string(root.join("Cargo.toml"))
        .map_err(|err| format!("failed to read root Cargo.toml: {err}"))?;
    let ws = parse_toml_string_array_map(&root_toml, "workspace")?;
    let members = ws
        .get("members")
        .ok_or_else(|| "root Cargo.toml missing [workspace].members".to_string())?;
    validate_workspace_members_classification(members)?;

    validate_core_features(&parse_toml_string_array_map(
        &read_manifest(root, "crates/core")?,
        "features",
    )?)?;
    validate_sdk_features(&parse_toml_string_array_map(
        &read_manifest(root, "crates/sdk")?,
        "features",
    )?)?;
    validate_linear_forwarding_crate(
        "crates/adapter",
        &parse_toml_string_array_map(&read_manifest(root, "crates/adapter")?, "features")?,
        "bm-sdk",
        false,
    )?;
    validate_linear_forwarding_crate(
        "crates/entry",
        &parse_toml_string_array_map(&read_manifest(root, "crates/entry")?, "features")?,
        "bm-adapter",
        true,
    )?;
    validate_cli_features(&parse_toml_string_array_map(
        &read_manifest(root, "crates/cli")?,
        "features",
    )?)?;

    for shell in ["crates/http", "crates/wss", "crates/mcp", "crates/a2a"] {
        validate_protocol_shell_features(
            shell,
            &parse_toml_string_array_map(&read_manifest(root, shell)?, "features")?,
        )?;
    }

    validate_llm_gateway_manifest(&read_manifest(root, "crates/llm-gateway")?)?;

    let desktop_features =
        parse_toml_string_array_map(&read_manifest(root, "apps/desktop/src-tauri")?, "features")?;
    let expected_desktop: BTreeSet<String> =
        ["profile-desktop-macos-standalone-memory".to_string()]
            .into_iter()
            .collect();
    if declared_profile_keys(&desktop_features) != expected_desktop {
        return Err(format!(
            "apps/desktop/src-tauri: expected only profile-desktop-macos-standalone-memory, got {:?}",
            declared_profile_keys(&desktop_features)
        ));
    }
    for required in [
        "bm-http/profile-desktop-macos-standalone-memory",
        "bm-entry/profile-desktop-macos-standalone-memory",
        "bm-sdk/profile-desktop-macos-standalone-memory",
    ] {
        require_feature_entry(
            "apps/desktop/src-tauri",
            &desktop_features,
            "profile-desktop-macos-standalone-memory",
            required,
        )?;
    }

    for zero_profile_crate in [
        "crates/store-contract-tests",
        "crates/replay",
        "crates/eval-certification",
        "crates/evolve",
        "crates/ollama-transparent",
    ] {
        let features =
            parse_toml_string_array_map(&read_manifest(root, zero_profile_crate)?, "features")?;
        if !declared_profile_keys(&features).is_empty() {
            return Err(format!(
                "{zero_profile_crate}: expected 0 profile features, got {:?}",
                declared_profile_keys(&features)
            ));
        }
    }

    let example_features = parse_toml_string_array_map(
        &read_manifest(root, "examples/rust-sdk-embedded")?,
        "features",
    )?;
    for (feat, profile) in [
        ("desktop-macos", "profile-desktop-macos-embedded-sdk"),
        ("desktop-windows", "profile-desktop-windows-embedded-sdk"),
        ("desktop-linux", "profile-desktop-linux-embedded-sdk"),
    ] {
        require_feature_entry(
            "examples/rust-sdk-embedded",
            &example_features,
            feat,
            &format!("bm-sdk/{profile}"),
        )?;
        require_feature_entry(
            "examples/rust-sdk-embedded",
            &example_features,
            feat,
            &format!("bm-entry?/{profile}"),
        )?;
    }
    Ok(())
}

#[test]
fn workspace_profile_feature_forwarding_matrix_is_complete_and_consistent() {
    validate_workspace_profile_forwarding_matrix(&workspace_root())
        .expect("workspace 12-profile feature forwarding matrix must stay closed");
}

#[test]
fn offline_forwarding_matrix_negative_traps_fail_closed() {
    let sample = r#"
[features]
# full line comment
multi = [
    "a#not-comment", # inline comment
    "b",
]
"#;
    let parsed = parse_toml_string_array_map(sample, "features").expect("valid multiline toml");
    assert_eq!(parsed["multi"], vec!["a#not-comment", "b"]);

    assert!(parse_toml_string_array_map("[features]\ndup = []\ndup = []\n", "features").is_err());
    assert!(parse_toml_string_array_map("[features]\nunclosed = [\n\"a\"\n", "features").is_err());

    let root = workspace_root();
    let mut sdk_features =
        parse_toml_string_array_map(&read_manifest(&root, "crates/sdk").unwrap(), "features")
            .unwrap();
    let mut sdk_server_tz = sdk_features.clone();
    sdk_server_tz
        .get_mut("profile-server-linux-memory-gateway")
        .unwrap()
        .push("desktop-system-time".into());
    assert!(validate_sdk_features(&sdk_server_tz).is_err());

    sdk_features
        .get_mut("profile-server-linux-dev-full")
        .unwrap()
        .push("bm-core/nonproduction-replay-harness".into());
    assert!(validate_sdk_features(&sdk_features).is_err());

    let mut shell_features =
        parse_toml_string_array_map(&read_manifest(&root, "crates/a2a").unwrap(), "features")
            .unwrap();
    let mut missing_profile = shell_features.clone();
    missing_profile.remove("profile-desktop-macos-standalone-memory");
    assert!(validate_protocol_shell_features("crates/a2a", &missing_profile).is_err());

    let mut eager_dep_entry = shell_features.clone();
    eager_dep_entry
        .get_mut("profile-esp-embedded-sdk")
        .unwrap()
        .push("dep:bm-entry".into());
    assert!(validate_protocol_shell_features("crates/a2a", &eager_dep_entry).is_err());

    let mut eager_nonweak_entry = shell_features.clone();
    eager_nonweak_entry
        .get_mut("profile-esp-embedded-sdk")
        .unwrap()
        .push("bm-entry/profile-esp-embedded-sdk".into());
    assert!(validate_protocol_shell_features("crates/a2a", &eager_nonweak_entry).is_err());

    let mut prod_adapter_harness = shell_features.clone();
    prod_adapter_harness
        .get_mut("profile-esp-standalone-memory")
        .unwrap()
        .push("bm-adapter/nonproduction-replay-harness".into());
    assert!(validate_protocol_shell_features("crates/a2a", &prod_adapter_harness).is_err());

    shell_features
        .get_mut("bridge-http")
        .unwrap()
        .push("bm-entry".into());
    assert!(validate_protocol_shell_features("crates/a2a", &shell_features).is_err());

    let mut members: Vec<String> = parse_toml_string_array_map(
        &std::fs::read_to_string(root.join("Cargo.toml")).unwrap(),
        "workspace",
    )
    .unwrap()
    .remove("members")
    .unwrap();
    members.push("crates/unclassified-crate".into());
    assert!(validate_workspace_members_classification(&members).is_err());

    let temp_dir = std::env::temp_dir().join(format!(
        "bm-cap-fixture-neg-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&temp_dir).unwrap();
    std::fs::write(temp_dir.join("stray.txt"), "bad").unwrap();
    let fixture_err = verify_capability_fixture_directory(&temp_dir);
    let _ = std::fs::remove_dir_all(&temp_dir);
    assert!(fixture_err.is_err());
}
