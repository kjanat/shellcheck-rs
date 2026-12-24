# Open divergences

Every input where the Rust port and the Haskell oracle still disagree, as of the
last `fuzz` run. These are **port defects**, not inherited quirks — for the
quirks the port reproduces on purpose, and the one place it deliberately does
not, see `PARITY-NOTES.md`.

Reproduce the whole set (deterministic, seed 0):

```sh
cargo conformance-fuzz --max-findings 40
# fuzz: 2000 inputs checked, 0 distinct divergences
```

When the oracle dies on an input, fuzz adds an `oracle crashed on N input(s)`
line. Such an input has no answer to compare against (`PARITY-NOTES.md` items 5
and 10, and **Z3** below). The harness re-runs that batch one script at a time,
so the crash costs that one input and nothing else.

A seed covers what it happens to generate, so a clean seed 0 says nothing
about the next one. The wide runs this file has tracked are clean too:

```sh
cargo run --release -p conformance -- fuzz --oracle .cache/shellcheck-oracle \
    --seed 1013 --iterations 4000 --max-findings 60
# fuzz: 4000 inputs checked, 0 distinct divergences
cargo run --release -p conformance -- fuzz --oracle .cache/shellcheck-oracle \
    --seed 148 --iterations 4000
# fuzz: 4000 inputs checked, 0 distinct divergences
cargo run --release -p conformance -- fuzz --oracle .cache/shellcheck-oracle \
    --seed 156 --iterations 4000
# fuzz: 4000 inputs checked, 0 distinct divergences
```

CI fuzzes with a fresh seed every run (`--seed $GITHUB_RUN_NUMBER --iterations
4000`), and each run that finds something is a new batch for this file. Do not
read any of these counts as the size of the problem.

Reproduce one entry: run its command against both binaries. `shellcheck` is the
oracle, `rshellcheck` the port.

```sh
printf '%s' '<the script>' | shellcheck  -s <dialect> -f gcc -
printf '%s' '<the script>' | rshellcheck -s <dialect> -f gcc -
```

The `gate` is clean, so none of these is exposed by the extracted upstream
`prop_` corpus under full-pipeline comparison — which is the point of the
fuzzer. That is a weaker statement than "no upstream test covers them": the gate
replays the *script* each property names through the whole pipeline, not the
isolated helper (`verifyTree`, `verifyCodes`, …) the property originally called,
and it only covers the properties whose script it can extract:
2251 of 2575 definitions, which the gate now
prints on every run rather than leaving implied. The other 324
test the Checker's IO, `ASTLib` helpers, the EditorConfig reader and the like,
and have no shell snippet to replay.

Where an entry's port-side half can be checked without the oracle, it gets a
`#[should_panic]` test in `crates/rshellcheck-core/src/parser/tests.rs`, which
asserts what upstream does. Fixing the port makes the assertion pass, which
makes the test *fail* — the reminder to delete the marker and the entry here in
the same commit. That is how A1, A3, B1, B2 and E1 came to be closed. There are
no markers at the moment, because there is no open entry to mark.

Grouped by cause, worst user impact first.

**A divergence is not a verdict.** "The port differs here" and "the port is worse
here" are separate claims, and most entries below are only the first. For a
drop-in replacement, direction does not matter: a *nicer* message that differs
breaks a golden file, an editor integration or a tuned `# shellcheck disable=`
line exactly as hard as a worse one, so every entry is a defect regardless.
Where one side is genuinely the better diagnostic, the entry says so. **Z**
below lists the cases where the port keeps its own output on purpose.

## Z. Where the port's own output is the better one

The port keeps each of these. Upstream dies on the inputs in Z3, Z6 and Z7 and
leaves no output to match. Z4 is a sanctioned deviation in
`crates/conformance/src/deviations.rs`. Z5 follows the POSIX utility syntax
guidelines.

### Z3. Two inputs that kill upstream outright

`$'\U110000'` and `exit ""` end the Haskell process with a partial `chr` and a
`read` of an empty string. They leave no diagnostics and no JSON, and every
other file in the invocation is lost. The port analyses both. There is no oracle output to agree
with, so these are not divergences at all; see `PARITY-NOTES.md` items 5 and
10, and the harness counts them separately as `oracle crashed on N input(s)`.
`x=$(coproc foo)` crashed ShellCheck 0.11.0, and v0.12.0 gives the port's
output (`PARITY-NOTES.md` item 4).

### Z4. `! # comment`

A *sanctioned* deviation: upstream declares the file unparseable, bash
runs it, and `bash -n` agrees with the port. The harness accepts the difference
only on a shell's verdict. For `-s dash`, which rejects `! # c`, the harness
refuses the sanction and the divergence stands. See `PARITY-NOTES.md` item 2 and
`crates/conformance/src/deviations.rs`.

### Z5. A filename that starts with `-`

`rshellcheck -.sh` checks the file `-.sh` when it exists. Upstream's `getOpt`
reads every argument that starts with `-` as options, so it stops at `.` with
``unrecognized option `-.'`` and exit 3. The port reads such an argument as a
filename when it does not read as valid options (`-.sh`, `-h`, `--bogus`,
`-fope.sh`, `-xZ`) and a file by that name exists. Without the file it keeps
upstream's error and usage, exit 3. A valid option such as `-x` stays an option
whatever the directory holds, and every argument after `--` is a filename. [POSIX Utility Syntax Guideline 14][g14]
asks only that arguments identifiable as options be treated as options. Kept,
like Z4.

[g14]: https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/V1_chap12.html#tag_12_02

### Z6. An EditorConfig glob that is not a regex

A section such as `[[z-a]]` ends upstream with regex-tdfa's
`parseRegex ... failed` error and no output, for every input under that
`.editorconfig`. The port reports SC1134 at the section header and exits 4, as
for any other rejected EditorConfig file. Its globs compile through
`crates/rshellcheck-core/src/tdfa.rs`, which accepts and rejects exactly what
regex-tdfa's parser does, so this applies only to the globs upstream dies on.

### Z7. An internal error in the dataflow analysis

Where an invariant of the control flow graph or of its dataflow analysis does
not hold, upstream ends with `ShellCheck internal error, please report: ...`
and no output. The port drops the dataflow analysis for that file, as
`--extended-analysis=false` would, and runs every other check. The library
returns the error in `CheckResult::dataflow_error`, apart from the comments, so
no include, exclude, severity or disable filter can remove it. The CLI prints
the file's comments, then reports it as it reports an unreadable input:
`file: RSC1001: ShellCheck internal error, please report: ...` on stderr, or on
stdout for checkstyle. The run exits 2, and quiet mode exits 1. `RSC` codes are
the port's own and never appear in a comment.

## No open entries

Sections A through G are gone; their entries are all in **Fixed** below. The
next batch takes the letter **H**, so a closed `A1` and an open one never
share a name.

## Fixed since this file was started

Kept so a reader can tell a closed entry from a missed one.

- `select x;;`. The port read the first `;` of the `;;` as the separator
  after the variable and then asked for a `do` (SC1058 at 1:10). Upstream's
  `g_Semi` refuses half of a `;;`, so `readSequentialSep` fails there and the
  loop reports SC1072 at 1:11. Seed 1013 found it once the v0.12.0 corpus
  changed the generated inputs. The `for` loop header reads its separator the
  same way now.
- `source /dev/null` under `-s dash` (was **E1**) — upstream gives SC3046 and
  SC3051, the second from the source-following path. The port gave SC3046 only
  until the source resolver landed ([kjanat/shellcheck-rs@<tt>6ae02a9</tt>](https://github.com/kjanat/shellcheck-rs/commit/6ae02a9fd0bf0f38cf76a4c73d5bf67129d599c7)).
- `t<<foo\n$((\nfoo` and `t<<foo\n$(\nfoo` — the port recovered inside a here
  document body where `many doubleQuotedPart` must fail. Fixed by making the
  three hand-rolled `many doubleQuotedPart` loops a real alternation ([kjanat/shellcheck-rs@<tt>84bd3ad</tt>](https://github.com/kjanat/shellcheck-rs/commit/84bd3adef33671c0054c9421df863be8ece399de)).
- `''\n!#` — a spurious SC1035, because `void spacing1 <|> …` is unreachable
  once the comment is consumed ([kjanat/shellcheck-rs@<tt>df11df5</tt>](https://github.com/kjanat/shellcheck-rs/commit/df11df5841be20e06be9223e07f0674aa0433494)).
- `(function -{(e)} )`, `while 2;do(-(){""``;} )done`, `[[$(()) =0 ] ` — spans
  a character too wide, from `endSpan` running after the trailing `spacing`
  rather than before it ([kjanat/shellcheck-rs@<tt>df11df5</tt>](https://github.com/kjanat/shellcheck-rs/commit/df11df5841be20e06be9223e07f0674aa0433494)).
- `((())` — column of a failed `string "))"`, which Parsec reports where the
  string started ([kjanat/shellcheck-rs@<tt>df11df5</tt>](https://github.com/kjanat/shellcheck-rs/commit/df11df5841be20e06be9223e07f0674aa0433494)).
- `[* '` — the "Expected comparison operator" message was never recorded, so a
  weaker failure won ([kjanat/shellcheck-rs@<tt>df11df5</tt>](https://github.com/kjanat/shellcheck-rs/commit/df11df5841be20e06be9223e07f0674aa0433494)).
- `! &` — `readIoSource` consumes the `&` before its `lookAhead` turns the
  source down, and that error outlives the `try`, so the reported position is
  past the `&` (fixed in the commit that added this file).
- `!/env -` and `#!n<TAB>env bash` — SC1008 fired on the first and not on the
  second, because `executable_from_shebang` treated the word `env` *anywhere*
  in the shebang as the env form, and its `fromEnvArgs` did not drop leading
  flags. Now the `/env +(-S|--split-string=?)? *(.*)` regex decides, exactly as
  `ASTLib.hs` does, and all 11 `prop_executableFromShebang` cases are tests.
- `declare "f"=""` — no SC3044 (nor SC3043 for `local`), because the port
  suppressed both when the last word looked like an assignment. Upstream has no
  such condition.
- `echo a` / `|| echo b` on the next line — SC1133 was not ported at all, so
  every "you meant to put the operator at the end of the previous line" case was
  silently missing. `checkBadBreak` now runs after `readNewlineList` and
  `readLineBreak`.
- `readonly f=(` — `readModifierSuffix`'s assignment failure consumed input and
  was retried as a word, giving SC1036/SC1088 where upstream fails the command.

- `time |y`, `time ||cd` (was **A1**) — `readTimeSuffix` sits under `option []`,
  and on a pipe `readPipeline` fails without consuming, so bare `time` is a
  command. The port took its mark before the space after the name, which
  `readCmdWord`'s `<* spacing` has already eaten, so a suffix that had only
  stepped over that space looked like it had consumed. A whole file's analysis.
- `until x; !do y;done` (was **A2**) — fixed by the same round; upstream fails
  later and reports the loop diagnostics on the way.
- `function | { x; }` (was **A3**) — `functionSignature <- try
  readFunctionSignature` covers everything up to the body, so a word that cannot
  be a function name rewinds to the keyword and `function` is the command name
  it is in a POSIX shell. The port propagated the name failure instead.
- `[[# =x ]]`, `[ -x# ]` (was **B1**) — `condSpacing` reads `allspacing`, which
  ends in `optional readComment`, so the `#` opens a comment and the `-x` is
  left with no argument. The port read it as a word and carried on.
- `#shellcheck disable="` (was **B2** and **Z2**) — `quoted` reads the opening
  quote before `many1 (noneOf (c:"\n"))` and `char c`, so both failures have
  consumed and `plainOrQuoted`'s `<|>` cannot fall back to the unquoted reading.
  The wiki's SC1072 page documents an incomplete directive as a parse error, so
  upstream's behaviour here is intended rather than incidental. The port emitted
  SC1125 and analysed the file.
- `${ `, `select x in ''${ ` (was **C1**) — `readDollarBraceCommandExpansion`
  consumes `${` and the space inside its own `try`, so past that the `<|>` has
  no `readDollarBraced` to fall back to. The port fell through and stacked a
  second frame, and SC1073 named the wrong one.
- `[x =~""("`, `[1 =~ .(` (was **C2**) — `many1 readPart` in a regex takes a
  consuming failure down with it, and `readLiteralString ")"` records an error
  where it stood. The port did neither.
- ``` `(){``` `` (was **C4**) — `readSubshell`'s body is `readCompoundList`, a
  non-empty term, so `()` is a subshell missing its command rather than an empty
  one. The port parsed it and then tripped over the leftover `{` with SC1070.
- `S[]=$"` (was **C3**) — `value <- readArray <|> readNormalWord` has nothing
  after it, so a word that failed having consumed takes the assignment with it
  and the `called "variable assignment"` frame names the failure.
- `x=((` ` `` `, `y=("`, `S=('` (was **D1**) — `readElement `reluctantlyTill` char ')'` ends on `<|> return []`, out of reach of a consuming failure, so the
  element's own error stands rather than "Expected ) to close array assignment".
- `$((())` (was **D1**) — the message was in the port as a comment and never
  passed to the failure.
- `<<'`, `<<>`, `<<$(` (was **D1**) — `readStringForParser` restored the outer
  failure over the inner one. `parseForgettingContext` fails with `fail ""` and
  the `<|>` above it merges, so the further of the two stands.
- `[#` (was **D1** and **Z1**) — same cause; upstream's empty message is what
  the merge leaves, and the port's own expectation is not what Parsec reports.
- `until ];do ];do `, `(} `, `while e;done`, `f(){:;until :;done` (was **D2**) —
  two causes. `g_Rbrace` is a bare `char '}'` while every other keyword token is
  a `tryToken`/`tryWordToken` that ends `spacing`, so `}` must not take the
  spacing with it; and a `try` that fails merges its error with the one before
  it rather than dropping it, which `consume_keyword`'s rewound reads were not
  doing, so the `do` inside `done` buried `readPipeline`'s complaint.
- ``for f in "``, ``for i in ""$()"`` — `readInClause <|> (optional readSequentialSep
  >> return [])``recovers only while``g_In``has not matched; past the keyword a
  >> failed word list has consumed. The port went looking for``do` and invented an
  >> SC1058.
- `a[$(` — `readArrayIndex` was a second, stale copy of `readStringForParser`
  that also forgot to restore the commitment, so the parse ended committed with
  no failure recorded and **reported nothing at all**. It now calls the one
  definition.
- `builtin ` `` ` `` , `"";builtin {d}>` — the `builtin` first-argument peek is
  `ignoreProblemsOf . optionMaybe . try . lookAhead`, and `optionMaybe` makes it
  total, so `p <* put systemState` always runs and puts back the problems and
  the context frames. The port kept both.
- `{c|}` — `unexpecting readKeyword` belongs at the top of `readPipeline`, once
  per statement. Hoisted into `read_command` it also rejected the command after
  a `|`, so the `}` was never read as the word it is.
- `if[ ]{` — Parsec records an error for running out of input like any other,
  and the port returned a bare failure, so the furthest position reached was
  short and a nearer error won.
- `[o ">`, `[x '>`, `until['' '-g` (was **F1**) — `readEscaped`'s `withQuotes`
  reads the quote and the operator and then fails on `char c` at the end of
  the input; the `try` around it rewinds the cursor, not the error, and
  nothing later gets further. The port recorded nothing there, so its own
  "Expected test to end here" at the operator won instead. Not a redirection
  at all, whatever the earlier entry guessed.
- `[(z "` — same `try`, the other direction: a `try` that fails *merges* its
  error with the one before it, so the "Expected comparison operator" left at
  the same position by the operator attempt survives `readEscaped (string
  ")")`. The port's quote read had dropped it.
- `[ ` — `readConditionContents <|> (guard ..; lookAhead (string "]"); ..)`:
  with nothing where the bracket belongs the alternative fails too, and the
  `fail "Expected test to end here"` a line later is never reached. The port
  built an empty condition and went on to ask for the bracket.
- `[-z$('` — `option Nothing $ Just <$> readCmdName` cannot recover from a
  name that consumed, and the cursor stays past it. The port rewound, so the
  `called "simple command"` around it took the failure for a clean one and
  popped the frame the single quoted string had left, and SC1073 named the
  wrong production.
- `echo >#` then a newline — `readFilename`'s `many1` reading nothing is a
  failure Parsec records at the newline. The port recorded nothing, ended the
  parse committed with no failure to report, and **reported nothing at all**.
- `let "`, `let '` — `readLetSuffix = many1 (readIoRedirect <|> try
  readLetExpression <|> readCmdWord)`: only the expression is behind a `try`,
  so the word's consuming failure is the command's. The port dropped the
  argument and analysed a `let` with none.
- `let $(source x)` — `subParse` runs on the same parser state, so the SC1090
  that `readSource` notes inside the arithmetic stays noted. The port's
  arithmetic sub-parser kept only the tree.
- `r= $()`, `r[]=x $()` — `checkSpuriousExpansion` matches `T_SimpleCommand _
  _ [T_NormalWord _ [word]]` and never looks at the assignments. The port
  required there to be none.
- `while [[ -e foo ]]$ do ..` — `isFollowedBy readNormalWord`: when the word
  reads, `lookAhead` replies with an unknown error at its own position, which
  loses the merge against what stood before, so the failures the word ran into
  finding its end are not the furthest one. Same for the `builtin` peek.
- `case x in *)t` then a line feed (was **G**) — the case item's body is
  `readCompoundList = readTerm`, whose `readTerm'` keeps the separator it read;
  the port had a hand-rolled list that gave the line feed back, read it again
  for the separator, and lost the "Expected a command" that ended the term.
- `e<;<<x` (was **G**) — a here document read after the failure that ended the
  parse has no body to find missing; the port reported SC1044 for it.
- `[[ x =~ $"e` … (was **G**) — `readDollarExpression` has no `$".."`, so in a
  regex `$"` is a `$` literal and then a double quoted string with SC1078 and
  SC1079. The port read a translated string.
- `a[$(echo $))]=` (was **G**) — `reparseIndices` runs `optional space >>
  readArithmeticContents` with no `eof`; the port demanded one and left the
  index unparsed, so SC2116 never saw the `$(echo ..)`.
- `"${a[]s[]}"` (was **G**) — `^\[.*\]\[.*\]` needs an adjacent `][`; the port
  matched the four brackets in order.
- ``for((i;{ ``, ```[c =~(\`` (was **G**) — ```reluctantlyTill1``begins with``notFollowedBy2 end``, and ``unexpecting``runs``try end``-- which reads the
  character -- before failing with "Unexpected ", all inside another``try`.
  The port's brace and regex literals reported nothing there.
- `o{1..$n}` then a tab (was **G**) — `removeTabStops`' `real` checks `target
  <= v` before its end-of-line clause; the port's loop checked it only at the
  top, so a column on a trailing tab came back as `r + (target - v)`.
- `(read _ '');$_`, `coproc $COPROC` (was **G**) — `isAssigned` reads
  `variableFlow`; the port looked only at `T_Assignment` nodes, so what `read`
  and `coproc` assign did not count and SC3028 fired.
- `#shellcheck shell= d` (was **G**) — every directive value is now read the way
  `readKey` reads it: `quoted (many1 anyChar) <|> many1 (noneOf " \n")` for
  `source`, `source-path` and `shell`, `plainOrQuoted (many1 letter)` with
  SC1146 / SC1145 for the booleans, `readName sepBy ','` for `enable`, and
  `anyChar reluctantlyTill whitespace` for an unknown key. The port split on
  commas and stopped at any whitespace.
- `<<foo $('` then `foo` (was **G**) — closed by the `readCmdName` fix above:
  the quote runs through the would-be body to the end of the input.
- `case - in[)for x in '' do eval(` (was **G**) — `readEvalSuffix`'s
  `evalFallback` (SC1098, then a non-consuming `fail`) was not ported.
- `{coproc { for((;;))do c """` (was **G**) — `readCmdSuffix` is `many1`, so a
  word that fails after consuming fails the command and the cursor stays. The
  port returned a shorter suffix instead, its `called` popped the frame the
  failure had left, and SC1073 named the wrong production.
- `{#` — `allspacingOrFail` returns the whitespace alone, so a comment straight
  after the `{` fails "Expected whitespace" having consumed. The port counted
  the comment as spacing.
- `(!` — `spacing1`'s reply is consuming only when `spacing` itself read
  something, not when the production around it had; with nothing read an
  alternative recovers and the error merges as any empty one does, so the
  "Expected a command" that follows is the one reported. The port ranked the
  whitespace failure above it. Bash rejects `(!` as much as any other shell
  does, so the empty negation the port accepts for bash ends at the end of the
  input only when nothing is still open.
- `for((;;))done{`, `for((;;))don` — a `tryWordToken` whose word is all there
  fails on `lookAhead keywordSeparator`, whose `allspacingOrFail` is the only
  alternative in it with anything to say: "Expected whitespace", not an empty
  message.
- `cat << foo` then a backtick that never closes — `readCaseSeparator`'s
  `lookAhead (readLineBreak >> g_Esac)` reads the line feed's pending here
  documents, and `unexpecting`'s `try` puts them back along with the cursor,
  the notes and the commitment an unterminated one made. `try` now restores
  Parsec's user state in full, here documents included, so a body read under a
  lookahead is not eaten before the parse gets to it.
- `#shellcheck` then a `case` — `manyAccum` loses the error accumulated by the
  successful iterations, but past a commitment there is nothing to lose: the
  failure that ended the parse is the one reported, and the port was clearing
  it.
- `if test;then case "``" in x)esac else while $?"";do gf; done; fi` —
  `inlineSubshells` reads its contexts through `ufold`, which decomposes the
  graph in ascending node order, so an edge to or from a lower-numbered node is
  not in the context and the relink does not put it back. A subshell's
  predecessors stop reaching the exit, which is what makes `$?` post-dominate
  the condition and SC2319 stay quiet.
- `coproc {d;}$(` — the `optional . lookAhead` that reports SC1141 has no `try`
  inside it, so a word that fails after consuming fails
  `readCompoundCommand` itself; the `try` in `readCoProc` catches that and
  reads a simple coproc instead. The port ended the parse there.
- `'\` — `readSingleEscaped`'s `lookAhead anyChar` fails at the end of the
  input, and Parsec records an error for a failure of its own making as much as
  for a deliberate one. The port returned without recording anything, so
  nothing stood where the parse gave up and the file came back clean.
- ``o=([]=` `` — `value <- readRegular <|> nothing` is still an `<|>`: a value
  that fails after consuming is the element's failure and the array's, and that
  is what the parse reports rather than the missing `)`.
- `((t<<<`, `''$((t<<<` — each alternative of `readComboOp` is its own `try`:
  `string "<="` reads the `<` before refusing the `=`, and the rewind brings
  back the error the `<<` attempt left past the third `<`, which the reading
  had dropped.
- `for i in ;;` — `optional g_Semi`, and `g_Semi` is `notFollowedBy2 g_DSEMI >>
  tryToken ";"`, so a `;;` is not half-taken: the `for` has no `do` where the
  first `;` stands, and the failure the attempt leaves is past both characters
  and the spacing `tryToken` reads after them.
- `[ c -o]` — `readAndOrOp` is `try $ string op` with no word boundary asked
  for; `condSpacing True` is what reports the missing space (SC1035) once the
  operator has been read.
- `x<<""` then a line and nothing more — `rawLine` takes the line feed with the
  line and `isEof` is asked afterwards, so the empty remainder past the last
  line feed is not a line of its own and an empty end token is never found
  there. The port terminated the document on it.
- `if e;#shellcheck source=b` then `coproc while[` — `withAnnotations` is the
  same `parsecBracket` as `called`, on the same context stack: the frame it
  pushes takes a pop with it on the way out, and that pop removes whatever is
  on top, which after a production below failed and left its frame there is not
  its own. A directive in front of a command therefore changes which frame
  SC1073 names. The port kept its annotation frames on a stack of their own.
- `for $` — `variableStart` is a character class, and Parsec records an error
  where one of those refuses as much as where a `fail` does. With the `$`
  already read and nothing recorded past it, the port had no failure left to
  report and the file came back with only SC1086.
- `"\` — `readDoubleEscaped`'s last alternative is `anyChar`, so a backslash at
  the end of the input is a failure that has consumed, and the `many1` inside
  the `many` of parts cannot recover from it.
- `F==`, `a===b` — SC1097 was never ported, and neither was `readAssignmentOp`'s
  `unexpecting "===" (string "===")`, which makes `a===b` a command name rather
  than an assignment.
- `IF[`, ` `'';IF# `` — `tryParseWordToken` warns about a glued `[`, `#`, `!`
  or `:` for whatever `anycaseString` matched, before it looks at the separator
  or at the casing, so a miscased keyword gets the warning too.
- `<<(` — `optional $ try . lookAhead $ char '('` after the `<<` and its
  spacing: SC1038 was not ported.
- `#shellcheck #` — `optional readAnyComment` comes *after* `many1 readKey`, so
  a directive with no keys fails where the comment starts rather than past it.
- `${+}`, `${/}` — `readParamSubSpecialChar` (`many1 (oneOf "/:+-=%")`) was
  missing from the braced word's parts, so `${+}` had a literal `+` for a name
  and SC2296 fired on it.
- ``function`` then a line feed — ``readWithFunction`` is `try $ string "function"
  >> whitespace``, and that one whitespace character may be a line feed; ``readFunctionSignature``is``readWithFunction <|> readWithoutFunction``inside
  >> the one``called "function"``, so ``function(){ :; }``is a function named``function`.
- `declare -A a[(]=`, `a[(]=` — `reparseIndices` sub-parses each index inside a
  `called` frame, and its problems are kept like any sub-parse's: an
  associative index runs `readIndexSpan`, which reports SC1036 for a `(`. An
  indexed one runs `readArithmeticContents`, and `mapM` in the parser monad has
  nothing to recover with when that fails, so the file does not parse at all.
- ```#shellcheck`if [ -d```h;do ` `` — past the point of no return the outer
  parse is over in Parsec, which never reads the text a sub-parse was made
  from: what such a sub-parse reports, and the failure it hands back, are
  diagnostics the original had no chance to emit.
- `((i)<)` — `many readIoRedirect` fails on an attempt that read something
  first, so a redirection with no target is the whole command's failure. The
  port ended its redirection list there instead, and the subshell that then
  closed made `readAmbiguous` take the alternative.
- `read []]` — `readClass`' guard is `not (null leadingBracket) || not (null
  s)`, so a `]` straight after the `[` is a member of the class and enough on
  its own.
- `[o "-a ` — `flagOp`'s `when (s == "-a" || s == "-o") $ fail "Unexpected
  operator"` sits inside its own `try`: the cursor comes back but the message
  stays where the operator ended.
- `([ ]esac` — `isFollowedBy readKeyword` is a `lookAhead`, and one that
  succeeds replies with an unknown error at its own position: the errors the
  keyword attempts left behind go with it.
- `if [ ]esac` — `ifNextToken (g_Fi <|> g_Elif <|> g_Else)` is still an attempt
  at each of the three, and `g_Elif` reading the `e` of `esac` leaves its error
  one past it, further than the missing `then` behind it.
- `[ "$a" = 1 ] || x && [ "$a" = 2 ]`, `[ "$a" != 1 ] && x || [ "$a" != 2 ]` —
  `checkAndEq`'s `getExpr` looks through `T_AndIf` only and `checkOrNeq`'s
  through `T_OrIf` only. The port shared one helper that looked through both,
  so SC2333 and SC2252 fired across the other operator.
