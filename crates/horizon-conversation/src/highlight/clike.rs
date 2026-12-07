//! Single-pass table-driven lexer for Rust, TypeScript/JavaScript, Python, Go,
//! shell, C/C++, and C#.

use crate::model::TokenClass;

use super::{TokenSink, is_ident_continue, is_ident_start, scan_number, scan_quoted_string};

#[derive(Clone, Copy)]
pub(crate) enum Language {
    Rust,
    TypeScript,
    Python,
    Go,
    Shell,
    Cpp,
    CSharp,
}

struct LangSpec {
    keywords: &'static [&'static str],
    types: &'static [&'static str],
    slash_comments: bool,
    hash_comments: bool,
    block_comments: bool,
    nested_block_comments: bool,
    single_quote_strings: bool,
    backtick_strings: bool,
    triple_quotes: bool,
    rust_raw_strings: bool,
    pascal_case_types: bool,
    rust_macros: bool,
}

const RUST_SPEC: LangSpec = LangSpec {
    keywords: &[
        "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn",
        "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self",
        "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
    ],
    types: &[
        "bool", "char", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "str", "u8", "u16", "u32", "u64",
        "u128", "usize", "Self", "Option", "Result", "String", "Vec", "Box",
    ],
    slash_comments: true,
    hash_comments: false,
    block_comments: true,
    nested_block_comments: true,
    single_quote_strings: false,
    backtick_strings: false,
    triple_quotes: false,
    rust_raw_strings: true,
    pascal_case_types: true,
    rust_macros: true,
};

const TS_SPEC: LangSpec = LangSpec {
    keywords: &[
        "as",
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "declare",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "keyof",
        "let",
        "namespace",
        "new",
        "null",
        "of",
        "private",
        "protected",
        "public",
        "readonly",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "type",
        "typeof",
        "undefined",
        "var",
        "void",
        "while",
        "with",
        "yield",
    ],
    types: &[
        "any", "bigint", "boolean", "never", "number", "object", "string", "symbol", "unknown", "Array", "Map",
        "Promise", "Record", "Set",
    ],
    slash_comments: true,
    hash_comments: false,
    block_comments: true,
    nested_block_comments: false,
    single_quote_strings: true,
    backtick_strings: true,
    triple_quotes: false,
    rust_raw_strings: false,
    pascal_case_types: true,
    rust_macros: false,
};

const PYTHON_SPEC: LangSpec = LangSpec {
    keywords: &[
        "and", "as", "assert", "async", "await", "break", "case", "class", "continue", "def", "del", "elif", "else",
        "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "match", "None",
        "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while", "with", "yield",
    ],
    types: &[
        "bool",
        "bytes",
        "dict",
        "float",
        "frozenset",
        "int",
        "list",
        "object",
        "set",
        "str",
        "tuple",
        "type",
        "Any",
        "Dict",
        "List",
        "Optional",
        "Sequence",
        "Set",
        "Tuple",
        "Union",
    ],
    slash_comments: false,
    hash_comments: true,
    block_comments: false,
    nested_block_comments: false,
    single_quote_strings: true,
    backtick_strings: false,
    triple_quotes: true,
    rust_raw_strings: false,
    pascal_case_types: true,
    rust_macros: false,
};

const GO_SPEC: LangSpec = LangSpec {
    keywords: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "false",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "iota",
        "map",
        "nil",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "true",
        "type",
        "var",
    ],
    types: &[
        "any",
        "bool",
        "byte",
        "comparable",
        "complex64",
        "complex128",
        "error",
        "float32",
        "float64",
        "int",
        "int8",
        "int16",
        "int32",
        "int64",
        "rune",
        "string",
        "uint",
        "uint8",
        "uint16",
        "uint32",
        "uint64",
        "uintptr",
    ],
    slash_comments: true,
    hash_comments: false,
    block_comments: true,
    nested_block_comments: false,
    single_quote_strings: false,
    backtick_strings: true,
    triple_quotes: false,
    rust_raw_strings: false,
    pascal_case_types: true,
    rust_macros: false,
};

const SHELL_SPEC: LangSpec = LangSpec {
    keywords: &[
        "case", "do", "done", "elif", "else", "esac", "export", "fi", "for", "function", "if", "in", "local",
        "readonly", "return", "select", "set", "shift", "then", "time", "unset", "until", "while",
    ],
    types: &[],
    slash_comments: false,
    hash_comments: true,
    block_comments: false,
    nested_block_comments: false,
    single_quote_strings: true,
    backtick_strings: true,
    triple_quotes: false,
    rust_raw_strings: false,
    pascal_case_types: false,
    rust_macros: false,
};

const CPP_SPEC: LangSpec = LangSpec {
    keywords: &[
        "alignas",
        "alignof",
        "auto",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "constexpr",
        "continue",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "explicit",
        "extern",
        "false",
        "for",
        "friend",
        "goto",
        "if",
        "inline",
        "mutable",
        "namespace",
        "new",
        "noexcept",
        "nullptr",
        "operator",
        "override",
        "private",
        "protected",
        "public",
        "return",
        "sizeof",
        "static",
        "struct",
        "switch",
        "template",
        "this",
        "throw",
        "true",
        "try",
        "typedef",
        "typename",
        "union",
        "using",
        "virtual",
        "volatile",
        "while",
    ],
    types: &[
        "bool",
        "char",
        "double",
        "float",
        "int",
        "int8_t",
        "int16_t",
        "int32_t",
        "int64_t",
        "long",
        "ptrdiff_t",
        "short",
        "signed",
        "size_t",
        "uint8_t",
        "uint16_t",
        "uint32_t",
        "uint64_t",
        "unsigned",
        "void",
        "wchar_t",
    ],
    slash_comments: true,
    hash_comments: false,
    block_comments: true,
    nested_block_comments: false,
    single_quote_strings: false,
    backtick_strings: false,
    triple_quotes: false,
    rust_raw_strings: false,
    pascal_case_types: true,
    rust_macros: false,
};

const CSHARP_SPEC: LangSpec = LangSpec {
    keywords: &[
        "abstract",
        "as",
        "async",
        "await",
        "base",
        "break",
        "case",
        "catch",
        "checked",
        "class",
        "const",
        "continue",
        "default",
        "delegate",
        "do",
        "else",
        "enum",
        "event",
        "explicit",
        "extern",
        "false",
        "finally",
        "fixed",
        "for",
        "foreach",
        "goto",
        "if",
        "implicit",
        "in",
        "interface",
        "internal",
        "is",
        "lock",
        "namespace",
        "new",
        "null",
        "operator",
        "out",
        "override",
        "params",
        "private",
        "protected",
        "public",
        "readonly",
        "record",
        "ref",
        "return",
        "sealed",
        "sizeof",
        "stackalloc",
        "static",
        "struct",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "unchecked",
        "unsafe",
        "using",
        "var",
        "virtual",
        "volatile",
        "while",
        "yield",
    ],
    types: &[
        "bool",
        "byte",
        "char",
        "decimal",
        "double",
        "dynamic",
        "float",
        "int",
        "long",
        "nint",
        "nuint",
        "object",
        "sbyte",
        "short",
        "string",
        "uint",
        "ulong",
        "ushort",
        "void",
        "Task",
        "List",
        "Dictionary",
    ],
    slash_comments: true,
    hash_comments: false,
    block_comments: true,
    nested_block_comments: false,
    single_quote_strings: false,
    backtick_strings: false,
    triple_quotes: false,
    rust_raw_strings: false,
    pascal_case_types: true,
    rust_macros: false,
};

fn spec_for(lang: Language) -> &'static LangSpec {
    match lang {
        Language::Rust => &RUST_SPEC,
        Language::TypeScript => &TS_SPEC,
        Language::Python => &PYTHON_SPEC,
        Language::Go => &GO_SPEC,
        Language::Shell => &SHELL_SPEC,
        Language::Cpp => &CPP_SPEC,
        Language::CSharp => &CSHARP_SPEC,
    }
}

pub(crate) fn tokenize(code: &str, lang: Language, sink: &mut TokenSink) {
    let spec = spec_for(lang);
    let bytes = code.as_bytes();
    let mut i = 0;

    while i < bytes.len() && !sink.is_full() {
        let b = bytes[i];

        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b >= 0x80 {
            i = next_char_boundary(code, i);
            continue;
        }

        if let Some(end) = try_comment(bytes, i, spec) {
            sink.push(i, end, TokenClass::Comment, code);
            i = end;
            continue;
        }

        if let Some(end) = try_string(bytes, i, spec) {
            sink.push(i, end, TokenClass::String, code);
            i = end;
            continue;
        }

        if b == b'#' && matches!(lang, Language::Cpp | Language::CSharp) {
            let end = scan_preprocessor(bytes, i);
            sink.push(i, end, TokenClass::Keyword, code);
            i = end;
            continue;
        }

        if b == b'$' && matches!(lang, Language::Shell) {
            let end = scan_shell_var(bytes, i);
            if end > i + 1 {
                sink.push(i, end, TokenClass::Type, code);
                i = end;
                continue;
            }
        }

        if b.is_ascii_digit() {
            let end = scan_number(bytes, i);
            sink.push(i, end, TokenClass::Number, code);
            i = end;
            continue;
        }

        if is_ident_start(b) {
            let end = scan_ident(bytes, i);
            let ident = &code[i..end];
            if let Some(class) = classify_ident(ident, bytes, end, spec) {
                sink.push(i, end, class, code);
            }
            i = end;
            continue;
        }

        if b.is_ascii_punctuation() {
            sink.push(i, i + 1, TokenClass::Punctuation, code);
            i += 1;
            continue;
        }

        i += 1;
    }
}

fn try_comment(bytes: &[u8], i: usize, spec: &LangSpec) -> Option<usize> {
    if spec.slash_comments && bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'/') {
        return Some(scan_to_eol(bytes, i + 2));
    }
    if spec.hash_comments && bytes.get(i) == Some(&b'#') {
        return Some(scan_to_eol(bytes, i + 1));
    }
    if spec.block_comments && bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*') {
        return Some(scan_block_comment(bytes, i + 2, spec.nested_block_comments));
    }
    None
}

fn try_string(bytes: &[u8], i: usize, spec: &LangSpec) -> Option<usize> {
    let b = *bytes.get(i)?;
    if spec.rust_raw_strings
        && b == b'r'
        && let Some(end) = scan_rust_raw_string(bytes, i)
    {
        return Some(end);
    }
    if spec.triple_quotes && (b == b'"' || b == b'\'') && bytes.get(i + 1) == Some(&b) && bytes.get(i + 2) == Some(&b) {
        return Some(scan_triple_quoted(bytes, i + 3, b));
    }
    if b == b'"' {
        return Some(scan_quoted_string(bytes, i, b'"', false));
    }
    if b == b'\'' {
        if spec.single_quote_strings {
            return Some(scan_quoted_string(bytes, i, b'\'', false));
        }
        // Char literal like 'a' or '\n' (avoids eating Rust lifetimes like `'a`).
        if let Some(end) = scan_char_literal(bytes, i) {
            return Some(end);
        }
    }
    if spec.backtick_strings && b == b'`' {
        return Some(scan_quoted_string(bytes, i, b'`', true));
    }
    None
}

fn classify_ident(ident: &str, bytes: &[u8], end: usize, spec: &LangSpec) -> Option<TokenClass> {
    if spec.keywords.contains(&ident) {
        return Some(TokenClass::Keyword);
    }
    if spec.types.contains(&ident) {
        return Some(TokenClass::Type);
    }
    let next = skip_spaces(bytes, end);
    if bytes.get(next) == Some(&b'(') {
        return Some(TokenClass::Function);
    }
    if spec.rust_macros
        && bytes.get(next) == Some(&b'!')
        && bytes
            .get(skip_spaces(bytes, next + 1))
            .is_some_and(|&c| matches!(c, b'(' | b'[' | b'{'))
    {
        return Some(TokenClass::Function);
    }
    if spec.pascal_case_types && is_pascal_case(ident) {
        return Some(TokenClass::Type);
    }
    None
}

fn is_pascal_case(ident: &str) -> bool {
    let mut chars = ident.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase() && chars.any(|ch| ch.is_ascii_lowercase())
}

fn scan_ident(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while bytes.get(i).is_some_and(|&b| is_ident_continue(b)) {
        i += 1;
    }
    i
}

fn scan_to_eol(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while let Some(&b) = bytes.get(i) {
        if b == b'\n' || b == b'\r' {
            break;
        }
        i += 1;
    }
    i
}

fn scan_block_comment(bytes: &[u8], start: usize, nested: bool) -> usize {
    let mut i = start;
    let mut depth = 1usize;
    while i < bytes.len() {
        if nested && bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if bytes.get(i) == Some(&b'*') && bytes.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    bytes.len()
}

fn scan_triple_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == quote && bytes.get(i + 1) == Some(&quote) && bytes.get(i + 2) == Some(&quote) {
            return i + 3;
        }
        i += 1;
    }
    bytes.len()
}

fn scan_rust_raw_string(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    let mut hashes = 0usize;
    while bytes.get(i) == Some(&b'#') {
        hashes += 1;
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut matched = 0;
            while matched < hashes && bytes.get(i + 1 + matched) == Some(&b'#') {
                matched += 1;
            }
            if matched == hashes {
                return Some(i + 1 + hashes);
            }
            i += 1 + matched;
            continue;
        }
        i += 1;
    }
    Some(bytes.len())
}

fn scan_char_literal(bytes: &[u8], start: usize) -> Option<usize> {
    let next = *bytes.get(start + 1)?;
    if next == b'\\' {
        let mut i = start + 2;
        while i < bytes.len() && i < start + 10 {
            if bytes[i] == b'\'' {
                return Some(i + 1);
            }
            if bytes[i] == b'\n' {
                return None;
            }
            i += 1;
        }
        None
    } else if next != b'\'' && next != b'\n' && bytes.get(start + 2) == Some(&b'\'') {
        Some(start + 3)
    } else {
        None
    }
}

fn scan_preprocessor(bytes: &[u8], start: usize) -> usize {
    let mut i = skip_spaces(bytes, start + 1);
    while bytes.get(i).is_some_and(|&b| is_ident_continue(b)) {
        i += 1;
    }
    i
}

fn scan_shell_var(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    if bytes.get(i) == Some(&b'{') {
        i += 1;
        while let Some(&b) = bytes.get(i) {
            if b == b'}' {
                return i + 1;
            }
            if b == b'\n' {
                return i;
            }
            i += 1;
        }
        return bytes.len();
    }
    while bytes.get(i).is_some_and(|&b| is_ident_continue(b)) {
        i += 1;
    }
    i
}

fn skip_spaces(bytes: &[u8], mut i: usize) -> usize {
    while bytes.get(i).is_some_and(|&b| b == b' ' || b == b'\t') {
        i += 1;
    }
    i
}

fn next_char_boundary(code: &str, mut i: usize) -> usize {
    i += 1;
    while i < code.len() && !code.is_char_boundary(i) {
        i += 1;
    }
    i
}
