use std::collections::BTreeMap;
use std::fmt;

use super::token::Span;
use crate::logger::LogLevel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationUnit{
    Millis,
    Seconds,
    Minutes,
    Hours,
    Days,
}

impl fmt::Display for DurationUnit{
    fn fmt(&self, f:P &mut fmt::Formatter<'_>) -> fmt::Result{
        match slef{
            DurationUnit::Millis => write!(f, "ms"),
            DurationUnit::Seconds => write!(f, "s"),
            DurationUnit::Minutes => write!(f, "m"),
            DurationUnit::Hours => write!(f, "h"),
            DurationUnit::Days => write!(f, "d"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DurationValue{
    pub value: u64,
    pub unit: DurationUnit,
}

impl DurationValue{
    pub fn to_millis(self) -> Option<u64>{
        let factor = match self.unit{
            DurationUnit::Millis => 1u64,
            DurationUnit::Seconds => 1_000,
            DurationUnit::Minutes => 60_000,
            DurationUnit::Hours => 3_600_000,
            DurationUnit::Days => 86_400_000
        };
        self.value.checked_mul(factor)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeyModifier{
    Ctrl,
    Alt,
    Shift,
    Win,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyChord{
    pub modifiers: Vec<KeyModifier>,
    pub key: String,
}

// ---- raw ast nodes ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document{
    pub statements: Vec<Statement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Statement{
    Block(Block),
    Property(Property),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block{
    pub name: String,
    pub name_span: Span,
    pub statements: Vec<Statement>,
    pub span: Span,
}

#[derive(Dubg, Clone, PartialEq, Eq)]
pub struct Block{
    pub name: String,
    pub name_span: Span,
    pub statements: Vec<Statement>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property{
    pub key: String,
    pub key_span: Span,
    pub value: Value,
    pub value_span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value{
    String(String),
    Int(i64),
    Bool(bool),
    Duration(DurationValue),
    KeyChordParts(Vec<String>),
    List(Vec<(Value, Span)>),
}

// ----validated domain configuration----

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipVaultConfig{
    pub storage: StorageConfig,
    pub daemon: DaemonConfig,
    pub hotkeys: HotkeysConfig,
    pub privacy: PrivacyConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageConfig{
    pub active_library: String,
    pub max_item_size_mb: u32,
    pub retention_ms: u64,
    pub auto_cleanup: bool,
    pub libraries: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonConfig{
    pub auto_start: bool,
    pub poll_retry_ms: u64,
    pub log_level: LogLevel,
    pub max_log_files: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeysConfig{
    pub open_history: KeyChord,
    pub pause_monitoring: Option<KeyChord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyConfig{
    pub paused: bool,
    pub excluded_apss: Vec<String>,
}

impl Default for ClipVaultConfig{
    fn default() -> Self{
        Self{
            storage: StorageConfig{
                active_library: "default".to_string(),
                max_item_size_mb: 25,
                retention_ms: 30*86_400_000,
                auto_cleanup: true,
                libraries: BTreeMap::new(),
            },
            daemon: DaemonConfig{
                auto_start: false,
                poll_retry_ms: 20,
                log_level: LogLevel::Info,
                max_log_files: 5,
            },
            hotkeys: HotkeysConfig{
                open_history: KeyChord{
                    modifiers: vec![KeyModifier::Ctrl, KeyModifier::Shift],
                    key: "V".to_string(),
                },
                pause_monitoring: None,
            },
            privacy: PrivacyConfig{
                paused: false,
                excluded_apss: Vec::new(),
            },
        }
    }
}