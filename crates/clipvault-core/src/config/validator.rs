use std::collections::{BTreeMap, HashSet};

use super::ast::{
    Block, ClipVaultConfig, DaemonConfig, Document, HotkeysConfig, KeyChord, KeyModifier,
    PrivacyConfig, Property, Statement, StorageConfig, Value,
};
use super::token::{ParseError, Span};
use crate::logger::LogLevel;

pub fn validate(doc: &Document) -> Result<ClipVaultConfig, ParseError> {
    let mut cfg = ClipVaultConfig::default();
    let mut seen_blocks = HashSet::new();

    for stmt in &doc.statements {
        match stmt {
            Statement::Block(block) => {
                if !seen_blocks.insert(block.name.as_str()) {
                    return Err(ParseError::new(
                        format!("duplicate top-level block '{}'", block.name),
                        block.name_span,
                    ));
                }
                match block.name.as_str() {
                    "storage" => validate_storage(block, &mut cfg.storage)?,
                    "daemon" => validate_daemon(block, &mut cfg.daemon)?,
                    "hotkeys" => validate_hotkeys(block, &mut cfg.hotkeys)?,
                    "privacy" => validate_privacy(block, &mut cfg.privacy)?,
                    other => {
                        return Err(ParseError::new(
                            format!("unknown configuration block '{}'", other),
                            block.name_span,
                        ));
                    }
                }
            }
            Statement::Property(prop) => {
                return Err(ParseError::new(
                    format!(
                        "top-level property '{}' is not allowed; place properties inside a section block",
                        prop.key
                    ),
                    prop.key_span,
                ));
            }
        }
    }

    if !cfg.storage.libraries.is_empty()
        && !cfg.storage.libraries.contains_key(&cfg.storage.active_library)
    {
        return Err(ParseError::new(
            format!(
                "active_library '{}' is not defined in storage.libraries",
                cfg.storage.active_library
            ),
            Span::new(1, 1, 0, 1),
        ));
    }

    Ok(cfg)
}

fn validate_storage(block: &Block, out: &mut StorageConfig) -> Result<(), ParseError> {
    let mut seen_keys = HashSet::new();
    let mut seen_libraries_block = false;

    for stmt in &block.statements {
        match stmt {
            Statement::Property(prop) => {
                check_dup(&mut seen_keys, prop)?;
                match prop.key.as_str() {
                    "active_library" => {
                        let s = expect_string(prop)?;
                        if s.trim().is_empty() {
                            return Err(ParseError::new(
                                "active_library cannot be empty",
                                prop.value_span,
                            ));
                        }
                        out.active_library = s;
                    }
                    "max_item_size_mb" => {
                        let n = expect_int(prop)?;
                        if !(1..=512).contains(&n) {
                            return Err(ParseError::new(
                                "max_item_size_mb must be between 1 and 512",
                                prop.value_span,
                            ));
                        }
                        out.max_item_size_mb = n as u32;
                    }
                    "retention" => {
                        let ms = expect_duration_ms(prop)?;
                        if ms == 0 {
                            return Err(ParseError::new(
                                "retention must be greater than 0",
                                prop.value_span,
                            ));
                        }
                        out.retention_ms = ms;
                    }
                    "auto_cleanup" => out.auto_cleanup = expect_bool(prop)?,
                    other => {
                        return Err(ParseError::new(
                            format!("unknown property '{}' in storage block", other),
                            prop.key_span,
                        ));
                    }
                }
            }
            Statement::Block(sub) if sub.name == "libraries" => {
                if seen_libraries_block {
                    return Err(ParseError::new(
                        "duplicate 'libraries' block inside storage",
                        sub.name_span,
                    ));
                }
                seen_libraries_block = true;
                validate_libraries_block(sub, &mut out.libraries)?;
            }
            Statement::Block(sub) => {
                return Err(ParseError::new(
                    format!("unknown nested block '{}' inside storage", sub.name),
                    sub.name_span,
                ));
            }
        }
    }
    Ok(())
}

fn validate_libraries_block(
    block: &Block,
    out: &mut BTreeMap<String, String>,
) -> Result<(), ParseError> {
    for stmt in &block.statements {
        match stmt {
            Statement::Property(prop) => {
                let path = expect_string(prop)?;
                if path.trim().is_empty() {
                    return Err(ParseError::new(
                        "library path cannot be empty",
                        prop.value_span,
                    ));
                }
                if out.insert(prop.key.clone(), path).is_some() {
                    return Err(ParseError::new(
                        format!("duplicate library '{}'", prop.key),
                        prop.key_span,
                    ));
                }
            }
            Statement::Block(sub) => {
                return Err(ParseError::new(
                    format!("nested block '{}' is not allowed inside libraries", sub.name),
                    sub.name_span,
                ));
            }
        }
    }
    Ok(())
}

fn validate_daemon(block: &Block, out: &mut DaemonConfig) -> Result<(), ParseError> {
    let mut seen_keys = HashSet::new();
    for stmt in &block.statements {
        let prop = expect_property_only(stmt, "daemon")?;
        check_dup(&mut seen_keys, prop)?;
        match prop.key.as_str() {
            "auto_start" => out.auto_start = expect_bool(prop)?,
            "poll_retry_ms" => {
                let ms = expect_duration_ms(prop)?;
                if !(5..=5_000).contains(&ms) {
                    return Err(ParseError::new(
                        "poll_retry_ms must be between 5ms and 5000ms",
                        prop.value_span,
                    ));
                }
                out.poll_retry_ms = ms;
            }
            "log_level" => {
                let lvl = expect_string(prop)?;
                out.log_level = match lvl.to_ascii_lowercase().as_str() {
                    "error" => LogLevel::Error,
                    "warn" => LogLevel::Warn,
                    "info" => LogLevel::Info,
                    "debug" => LogLevel::Debug,
                    _ => {
                        return Err(ParseError::new(
                            format!(
                                "invalid log_level '{}' (expected error, warn, info, or debug)",
                                lvl
                            ),
                            prop.value_span,
                        ));
                    }
                };
            }
            "max_log_files" => {
                let n = expect_int(prop)?;
                if !(1..=50).contains(&n) {
                    return Err(ParseError::new(
                        "max_log_files must be between 1 and 50",
                        prop.value_span,
                    ));
                }
                out.max_log_files = n as usize;
            }
            other => {
                return Err(ParseError::new(
                    format!("unknown property '{}' in daemon block", other),
                    prop.key_span,
                ));
            }
        }
    }
    Ok(())
}

fn validate_hotkeys(block: &Block, out: &mut HotkeysConfig) -> Result<(), ParseError> {
    let mut seen_keys = HashSet::new();
    for stmt in &block.statements {
        let prop = expect_property_only(stmt, "hotkeys")?;
        check_dup(&mut seen_keys, prop)?;
        match prop.key.as_str() {
            "open_history" => out.open_history = expect_key_chord(prop)?,
            "pause_monitoring" => out.pause_monitoring = Some(expect_key_chord(prop)?),
            other => {
                return Err(ParseError::new(
                    format!("unknown property '{}' in hotkeys block", other),
                    prop.key_span,
                ));
            }
        }
    }
    Ok(())
}

fn validate_privacy(block: &Block, out: &mut PrivacyConfig) -> Result<(), ParseError> {
    let mut seen_keys = HashSet::new();
    for stmt in &block.statements {
        let prop = expect_property_only(stmt, "privacy")?;
        check_dup(&mut seen_keys, prop)?;
        match prop.key.as_str() {
            "paused" => out.paused = expect_bool(prop)?,
            "excluded_apps" => {
                let Value::List(items) = &prop.value else {
                    return Err(ParseError::new(
                        "expected list of strings for excluded_apps",
                        prop.value_span,
                    ));
                };
                let mut apps = Vec::with_capacity(items.len());
                for (val, span) in items {
                    match val {
                        Value::String(s) if !s.trim().is_empty() => apps.push(s.clone()),
                        Value::String(_) => {
                            return Err(ParseError::new(
                                "excluded_apps entries cannot be empty",
                                *span,
                            ));
                        }
                        _ => {
                            return Err(ParseError::new(
                                "excluded_apps list must contain only strings",
                                *span,
                            ));
                        }
                    }
                }
                out.excluded_apps = apps;
            }
            other => {
                return Err(ParseError::new(
                    format!("unknown property '{}' in privacy block", other),
                    prop.key_span,
                ));
            }
        }
    }
    Ok(())
}

fn check_dup<'a>(seen: &mut HashSet<&'a str>, prop: &'a Property) -> Result<(), ParseError> {
    if !seen.insert(prop.key.as_str()) {
        return Err(ParseError::new(
            format!("duplicate property '{}'", prop.key),
            prop.key_span,
        ));
    }
    Ok(())
}

fn expect_property_only<'a>(stmt: &'a Statement, block_name: &str) -> Result<&'a Property, ParseError> {
    match stmt {
        Statement::Property(p) => Ok(p),
        Statement::Block(b) => Err(ParseError::new(
            format!("nested block '{}' is not allowed inside {}", b.name, block_name),
            b.name_span,
        )),
    }
}

fn expect_string(prop: &Property) -> Result<String, ParseError> {
    match &prop.value {
        Value::String(s) => Ok(s.clone()),
        _ => Err(ParseError::new(
            format!("expected string for '{}'", prop.key),
            prop.value_span,
        )),
    }
}

fn expect_int(prop: &Property) -> Result<i64, ParseError> {
    match &prop.value {
        Value::Int(n) => Ok(*n),
        _ => Err(ParseError::new(
            format!("expected integer for '{}'", prop.key),
            prop.value_span,
        )),
    }
}

fn expect_bool(prop: &Property) -> Result<bool, ParseError> {
    match &prop.value {
        Value::Bool(b) => Ok(*b),
        _ => Err(ParseError::new(
            format!("expected boolean (true/false) for '{}'", prop.key),
            prop.value_span,
        )),
    }
}

fn expect_duration_ms(prop: &Property) -> Result<u64, ParseError> {
    match &prop.value {
        Value::Duration(d) => d.to_millis().ok_or_else(|| {
            ParseError::new(
                format!("duration overflow for '{}'", prop.key),
                prop.value_span,
            )
        }),
        _ => Err(ParseError::new(
            format!("expected duration (e.g. 30d, 500ms) for '{}'", prop.key),
            prop.value_span,
        )),
    }
}

fn expect_key_chord(prop: &Property) -> Result<KeyChord, ParseError> {
    let Value::KeyChordParts(parts) = &prop.value else {
        return Err(ParseError::new(
            format!("expected key chord (e.g. Ctrl+Shift+V) for '{}'", prop.key),
            prop.value_span,
        ));
    };

    if parts.len() < 2 {
        return Err(ParseError::new(
            "key chord must include at least one modifier and one key",
            prop.value_span,
        ));
    }

    let mut modifiers = Vec::new();
    for raw_mod in &parts[..parts.len() - 1] {
        let m = match raw_mod.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => KeyModifier::Ctrl,
            "alt" => KeyModifier::Alt,
            "shift" => KeyModifier::Shift,
            "win" | "super" => KeyModifier::Win,
            other => {
                return Err(ParseError::new(
                    format!("unknown key modifier '{}' (expected Ctrl, Alt, Shift, or Win)", other),
                    prop.value_span,
                ));
            }
        };
        if modifiers.contains(&m) {
            return Err(ParseError::new(
                format!("duplicate key modifier '{}'", raw_mod),
                prop.value_span,
            ));
        }
        modifiers.push(m);
    }

    let key = parts.last().unwrap().to_ascii_uppercase();
    Ok(KeyChord { modifiers, key })
}