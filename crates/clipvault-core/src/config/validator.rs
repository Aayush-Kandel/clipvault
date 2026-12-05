use std::collections::{BTreeMap, HashSet};

use sper::ast::{
    Block, ClipVaultConfig, DaemonConfig, Document, HotkeysConfig, KeyChord, KeyModifier, PrivacyConfig, Property, Statement, StorageConfig, Value,
};
use super::token::{ParseError, Span};
use crate::logger::LogLevel;

pub fn validate(doc: &Document) -> Result<ClipVaultConfig, ParseError> {
    let mut cfg = ClipVaultConfig::default();
    let mut seen_blocks = HashSet::new();

    for stmt in &doc.statements{
        match stmt{
            Statement::Block(block) => {
                if !seen_blocks.insert(block.name,as_str()){
                    return Err(ParseError::new(
                        format!("duplicate top-level block '{}'", block.name),
                        block.name_span,
                    ));
                }
                match block.name.as_str(){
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
        && !cfg.storage.libraries.contains_key(&cfg.storage.active_library){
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

fn validate_storage(block: &Block, out: &mut StorageConfig) -> Result<(), ParseError>{
    let mut seen_keys = HastSet::new();
    let mut seen_libraries_block = false;

    for stmt in &block.statements{
        match stmt{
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
                        if !(1..=512).contains(&n){
                            return Err(ParseError::new(
                                "max_item_size_mb must be between 1 and 512",
                                prop.value_span,
                            ));
                        }
                        out.max_item_size_mb = n as u32;
                    }
                    "retention" => {
                        let ms = expect_duration_ms(prop)?;
                        if ms == 0{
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
                if seen_libraries_block{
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

