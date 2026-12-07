//! Syntax and diff tokenizer tests for `horizon_conversation::highlight`.

use std::time::Instant;

use horizon_conversation::highlight::tokens;
use horizon_conversation::{CodeToken, DocumentLimits, TokenClass};

fn assert_valid_tokens(code: &str, toks: &[CodeToken]) {
    assert!(
        toks.len() <= DocumentLimits::MAX_CODE_TOKENS,
        "token count {} exceeds MAX_CODE_TOKENS",
        toks.len()
    );
    let mut prev_end = 0usize;
    for tok in toks {
        let start = tok.range.start as usize;
        let end = tok.range.end as usize;
        assert!(start < end, "empty or inverted token range {start}..{end}");
        assert!(
            start >= prev_end,
            "overlapping or unsorted token {start}..{end} after {prev_end}"
        );
        assert!(end <= code.len(), "token end {end} past code len {}", code.len());
        assert!(code.is_char_boundary(start), "start {start} not on char boundary");
        assert!(code.is_char_boundary(end), "end {end} not on char boundary");
        prev_end = end;
    }
}

fn has_token(code: &str, toks: &[CodeToken], text: &str, class: TokenClass) -> bool {
    toks.iter()
        .any(|tok| tok.class == class && &code[tok.range.start as usize..tok.range.end as usize] == text)
}

#[test]
fn unknown_or_missing_language_returns_empty() {
    assert!(tokens(None, "fn main() {}").is_empty());
    assert!(tokens(Some(""), "fn main() {}").is_empty());
    assert!(tokens(Some("brainfuck"), "++++.").is_empty());
}

#[test]
fn diff_tokens_classify_added_removed_and_hunk() {
    let diff = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,3 @@
 fn keep() {}
-let old = 1;
+let new = 2;
";
    let toks = tokens(Some("diff"), diff);
    assert_valid_tokens(diff, &toks);
    assert!(has_token(diff, &toks, "@@ -1,3 +1,3 @@", TokenClass::Hunk));
    assert!(has_token(diff, &toks, "--- a/src/lib.rs", TokenClass::Hunk));
    assert!(has_token(diff, &toks, "+++ b/src/lib.rs", TokenClass::Hunk));
    assert!(has_token(diff, &toks, "-let old = 1;", TokenClass::Removed));
    assert!(has_token(diff, &toks, "+let new = 2;", TokenClass::Added));
    // Context line must not be colored as Added/Removed/Hunk.
    assert!(
        !toks
            .iter()
            .any(|t| &diff[t.range.start as usize..t.range.end as usize] == " fn keep() {}")
    );
}

#[test]
fn rust_tokens() {
    let code = r#"// greeting
pub fn greet(name: &str) -> String {
    let count: usize = 42;
    format!("hi {}", name)
}"#;
    let toks = tokens(Some("rust"), code);
    assert_valid_tokens(code, &toks);
    assert!(has_token(code, &toks, "// greeting", TokenClass::Comment));
    assert!(has_token(code, &toks, "pub", TokenClass::Keyword));
    assert!(has_token(code, &toks, "fn", TokenClass::Keyword));
    assert!(has_token(code, &toks, "greet", TokenClass::Function));
    assert!(has_token(code, &toks, "String", TokenClass::Type));
    assert!(has_token(code, &toks, "42", TokenClass::Number));
    assert!(has_token(code, &toks, "\"hi {}\"", TokenClass::String));
    assert!(has_token(code, &toks, "format", TokenClass::Function));
}

#[test]
fn typescript_and_javascript_tokens() {
    let code = "export const run = async (n: number): Promise<string> => `val=${n}`; // ok";
    for lang in ["ts", "typescript", "js", "javascript"] {
        let toks = tokens(Some(lang), code);
        assert_valid_tokens(code, &toks);
        assert!(has_token(code, &toks, "export", TokenClass::Keyword));
        assert!(has_token(code, &toks, "const", TokenClass::Keyword));
        assert!(has_token(code, &toks, "Promise", TokenClass::Type));
        assert!(has_token(code, &toks, "`val=${n}`", TokenClass::String));
        assert!(has_token(code, &toks, "// ok", TokenClass::Comment));
    }
}

#[test]
fn python_tokens() {
    let code = "# comment\ndef add(a: int, b: int) -> int:\n    return a + 10\n";
    let toks = tokens(Some("python"), code);
    assert_valid_tokens(code, &toks);
    assert!(has_token(code, &toks, "# comment", TokenClass::Comment));
    assert!(has_token(code, &toks, "def", TokenClass::Keyword));
    assert!(has_token(code, &toks, "add", TokenClass::Function));
    assert!(has_token(code, &toks, "int", TokenClass::Type));
    assert!(has_token(code, &toks, "return", TokenClass::Keyword));
    assert!(has_token(code, &toks, "10", TokenClass::Number));
}

#[test]
fn go_tokens() {
    let code = "package main\nfunc main() {\n    msg := \"hello\"\n    _ = 7\n}\n";
    let toks = tokens(Some("go"), code);
    assert_valid_tokens(code, &toks);
    assert!(has_token(code, &toks, "package", TokenClass::Keyword));
    assert!(has_token(code, &toks, "func", TokenClass::Keyword));
    assert!(has_token(code, &toks, "main", TokenClass::Function));
    assert!(has_token(code, &toks, "\"hello\"", TokenClass::String));
    assert!(has_token(code, &toks, "7", TokenClass::Number));
}

#[test]
fn shell_tokens() {
    let code = "# run\nif [ -n \"$HOME\" ]; then\n  echo 'ok'\nfi\n";
    let toks = tokens(Some("bash"), code);
    assert_valid_tokens(code, &toks);
    assert!(has_token(code, &toks, "# run", TokenClass::Comment));
    assert!(has_token(code, &toks, "if", TokenClass::Keyword));
    assert!(has_token(code, &toks, "then", TokenClass::Keyword));
    assert!(has_token(code, &toks, "'ok'", TokenClass::String));
}

#[test]
fn cpp_and_csharp_tokens() {
    let cpp = "#include <stdio.h>\nint add(int x) { return x + 1; }\n";
    let cpp_toks = tokens(Some("cpp"), cpp);
    assert_valid_tokens(cpp, &cpp_toks);
    assert!(has_token(cpp, &cpp_toks, "#include", TokenClass::Keyword));
    assert!(has_token(cpp, &cpp_toks, "int", TokenClass::Type));
    assert!(has_token(cpp, &cpp_toks, "add", TokenClass::Function));
    assert!(has_token(cpp, &cpp_toks, "return", TokenClass::Keyword));

    let cs = "public class Pool { public async Task RunAsync() { await Task.Yield(); } }\n";
    let cs_toks = tokens(Some("csharp"), cs);
    assert_valid_tokens(cs, &cs_toks);
    assert!(has_token(cs, &cs_toks, "public", TokenClass::Keyword));
    assert!(has_token(cs, &cs_toks, "class", TokenClass::Keyword));
    assert!(has_token(cs, &cs_toks, "Pool", TokenClass::Type));
    assert!(has_token(cs, &cs_toks, "Task", TokenClass::Type));
    assert!(has_token(cs, &cs_toks, "RunAsync", TokenClass::Function));
}

#[test]
fn json_toml_yaml_and_markdown_tokens() {
    let json = r#"{"name": "tide-pool", "count": 3, "active": true}"#;
    let json_toks = tokens(Some("json"), json);
    assert_valid_tokens(json, &json_toks);
    assert!(has_token(json, &json_toks, "\"name\"", TokenClass::Type));
    assert!(has_token(json, &json_toks, "\"tide-pool\"", TokenClass::String));
    assert!(has_token(json, &json_toks, "3", TokenClass::Number));
    assert!(has_token(json, &json_toks, "true", TokenClass::Keyword));

    let toml = "# config\n[package]\nname = \"tide-pool\"\nport = 8080\nenabled = true\n";
    let toml_toks = tokens(Some("toml"), toml);
    assert_valid_tokens(toml, &toml_toks);
    assert!(has_token(toml, &toml_toks, "# config", TokenClass::Comment));
    assert!(has_token(toml, &toml_toks, "package", TokenClass::Type));
    assert!(has_token(toml, &toml_toks, "name", TokenClass::Type));
    assert!(has_token(toml, &toml_toks, "\"tide-pool\"", TokenClass::String));
    assert!(has_token(toml, &toml_toks, "8080", TokenClass::Number));
    assert!(has_token(toml, &toml_toks, "true", TokenClass::Keyword));

    let yaml = "---\n# note\nservice: \"tide-pool\"\nretries: 5\nenabled: false\n";
    let yaml_toks = tokens(Some("yaml"), yaml);
    assert_valid_tokens(yaml, &yaml_toks);
    assert!(has_token(yaml, &yaml_toks, "---", TokenClass::Punctuation));
    assert!(has_token(yaml, &yaml_toks, "# note", TokenClass::Comment));
    assert!(has_token(yaml, &yaml_toks, "service", TokenClass::Type));
    assert!(has_token(yaml, &yaml_toks, "\"tide-pool\"", TokenClass::String));
    assert!(has_token(yaml, &yaml_toks, "5", TokenClass::Number));
    assert!(has_token(yaml, &yaml_toks, "false", TokenClass::Keyword));

    let md = "# Title\n- item with `code` and **bold**\n```rust\nlet x = 1;\n```\n";
    let md_toks = tokens(Some("markdown"), md);
    assert_valid_tokens(md, &md_toks);
    assert!(has_token(md, &md_toks, "# Title", TokenClass::Keyword));
    assert!(has_token(md, &md_toks, "`code`", TokenClass::String));
    assert!(has_token(md, &md_toks, "**bold**", TokenClass::Type));
}

#[test]
fn unicode_and_unclosed_constructs_never_panic() {
    let weird = "/* unclosed \"é🦀\\é\" r###\"unclosed\n'''py\n// 日本語\n";
    for lang in [
        "rust", "ts", "python", "go", "sh", "cpp", "csharp", "json", "toml", "yaml", "markdown", "diff",
    ] {
        let toks = tokens(Some(lang), weird);
        assert_valid_tokens(weird, &toks);
    }
}

#[test]
fn large_256kib_code_tokenizes_in_bounded_time() {
    let line = "pub fn compute(value: usize) -> usize { value + 1 } // tide-pool\n";
    let repeats = (256 * 1024) / line.len() + 1;
    let code = line.repeat(repeats);
    let code = &code[..256 * 1024];

    let start = Instant::now();
    let toks = tokens(Some("rust"), code);
    let elapsed = start.elapsed();

    assert_valid_tokens(code, &toks);
    assert!(!toks.is_empty());
    // Deterministic generous upper bound (expected ~1-5 ms).
    assert!(elapsed.as_secs() < 5, "256 KiB tokenization took too long: {elapsed:?}");
}

#[test]
fn large_256kib_adversarial_inputs_tokenize_in_bounded_time() {
    const SIZE: usize = 256 * 1024;
    let cases: [(&str, &str, String); 5] = [
        (
            "markdown_unclosed_bold",
            "markdown",
            format!("**{}", "* ".repeat(SIZE / 2)),
        ),
        (
            "rust_raw_string_hashes",
            "rust",
            format!("r{}\"{}", "#".repeat(256), format!("\"{}", "#".repeat(255)).repeat(512)),
        ),
        ("only_spaces", "rust", " ".repeat(SIZE)),
        ("only_backslashes", "python", "\\".repeat(SIZE)),
        ("only_backticks", "markdown", "`".repeat(SIZE)),
    ];

    for (name, lang, code) in cases {
        let start = Instant::now();
        let toks = tokens(Some(lang), &code);
        let elapsed = start.elapsed();

        assert_valid_tokens(&code, &toks);
        assert!(
            elapsed.as_secs() < 5,
            "256 KiB adversarial highlight case {name} took too long: {elapsed:?}"
        );
    }
}
