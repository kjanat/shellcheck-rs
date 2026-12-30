# rshellcheck-core

[![rshellcheck-core on crates.io](https://img.shields.io/crates/v/rshellcheck-core?label=rshellcheck-core&logo=rust&labelColor=B7410E&color=black)](https://crates.io/crates/rshellcheck-core)
[![rshellcheck-core on docs.rs](https://img.shields.io/docsrs/rshellcheck-core?logo=docsdotrs&label=docs.rs)](https://docs.rs/rshellcheck-core)
[![Conformance](https://github.com/kjanat/shellcheck-rs/actions/workflows/conformance.yml/badge.svg)](https://github.com/kjanat/shellcheck-rs/actions/workflows/conformance.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue)](https://github.com/kjanat/shellcheck-rs/blob/master/LICENSE)

The parser and analyzer of [rshellcheck](https://crates.io/crates/rshellcheck), a
Rust port of [ShellCheck](https://www.shellcheck.net). Give it a shell script and
it returns ShellCheck's diagnostics, with positions and suggested fixes, as Rust
values.

The port follows ShellCheck at upstream commit
[koalaman/shellcheck@<tt>5e068a5</tt>](https://github.com/koalaman/shellcheck/commit/5e068a5700cfc7e21db525029ec393626d36fbd4),
the ShellCheck v0.12.0 release.
It reports the same codes, messages, positions and order as that build of
ShellCheck. A differential harness in the repository compares the two in CI.
[PARITY-NOTES.md](https://github.com/kjanat/shellcheck-rs/blob/master/PARITY-NOTES.md)
lists the sanctioned differences.

## Usage

```sh
cargo add rshellcheck-core
```

```rust
use rshellcheck_core::{CheckSpec, check_script};

let spec = CheckSpec {
    filename: "deploy.sh".to_string(),
    script: "#!/bin/sh\nrm -rf $dir/*\n".to_string(),
    ..CheckSpec::default()
};
let result = check_script(&spec);

for c in &result.comments {
    println!(
        "{}:{}:{}: SC{} {}",
        c.start.file, c.start.line, c.start.column, c.comment.code, c.comment.message
    );
}
assert!(result.comments.iter().any(|c| c.comment.code == 2115));
```

`CheckSpec` holds the options of the `shellcheck` command line: excluded and
included codes, the minimum severity, optional checks, the shell, and whether to
run the dataflow analysis. `CheckSpec::default()` is ShellCheck's empty spec.

The crate reads no files. `check_script` treats every `source` as unreadable and
reports SC1091 for it. To follow sourced files, implement the `System` trait and
call `check_script_with`. One check reads each file once. `check_script_as` checks
a script as one of the 16 shells in `Dialect`: the five ShellCheck supports (sh,
bash, dash, ksh and BusyBox sh) and 11 more, each checked with the rules of its
closest upstream shell.

The parser and the dataflow analysis keep their recursion on the heap, so a
script nested thousands of levels deep needs no large thread stack. The crate
runs in WebAssembly as well.

### Syntax errors

ShellCheck describes one syntax error in up to six SC1xxx comments.
`ParsedScript::syntax_error` returns the same failure as one value: what is wrong,
the bytes to blame, where the parser stopped, the constructs that were open, and
whether the shell stops there too.

```rust
use rshellcheck_core::syntax_error::ErrorKind;
use rshellcheck_core::{CheckSpec, ParsedScript};

let spec = CheckSpec {
    script: "echo start\necho \"Publishing\n".to_string(),
    ..CheckSpec::default()
};
let parsed = ParsedScript::parse(&spec);
let error = parsed.syntax_error().unwrap();

assert_eq!(error.kind, ErrorKind::Unclosed { opening: "\"", closing: "\"" });
assert_eq!(error.byte_range, 16..17);
assert_eq!(error.stopped_at, spec.script.len());
assert!(error.stops_the_shell);

let result = parsed.check();
assert!(result.comments.iter().any(|c| c.comment.code == 1073));
```

`check` uses the tree of that parse, so the script is parsed once. `output` gives
the tree, the parse notes and the token positions before the checks run. A caller
that needs no checks uses `parser::parse_script_detailed`.

## Versions

Versions follow semver from 1.0.0. A patch release fixes the port, a minor
release moves the upstream commit or adds diagnostics, and a major release
breaks the API or the command line. `rshellcheck-core` and `rshellcheck` are
released together with the same version.

The minimum supported Rust version is 1.99.

## License

GPL-3.0-or-later, the license of ShellCheck.
