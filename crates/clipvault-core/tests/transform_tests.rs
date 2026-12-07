use clipvault_core::transform::{apply, base64_decode, base64_encode, Transform};

fn t(op: Transform, input: &str) -> String {
    apply(op, input).expect("transform should succeed")
}

#[test]
fn json_formatting_preserves_scalars_and_nesting() {
    let minified = r#"{"a":1,"b":[true,null,"x y"],"c":{"d":-2.5e3}}"#;
    let pretty = t(Transform::JsonPretty, minified);
    assert_eq!(
        pretty,
        "{\n  \"a\": 1,\n  \"b\": [\n    true,\n    null,\n    \"x y\"\n  ],\n  \"c\": {\n    \"d\": -2.5e3\n  }\n}"
    );
    // Round-trip back to minified form.
    let again = t(Transform::JsonMinify, &pretty);
    assert_eq!(again, minified);
    assert_eq!(
        t(Transform::JsonMinify, "{ \"a\" : 1 }"),
        "{\"a\":1}"
    );
}

#[test]
fn json_rejects_malformed_input() {
    assert!(apply(Transform::JsonPretty, "{\"a\": [1,2}").is_err());
    assert!(apply(Transform::JsonPretty, "{\"a\": \"unterminated}").is_err());
    assert!(apply(Transform::JsonPretty, "   ").is_err());
}

#[test]
fn base64_round_trips_with_padding_variants() {
    assert_eq!(base64_encode(b"a"), "YQ==");
    assert_eq!(base64_encode(b"ab"), "YWI=");
    assert_eq!(base64_encode(b"abc"), "YWJj");
    assert_eq!(base64_encode("héllo".as_bytes()), "aMOpbGxv");
    assert_eq!(base64_decode("aMOpbGxv").unwrap(), "héllo".as_bytes());
    assert_eq!(t(Transform::Base64Encode, "hello world"), "aGVsbG8gd29ybGQ=");
    assert_eq!(t(Transform::Base64Decode, "aGVsbG8gd29ybGQ="), "hello world");
    assert!(apply(Transform::Base64Decode, "not base64!!").is_err());
    assert!(apply(Transform::Base64Decode, "abc").is_err());
}

#[test]
fn url_encoding_escapes_non_unreserved_characters() {
    assert_eq!(t(Transform::UrlEncode, "a b/c?d=e&f"), "a%20b%2Fc%3Fd%3De%26f");
    assert_eq!(t(Transform::UrlDecode, "a%20b%2Fc%3Fd%3De%26f"), "a b/c?d=e&f");
    assert_eq!(t(Transform::UrlDecode, "a+b"), "a b");
    assert!(apply(Transform::UrlDecode, "bad%2").is_err());
    assert!(apply(Transform::UrlDecode, "%zz").is_err());
}

#[test]
fn line_and_case_transformations() {
    assert_eq!(t(Transform::Upper, "abC"), "ABC");
    assert_eq!(t(Transform::Lower, "AbC"), "abc");
    assert_eq!(t(Transform::TitleCase, "hello wORLD"), "Hello World");
    assert_eq!(t(Transform::Trim, "  padded \n"), "padded");
    assert_eq!(t(Transform::SortLines, "c\na\nb"), "a\nb\nc");
    assert_eq!(t(Transform::SortLinesDesc, "c\na\nb"), "c\nb\na");
    assert_eq!(t(Transform::DedupeLines, "a\nb\na"), "a\nb");
    assert_eq!(t(Transform::RemoveEmptyLines, "a\n\n \nb"), "a\nb");
    assert_eq!(t(Transform::ReverseLines, "a\nb\nc"), "c\nb\na");
    // Trailing newline is preserved for line operations.
    assert_eq!(t(Transform::SortLines, "b\na\n"), "a\nb\n");
}

#[test]
fn transform_ids_round_trip() {
    for op in Transform::ALL {
        assert_eq!(Transform::parse(op.id()), Some(op));
        assert!(!op.label().is_empty());
    }
    assert_eq!(Transform::parse("nope"), None);
}
