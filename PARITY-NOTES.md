# Parity notes: upstream diagnostics that are wrong, or merely strange

Findings about **ShellCheck v0.12.0's own diagnostics**, collected while building
a faithful port and gating it against the Haskell binary as an oracle.

Correct output comes first. An entry's **Port** line says whether the port
already differs. An entry that the port still reproduces is a bug to fix here.
A difference needs a *sanctioned deviation*, a class that the conformance
harness proves from evidence it gathers while comparing. These are the
classes: `upstream-false-parse-error` (the oracle rejects or misreads the file,
the port does not, the shell agrees with the port, and the oracle gives the
port's findings for a twin of the script that it does parse),
`arrays-by-flow`, `interpreter-path-typo`, `upstream-function-tail-cd`,
`completed-statement-notes`, `unclosed-test-quote`, `env-split-shebang`,
`variables-of-rc-common`, `added-dialect`, `stable-trap-variables`, `equal-constants`,
`variables-by-name`, `variables-of-commands`, `misspelled-name`, `by-shell`, `backticks-over-lines`, `brace-list-with-a-dollar`,
`signal-only-cleanup-trap`, `refused-by-bash`, `refused-when-it-runs`, `split-keyword`,
`braces-of-a-revision`, `locals-of-a-caller`, `guard-after-line-feed`, `bats-test-without-name`, `letters-outside-ascii`,
`text-over-lines`, `short-escape`, `unicode-minus`, `late-here-document`,
`here-document-text`, `words-of-find`,
`return-outside-a-function`, `empty-assignment-before-another`,
`read-on-after-a-test` and `later-parse-stop`. See
`crates/conformance/src/deviations.rs`; missing evidence means the difference
counts as a divergence, so each class fails closed. For every class ShellCheck must
also give the same report when it is asked about the script again.

Each entry is runnable. `shellcheck` below is the Haskell binary; every output
block is verbatim from v0.12.0 with no shebang in the input, so the SC2148 line
("add a shebang") is omitted for brevity where it appears.

Every entry was also run through the shells themselves — **bash 5.2.21** and
**dash 0.5.12** — and says what they do with the same input. That comparison is
the arbiter here: a diagnostic that disagrees with the shell it is checking is a
defect, and one that merely reads oddly while describing real shell behaviour is
not.

Two groups:

- **Looks like a bug** — the diagnostic misinforms the reader, or a diagnostic
  the code clearly intends to emit cannot fire. Worth reporting upstream.
- **Consistent but surprising** — behaviour that follows from Parsec or from a
  deliberate design choice, but that will read as a defect to anyone who hits it.

---

## Looks like a bug

### 1. The syntax error is attributed to the wrong production

**Reproduce**

```sh
printf '%s' '${ ' | shellcheck -
printf '%s' '((())' | shellcheck -
```

**You get**

```
-:1:1: error: Couldn't parse this ksh-style ${ ..; } command expansion. Fix to allow more checks. [SC1073]
-:1:1: note: The mentioned syntax error was in this simple command. [SC1009]
-:1:4: error: Expected a command. Fix any mentioned problems and try again. [SC1072]
```

```
-:1:1: error: Couldn't parse this ((..)) command. Fix to allow more checks. [SC1073]
-:1:1: note: The mentioned syntax error was in this ((..)) command. [SC1009]
-:1:5: error:  Fix any mentioned problems and try again. [SC1072]
```

**What the shells do**

```
bash: line 1: unexpected EOF while looking for matching `}'      # ${
bash: line 3: syntax error: unexpected end of file               # ((())
```

Both are genuine syntax errors, so ShellCheck is right to fail — the complaint
is only about which construct it blames.

**What's wrong.** SC1073 and SC1009 are meant to bracket the failure: "the
construct that failed" and "the construct the error was inside". In the first
case there is no simple command anywhere in `${ ` — the SC1009 line names a
production that was attempted and abandoned. In the second, both lines name the
same `((..))` command, so the pair tells the reader nothing they did not already
have from one line.

For a user, this is the difference between "your `${ ..; }` is unterminated" and
being pointed at a nonexistent simple command in a three-character file. On real
scripts the misattribution lands on whatever the parser tried on the way down,
which can be several constructs away from the actual typo.

**Why.** `contextStack` lives in the `StateT` *outside* Parsec, so no
backtracking touches it. `parsecBracket` (used by `called`) pops a frame only
when the production succeeded, or failed *without consuming input*. A production
that gives up part-way leaves its frame on the stack, and `notesForContext` then
reports that residue as if it were live nesting.

**Port.** Both match. For clearer messages, opt into
`clarify-parse-errors`; see [additional diagnostics](docs/diagnostics.md).

---

### 2. `! # comment` is valid bash, and ShellCheck refuses to parse the file

**Reproduce**

```sh
printf '#!/bin/bash\n! # negate what, exactly\n' | bash;       echo "bash: $?"
printf '#!/bin/bash\n! # negate what, exactly\n' | shellcheck -
```

**What the shells do**

```
bash: 1            # accepted: ! negates the null command, so the script exits 1
```

dash rejects it (`Syntax error: newline unexpected`), so for a POSIX target
ShellCheck complaining is correct. For a bash target it is not.

**You get**

```
-:2:25: error: Expected a command. Fix any mentioned problems and try again. [SC1072]
```

**What's wrong.** Two things, and the second is the serious one.

1. `g_Bang` contains an error message written precisely for a missing space after
   `!` — SC1035 *"You are missing a required space after the !."* — and it cannot
   fire when a comment follows, so the user never sees the one message that would
   explain the problem.
2. With a bash shebang, this is a **fatal** SC1072 at column 25: the file does
   not parse, so nothing in it is analysed. A script bash runs fine gets no
   checking at all, and the reported column points at the end of a comment rather
   than at the `!`.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. The
port follows the shells: a `!` with nothing to negate parses when the dialect is
bash, so the rest of the file is analysed —

```
-:3:6: warning: undefined is referenced but not assigned. [SC2154]
-:3:6: note: Double quote to prevent globbing and word splitting. [SC2086]
```

— and still fails for `sh`, `dash`, `ksh` and `busybox`, where dash's error is
the correct one. ksh93 accepts the `!` too, so for a ksh93 script that error is
wrong in both tools. Only the SC9002 check takes it, in the text of a trap. It also still fails for every shape bash itself rejects: `! &`,
`! ;;`, `! | true`, `! && true`, `( ! )`. A script that still does not parse
with the `!` accepted is parsed again without it, so `!;done` gets upstream's
error at the `!`. The parser learns the dialect from `--shell`, else a file-wide
`shell=` directive, else the shebang, else bash.

The harness asks the shell that the port checks the script as, so a `shell=`
directive counts, and sanctions the difference only when that shell accepts the
script. It then asks the oracle about the same script with ` :` after each such
`!`, which has the same exit status. The port's findings on that twin must be
its findings on the script, two columns further on behind each `!`, and the
oracle's findings on the twin must equal them or satisfy another class. The
twin has a space after each `!`, so it lacks an SC1035 for a missing one. That
note must be the oracle's too. The oracle stops at the first such `!`, as in
`! # c` followed by `!;true`, so for the note at a later one the harness asks it
about the script with ` :` after every other `!`. The answer must hold the note
at its place, and beside the fatal codes nothing that the port lacks. Each tool
must give the note as often as the other. For a
dialect beyond upstream's, such as zsh, or a shell that the port does not know,
such as lksh, the harness has no shell to ask, and the difference counts as a
divergence.

**Why.** The code is `void spacing1 <|> parseProblemAt pos ErrorC 1035 ...`.
`spacing` consumes a trailing comment while returning no whitespace, so
`spacing1` fails *having consumed input* — and Parsec's `<|>` cannot reach the
right-hand side of an alternation once the left side consumed. The recovery arm
is dead code for exactly the input it was written for, and the failure escalates
to a parse error instead.

**Not this, though:** `!#` on its own line.

```sh
printf '!#\n' | bash          # bash: !#: command not found  (exit 127)
printf '!#\n' | dash          # dash: !#: not found          (exit 127)
```

`#` only opens a comment at the start of a word, so `!#` is a single word and
both shells treat it as a command *name*. ShellCheck reads the `!` as the
negation operator and then errors — a heuristic ("you meant `! foo`"), not a
misreading of shell grammar, and defensible as such.

---

### 3. Arithmetic containing a unicode dash is reported as a command substitution

**Reproduce**

```sh
printf 'echo $((1 \xe2\x80\x93 2))\n' | shellcheck -   # en dash instead of minus
```

**You get**

```
-:1:6: error: Shells disambiguate $(( differently or not at all. For $(command substitution), add space after $( . For $((arithmetics)), fix parsing errors. [SC1102]
-:1:6: warning: Quote this to prevent word splitting. [SC2046]
-:1:6: note: Useless echo? Instead of 'echo $(cmd)', just use 'cmd'. [SC2005]
```

**What the shell does**

```
bash: line 1: 1 – 2: syntax error: invalid arithmetic operator (error token is "– 2")
```

bash keeps it as arithmetic and names the offending token. ShellCheck is the only
one of the two that decides it was a command substitution.

**What's wrong.** The script is arithmetic with a typo'd minus sign — an en dash
pasted from a document or an editor's smart-punctuation. All three diagnostics
describe a command substitution the user did not write, and the advice
("just use 'cmd'") is actively misleading. ShellCheck already has the right
message for this character, SC1100 *"This is a unicode dash. Delete and retype
as ASCII minus."*, but `weirdDash` is only consulted when reading a test
operator, not inside `$((..))`.

**Why.** `$((` is read through `readAmbiguous`, which falls back to
`readDollarExpansion` when the arithmetic parse fails, and then reports SC1102.
Once it is a command substitution, the ordinary command-substitution checks fire
on it. Nothing on that path looks at *why* the arithmetic failed.

**Port: diverges.** Deviation `unicode-minus`. The port reads the dash as a minus and
gives one finding for the script above:

```
-:1:11: error: This is a unicode dash. Delete and retype as ASCII minus. [SC1100]
```

It does the same in `((1 – 2))`, for which ShellCheck gives SC1105, and in `$[1 – 2]`
and `for ((i = 1; i – 3; i++))`, where ShellCheck stops with SC1072. dash refuses the
arithmetic too, with `arithmetic expression: expecting EOF: "1 – 2"`.

The harness puts an ASCII minus in place of each such dash and asks ShellCheck again.
The port must find the same there but for the SC1100, each finding at its place, and
ShellCheck's answer must equal that or satisfy another class. The SC1100 must be the one
above in every field: on the dash alone, an error with that message and without a fix.
Another one is a divergence. A dash counts only where the port reads an operator of
arithmetic. In `$((echo – a) )` it is a word of a command, and an SC1100 there is a
divergence.

In an array index the dash can be right. bash takes any text for the key of an associative
array, and a script can declare one in a way that neither tool sees, as with `eval` or
`local -n`. For the index of an assignment, such as `a[x – 1]=2`, both tools report nothing.
For the one in `((a[x – 1] = 2))` the port gives SC1100 and ShellCheck SC1105. No class covers
that, so it counts as a divergence.

What ShellCheck finds in only one of the two scripts must come from the dash. So the harness
also asks it about the script itself again, and a report that it does not give is a
divergence. Where it gives SC1102 or SC1105 at the arithmetic with the dash, it may change
its findings there. SC2031, SC2034, SC2086, SC2153 and SC2154 may change anywhere: with
`x=1; echo $((x – 1))` it calls `x` unused. Where it stops with SC1072 at the dash, it has
read nothing below. Any other finding must be the same for both scripts.

In ``x=`expr $(((2 + 1) – n))`; cd /a`` ShellCheck gives SC1072 at the dash, but still analyses
the rest of the script and finds SC2164. In `x=1; export y=$((x – 1))` it gives SC2155 for the
command that it reads. Both count as a divergence, although the port is right.

No class covers a dash in `((x –= 2))`, `((x––))` or `((x—))`. The port gives ShellCheck's
SC1105 and also SC1100, and that still counts as a divergence. bash refuses all three.

---

### 4. `coproc` inside a command substitution crashed ShellCheck 0.11.0

Fixed upstream in v0.12.0 by
[koalaman/shellcheck@<tt>4ca1377</tt>](https://github.com/koalaman/shellcheck/commit/4ca1377cb453f767a2ab152a301598ec1febcf7b).

**Reproduce**

```sh
echo 'x=$(coproc foo)' | shellcheck -s bash -f gcc -
```

**You get**

```
-:1:1: warning: x appears unused. Verify use (or export if used externally). [SC2034]
```

The port prints the same line. `` x=`coproc { :; }` ``, `echo $(coproc x)`,
`x=${ coproc foo; }`, `x=$(foo | coproc bar)`, `x=$(source /dev/null)`,
`x=$(a | ! b)` and `shellcheck -x` on a file holding `` echo `. ./lib.sh` `` give
the same output from the oracle and the port.

**Why it crashed.** `checkExpansionWithRedirection` (`Analytics.hs`) passes the
last element of the substituted pipeline to `checkCmd`, which had one equation,
for `T_Redirecting`. A `coproc` (`T_CoProc`), a `source` or `.` command
(`T_SourceCommand`) or a negated command (`T_Banged`) matched nothing, and the
process died with `Non-exhaustive patterns in function checkCmd`. [koalaman/shellcheck@<tt>4ca1377</tt>](https://github.com/koalaman/shellcheck/commit/4ca1377cb453f767a2ab152a301598ec1febcf7b)
adds `checkCmd _ _ = return ()`.

`sources_read_inside_sub_parsed_fragments_are_listed` in `checker.rs` holds the
`source` scripts.

---

### 5. A `$'\U110000'` escape crashes ShellCheck

**Reproduce**

```sh
printf "%s" "\$'\\U110000'" | shellcheck -
```

**You get**

```
shellcheck-oracle: Uncaught exception ghc-internal:GHC.Internal.Exception.ErrorCall:

Prelude.chr: bad argument: 1114112
```

Nothing else: no diagnostics, no JSON with `--format=json1`, exit status 1.
`$'\UFFFFFFFF'` does it too, and so does the escape in any position: a command
name, `printf $'\U110000' foo`, `[ $'\U110000' = x ]`, `x=$'\U110000'`,
`IFS=$'\U110000'`, or concatenated with a quoted string.

**What the shell does**

```
$ bash -c "printf '%s' \$'\U110000' | xxd | head -1"   # bash prints the bytes and exits 0
```

bash accepts the escape; it is out of Unicode range, so bash emits it as raw
bytes rather than refusing the script.

**What's wrong.** This is a crash, not a diagnostic, and it takes the whole
invocation with it. `shellcheck *.sh` prints the files it reached first and then
dies. With `--format=json1` there is no output at all, so an editor integration
or a CI step consuming JSON sees an empty answer rather than an error it can
report. Exit status 1 is indistinguishable from "found problems".

**Why.** `decodeEscapes` in `ASTLib.hs` builds the character with `chr` on
whatever `readHex` returns. `chr` is partial — it rejects anything above
`0x10FFFF` — and nothing bounds the escape's value first. `\u` cannot reach the
limit with four digits, so only `\U` is affected.

**Port.** The port does not crash: `char::from_u32` declines the value and the
escape contributes nothing, so `$'\U110000'` reads as an empty string (SC2286).
That is a deviation with no oracle to compare against, and the surrogate
escapes `$'\uD800'`/`$'\uDFFF'` are the same story in reverse —
Haskell's `chr` accepts a surrogate where Rust's `char` cannot hold one, so the
port drops the character and the oracle keeps it. Found by the adversarial
verifier for the ANSI-C decoder, not by the fuzzer, which does not invent
`$'\x..'`.

A crash leaves no oracle output, so the conformance harness records it apart
from the sanctioned deviations. `Oracle::check` re-runs a batch one script at a
time when the oracle dies, so one crashing input costs its own answer and not
the other 199's. `gate` and `fuzz` fail on a script without an answer, except
for this crash and the one of item 10. `unanswered.rs` holds both as classes:
ShellCheck ended with status 1, the script holds the spelling, and ShellCheck
answers once only the spelling is replaced. Both runs then print
`known ShellCheck crash [escape-above-unicode]: N inputs not compared`.

---

### 10. `exit ""` and `return ""` crash ShellCheck

**Reproduce**

```sh
printf 'exit ""\n' | shellcheck -s bash -f gcc -
printf 'f() { return ""; }\n' | shellcheck -s bash -f gcc -
printf 'f() { return ""; }\n' | shellcheck -s dash -f gcc -
```

**You get**

```
shellcheck-oracle: Uncaught exception ghc-internal:GHC.Internal.Exception.ErrorCall:

Prelude.read: no parse
```

for each of the first two, with exit status 1, and nothing at all with exit
status 0 for the third. `exit ""` crashes with `-s sh`, `bash`, `dash`, `ksh`
and `busybox`. `return ""` crashes with `-s sh`, `bash` and `busybox`, and
gives no diagnostic with `-s dash` and `-s ksh`. `exit ''` is the same input.

**What the shell does**

```
$ bash --version
GNU bash, version 5.3.20(1)-release (x86_64-pc-linux-gnu)
$ bash -c 'exit ""'; echo "exit status $?"
bash: line 1: exit: : numeric argument required
exit status 2
$ bash -c 'f() { return ""; }; f'; echo "return status $?"
bash: line 1: return: : numeric argument required
return status 2
```

**What's wrong.** A crash, as in item 5, on a status that bash rejects and that
SC2242 and SC2152 exist to report.

**Why.** `returnOrExit` in `Checks/Commands.hs` classifies the argument:

```haskell
    properties t =
        case literal t of
            '-':s | all isDigit s -> (True, True, False)
            s | all isDigit s -> (False, (read s :: Integer) >= 256, False)
            _ -> (False, False, True)
```

`all isDigit ""` is `True`, so the empty literal takes the second equation, and
`read ""` has no parse. The tuple is lazy: the read runs only when a guard
asks for `isOutOfRange`. Every `exit` asks (`_ | isExit && isOutOfRange`), as
do `Sh`, `Bash` and `BusyboxSh` for `return`. `Dash` asks only `isNegative`, and
`Ksh` asks nothing, so `return ""` there falls through to `return ()`.

**Port.** The port reports the argument as not a number where upstream
crashes: SC2242 for `exit ""` in every dialect, and SC2152 for `return ""` in
`sh`, `bash` and `busybox`:

```
-:1:6: error: Can only exit with status 0-255. Other data should be written to stdout/stderr. [SC2242]
```

With `-s dash` and `-s ksh`, `return ""` gives nothing, as upstream gives
nothing. The harness counts the crashing inputs under
`known ShellCheck crash [empty-exit-status]`, as for item 5.

---

### 11. A here document with a partly quoted word never ends

**Reproduce**

```sh
printf "cat <<'a'b\nhello\nab\necho \$undefined\n" | bash; echo "bash: $?"
printf "cat <<'a'b\nhello\nab\necho \$undefined\n" | shellcheck -s bash -
```

**What the shell does**

```
hello

bash: 0            # the shell removes the quotes, so the line `ab` ends the document
```

**You get**

```
-:1:1: note: The mentioned syntax error was in this simple command. [SC1009]
-:1:5: error: Couldn't parse this here document. Fix to allow more checks. [SC1073]
-:1:7: error: Couldn't find end token `'a'b' in the here document. [SC1044]
-:5:1: error: Here document was not correctly terminated. Fix any mentioned problems and try again. [SC1072]
```

**Why.** `unquote` in `readHereDoc` removes quotes only when the word starts and
ends with the same one. The end token of `<<'a'b` stays `'a'b`, and no line
matches it.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. The
harness asks the oracle about the same script with the word in one pair of quotes,
and sanctions the difference only when all findings are equal. Where a
line equals the word without its quotes, that line ends the document and the
shell does not expand the body:

```
-:4:6: warning: undefined is referenced but not assigned. [SC2154]
-:4:6: note: Double quote to prevent globbing and word splitting. [SC2086]
```

Where neither end token has a line, upstream's stays in the messages. A script that
still does not parse gets upstream's comments, as in item 2.

**A line with the quotes of the word.** Upstream ends the document at a line `'a'b`.
The shell reads on:

```sh
printf "cat <<'a'b\nhello\n'a'b\necho 'open\n" | bash
printf "cat <<'a'b\nhello\n'a'b\necho 'open\n" | shellcheck -s bash -
```

bash 5.2.21 warns ``here-document at line 1 delimited by end-of-file (wanted `ab')``,
and dash says nothing. Both print the text to the end, with `'a'b` and `echo 'open`,
and end with 0. ShellCheck takes the text for a command:

```
-:4:1: note: The mentioned syntax error was in this simple command. [SC1009]
-:4:6: error: Couldn't parse this single quoted string. Fix to allow more checks. [SC1073]
-:5:1: error: Expected end of single quoted string. Fix any mentioned problems and try again. [SC1072]
```

The port looks for `ab` and says that it is missing, as both tools do for `<<'ab'`:

```
-:1:1: note: The mentioned syntax error was in this simple command. [SC1009]
-:1:5: error: Couldn't parse this here document. Fix to allow more checks. [SC1073]
-:1:7: error: Couldn't find end token `ab' in the here document. [SC1044]
-:5:1: error: Here document was not correctly terminated. Fix any mentioned problems and try again. [SC1072]
```

Where a line `ab` comes later, the port goes on after it, and its comments are its own,
also when the script stops there. The class is the same one, with the same twin.
Without an end the twin changes the word that SC1041, SC1043 or SC1044 names, or the
one behind the `<<` in the index of `((a[..] = 1))`, where neither tool gives one of
these. The quotes can make that word longer. Where a line `\EOF` ends `<<\\EOF` below a
line `EOF`, there is no twin, and the script counts as a divergence.

**Bytes that are not UTF-8.** `<<$'\xff\uFFFD'` needs a byte that no line of a parsed
script holds, so no line ends it. A line of two U+FFFD characters does not.

**The same with Windows line endings.** A script with a carriage return before
each line feed has this difference for every quoted word:

```sh
printf "cat <<'EOF'\r\nhi\r\nEOF\r\necho \$undefined\n" | shellcheck -s bash -
```

bash and dash end the document at the line `EOF` and print `hi`. ShellCheck
prints:

```
-:1:1: note: The mentioned syntax error was in this simple command. [SC1009]
-:1:5: error: Couldn't parse this here document. Fix to allow more checks. [SC1073]
-:1:7: error: Couldn't find end token `'EOF'\r' in the here document. [SC1044]
-:1:12: error: Literal carriage return. Run script through tr -d '\r' . [SC1017]
-:5:1: error: Here document was not correctly terminated. Fix any mentioned problems and try again. [SC1072]
```

`readToken` adds the carriage return to the word before `unquote` looks at both
ends of it, so the quotes stay. The port reports the carriage return and goes on:

```
-:1:12: error: Literal carriage return. Run script through tr -d '\r' . [SC1017]
-:4:6: warning: undefined is referenced but not assigned. [SC2154]
-:4:6: note: Double quote to prevent globbing and word splitting. [SC2086]
```

Both tools end `<<\E\OF` with a carriage return where the shell does. So the twin
has backslashes in place of the quotes, and the columns stay the same. An empty
word, one with a backslash of its own, and one with too few quotes for the
backslashes it needs have no twin and count as a divergence.
The evidence is the oracle's answer on the twin alone. The shell can still refuse the
script for another carriage return, such as the one after `f() {`.

---

### 12. A here document whose word has an escaped backslash or a line continuation never ends

**Reproduce**

```sh
printf 'cat <<\\\\EOF\nhello\n\\EOF\necho $undefined\n' | bash; echo "bash: $?"
printf 'cat <<\\\\EOF\nhello\n\\EOF\necho $undefined\n' | shellcheck -s bash -
printf 'cat <<EO\\\nF\nhello\nEOF\necho $undefined\n' | bash; echo "bash: $?"
printf 'cat <<EO\\\nF\nhello\nEOF\necho $undefined\n' | shellcheck -s bash -
printf 'cat <<EOF\\\n | tr a-z A-Z\nhello\nEOF\necho $undefined\n' | bash; echo "bash: $?"
printf 'cat <<EOF\\\n | tr a-z A-Z\nhello\nEOF\necho $undefined\n' | shellcheck -s bash -
```

The three scripts are `cat <<\\EOF` with the end line `\EOF`, `cat <<EO\` with `F` on
the next line, and `cat <<EOF\` with ` | tr a-z A-Z` on the next line.

**What the shell does**

```
hello

bash: 0            # `\\` is one backslash, so the line `\EOF` ends the document
hello

bash: 0            # the shell joins the two lines, so the word is `EOF`
HELLO

bash: 0            # the line continuation is no part of the word
```

dash prints the same.

**You get**

```
-:1:1: note: The mentioned syntax error was in this simple command. [SC1009]
-:1:5: error: Couldn't parse this here document. Fix to allow more checks. [SC1073]
-:1:7: error: Found 'EOF' further down, but not on a separate line. [SC1041]
-:1:7: error: Close matches include '\\EOF' (!= 'EOF'). [SC1042]
-:5:1: error: Here document was not correctly terminated. Fix any mentioned problems and try again. [SC1072]
```

```
-:1:1: note: The mentioned syntax error was in this simple command. [SC1009]
-:1:5: error: Couldn't parse this here document. Fix to allow more checks. [SC1073]
-:1:7: error: Couldn't find end token `EO\nF' in the here document. [SC1044]
-:6:1: error: Here document was not correctly terminated. Fix any mentioned problems and try again. [SC1072]
```

```
-:1:1: note: The mentioned syntax error was in this simple command. [SC1009]
-:1:5: error: Couldn't parse this here document. Fix to allow more checks. [SC1073]
-:1:7: error: Found 'EOF\n' further down, but not on a separate line. [SC1041]
-:6:1: error: Here document was not correctly terminated. Fix any mentioned problems and try again. [SC1072]
```

**Why.** `unquote` in `readHereDoc` takes every backslash out of a word that is
not in one pair of quotes, so `\\EOF` becomes `EOF`. A line continuation in the
word, or right after it, is part of what `readNormalWord` reads. `unquote` removes
its backslash and keeps the line feed, and no line holds a line feed.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`, with a
twin of the script as in item 11. An escaped backslash leaves no room for the
quotes, so the twin has the end token without its backslashes, in the word and
on the line that ends the document: `cat <<'EOF'` and `EOF`. The twin of a word
with a line continuation has the two lines as one, and the harness puts each
finding of the oracle back where it stands in the script before it compares.
The port gives, for the first script and for the other two:

```
-:4:6: warning: undefined is referenced but not assigned. [SC2154]
-:4:6: note: Double quote to prevent globbing and word splitting. [SC2086]
```

```
-:5:6: warning: undefined is referenced but not assigned. [SC2154]
-:5:6: note: Double quote to prevent globbing and word splitting. [SC2086]
```

The third script also gets SC2018 and SC2019 for `tr a-z A-Z`.

---

### 13. A here document that backticks leave open takes the lines below them

**Reproduce**

```sh
printf 'x=`cat <<E`\nvar=1\nE\necho "$var" "$x"\n' | dash; echo "dash: $?"
printf 'x=`cat <<E`\nvar=1\nE\necho "$var" "$x"\n' | shellcheck -s sh -
printf 'echo `cat <<E` one\necho two\n' | dash; echo "dash: $?"
printf 'echo `cat <<E` one\necho two\n' | shellcheck -s sh -
```

**What the shell does**

```
dash: 3: E: not found
1 
dash: 0            # the document ends where the backticks close, so `var=1` is a command
one
two
dash: 0            # no line ends the document, and the script runs
```

bash prints the same, and before it
``warning: here-document at line 1 delimited by end-of-file (wanted `E')``. ksh93
1.0.4, busybox sh 1.35 and zsh 5.9 print it without the warning. mksh and lksh R59
stop at the first line of each script with `here document 'E' unclosed`. oksh 7.8,
loksh 7.8, posh and yash refuse the command in the backticks, say that the document
is missing, and run the lines below.

**You get**

```
-:1:3: note: Use $(...) notation instead of legacy backticks `...`. [SC2006]
-:4:7: warning: var is referenced but not assigned. [SC2154]
```

```
-:1:7: note: The mentioned syntax error was in this simple command. [SC1009]
-:1:11: error: Couldn't parse this here document. Fix to allow more checks. [SC1073]
-:1:13: error: Found E further down, but with wrong casing. [SC1043]
-:3:1: error: Here document was not correctly terminated. Fix any mentioned problems and try again. [SC1072]
```

**Why.** `readBackTicked` parses the text between the backticks with `subParse`,
which changes the input and the position and keeps the user state. The here
documents still to read are in that state. A `<<E` with no line feed after it in
the backticks is still to read when they close, and `linefeed` reads it at the
next line feed of the script. So the lines below are its body: `var=1` assigns
nothing in the first script, and the second has no line `E`.

**Port: fixed, not reproduced.** Deviation `here-document-text`. The port
ends the document where the backticks close:

```
-:1:3: note: Use $(...) notation instead of legacy backticks `...`. [SC2006]
```

```
-:1:6: warning: Quote this to prevent word splitting. [SC2046]
-:1:6: note: Use $(...) notation instead of legacy backticks `...`. [SC2006]
```

The harness asks the oracle about a twin of the script that has the end token on
a line of its own before the closing backtick: ``x=`cat <<E``, `E`, `` ` ``. dash
and bash run the twin as they run the script. The port must find in the twin what
it finds in the script, the oracle must not, and the two answers for the twin
must be equal or differ for another class. Where the oracle refuses the twin and
the port does not, it must have refused the script too, and what else it finds
there the port must find. A refusal says nothing of the rest of a script.

The oracle reads no end token after text in the backticks that it does not parse,
as in ``x=`cat <<E)` ``. For that the harness asks about a second twin, with the
end token below the line of the closing backtick, where the oracle starts the
body. The oracle's answer for that twin must equal the port's for the script.

The oracle must read each end token of a twin as the end of a here document. For
that the harness asks about the twin with a space after each of them. The oracle
gives SC1118, "Delete whitespace after the here-doc end token", there and only
there. In ``x=`cat <<E``, `E`, `` ` `` the document has its end. One more `E` is a
command, text in quotes or the body of another document, and gets no SC1118.

SC1118 says that a here document ends at the line, and not which one. In
``x=`cat <<E``, `E`, `` `; cat <<E `` one more `E` ends the second document. So the
class explains nothing where another document with the same end token starts before
the added line and does not end before this one starts. Where the oracle does not
read one of the added lines as an end, the class needs end tokens that all differ.

The oracle can read a here document that the port does not, as in the argument of
`trap`. So the harness asks where a document ends with `< ` in place of each such `<<`.
ShellCheck ends a document with the word `<<\\E` at `E`, and the class explains
nothing for an end token `E` beside it. Some scripts with an open document and a second
one with its end token count as a difference for all that.

The findings to explain must be those that each tool gives when the harness asks it
about the script again. So a refusal of a twin by the oracle explains none that the
port does not give for the script. A shifted or an added finding on either side breaks the
sanction. The class covers the shells that read the document as the port does: sh,
dash, bash, ksh, busybox sh and zsh. In a script for mksh, oksh, loksh, posh or
yash the port is wrong, and the difference counts. It counts for the shells that
were not run too: osh, brush, bosh, FreeBSD sh and NetBSD sh. Both tools read a
script with another name in the shebang, such as `#!/bin/lksh`, as bash. That is no
evidence for its shell, so the difference counts there. A script that names no shell
is bash to both.

The port keeps an error of ShellCheck for a document whose body starts inside the
backticks and has no end there, as in ``x=`cat <<E``, `hi`, `` ` ``. Both give
SC1044 and refuse the script. dash, bash, ksh93, busybox sh and zsh end that
document where the backticks close too, and bash warns.

A here document in the argument of `trap`, as in `trap "cat <<E" EXIT`, is read
the same way by ShellCheck and has no class: the difference counts.

---

### 14. A here document starts at a line feed inside `$((..))`

**Reproduce**

```sh
printf 'cat <<E $(( 1 +\n 2 ))\nhi\nE\necho "$1"\n' | dash; echo "dash: $?"
printf 'cat <<E $(( 1 +\n 2 ))\nhi\nE\necho "$1"\n' | shellcheck -s sh -
printf 'cat <<E; (( x = 1 +\n 2 ))\nhi\nE\necho "$x"\n' | bash; echo "bash: $?"
printf 'cat <<E; (( x = 1 +\n 2 ))\nhi\nE\necho "$x"\n' | shellcheck -s bash -
```

**What the shell does**

```
cat: 3: No such file or directory

dash: 0            # ` 2 ))` ends the arithmetic, `hi` is the body, and `echo` runs
hi
3
bash: 0
```

bash prints the same as dash for the first script. dash reads `((` as two
subshells and refuses the second script, as ShellCheck does. ksh93 1.0.4, mksh
R59, oksh 7.8, loksh 7.8 and zsh 5.9 read both scripts as bash does. busybox sh 1.35,
posh and yash read them as dash does. osh, brush, bosh, FreeBSD sh and NetBSD sh were
not run. The port reads a script for them as one for bash (osh and brush) or sh.

**You get**

```
-:1:9: error: Couldn't parse this $((..)) expression. Fix to allow more checks. [SC1073]
-:1:9: note: The mentioned syntax error was in this $((..)) expression. [SC1009]
-:5:6: error:  Fix any mentioned problems and try again. [SC1072]
```

```
-:1:10: error: Couldn't parse this ((..)) command. Fix to allow more checks. [SC1073]
-:1:10: note: The mentioned syntax error was in this ((..)) command. [SC1009]
-:5:6: error:  Fix any mentioned problems and try again. [SC1072]
```

**Why.** `linefeed` reads the here documents that wait wherever the parser reads
a line feed, and the spacing inside arithmetic reads one. The body then starts
with ` 2 ))`, runs to the line `E`, and nothing closes the `$((`. `readAmbiguous`
tries arithmetic, then `$( (`, then arithmetic again, and `try` gives each attempt
the same documents to read. The message of SC1072 is empty.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. The port
first reads `$((` to its `))` and leaves the document for the line feed after it.
For bash and ksh it reads `((` so too. Both scripts above then give nothing. Where the arithmetic does not
close that way, and where the script parses in neither reading, the port reads as
upstream does and gives upstream's comments, as in item 2: `cat <<E $((` with
nothing below it gives SC1044 and "Here document was not correctly terminated."

The port keeps an error of ShellCheck for other forms with a line feed inside while
a document waits, such as `for ((i=0;`, `$[ 1 +`, `$(echo -`, `<(echo a` and
`[[ a == @(a|` on the line of the `<<E`. The same goes for a `$((` that is no
arithmetic, as in `$((echo a)`, `(echo b))`, and for arithmetic with a here document
of its own, as in `$(( 1 + $(cat <<F`. bash runs all of them, and both tools refuse
them.

The harness asks the script's own shell with `-n`, and the oracle about the same
script with a space for each such line feed: `cat <<E $(( 1 +  2 ))`. The space
means the same there, and no body starts in it. The shell must accept the script.
The port's findings on that twin must be its findings on the script, moved to the
joined line, and the oracle's findings on the twin must equal them or satisfy
another class. A line feed in something else inside the parentheses, such as
`$(echo 2`, `echo 3)`, can end a command, so such a script has no twin and the
difference counts. It counts too in a script for a dialect beyond upstream's: bash
accepts scripts that mksh, oksh and loksh refuse, such as one with `for ((`. A
machine without ksh or busybox has no answer for a script for that shell.

A line of the arithmetic can be the end token itself, as in `cat <<E; echo $(( 1 +`,
`E`, `))`. ShellCheck ends the document there, reads the rest otherwise and does not
refuse the script. No class covers that: the difference counts.

---

### 16. A function body without braces does not parse

**Reproduce**

```sh
cat > body.sh <<'EOF'
f() case $1 in
  a) echo ok ;;
esac
f a
echo $undefined
EOF
bash body.sh; dash body.sh; shellcheck -s bash body.sh
printf 'f() (( 2 > 1 ))\nf && echo yes\n' | bash
printf 'f() (( 2 > 1 ))\nf && echo yes\n' | shellcheck -s bash -
```

**What the shells do.** Both print `ok`. POSIX has any compound command as the
body of a function. Bash takes `if`, `while`, `until`, `for`, `case`, `select`,
`[[ .. ]]` and `(( .. ))` there, also after the keyword `function`. Dash takes
the first five, and has no such keyword. The second script prints `yes`: bash
reads arithmetic, and two subshells only where the text is none. ksh93 (93u+m 1.0.8)
does as bash, but takes only a group behind `function f`. busybox 1.36.1 does as dash,
and has the keyword.

**You get**

```
-:1:1: error: Couldn't parse this function. Fix to allow more checks. [SC1073]
-:1:5: error: Expected a { to open the function definition. [SC1064]
-:1:5: error:  Fix any mentioned problems and try again. [SC1072]
```

```
-:1:10: warning: This is a file redirection. Was it supposed to be a comparison or fd operation? [SC2210]
```

**Why.** `readFunctionDefinition` looks for a `{` or a `(`, and then reads
`readBraceGroup <|> readSubshell`.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. The port
reads what bash takes for bash, what dash takes for `sh` and `dash`, and what ksh93
and busybox take for those two. It keeps upstream's error for the bodies that
bash refuses, such as `f() echo`, `f() [ a = b ]` and `f() ! true`, which dash
partly takes. The same goes for a function right after `coproc`, where bash takes none.
A script that still does not parse gets upstream's comments, as in item 2.

Dash wants `do` and `done` in a loop, and has no `for ((;;))` and no `select`:

```
$ printf 'f() if :; then for i in 1; { :; }; fi\n' | dash -n
dash: 1: Syntax error: "{" unexpected (expecting "do")
```

Upstream reads these loops for every dialect. In `sh`, `dash` and `busybox` the port refuses a body
that has one where dash does, at the `{`, at any depth and also in a command
substitution. Upstream blames the start of the body, so that is the class
`later-parse-stop`. The port reads a loop outside such a body as upstream does.

The body gets the findings that it would get between braces. So SC2264 does not
warn of `f() for i in "$@"; do f; done`: without arguments, the loop runs nothing.
A redirection behind the body counts as outside the function, as
upstream reads one behind a `}`. The shells open it at each call, so both tools lack
SC2120 for `f() { echo; } >"$1"; f`, and the port also lacks it without braces.

The harness asks the shell that the port checks the script as whether it accepts
the script. A script that sets `extglob` gets that option there, if bash certainly
runs `shopt -s extglob` above the first extended glob. The harness accepts only this:

- The option stands alone on its line. Each line above it is empty, a comment, `set`
  with options such as `-e` or `-o pipefail`, `shopt` with options such as `nullglob`,
  or an assignment of plain text or `"$IFS"`. Any other command there could stop bash,
  as `eval "$x"`, a trap, an alias or an unset variable can.
- No other text names `extglob` or posix mode, and `shopt` stands only where it is a
  command. That goes for comments too.
- The whole text of an `eval` is one assignment. A `trap` for `DEBUG`, `ERR` or
  `RETURN` and each `shopt` have no expansion.
- The script has no no-break space, carriage return or other such character, which the
  parser reads in another way than bash.

A sourced file, a value in that assignment, or a command whose own name comes from
variables or escapes could still undo the option, and the harness does not look at
that. `-n` runs no `alias` either, so a script that has aliases and switches
them on is never explained in this way.

The shell also runs a function with a body of the same kind. The harness then asks
the oracle about the same script with `{` before the body and `; }` behind it. The
port's findings on that twin must be its findings on the script, moved by the added
text. The oracle's findings on the twin must equal them or satisfy another class.
What the oracle finds in the script beside the refusal and its advice there (SC1064,
and for `((` also SC1036, SC1044, SC1065 and SC1141), the port must find too. Where
the oracle refuses nothing, as for `f() (( 2 > 1 ))`, its findings must be the ones
that it gives when asked again about the script. A finding on a whole loop also spans
a comment behind it. The twin has none there, so that difference counts.

---

### 17. A test whose operator comes from an expansion does not parse

**Reproduce**

```sh
cat > operator.sh <<'EOF'
code=0; cop=-eq
[ $code $cop 0 ] && echo equal
echo $undefined
EOF
bash operator.sh; dash operator.sh; shellcheck -s bash operator.sh
```

**What the shells do.** Both print `equal`. `[` is an ordinary command, and gets
its operator after the expansion. This also holds for `[ $op x ]`,
`[ ! -$op x ]` and `[ "$a" "$@" ]`. In `[[ 1 $cop 1 ]]` the operator is part of
the grammar, and bash refuses it: `conditional binary operator expected`.

**You get**

```
-:2:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:2:9: error: Expected test to end here (don't wrap commands in []/[[]]). Fix any mentioned problems and try again. [SC1072]
```

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. For
bash, `sh` and `dash`, the port reads such a test as a command with the name `[`,
so SC2086 and SC2154 look at each word. It does so only where the words make a
test: `$op`, `"$op"` or `-$op` is the second of three words or the first of two,
after any `!`, between any `-a` and `-o`. Where upstream is right to refuse, the
port gives upstream's error and reads on (`read-on-after-a-test`): `[ $a eq 0 ]`, `[ -f $a $b ]`, `[ $a/x $b ]`, and
`[ grep $x file ]`, which is a command between brackets.

The harness asks as in item 16. The twin has `command ` before the `[`, which
upstream then reads as a command too. In `[ $op /bin ]`, upstream's SC1076
(*"Trying to do math?"*) counts as part of the refusal.

---

### 18. Two kinds of assignment in arithmetic are read as subshells

**Reproduce**

```sh
cat > arithmetic.sh <<'EOF'
n=dict; i=1
((${n}_list[i]=(i>=2?i:3)+1))
echo $undefined
EOF
bash arithmetic.sh; shellcheck -s bash arithmetic.sh
printf 'n=dict\n((${n}_list[1]=3))\n' | shellcheck -s bash -
printf 'a=1\n((a?a=0:1))\necho $a\n' | bash
```

**What the shells do.** Bash expands the text and then evaluates it, so
`${n}_list[i]` and `a${n}` name a variable. It reads the middle of `a ? b : c` as
if it stood in parentheses, with assignments and commas, and the last script
prints `0`. Dash also takes the assignment, without the comma, and has no arrays.

**You get**

```
-:2:1: error: Couldn't parse this ((..)) command. Fix to allow more checks. [SC1073]
-:2:1: note: The mentioned syntax error was in this ((..)) command. [SC1009]
-:2:12: error:  Fix any mentioned problems and try again. [SC1072]
```

Without parentheses inside, upstream can read the same command as a subshell in a
subshell, and says so for the second and third script:

```
-:2:1: error: Shells disambiguate (( differently or not at all. For subshell, add spaces around ( . For ((, fix parsing errors. [SC1105]
-:2:3: error: This is interpreted as a command name containing '='. Bad assignment or comparison? [SC2276]
-:2:3: warning: This is a glob used as a command name. Was it supposed to be in ${..}, array, or is it missing quoting? [SC2211]
```

**Why.** `readExpansion` has no array index, `readVariable` ends at a `$`, and
the middle operand of `?:` is `readTrinary`, which has no assignment.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. The port
reads an index after `${n}`, `$n` or `${n}_list` for bash and ksh, and a name with an
expansion in it for every shell. It reads an assignment in the middle of `?:` for
every shell, and a comma there for bash and ksh. `$n[0]` keeps SC1087, which asks
for braces.

Both shells refuse an assignment in the middle to anything but a variable:

```
$ printf ': "$((1 ? (2 + 3) = 4 : 5))"\n' > t; bash t; dash t
t: line 1: 1 ? (2 + 3) = 4 : 5: attempted assignment to non-variable (error token is "= 4 : 5")
t: 1: arithmetic expression: expecting ':': "1 ? (2 + 3) = 4 : 5"
```

The port reads every operand of an assignment and gives SC9004 where the shell of the script
refuses it, as for `5 = 1`, `b + a = 1` and `$# = 1`. Upstream gives SC1102 or SC1105 and calls the
expression a subshell. The port takes `$a = 1`, as the value can be a name. SC9004 follows a table of
57 expressions that ran in 34 versions of the shells: `(a) = 1` is fine in zsh, mksh, oksh, loksh,
yash and posh, and `a ? 1 : c = 2` in ksh93 and bosh.

The port reads each index as arithmetic. So it gives SC2154 for the `key` of
`${n}_map[key]` also where that is an associative array: the script does not say
which variable `${n}_map` names.

The harness asks as in item 16. The twin has `${n}_list$((i))` for
`${n}_list[i]`, `""a${n}` for `a${n}`, and `a ? (b = 1) : c` for
`a ? b = 1 : c`. Upstream reads each of these, and the values it checks are the
same. The shell also runs an assignment to each operand that has one in the middle
of a `?:`, with the name `a` for an expansion in it and 1 for an index. In a
redirection, such as the body of a here document, SC2257 warns of the assignment
without parentheses and says nothing of the twin's. That difference counts.

---

### 19. A carriage return in a directive or behind a backslash in `${..}` ends the parse

**Reproduce**

```sh
printf '# shellcheck disable=SC1090\r (note)\necho $undefined\n' | bash; echo "bash: $?"
printf '# shellcheck disable=SC1090\r (note)\necho $undefined\n' | shellcheck -s bash -
```

**What the shell does**

```
bash: 0            # a comment ends at the line feed, so `(note)` belongs to it
```

dash does the same.

**You get**

```
-:1:1: error: Couldn't parse this shellcheck directive. Fix to allow more checks. [SC1073]
-:1:28: error: Literal carriage return. Run script through tr -d '\r' . [SC1017]
-:1:29: error:  Fix any mentioned problems and try again. [SC1072]
```

**Why.** `readAnnotationWithoutPrefix` ends with `linefeed`, which reads an
optional carriage return and then needs a line feed.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. The
port reports each carriage return behind the keys and skips the rest of the line:

```
-:1:28: error: Literal carriage return. Run script through tr -d '\r' . [SC1017]
-:2:6: warning: undefined is referenced but not assigned. [SC2154]
-:2:6: note: Double quote to prevent globbing and word splitting. [SC2086]
```

The harness asks bash and dash whether such a line is a comment, and asks the
oracle about the same script with blanks from the first such carriage return of a line to the
end of it. The other findings must be equal. ShellCheck stops at the first one, so for each later
one the oracle gets the script with blanks up to there.

Such a directive can also stand where no command follows, as in item 20. The port then
gives the SC1123, SC1124 or SC1126 of that item as well:

```sh
printf '{ echo a\n# shellcheck disable=2086\rb\n}\necho $undefined\n' | shellcheck -s bash -
```

bash and dash print `a` and an empty line. ShellCheck prints:

```
-:1:1: note: The mentioned syntax error was in this brace group. [SC1009]
-:2:1: error: Couldn't parse this shellcheck directive. Fix to allow more checks. [SC1073]
-:2:26: error: Literal carriage return. Run script through tr -d '\r' . [SC1017]
-:2:27: error:  Fix any mentioned problems and try again. [SC1072]
```

The port prints:

```
-:2:1: error: ShellCheck directives are only valid in front of complete compound commands, like 'if', not e.g. individual 'elif' branches. [SC1123]
-:2:26: error: Literal carriage return. Run script through tr -d '\r' . [SC1017]
-:4:6: warning: undefined is referenced but not assigned. [SC2154]
-:4:6: note: Double quote to prevent globbing and word splitting. [SC2086]
```

**The same behind a backslash in `${..}`.** The shell removes a backslash before a
line feed. Before a carriage return it keeps both characters:

```sh
printf 'value=x\necho "${value#\\\r}"\necho $undefined\n' | shellcheck -s bash -
```

bash and dash print `x` and an empty line. ShellCheck prints:

```
-:2:6: note: The mentioned syntax error was in this double quoted string. [SC1009]
-:2:7: error: Couldn't parse this parameter expansion. Fix to allow more checks. [SC1073]
-:2:16: error: Literal carriage return. Run script through tr -d '\r' . [SC1017]
-:2:17: error:  Fix any mentioned problems and try again. [SC1072]
```

`readBraceEscaped` tries the same `linefeed` behind the backslash. The port keeps
both characters and goes on:

```
-:2:16: error: Literal carriage return. Run script through tr -d '\r' . [SC1017]
-:3:6: warning: undefined is referenced but not assigned. [SC2154]
-:3:6: note: Double quote to prevent globbing and word splitting. [SC2086]
```

With a line feed behind it, as in a file with Windows line endings, both tools report the
carriage return and then take `\<CR><LF>` for a line continuation. The shells keep all three
characters, and refuse `${\<CR><LF>x}`. SC1017 is the finding for that, on the spot. The other
findings are about the script that is left when its advice is followed, as for each other line
that ends in a carriage return.

The harness asks bash and dash for such an expansion, with and without quotes. The
twin has a vertical tab in place of the carriage return. These scripts have no such
twin, and count as a divergence:

- A finding quotes the text, such as the SC2163 of `export ${\<CR>x?}`.
- The expansion is in backticks, with an escape or a line continuation before it on that line.
  SC1017 names another place there.
- The expansion is in a command that ShellCheck takes for arithmetic, such as
  `((ls "${1#\<CR>}"); ls )`. It gives no SC1017 then.
- A directive disables SC1017 for that command alone. One for the whole script is fine, unless
  the script also has a `\<CR>` outside `${..}`. The port reads an array index without the
  directives, so it still reports the one in `a[${x#\<CR>}]=1`, as both tools do for `a[1\r\n]=1`.
- The expansion is in an array index, and the port reads the index only in part or not at all.
  It then gives no SC1017. That goes for `a[<(echo ${x#\<CR>})]=1`, and for `a[${x#\<CR>}]=1`
  above another syntax error.
- The expansion is in the argument of `trap`. Both tools give its place one column too far to
  the left.
- ShellCheck has another false parse error between two of these places, such as a lone `!`.
- The whole script disables SC1072, and the first place is below a finding of the parser, such as
  the SC1090 of `. $x`.

In both cases the port must give exactly one SC1017 for each place, and none where the
script disables it. ShellCheck must confirm each one. For a place that its answer says
nothing of, the harness asks it about the script with that place alone. There ShellCheck can
stop right behind the place without an SC1017: in an array index in arithmetic, such as
`$((a[${x#\<CR>}]))`, it forgets the report. The harness takes that stop as the answer if the
script has no `disable=`. ShellCheck also reads some text a second way when the first one
fails, as in `$(( a=1 echo ${u:="a"\<CR>} ))`, and stops somewhere else then. That counts as a
divergence.

This says that the shell reads on behind the carriage return, not that it accepts the
whole script. Below that place both tools can refuse the script for another reason, and
then they must do so with the same findings on the twin, or satisfy another class.

A carriage return without a line feed between commands, in a plain comment such as
`# a\rb`, or behind a backslash in double quotes, such as `"a\<CR>b"`, still ends
the parse in both tools. The shell accepts all three, so that is a bug to fix here.

---

### 20. A directive where no command follows ends the parse

**Reproduce**

```sh
printf 'f() {\n  echo a\n  # shellcheck disable=SC2086\n}\nf\necho $undefined\n' | shellcheck -s bash -
printf 'echo a # shellcheck disable=SC2086\necho $undefined\n' | shellcheck -s bash -
printf '{ echo a; } # shellcheck disable=SC2086\necho $undefined\n' | shellcheck -s bash -
```

**What the shell does.** A directive is a comment. bash and dash print `a` and an empty
line for each script.

**You get**

```
-:1:1: note: The mentioned syntax error was in this function. [SC1009]
-:1:5: error: Couldn't parse this brace group. Fix to allow more checks. [SC1073]
-:3:3: error: ShellCheck directives are only valid in front of complete compound commands, like 'if', not e.g. individual 'elif' branches. [SC1123]
-:4:2: error: Unexpected keyword/token. Fix any mentioned problems and try again. [SC1072]

-:1:1: error: Couldn't parse this simple command. Fix to allow more checks. [SC1073]
-:1:8: error: Place shellcheck directives before commands, not after. [SC1126]
-:1:35: error:  Fix any mentioned problems and try again. [SC1072]

-:1:13: error: Parsing stopped here. Mismatched keywords or invalid parentheses? [SC1070]
-:1:13: error: Unexpected tokens after compound command. Bad redirection or missing ;/&&/||/|? [SC1141]
```

The third report does not name the directive.

**Why.** `readAnnotations` reads the directives in front of a command, and that command must
follow. In other places `skipAnnotationAndWarn` gives the warning. Its source says what
happens next: "Due to poor planning, annotations after commands isn't handled well. At the
time this function is used, it's usually too late to skip comments, so you end up with a
parse failure instead."

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. The port says that the
directive is in the wrong place, and goes on:

```
-:3:3: error: ShellCheck directives are only valid in front of complete compound commands, like 'if', not e.g. individual 'elif' branches. [SC1123]
-:6:6: warning: undefined is referenced but not assigned. [SC2154]
-:6:6: note: Double quote to prevent globbing and word splitting. [SC2086]

-:1:8: error: Place shellcheck directives before commands, not after. [SC1126]
-:2:6: warning: undefined is referenced but not assigned. [SC2154]
-:2:6: note: Double quote to prevent globbing and word splitting. [SC2086]

-:1:13: error: Place shellcheck directives before commands, not after. [SC1126]
-:2:6: warning: undefined is referenced but not assigned. [SC2154]
-:2:6: note: Double quote to prevent globbing and word splitting. [SC2086]
```

Such a directive sets nothing. Each one gets one warning, also when several stand in a row:

| The directive stands                                                              | Code   |
| --------------------------------------------------------------------------------- | ------ |
| before `fi`, `then`, `done`, `}`, `)`, `;;`, a function body or another such part | SC1123 |
| behind the `;;` of a branch, or on its own line behind the `in` of a `case`       | SC1124 |
| behind a command, behind `&&`, `\|\|`, `\|`, `!`, `time` or `in`, in `[[ ]]`      | SC1126 |
| at the end of the script                                                          | SC1126 |

Where ShellCheck gives one of these codes, the port gives the same one. Where it gives none, the
port takes the one that fits.

The port parses twice: the first time it finds these directives, and then it reads them as plain
comments. So the other findings are those of a script with a plain comment there. It asks for each
sourced file once and keeps the text for the next time. A pipe has nothing to give then, as in
`. /dev/stdin`, and a file can change.

The harness checks that with the oracle. It asks for the findings on the script with a plain comment
of the same length for each of these directives. The port must give those too, plus the ones on the
directives. For each directive it asks the oracle about the script with that one alone. The warning
must be the oracle's if it has one. What the port says of the keys, such as SC1107 for `foo=bar`,
must be what the oracle says of the same directive in front of a command.

The harness also asks bash and dash whether each `#` starts a comment. Then `&&&` behind it changes
nothing, and neither does a line feed in front of it. That proves nothing where the shell refuses the
script with and without them. Behind `}`, a backslash and a line feed, the
`#` does not start one, and both tools refuse that script.

`-n` accepts any text in an expression, so there these two changes prove nothing. If a `((` or `$((`
is open before the directive, the harness also puts `&&&` before the `#`. The shell must accept the
script without that and refuse it with that, as it does between commands. bash looks into
`$((..) )` only when it runs, so the harness takes the text of a `$(..)` for a script of its own.
Without that proof the difference counts as a divergence. That goes for a directive behind an open
`((` in backticks for bash, in the argument of `trap`, or in a script that the shell refuses.

The harness does not ask whether the shell accepts all of the script. In
`[[ a # shellcheck disable=2086`, a line feed and `]]`, bash reports an error, and both tools accept
that with a plain comment. So the port does so with the directive.

bash reads `((1 + 2 # shellcheck disable=2086`, a line feed and `))` as an expression, and refuses the
`#` when it runs. dash does the same for `$((`. The port gives SC1073, SC1009 and SC1072 there, also
for `((x=1 # shellcheck disable=2086`, which ShellCheck reads as a subshell. A line continuation
between the parentheses changes nothing, as in `(\`, a line feed and `(1 + 2`. bash refuses one
between the two that close a `((..))`, whatever is in there. The body of a function in `((..))` is an
expression for bash too.

For dash and sh, `((` opens two subshells, so the directive is a comment there. For bash it is one if
the parentheses close apart, as in `((echo a # shellcheck disable=2086`, a line feed and `) )`. The
shell counts the parentheses in the comment too. The same goes for `$((` in bash, but not in dash:
dash reads an expression up to the next `))`, and refuses the script with `Missing '))'` if there
is none. In a `$(..)` inside the expression, the `#` starts a comment as everywhere.

The shell does refuse a body with nothing but a directive in it, or an `&&` with only a directive
behind it. Both tools refuse those too, with the same findings. That also goes for these scripts
that the shell accepts, which are bugs to fix here:

- `# shellcheck` without a key, with a value that does not parse such as `disable=foo`, or with other
  words behind the keys, before `fi` and the like or at the end of the script.
- `time -p` with nothing behind it, with or without a directive.

A directive in an array, as in `a=( # shellcheck disable=2086`, does not end the parse. Both tools
take its text for elements of the array. Behind `x=`, ShellCheck reads on and gives a false SC1007, as
if a value stood there. The port does not.

These scripts have no twin, and count as a divergence:

- The directive is in the argument of `trap`, in `$'..'` with a `\n` before it. Both tools give the
  line that it would have if the `\n` were a line feed.
- The directive is before a branch of a `case` in `((..) )`, where ShellCheck stops before it names the
  directive. The port gives SC1124.
- One directive is in backticks, ShellCheck stops at a later one, and a finding of the parser is
  between them, such as the SC1091 of `. ./lib.sh`.
- The whole script disables SC1072, and the directive is below a finding of the parser, such as the
  SC1091 of `. ./lib.sh`. Item 19 has the same limit.

`rshellcheck -a` says nothing of such a directive in a sourced file. ShellCheck and the port keep only
some findings of the parser there. ShellCheck gives SC1094, that the file does not parse. Behind a
compound command it says nothing, and leaves out the rest of the file. A variable that is set there
then gets a false SC2154.

With such a directive in an expression, the port gives SC1094 too, and leaves out the file as the
message says. So a variable that is set there gets SC2154 in both tools, also where bash goes on
behind a `((..))` with an error in it and does set the variable.

---

### 21. A redirection between the brackets of a test ends the parse

**Reproduce**

```sh
cat > port.sh <<'EOF'
PORT=$1
[ "$PORT" -gt 0 2>/dev/null ] && echo $PORT
EOF
bash port.sh 53; dash port.sh 53; shellcheck -s bash port.sh
printf '[ 1>2 ]\n' | shellcheck -s bash -
printf '[ ! ]\n' | shellcheck -s bash -
```

**What the shells do.** Both print `53`. `[` is an ordinary command, and gets its
words without the redirection, wherever that stands. So `[ 1>2 ]` gets no operand:
the shell opens the file `2`, and the test fails. In `[ ! ]`, also with a redirection
behind the `!`, the test is about the text `!` and succeeds. All 34 shells of the
validity matrix that were at hand do the same. In `[[ .. ]]` bash refuses the
redirection.

**You get**

```
-:2:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:2:17: error: Expected test to end here (don't wrap commands in []/[[]]). Fix any mentioned problems and try again. [SC1072]
```

```
-:1:4: error: > is for string comparisons. Use -gt instead. [SC2071]
-:1:4: warning: This expression is constant. Did you forget the $ on a variable? [SC2050]
-:1:5: error: You are missing a required space here. [SC1035]
```

```
-:1:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:6: error: Unexpected . Fix any mentioned problems and try again. [SC1072]
```

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. The port
reads the redirections of `[ .. ]` as those of the command, and `[ 1>2 ]` as an empty
test with SC2212 and SC2210. It keeps upstream's error for a test without its `]`,
for `[[ .. ]]` and for `[ -e f -a ! ]`, which bash refuses when it runs.

A lone `<` or `>` behind an operand is still read as a comparison, as in
`[ a > b ]` and `[ "$a" > 2 ]`, because SC2073 and SC2071 name that mistake. Behind a
whole comparison or a lone `!` it is a redirection.

The harness asks as in item 16. The twin has blanks where the redirection stood, and
the redirection behind the `]`: `[ "$PORT" -gt 0             ] 2>/dev/null`. For
`[ ! ]` it has `[ x ]`. A redirection on another line than the `]` has no twin, so
that difference counts.

---

### 22. A command behind a `return` that fails counts as unreachable

**Reproduce**

```sh
cat > lib.sh <<'EOF'
#!/bin/bash
if [ "$1" ]; then
  return 3 2>/dev/null || exit 3
fi
echo on
EOF
bash lib.sh x; echo $?
bash -c '. ./lib.sh x; echo "sourced $?"'
shellcheck lib.sh
```

**What the shells do.** The first run prints `3`: bash can only return from a function
or a sourced script, says so, and goes on with `exit 3`. The second prints `sourced 3`.
bash 3.2 to 5.3 do so. dash, busybox, ksh93u+m, mksh, oksh, loksh, posh, yash, bosh and
zsh end the script at the `return`.

**You get**

```
-:3:27: note: Command appears to be unreachable. Check usage (or ignore if invoked indirectly). [SC2317]
```

**Port: fixed, not reproduced.** Deviation `return-outside-a-function`. In bash, a
`return` outside a function, a Bats test and a sourced file fails, and what runs only
then is reachable: `return 1 || exit 1`, `if ! return; then exit; fi`. After
`return 0 2>/dev/null || exit 0` nothing runs in either case, so SC2317 stays there. The
command below a plain `return` is reachable in a script with a shebang, which is
meant to be executed. Without one, SC2317 stays.

The harness runs `return 1 2>/dev/null || exit 0` in bash. It asks the oracle about the
script with `false ` for each such `return` and ` ;` for the `||` behind it, so every
finding keeps its place. The port must find there what it finds in the script, and the
oracle must give the port's findings there. On the script itself it may only give more
SC2317.

Three kinds of findings may differ on the twin, if both tools agree about them on the script. SC2151,
SC2152 and SC2341 are about the number of a `return`. SC2317 is about the `echo` of
`return 0 && echo`, which nothing reaches. SC2329 is about a function that nothing uses,
and a script that sources this one can use the function after the `return`.

---

### 23. A word of `[[ .. ]]` that looks like its end or an operator does not parse

**Reproduce**

```sh
cat > words.sh <<'EOF'
a=']]x'
[[ $a == ]]x ]] && echo end
[[ -foo == $a ]] || echo word
echo $undefined
EOF
bash words.sh; shellcheck -s bash words.sh
printf '[[ -foo == $1 ]]\n' | shellcheck -s bash -
printf '[[ ]]x == $1 ]]\n' | shellcheck -s bash -
```

**What the shell does.** Bash prints `end`, `word` and an empty line. For bash only the whole word
`]]` ends the test. A `-foo` that is no operator of bash is a word where a binary operator is behind it.

**You get**

```
-:2:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:2:7: error: Expected another argument for this operator. [SC1027]
-:2:11: error: Unexpected . Fix any mentioned problems and try again. [SC1072]

-:1:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:12: error: Expected test to end here (don't wrap commands in []/[[]]). Fix any mentioned problems and try again. [SC1072]

-:1:1: note: Use 'false' instead of empty [/[[ conditionals. [SC2212]
-:1:6: error: Parsing stopped here. Mismatched keywords or invalid parentheses? [SC1070]
-:1:6: error: Unexpected parameters after condition. Missing &&/||, or bad expression? [SC1140]
```

**Why.** `readCondWord` takes any `]` at the start of a word for the end of the test, and
`readCondUnaryOp` takes any `-` with letters for an operator.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. For bash, the port reads a
word that starts with `]` or `]]` and goes on behind it. It does so where bash takes a word: behind an
operator that bash knows, or as the first word of a test with an operator or the `]]` behind it on the
same line. It reads `-foo` as a word where bash has no such operator and `==`, `-eq` or another binary
operator and its operand are behind it. In all other places upstream's errors stay, also for
`[[ $1 ]]x ]]` and `[[ -e == $1 ]]`, which bash refuses. They also stay for some words that bash takes:
`]]]`, a word behind a `]` with a no-break space, `]]<(a)`, and a single `]`.

The harness asks as in item 16. The twin has a backslash before the `]`, as in `\]]x`, and `""` before
the `-foo`. Upstream reads both, and the values are the same. SC1019, SC1027, SC1033, SC1050 and SC1140
at the test count as part of the refusal.
Upstream reads `]#x` as a `]` and a comment, so there the refusal can also be a missing `then`, `do`,
`done`, `fi` or `}` below the test.

The same is true for a word with another dash than `-`, or with a letter outside ASCII, in `[ ]` too.
`[ – = "$1" ]`, `[ -é = "$1" ]` and `[ — ]` compare or test a text. For `[ -é = "$1" ]`, ShellCheck gives

```
-:1:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:8: error: Expected test to end here (don't wrap commands in []/[[]]). Fix any mentioned problems and try again. [SC1072]
```

and for the other two SC1100. Bash and dash return 0 for `[ -é = -é ] && [ – != — ] && [ –f ]`. The port
reads such a word as an operator only where the shell looks for one, as in `[ "$1" –eq 1 ]` and
`[ –f "$1" ]`, and gives upstream's SC1100, SC2057 or SC2058 there. The twin has `""` before the word.

---

### 24. A coprocess in parentheses does not parse

**Reproduce**

```sh
cat > coproc.sh <<'EOF'
coproc LIST (echo hi)
cat <&"${LIST[0]}"
EOF
bash coproc.sh; shellcheck -s bash coproc.sh
```

**What the shell does.** Bash prints `hi`. It takes any compound command behind `coproc`, with
or without a name, and no function: `coproc f() { :; }` is a syntax error.

**You get**

```
-:1:14: error: Trying to declare parameters? Don't. Use () and refer to params as $1, $2.. [SC1065]
-:2:1: error: Expected a { to open the function definition. [SC1064]
```

**Why.** `readCompoundCommand` tries a function first, so `LIST (` and `coproc (` start one.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. In bash the word before
the `(` is the name of the coprocess, or `coproc` itself. The harness asks as in item 16. The
twin has `coproc ""LIST (echo hi)`, or braces around the body where there is no name.

---

### 25. A quoted closing bracket, or a plain one as operand, ends the parse

**Reproduce**

```sh
cat > quoted.sh <<'EOF'
a=$1
[ "$a" = b "]" && echo $a
EOF
bash quoted.sh b; dash quoted.sh b; shellcheck -s bash quoted.sh
```

**What the shells do.** Both print `b`, and so do ksh and zsh. `[` is an ordinary command that wants
`]` as its last word, and the shell removes the quotes before it runs a command. So `"]"`, `']'` and
`\]` all end the test. In `[ "$a" = "]" ]` and `[ "$a" = ] ]` the first one is not the last word, and is
an operand. Bash, ksh, busybox, mksh and zsh compare only the last word with `]`, and dash its first
character. In `[[ .. ]]` the end is a keyword, and bash refuses a quoted one.

**You get**

```
-:2:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:2:12: error: Expected test to end here (don't wrap commands in []/[[]]). Fix any mentioned problems and try again. [SC1072]
```

**What's wrong.** The parser reads the quoted bracket as one more operand, and takes any plain one for
the end. The rest of the file gets no check.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. The port takes the last word of
`[ .. ]` for its end when it is `"]"`, `']'` or `\]`. For `[[ .. ]]` it still gives upstream's error.

The harness asks as in item 16. The twin has a plain bracket in the same column: `[ "$a" = b   ]`. For
a plain one as operand it is `[ "$a" = "]" ]`.

---

## Consistent but surprising

### 6. An error positioned inside quotes that were never quotes

**Reproduce**

```sh
printf '%s' "[* '" | shellcheck -f gcc -
```

**You get**

```
-:1:1: error: You need a space after the [ and before the ]. [SC1035]
-:1:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:5: error: Expected comparison operator (don't wrap commands in []/[[]]). Fix any mentioned problems and try again. [SC1072]
```

**What the shell does**

```
bash: line 1: unexpected EOF while looking for matching `''
```

bash names the real problem: the quote is never closed. Close it and bash reports
`[*: command not found`, i.e. it never reads `[*` as a test at all.

**What a reader sees.** The input is four characters; the error is at column 5,
i.e. one past the end, and the message asks for a comparison operator at a point
where the user wrote a single quote. The unterminated quote — the thing bash
leads with — is not mentioned.

**Why.** ShellCheck supports quoted test operators (`[ 1 '-eq' 2 ]`) through
`readEscaped`'s `withQuotes`: it consumes the quote and then runs the operator
parser *inside* it. So the `fail "Expected comparison operator"` is positioned
after the opening quote. Reasonable for `'-eq'`; confusing when the quote was
meant as a string or was simply unterminated.

**The same quote with a dash after it.** The operator parser inside the quote
then fails at another place, and the message changes with it:

```sh
printf '%s' "[o '- " | shellcheck -f gcc -
printf '%s' "[o '-o " | shellcheck -f gcc -
printf '%s' "[ 1 '-eq" | shellcheck -f gcc -
```

```
-:1:1: error: You need a space after the [ and before the ]. [SC1035]
-:1:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:6: error: Expected a test operator. Fix any mentioned problems and try again. [SC1072]
```

```
-:1:1: error: You need a space after the [ and before the ]. [SC1035]
-:1:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:7: error: Unexpected operator. Fix any mentioned problems and try again. [SC1072]
```

```
-:1:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:9: error:  Fix any mentioned problems and try again. [SC1072]
```

bash and dash say of each what they say of `[* '`:

```
bash: line 1: unexpected EOF while looking for matching `''
dash: 1: Syntax error: Unterminated quoted string
```

**Port: diverges.** Deviation `unclosed-test-quote`. For all four the port
gives SC1072 at the end of the input, with
`Expected end of single quoted string`. The class takes each of the four
messages of ShellCheck, and only where bash names the quote. Every other
finding is equal, or another class explains it: after `echo $10` on the line
before, the port also keeps SC1037, which is item 9's deviation
`completed-statement-notes`.

---

### 7. Column of a failed multi-character token is where the token started

**Reproduce**

```sh
printf '%s' '((())' | shellcheck -
```

**You get**

```
-:1:5: error:  Fix any mentioned problems and try again. [SC1072]
```

**What a reader sees.** Column 5 is the last `)`, which is a perfectly good
character; the parser actually ran out of input at column 6. Also note the
message is empty — two spaces after `error:` — because the failure carries no
explicit text.

**Why.** Parsec's `tokens` (`string "))"`) reports a mismatch at the position the
string *started*, however far into it the mismatch occurred. The same rule makes
`optional (string "SC")` in a `# shellcheck disable=` directive blame the `S`.

---

### 8. Parser notes are zero-width, at the `$`, not on the thing they describe

**Reproduce**

```sh
printf 'echo $10\n'     | shellcheck -f json1 -
printf 'echo $arr[0]\n' | shellcheck -f json1 -
```

**You get** (relevant fields)

```
SC1037  column 6, endColumn 6     "Braces are required for positionals over 9, e.g. ${10}."
SC2086  column 6, endColumn 8     (the expansion itself)

SC1087  column 6, endColumn 6     "Use braces when expanding arrays, e.g. ${array[idx]} ..."
SC2154  column 6, endColumn 10    (the expansion itself)
```

**What the shell does** — the checks themselves are exactly right:

```sh
bash -c 'set -- A B C; echo "[$10]" "[${10}]" "[${1}0]"'
# [A0] [] [A0]
```

`$10` is `${1}` followed by a literal `0`, never positional parameter 10, which
is what SC1037 says. With no arguments set, `echo $10` prints `0` — the empty
`$1` plus the `0` — which is why it looks like it "worked". SC1087 is the same
story for `$arr[0]`. Nothing about the diagnoses is in question here.

**What a reader sees.** Only the *span*. In a terminal the caret is a single
column under the `$`, while the analysis codes on the same line underline the
whole expansion. Any tool that renders ranges — an editor's squiggle, a diff
view, a fixer — gets a zero-width range for a diagnostic about a
multi-character construct.

**Why, and the case for it.** These are `parseNoteAt pos`, whose `pos` was
captured before the name was read; `parseNoteAt` takes no end position, so start
and end coincide. There is a reading in which the `$` is the *best* single
column to point at: the fix is to insert `{` right there. So this is filed as
surprising rather than wrong — it only bites tools that expect a span to cover
the construct it describes.

---

### 9. A parse note disappears if the parse fails later in the file

**Reproduce**

```sh
printf 'echo $10\n'      | shellcheck -   # SC1037 reported
printf 'echo $10\nif\n'  | shellcheck -   # SC1037 gone
```

**You get**

```
-:1:6: error: Braces are required for positionals over 9, e.g. ${10}. [SC1037]
```

```
-:2:1: error: Couldn't parse this if expression. Fix to allow more checks. [SC1073]
-:3:1: error: Expected a command. Fix any mentioned problems and try again. [SC1072]
```

**What a reader sees.** Line 1 did not change, but the diagnostic about it comes
and goes depending on whether something *further down* the file parses. Fix the
`if` and SC1037 reappears — which reads as flakiness, and makes "did my edit fix
this warning?" unanswerable without looking at the rest of the file.

**Why.** Deliberate: `parseNote` buffers into Parsec's state and is discarded
when the parse fails, while `parseProblem` is emitted unconditionally. The
intent is to avoid drowning a syntax error in notes derived from a
misunderstanding of the code. The cost is that which SC1xxx you see depends on
unrelated lines.

---

### 15. A directive on a command does not silence a syntax error in its backticks

**Reproduce**

```sh
printf 'echo hi\n# shellcheck disable=SC1072,SC1073,SC1009\nx=`'"'"'`\n' | shellcheck -s sh -
printf 'echo hi\n# shellcheck disable=SC1072,SC1073,SC1009\nx=$('"'"')\n' | shellcheck -s sh -
```

The scripts are `echo hi`, the directive, and ``x=`'` `` or `x=$(')`.

**You get**

```
-:3:1: warning: x appears unused. Verify use (or export if used externally). [SC2034]
-:3:4: error: Couldn't parse this single quoted string. Fix to allow more checks. [SC1073]
-:3:4: note: The mentioned syntax error was in this simple command. [SC1009]
-:3:5: error: Expected end of single quoted string. Fix any mentioned problems and try again. [SC1072]
```

and nothing for the second script.

**What a reader sees.** The three codes are disabled on that command and reported
all the same, for backticks and not for `$(..)`. The errors are true: bash says
``unexpected EOF while looking for matching `''`` for both, and dash stops at
both with `Syntax error: Unterminated quoted string`. A directive for the whole
script silences them, but not where the script fails later, as with an `if` on its
last line. The first argument of a `trap`, as in `trap '(' INT`, is read the same
way as backticks.

**Why.** `tryWithErrors` runs the text between the backticks in a parser of its
own and reports its failure with `addParseProblem`, which asks no directive. The
filter for the whole script runs at the end, and only when the script parses.
`$(..)` is parsed in place, where the failure ends the parse and the directives
in scope are asked.

**Port: reproduced.** A user who disabled the three codes on one command gets
them from the port as from ShellCheck. The typed `SyntaxError` of the crate is
there wherever SC1072 is reported, here and elsewhere.

---

## Measuring this: `conformance shells`

The entries above were found one at a time. `conformance shells` measures the
same question in bulk: for every script in the corpus plus generated shell, it
compares each tool's idea of "this parses" (no SC1073/SC1009/SC1072) against the
real interpreter's (`<shell> -n`).

The interpreters are the validity matrix cells in `validity/matrix.toml`, each
run in the same isolated container as `cargo validity` (no network, read-only
root, five-second limit). `--cell <shell>[:<version>]` selects cells the way it
does for `cargo validity`. Per cell the shell's verdict is the cell's `argv`
plus `parse`; the port checks the script as the cell's shell, or as the cell's
`dialect` for an emulation cell such as `zsh --emulate sh`. The oracle's
verdict exists only for cells with a `dialect`; the line for any other cell
says `no upstream dialect`. A `vm = true` cell
prints `vm cell, skipped`; a cell with no image prints `no image`; tcsh prints
`no port dialect`. One line per cell, sorted by shell then version. With
`--cell dash:0.5.12 --cell zsh:5.9 --cell mksh:R59c --iterations 50`:

```
cell                  scripts       rejects-valid     accepts-invalid
dash:0.5.12              2117        28 / o:28         213 / o:213
mksh:R59c                2117        30 / -            112 / -        no upstream dialect
zsh:5.9                  2117        31 / -            141 / -        no upstream dialect
```

After the cells, the same numbers for the host's own interpreters where they
are installed, per upstream dialect: bash, dash for `sh`, **AT&T ksh93** for
`ksh` (not mksh, which is a different shell), and `busybox sh`.

2326 scripts per dialect on the host, port vs oracle:

| dialect | rejects-valid (port / oracle) | accepts-invalid (port / oracle) |
| ------- | ----------------------------- | ------------------------------- |
| bash    | 33 / 33                       | 60 / 61                         |
| sh      | 30 / 30                       | 279 / 280                       |
| ksh     | 37 / 37                       | 82 / 83                         |
| busybox | 30 / 30                       | 253 / 254                       |

**rejects-valid** is the expensive direction: the shell runs the script, the
tool refuses to parse it, and the user gets no analysis at all. The port matches
upstream exactly there, so every one of those is inherited rather than
introduced. The smallest example is `{}` — a valid command word in all four
shells, which both tools reject. Item 2 above is the same shape, and the only
one the port currently fixes.

**accepts-invalid** is a syntax error the tool does not report. The counts are
high for `sh` and `busybox` because ShellCheck deliberately parses bash syntax
in every dialect and reports it as SC3xxx ("In dash, X is not supported")
instead of refusing the file — that is a feature, not a miss, and the number
should be read as "how much bash-only syntax the generator produced", not as a
defect count.

Neither column gates anything yet. They are a baseline: the port must not drift
above upstream in either, and `rejects-valid` is the list to mine for further
sanctioned deviations.

### On real scripts: `--refused-ceiling`

`cargo conformance-real` measures rejects-valid on the pinned repositories, and
there it gates. A script that both tools refuse at the same place is
`identical`, or `sanctioned` where only the parse notes before that place
differ, so the comparison alone never shows it. For each script that the port
does not read to the end, the run asks the shell the script is written for with
`-n`: bash for bash, also with `-O extglob`, and dash for sh and dash. ksh and
busybox answer where they are installed. Bash is asked as well when another shell
refuses the script, because the port reads the syntax of bash in every script:
dash stops at `a=(1 2)`, and the port goes on to the next lines. No shell is asked
for an added dialect or a Bats file, nor when the port can't read a directive at
the top that names a shell. A refused script without an answer fails the run.

`-n` has two limits. It checks the syntax only, so a test that fails when it runs,
such as `[ -z $1]`, counts as accepted: read a new script before raising the
ceiling. And a shell stops at its first error, which need not be where the port
stops. The run names each script that the shells refuse, with the line where the
port stops, for a reader to check.

A shell accepts none of the 8 scripts that the port does not read to the end.
The run fails when the number rises above `--refused-ceiling` in
`.cargo/config.toml`, and prints a note to lower it when the number falls.

## Measuring the typed syntax errors: `conformance syntax-errors`

`cargo conformance-syntax` compares `SyntaxError::stops_the_shell` with the host's
`bash -O extglob -n` on the property scripts and on generated shell. A script can
turn `extglob` on itself, and `-n` doesn't run its `shopt`, so the option is on for
each script. Plain `bash -n` refuses `case a in @(a|b)) :;; esac`, and this run
counts it as read. The run prints the version and the options. It lists each
disagreement by kind, with the shortest scripts first and what bash says about
them. "Bash stops, no error at all" is the list of syntax errors that a user is
not told about.

`--scripts DIR` adds the bash scripts below a directory. Each script on which
bash and the port disagree fails the run. `FALSE STOP` names one that bash
accepts and the port says stops the shell. `MISSED STOP` names one that bash
refuses and the port doesn't say stops the shell:

```sh
cargo conformance-syntax --iterations 9000 --scripts /usr/bin --scripts /usr/share
```

`--seed`, `--iterations` and `--max-findings` work as for `fuzz`.

A script below such a directory that the run leaves out fails nothing: one larger
than 500,000 bytes, one with a NUL byte, and one behind a link or in a directory
that holds no source, such as `.git`. The run prints a count for each reason.

CI runs it on the repositories that `tools/real-scripts.sh` fetches, with
`cargo conformance-syntax --scripts .cache/real-scripts`. It leaves out no bash
script there for its size.

A run without a script, and a directory without a bash script, compared nothing
and ends with an error. So does a run in which bash ends without a verdict, for
example because a signal killed it.

## Reporting upstream

Items 5 and 10 are the ones to report first: both are crashes, both lose the
analysis of every other file in the same invocation, and both produce no JSON
for tooling to read. Both are small fixes upstream, a partial `chr` and a
`read` of an empty string, so they are worth reporting together.
Item 2 is next: bash runs `! # comment`, ShellCheck declares the file
unparseable and checks none of it. Item 1 is a misattributed context on input
that genuinely is a syntax error, and item 3 is a missing hint on a path that
already has the right words for it — both cosmetic next to the crashes and 2.
Those five are worth a bug report against
[koalaman/shellcheck](https://github.com/koalaman/shellcheck). Item 4 is fixed
upstream in v0.12.0.

Items 6–9 are working as designed, or as Parsec dictates. Changing them would
change output that existing users, tests and editor integrations depend on, so
they belong here rather than in an upstream issue.

## SC2164: function-tail directory changes

Rust deliberately warns when a failed `cd` inside a final compound statement can
be followed by another command or loop iteration. Upstream v0.12.0 exempts a
`cd` anywhere inside the statement that ends a function body, and anywhere
inside the statement before a closing bare `return`, `exit`, `return $?` or
`exit $?` (`isLastCommandInFunction` in `Analytics.hs`). It never asks whether
the status of the `cd` reaches that statement's end:

```sh
printf '%s\n' 'f() { if true; then cd /missing; echo continued; fi; }' | shellcheck -s bash -f gcc -
printf '%s\n' 'f() { if true; then cd /missing; echo continued; fi; return; }' | shellcheck -s bash -f gcc -
printf '%s\n' 'f() { cd /abc; return 0; }' | shellcheck -s bash -f gcc -
```

The first two print nothing. The third prints

```
-:1:7: warning: Use 'cd ... || exit' or 'cd ... || return' in case cd fails. [SC2164]
```

**What the shell does**

```
$ bash -c 'f() { if true; then cd /missing; echo continued; fi; return; }; f; echo "status $?"'
bash: line 1: cd: /missing: No such file or directory
continued
status 0
$ bash -c 'f() { cd /missing; return; }; f; echo "status $?"'
bash: line 1: cd: /missing: No such file or directory
status 1
```

**Port: diverges.** Deviation `upstream-function-tail-cd`. The port exempts a
`cd` only when its status reaches the end of the function: the `cd` ends every
enclosing list inside the function body, and in the body its statement is last
or followed only by a bare `return`, `exit`, `return $?` or `exit $?`. The first
two scripts give

```
-:1:21: warning: Use 'cd ... || exit' or 'cd ... || return' in case cd fails. [SC2164]
```

`f() { cd /missing; return; }` and a final `cd` in a status-preserving branch
stay exempt, as upstream has them. So does a `cd` that ends the last command
substitution of a command with assignments only, because that command returns
the status of the substitution:

```
$ bash -c 'f() { x=$(cd /missing); }; f; echo "status $?"'
environment: line 1: cd: /missing: No such file or directory
status 1
$ bash -c 'f() { x=$(cd /missing; pwd); }; f; echo "status $?"'
environment: line 1: cd: /missing: No such file or directory
status 0
```

Dash gives status 2 and 0. The second one gets SC2164.

The substitution can stand in any part of an assignment: `x=${y:-$(cd /missing)}`,
`a[0]=$(cd /missing)` and `a=($(cd /missing))` all return 1 in bash, ksh93 and yash, and so do
the first and the last in zsh. Mksh returns 0 for the array only, so that one gets SC2164 there. In
`a[$(true)]=$(cd /missing)`, the index runs last in bash, zsh and mksh, and first in ksh93.

A redirection that runs a command takes the status in bash, ksh93 and yash, so
the port warns for these three. Dash, busybox, mksh, oksh, loksh, zsh and posh
return the status of the `cd`, and the port is silent for them, as upstream is.
Each of these shells was run at every version in `validity/sources.toml`, and
all versions of a shell give the same status. The output below is of bash
5.2.21, ksh93u+m 1.0.8, yash 2.55, dash 0.5.12, busybox 1.36.1, mksh R59c, oksh
7.9, loksh 7.9, zsh 5.9 and posh 0.14.1:

```
$ bash -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
environment: line 1: cd: /missing: No such file or directory
status 0
$ bash --posix -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
environment: line 1: cd: /missing: No such file or directory
status 0
$ ksh93 -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
ksh93: f[1]: cd: /missing: [No such file or directory]
status 0
$ yash -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
cd: `/missing': No such file or directory
status 0
$ dash -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
dash: 1: cd: can't cd to /missing
status 2
$ busybox sh -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
sh: cd: line 0: can't cd to /missing: No such file or directory
status 2
$ mksh -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
E: mksh: cd: /missing: No such file or directory
status 2
$ oksh -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
oksh: cd: /missing - No such file or directory
status 1
$ loksh -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
loksh: cd: /missing - No such file or directory
status 1
$ zsh -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
f:cd: no such file or directory: /missing
status 1
$ zsh --emulate sh -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
f:cd: no such file or directory: /missing
status 1
$ posh -c 'f() { x=$(cd /missing) >$(echo /dev/null); }; f; echo "status $?"'
posh: cd: /missing - No such file or directory
status 1
```

Backticks, `"${n:-$(echo /dev/null)}"` as the target and `$(true)` in a here
document give the same status in each shell. `sh` is bash on one system and dash
on the next, and bosh, osh, brush, FreeBSD sh and NetBSD sh were not run. For
these the port gives what upstream gives. The table is
`Feature::RedirectionTakesTheStatus`, which the check and the class both read.

A process substitution in the redirection is another case, with a table of its
own, `Feature::ReadSubstitutionTakesTheStatus`. Bash returns the status of
the `cd` for `>( )` at every version. For `<( )` it does so up to 4.4.18, and
returns 0 from 5.0 on:

```
$ bash-4.4.18 -c 'f() { x=$(cd /missing) 2> >(cat >&2); }; f; echo "status $?"'
environment: line 0: cd: /missing: No such file or directory
status 1
$ bash-4.4.18 -c 'f() { x=$(cd /missing) < <(true); }; f; echo "status $?"'
environment: line 0: cd: /missing: No such file or directory
status 1
$ bash-5.2.37 -c 'f() { x=$(cd /missing) 2> >(cat >&2); }; f; echo "status $?"'
environment: line 1: cd: /missing: No such file or directory
status 1
$ bash-5.2.37 -c 'f() { x=$(cd /missing) < <(true); }; f; echo "status $?"'
environment: line 1: cd: /missing: No such file or directory
status 0
$ ksh93 -c 'f() { x=$(cd /missing) 2> >(cat >&2); }; f; echo "status $?"'
ksh93: f[1]: cd: /missing: [No such file or directory]
status 0
$ ksh93 -c 'f() { x=$(cd /missing) < <(true); }; f; echo "status $?"'
ksh93: f[1]: cd: /missing: [No such file or directory]
status 0
```

So the port warns in ksh for both and in bash for neither. It does not know the
version of bash, so for `<( )` it gives what upstream gives. Zsh returns 1 and
busybox from 1.34.1 on returns 2 for both. The other shells that were run refuse
the script.

Upstream's exemption asks for a body in braces. A subshell as the body returns
the status of its last command in the same way, and upstream warns:

```sh
printf '%s\n' 'f() ( cd /missing )' | shellcheck -s bash -f gcc -
```

```
-:1:7: warning: Use 'cd ... || exit' or 'cd ... || return' in case cd fails. [SC2164]
```

```
$ bash -c 'f() ( cd /missing ); f; echo "status $?"'
environment: line 1: cd: /missing: No such file or directory
status 1
$ dash -c 'f() ( cd /missing ); f; echo "status $?"'
dash: 1: cd: can't cd to /missing
status 2
```

The port gives nothing there, as for `f() { cd /missing; }`.

The external oracle is pristine upstream. Rust unit tests and the frozen
snapshot corpus preserve the correction. The differential harness sanctions
only additional SC2164 findings at exact directory-command spans where the AST
proves both upstream's function-tail condition (the last statement, or the
statement before a closing `return` or `exit`) and a subsequent command, loop
iteration (including `select`), non-final pipeline position, negation,
asynchronous execution, command substitution, or case fallthrough. A final
pipeline command propagates its failure and does not earn an extra SC2164
warning. Neither does a command substitution that is the whole value of a lone
assignment, as in `f() { x=$(cd /missing); }`, unless a redirection of that
command runs a command and the two tables above say that it takes the status. The
other way
round, an SC2164 that only upstream gives is sanctioned at the exact span of a
directory command whose status a function with a subshell as its body returns:
every construct between the command and the body is a last list item, the only
command of a pipeline, a branch end of `if`, the right side of `&&` or `||`, a
redirected command, or the lone assignment above. A redirection of that
assignment may run a command only where the two tables say that the status of the
`cd` stays. All remaining diagnostics must agree exactly; other SC2164
differences still fail.

## Follow-up diagnostics

The Unicode arithmetic-dash case now emits SC1100 at the operator and preserves
arithmetic structure. Default checks address interpreter-path typos and
signal-only cleanup traps; clearer fatal parse context remains optional. See
[additional diagnostics](docs/diagnostics.md) for usage, coverage, and limitations.

The `interpreter-path-typo` conformance class permits only added SC9001 findings
reproducible from the shebang alone; all body diagnostics must still match or
independently satisfy another documented class. The rule uses spelling distance
on directory components, not a list of known misspellings.

## October 11 follow-up: stable traps and useful fatal-parser diagnostics

The Rust port intentionally differs from upstream in three additional cases:

- SC2064 is suppressed for simple trap variables whose visible assignments all
  precede registration, with conservative barriers for dynamic shell execution,
  scope changes and implicit writes. The original issue #4 script retains SC9002
  and SC2162 but no longer receives the two unnecessary SC2064 findings.
- An unfinished quoted test operator reports the missing end of the quoted
  string. For `[* '` this replaces the misleading comparison-operator message;
  valid quoted operators still parse normally.
- Parse notes from complete, separated root statements survive a later fatal
  parse. `echo $10` followed by an incomplete `if` retains SC1037. No analysis
  runs on the incomplete AST, and notes inside unfinished compounds or unread
  heredocs are not promoted.

The conformance harness requires that ShellCheck itself gives each added parse
note on the script up to the end of the statement, and Bash syntax-only
confirmation of an unterminated quote for the changed test-operator error. Other
diagnostic differences remain failures.
Seven snapshot inputs change: six retain earlier source-resolution notes and one
identifies the actual unterminated quote at EOF. Zero-width insertion-point spans
remain unchanged. Haskell crashes and valid-Bash negation handling still require
upstream follow-up; no upstream source is patched here.

## SC2064: stable trap variables

Upstream warns on every expansion inside a double-quoted `trap` action, except
a variable that the control flow graph shows readonly at the `trap`
([koalaman/shellcheck@<tt>d8d7251</tt>](https://github.com/koalaman/shellcheck/commit/d8d72516603f9858b036486286647198dbdf24d5),
[koalaman/shellcheck@<tt>d52cd8b</tt>](https://github.com/koalaman/shellcheck/commit/d52cd8bad72e8eb66c4460c166f2604800003a91)):

```sh
printf '%s\n' 'ENGINE=podman; trap "$ENGINE rm -f x" EXIT' | shellcheck -f json1 -
printf '%s\n' 'trap "$x" INT; x=1' | shellcheck -f json1 -
printf '%s\n' 'readonly ENGINE=podman; trap "$ENGINE rm -f x" EXIT' | shellcheck -f json1 -
```

```
{"comments":[{"file":"-","line":1,"endLine":1,"column":1,"endColumn":1,"level":"error","code":2148,"message":"Tips depend on target shell and yours is unknown. Add a shebang or a 'shell' directive.","fix":null},{"file":"-","line":1,"endLine":1,"column":22,"endColumn":29,"level":"warning","code":2064,"message":"Use single quotes, otherwise this expands now rather than when signalled.","fix":null}]}
```

```
{"comments":[{"file":"-","line":1,"endLine":1,"column":1,"endColumn":1,"level":"error","code":2148,"message":"Tips depend on target shell and yours is unknown. Add a shebang or a 'shell' directive.","fix":null},{"file":"-","line":1,"endLine":1,"column":7,"endColumn":9,"level":"warning","code":2064,"message":"Use single quotes, otherwise this expands now rather than when signalled.","fix":null}]}
```

```
{"comments":[{"file":"-","line":1,"endLine":1,"column":1,"endColumn":1,"level":"error","code":2148,"message":"Tips depend on target shell and yours is unknown. Add a shebang or a 'shell' directive.","fix":null}]}
```

**What the shell does**

Early and late expansion print the same action when the variable keeps its
value, and differ once it is reassigned after the trap:

```
$ bash --version
GNU bash, version 5.3.15(1)-release (x86_64-pc-linux-gnu)
$ bash -c 'ENGINE=podman; trap "echo $ENGINE rm -f x" EXIT'
podman rm -f x
$ bash -c 'ENGINE=podman; trap '\''echo $ENGINE rm -f x'\'' EXIT'
podman rm -f x
$ bash -c 'ENGINE=podman; trap "echo $ENGINE rm -f x" EXIT; ENGINE=docker'
podman rm -f x
$ bash -c 'ENGINE=podman; trap '\''echo $ENGINE rm -f x'\'' EXIT; ENGINE=docker'
docker rm -f x
```

INT traps fired with `kill -INT $$` give the same four lines. A readonly
variable cannot be reassigned, so the action cannot change:

```
$ bash -c 'readonly ENGINE=podman; trap "echo $ENGINE rm -f x" EXIT; ENGINE=docker'; echo "exit $?"
bash: line 1: ENGINE: readonly variable
podman rm -f x
exit 1
```

**Port: diverges.** Deviation `stable-trap-variables`. The port follows upstream
for readonly variables, and also withholds SC2064 for a plain `$name` or
`${name}` whose every write precedes the trap
([Trap expansion timing](docs/diagnostics.md)). The first script gives only
SC2148. The second keeps SC2064 at 1:7-1:9. The third gives only SC2148, as
upstream does.

The harness removes an SC2064 from the oracle's findings when the port lacks it
and `withheld_trap_warnings` in `crates/rshellcheck-core/src/checks/commands/mod.rs`
reports a warning with the same span and message for the script. That
function runs the port's own stability analysis. The rest must equal the port's
findings, or satisfy another class. An unparsable script counts as a
divergence.

## SC2055, SC2056, SC2252, SC2333 and SC2334: two tests for the same value

ShellCheck compares how two constants are written, so `1` and `"1"` count as
different. The condition is then "always false", or "always true" with `!=`:

```sh
printf '%s\n' 'a=1; [[ $a -eq 1 && $a -eq "1" ]] && echo true' | shellcheck -f gcc -s bash -
```

```
-:1:18: warning: You probably wanted || here, otherwise it's always false. [SC2333]
```

**What the shell does**

```
$ bash -c 'a=1; [[ $a -eq 1 && $a -eq "1" ]] && echo true'
true
$ bash -c 'a=8; [[ $a -eq 8 && $a -eq 010 ]] && echo true'
true
$ bash -c 'a=x; [ "$a" = x ] && [ "$a" = "x" ] && echo true'
true
```

**Port: diverges.** Deviation `equal-constants`. The port compares the values. It
reads `010` as each shell does. It is 8 in arithmetic, except in ksh, mksh and zsh.
It is 10 in `[ ]`, except in posh, and in `[[ ]]`, except in bash, osh and brush.
The harness removes one of these from the oracle's
findings when `withheld_equal_constant_warnings` in
`crates/conformance/src/deviations/differences.rs` reports the same one.

A string with an escape that shells read differently, such as `$'\cA'`, only
equals the same text. For bash the port reads `\c` and a letter as bash does, so
`$'\cA'` equals `$'\x01'` there. An empty number is 0 in `[ ]` in ksh, mksh, oksh,
loksh and zsh, and in `[[ ]]` outside yash and busybox. The others refuse it.
With `!=` a test that the shell refuses fails, so the other test decides and
the port gives no "always true".

ShellCheck also warns where the script doesn't say what the value is compared
with, and where the shell reads two numbers as one:

```sh
printf '%s\n' 'a=1 b=1 c=1; (( a != b || a != c )) || echo false' | shellcheck -f gcc -s bash -
```

```
-:1:24: warning: You probably wanted && here, otherwise it's always true. [SC2056]
```

```
$ bash -c 'a=1 b=1 c=1; (( a != b || a != c )) || echo false'
false
$ bash -c 'lol=0; [[ $lol -ne cow || $lol -ne foo ]] || echo false'
false
$ bash -c 'a=1; [[ $a -eq 1 && $a -eq 18446744073709551617 ]] && echo true'
true
$ bash -c 'a=010; [ "$a" -eq 10 ] && [[ "$a" -eq 010 ]] && echo true'
true
```

The port gives no warning where a constant is an expansion, where a number is
not written in digits with at most one sign before them (a variable name,
`0x10`, `1+1`), where `[[ ]]` or `(( ))` gets a number outside -2^63 to
2^63 - 1, and where `[ ]` and `[[ ]]` read one text with a leading zero as the two
numbers. A sign is part of the number: `-1` and `-01` are one number, `-1` and `-2`
are two. `[ ]` refuses a number outside that range in bash and dash, so a test with
one fails for every value there. Dash reads `-9223372036854775808` as
-9223372036854775807 in `$(( ))`, so the port takes it for unknown there. The
second and third script are ShellCheck's own `prop_checkOrNeq2` and
`prop_checkOrNeq1`.

ShellCheck also warns about `(( a++ == 1 && a++ == 2 ))`, which is true for `a=1`.
The port adds the step to the first constant. It gives no warning for a value with
an assignment, or with a counter inside a larger expression or an index.

## SC2016: a command in backticks over several lines

```sh
printf '%s\n' "echo '\`printf hello" "\`'" | shellcheck -f gcc -s bash -
```

ShellCheck gives nothing. With `printf hello` on one line it gives SC2016.

**Port: diverges.** Deviation `backticks-over-lines`. The port gives SC2016 at 1:6
for both. Backticks on different lines count when they come in pairs, a command
name follows the first one, and it is not in a comment. So a drawing of a
tree with `` `-- `` stays silent. Blanks and line breaks can stand before the
name when the backticks hold the whole quoted text. Inside other text they also
follow the last backtick of a name in prose, and a line break opens a template
literal of JavaScript or a name in SQL. The port stays silent there, and so misses
a command with a blank before it inside other text. A backtick next to
another one counts for nothing: it is a code fence of Markdown, such as
` ```sh `, and in double quotes bash would run the lines of the fence.
The harness puts the text on one line and asks ShellCheck again. It must give
SC2016 at the same place.

## SC2034 and SC2154: the variables of a shell

```sh
echo 'JOBMAX=3' | shellcheck -f gcc -s ksh -
```

```
-:1:1: warning: JOBMAX appears unused. Verify use (or export if used externally). [SC2034]
```

**What the shell does.** ksh 93u+m runs three jobs at a time from there on. Bash has no such variable.

**Port: diverges.** Deviation `by-shell`. ShellCheck has one list for all shells, `internalVariables`.
Each shell of the port adds the variables that only it has: those of zsh are the names in its own
`parameters`. The harness removes one of these from the oracle's findings when
`withheld_warnings_on_variables_of_the_shell` in `crates/conformance/src/deviations/differences.rs`
reports the same one.

---

## SC2034 and SC2154: the variables of `/etc/rc.common`

```sh
printf '%s\n' '#!/bin/sh /etc/rc.common' 'START=95' 'start() { echo "$initscript"; }' |
	shellcheck -f gcc -
```

```
-:2:1: warning: START appears unused. Verify use (or export if used externally). [SC2034]
-:3:17: warning: initscript is referenced but not assigned. [SC2154]
```

**What the shell does**

The kernel starts `/bin/sh /etc/rc.common SCRIPT`. That file of OpenWrt sets `initscript` and
`action`, sources the script and reads its variables. With a `demo` that sets `START=95` and
`STOP=10`, in dash:

```
$ dash rc.common "$PWD/demo" enable; ls etc/rc.d
K10demo  S95demo
```

**Port: diverges.** Deviation `variables-of-rc-common`. With `/etc/rc.common` in the shebang, the
port knows the variables that `rc.common` and the `service.sh` it sources read, and the two
that it sets. Any other variable still gets the warning, and so does one that is
`local` to a function or set in a subshell. The harness removes one of these from
the oracle's findings when `withheld_rc_common_warnings` in
`crates/conformance/src/deviations/differences.rs` reports the same one.

---

## SC2034, SC2153 and SC2154: a variable that is used through its name

```sh
printf '%s\n' 'f() { local -n r=$1; r=2; }; f x; echo "$x"' | shellcheck -f gcc -s bash -
printf '%s\n' 'for i in a b; do eval "v_$i=1"; done; echo "$v_a"' | shellcheck -f gcc -s bash -
```

```
-:1:22: warning: r appears unused. Verify use (or export if used externally). [SC2034]
-:1:41: warning: x is referenced but not assigned. [SC2154]
```

```
-:1:45: warning: v_a is referenced but not assigned. [SC2154]
```

**What the shell does**

bash 5.2.21 prints `2` for the first and `1` for the second. The nameref `r` sets `x`, and `eval`
sets `v_a` and `v_b`.

**Port: diverges.** Deviation `variables-by-name`. The port follows a name through the arguments of a
function, a nameref, `eval`, `printf -v`, `read`, `${!name}` and an array of names. It gives none of
these warnings. Where only a subshell sets the variable, as in `(printf -v "$n" 5; echo "$x"); echo "$x"`,
it warns at the first place that the subshell does not come to: the last `$x` here, which bash leaves
empty. The harness accepts such a difference when `variables_by_name` in
`crates/conformance/src/deviations/differences.rs` reports the same one.

---

## SC2153: two names that look alike

```sh
printf '%s\n' 'GIT_AUTHOR_DATE=now; echo "$GIT_AUTHOR_NAME"' | shellcheck -f gcc -s bash -
printf '%s\n' 'VERSION=1; echo "$VERSOIN"' | shellcheck -f gcc -s bash -
```

```
-:1:1: warning: GIT_AUTHOR_DATE appears unused. Verify use (or export if used externally). [SC2034]
-:1:28: note: Possible misspelling: GIT_AUTHOR_NAME may not be assigned. Did you mean GIT_AUTHOR_DATE? [SC2153]
```

```
-:1:1: warning: VERSION appears unused. Verify use (or export if used externally). [SC2034]
```

**What's wrong.** ShellCheck counts the letters that differ. `NAME` and `DATE` differ in two, and are two
words. `VERSOIN` and `VERSION` differ in two as well, and one of them is no word. ShellCheck allows two only
in a name of more than seven letters, so it warns about the first and not about the second.

**Port: diverges.** Deviation `misspelled-name`. The port splits both names at each `_`. It warns where

- the names are the same without the `_`, as `ISO_PATH` and `ISOPATH`,
- one word has one typo, the script has that word nowhere else, and the name stands there once or twice, or
- the name set has 12 letters or more and stands in the script three times or more, and the other one stands
  there once and has one typo.

A typo is one letter that is missing, added or another one, or two neighbours that are swapped. These are
other names: `DISK1` and `DISK2` (digits), `USER` and `USERS` (a plural), `CFLAGS` and `FFLAGS` (the first
letter), `ROOT` and `root` (capitals). The tip in SC2154 for a name with small letters is ShellCheck's.

The harness accepts such a difference when `misspelled_names` in
`crates/conformance/src/deviations/differences.rs` reports the same one.

---

## SC9004, SC9005 and SC9006: refused when the command runs

```sh
printf '%s\n' 'echo $((1 = 2))' | shellcheck -f gcc -s bash -
printf '%s\n' 'x=1; echo ${x;y}' | shellcheck -f gcc -s bash -
```

ShellCheck gives nothing for either.

**What the shell does**

```
$ bash -c 'echo $((1 = 2)); echo on'
bash: line 1: 1 = 2: attempted assignment to non-variable (error token is "= 2")
$ dash -c 'x=1; echo ${x;y}; echo on'
dash: 1: Bad substitution
```

`-n` takes both, and neither shell gets to the `echo on`.

**Port: diverges.** Deviation `refused-when-it-runs`:

```
-:1:11: error: Only a variable can be assigned to. Use == to compare, or ( ) around the assignment. [SC9004]
```

```
-:1:11: error: Shells can't expand this. Remove what is after `x`, or use an operator such as `:-`. [SC9005]
```

The harness runs a small script of its own in the shell of the checked one, once with the same
assignment, expansion or index and once without. It holds nothing of the checked script but names,
numbers and operators. The shell must stop at the first and run the second.

---

## SC30xx and others: what one shell has and another lacks

```sh
printf '%s\n' 'echo {1..3}' | shellcheck -f gcc -s busybox -
```

```
-:1:6: error: In dash, brace expansion is not supported. [SC3009]
```

**What the shell does**

The script is for busybox, and ShellCheck names dash. It knows a few differences between the two and
takes busybox for dash in the rest.

**Port: diverges.** Deviation `by-shell`. The port asks a table with what each shell did when it was
run, and names the shell itself: `In busybox, brace expansion is not supported.` It also gives or
withholds other codes by that table, such as SC2168 for `local` outside a function.

A difference counts only for a code that depends on the shell. The other tool must give that very
finding, at the same place, for one of `sh`, `bash`, `dash`, `ksh` and `busybox`. For its own shell the
port must not give it. Where neither tool has it for any of these, the shell itself must run or refuse
a small script with the thing that the finding is about. The name of the shell in ShellCheck's finding
is replaced, and all other findings must be equal.

---

## SC2001, SC2164 and others: one line of a text taken for the whole text

```sh
printf '%s\n' "echo '" "-e' x" | shellcheck -f gcc -s dash -
printf '%s\n' 'echo "$1" | sed '"'s/a/b/" "p'" | shellcheck -f gcc -s bash -
printf '%s\n' "printf '%y" "*d' 1" | shellcheck -f gcc -s bash -
printf '%s\n' "set 'a" "-Z'" | shellcheck -f gcc -s sh -
printf '%s\n' 'echo "${a[' '1]:-x}"' | shellcheck -f gcc -s bash -
```

```
-:1:6: error: In dash, echo flags besides -n not supported. [SC3036]
```

```
-:1:1: note: See if you can use ${variable//search/replace} instead. [SC2001]
```

```
-:1:8: warning: This format string has 2 variables, but is passed 1 argument. [SC2183]
```

```
-:1:5: warning: In POSIX sh, set flag -
 is undefined. [SC3041]
-:1:5: warning: In POSIX sh, set flag -- is undefined. [SC3041]
-:1:5: warning: In POSIX sh, set flag -Z is undefined. [SC3041]
```

```
-:1:7: warning: a is referenced but not assigned. [SC2154]
```

It gives nothing for these:

```sh
printf '%s\n' "cd '/tmp" "'" | shellcheck -f gcc -s bash -
printf '%s\n' "mkdir -p -m 0755 'x/y" "../b'" | shellcheck -f gcc -s bash -
printf '%s\n' 'a=(1 2); echo "${a[1' '][2]}"' | shellcheck -f gcc -s bash -
```

**What the shell does**

An argument is one text. No line of it is an option, a command or a path by itself:

```
$ dash -c "echo '
-e' x"

-e x
$ bash -c "cd '/tmp
'"
bash: line 2: cd: $'/tmp\n': No such file or directory
$ bash -c 'echo "${a[
1]:-x}"'
x
```

dash and bash print `ok` for `set 'a`, `-Z'; echo ok`. bash runs `sed` with `s/a/b/`
and `p`, which `${variable//search/replace}` can't do, and says
``printf: `y': invalid format character``. `mkdir` makes three directories and gives
the mode to the last one.

**Port: diverges.** Deviation `text-over-lines`. In ShellCheck's patterns `^` and `$`
match at each line of a text, and `.` matches no line feed. The port matches the
whole text. So it does not give the findings above. It gives SC2164 at 1:1 for the
`cd`, SC2174 at 1:10 for the `mkdir` and SC2180 at 1:16 for the array. The SC2154 that
only the port gives for `"${a:<LF>-3}"` belongs to `guard-after-line-feed`.

The harness puts a space in place of each line feed in the text of such a finding and
asks ShellCheck again. A `sed` script gets an `-e` for each line, as in
`sed -e 's/a/b/' -e 'p'`, which is the same script to `sed`. The port must find the
same there, each finding at its place, and ShellCheck's answer must equal that or
satisfy another class. The messages must be the same too. Only the option or the flag that
SC3040, SC3041 or SC3042 quotes can have a line feed where the other script has a space.
SC3041 names one letter of a word. If the word has a space of its own, as in
`set '-e` and ` '`, the line feed becomes a `%` or another character that the word lacks.
Otherwise two findings would become one, and the port could miss either of them.
The class covers SC2001, SC2154, SC2164, SC2174, SC2180, SC2183, SC3036, SC3037, SC3040,
SC3041 and SC3042. ShellCheck's findings with other codes must be the same for both
scripts, and so must those outside the commands with such a text. As for
`unicode-minus`, ShellCheck must give the same report when it is asked again.

SC2291 counts columns, in which a tab reaches to the next multiple of 8. A tab between words
that would get another width behind the text gets as many spaces as it had columns, here and
for `short-escape`. Four spaces right after a text over lines, as in `echo '`, `-e'    x`,
still count as a divergence: both tools give SC2291 only for the text on one line.

A `sed` script with one command gets SC2001 from both tools, also where blank lines or
comments stand on lines of their own, such as `# c` and `s/a/b/`. The port misses it where
the braces of a group stand around the command, or a line feed behind a backslash is in it.
ShellCheck is right there, so that has no class.

## SC1007: an empty assignment before another

ShellCheck warns about the first `=` of `a= b=1`:

```
-:2:3: warning: Remove space after = if trying to assign a value (for empty string, use var='' ... ). [SC1007]
```

Without the space, `a=b=1` gives `a` the value `b=1`. With it, bash 3.2 to 5.3, dash,
busybox, ksh93u+m, mksh, oksh, loksh, posh, yash, bosh and zsh make `a` empty and give
`b` the value `1`. The port reports no SC1007 where another assignment or a redirection
comes next, as in `local LC_ALL= LC_CTYPE=C` and `a= 2>/dev/null`. It still reports the
space before any other word, as in `a= value` and `CDPATH= cd x`, because that word can
be the value that was meant. In a script that does not parse, SC1007 stays, because the
parser has no tree that says what comes next.

Deviation `empty-assignment-before-another`. The harness accepts that the port lacks an
SC1007 only where the space starts behind a `=` and ends where an assignment or a
redirection starts.

## SC1083: the braces of a Git revision

```sh
printf '%s\n' 'git show HEAD^{tree}' | shellcheck -f gcc -s bash -
```

```
-:1:15: warning: This { is literal. Check expression (missing ;/\n?) or quote it. [SC1083]
-:1:20: warning: This } is literal. Check expression (missing ;/\n?) or quote it. [SC1083]
```

**What the shell does**

```
$ bash -c 'echo HEAD^{tree} stash@{0}'; dash -c 'echo HEAD^{tree} stash@{0}'
HEAD^{tree} stash@{0}
HEAD^{tree} stash@{0}
```

**Port: diverges.** Deviation `braces-of-a-revision`. Git writes `^{tree}` and `@{0}`, and the
shell passes the braces on. No `;` is missing. The port withholds both warnings where a `{`
right behind `^` or `@` has its `}` in the same word, also with an expansion between them, as in
`stash@{$n}`. It still warns for `a{b}`, for `HEAD@{2 days ago}`, which is three words, and for
`$@{0}`, where the `@` is part of the expansion. The harness removes one of these from the
oracle's findings when the port has it with `_` in the place of the `^` or `@`.

---

## SC2086: a number in the `local` of the function that called this one

```sh
printf '%s\n' 'get() { b=$((1)); echo $b; }' 'set_it() { local b=$1; get; echo "$b"; }' |
  shellcheck -f gcc -s bash -
```

```
-:1:24: note: Double quote to prevent globbing and word splitting. [SC2086]
```

**What the shell does**

`get` always writes a number in `b` before it reads it. With `set_it 'a b'` behind these lines:

```
$ bash script
1
1
```

**Port: diverges.** Deviation `locals-of-a-caller`. ShellCheck loses the number when it leaves
`set_it`, because `b` is a `local` there. It is silent for `b=$1` in the place of `local b=$1`. The
port keeps the number. Both tools warn where `get` does not write to `b`.

The harness removes this finding from the oracle's when the oracle does not give it with `b=$1` in
the place of each `local b=$1`. The value goes the same ways there, so a text that can reach `$b` does
so in that script too.

---

## SC1020: a word of a test that ends with `]`

```sh
printf '%s\n' '[[ $1 == a] ]] && echo "$x"' | shellcheck -f gcc -s bash -
```

```
-:1:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:12: error: You need a space before the ]]. [SC1020]
-:1:12: error: Missing space before ]. Fix any mentioned problems and try again. [SC1072]
```

**What the shell does**

```
$ bash -c '[[ "a]" == a] ]]; echo $?; [ "a]" = a] ]; echo $?'; dash -c '[ "a]" = a] ]; echo $?'
0
0
0
```

**Port: diverges.** Deviation `upstream-false-parse-error`. The port reads the word and checks the rest
of the script. The harness asks the oracle for `a"]"` in the place of `a]`, which is the same word.

---

## SC2051 and SC2175: a `$` that is text in a list in braces

```sh
printf '%s\n' "echo {a,'\$..2'}" | shellcheck -f gcc -s bash -
```

```
-:1:6: warning: Bash doesn't support variables in brace range expansions. [SC2051]
```

**What the shell does**

```
$ bash -c "echo {a,'\$..2'}"
a $..2
```

**Port: diverges.** Deviation `brace-list-with-a-dollar`. ShellCheck writes `$` for each
expansion and then looks for `$..` and `..$`, so a `$` in quotes looks the same. The port
keeps the two apart where the braces hold more than one element. Bash makes no range of one
of those, and there is no variable. `{1..'$n'}` is a range that does not work, and both tools
warn. So they do for `{a,1..$n}`. The harness removes one of these from the oracle's
findings when `withheld_brace_expansion_warnings` in
`crates/conformance/src/deviations/differences.rs` reports the same one.

## SC2128: the function and the file that run now

```sh
printf '%s\n' 'f() { echo "$FUNCNAME" "$BASH_SOURCE"; }' | shellcheck -f gcc -s bash -
```

```
-:1:12: warning: Expanding an array without an index only gives the first element. [SC2128]
-:1:24: warning: Expanding an array without an index only gives the first element. [SC2128]
```

**What the shell does**

```
$ bash -c 'f() { echo "$FUNCNAME"; g; }; g() { echo "$FUNCNAME" "${FUNCNAME[1]}"; }; f'
f
g f
```

**Port: diverges.** Deviation `arrays-by-flow`. The first element of `FUNCNAME` is
the function that runs now, and that of `BASH_SOURCE` its file. That is what a script asks
for with `$FUNCNAME`, and the rest of the call stack is not lost by mistake. The warning stays
for the other arrays of bash, such as `PIPESTATUS`, and for an array of the script itself,
also one with the name `FUNCNAME`. The harness removes one of these from the oracle's findings when `withheld_array_warnings` in
`crates/conformance/src/deviations/differences.rs` reports the same one.

---

## SC2128 and SC2178: an array of a function or a subshell

```sh
#!/bin/bash
f() { local out=(a b); echo "${out[@]}"; }
g() { local out=$1; echo "$out"; }
(sub=(a b); echo "${sub[@]}")
sub=text
all=(a b)
h() { local all; all=text; echo "$all"; }
f; g text; h
echo "$sub" "$all"
```

```
sc.sh:3:13: warning: Variable was used as an array but is now assigned a string. [SC2178]
sc.sh:3:27: warning: Expanding an array without an index only gives the first element. [SC2128]
sc.sh:5:1: warning: Variable was used as an array but is now assigned a string. [SC2178]
sc.sh:9:7: warning: Expanding an array without an index only gives the first element. [SC2128]
```

**What the shell does**

```
$ bash sc.sh
a b
a b
text
text
text a
```

**Port: diverges.** Deviation `arrays-by-flow`. `checkArrayWithoutIndex` in `Analytics.hs`
keeps one list of arrays for the whole script. But `out` of `g` is another variable than `out` of
`f`, and the array `sub` is gone when the subshell ends. The four warnings are false. ShellCheck
also misses the real one: `local all` takes the array `all` off its list, and the last line prints
the first element only. The port asks the data flow whether a variable can hold an array at the
place of the expansion. That knows subshells, the variables of a caller and
`shopt -s localvar_inherit`. It gives one warning, at `$all`.

The harness adds and removes the findings that `arrays_by_flow` in
`crates/conformance/src/deviations/differences.rs` names, and compares the rest.

The same goes for SC2190. ShellCheck asks whether any line of the script makes the name an
associative array, so one `local -A` in a function counts for all of it:

```sh
#!/bin/bash
f() { local -A a=([x]=1); echo "${a[@]}"; }
f
a=(1 2)
echo "${a[@]}"
```

```
sc.sh:4:4: warning: Elements in associative arrays need index, e.g. array=( [index]=value ) . [SC2190]
sc.sh:4:6: warning: Elements in associative arrays need index, e.g. array=( [index]=value ) . [SC2190]
```

**What the shell does**

```
$ bash sc.sh
1
1 2
```

The array on line 4 is an ordinary one, and the port gives no warning.

## The text of a here document

```sh
printf '%s\n' 'x=`cat <<E`' 'var=1' 'E' 'echo "$var" "$x"' | shellcheck -f gcc -s bash -
printf '%s\n' 'cat <<E $(( 1 +' ' 2 ))' 'hi' 'E' | shellcheck -f gcc -s bash -
```

```
-:1:3: note: Use $(...) notation instead of legacy backticks `...`. [SC2006]
-:4:7: warning: var is referenced but not assigned. [SC2154]
```

```
-:1:9: error: Couldn't parse this $((..)) expression. Fix to allow more checks. [SC1073]
-:1:9: note: The mentioned syntax error was in this $((..)) expression. [SC1009]
-:5:1: error:  Fix any mentioned problems and try again. [SC1072]
```

**What the shell does**

```
$ bash t1
t1: line 1: warning: here-document at line 1 delimited by end-of-file (wanted `E')
t1: line 3: E: command not found
1 
$ bash t2
hi
```

The text ends where the backticks do, so `var=1` is a command. The text of the second script starts
below the `))`. dash, busybox, ksh93 and mksh read the first one so too.

**Port: diverges.** Deviation `here-document-text`. ShellCheck starts the text at the next line feed
and ends it only at a line with the end token. The port reads both scripts as the shell does. It has
no SC2154 for the first and nothing for the second.

The harness writes the text of each here document where ShellCheck looks for it, and asks ShellCheck
again. What else differs must satisfy another class. Where that changes nothing in ShellCheck's
answer, the text is no reason for a difference.

## SC2146 and SC2156: words of `find`

```sh
printf '%s\n' "find . -exec zsh -c 'rm {}' \\;" 'find . -path ./a -o -path ./b -delete' |
  shellcheck -f gcc -s bash -
```

ShellCheck gives nothing. The port:

```
-:1:21: warning: Injecting filenames is fragile and insecure. Use parameters. [SC2156]
-:2:31: warning: This action ignores everything before the -o. Use \( \) to group. [SC2146]
```

**What the shell does**

```
$ touch a b; find . -path ./a -o -path ./b -delete; ls
a
```

`-delete` works for `./b` only. zsh runs a file name with `$(..)` in it as any other shell does.

**Port: diverges.** Deviation `words-of-find`. ShellCheck knows four shells behind `-exec` and six
tests of a name. The port knows every shell that it can check a script for, also as `/bin/sh`,
`env zsh` and `busybox ash`, and `-path`, `-lname` and the like.

The harness writes a word that ShellCheck knows in the place of each that it doesn't, and asks again.
The answer must have the finding at the same place.

## SC2141: an escape after a short one

```sh
printf '%s\n' "IFS=$'\x1\n'" | shellcheck -f gcc -s bash -
```

```
-:1:5: warning: This IFS value contains a literal backslash. For tabs/linefeeds/escapes, use $'..', literal, or printf. [SC2141]
```

**What the shell does**

```
$ bash -c "printf '%s' $'\x1\n' | od -An -tx1"
 01 0a
```

**Port: diverges.** Deviation `short-escape`. `decodeEscapes` in `ASTLib.hs` takes
two characters after `\x` and copies the one that is no digit, here the backslash of
`\n`. The port goes on right after the digits, for `\x`, `\u`, `\U` and octal
escapes. So ShellCheck also gives SC2028 for `echo $'\x1\n'` and SC1012 for
`trap $'\x1\n' EXIT`, SC1001 for `trap $'\1a\1' EXIT` and SC2020 for
`tr $'n\x1\n' a`, and the port does not. Only the port gives SC2289 for the
command `$'\x1\n'`, whose name has a line feed.

The harness puts zeros in front of the digits of each such escape, as in `\x01\n`,
and asks ShellCheck again. The shell reads the same text. The port must find the same
there, each finding at its place, and ShellCheck's answer must equal that or satisfy
another class. ShellCheck's findings with other codes must be the same for both
scripts, and so must those outside the commands with such an escape. As for
`unicode-minus`, ShellCheck must give the same report when it is asked again.

Only the port gives SC2086 for `x=$'\x1\t'; echo $x`, whose value has a tab. That counts as a
divergence, although the port is right.

## SC9002: signal-only cleanup traps

SC9002 is an additive diagnostic ([SC9002](docs/diagnostics.md)). Upstream has
no counterpart:

```sh
printf '%s\n' "trap 'cleanup' INT" | shellcheck -f json1 -
printf '%s\n' 'ENGINE=podman; trap "$ENGINE rm -f x" INT' | shellcheck -f json1 -
```

```
{"comments":[{"file":"-","line":1,"endLine":1,"column":1,"endColumn":1,"level":"error","code":2148,"message":"Tips depend on target shell and yours is unknown. Add a shebang or a 'shell' directive.","fix":null}]}
```

```
{"comments":[{"file":"-","line":1,"endLine":1,"column":1,"endColumn":1,"level":"error","code":2148,"message":"Tips depend on target shell and yours is unknown. Add a shebang or a 'shell' directive.","fix":null},{"file":"-","line":1,"endLine":1,"column":22,"endColumn":29,"level":"warning","code":2064,"message":"Use single quotes, otherwise this expands now rather than when signalled.","fix":null}]}
```

**What the shell does**

An INT-only handler runs on the signal and stays silent on normal exit and on
`set -e` failure. Adding EXIT runs it on every path:

```
$ bash -c "trap 'echo cleanup' INT; exit 0"; echo "exit $?"
exit 0
$ bash -c "set -e; trap 'echo cleanup' INT; false"; echo "exit $?"
exit 1
$ bash -c "trap 'echo cleanup' INT; kill -INT \$\$"; echo "exit $?"
cleanup
exit 0
$ bash -c "trap 'echo cleanup' EXIT INT; exit 0"; echo "exit $?"
cleanup
exit 0
$ bash -c "set -e; trap 'echo cleanup' EXIT INT; false"; echo "exit $?"
cleanup
exit 1
```

**Port: diverges.** Deviation `signal-only-cleanup-trap`. The first script adds

```
-:1:1: warning: This cleanup trap only handles signals. Consider EXIT to also clean up after errors, end of input, and normal exit. [SC9002]
```

The second adds the same warning at 1:16-1:42 and withholds SC2064, so it needs
this class and `stable-trap-variables` together.

The harness removes an SC9002 from the port's findings when the oracle lacks it
and `cleanup_trap_warnings` in `crates/conformance/src/deviations/differences.rs`
reports a warning with the same span and message for the script. That
function runs the port's own SC9002 check over the AST. The rest must equal the
oracle's findings, or satisfy another class. An unparsable script counts as a
divergence.

The class does not test whether an SC9002 is right. ShellCheck has no such
warning, so the evidence is the port's own check, and every SC9002 the port
gives is sanctioned. What decides is the shell. In these the cleanup also runs
without a signal, or the handler only sends the signal again, and the port
stays silent:

```
$ bash -c 'touch t; trap "rm -f t" EXIT; trap "rm -f t; trap - INT; kill -INT \$\$" INT'; ls t
ls: cannot access 't': No such file or directory
$ bash -c 'f() { touch t; trap "rm -f t; trap - RETURN" RETURN INT TERM; }; f; ls t'
ls: cannot access 't': No such file or directory
$ bash -c 'touch t; trap "rm -f t" ERR INT; false; ls t'
ls: cannot access 't': No such file or directory
$ bash -c 'trap "trap - INT EXIT; kill -INT \$BASHPID" EXIT INT; exit 0'; echo "exit $?"
exit 130
```

The last one is the handler `trap - INT; kill -INT $BASHPID` with EXIT added, as
the warning advised: a normal `exit 0` then dies of SIGINT.

A `kill` with signal 0 stops nothing, and an EXIT trap with it leaves the file:

```
$ bash -c 'touch t; trap "rm -f t" INT; trap "kill -0 \$\$" EXIT'; ls t
t
```

In a subshell `$$` is not the subshell but the shell that runs the script. The
handler there stops the script at a signal, and the warning would again give bad
advice:

```
$ bash -c '(trap "kill -TERM \$\$" INT); echo after'; echo "exit $?"
after
exit 0
$ bash -c '(trap "kill -TERM \$\$" INT EXIT); echo after'; echo "exit $?"
Terminated
exit 143
```

A subshell does not keep the EXIT trap of the shell around it, and the EXIT trap of
a subshell runs when that one ends. So an EXIT trap in a pipeline, a background
command, a coprocess, a substitution or `( )` does not cover the shell around it,
which keeps the warning. The other way round, the EXIT trap of the shell around a
pipeline or a background command runs when that shell ends. An EXIT trap can also
clean up in a function. In these the handlers only print what they do, and dash
prints the same:

```
$ bash -c 'trap "echo clean" INT; trap "echo clean" EXIT | cat; echo made'
clean
made
$ bash -c 'trap "echo clean" EXIT; { trap "echo clean" INT; echo made; } & wait'
made
clean
$ bash -c 'finish() { echo clean; }; trap finish EXIT; trap "echo clean; exit 1" INT; echo made'
made
clean
```

In these an EXIT trap looks as if it cleans up, and bash and brush leave the file. The port
warns. In the last one a function sets the trap, which works:

```
$ bash -c 'touch t; trap "rm -f t" INT; : | trap "rm -f t" EXIT; shopt -s lastpipe'; ls t
t
$ bash -c 'shopt -s lastpipe; set -m; touch t; trap "rm -f t" INT; : | trap "rm -f t" EXIT'; ls t
t
$ bash -c 'touch t; finish() { rm -f t; }; trap "rm -f t" INT; trap finish EXIT; finish() { :; }'; ls t
t
$ bash -c 'touch t; init() { trap "rm -f t" EXIT; }; init; trap "rm -f t; exit 1" INT'; ls t
ls: cannot access 't': No such file or directory
```

The check does not follow values. It stays silent, although the cleanup does not run at exit:

- when the EXIT trap removes something else than the signal trap;
- when `trap - EXIT` removes the EXIT trap again, a later EXIT trap replaces it, or the
  script never reaches it;
- when a later definition of the function in the EXIT trap does something that the check
  can't judge, or only a branch, a function or a subshell defines it again;
- when a pipeline above `shopt -s lastpipe` or with `set -m` stands in a function, where
  the check does not know the options of the call;
- when the EXIT trap calls a function that only a subshell defines, as in
  `(finish() { rm -f "$tmp"; }); trap finish EXIT`, where the shell says that it finds no
  `finish`;
- when the trap also names ERR, as in `trap 'rm -f "$tmp"' ERR INT TERM`. Bash does not
  run it at a normal end, at `exit 1`, or, without `set -E`, when a command fails in a
  function;
- when only a pipeline part, a background command, a coprocess or a process
  substitution knows the file, as in
  `{ tmp=$(mktemp); trap 'rm -f "$tmp"' INT; } | cat` below
  `trap 'rm -f "$tmp"' EXIT`;
- when the shell does not wait for a background command, and the EXIT trap runs too
  early.

It warns, although an EXIT trap does the work:

- for a signal trap in `( )` or `$( )` below an EXIT trap that removes the same
  file;
- for an EXIT trap in a process substitution that ends together with the script, as in
  `exec > >(trap 'rm -f "$pipe"' EXIT; tee log)`;
- for a signal trap in a function that a subshell with the EXIT trap calls, as in
  `{ trap cleanup EXIT; f; } | cat`;
- for an EXIT trap whose function comes from a file that the check does not read, unless
  its name is `cleanup`;
- for an EXIT trap with `sudo rm`, `xargs rm` or `find -delete`, for one in double
  quotes with `$(...)` or `${tmp%/}`, and for the signal name `exit` in lower case.

## Backticks in a regular expression, and the forms of `select`

```console
$ printf 'v=$1; [[ $v =~ `cmd` ]]\n' | shellcheck -s bash -f gcc -
-:1:7: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:16: error:  Fix any mentioned problems and try again. [SC1072]
$ printf 'select x do echo "$x"; done\n' | shellcheck -s bash -f gcc -
-:1:1: error: Couldn't parse this select loop. Fix to allow more checks. [SC1073]
-:1:10: error:  Fix any mentioned problems and try again. [SC1072]
$ printf 'select x in a b; { echo "$x"; }\n' | shellcheck -s bash -f gcc -
-:1:1: error: Couldn't parse this select loop. Fix to allow more checks. [SC1073]
-:1:18: error: Expected 'do'. [SC1058]
-:1:18: error: Expected 'do'. Fix any mentioned problems and try again. [SC1072]
```

Upstream ends each of these with SC1072, and checks nothing in the file. Bash 3.2 to 5.3 runs all
three: ``v=abb; [[ $v =~ `echo b+` ]]`` matches, and both loops set `x`. `readRegex` has no
`readBackTicked` among its parts, though it has `$(..)`. `readForClause` takes `optional readSequentialSep` and a body in braces, and `readSelectClause` takes neither.

**Port: fixed, not reproduced.** Deviation `upstream-false-parse-error`. The harness asks the oracle
about `$(cmd)` for the backticks, about `select x; do` for `select x do`, and about `do` and `done` for the
braces.

In both tools `for` also reads `for x { a; }`, as ksh, mksh and zsh do. Bash wants a `;` or a line feed before
the `{`. The port gives SC9003 there, for `for` and for `select`.

## SC9003: scripts that bash refuses

SC9003 is an additive diagnostic ([SC9003](docs/diagnostics.md)). Upstream's
grammar accepts some text that ends a bash script with a syntax error:

```sh
printf 'a | then b\n' | shellcheck -s bash -f gcc -
printf 'git[ "$a"\n' | shellcheck -s bash -f gcc -
printf 'a=(1 (2 3))\n' | shellcheck -s bash -f gcc -
```

```
-:1:5: warning: Use semicolon or linefeed before 'then' (or quote to make it literal). [SC1010]
```

```
-:1:1: warning: This is interpreted as a command name ending with '['. Double check syntax. [SC2288]
-:1:7: warning: a is referenced but not assigned. [SC2154]
```

```
-:1:1: warning: a appears unused. Verify use (or export if used externally). [SC2034]
```

**What the shell does**

```
$ cat t1
a | then b
echo after
$ bash t1
t1: line 1: syntax error near unexpected token `then'
t1: line 1: `a | then b'
$ cat t2
git[ "$a"
echo after
$ bash t2
t2: line 1: unexpected EOF while looking for matching `]'
$ cat t3
a=(1 (2 3))
echo after
$ bash t3
after
t3: line 1: syntax error near unexpected token `('
t3: line 1: `a=(1 (2 3))'
```

**Port: diverges.** Deviation `refused-by-bash`. The port adds

```
-:1:5: error: Bash can't read this script: `then` can't start a command. [SC9003]
-:1:4: error: Bash can't read this script: `git[` starts an array index without a closing `]`. [SC9003]
-:1:6: error: Bash refuses this assignment: an array can't hold another array. [SC9003]
```

The harness removes an SC9003 that the oracle lacks when a new check of the
script gives the same finding and the first error of `bash -n` is in the text of
that finding. Bash names a line and no column, so the harness cuts the script
off: at the end of the finding bash gives the same error, and at its start it
does not. `time || a` needs the word after the finding. There the cuts are at the
end and the start of that word, and the error must change when the finding is
taken out. An error at a later word doesn't count. The line that bash names must
be one of the finding, or the one of the next word where only line continuations
stand between the two: after `time \` and a line break, bash stops at the `||`
on the next line.

Bash stops at its first error. To reach the next finding, the harness asks again
with `:` in place of what bash refused. An error that is no finding's goes the
same way, with the smallest command around it, as the port reads the commands.
A finding inside text that bash refused for another reason gets no evidence.

Bash reads `declare a=([k]=(1))` without an error, and refuses the assignment
when the command runs. For a finding in an assignment that is a word of a
command, the harness also asks about the script with spaces for all but that
word.

The class gets one pass. The rest must equal the oracle's findings, or
satisfy another class. Without bash the difference counts as a divergence.

The parser reads some text in another way than bash, and then a `then` behind
it can be part of a word for bash. For bash a word ends only at a space, a tab, a
line feed and `|&;()<>`. So `: | !<NBSP>then` is one word, and so is
`` -y`b` `` in ``[[ -y`b` ]]``. The port gives no SC9003 behind the first place
where the parser goes on in such another way: behind SC1018, SC1069 and the
like, also where a directive hides them, behind `coproc for i` and a line feed,
behind `$\` and a line feed before a `{`, and behind the `=` of `a=#b`. A no-break space between two
arguments is no such place.

`cargo conformance-syntax` lists the scripts that bash refuses and that get no
error at all.

## A keyword over a line continuation

The shell removes a backslash and the line feed after it before it looks for
keywords. ShellCheck wants all letters of a keyword on one line, and whitespace or
an operator right behind them.

```
$ cat t1
i\
f true; th\
en echo ok; fi
$ cat t2
if true; then echo a; fi\
; echo b
$ cat t3
i\
f true; th\
en echo ok; f\
i
```

**What the shells do.** bash and dash print `ok` for `t1` and `t3`, and `a` and `b`
for `t2`.

**You get**

```
-:2:9: warning: Use semicolon or linefeed before 'then' (or quote to make it literal). [SC1010]
-:3:13: error: Parsing stopped here. Is this keyword correctly matched up? [SC1089]
```

```
-:1:1: error: Couldn't find 'fi' for this 'if'. [SC1046]
-:1:1: error: Couldn't parse this if expression. Fix to allow more checks. [SC1073]
-:1:23: warning: Use semicolon or linefeed before 'fi' (or quote to make it literal). [SC1010]
-:3:1: error: Expected 'fi' matching previously mentioned 'if'. [SC1047]
-:3:1: error: Expected 'fi'. Fix any mentioned problems and try again. [SC1072]
```

```
-:2:9: warning: Use semicolon or linefeed before 'then' (or quote to make it literal). [SC1010]
-:3:13: warning: Use semicolon or linefeed before 'fi' (or quote to make it literal). [SC1010]
```

**Port: diverges.** Deviation `split-keyword`. The port reads the keywords and
reports nothing for the three scripts.

ShellCheck can accept a script that the shell refuses, where it reads the split keyword
as the name of a command. Bash and dash stop at `if a; then b; e\` and `lif c; fi` for its
missing `then`. There the port gives the errors of the same script on one line. An SC9003 at the word where bash stops takes their place, as
for `{ a; d\` and `one; }`.

The harness writes a twin of the script with each keyword in one piece, and spaces
in place of the letters on the later lines. The port must find the same in both, and
ShellCheck's findings on the twin must equal the port's, or satisfy another class.
Only a word that the port read as a keyword changes, or the word that its error blames
where the shell stops, such as a `done` without a loop. The same letters in a comment or a
string stay as they are. So does a keyword in the text of a `trap` or a here document,
and one at which the shell stops while the error blames another word, as the `elif` of
`if a; then b; else c; e\` and `lif d; fi`. The harness reports such a script as
different.

Only a shell that has the keyword reads a split one. Dash runs `sel\` and `ect a b`,
`co\` and `proc a`, and `function\` and ` () { :; }` without a syntax error: there,
each is the name of a command or a function.

A `#` right behind the line continuation belongs to the word. Bash runs `function\` and
`#tag` as the command `function#tag`, and the port reads no keyword there. Both tools
still read the `if` of `if\` and `#tag`. The harness writes no twin of such a script, so a
difference in it counts.

Both tools still miss `[[` with a line continuation between the brackets. Both also
refuse `coproc (a)`, on one line or two: they read a function with the name `coproc`.

## A script that the shell refuses further on

ShellCheck can stop at a place where the shell reads on, in a script that the shell
refuses for something below it. Then both tools refuse the script, and only one names
the place where it is wrong:

```sh
printf '[[ $1 == ]]b\n' | shellcheck -s bash -f gcc -
```

bash takes `]]b` for the word to compare with, and misses the `]]`:

```
bash: line 1: unexpected EOF while looking for `]]'
```

ShellCheck takes the `]]` for the end of the test, and says that the operator has no
argument. The port stops where bash does.

**You get**

```
-:1:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:7: error: Expected another argument for this operator. [SC1027]
-:1:11: error: Unexpected . Fix any mentioned problems and try again. [SC1072]
```

**Port: diverges.** Deviation `later-parse-stop`. The port has one way to read a script,
that of the shell. It does not read a script that it refuses a second time to give the
errors of ShellCheck.

The harness asks the shell of the script: bash, dash, busybox, ksh or zsh. The shell must refuse the script.
Dash and busybox also refuse a function for its name alone, and neither tool stops there. So each name
in front of a `(` is `f`, `ff` and so on in the script that the shell gets.
It must also read all of the script in front of the port's stop: for that text alone, it
may only miss the rest, as in `unexpected end of file`. The findings before the construct
that ShellCheck can't read must be the same in both tools. A script that the shell accepts
is never in this class, also where both tools refuse it: there, the stop is a bug.

## A test that is wrong hides the rest of the file

For the shell, `[` is a command like any other. A test that `[` can't read makes that
command fail, and the shell goes on:

```sh
printf '[ a b ]\necho $x\n' | shellcheck -s bash -f gcc -
printf '[ a ] b\necho $x\n' | shellcheck -s bash -f gcc -
```

```
bash: line 1: [: a: unary operator expected
bash: line 1: [: missing `]'
```

ShellCheck stops there, and says nothing of the `$x` below.

**You get**

```
-:1:1: error: Couldn't parse this test expression. Fix to allow more checks. [SC1073]
-:1:5: error: Expected test to end here (don't wrap commands in []/[[]]). Fix any mentioned problems and try again. [SC1072]
```

```
-:1:3: error: This expression is constant. Did you forget a $ somewhere? [SC2078]
-:1:7: error: Parsing stopped here. Mismatched keywords or invalid parentheses? [SC1070]
-:1:7: error: Unexpected parameters after condition. Missing &&/||, or bad expression? [SC1140]
```

**Port: diverges.** Deviation `read-on-after-a-test`. The port gives the errors of the
test, SC1073 and SC1072 or SC1139 and SC1140, and then reads it as a command with the name
`[`. So the words of the test and all that follows get their findings too. It does not say
that the parse stopped (SC1070) or that an `if` around the test has no `then` (SC1050).
Findings about the test as a test, such as SC2078, stay away. `[-f x]` is read as
`[ -f x]`, since SC1035 asks for that space.

The parse still ends where no command of that shape can stand: at `[ a (b) ]`, at an open
quote and at `if[ a b ]`. It also ends in `[[ .. ]]`, which is part of the grammar.

`[ ! = x ]` and `[ ! ! a ]` are tests that the shell can read. Both tools still give their
errors for them, as a word seems to be missing. The port reads on there too.

The harness asks the oracle for each such test, with `command ` before all others: the
oracle must have the port's errors there. Then it asks about the twin with `command ` before
all of them. ShellCheck reads that as the port reads the script, and the other findings must
be the same.

---

## SC1008: `env -S` in a shebang

```sh
printf '%s\n' '#!/usr/bin/env -S -u X bash' 'echo hi' | shellcheck -f gcc -
printf '%s\n' '#!/usr/bin/env -S ${PROG}' 'echo hi' | shellcheck -f gcc -
```

Both give:

```
-:1:1: error: This shebang was unrecognized. ShellCheck only supports sh/bash/dash/ksh/'busybox sh'. Add a 'shell' directive to specify. [SC1008]
```

**What the shell does**

`env` from GNU coreutils 9.4, with these two as `e1` and `e2`, a third one with an open quote
behind the variable, and `echo "$0"` as the second line:

```
$ ./e1
./e1
$ PROG=/bin/bash ./e2
./e2
$ PROG=/bin/bash ./e3
/usr/bin/env: no terminating quote in -S string
```

**Port: diverges.** Deviation `env-split-shebang`. ShellCheck skips the words that start with
`-` and takes the next one for the program, so `-u X`, `-C dir` and `-a name` give it the
operand. The port knows these options of `env`. Where the program comes from a variable, its
name is unknown, and the port checks the script as bash and gives no SC1008. `env` refuses the
third one for any value, and both tools give SC1008. The harness takes the shell that the port
reads and asks ShellCheck about the script with `--shell` for it. The port must find the same.
ShellCheck must also give the SC1008 for the shebang alone.

## SC2154: a `-` or a `?` after a line feed in an expansion

```sh
printf 'echo "${a/b\n-}"\n' | shellcheck -f gcc -s bash -
printf 'echo "${a/b\n_}"\n' | shellcheck -f gcc -s bash -
```

The first gives nothing. The second gives

```
-:1:7: warning: a is referenced but not assigned. [SC2154]
```

**What the shell does**

```
$ printf 'a=xb; echo "${a/b\n-}"; echo "[${a#x\n?}]"; echo "${a\n-}"\n' > t; bash t
xb
[xb]
t: line 4: ${a
-}: bad substitution
```

Neither `-` is a default. bash replaces and removes a pattern in the first two,
and refuses the third when it runs.

**Why.** `guardRegex` is `^(\[.*\])?:?[-?]`, and it is applied to all that
follows the name. With regex-tdfa `^` also matches after each line feed, so a
`-` or a `?` at the start of a later line counts as `${a-}` or `${a?}`.

**Port: diverges.** Deviation `guard-after-line-feed`. The port looks for the
guard after the name only, and gives SC2154 at 1:7 for all three. The harness
removes an SC2154 over several lines that the oracle lacks when the oracle
gives it for the same script with `_` for the `-` or the `?`, as often as the
port. The rest of that answer must be its answer for the script. Both tools look
only at the first reference to a variable, so an `$a` before such an expansion
gets the SC2154 from both.

## SC2034 and SC2154: a here document in an array index or in another one

```sh
printf 'key=7\na[$(cat <<E\n$key\nE\n)]=hit\ndeclare -p a\n' | shellcheck -f gcc -s bash -
printf 'cat <<E\n$(cat <<F\n$undefined\nF\n)\nE\n' | shellcheck -f gcc -s bash -
```

The first gives the line below, and the second gives nothing.

```
-:1:1: warning: key appears unused. Verify use (or export if used externally). [SC2034]
```

**What the shell does.** bash expands the body in both. The first script prints
`declare -a a=([7]="hit")`, and the second an empty line.

**Why.** `readScriptFile` puts the bodies into the tree with `reattachHereDocs` and
reads the text of each index after that, with `reparseIndices`. The bodies that it
finds there stay out. `reattachHereDocs` also doesn't look into the bodies that it adds,
so a here document in the body of another one has none either. In a sourced file, both
get their body: the script around it goes through `reattachHereDocs` once more.

**Port: diverges.** Deviation `late-here-document`. The port adds the bodies of an index
when it reads the index, and looks into each body. It gives nothing for the first
script and for the second

```
-:3:1: warning: undefined is referenced but not assigned. [SC2154]
```

The harness gives the port the script with spaces in place of these bodies. The oracle must find the same as that. What the port finds in addition must stand in such a
body, or be an SC2030 for an SC2031 there. What it no longer finds must be an SC2034 or
an SC2154 for a variable that such a body uses.

## SC2034 and SC2154: a variable in the words of a command

```sh
#!/bin/bash
command read -r line
echo "$line"
read -r -d , field
echo "$field"
export 'LEVEL'
declare "size=$1"
echo "$size"
```

```
sc.sh:3:7: warning: line is referenced but not assigned. [SC2154]
sc.sh:6:8: warning: LEVEL appears unused. Verify use (or export if used externally). [SC2034]
sc.sh:8:7: warning: size is referenced but not assigned. [SC2154]
```

**What the shell does.** With the lines `one` and `two,` as input and `7` as `$1`, it prints `one`, `two`
and `7`. bash 5.2 and 5.3, ksh, mksh, yash, dash and busybox all set `line` there. In
`read -r -d x y`, bash, ksh, mksh, zsh and busybox set only `y`.

**Port: diverges.** Deviation `variables-of-commands`. `getModifiedVariableCommand` and
`getReferencedVariableCommand` in `AnalyzerLib.hs` take the first word for the command, except for
`builtin`, and don't know `read -d`. Of a word in quotes, they see no assignment and no export.
`CFG.hs` has rules of its own for the same commands. The port has one function for both,
`filled_variables` in `facts/command_effects.rs`, and `without_prefixes` in `script/commands.rs` skips
`builtin` and `command -p`. It also sees `read "x[1]"` as an assignment to `x`, and gives SC2324
for `typeset x+=1` too. `test -v x` uses `x`, as `[ -v x ]` does, for which ShellCheck gives no
SC2034 either.

The harness adds and removes the findings that `variables_of_commands` in
`crates/conformance/src/deviations/differences.rs` names, and compares the rest.

## A bats `@test` without a name

```sh
printf '@test { echo hi; }\n' | shellcheck -f gcc -s bash -
```

ShellCheck gives nothing.

**What the shell does.** Bats rewrites a line into a function when it matches
`@test[[:blank:]]+(.*[^[:blank:]])[[:blank:]]+\{(.*)$`, so a test needs a name
before the `{`. This line stays as it is, and bash refuses it:

```
t: line 1: syntax error near unexpected token `}'
t: line 1: `@test { echo hi; }'
```

Bats is not installed here. The pattern is the one in its preprocessor.

**Why.** `readBatsName` takes the line up to the last ` {`. Without one the
name is empty, and `readBraceGroup` reads the rest.

**Port: diverges.** Deviation `bats-test-without-name`.

```
-:1:1: error: Couldn't parse this bats @test. Fix to allow more checks. [SC1073]
-:1:7: error:  Fix any mentioned problems and try again. [SC1072]
```

The harness sanctions this when the port's SC1073 stands at an `@test` whose
line has no name, its SC1072 at the `{`, and `bash -n` refuses the text from
that `@test` to the `}` of its group. Bash must name the error: one that a signal
ends has refused nothing. An error of bash elsewhere in the script doesn't count,
and `bash -n` on the script says nothing about a test in
backticks, whose text it doesn't read.

The port has no tree of such a file, so ShellCheck answers for two others.

- `if;` in place of the `@test` makes ShellCheck stop at the same statement.
  Only the SC1073 and the SC1072 may be about the `if`. The rest of the port's
  findings must be those of ShellCheck there. That covers the SC1009: a test in
  a function, a `then` or a `$(..)` gets one that names what is around it, and a
  test at the top of a file gets none.
- `@test a {` in place of that `@test {` gives both tools a test to read.
  ShellCheck must find the same as in the script, apart from the two columns
  that the name takes. What it finds is then compared with the port.

## A letter outside ASCII in the name of a variable

```sh
printf 'é=1\necho "$é"\n' | shellcheck -f gcc -s bash -
printf '日=1\necho "$日"\n' | shellcheck -f gcc -s bash -
```

```
-:2:8: error: Parameter expansions can't start with é. Double check syntax. [SC2296]
```

```
-:1:1: error: This is interpreted as a command name containing '='. Bad assignment or comparison? [SC2276]
```

**What the shell does**

```
$ printf 'é=1\necho "$é"\n' > t; bash t; dash t
t: line 1: $'\303\251=1': command not found
$é
t: 1: é=1: not found
$é
```

`é=1` is a command and `$é` is a `$` and a letter, for `日` as well. bash 3.2,
5.2 and 5.3, dash, busybox 1.35, mksh, lksh, oksh, loksh, posh and
`zsh --emulate sh` all read them so, in the C.UTF-8 and in the C locale.

Three shells take the letter in a name in the C.UTF-8 locale. Here `k.sh` holds
`é=1`, `echo "$é" "${é}"` and `for é in a b; do echo "${é}"; done`:

```
$ ksh93 k.sh; zsh k.sh; yash k.sh
1 1
a
b
1 1
a
b
$é 1
a
b
```

ksh93u+m 1.0.4 and 1.0.10 and zsh 5.8.1 and 5.9 take it everywhere. yash 2.52
and 2.60 take it in `é=1`, `for é`, `read é`, `$((é+1))` and `${é}`, and print
`$é` as it stands. They take `日` in the same places. In the C locale ksh93 and
zsh refuse the letter, and yash can't read the script. bosh, osh, brush and the
BSD shells were not run.

**Why.** `variableStart` is `upper <|> lower <|> oneOf "_"`, and Parsec's `upper`
and `lower` take every letter that Unicode gives a case. So ShellCheck reads
`é=1` as an assignment, `$é` as an expansion (and then reports SC2296),
`for é in` as a loop and `{é}>f` as a redirection. It does so for every shell,
and SC2296 calls each expansion wrong. A letter without a case, such as `日`, is
never part of a name to it, which is wrong for ksh93, zsh and yash.

ShellCheck's checks look for names in ASCII alone. So it cuts `aé` to `a` where
it takes the name from the text of an expansion, and gives SC2154 for that `a`:

```sh
printf 'for aé in 1; do echo "${aé}"; done\n' | shellcheck -f gcc -s ksh -
```

```
-:1:11: warning: This loop will only ever run once. Bad quoting or missing glob/expansion? [SC2043]
-:1:23: warning: a is referenced but not assigned. [SC2154]
```

**Port: diverges.** Deviation `letters-outside-ascii`. In a script for ksh, zsh
or yash the port takes the letter in names, but for the `$é` of yash. Every check
takes the whole name, so the findings for `aé` are those for a name in ASCII such
as `aq`: no SC2296 for `${é}`, no SC2154 for the `a` above, an SC2034 for an
`aé=1` that nothing uses, and an SC2082 for `${é$x}`, which these shells refuse.
Both tools are still wrong about a letter without a case in scripts for ksh and
yash: they reject `for 日 in` and give SC2276 for `日=1`. The port does the same
for zsh, which ShellCheck does not read.

For every other shell the port gives the SC2276 of the second command for both.
It rejects `for é in a; do :; done`, as both tools reject `for 日 in`. dash
rejects both too, and bash reports `` `é': not a valid identifier `` when the
loop runs. The name of a function is different: bash runs
`é() { echo hi; }; é`, and both tools take the letter there (dash refuses it, and
both give SC3033 for `sh`).

The harness writes `日` for each letter outside ASCII that has a case, except in
the name of a function, which is a word before a `(` or after `function`. In a
script for ksh or zsh it writes an ASCII letter of the same case that the script
does not have, also in the name of a function. In a script for yash it does so
too, but writes `日` in `$é` and keeps the name of a function, which SC3033 is
about. The port must answer the same for that twin, so a port that refuses or cuts
a name differs. The oracle must answer the same when each letter is replaced by
another one with a case, so that its answer depends on the case alone. Its answer
for the twin is then compared with the port's.

A syntax error later in the file hides ShellCheck's notes on the statements before
it, as in item 9. For `source "$é"` on the line before an `if` without a command
the port keeps an SC1091 for the file `$é`. ShellCheck gives SC1090 for the
`source` alone, since it reads an expansion. The harness then compares both tools
on the script up to the end of that statement, and this deviation must explain
the difference there. The report names `completed-statement-notes` too.

Three kinds of script stay a difference where the shell takes the letter:

- One that has every ASCII letter.
- One for yash where the `é` after a `$a` matters as the letter of a name, as in
  `$aé=1`.
- One for yash where a function shares its name with a variable or an alias, and
  that one stands where the harness sees only a word: `read -r aé` or
  `$((aé + 1))` next to `aé() { :; }`, or a call of the alias. The twin keeps such
  a word as the name of the function. It changes the name in `aé=1`, `for aé in`
  and `${aé}`, and in each finding but SC2119 and SC2120, which name the function.

SC3049 is about the case of a letter in the name of a signal, and `日` has none.
Both tools must give it for the script itself. For `trap 'echo' "$é"` in `sh`
ShellCheck reads an expansion and gives none. So the harness asks it about the
script with a `\` before each such `$` of a `trap`, and the port must give the same
SC3049, equally often. A port that misses one differs.

The deviation covers names of variables only. `variableChars` also tells what
comes after a quote, a `&` or a `\`, and there the port takes the letters that
ShellCheck takes:

- SC1132 for the `&` in `a&é=1`, since every shell ends the command there.
- SC1011 for `echo 'l'été est lé'`, where bash finds no end of the last quote,
  and SC1078 and SC1079 for `"foo`, a line feed and `bar"été`.
- SC1135 for `"It costs $"é`.
- No SC1001 for `\été a`, where the `\` turns off an alias.

Both tools must give the same SC1132, SC1011, SC1078, SC1079 and SC1135 for the
script itself. Where ShellCheck reads on behind a `for é in` at which the port
stops, it can give more of them. The harness then leaves the letters after a
quote and after a `&` in the twin, and compares these codes as all others. A
letter after a `\` always stays in the twin, so an SC1001 of one tool alone stays
a difference.

## A filename that starts with `-`

`rshellcheck -.sh` checks the file `-.sh` when it exists. Upstream's `getOpt`
reads every argument that starts with `-` as options, so it stops at `.` with
``unrecognized option `-.'`` and exit 3. The port reads such an argument as a
filename when it does not read as valid options (`-.sh`, `-h`, `--bogus`,
`-fope.sh`, `-xZ`) and a file by that name exists. Without the file it keeps
upstream's error and usage, exit 3. A valid option such as `-x` stays an option
whatever the directory holds, and every argument after `--` is a filename. [POSIX Utility Syntax Guideline 14][g14]
asks only that arguments identifiable as options be treated as options.

[g14]: https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/V1_chap12.html#tag_12_02

## An EditorConfig glob that is not a regex

A section such as `[[z-a]]` ends upstream with regex-tdfa's
`parseRegex ... failed` error and no output, for every input under that
`.editorconfig`. The port reports SC1134 at the section header and exits 4, as
for any other rejected EditorConfig file. Its globs compile through
`crates/rshellcheck-core/src/tdfa.rs`, which accepts and rejects exactly what
regex-tdfa's parser does, so this applies only to the globs upstream dies on.

## Results and failures in one stream

With several inputs, some of which cannot be read, ShellCheck writes its results
to stdout and its failures to stderr. Haskell holds back stdout when it is not a
terminal, so with `2>&1` in a pipe or a file the failures come first:

```console
$ shellcheck -f gcc a.sh nosuch.sh b.sh 2>&1 | cat
nosuch.sh: nosuch.sh: openBinaryFile: does not exist (No such file or directory)
a.sh:2:6: note: Double quote to prevent globbing and word splitting. [SC2086]
b.sh:2:6: note: Double quote to prevent globbing and word splitting. [SC2086]
```

On a terminal ShellCheck prints them in the order of the inputs. The port prints
them in that order everywhere. Each stream on its own holds the same bytes,
apart from the reason in brackets of some failures. That is the text of the C
library, and it differs between builds of ShellCheck too: for a link to itself
the release binary says `Symbolic link loop` (musl), and a build with glibc says
`Too many levels of symbolic links`, as the port does there.

## A control character in checkstyle output

`-f checkstyle` writes each character outside a small set as `&#N;`, as ShellCheck
does. XML 1.0 has no control character below 32 except tab, line feed and carriage
return, also when it is written this way. So a file named `a<U+0001>b.sh` gives
`<file name='a&#1;b.sh' >` in both tools, and an XML parser refuses the whole
report. The port keeps ShellCheck's bytes here. Rename the file, or use
`-f json1`.

## A `return` in a sourced file

With `-x`, ShellCheck lets a `return` in a sourced file end the whole script. Take
`lib.sh` with `a=1` and `return 0`, and this script:

```sh
#!/bin/bash
. ./lib.sh
echo "$a"
```

It prints `1`. bash 3.2 to 5.3, dash, busybox, ksh93u+m, mksh, oksh, loksh, posh, yash,
bosh and zsh all go on after the file. ShellCheck says of `echo "$a"`:

```
In main.sh line 3:
echo "$a"
^-------^ SC2317 (info): Command appears to be unreachable. Check usage (or ignore if invoked indirectly).
```

In the port, the `return` ends the file. The script goes on, with the values that the
variables have there. An `exit` in the file still ends the script. The harness checks
scripts without the files they source, so this difference needs no deviation class.

## An internal error in the dataflow analysis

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

## Dialects beyond upstream

Upstream knows five shells. A shebang or `shell=` directive naming any other
interpreter is refused or ignored:

```sh
printf '#!/bin/zsh\necho $x\n' | shellcheck -
printf '#!/bin/mksh\n[[ -n $1 ]]\n' | shellcheck -
printf '# shellcheck shell=mksh\n[[ -n $1 ]]\n' | shellcheck -
```

```
-:1:1: error: ShellCheck only supports sh/bash/dash/ksh/'busybox sh' scripts. Sorry! [SC1071]
```

```
-:1:1: error: This shebang was unrecognized. ShellCheck only supports sh/bash/dash/ksh/'busybox sh'. Add a 'shell' directive to specify. [SC1008]
```

```
-:1:20: error: This shell type is unknown. Use e.g. sh or bash. [SC1103]
```

After SC1071 the body is not parsed at all. After SC1008 and SC1103 the body is
checked as bash, whatever the interpreter was.

**What the shell does**

```
$ zsh --version
zsh 5.9.2 (x86_64-pc-linux-gnu)
$ printf '#!/bin/zsh\necho $x\n' > z.sh; zsh z.sh; echo "exit $?"

exit 0
```

**Port: diverges.** Deviation `added-dialect`. `zsh`, `mksh`, `oksh`, `loksh`,
`yash`, `posh`, `bosh`, `osh`, `brush`, `freebsd-sh` and `netbsd-sh` are
dialects (`crates/rshellcheck-core/src/shells/dialect.rs`), accepted by `--shell`, rc
`shell=`, `# shellcheck shell=`, EditorConfig `shellcheck.shell` and the
shebang. Every check and the parser ask what the shell itself does
(`crates/rshellcheck-core/src/shells/feature.rs`). Each shell answers in a file of its own there.
The three inputs above give

```
-:2:6: warning: x is referenced but not assigned. [SC2154]
```

for zsh, nothing for mksh, and nothing for the mksh directive. Bash would add
SC2086 on the same line; `crates/rshellcheck-core/src/shells/recorded_outcomes.rs`, generated
from `validity/outcomes.toml` by `cargo validity rules`, records SC2086 absent
in every tested zsh version, so the checker drops it for zsh. `tcsh` stays
refused with SC1071: its grammar is unrelated.

The harness still compares with the nearest upstream shell, the floor: bash for zsh,
osh and brush; ksh for mksh, oksh and loksh; sh for the rest. Where the real shell does
something else, the port now differs from that, and the harness calls it a divergence.
It sanctions the difference only when the harness passed no `--shell`,
the first `shell=` directive or else the shebang names an added dialect, the
port reported none of SC1071, SC1008 and SC1103, the oracle reported at most one
of them and that one matches upstream's own verdict on the interpreter (SC1071
at 1:1 for a shell on `isValidShell`'s refusal list, and then only what the
floor's run gives for the shebang and the comments before the first command,
since the body was never parsed; SC1008 at 1:1 for an interpreter it does not
know; SC1103 for a directive), the oracle gives that same finding again for the
lines up to and including the shebang, or the SC1103 in the floor's run, and the
port's findings equal the oracle's own output for the same script under
`--shell=<floor>`, minus the SC1103 the directive still draws there and minus the
codes `recorded_outcomes.rs` drops for the dialect. What the shell itself has or lacks needs `by-shell`. A suppressed SC1071 leaves the oracle silent and the
sanction standing: upstream's `prop_readScript7` disables it on `#!/bin/zsh` and
expects no diagnostics, where the port parses `for f (a b); echo $f` as bash and
reports SC1073. No oracle to re-run means no sanction.

The other classes then apply to that floor comparison. For
`#!/bin/zsh\nENGINE=podman; trap "$ENGINE rm -f x" INT` the oracle reports only
SC1071, its bash run reports SC2064 at 2:22-2:29, and the port reports SC9002.
The gate prints every class that took part:
`signal-only-cleanup-trap, added-dialect, stable-trap-variables`. Any two of
them leave a difference.

zsh 5.9.2 runs `x="a b"; printf "<%s>" $x` as `<a b>`. The validity matrix
records this run and drops SC2086 for zsh. Per-dialect rules come from the
validity matrix (`docs/validity.md`).
