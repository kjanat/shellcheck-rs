# rshellcheck

## [Unreleased]

## [3.1.0] - 2026-12-30

### Changed

- SC2153 looks for a typo in a name instead of counting the letters that differ. It now
  reports `$VERSOIN` where the script sets `VERSION`, and no longer takes
  `$GIT_AUTHOR_NAME` for a misspelling of `GIT_AUTHOR_DATE`.
- `rshellcheck_core::checks` no longer exports single checks and parts of them, such as
  `check_unchecked_cd_pushd_popd` and `arrays_by_order`. They only serve the comparison with ShellCheck
  and are now in `checks::conformance`, behind the feature `conformance`, which is off by default.

### Fixed

- A test with a quoted closing bracket, such as `[ "$a" = b "]"`, is no longer refused.
  `[` is a command, and the shell removes the quotes before it runs one.
- A test with a plain `]` before the last word, such as `[ "$a" = ] ]`, is no longer refused.
  Only the last word closes the test.

## [3.0.0] - 2026-12-29

### Added

- `rshellcheck_core::parser::parse_script_as` takes the dialect that `--shell`
  names, also one that ShellCheck lacks. `DetailedParse::dialect` is the dialect
  the script was read as.
- `rshellcheck_core::parser::parse_script_ignoring_disables` parses a script as
  `parse_script_as` does, but as if no directive disabled a code. So it also returns
  the syntax error that a `disable=` hides.
- SC9003 also reports `coproc f() { a; }`: in bash a coprocess can't define a function.
- SC9004, an error for an assignment to something that is no variable, as in `$((n % 2 = 0))`.
- SC9005, an error for text behind a name that no shell can expand, as in `${a b}` and `${a!}`.
- SC9006, a warning for an index in an index next to a `$` expansion, as in `$((a[b[0]] + $i))`. Bash 5.2 to
  5.3.2 stops there, and at `[[ a[b[0]] -gt 1 ]]`. Write `a[$((b[0]))]`, which the
  shell reads before the rest.
- `DetailedParse::here_documents` has the place of the word and the text of each here document.
- `rshellcheck_core::cfg::build_graph_as` and `cfg_analysis::analyze_control_flow_as` take the dialect
  of the script. The functions without `_as` always read the variable names of bash.
- Each `@rshellcheck/rshellcheck-<os>-<cpu>` package exports its executable, so
  `import.meta.resolve('@rshellcheck/rshellcheck-linux-x64')` finds it.

### Changed

- `rshellcheck_core::cfg_analysis::VariableValue::literal_value` is an
  `Option<LiteralText>`, a length and a hash, and no longer an `Option<String>`.
  Code that names the old type must change. The value is still `None` in every
  state that a caller gets.
- `rshellcheck_core::parser::parse_config` reads an rc file, with the same code as the directives in
  a script. In the crate `rshellcheck`, `rc::Config`, `rc::merge_into` and `rc::parse_contents` are
  gone. `RcDirectives` is in `ParseSpec::rc`, `CheckSpec::rc` takes the place of
  `rc_annotations`, `rc_notes` and `rc_problems`, and `RcParseNote` and `RcParseProblem` are gone:
  its notes are of the type `ParseNote`.
- `read_disable_list`, `unknown_disable_value_message`, `shell_for_executable` and
  `SUPPORTED_SHELL_DIALECTS` of `rshellcheck-core` are no longer public.
- The modules `analytics`, `analyzer_lib`, `ast_lib`, `data`, `dialect_policy` and `checks::shell_support`
  of `rshellcheck-core` are gone, and `analytics::analyze` is `checks::registry::analyze`.
  What they held is now in `shells` (what each shell can do), `script` (the text and its tree),
  `facts` (what is true about a script), `checks` and `report`. For example,
  `analyzer_lib::Parameters` is `facts::context::Parameters`, `ast_lib::get_literal_string` is
  `script::literals::get_literal_string` and `dialect_policy::Policy` is
  `report::codes_per_shell::Policy`, whose `keeps` is now `includes`.
- `Dialect::has(Feature::DoubleBrackets)` takes the place of `Dialect::has_double_brackets()` and the
  other functions like it. `Feature` in `shells::feature` names everything that shells
  differ in, and `Dialect::support` says since or until which version a shell has it.
- `CFGParameters::cf_pipefail` is gone, since nothing read it.
- `CFGParameters::cf_last_commands` takes the place of `cf_lastpipe`, and
  `Parameters::last_commands` that of `Parameters::has_lastpipe`. They know for each pipeline
  where its last command runs.
- The Go installer says to try again later when the binaries of a new version are
  not there yet. `go install` can find a version before its release is built.
- The Go modules are `github.com/kjanat/shellcheck-rs/go/v3` and
  `github.com/kjanat/shellcheck-rs/bindings/wasm/go/v3`. Change `/v2` to `/v3` in each
  import and `go install`. The old paths stay at 2.1.0.
- `binaryPath()` of `@kjanat/rshellcheck` returns a `URL` in place of a file path. Pass it
  to `fileURLToPath` for `spawnSync`. It resolves the platform package like an import:
  through `node_modules`, or in a browser through an import map. Outside Node.js it needs
  the `platform` and `arch` arguments.
- `@kjanat/rshellcheck` needs Node.js 22.18 or later in the 22 line, or 24.2 and later.

### Fixed

- A variable has a value behind `command read x`, `command export x=5`, `export "x=$y"`, `read "x[1]"` and
  their like, so SC2154 no longer reports it and SC2086 knows that it changed. In
  `read -r -d x y`, only `y` gets one. `export 'x'` uses `x`, so SC2034 no longer reports it.
- SC2324 also reports `x+=1` behind `declare`, `local` and `typeset`.
- SC3040 no longer reports `set -o emacs` and `set -o vi` in yash. Yash and ksh take the start of an
  option for the whole name, as in `set -o errex`, and refuse `set -o er` in yash, which fits two.
- SC3053 to SC3060 no longer report a line of its own in the text of `${a:-..}`. SC3054 also reports an
  index with a line break in it.
- A function without a name in zsh, such as `() { local x=(1 2); }`, has arguments and local variables
  of its own.
- SC9002 is silent where `((0))` or `[[ .. ]]` can end the script between two `trap` commands
  with `set -e`.
- A word in a test can end with a bracket, as in `[[ a[b[0]] -gt 1 ]]` and `[[ $x = *\] ]]`. These gave a
  syntax error.
- The `#!` line of a sourced file no longer sets options, such as `-e`, for the script that sources it.
- The `rshellcheck` API documentation builds on docs.rs again. Rustdoc read
  `<file>` in an example of terminal output as an unclosed HTML tag.
- A wrong `[ .. ]` test, such as `[ $a eq 0 ]`, `[ -f x]` or `[ a ] b`, no longer hides
  everything below it. The test keeps its errors, and the rest of the file is checked.
- SC1007 no longer reports the space in `a= b=1` or `a= 2>/dev/null`, where nothing behind it
  can be the value of `a`. It still reports `a= value`.
- A directive such as `# shellcheck disable=SC2086` with no command behind it no longer
  ends the parse. That goes for one before `fi`, `}`, `done`, `do`, a `case` branch or the
  body of a function, for one after a command, `;`, `&&` or `|`, and for one at the end of the
  script. It still gets SC1123, SC1124 or SC1126, and the rest of the script is checked.
  ShellCheck stops there. In an expression such as `((1 + 2 # shellcheck ..`, the shell
  reads no comment, and the directive is still an error.
- SC2128 no longer reports `$FUNCNAME` and `$BASH_SOURCE`. The first element is the function or
  the file that runs now.
- An array that is local to a function, or made in a subshell, is no array in the rest of the
  script. So SC2128, SC2178 and SC2179 no longer report another variable with that name, and
  SC2128 reports `$a` after `a=(1 2); f() { local a; }`.
- A check reads each sourced file once, also when the parser reads the script again or the
  script sources the file twice. So `. /dev/stdin` and a named pipe work with `-x` in each of
  these cases. The check could wait for ever, or give a false SC2154.
- The output shows the line of a finding in a pipe, as in `rshellcheck /dev/stdin` and
  `rshellcheck <(echo 'echo $1')`. The line was empty, or the check waited for ever.
- A sourced file with an array index that is no expression, such as `a[(]=1`, gets SC1094
  at the `source` command, as in ShellCheck. The errors in that file were reported instead.
  A file with a directive in an expression gets SC1094 too.
- With `-x`, a `return` in a sourced file no longer makes the rest of the script unreachable
  (SC2317, SC2329).
- SC1083 no longer reports the braces of a Git revision, such as `HEAD^{tree}` and `stash@{0}`.
- `coproc` with a backslash and a line break in it, such as `co\` and `proc { a; }`, is
  valid in a bash script. The parser refused it, as ShellCheck does.
- In a script for `sh` or `dash`, `sel\` and `ect a b`, and `function\` and ` () { a; }`,
  are valid. Dash has neither keyword. The parser refused them.
- `f() if a; then for i in 1; { b; }; fi` is a syntax error in a script for `sh`, `dash` or busybox,
  as in ShellCheck. The parser found such a loop only where it was the whole body.
- In an init script of OpenWrt (`#!/bin/sh /etc/rc.common`), SC2034 no longer reports `START`,
  `STOP`, `USE_PROCD` and the other variables that `rc.common` reads, and SC2154 no longer reports
  `initscript` and `action`, which it sets.
- A script that does not parse gets the error of what the shell reads. The parser read such
  a script a second time, as ShellCheck does, and gave the errors of that. So
  `if true; th\` and `en echo ok` gave "Expected 'then'" instead of "Couldn't find 'fi'",
  and `[[ $1 == ]]b` blamed the `==` instead of the end, where the `]]` is missing.
- `$((1 ? (2 + 3) = 4 : 5))` gets SC9004, and no errors about a subshell. `$((x$n = 2))` in every
  shell, `$(($n[0] = 2))` and `$((c ? a = 1 : 2))` in ksh are read as expressions.
- A test with a dash of a word processor, as in `[ "$1" –eq 1 ]`, gets SC1100 at the dash. It got
  "Expected test to end here". `[ – = "$x" ]` compares a text, and has no error.
- `[ -é "$x" ]` and `[ "$x" -éq 1 ]` get SC2058 and SC2057 for an unknown operator, and no longer a
  parse error.
- A dash such as `–` in the index of an assignment, as in `a[x – 1]=2`, no longer gets
  SC1100. The array can be associative, and then the index is any text.
- `coproc (ls)`, `coproc NAME (ls)` and `coproc NAME ((x))` no longer end the parse in bash.
  ShellCheck takes the word before the parenthesis for the name of a function.
- SC2164 is silent for a function that ends in `a=($(cd dir))`, `a[0]=$(cd dir)`,
  `x=${y:-$(cd dir)}` or `x=$(cd dir) y=<(cmd)`. The function returns the failure of the `cd`.
- No line ends a here document whose word holds a byte that is not UTF-8, such as
  `<<$'\xff�'`. A line of two U+FFFD characters did. `<<$'\uFFFD'` ends at the
  line with that character, and was read as unterminated.
- Thousands of here documents with a partly quoted word on one line no longer take
  seconds to read.
- The body of a here document in an array index is analysed, as in `a[$(cat <<E` with
  the line `$key` below it, and so is one in the body of another here document. The
  body was dropped, so `key` got SC2034 ("appears unused") and a variable without a
  value got no SC2154. ShellCheck drops it too, but not in a sourced file.
- `cmd &>(cat)` is a syntax error, as in bash and ShellCheck. The parser read it
  as `cmd &` and `>(cat)` and reported nothing.
- `echo ${ a | then b; }` gets no SC9003. Bash 5.2 reads `${ ..; }` as the text
  of an expansion up to the first `}` that is not quoted and is not part of
  another expansion, and `bash -n` accepts it. A `$(..)` in that text is still
  checked, and so is what follows that `}` in a plain word. In double quotes,
  arithmetic, another `${..}`, an array index, a quoted argument of `let` and a
  group of a regular expression or an extended glob, bash reads the rest as text
  too, and `echo $(( ${ { a; } | then b; } ))` gets no SC9003.
- SC9003 stays silent for more scripts that bash accepts. A no-break space, a carriage
  return and a backtick end no word in bash, so `: | !<NBSP>then` and ``[[ -y`b` ]]``
  get none. Neither do `cat <(( a | then b ))`, where bash reads arithmetic,
  `!(a | then)`, `let " ${ { a; } | then b; }"`, a `coproc for i` with its `in` on the
  next line, and an array index below a comment that ends in a backslash.
- A script with thousands of array indexes with an operator in them, such as
  `a[ | then ]`, takes less time.
- `[[ $a == ]]x ]]` and `[[ -foo == $a ]]` are valid in bash. Only the whole word `]]`
  ends the test, and `-foo` is no operator. ShellCheck and the parser refused both,
  and `[[ -y == ]]x ]]` got SC9003 too.
- `#!/usr/bin/env -S 'bash` and `#!/usr/bin/env -S '' bash` get SC1008, as in
  ShellCheck. `env` starts no shell for a text with an open quote or an empty
  first word. Such a line got no warning.
- `#!/usr/bin/env -S -u X bash` gets no SC1008: the `X` belongs to `-u`. ShellCheck gives
  one. `#!/usr/bin/env -S ${PROG} "` gets it, as in ShellCheck: `env` refuses the open quote.
- `curl http://h/a&été` gets SC1132, as in ShellCheck. The `&` ends the command
  before a letter outside ASCII that has a case too.
- `echo 'l'été est lé'` gets SC1011, and `"foo`, a line feed and `bar"été` get
  SC1078 and SC1079, as in ShellCheck. A quote that ends before a letter outside
  ASCII that has a case is suspect too. `"It costs $"é` gets SC1135.
- `\été` gets no SC1001. The backslash turns off an alias, as in `\ls`.
- `é() { echo hi; }` and `function é { echo hi; }` parse, as in bash and
  ShellCheck. A letter outside ASCII that has a case is part of the name of a
  function. The parser stopped at it with SC1036 or SC1083.
- In a script for ksh, zsh or yash such a letter is part of the name of a
  variable, as in these shells: `é=1; echo "${é}"` gets no SC2276, and
  `for é in a b` parses. ShellCheck gives SC2296 for the `${é}`, and the port
  gives nothing. Every check takes the whole name: `for aé in 1; do echo "${aé}"; done`
  gets no SC2154 for an `a`, and an unused `aé=1` gets SC2034. In other shells
  `é=1` is a command and still gets SC2276.
- `'Zा'a` gets no SC1011, as in ShellCheck. The vowel sign at the end of the
  string is no letter.
- The body of a here document inside backticks is analysed, as in
  ``x=`cat <<EOF`` with the line `$KEY` below it. The body was dropped, so `KEY`
  got SC2034 ("appears unused") and a variable without a value got no SC2154.
- SC1118 to SC1122, the notes on a line that almost ends a here document, stand
  where ShellCheck puts them when a tab comes first. For the line `<tab>EOF x`
  under `<<-EOF`, SC1122 was reported at column 1. It is now at column 6, the `x`.
- A `disable` directive on one command no longer hides the syntax error inside
  its backticks, as in ``x=`'` `` under `# shellcheck disable=SC1072`.
  ShellCheck reports SC1072, SC1073 and SC1009 there, and so does the port now.
  A directive for the whole script still hides them.
- `ParsedScript::syntax_error` returns an error wherever SC1070, SC1072, SC1088
  or SC1089 is reported. It returned `None` where a `disable` directive hid only
  SC1073 or another more precise code, and for the backticks above.
- A `disable` directive below a syntax error no longer hides the error, as in
  `cat <(a |)` with `# shellcheck disable=all` and `f() { echo; }` below it. One
  inside the `$(..)` of a here document or an array index now does hide an error
  there. Both are as in ShellCheck.
- A here document that waits for its body starts after the line that ends
  `$((..))`, as in the shells. For `cat <<E $(( 1 +` with ` 2 ))` on the next
  line, the body is what follows that line. The port reported SC1102 and SC2046
  for it, and ShellCheck 0.12.0 refuses the script. bash and ksh read `((..))`
  the same way.
- Where such a script does not parse, the port says what ShellCheck says.
  `cat <<E $((` with nothing below it ends in "Here document was not correctly
  terminated." The message was empty.
- SC2055, SC2056 and SC2252 ("always true") stay silent when the value is compared
  with something that the script only knows when it runs, such as
  `(( a != b || a != c ))` and `[[ $a != "$b" || $a != "$c" ]]`. Both tests are
  false when `a`, `b` and `c` are all equal. ShellCheck warns there.
- SC2333 and SC2334 ("always false") stay silent for
  `[ "$a" -eq 10 ] && [[ "$a" -eq 010 ]]`, which is true for `a=010`, for a number
  outside -2^63 to 2^63 - 1 in `[[ ]]` or `(( ))`, which can wrap around to the
  other one, and in bash for `$'\cA'` and `$'\x01'`, which are the same character.
- SC2051 and SC2175 stay silent for a `$` that is text in a list, as in `{a,'$..2'}`.
  ShellCheck warns there.
- SC2016 also finds a command in backticks that starts on the line after the
  backtick, with or without an indent, when the backticks hold the whole quoted
  text. It stays silent for a Markdown code fence in a quoted text, such as
  ` ```sh ` before the lines of an example.
- SC2016 also finds a command over several lines with a blank between the backtick and
  its name, when the backticks hold the whole quoted text.
- SC2164 stays silent for a `cd` whose status a function returns through an
  assignment, such as `f() { x=$(cd "$dir"); }`. The port warned there, and
  ShellCheck does not. It still warns for `x=$(cd "$dir") >"$(mktemp)"` in bash,
  ksh and yash, which return the status of `mktemp` there.
- SC9002 stays silent when another trap of the same shell cleans up at EXIT, such
  as `trap 'rm -f "$tmp"' EXIT` before `trap 'rm -f "$tmp"; exit 1' INT`, and when
  the trap also names ERR, or RETURN inside a function. The EXIT trap can also call a
  function of the script that cleans up, such as `finish`. An EXIT or RETURN trap in a
  subshell does not count for the shell around it, nor does one in a pipeline, a
  background command, a coprocess or a substitution. So `trap 'rm -f "$tmp"' INT` next
  to `trap 'rm -f "$tmp"' EXIT | cat` now gets the warning. An EXIT trap also covers a
  signal trap in a function, a pipeline or a background command below it, as in
  `f() { trap 'rm -f "$tmp"' INT; }; trap 'rm -f "$tmp"' EXIT`. A handler that
  only sends the signal again, such as `trap 'trap - INT; kill -INT $$' INT`, is
  no cleanup. Neither is a `kill -0 "$pid"`, which sends no signal.
- A function definition with a backslash and a line break between its name and
  the parentheses, such as `foo \` and `() { echo hi; }`, is valid. The parser
  refused it with SC1036 and SC1088.
- In a script with Windows line endings, a `#!/bin/sh` below a comment such as
  `# Copyright` gets SC1128, and the script is checked for that shell. It got SC2148
  before. A `# shellcheck shell=sh` on the first line gets SC1017, as other lines do.
- SC1017 also reports a carriage return after `${`, and after a keyword that is out
  of place, such as `fi` without `if`. SC1101 reports `\` and a space at the end of a
  line that has a carriage return.
- A carriage return inside a `# shellcheck` directive does not end the line: what is
  behind it still belongs to the comment, as in the shell. The parser read the `x` in
  `# shellcheck disable=2086\rx` as a command. SC1017 reports each carriage return there.
- A directive can stand on the line where a here document starts, as in
  `cat <<E; # shellcheck disable=SC2086`. The parser read the body as commands.
- A `!` alone at the end of a bash script is valid below a directive too, such as
  `# shellcheck disable=SC2034`. The parser refused it with SC1072.
- SC1017 reports a carriage return behind a backslash in a parameter expansion, such
  as `${x#\` before a line break with Windows line endings.
- A backslash and a line break next to a quote or an expansion inside `${..}`, such as
  `"${x:-$y\` and `$z}"`, is valid. The parser refused it with SC1073.
- A file that does not open or read gets ShellCheck's error text for more reasons.
  `rshellcheck a.sh/x` now says `openBinaryFile: inappropriate type (Not a directory)`.
  A link to itself, a name that is too long, a socket and a failed read changed too,
  also in SC1091.
- "For more information" shows the same message as ShellCheck when a code has several.
  For `echo "$b" "$a"` it is now `a is referenced but not assigned`, the first in the
  order of the characters, and no longer the first in the script.
- `--format=checkstyle` lists a file without findings as an empty `<file>` element, as
  ShellCheck does. The port left such a file out.
- A command in backticks that a backslash continues on the next line, such as
  `` `foo \ `` and ``bar`baz``, no longer gets SC1078 and SC1079.
- A keyword over a line continuation, such as `i\` and `f true; then`, is a keyword,
  as in the shell. So is one with the line continuation right behind it, such as
  `done\` and `| sort`. The parser refused both, as ShellCheck does.
- A function body without braces, such as `f() case $1 in a) ;; esac` or
  `f() [[ $1 ]]`, is valid in bash and ksh, and the first one in `sh`, `dash` and
  busybox too. ShellCheck and the parser refused the script. In bash and ksh,
  `f() (( $1 > 2 ))` compares, and no longer gets SC2210 for a redirection.
- A test that takes its operator from an expansion, such as `[ $code $op 0 ]` or
  `[ ! -$op "$file" ]`, is valid. ShellCheck and the parser refused the script.
- A redirection between the brackets of a test, such as
  `[ "$port" -gt 0 2>/dev/null ]`, is valid. ShellCheck and the parser refused the
  script. `[ 1>2 ]` writes a file and tests nothing, so it gets SC2212 and SC2210
  and no longer SC2071.
- `[ ! ]` is valid: it tests the text `!`. ShellCheck and the parser refused the script.
- SC2317 no longer reports `exit 1` in `return 1 2>/dev/null || exit 1`, outside a function
  in a bash script. Executed, bash cannot return there and goes on.
- Arithmetic takes an assignment in the middle of `?:`, such as
  `((a < 0 ? a = 0 : 1))`, and in bash a variable whose name has an expansion in it,
  such as `((${name}_list[i] = 3))`. ShellCheck and the parser refused the script,
  or read a subshell and gave SC1105 with SC2276 and SC2211.
- A script that doubles a variable line after line, such as forty lines `x="$x$x"`,
  is checked at once. The port built the text of the variable, ran out of memory and
  aborted.
- A script with functions that are called from many places takes much less time and
  memory. The file `src/history.sh` of ble.sh takes 0.6 s and 139 MiB, down from
  6 s and 477 MiB. So does a long chain of functions that call each other. A `case`
  with thousands of branches takes less time.
- A script with a function that sets many variables and is called many times is checked much faster.
  With 800 variables and 20 calls it takes 0.6 seconds instead of 40.
- SC2034 and SC2154 know a variable that the script reaches through its name: with `declare -n`, or
  in a function that uses `local -n r=$1`, `${!1}`, `printf -v "$1"`, `read "$1"` or `eval`. For
  `f() { printf -v "$1" %s 5; }; f x; echo "$x"`, SC2154 said that `x` is not assigned.
- SC2128, SC2178 and SC2179 follow the script as it runs. A function can write an array of its
  caller, a subshell has its own copy, and `shopt -s localvar_inherit` gives `local a` the array.
- The text of a here document starts and ends where the shell has it, also with a line feed in
  `$( )`, backticks or an expression on the line of the `<<`.
- A name can hold any letter where the shell takes it: `日=1` and `for 日 in a` in ksh, yash and zsh.
- `A=>file cmd` is an empty assignment with a redirection. The parser refused it.
- The checks that ask what a variable holds see it for each caller of a function. Where one caller
  has it as a `local`, SC2128 and SC2178 no longer lose the array of another, and SC2086 is gone if
  each caller has a number.
- SC3054 also reports an array in an expression, as in `$((a[1] + 1))`, in a script for `sh`, `dash`
  or busybox.
- SC2119 and SC2120 count `$1` in the redirections of a function, as in `f() { a; } >"$1"`.
- SC2288 no longer reports `>file [ a = b ]` and `A=1 [ a = b ]`, which are tests.
- SC2001 looks at each line of a `sed` script, and SC2072 at each line of a value.
- SC2146 and SC2156 know each shell that `find` can run, and each test that `find` has.
- `$((echo – foo) )` no longer gets SC1100. It is a subshell, and the dash is text.
- A letter outside ASCII or a no-break space in an rc file gives the same error as in a directive.
- `--enable=clarify-parse-errors` also says more where SC1072 has "Unexpected .".
- Every check and the parser ask what the shell of the script itself does. `mksh`, `oksh` and `loksh`
  were checked as `ksh`, `zsh`, `osh` and `brush` as `bash`, and `yash`, `posh` and `bosh` as `sh`.
  So SC2030 and SC2031 now report `echo a | read -r x; echo "$x"` in `mksh`, and no longer in `zsh`.
- `f() echo hi` and `f() [[ $1 ]]` are valid in `dash`, `ksh`, `zsh`, `mksh`, `bosh` and busybox,
  where they run. So are `&;` in `zsh`, `ksh` and `bosh`, and a `!` alone in `zsh`, `ksh` and `bosh`.
- SC3040 also reports the options of bash that `zsh` refuses, such as `set -o posix`.
- SC3059 also reports `${a^}` in `ksh`, which refuses the whole script for it.
- SC2154 and SC2034 read the code that `eval` gets, as in `eval 'm=1'; echo "$m"`.
- SC2154 and SC2034 use the name that a variable holds at that place. For
  `n=x; n=y; printf -v "$n" 5; echo "$x"`, SC2154 said nothing, though only `y` is set. The same
  goes for a name from a subshell, from one element of an array, or behind `declare +n`.
- `${x:=value}` gives `x` that value where it is empty. SC2086 no longer reports `$x` in
  `x=; : "${x:=5}"; echo $x`, and does in `x=5; [ "$1" ] && x=; : "${x:=a b}"; echo $x`.
- SC9006 and SC2190 look at what `a` is at that place. One `local -A a` in a function no longer makes
  SC2190 report every `a=(1 2)` in the script, or hides an SC9006.
- SC2154 and SC2034 read the text that `echo` and `printf` give, as in
  `eval "$(printf '%s=5' "$name")"`.
- SC2154 and SC2034 know the variables of zsh, such as `match`, `path`, `status` and `funcstack`, and
  those that only ksh, mksh, yash or posh has.
- `declare "$n=new"` only sets the variable that `n` names, so SC2034 still reports the value that it had.
  `export "$n"`, `declare -p "$n"` and `declare "$n+=new"` use it.
- `test -v x` uses `x`, as `[ -v x ]` does, so SC2034 no longer reports it.
- `set -m "$(..)"` switches the option after the shell expanded its words, for SC2030 and SC2031.
- zsh runs a function without a name right away, as in `() { echo "$1"; } a` and `function { a; }`. Both were
  syntax errors here.
- `set --errexit`, `set --allexport` and their short forms, such as `set --err`, set the option in `ksh` and
  `yash`.
- A brace expansion as a command, as in `{echo,hi} there`, is valid where the shell has them. ShellCheck and
  the parser refused the script. Braces in braces, as in `{$({$(..)})}`, no longer take seconds to read.
- zsh closes a group without a `;`, as in `f() { echo hi }`, and has `{ ..; } always { ..; }`. Both were syntax
  errors here.
- `{}` as the name of a command, as in `{} 2>/dev/null`, no longer ends the parse. Each shell reads
  it, and SC2288 reports it. Empty bodies such as `{ }`, `( )`, `do done` and `then fi`, empty
  conditions such as `while do`, and a `;` right after `then` or `do` are errors only in the shells
  that refuse them. `mksh` and `yash` take `f() { }`, and `zsh` and `ksh` take `then ;`.
- SC2030 and SC2031 also report a pipeline above `shopt -s lastpipe`, and one with `set -m`, where
  bash runs the last command in a subshell.
- SC9002 also reports a script whose EXIT trap calls a function that a later `finish() { :; }`
  replaces. It is silent when a function that the script calls sets the EXIT trap, and when the
  function in the trap cleans up through another one.
- Backticks in a regular expression, as in ``[[ $x =~ `cmd` ]]``, and a `select` loop without a
  separator or with braces, as in `select x do a; done` and `select x; { a; }`, are no syntax errors.
- SC9003 reports `for x { a; }` and `select x { a; }`. Bash needs a `;` or a line feed before that `{`.
- SC3037 reports `echo -E`, `echo -ne` and `echo -en` in FreeBSD and NetBSD sh, which print the flag.

## [2.1.0] - 2026-12-24

### Added

- `rshellcheck_core::parser::parse_script_detailed` also returns the syntax
  error of a script as one `SyntaxError` value: its kind, the bytes to blame,
  where the parser stopped, the constructs that were open, and whether the shell
  stops there too. A here document names the first line that resembles its end.
- `rshellcheck_core::ParsedScript` parses a script once and gives its syntax error,
  its tree and, through `check`, the comments of `check_script`.
- SC9003, an error for a bash script that ShellCheck accepts and bash refuses,
  such as `git[ "$a"`, `a | then b`, `a=(1 (2 3))` and `[[ $a -xz $b ]]`.
  `ParsedScript::syntax_error` returns it too.
- The Go installer has the command `rshellcheck`:
  `go install github.com/kjanat/shellcheck-rs/go/v2/cmd/rshellcheck@latest`.
  `cmd/shellcheck` still installs it as `shellcheck`.
- The Go WASM binding has the package `rshellcheck`:
  `github.com/kjanat/shellcheck-rs/bindings/wasm/go/v2/rshellcheck`.

### Deprecated

- Package `shellcheck` in the root of the Go WASM binding. It still works. Import
  package `rshellcheck` instead.

### Fixed

- A test that goes on after a backslash and a line break, such as `[[ $a \` and
  `!= $b ]]`, is valid. The parser refused it.
- `builtin declare -A map` and `command declare -A map` declare an associative
  array, so its keys no longer get SC2154.
- SC1133 also reports a line in a `case` expression, or after `select x`, that starts
  with `|`, `||`, `&&` or `&`.
- SC2333 and SC2334 ("always false") and SC2055, SC2056 and SC2252 ("always true") stay
  silent when both tests compare with the same value, such as
  `[[ $a -eq 1 && $a -eq "1" ]]`, and when the value changes in between, such as
  `(( a++ == 1 && a++ == 2 ))`. ShellCheck warns there.
- SC2016 reads two backticks on different lines of a quoted text as a command only
  when a command name follows the first one. SC2022 looks at each line of a `grep`
  pattern, and SC2089 also reports a quote before a line break.
- SC2141 reads a short escape such as `IFS=$'\x5n'` as `\x5` and `n`, and
  `IFS=$'\x1\n'` as `\x1` and a line feed. ShellCheck finds a backslash there.
- A here document with a partly quoted word, such as `<<'a'b`, ends at the line
  `ab`, as in the shell. ShellCheck 0.12.0 reads it as unterminated. A line `'a'b`
  does not end it.

## [2.0.0] - 2026-12-12

Upstream: ShellCheck 0.12.0 at [koalaman/shellcheck@<tt>5e068a5</tt>](https://github.com/koalaman/shellcheck/commit/5e068a5700cfc7e21db525029ec393626d36fbd4).

### Breaking Changes

- **CLI completions.** Replace `rshellcheck --generate-completions zsh` with
  `rshellcheck --completions=zsh`. A bare `--completions` detects the shell
  from `$SHELL`, with PowerShell as a fallback when `$PSModulePath` is set.
  Spell out `--color` in scripts that used the now-ambiguous `--co`.
- **CLI dialects.** Replace `--shell=ash` with `--shell=dash`, `bats` with
  `bash`, `ksh88` or `ksh93` with `ksh`, and `busybox sh` or `busybox ash`
  with `busybox`. These former flag values now exit 4. Shebang detection
  still recognizes interpreter names.
- **Rust analysis.** Import `rshellcheck_core::interface::ExtendedAnalysisMode`.
  Replace `spec.extended_analysis = Some(true)` with
  `spec.extended_analysis = Some(ExtendedAnalysisMode::Full)`, or use
  `Some(ExtendedAnalysisMode::None)` for the old `Some(false)`. Leaving the
  field as `None` lets configuration choose. Pass the same optional mode to
  `analyzer_lib::make_parameters_as` and `make_parameters_ext`. The AST
  constructor `Annotation::ExtendedAnalysis` takes the mode directly.
- **Rust parser and analysis APIs.** Import `shell_from_filename` from
  `rshellcheck_core::data` in place of `checker`. Supply the short flag to
  `analyzer_lib::is_option_set`, e.g. `is_option_set("errexit", Some('e'), root)`
  or `is_option_set("pipefail", None, root)`. Handle `InnerToken::T_KshCoprocess`
  and `CFVariableProp::CFVPReadonly` in exhaustive matches. Set
  `CFGParameters::cf_source_as_boundary` to `false` for the old whole-program
  behavior. Use `..Default::default()` for the new rc diagnostic fields in
  `RcDirectives`, `ParseSpec` and the CLI library's `rc::Config`.
  With the CLI's `completions` feature, match `Outcome::Completions(Some(shell))`
  for an explicit shell and `Outcome::Completions(None)` for automatic detection.
- **Go installer and WASM binding.** Install the command with
  `go install github.com/kjanat/shellcheck-rs/go/v2/cmd/shellcheck@v2.0.0`.
  For the library, run
  `go get github.com/kjanat/shellcheck-rs/bindings/wasm/go/v2@v2.0.0`
  and import `"github.com/kjanat/shellcheck-rs/bindings/wasm/go/v2"`. The
  package name remains `shellcheck`. The library now requires Go 1.27.0
  and uses the `github.com/kjanat/wazero` fork. The installer requires Go 1.27.
- **Cargo path dependencies.** In local paths, replace `crates/shellcheck-cli`,
  `crates/shellcheck-rs` and `crates/shellcheck-wasm` with `crates/rshellcheck`,
  `crates/rshellcheck-core` and `crates/rshellcheck-wasm`, respectively.

### Added

- `-h` prints help. `--extended-analysis`, the rc key and the script directive
  accept `full`, `local` and `none`. Use `local` to bound dataflow analysis at
  source-file boundaries. The WASM request field `extendedAnalysis` accepts
  the same modes in JavaScript, Python and Go. Existing boolean values work.
- SC3426 reports a status outside 0–255 in POSIX sh. SC2339 reports a negative
  status in dash and busybox. SC2340 and SC2341 explain shell-specific wrapping
  for `exit` and `return`, respectively.
- SC1107 identifies unknown keys at their location in a shellcheckrc file.
- Rust callers can parse CLI shell names with `rshellcheck::options::parse_shell_flag`
  and analysis modes with `rshellcheck_core::parser::read_extended_analysis_value`.
  In the core crate, `cfg_analysis::variable_must_be_declared_readonly` queries
  readonly state. The `analyzer_lib` helpers `contains_pipefail`, `contains_lastpipe`,
  `contains_execfail`, `contains_inherit_errexit` and `contains_posix`
  detect the corresponding shell options in a parsed script.

### Changed

- Unknown names in `--enable` now exit 4. Use `--list-optional` for the accepted
  names. An unreadable shellcheckrc now exits 2. Windows uses `%APPDATA%` for
  default per-user configuration.
- The native Python CLI now supports Python 3.9 and newer. The Python WASM
  binding requires Python 3.12 or newer and now uses Wasmtime 51.
- Zsh completion groups option spellings with their description and offers
  options only after `-`.
- SC2114 and SC2115 resolve `.` and `..` across path components and globs.
  Removing `/bin/*` can now warn even without `-r`. SC2147 also checks
  `PATH=` in `export`, `declare`, `typeset` and `local`.
- SC2337 for `grep -m` or `-L` applies when errexit or a condition observes
  the exit status. SC1072 identifies the invalid `disable=` value.
- Maintainers start version preparation through Beepboop. The release tooling
  runs on Node.js and ties packaged completions to the final executable build.
  See the [release instructions](.github/release/README.md#release-flow).

### Fixed

- A trailing `|&` starts a ksh coprocess. Quoted and escaped `!` work in
  `[ ]` negations and comparisons. A leading `# /path`, or `#  !` without a
  path, parses as a comment. A loop header rejects an invalid `;;` separator.
- Nested command substitutions avoid repeated parser lookahead. Substitutions
  containing sourced scripts or coprocesses complete without an internal error.
- SC2064 recognizes variables that are readonly on every path to a trap.
  SC2164 accepts a final `cd` followed by a bare or `$?` return or exit.
  SC2317 handles fallthrough in `case` clauses ending with `;;&`.
- SC2319 and SC2320 accept assignments from `$?`. SC2320 also accepts redirected
  `echo` and `printf`. Dataflow tracks the exit status of builtins such as
  `read` and `printf` at the command that produced it.
- SC2016 recognizes `yq` scripts, SC2145 ignores continued lines after a
  quoted array, SC2154 recognizes `compgen -V NAME` assignments, SC2185 accepts
  `find -files0-from FILE`, and SC2218 checks all definitions before warning
  about a function called before its definition.
- Shell option detection checks the named option and distinguishes enabling
  from disabling it. For example, `set -o vi` no longer implies `pipefail`.
- `exit ""` gives SC2242. `return ""` gives SC2152 in sh, bash and busybox,
  where ShellCheck 0.12.0 crashes.

## [1.2.0] - 2026-11-15

Upstream: ShellCheck 0.11.0 at [koalaman/shellcheck@<tt>919d37c</tt>](https://github.com/koalaman/shellcheck/commit/919d37c4d77a7ce16cfc76ebdd781dd6e8081fa5).

### Added

- `cargo binstall rshellcheck` downloads the release binary instead of building
  from source
- `--generate-completions SHELL` prints a completion script for bash, zsh, fish
  or powershell, registered for `rshellcheck`. It completes options, the values
  of `--format`, `--shell`, `--severity`, `--enable` and `--extended-analysis`,
  and file paths. Release archives carry the scripts in `completions/`
- `rshellcheck` has a default `completions` feature. Its build script generates
  the scripts with `fujo-complete`; `--no-default-features` builds without the
  option and without fujo

### Changed

- The WASM crate `shellcheck-wasm` is `rshellcheck-wasm`, and the module in the
  npm and PyPI packages is `rshellcheck_wasm.wasm`. The npm export
  `@kjanat/rshellcheck-wasm/wasm` resolves to it

## [1.1.0] - 2026-11-10

Upstream: ShellCheck 0.11.0 at [koalaman/shellcheck@<tt>919d37c</tt>](https://github.com/koalaman/shellcheck/commit/919d37c4d77a7ce16cfc76ebdd781dd6e8081fa5).

### Added

- `--shell`, rc `shell=`, `# shellcheck shell=`, EditorConfig `shellcheck.shell`
  and the shebang accept zsh, mksh, oksh, loksh, yash, posh, bosh, osh, brush,
  freebsd-sh and netbsd-sh, each checked with the rules of its upstream floor
- An added dialect drops the codes `validity/outcomes.toml` records absent in
  every tested version, generated into the port by `cargo validity rules`:
  SC2086 for zsh
- JSON Schemas in `schemas/` for json1 output, the WASM request, `tools/oracle.json`
  and the validity files, generated from the Rust types by `cargo schemas`
- SC2236/SC2237 report `test ! -n ...` and `! test -z ...`
- SC2114 covers `/opt`, `/proc`, `/root`, `/run`, `/sbin`, `/srv`, `/sys` and
  more of `/usr`, and globs such as `rm -rf /boot/*`
- `--list-optional` prints `id:` and `wiki:` for each optional check
- `rshellcheck_core::checker::shell_from_filename` is public: the shell a file
  name's extension implies, as the checker falls back to it

### Changed

- `--version` names RShellCheck and links its repository, with the upstream
  ShellCheck version and site on the last line. In a terminal every URL is an
  OSC 8 link, each name links to its GitHub repository and each version to its
  GitHub release page. `--help` names `rshellcheck`
- The crates are renamed for crates.io: the CLI package `shellcheck-cli` is
  `rshellcheck` and the analysis library `shellcheck-rs` is `rshellcheck-core`,
  imported as `rshellcheck` and `rshellcheck_core`. Each carries a README and
  crates.io metadata. Installs from git name `rshellcheck`

### Fixed

- The SC2292 fix adds no second `]` when the test was closed with `]]`
  ([upstream #3558](https://github.com/koalaman/shellcheck/pull/3558))
- SC2030/SC2031 check a function body apart from the subshells around its
  definition
- SC2218 accepts a Bats test that calls a function defined later outside tests
- SC2016 accepts a single-quoted script passed through a wrapper to `sh -c`
- Bats `run` sets `status`, `output` and `lines`, plus `stderr` and
  `stderr_lines` under `--separate-stderr`, so SC2034 and SC2154 treat them as
  assigned
- SC2312 accepts `command || echo ...` as handling the return status
- SC2333 and SC2252 look through their own operator only, so
  `[ "$a" = 1 ] || x && [ "$a" = 2 ]` gives no SC2333, as upstream gives none
- A script with tens of thousands of statements no longer overflows the stack
- Nesting of any depth no longer overflows the stack: subshells, groups,
  `if`/loops, functions, `$(..)`, `${..}`, `$((..))`, `[[ .. ]]` and long
  `&&`/`||`/`!` chains. The WASM module checks them in Node, browsers,
  wasmtime and wazero alike, where a few hundred levels used to trap
- Deep nesting and long chains cost time and memory in proportion to the
  script: 10,000 nested functions took 107 s and take 0.4 s, and 10,000 nested
  `$(..)` took 6.7 s and 673 MB and take 0.8 s and 300 MB
- Checking allocates 30% less: the parser tracks line and column and adds the
  file name only to reported positions, command names and `${..}` references
  are read in place, and tree walks, `oversimplify` and dropping the tree run
  on the call stack up to 64 levels deep without a work list. A 4,300-line
  script checks 5% faster than before the nesting fixes, which cost nothing on
  shorter scripts

## [1.0.0] - 2026-10-15

Upstream: ShellCheck 0.11.0 at [koalaman/shellcheck@<tt>98deabe</tt>](https://github.com/koalaman/shellcheck/commit/98deabe126a26861fb02aa2b431eaf31e39e6abe).

### Added

- `--version` prints the ported upstream version and git revision on an
  `upstream:` line
- json1 documents carry `sources`, the files a run read through `source`
- `go install github.com/kjanat/shellcheck-rs/go/cmd/shellcheck@<version>`
  installs a `shellcheck` command that fetches and runs the matching native
  rshellcheck release

### Changed

- Version numbers are the port's own. Releases continue at 1.0.0 with semver:
  patch for port fixes, minor for a new upstream pin or new diagnostics, major
  for breaking CLI or API changes. The `upstream-<version>` aliases on npm,
  ghcr.io and git name the newest port release of an upstream version.

## [0.11.0] - 2026-10-12

Upstream: ShellCheck 0.11.0 at [koalaman/shellcheck@<tt>98deabe</tt>](https://github.com/koalaman/shellcheck/commit/98deabe126a26861fb02aa2b431eaf31e39e6abe), including these changes after
the upstream 0.11.0 release:

### Added

- SC2337: warn about `grep -q` in pipelines under pipefail
- SC2338: Optionally suggest `[[ x == y ]]` over `[[ x = y ]]`
  (bash `require-double-equals`)
- Add `--files-from` option to read input files from a file
- Support EditorConfig `shellcheck.*` keys

### Changed

- SC3040: Support `pipefail` as specified in POSIX.1-2024

### Removed

- SC3003: removed since ANSI C string is specified in POSIX.1-2024

[Unreleased]: https://github.com/kjanat/shellcheck-rs/compare/rshellcheck-v3.1.0...HEAD
[3.1.0]: https://github.com/kjanat/shellcheck-rs/compare/rshellcheck-v3.0.0...rshellcheck-v3.1.0
[3.0.0]: https://github.com/kjanat/shellcheck-rs/compare/rshellcheck-v2.1.0...rshellcheck-v3.0.0
[2.1.0]: https://github.com/kjanat/shellcheck-rs/compare/rshellcheck-v2.0.0...rshellcheck-v2.1.0
[2.0.0]: https://github.com/kjanat/shellcheck-rs/compare/rshellcheck-v1.2.0...rshellcheck-v2.0.0
[1.2.0]: https://github.com/kjanat/shellcheck-rs/compare/rshellcheck-v1.1.0...rshellcheck-v1.2.0
[1.1.0]: https://github.com/kjanat/shellcheck-rs/compare/rshellcheck-v1.0.0...rshellcheck-v1.1.0
[1.0.0]: https://github.com/kjanat/shellcheck-rs/compare/rshellcheck-v0.11.0...rshellcheck-v1.0.0
[0.11.0]: https://github.com/kjanat/shellcheck-rs/releases/tag/rshellcheck-v0.11.0

# ShellCheck

## v0.12.0 - 2026-12-02

### Added

- Add `--files-from` option to read input files from a file
- Add `--extended-analysis=local` directive/flag to run dataflow analysis
  on the current script only, without considering any `source`d includes.
- `--list-optional` now lists the SC error code for optional checks
- Support EditorConfig `shellcheck.*` keys
- SC2336: Suggest `cp -R` over implementation specific `cp -r`
- SC2337: Warn about `grep -q` in pipelines under pipefail
- SC2338: Optionally suggest `[[ x == y ]]` over `[[ x = y ]]`
  (bash `require-double-equals`)
- SC2339/SC2340/SC2341/SC3426: Improved exit/return validation across shells

### Changed

- SC2024/SC2232: sudo redirection/builtin now also apply to doas and run0
- SC2114/SC2115: Unintentional `rm` warning now also triggers on globs like
  `rm /bin/*$empty*` and non-canonical paths like `rm -rf /home/foo/$empty/..`
- SC2236/SC2237: warning for negated -n/-z in `[ ]` now also triggers for `test`
- SC2312: `cmd || echo ..` is now considered handling failure
- SC3040: Support `pipefail` as specified in POSIX.1-2024

### Fixed

- `|&` now parses correctly as coprocess separator it Ksh
- Malformed shebangs retain warnings, but are no longer counted as shebangs
- `json1` output no longer contains duplicates instances of warnings
- SC1072 about an invalid `disable=` value now names the value instead
  of a missing `=`
- SC2031: No longer warns that assignments to `_` may be lost in a subshell
- SC2034: Unused variables no longer warn when `allexport` is enabled
- SC2035: Unprotected globs no longer warn when `noglob` is enabled
- SC2064: readonly variables no longer warn about expanding in `trap`
- SC2147: Check for tilde in $PATH now also triggers for declare/local/export
- SC2164: Status of `cd` is considered handled when returned from a function
- SC2178: Overwriting built-in bash arrays no longer warns in non-bash shells
- SC2185: `find -files0-from` no longer triggers check about missing path
- SC2218: Won't trigger on `bats` tests invoking functions defined later
- SC2317: No longer reports commands as unreachable when a `case` catch-all
  is followed by `;;&` and a non-default final clause
- SC3001: busybox sh now considered to support `<(process substitution)`

### Removed

- SC3003: removed since ANSI C string is specified in POSIX.1-2024

## v0.11.0 - 2025-08-03

### Added

- SC2327/SC2328: Warn about capturing the output of redirected commands.
- SC2329: Warn when (non-escaping) functions are never invoked.
- SC2330: Warn about unsupported glob matches with [[ .. ]] in BusyBox.
- SC2331: Suggest using standard -e instead of unary -a in tests.
- SC2332: Warn about `[ ! -o opt ]` being unconditionally true in Bash.
- SC3062: Warn about bashism `[ -o opt ]`.
- Optional `avoid-negated-conditions`: suggest replacing `[ ! a -eq b ]`
  with `[ a -ne b ]`, and similar for -ge/-lt/=/!=/etc (SC2335).
- Precompiled binaries for Linux riscv64 (linux.riscv64)

### Changed

- SC2002 about Useless Use Of Cat is now disabled by default. It can be
  re-enabled with `--enable=useless-use-of-cat` or equivalent directive.
- SC2236/SC2237 about replacing `[ ! -n .. ]` with `[ -z ]` and vice versa
  is now optional under `avoid-negated-conditions`.
- SC2015 about `A && B || C` no longer triggers when B is a test command.
- SC3012: Do not warn about `\<` and `\>` in test/[] as specified in POSIX.1-2024
- Diff output now uses / as path separator on Windows

### Fixed

- SC2218 about function use-before-define is now more accurate.
- SC2317 about unreachable commands is now less spammy for nested ones.
- SC2292, optional suggestion for [[ ]], now triggers for Busybox.
- Updates for Bash 5.3, including `${| cmd; }` and `source -p`

### Removed

- SC3013: removed since the operators `-ot/-nt/-ef` are specified in POSIX.1-2024

## v0.10.0 - 2024-03-07

### Added

- Precompiled binaries for macOS ARM64 (darwin.aarch64)
- Added support for busybox sh
- Added flag --rcfile to specify an rc file by name.
- Added `extended-analysis=true` directive to enable/disable dataflow analysis
  (with a corresponding --extended-analysis flag).
- SC2324: Warn when x+=1 appends instead of increments
- SC2325: Warn about multiple `!`s in dash/sh.
- SC2326: Warn about `foo | ! bar` in bash/dash/sh.
- SC3012: Warn about lexicographic-compare bashism in test like in [ ]
- SC3013: Warn bashism `test _ -op/-nt/-ef _` like in [ ]
- SC3014: Warn bashism `test _ == _` like in [ ]
- SC3015: Warn bashism `test _ =~ _` like in [ ]
- SC3016: Warn bashism `test -v _` like in [ ]
- SC3017: Warn bashism `test -a _` like in [ ]

### Fixed

- source statements with here docs now work correctly
- "(Array.!): undefined array element" error should no longer occur

## v0.9.0 - 2022-12-12

### Added

- SC2316: Warn about 'local readonly foo' and similar (thanks, patrickxia!)
- SC2317: Warn about unreachable commands
- SC2318: Warn about backreferences in 'declare x=1 y=$x'
- SC2319/SC2320: Warn when $? refers to echo/printf/[ ]/[[ ]]/test
- SC2321: Suggest removing $((..)) in array[$((idx))]=val
- SC2322: Suggest collapsing double parentheses in arithmetic contexts
- SC2323: Suggest removing wrapping parentheses in a[(x+1)]=val

### Fixed

- SC2086: Now uses DFA to make more accurate predictions about values
- SC2086: No longer warns about values declared as integer with declare -i

### Changed

- ShellCheck now has a Data Flow Analysis engine to make smarter decisions
  based on control flow rather than just syntax. Existing checks will
  gradually start using it, which may cause them to trigger differently
  (but more accurately).
- Values in directives/shellcheckrc can now be quoted with '' or ""

## v0.8.0 - 2021-11-06

### Added

- `disable=all` now conveniently disables all warnings
- `external-sources=true` directive can be added to .shellcheckrc to make
  shellcheck behave as if `-x` was specified.
- Optional `check-extra-masked-returns` for pointing out commands with
  suppressed exit codes (SC2312).
- Optional `require-double-brackets` for recommending \[\[ ]] (SC2292).
- SC2286-SC2288: Warn when command name ends in a symbol like `/.)'"`
- SC2289: Warn when command name contains tabs or linefeeds
- SC2291: Warn about repeated unquoted spaces between words in echo
- SC2292: Suggest [[ over [ in Bash/Ksh scripts (optional)
- SC2293/SC2294: Warn when calling `eval` with arrays
- SC2295: Warn about "${x#$y}" treating $y as a pattern when not quoted
- SC2296-SC2301: Improved warnings for bad parameter expansions
- SC2302/SC2303: Warn about loops over array values when using them as keys
- SC2304-SC2306: Warn about unquoted globs in expr arguments
- SC2307: Warn about insufficient number of arguments to expr
- SC2308: Suggest other approaches for non-standard expr extensions
- SC2313: Warn about `read` with unquoted, array indexed variable

### Fixed

- SC2102 about repetitions in ranges no longer triggers on [[ -v arr[xx] ]]
- SC2155 now recognizes `typeset` and local read-only `declare` statements
- SC2181 now tries to avoid triggering for error handling functions
- SC2290: Warn about misused = in declare & co, which were not caught by SC2270+
- The flag --color=auto no longer outputs color when TERM is "dumb" or unset

### Changed

- SC2048: Warning about $\* now also applies to ${array[\*]}
- SC2181 now only triggers on single condition tests like `[ $? = 0 ]`.
- Quote warnings are now emitted for declaration utilities in sh
- Leading `_` can now be used to suppress warnings about unused variables
- TTY output now includes warning level in text as well as color

### Removed

- SC1004: Literal backslash+linefeed in '' was found to be usually correct

## v0.7.2 - 2021-04-19

### Added

- `disable` directives can now be a range, e.g. `disable=SC3000-SC4000`
- SC1143: Warn about line continuations in comments
- SC2259/SC2260: Warn when redirections override pipes
- SC2261: Warn about multiple competing redirections
- SC2262/SC2263: Warn about aliases declared and used in the same parsing unit
- SC2264: Warn about wrapper functions that blatantly recurse
- SC2265/SC2266: Warn when using & or | with test statements
- SC2267: Warn when using xargs -i instead of -I
- SC2268: Warn about unnecessary x-comparisons like `[ x$var = xval ]`

### Fixed

- SC1072/SC1073 now respond to disable annotations, though ignoring parse errors
  is still purely cosmetic and does not allow ShellCheck to continue.
- Improved error reporting for trailing tokens after ]/]] and compound commands
- `#!/usr/bin/env -S shell` is now handled correctly
- Here docs with \r are now parsed correctly and give better warnings

### Changed

- Assignments are now parsed to spec, without leniency for leading $ or spaces
- POSIX/dash unsupported feature warnings now have individual SC3xxx codes
- SC1090: A leading `$x/` or `$(x)/` is now treated as `./` when locating files
- SC2154: Variables appearing in -z/-n tests are no longer considered unassigned
- SC2270-SC2285: Improved warnings about misused `=`, e.g. `${var}=42`

## v0.7.1 - 2020-04-04

### Fixed

- `-f diff` no longer claims that it found more issues when it didn't
- Known empty variables now correctly trigger SC2086
- ShellCheck should now be compatible with Cabal 3
- SC2154 and all command-specific checks now trigger for builtins
  called with `builtin`

### Added

- SC1136: Warn about unexpected characters after ]/]]
- SC2254: Suggest quoting expansions in case statements
- SC2255: Suggest using `$((..))` in `[ 2*3 -eq 6 ]`
- SC2256: Warn about translated strings that are known variables
- SC2257: Warn about arithmetic mutation in redirections
- SC2258: Warn about trailing commas in for loop elements

### Changed

- SC2230: 'command -v' suggestion is now off by default (-i deprecate-which)
- SC1081: Keywords are now correctly parsed case sensitively, with a warning

## v0.7.0 - 2019-07-28

### Added

- Precompiled binaries for macOS and Linux aarch64
- Preliminary support for fix suggestions
- New `-f diff` unified diff format for auto-fixes
- Files containing Bats tests can now be checked
- Directory wide directives can now be placed in a `.shellcheckrc`
- Optional checks: Use `--list-optional` to show a list of tests,
  Enable with `-o` flags or `enable=name` directives
- Source paths: Use `-P dir1:dir2` or a `source-path=dir1` directive
  to specify search paths for sourced files.
- json1 format like --format=json but treats tabs as single characters
- Recognize FLAGS variables created by the shflags library.
- Site-specific changes can now be made in Custom.hs for ease of patching
- SC2154: Also warn about unassigned uppercase variables (optional)
- SC2252: Warn about `[ $a != x ] || [ $a != y ]`, similar to SC2055
- SC2251: Inform about ineffectual ! in front of commands
- SC2250: Warn about variable references without braces (optional)
- SC2249: Warn about `case` with missing default case (optional)
- SC2248: Warn about unquoted variables without special chars (optional)
- SC2247: Warn about $"(cmd)" and $"{var}"
- SC2246: Warn if a shebang's interpreter ends with /
- SC2245: Warn that Ksh ignores all but the first glob result in `[`
- SC2243/SC2244: Suggest using explicit -n for `[ $foo ]` (optional)
- SC1135: Suggest not ending double quotes just to make $ literal

### Changed

- If a directive or shebang is not specified, a `.bash/.bats/.dash/.ksh`
  extension will be used to infer the shell type when present.
- Disabling SC2120 on a function now disables SC2119 on call sites

### Fixed

- SC2183 no longer warns about missing printf args for `%()T`

## v0.6.0 - 2018-12-02

### Added

- Command line option --severity/-S for filtering by minimum severity
- Command line option --wiki-link-count/-W for showing wiki links
- SC2152/SC2151: Warn about bad `exit` values like `1234` and `"foo"`
- SC2236/SC2237: Suggest -n/-z instead of ! -z/-n
- SC2238: Warn when redirecting to a known command name, e.g. ls > rm
- SC2239: Warn if the shebang is not an absolute path, e.g. #!bin/sh
- SC2240: Warn when passing additional arguments to dot (.) in sh/dash
- SC1133: Better diagnostics when starting a line with |/||/&&

### Changed

- Most warnings now have useful end positions
- SC1117 about unknown double-quoted escape sequences has been retired

### Fixed

- SC2021 no longer triggers for equivalence classes like `[=e=]`
- SC2221/SC2222 no longer mistriggers on fall-through case branches
- SC2081 about glob matches in `[ .. ]` now also triggers for `!=`
- SC2086 no longer warns about spaces in `$#`
- SC2164 no longer suggests subshells for `cd ..; cmd; cd ..`
- `read -a` is now correctly considered an array assignment
- SC2039 no longer warns about LINENO now that it's POSIX

## v0.5.0 - 2018-05-31

### Added

- SC2233/SC2234/SC2235: Suggest removing or replacing (..) around tests
- SC2232: Warn about invalid arguments to sudo
- SC2231: Suggest quoting expansions in for loop globs
- SC2229: Warn about 'read $var'
- SC2227: Warn about redirections in the middle of 'find' commands
- SC2224/SC2225/SC2226: Warn when using mv/cp/ln without a destination
- SC2223: Quote warning specific to `: ${var=value}`
- SC1131: Warn when using `elseif` or `elsif`
- SC1128: Warn about blanks/comments before shebang
- SC1127: Warn about C-style comments

### Fixed

- Annotations intended for a command's here documents now work
- Escaped characters inside groups in =~ regexes now parse
- Associative arrays are now respected in arithmetic contexts
- SC1087 about `$var[@]` now correctly triggers on any index
- Bad expansions in here documents are no longer ignored
- FD move operations like {fd}>1- now parse correctly

### Changed

- Here docs are now terminated as per spec, rather than by presumed intent
- SC1073: 'else if' is now parsed correctly and not like 'elif'
- SC2163: 'export $name' can now be silenced with 'export ${name?}'
- SC2183: Now warns when printf arg count is not a multiple of format count

## v0.4.7 - 2017-12-08

### Added

- Statically linked binaries for Linux and Windows (see README.md)!
- `-a` flag to also include warnings in `source`d files
- SC2221/SC2222: Warn about overridden case branches
- SC2220: Warn about unhandled error cases in getopt loops
- SC2218: Warn when using functions before they're defined
- SC2216/SC2217: Warn when piping/redirecting to mv/cp and other non-readers
- SC2215: Warn about commands starting with leading dash
- SC2214: Warn about superfluous getopt flags
- SC2213: Warn about unhandled getopt flags
- SC2212: Suggest `false` over `[ ]`
- SC2211: Warn when using a glob as a command name
- SC2210: Warn when redirecting to an integer, e.g. `foo 1>2`
- SC2206/SC2207: Suggest alternatives when using word splitting in arrays
- SC1117: Warn about double quoted, undefined backslash sequences
- SC1113/SC1114/SC1115: Recognized more malformed shebangs

### Fixed

- `[ -v foo ]` no longer warns if `foo` is undefined
- SC2037 is now suppressed by quotes, e.g. `PAGER="cat" man foo`
- Ksh nested array declarations now parse correctly
- Parameter Expansion without colons are now recognized, e.g. `${foo+bar}`
- The `lastpipe` option is now respected with regard to subshell warnings
- `\(` is now respected for grouping in `[`
- Leading `\` is now ignored for commands, to allow alias suppression
- Comments are now allowed after directives to e.g. explain 'disable'

## v0.4.6 - 2017-03-26

### Added

- SC2204/SC2205: Warn about `( -z foo )` and `( foo -eq bar )`
- SC2200/SC2201: Warn about brace expansion in [/[[
- SC2198/SC2199: Warn about arrays in [/[[
- SC2196/SC2197: Warn about deprecated egrep/fgrep
- SC2195: Warn about unmatchable case branches
- SC2194: Warn about constant 'case' statements
- SC2193: Warn about `[[ file.png == *.mp3 ]]` and other unmatchables
- SC2188/SC2189: Warn about redirections without commands
- SC2186: Warn about deprecated `tempfile`
- SC1109: Warn when finding `&amp;`/`&gt;`/`&lt;` unquoted
- SC1108: Warn about missing spaces in `[ var= foo ]`

### Changed

- All files are now read as UTF-8 with lenient latin1 fallback, ignoring locale
- Unicode quotes are no longer considered syntactic quotes
- `ash` scripts will now be checked as `dash` with a warning

### Fixed

- `-c` no longer suggested when using `grep -o | wc`
- Comments and whitespace are now allowed before filewide directives
- Here doc delimiters with esoteric quoting like `foo""` are now handled
- SC2095 about `ssh` in while read loops is now suppressed when using `-n`
- `%(%Y%M%D)T` now recognized as a single formatter in `printf` checks
- `grep -F` now suppresses regex related suggestions
- Command name checks now recognize busybox applet names

## v0.4.5 - 2016-10-21

### Added

- A Docker build (thanks, kpankonen!)
- SC2185: Suggest explicitly adding path for `find`
- SC2184: Warn about unsetting globs (e.g. `unset foo[1]`)
- SC2183: Warn about `printf` with more formatters than variables
- SC2182: Warn about ignored arguments with `printf`
- SC2181: Suggest using command directly instead of `if [ $? -eq 0 ]`
- SC1106: Warn when using `test` operators in `(( 1 -eq 2 ))`

### Changed

- Unrecognized directives now causes a warning rather than parse failure.

### Fixed

- Indices in associative arrays are now parsed correctly
- Missing shebang warning squashed when specifying with a directive
- Ksh multidimensional arrays are now supported
- Variables in substring ${a:x:y} expansions now count as referenced
- SC1102 now also handles ambiguous `$((`
- Using `$(seq ..)` will no longer suggest quoting
- SC2148 (missing shebang) is now suppressed when using shell directives
- `[ a '>' b ]` is now recognized as being correctly escaped

## v0.4.4 - 2016-05-15

### Added

- Haskell Stack support (thanks, Arguggi!)
- SC2179/SC2178: Warn when assigning/appending strings to arrays
- SC1102: Warn about ambiguous `$(((`
- SC1101: Warn when \\ linebreaks have trailing spaces

### Changed

- Directives directly after the shebang now apply to the entire file

### Fixed

- `{$i..10}` is now flagged similar to `{1..$i}`

## v0.4.3 - 2016-01-13

### Fixed

- Build now works on GHC 7.6.3 as found on Debian Stable/Ubuntu LTS

## v0.4.2 - 2016-01-09

### Added

- First class support for the `dash` shell
- The `--color` flag similar to ls/grep's (thanks, haguenau!)
- SC2174: Warn about unexpected behavior of `mkdir -pm` (thanks, eatnumber1!)
- SC2172: Warn about non-portable use of signal numbers in `trap`
- SC2171: Warn about `]]` without leading `[[`
- SC2168: Warn about `local` outside functions

### Fixed

- Warnings about unchecked `cd` will no longer trigger with `set -e`
- `[ a -nt/-ot/-ef b ]` no longer warns about being constant
- Quoted test operators like `[ foo "<" bar ]` now parse
- Escaped quotes in backticks now parse correctly

## v0.4.1 - 2015-09-05

### Fixed

- Added missing files to Cabal, fixing the build

## v0.4.0 - 2015-09-05

### Added

- Support for following `source`d files
- Support for setting default flags in `SHELLCHECK_OPTS`
- An `--external-sources` flag for following arbitrary `source`d files
- A `source` directive to override the filename to `source`
- SC2166: Suggest using `[ p ] && [ q ]` over `[ p -a q ]`
- SC2165: Warn when nested `for` loops use the same variable name
- SC2164: Warn when using `cd` without checking that it succeeds
- SC2163: Warn about `export $var`
- SC2162: Warn when using `read` without `-r`
- SC2157: Warn about `[ "$var " ]` and similar never-empty string matches

### Fixed

- `cat -vnE file` and similar will no longer flag as UUOC
- Nested trinary operators in `(( ))` now parse correctly
- Ksh `${ ..; }` command expansions now parse

## v0.3.8 - 2015-06-20

### Changed

- ShellCheck's license has changed from AGPLv3 to GPLv3.

### Added

- SC2156: Warn about injecting filenames in `find -exec sh -c "{}" \;`

### Fixed

- Variables and command substitutions in brace expansions are now parsed
- ANSI colors are now disabled on Windows
- Empty scripts now parse

## v0.3.7 - 2015-04-16

### Fixed

- Build now works on GHC 7.10
- Use `regex-tdfa` over `regex-compat` since the latter crashes on OS X.

## v0.3.6 - 2015-03-28

### Added

- SC2155: Warn about masked return values in `export foo=$(exit 1)`
- SC2154: Warn when a lowercase variable is referenced but not assigned
- SC2152/SC2151: Warn about bad `return` values like `1234` and `"foo"`
- SC2150: Warn about `find -exec "shell command" \;`

### Fixed

- `coproc` is now supported
- Trinary operator now recognized in `((..))`

### Removed

- Zsh support has been removed

## v0.3.5 - 2014-11-09

### Added

- SC2148: Warn when not including a shebang
- SC2147: Warn about literal ~ in PATH
- SC1086: Warn about `$` in for loop variables, e.g. `for $i in ..`
- SC1084: Warn when the shebang uses `!#` instead of `#!`

### Fixed

- Empty and comment-only backtick expansions now parse
- Variables used in PS1/PROMPT\_COMMAND/trap now count as referenced
- ShellCheck now skips unreadable files and directories
- `-f gcc` on empty files no longer crashes
- Variables in $".." are now considered quoted
- Warnings about expansions in single quotes now include backticks

## v0.3.4 - 2014-07-08

### Added

- SC2146: Warn about precedence when combining `find -o` with actions
- SC2145: Warn when concatenating arrays and strings

### Fixed

- Case statements now support `;&` and `;;&`
- Indices in array declarations now parse correctly
- `let` expressions now parsed as arithmetic expressions
- Escaping is now respected in here documents

### Changed

- Completely drop Makefile in favor of Cabal (thanks rodrigosetti!)

## v0.3.3 - 2014-05-29

### Added

- SC2144: Warn when using globs in `[/[[`
- SC2143: Suggesting using `grep -q` over `[ "$(.. | grep)" ]`
- SC2142: Warn when referencing positional parameters in aliases
- SC2141: Warn about suspicious IFS assignments like `IFS="\n"`
- SC2140: Warn about bad embedded quotes like `echo "var="value""`
- SC2130: Warn when using `-eq` on strings
- SC2139: Warn about define time expansions in alias definitions
- SC2129: Suggest command grouping over `a >> log; b >> log; c >> log`
- SC2128: Warn when expanding arrays without an index
- SC2126: Suggest `grep -c` over `grep|wc`
- SC2123: Warn about accidentally overriding `$PATH`, e.g. `PATH=/my/dir`
- SC1083: Warn about literal `{/}` outside of quotes
- SC1082: Warn about UTF-8 BOMs

### Fixed

- SC2051 no longer triggers for `{1,$n}`, only `{1..$n}`
- Improved detection of single quoted `sed` variables, e.g. `sed '$s///'`
- Stop warning about single quoted variables in `PS1` and similar
- Support for Zsh short form loops, `=(..)`

### Removed

- SC1000 about unescaped lonely `$`, e.g. `grep "^foo$"`

## v0.3.2 - 2014-03-22

### Added

- SC2121: Warn about trying to `set` variables, e.g. `set var = value`
- SC2120/SC2119: Warn when a function uses `$1..` if none are ever passed
- SC2117: Warn when using `su` in interactive mode, e.g. `su foo; whoami`
- SC2116: Detect useless use of echo, e.g. `for i in $(echo $var)`
- SC2115/SC2114: Detect some catastrophic `rm -r "$empty/"` mistakes
- SC1081: Warn when capitalizing keywords like `While`
- SC1077: Warn when using acute accents instead of backticks

### Fixed

- Shells are now properly recognized in shebangs containing flags
- Stop warning about math on decimals in ksh/zsh
- Stop warning about decimal comparisons with `=`, e.g. `[ $version = 1.2 ]`
- Parsing of `|&`
- `${a[x]}` not counting as a reference of `x`
- `(( x[0] ))` not counting as a reference of `x`

## v0.3.1 - 2014-02-03

### Added

- The `-s` flag to specify shell dialect
- SC2105/SC2104: Warn about `break/continue` outside loops
- SC1076: Detect invalid `[/[[` arithmetic like `[ 1 + 2 = 3 ]`
- SC1075: Suggest using `elif` over `else if`

### Fixed

- Don't warn when comma separating elements in brace expansions
- Improved detection of single quoted `sed` variables, e.g. `sed '$d'`
- Parsing of arithmetic for loops using `{..}` instead of `do..done`
- Don't treat the last pipeline stage as a subshell in ksh/zsh

## v0.3.0 - 2014-01-19

### Added

- A man page (thanks Dridi!)
- GCC compatible error reporting (`shellcheck -f gcc`)
- CheckStyle compatible XML error reporting (`shellcheck -f checkstyle`)
- Error codes for each warning, e.g. SC1234
- Allow disabling warnings with `# shellcheck disable=SC1234`
- Allow disabling warnings with `--exclude`
- SC2103: Suggest using subshells over `cd foo; bar; cd ..`
- SC2102: Warn about duplicates in char ranges, e.g. `[10-15]`
- SC2101: Warn about named classes not inside a char range, e.g. `[:digit:]`
- SC2100/SC2099: Warn about bad math expressions like `i=i+5`
- SC2098/SC2097: Warn about `foo=bar echo $foo`
- SC2095: Warn when using `ssh`/`ffmpeg` in `while read` loops
- Better warnings for missing here doc tokens

### Fixed

- Don't warn when single quoting variables with `ssh/perl/eval`
- `${!var}` is now counted as a variable reference

### Removed

- Suggestions about using parameter expansion over basename
- The `jsoncheck` binary. Use `shellcheck -f json` instead.

## v0.2.0 - 2013-10-27

### Added

- Suggest `./*` instead of `*` when passing globs to commands
- Suggest `pgrep` over `ps | grep`
- Warn about unicode quotes
- Warn about assigned but unused variables
- Inform about client side expansion when using `ssh`

### Fixed

- CLI tool now uses exit codes and stderr canonically
- Parsing of extglobs containing empty patterns
- Parsing of bash style `eval foo=(bar)`
- Parsing of expansions in here documents
- Parsing of function names containing :+-
- Don't warn about `find|xargs` when using `-print0`

## v0.1.0 - 2013-07-23

### Added

- First release
