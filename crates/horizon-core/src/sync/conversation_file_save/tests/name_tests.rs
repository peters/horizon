use super::super::name::{MAX_SAFE_FILE_NAME_BYTES, sanitize_conversation_file_name};

#[test]
fn conversation_file_save_name_enforces_every_sanitization_rule() {
    let cases: &[(&str, &str)] = &[
        // Plain name and last path component (Unix / and Windows \).
        ("report.pdf", "report.pdf"),
        ("/home/demo/docs/report.pdf", "report.pdf"),
        (r"C:\Users\demo\docs\report.pdf", "report.pdf"),
        ("nested/path\\mix/notes.md", "notes.md"),
        ("trailing/slash/", "file"),
        // Hostile paths and tricks.
        ("../../.ssh/authorized_keys", "authorized_keys"),
        ("a\u{202e}fdp.exe", "afdp.exe"),
        ("con\0.txt", "con.txt"),
        ("...", "file"),
        (" . ", "file"),
        ("", "file"),
        // Control characters (C0, DEL, C1) and NUL.
        ("hi\x00\x01\x1f\x7f\u{0085}there.txt", "hithere.txt"),
        // All bidirectional controls U+202A..=U+202E and U+2066..=U+2069.
        (
            "bi\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}di.txt",
            "bidi.txt",
        ),
        // Forbidden punctuation <>:"|?*.
        ("a<b>c:d\"e|f?g*h.log", "abcdefgh.log"),
        // Leading dots and trailing dots and spaces.
        ("...hidden.txt", "hidden.txt"),
        (" .hidden.txt . ", "hidden.txt"),
        ("notes.txt...   ", "notes.txt"),
        // Non-Latin scripts preserved.
        ("日本語のファイル.txt", "日本語のファイル.txt"),
        ("отчёт-2026.pdf", "отчёт-2026.pdf"),
        ("تقرير.csv", "تقرير.csv"),
        ("årsrapport-æøå.md", "årsrapport-æøå.md"),
        // Extension at 16 ASCII alnum chars is kept; 17 chars is dropped.
        ("archive.1234567890abcdef", "archive.1234567890abcdef"),
        ("archive.1234567890abcdefg", "archive"),
    ];

    for &(input, expected) in cases {
        let actual = sanitize_conversation_file_name(input);
        assert_eq!(actual, expected, "input={input:?}");
        assert!(actual.len() <= MAX_SAFE_FILE_NAME_BYTES, "input={input:?}");
        assert!(!actual.is_empty(), "input={input:?}");
    }
}

#[test]
fn conversation_file_save_name_truncates_to_120_bytes_on_char_boundary_and_handles_extensions() {
    // 115 ASCII bytes + two 3-byte Japanese chars + ".txt" (4 bytes) = 125 bytes.
    // Max stem bytes = 120 - 4 = 116; byte 116 lands inside the first 3-byte char,
    // so truncation must step back to 115 bytes and keep ".txt" (119 bytes total).
    let long_multibyte = format!("{}あい.txt", "a".repeat(115));
    let sanitized = sanitize_conversation_file_name(&long_multibyte);
    assert_eq!(sanitized, format!("{}.txt", "a".repeat(115)));
    assert_eq!(sanitized.len(), 119);
    assert!(sanitized.len() <= MAX_SAFE_FILE_NAME_BYTES);

    // 16-char ASCII alnum extension is preserved even when the stem exceeds 120 bytes.
    let ext16 = "1234567890abcdef";
    let long_with_ext16 = format!("{}.{ext16}", "b".repeat(130));
    let kept = sanitize_conversation_file_name(&long_with_ext16);
    assert_eq!(kept, format!("{}.{ext16}", "b".repeat(103)));
    assert_eq!(kept.len(), MAX_SAFE_FILE_NAME_BYTES);

    // 17-char extension is dropped when longer than 120 bytes as well.
    let ext17 = "1234567890abcdefg";
    let long_with_ext17 = format!("{}.{ext17}", "c".repeat(130));
    let dropped = sanitize_conversation_file_name(&long_with_ext17);
    assert_eq!(dropped, "c".repeat(MAX_SAFE_FILE_NAME_BYTES));
    assert_eq!(dropped.len(), MAX_SAFE_FILE_NAME_BYTES);
}
