use clipvault_core::config::{parse_config, KeyModifier};
use clipvault_core::logger::LogLevel;

#[test]
fn parses_full_valid_config_with_nested_blocks() {
    let src = r#"
        # ClipVault main config
        storage {
            active_library = "work"
            max_item_size_mb = 50
            retention = 14d
            auto_cleanup = true
            libraries {
                default = "C:\\Users\\Dev\\ClipVault\\default"
                work = "D:\\Vaults\\work"
            }
        }

        daemon {
            auto_start = true
            poll_retry_ms = 25ms
            log_level = "debug"
            max_log_files = 10
        }

        hotkeys {
            open_history = Ctrl+Shift+V
            pause_monitoring = Ctrl+Alt+1
        }

        privacy {
            paused = false
            excluded_apps = ["KeePassXC.exe", "1Password.exe",]
        }
    "#;

    let cfg = parse_config(src).expect("valid config should parse");
    assert_eq!(cfg.storage.active_library, "work");
    assert_eq!(cfg.storage.max_item_size_mb, 50);
    assert_eq!(cfg.storage.retention_ms, 14 * 86_400_000);
    assert_eq!(
        cfg.storage.libraries.get("default").map(String::as_str),
        Some("C:\\Users\\Dev\\ClipVault\\default")
    );
    assert!(cfg.daemon.auto_start);
    assert_eq!(cfg.daemon.poll_retry_ms, 25);
    assert_eq!(cfg.daemon.log_level, LogLevel::Debug);
    assert_eq!(cfg.hotkeys.open_history.modifiers, vec![KeyModifier::Ctrl, KeyModifier::Shift]);
    assert_eq!(cfg.hotkeys.open_history.key, "V");
    assert_eq!(cfg.hotkeys.pause_monitoring.as_ref().unwrap().key, "1");
    assert_eq!(cfg.privacy.excluded_apps, vec!["KeePassXC.exe", "1Password.exe"]);
}

#[test]
fn empty_and_comment_only_config_uses_defaults() {
    let cfg = parse_config("   \n# just a comment\n\t").expect("empty config is valid");
    assert_eq!(cfg.storage.active_library, "default");
    assert_eq!(cfg.daemon.log_level, LogLevel::Info);
}

#[test]
fn reports_line_and_column_for_missing_equals() {
    let src = "daemon {\n    auto_start true\n}";
    let err = parse_config(src).unwrap_err();
    assert_eq!(err.span.line, 2);
    assert_eq!(err.span.column, 16);
    let formatted = err.format_with_source(src);
    assert!(formatted.contains("line 2, column 16"));
    assert!(formatted.contains("^"));
}

#[test]
fn rejects_unterminated_string_and_unclosed_block() {
    let err_str = parse_config("storage {\n    active_library = \"unclosed\n}").unwrap_err();
    assert_eq!(err_str.span.line, 2);
    assert!(err_str.message.contains("unterminated string"));

    let err_blk = parse_config("daemon {\n    auto_start = true").unwrap_err();
    assert_eq!(err_blk.span.line, 1);
    assert!(err_blk.message.contains("unclosed block"));
}

#[test]
fn rejects_invalid_duration_unit_and_negative_duration() {
    let err_unit = parse_config("storage { retention = 10weeks }").unwrap_err();
    assert!(err_unit.message.contains("unknown duration unit"));

    let err_neg = parse_config("storage { retention = -5d }").unwrap_err();
    assert!(err_neg.message.contains("duration cannot be negative"));
}

#[test]
fn rejects_duplicate_keys_and_unknown_blocks() {
    let err_dup = parse_config("daemon {\n    auto_start = true\n    auto_start = false\n}").unwrap_err();
    assert_eq!(err_dup.span.line, 3);
    assert!(err_dup.message.contains("duplicate property"));

    let err_unk = parse_config("unknown_section { foo = 1 }").unwrap_err();
    assert!(err_unk.message.contains("unknown configuration block"));
}

#[test]
fn handles_unicode_strings_and_escape_sequences() {
    let src = "storage {\n    active_library = \"मुख्य\"\n    libraries {\n        \"मुख्य\" = \"D:\\\\भण्डार\"\n    }\n}";
    // Property names must be ASCII identifiers, while string values support full Unicode.
    let err = parse_config(src).unwrap_err();
    assert_eq!(err.span.line, 4);

    let valid_unicode = "storage {\n    active_library = \"main\"\n    libraries {\n        main = \"C:\\\\Users\\\\नेपाल\\\\ClipVault\\t1\"\n    }\n}";
    let cfg = parse_config(valid_unicode).expect("Unicode values should parse");
    assert_eq!(
        cfg.storage.libraries.get("main").unwrap(),
        "C:\\Users\\नेपाल\\ClipVault\t1"
    );
}

#[test]
fn rejects_malformed_list_and_invalid_hotkey() {
    let err_list = parse_config("privacy { excluded_apps = [\"a.exe\" \"b.exe\"] }").unwrap_err();
    assert!(err_list.message.contains("expected ',' or ']'"));

    let err_key = parse_config("hotkeys { open_history = Foo+V }").unwrap_err();
    assert!(err_key.message.contains("unknown key modifier"));
}