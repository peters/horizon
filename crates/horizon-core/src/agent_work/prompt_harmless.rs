//! Conservative home-side harmlessness classification for waiting agent
//! prompts.
//!
//! Shell arguments are checked against per-command flag allow-lists and
//! positional argument rules rather than deny-lists: any token starting with
//! `@`, any unknown flag, disallowed attached value, short-flag cluster
//! containing a disallowed letter, bare `--`, or disallowed positional returns
//! `false`.

/// Maximum raw command length considered by [`classify_prompt_harmless`].
/// Longer commands are conservatively classified as not harmless.
const MAX_CLASSIFIABLE_COMMAND_BYTES: usize = 4_096;

#[derive(Clone, Copy)]
enum ValueKind {
    /// Any non-empty token that does not start with `-` or `@`.
    NonDash,
    /// Plain relative name or path for runner flag values.
    PlainRelative,
    /// Plain relative name or path with `,` allowed (for `cargo --features`).
    PlainRelativeComma,
    /// Non-empty ASCII digits only (`0..=9`).
    Uint,
}

impl ValueKind {
    fn accepts(self, value: &str) -> bool {
        if value.is_empty() || value.starts_with('-') || value.starts_with('@') {
            return false;
        }
        match self {
            Self::NonDash => true,
            Self::PlainRelative => is_plain_relative_token(value, false),
            Self::PlainRelativeComma => is_plain_relative_token(value, true),
            Self::Uint => value.bytes().all(|b| b.is_ascii_digit()),
        }
    }
}

#[derive(Clone, Copy)]
enum PositionalKind {
    /// Any non-empty token that passed global character rejections and does
    /// not start with `-` or `@` (for read commands).
    ReadArg,
    /// Plain relative name or path (for runner commands).
    PlainRelative,
}

impl PositionalKind {
    fn accepts(self, token: &str) -> bool {
        if token.is_empty() || token.starts_with('-') || token.starts_with('@') {
            return false;
        }
        match self {
            Self::ReadArg => true,
            Self::PlainRelative => is_plain_relative_token(token, false),
        }
    }
}

fn is_plain_relative_token(token: &str, allow_comma: bool) -> bool {
    if token.is_empty()
        || token.starts_with('/')
        || token.starts_with('-')
        || token.starts_with('@')
        || token.starts_with("..")
    {
        return false;
    }
    if token.split('/').any(|segment| segment == "..") {
        return false;
    }
    token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-') || (allow_comma && b == b','))
}

struct ShortValueFlag {
    flag: char,
    kind: ValueKind,
    allow_attached: bool,
}

struct LongValueFlag {
    flag: &'static str,
    kind: ValueKind,
}

struct ArgAllowList {
    short_bool: &'static [char],
    short_value: &'static [ShortValueFlag],
    long_bool: &'static [&'static str],
    long_value: &'static [LongValueFlag],
    exact_flags: &'static [&'static str],
    allow_dash_uint: bool,
    positional: PositionalKind,
}

impl ArgAllowList {
    const fn no_flags() -> Self {
        Self {
            short_bool: &[],
            short_value: &[],
            long_bool: &[],
            long_value: &[],
            exact_flags: &[],
            allow_dash_uint: false,
            positional: PositionalKind::ReadArg,
        }
    }

    fn matches(&self, args: &[&str]) -> bool {
        if args.iter().any(|arg| arg.starts_with('@')) {
            return false;
        }
        let mut idx = 0;
        while idx < args.len() {
            let arg = args[idx];
            if !arg.starts_with('-') {
                if !self.positional.accepts(arg) {
                    return false;
                }
                idx += 1;
                continue;
            }
            if arg == "-" || arg == "--" {
                return false;
            }
            if self.exact_flags.contains(&arg) {
                idx += 1;
                continue;
            }
            if arg.starts_with("--") {
                if !self.match_long_flag(args, &mut idx) {
                    return false;
                }
            } else if !self.match_short_flag(args, &mut idx) {
                return false;
            }
        }
        true
    }

    fn match_long_flag(&self, args: &[&str], idx: &mut usize) -> bool {
        let arg = args[*idx];
        if let Some((name, val)) = arg.split_once('=') {
            let Some(spec) = self.long_value.iter().find(|spec| spec.flag == name) else {
                return false;
            };
            if !spec.kind.accepts(val) {
                return false;
            }
            *idx += 1;
            return true;
        }
        if self.long_bool.contains(&arg) {
            *idx += 1;
            return true;
        }
        if let Some(spec) = self.long_value.iter().find(|spec| spec.flag == arg) {
            let Some(&val) = args.get(*idx + 1) else {
                return false;
            };
            if !spec.kind.accepts(val) {
                return false;
            }
            *idx += 2;
            return true;
        }
        false
    }

    fn match_short_flag(&self, args: &[&str], idx: &mut usize) -> bool {
        let arg = args[*idx];
        let rest = &arg[1..];
        if self.allow_dash_uint && !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            *idx += 1;
            return true;
        }
        let mut chars = rest.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        let tail = chars.as_str();
        if tail.is_empty() {
            if self.short_bool.contains(&first) {
                *idx += 1;
                return true;
            }
            if let Some(spec) = self.short_value.iter().find(|spec| spec.flag == first) {
                let Some(&val) = args.get(*idx + 1) else {
                    return false;
                };
                if !spec.kind.accepts(val) {
                    return false;
                }
                *idx += 2;
                return true;
            }
            return false;
        }
        // Attached value on a value-taking short flag (e.g. `head -n20`, `git log -n5`).
        if let Some(spec) = self.short_value.iter().find(|spec| spec.flag == first) {
            if spec.allow_attached && spec.kind.accepts(tail) {
                *idx += 1;
                return true;
            }
            return false;
        }
        // Short-flag cluster: every character must be an allowed boolean short flag.
        if rest.chars().all(|c| self.short_bool.contains(&c)) {
            *idx += 1;
            return true;
        }
        false
    }
}

const NO_FLAGS: ArgAllowList = ArgAllowList::no_flags();

const LS_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['l', 'a', 'A', 'h', 'R', 't', 'r', 'S', '1', 'd', 'F'],
    ..ArgAllowList::no_flags()
};

const CAT_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['n'],
    ..ArgAllowList::no_flags()
};

const HEAD_TAIL_FLAGS: ArgAllowList = ArgAllowList {
    short_value: &[
        ShortValueFlag {
            flag: 'n',
            kind: ValueKind::Uint,
            allow_attached: true,
        },
        ShortValueFlag {
            flag: 'c',
            kind: ValueKind::Uint,
            allow_attached: true,
        },
    ],
    ..ArgAllowList::no_flags()
};

const WC_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['l', 'w', 'c', 'm'],
    ..ArgAllowList::no_flags()
};

const UNAME_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['a', 'r', 'm', 's'],
    ..ArgAllowList::no_flags()
};

const DIFF_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['u', 'r', 'q', 'N'],
    ..ArgAllowList::no_flags()
};

const TREE_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['a', 'd'],
    short_value: &[ShortValueFlag {
        flag: 'L',
        kind: ValueKind::Uint,
        allow_attached: true,
    }],
    ..ArgAllowList::no_flags()
};

const GREP_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['n', 'i', 'r', 'R', 'l', 'c', 'w', 'v', 'E', 'F', 'H', 'h', 'o'],
    short_value: &[
        ShortValueFlag {
            flag: 'A',
            kind: ValueKind::Uint,
            allow_attached: true,
        },
        ShortValueFlag {
            flag: 'B',
            kind: ValueKind::Uint,
            allow_attached: true,
        },
        ShortValueFlag {
            flag: 'C',
            kind: ValueKind::Uint,
            allow_attached: true,
        },
        ShortValueFlag {
            flag: 'e',
            kind: ValueKind::NonDash,
            allow_attached: false,
        },
    ],
    ..ArgAllowList::no_flags()
};

const RG_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['n', 'i', 'l', 'c', 'w', 'v', 'F', 'S', 'u'],
    short_value: &[
        ShortValueFlag {
            flag: 't',
            kind: ValueKind::NonDash,
            allow_attached: false,
        },
        ShortValueFlag {
            flag: 'A',
            kind: ValueKind::Uint,
            allow_attached: true,
        },
        ShortValueFlag {
            flag: 'B',
            kind: ValueKind::Uint,
            allow_attached: true,
        },
        ShortValueFlag {
            flag: 'C',
            kind: ValueKind::Uint,
            allow_attached: true,
        },
        ShortValueFlag {
            flag: 'e',
            kind: ValueKind::NonDash,
            allow_attached: false,
        },
    ],
    long_bool: &["--hidden", "--no-ignore", "--files", "--count"],
    ..ArgAllowList::no_flags()
};

const FD_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['H', 'I', 'a'],
    short_value: &[
        ShortValueFlag {
            flag: 't',
            kind: ValueKind::NonDash,
            allow_attached: false,
        },
        ShortValueFlag {
            flag: 'e',
            kind: ValueKind::NonDash,
            allow_attached: false,
        },
        ShortValueFlag {
            flag: 'd',
            kind: ValueKind::Uint,
            allow_attached: true,
        },
    ],
    ..ArgAllowList::no_flags()
};

const GIT_SUBCOMMAND_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['p', 's', 'b'],
    short_value: &[ShortValueFlag {
        flag: 'n',
        kind: ValueKind::Uint,
        allow_attached: true,
    }],
    long_bool: &[
        "--stat",
        "--name-only",
        "--name-status",
        "--oneline",
        "--graph",
        "--decorate",
        "--cached",
        "--staged",
        "--no-color",
        "--short",
        "--abbrev-ref",
        "--all",
        "--porcelain",
    ],
    long_value: &[
        LongValueFlag {
            flag: "--since",
            kind: ValueKind::NonDash,
        },
        LongValueFlag {
            flag: "--until",
            kind: ValueKind::NonDash,
        },
        LongValueFlag {
            flag: "--author",
            kind: ValueKind::NonDash,
        },
    ],
    allow_dash_uint: true,
    ..ArgAllowList::no_flags()
};

const CARGO_SUBCOMMAND_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['q', 'v'],
    short_value: &[
        ShortValueFlag {
            flag: 'p',
            kind: ValueKind::PlainRelative,
            allow_attached: false,
        },
        ShortValueFlag {
            flag: 'j',
            kind: ValueKind::Uint,
            allow_attached: true,
        },
    ],
    long_bool: &[
        "--workspace",
        "--all",
        "--all-targets",
        "--all-features",
        "--no-default-features",
        "--lib",
        "--bins",
        "--tests",
        "--examples",
        "--release",
        "--locked",
        "--offline",
        "--frozen",
        "--no-fail-fast",
        "--no-run",
        "--quiet",
        "--verbose",
    ],
    long_value: &[
        LongValueFlag {
            flag: "--package",
            kind: ValueKind::PlainRelative,
        },
        LongValueFlag {
            flag: "--features",
            kind: ValueKind::PlainRelativeComma,
        },
        LongValueFlag {
            flag: "--bin",
            kind: ValueKind::PlainRelative,
        },
        LongValueFlag {
            flag: "--test",
            kind: ValueKind::PlainRelative,
        },
        LongValueFlag {
            flag: "--message-format",
            kind: ValueKind::PlainRelative,
        },
    ],
    positional: PositionalKind::PlainRelative,
    ..ArgAllowList::no_flags()
};

const DOTNET_SUBCOMMAND_FLAGS: ArgAllowList = ArgAllowList {
    short_value: &[
        ShortValueFlag {
            flag: 'c',
            kind: ValueKind::PlainRelative,
            allow_attached: false,
        },
        ShortValueFlag {
            flag: 'v',
            kind: ValueKind::PlainRelative,
            allow_attached: false,
        },
    ],
    long_bool: &["--no-build", "--no-restore"],
    long_value: &[LongValueFlag {
        flag: "--configuration",
        kind: ValueKind::PlainRelative,
    }],
    positional: PositionalKind::PlainRelative,
    ..ArgAllowList::no_flags()
};

const PYTEST_FLAGS: ArgAllowList = ArgAllowList {
    short_bool: &['q', 'v', 'x', 's'],
    short_value: &[ShortValueFlag {
        flag: 'm',
        kind: ValueKind::PlainRelative,
        allow_attached: false,
    }],
    long_bool: &["--lf", "--ff"],
    long_value: &[LongValueFlag {
        flag: "--maxfail",
        kind: ValueKind::Uint,
    }],
    exact_flags: &["-rA"],
    positional: PositionalKind::PlainRelative,
    ..ArgAllowList::no_flags()
};

const GO_BOOL_FLAGS: &[&str] = &["-v", "-race", "-short", "-failfast", "-json"];
const GO_VALUE_FLAGS: &[LongValueFlag] = &[
    LongValueFlag {
        flag: "-run",
        kind: ValueKind::PlainRelative,
    },
    LongValueFlag {
        flag: "-count",
        kind: ValueKind::Uint,
    },
    LongValueFlag {
        flag: "-tags",
        kind: ValueKind::PlainRelative,
    },
    LongValueFlag {
        flag: "-timeout",
        kind: ValueKind::PlainRelative,
    },
];

/// Conservatively classifies whether a waiting tool call only reads, tests, or
/// builds. Runs on the home against the raw, untruncated tool name and input
/// before sanitization. Anything outside the fixed allow-list returns `false`.
#[must_use]
pub fn classify_prompt_harmless(tool: &str, raw_detail: &str) -> bool {
    let tool = tool.trim();
    if tool.is_empty() {
        return false;
    }
    if is_read_only_tool(tool) {
        return true;
    }
    if is_shell_tool(tool) {
        return is_harmless_shell_command(raw_detail);
    }
    false
}

fn is_read_only_tool(tool: &str) -> bool {
    matches!(
        tool,
        "Read"
            | "Grep"
            | "Glob"
            | "LS"
            | "ListDir"
            | "WebSearch"
            | "read_file"
            | "list_dir"
            | "grep_files"
            | "find_files"
            | "search_files"
            | "web_search"
    )
}

pub(super) fn is_shell_tool(tool: &str) -> bool {
    matches!(
        tool,
        "Bash" | "bash" | "shell" | "shell_command" | "exec_command" | "local_shell"
    )
}

fn is_harmless_shell_command(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CLASSIFIABLE_COMMAND_BYTES {
        return false;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || (c.is_whitespace() && c != ' '))
    {
        return false;
    }
    // Reject shell chaining, redirection, quoting, backslash escapes, expansion,
    // globs (which can expand a file name into a flag such as `-x`), braces,
    // tilde, comments, history expansion, and subshells so whitespace tokens
    // are the exact argv passed to the program.
    if trimmed.contains([
        ';', '&', '|', '>', '<', '`', '\'', '"', '\\', '$', '*', '?', '[', '{', '~', '#', '!', '(', ')',
    ]) {
        return false;
    }

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if tokens.iter().any(|token| token.starts_with('@')) {
        return false;
    }
    let Some((&first, rest)) = tokens.split_first() else {
        return false;
    };

    match first {
        "ls" => LS_FLAGS.matches(rest),
        "cat" => CAT_FLAGS.matches(rest),
        "head" | "tail" => HEAD_TAIL_FLAGS.matches(rest),
        "wc" => WC_FLAGS.matches(rest),
        "stat" | "file" | "pwd" | "which" | "whoami" | "echo" => NO_FLAGS.matches(rest),
        "uname" => UNAME_FLAGS.matches(rest),
        "diff" => DIFF_FLAGS.matches(rest),
        "tree" => TREE_FLAGS.matches(rest),
        "grep" => GREP_FLAGS.matches(rest),
        "rg" => RG_FLAGS.matches(rest),
        "fd" => FD_FLAGS.matches(rest),
        "date" => rest.iter().all(|arg| arg.starts_with('+')),
        "git" => is_harmless_git_command(rest),
        "cargo" => is_harmless_cargo_command(rest),
        "npm" | "pnpm" | "yarn" => is_harmless_js_package_command(rest),
        "go" => is_harmless_go_command(rest),
        "dotnet" => is_harmless_dotnet_command(rest),
        "make" => matches!(rest, ["test" | "check"]),
        "pytest" => PYTEST_FLAGS.matches(rest),
        "rustc" | "node" | "python" | "python3" => rest == ["--version"],
        _ => false,
    }
}

fn is_harmless_git_command(args: &[&str]) -> bool {
    if args == ["--version"] {
        return true;
    }
    let Some((&sub, rest)) = args.split_first() else {
        return false;
    };
    matches!(
        sub,
        "status" | "diff" | "log" | "show" | "rev-parse" | "describe" | "shortlog"
    ) && GIT_SUBCOMMAND_FLAGS.matches(rest)
}

fn is_harmless_cargo_command(args: &[&str]) -> bool {
    if args == ["--version"] {
        return true;
    }
    let Some((&sub, rest)) = args.split_first() else {
        return false;
    };
    match sub {
        "test" | "build" | "check" | "clippy" | "doc" | "metadata" | "tree" => CARGO_SUBCOMMAND_FLAGS.matches(rest),
        "nextest" => {
            matches!(rest.first().copied(), Some("run" | "list")) && CARGO_SUBCOMMAND_FLAGS.matches(&rest[1..])
        }
        "fmt" => rest.contains(&"--check") && rest.iter().all(|&arg| matches!(arg, "--check" | "--all")),
        _ => false,
    }
}

fn is_harmless_js_package_command(args: &[&str]) -> bool {
    matches!(
        args,
        ["test"] | ["run", "test" | "build" | "lint" | "check" | "typecheck"]
    )
}

fn is_harmless_go_command(args: &[&str]) -> bool {
    if args == ["version"] {
        return true;
    }
    let Some((&sub, rest)) = args.split_first() else {
        return false;
    };
    if !matches!(sub, "test" | "vet" | "build") {
        return false;
    }
    let mut idx = 0;
    while idx < rest.len() {
        let arg = rest[idx];
        if !arg.starts_with('-') {
            if !PositionalKind::PlainRelative.accepts(arg) {
                return false;
            }
            idx += 1;
            continue;
        }
        if arg == "-" || arg == "--" {
            return false;
        }
        if let Some((name, val)) = arg.split_once('=') {
            let Some(spec) = GO_VALUE_FLAGS.iter().find(|spec| spec.flag == name) else {
                return false;
            };
            if !spec.kind.accepts(val) {
                return false;
            }
            idx += 1;
        } else if GO_BOOL_FLAGS.contains(&arg) {
            idx += 1;
        } else if let Some(spec) = GO_VALUE_FLAGS.iter().find(|spec| spec.flag == arg) {
            let Some(&val) = rest.get(idx + 1) else {
                return false;
            };
            if !spec.kind.accepts(val) {
                return false;
            }
            idx += 2;
        } else {
            return false;
        }
    }
    true
}

fn is_harmless_dotnet_command(args: &[&str]) -> bool {
    if args == ["--version"] {
        return true;
    }
    let Some((&sub, rest)) = args.split_first() else {
        return false;
    };
    matches!(sub, "test" | "build") && DOTNET_SUBCOMMAND_FLAGS.matches(rest)
}

#[cfg(test)]
mod tests {
    use super::classify_prompt_harmless;

    const ACCEPTED_SHELL_COMMANDS: &[&str] = &[
        // ls
        "ls",
        "ls -la crates/",
        "ls -A -h -R -t -r -S -1 -d -F src",
        // cat
        "cat README.md",
        "cat /etc/hostname",
        "cat -n Cargo.toml",
        "cat -n a.rs b.rs",
        // head / tail
        "head -n 20 README.md",
        "head -n20 README.md",
        "tail -c 100 Cargo.toml",
        "tail -c100 Cargo.toml",
        // wc
        "wc README.md",
        "wc -l Cargo.toml",
        "wc -lwcm README.md",
        // stat / file / pwd / which / whoami / echo / uname
        "stat Cargo.toml",
        "file Cargo.toml",
        "pwd",
        "which cargo",
        "whoami",
        "echo hello world",
        "uname",
        "uname -a",
        "uname -s -r -m",
        "uname -sr",
        // diff
        "diff a.txt b.txt",
        "diff -u a.txt b.txt",
        "diff -urN dir_a dir_b",
        "diff -q a.txt b.txt",
        // tree
        "tree",
        "tree -a -d src",
        "tree -L 2 crates",
        "tree -ad -L3",
        // grep
        "grep TODO src/lib.rs",
        "grep -rn -i -w TODO src",
        "grep -E -A 2 -B 1 -C 3 -e foo src",
        "grep -F -H -h -o -l -c -v -A2 bar file.rs",
        // rg
        "rg pattern src/",
        "rg -n TODO crates/horizon-core/src",
        "rg -n -i -S -w -v -F TODO src",
        "rg -uu --hidden --no-ignore -t rust -A 2 -B 1 -C 2 -e foo src",
        "rg -uuu --files",
        "rg --count TODO src",
        // fd
        "fd",
        "fd -H -I -t f -e rs -d 3 -a",
        "fd -HI -d2 main src",
        // date
        "date",
        "date +%Y-%m-%d",
        "date +%H:%M:%S +%Z",
        // git
        "git status",
        "git status -sb",
        "git status --porcelain",
        "git diff --stat",
        "git diff --cached --name-only",
        "git diff --staged --name-status",
        "git log -n 5 --oneline",
        "git log -10 --graph --decorate --no-color",
        "git log --since=2026-01-01 --until=2026-12-31 --author=alice --short",
        "git show -p HEAD",
        "git rev-parse --abbrev-ref HEAD",
        "git describe --all",
        "git shortlog -s",
        "git --version",
        // cargo
        "cargo test -p horizon-core",
        "cargo test -p horizon-core --features a,b",
        "cargo test --package horizon-core --lib --no-fail-fast --locked",
        "cargo nextest run -p horizon-sync-protocol --no-run",
        "cargo nextest list --workspace --all-targets",
        "cargo build --workspace --release -j 4 --offline",
        "cargo check --all-targets --bins --bin horizon --tests --test foo --examples",
        "cargo clippy --all-targets --message-format short -q",
        "cargo doc --no-default-features --features trace-profiling --frozen -v",
        "cargo tree --all-features --quiet",
        "cargo metadata --verbose",
        "cargo fmt --check",
        "cargo fmt --all --check",
        "cargo --version",
        // npm / pnpm / yarn
        "npm test",
        "npm run build",
        "npm run check",
        "pnpm test",
        "pnpm run lint",
        "yarn test",
        "yarn run typecheck",
        "yarn run test",
        // go
        "go test ./...",
        "go test ./... -run TestSync -count 1",
        "go test -v -race -count 1 -run TestFoo -short -failfast -json ./...",
        "go test -count=2 -timeout=30s -tags=integration ./pkg/...",
        "go vet ./...",
        "go build ./...",
        "go version",
        // dotnet
        "dotnet test",
        "dotnet build src/App/App.csproj -c Release",
        "dotnet build -c Release --no-restore",
        "dotnet test --configuration Debug --no-build -v minimal",
        "dotnet --version",
        // make
        "make test",
        "make check",
        // pytest
        "pytest",
        "pytest tests/unit",
        "pytest tests/test_sync.py -q",
        "pytest -q -v -x -s tests/unit",
        "pytest -qv --lf --ff -rA",
        "pytest -m slow --maxfail=3 tests/",
        // version queries
        "rustc --version",
        "node --version",
        "python --version",
        "python3 --version",
    ];

    const REJECTED_TOOLS: &[&str] = &[
        "Edit",
        "Write",
        "MultiEdit",
        "NotebookEdit",
        "WebFetch",
        "AskUserQuestion",
        "request_user_input",
        "apply_patch",
        "mcp__github__create_issue",
        "",
    ];

    const REJECTED_SHELL_COMMANDS: &[&str] = &[
        // Empty, control, chaining, redirection, expansion, quoting, globs, tilde, subshells
        "",
        "   ",
        "cargo test; rm -rf x",
        "cargo test && rm -rf x",
        "cargo test || rm -rf x",
        "cargo test | tee out.txt",
        "cat x > y",
        "cat x >> y",
        "cat < /etc/passwd",
        "echo $(whoami)",
        "echo `whoami`",
        "ls\nrm -rf /",
        "ls\u{00a0}-la",
        "FOO=bar cargo test",
        "git diff '--output=/home/u/.bashrc'",
        "fd . \"-x\" rm",
        "rg '--pre=./run.sh' pattern",
        "go test \"-exec\" ./run.sh ./...",
        "cargo test \"--config=build.rustc-wrapper=./x\"",
        "pytest '-p' evil",
        r"rg \--pre=./run.sh pattern",
        "echo $HOME",
        "ls *",
        "fd . ?",
        "cat [a]",
        "echo {a,b}",
        "git diff --stat HEAD~1",
        "ls #comment",
        "echo !foo",
        "(ls)",
        // Mutating / unknown commands
        "git push",
        "git push origin main",
        "git commit -m test",
        "git checkout main",
        "cargo fmt",
        "cargo fmt --all",
        "cargo run",
        "npm install evil",
        "npm run deploy",
        "rm -rf target",
        "find . -exec rm {} +",
        "sed -i 's/a/b/' file",
        "curl https://example.com",
        // Round 1 & round 2 review findings: rg, fd, tree, date, git, cargo, npm, go, pytest, make
        "fd . -x rm",
        "fd -Hx rm",
        "fd pattern --exec-batch rm",
        "fd -l",
        "fd --exec rm",
        "rg --pre ./run.sh pattern",
        "rg --pre=./run.sh pattern",
        "rg --hostname-bin=./run.sh --hyperlink-format=default TODO src",
        "rg --hostname-bin ./run.sh TODO src",
        "rg -f patterns.txt src",
        "rg -g foo src",
        "rg --ignore-file x src",
        "rg --config x src",
        "tree -o out.txt",
        "tree -oout.txt",
        "tree -ao out.txt",
        "date -s 2020-01-01",
        "date 01010000",
        "date -u",
        "go test -exec ./run.sh ./...",
        "go test --exec=./run.sh ./...",
        "go vet -vettool=./tool ./...",
        "go build -toolexec ./run.sh",
        "go build -o out ./...",
        "go test -coverprofile=/home/u/.profile ./...",
        "go test --coverprofile=/home/u/.profile ./...",
        "go test -cpuprofile=cpu.out ./...",
        "go test -memprofile=mem.out ./...",
        "go test -blockprofile=b.out ./...",
        "go test -mutexprofile=m.out ./...",
        "go test -trace=t.out ./...",
        "go test -outputdir=/tmp ./...",
        "go version -m bin",
        "git diff --output=leak.patch",
        "git diff --ext-diff",
        "git diff --textconv",
        "git diff --no-index a b",
        "git show --ext-diff HEAD",
        "git log -o out.txt",
        "git log --output=out.txt",
        "git -c core.pager=sh log",
        "git -C /tmp status",
        "git --git-dir=/tmp status",
        "git --work-tree=/tmp status",
        "git --exec-path=/tmp status",
        "git --version --build-options",
        "cargo build --config build.rustc-wrapper=./run.sh",
        "cargo test --config=x.toml",
        "cargo clippy --fix",
        "cargo doc --open",
        "cargo build --target-dir /tmp",
        "cargo test --manifest-path /tmp/Cargo.toml",
        "cargo test -Z unstable-options",
        "cargo +nightly test",
        "cargo test -- --nocapture",
        "cargo nextest run -- --nocapture",
        "cargo clippy --all-targets -- -D warnings",
        "cargo fmt --all -- --check",
        "cargo --version -v",
        "npm test --script-shell=/tmp/run.sh",
        "npm run build --userconfig=evil.npmrc",
        "npm test -- --watch",
        "pnpm test -v",
        "yarn run test --cwd /tmp",
        "pytest -p evil_plugin",
        "pytest -pevil_plugin",
        "pytest -cevil.ini",
        "pytest -o addopts=--capture=no",
        "pytest --junitxml=out.xml",
        "pytest --basetemp=/home/u/project",
        "pytest --resultlog=out.log",
        "pytest --report-log=out.log",
        "pytest --cov-report=xml:/path",
        "pytest --rootdir=/tmp",
        "pytest -k foo",
        "make test -f evil.mk",
        "make test SHELL=/tmp/evil",
        "make test -j 4",
        "make test deploy",
        "make check FOO=bar",
        "dotnet test -o /tmp/out",
        "dotnet build --output /tmp/out",
        "dotnet build /p:PreBuildEvent=evil",
        "dotnet --version --info",
        "python3 --version -c print(1)",
        "node --version -e 1",
        "rustc --version --crate-type bin",
        // Unknown flags, bad cluster letters, disallowed attached values, missing/negative values, bare `--`
        "ls --color=always",
        "ls -laZ",
        "ls --",
        "cat -A README.md",
        "cat -",
        "head -n -5 README.md",
        "head -n foo README.md",
        "head -n",
        "tail -f app.log",
        "tail -cabc file",
        "wc --files0-from=list.txt",
        "wc -lZ file",
        "stat -c format file",
        "file -f list",
        "pwd -P",
        "which -a cargo",
        "whoami --help",
        "echo -n hi",
        "uname -v",
        "diff --to-file=x a b",
        "diff -urZ a b",
        "tree -L -1",
        "tree -L abc",
        "grep -f patterns.txt src",
        "grep --include=foo src",
        "grep -efoo src",
        "grep -e -foo src",
        "grep -rnZ foo src",
        "rg -niZ foo src",
        "rg -- foo src",
        "fd -t",
        "fd -d -1",
        "git status -sbo",
        "git status --porcelain=v2",
        "git log -n -5",
        "git log --since=-1day",
        "git log --",
        "cargo test -p",
        "cargo test -j -1",
        "go test -- -v",
        "go test -count -1 ./...",
        "go test -run -foo ./...",
        "dotnet test -c",
        "pytest -qvp evil",
        "pytest --maxfail=-1",
        "pytest -- tests/unit",
        // Round 3 review findings: MSBuild /switch, @response files, runner positional & value constraints
        "dotnet build /bl:/home/u/.ssh/authorized_keys",
        "dotnet build /pp:/home/u/.profile",
        "dotnet build /logger:/tmp/x.dll",
        "dotnet build /distributedlogger:/tmp/x.dll",
        "dotnet build /t:Clean",
        "dotnet build @/tmp/args.rsp",
        "dotnet build @a.rsp",
        r"dotnet build ..\x",
        "pytest @/tmp/a.txt",
        "pytest @args.txt",
        "pytest tests/test_sync.py::test_one",
        "pytest /abs/test.py",
        "pytest ../other/test.py",
        "cat @x",
        "rg -e @pattern src",
        "git status @",
        "go test /abs/pkg",
        "go test ../other",
        "go test @args",
        "go test -args ./run.sh",
        "cargo test ../other",
        "cargo test /abs/path",
        "cargo test foo/../bar",
        "cargo test @args.txt",
        "cargo test -p ../other",
        "cargo test -p a,b",
        "cargo test --features ../other",
        "make test V=1",
        "npm test extra",
        "npm run build extra",
    ];

    #[test]
    fn classifier_accepts_read_only_tools_and_safe_commands() {
        for tool in ["Read", "Grep", "Glob", "LS", "WebSearch", "read_file", "web_search"] {
            assert!(
                classify_prompt_harmless(tool, "/repo/src/lib.rs"),
                "expected {tool} harmless"
            );
        }
        for cmd in ACCEPTED_SHELL_COMMANDS {
            assert!(classify_prompt_harmless("Bash", cmd), "expected Bash `{cmd}` harmless");
            assert!(
                classify_prompt_harmless("shell", cmd),
                "expected shell `{cmd}` harmless"
            );
        }
    }

    #[test]
    fn classifier_rejects_mutating_chained_redirected_and_unknown_actions() {
        for tool in REJECTED_TOOLS {
            assert!(
                !classify_prompt_harmless(tool, "anything"),
                "expected {tool} not harmless"
            );
        }
        for cmd in REJECTED_SHELL_COMMANDS {
            assert!(
                !classify_prompt_harmless("Bash", cmd),
                "expected Bash `{cmd}` NOT harmless"
            );
        }
    }
}
