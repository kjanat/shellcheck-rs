//! Port of `ShellCheck.Formatter.Diff`: unified-diff autofix output.
//!
//! Builds a line diff between the source and its autofixed form, groups it into
//! hunks with three lines of context (matching `groupDiff`), and renders a
//! `git`-style unified diff. A `no-newline-at-end-of-file` marker is emitted
//! when the last hunk covers a final line that lacked a trailing newline.

use rshellcheck_core::interface::Fix;
use rshellcheck_core::interface::PositionedComment;

use super::fixer::apply_fix;
use super::fixer::fix_mconcat;
use super::fixer::lines as hs_lines;
use super::fixer::unlines;

const CONTEXT: usize = 3;

const RED: i32 = 31;
const GREEN: i32 = 32;
const CYAN: i32 = 36;
const BOLD: i32 = 1;

fn ansi(n: i32) -> String {
    format!("\x1B[{n}m")
}

/// Colorize with the given ansi code, or pass through when color is off.
fn colorize(use_color: bool, n: i32, s: &str) -> String {
    if use_color {
        format!("{}{s}{}", ansi(n), ansi(0))
    } else {
        s.to_string()
    }
}

#[derive(Clone, PartialEq, Debug)]
enum DiffElem {
    Both(String),
    First(String),
    Second(String),
}

const fn is_both(d: &DiffElem) -> bool {
    matches!(d, DiffElem::Both(_))
}

/// Line diff: common lines are `Both`, deletions `First`, insertions `Second`.
/// On a tie the deletion is preferred, grouping deletions before insertions,
/// matching `Data.Algorithm.Diff.getDiff` for the whole-line replacements that
/// autofixes produce.
///
/// The element sequence is the one a full LCS matrix with that tie-break would
/// walk out, but computed in `O(new_lines)` space by Hirschberg's divide and
/// conquer, so a large script with an autofix does not need an
/// `old_lines * new_lines` matrix.
///
/// Modelling: a diff is a monotone path through the `(old, new)` grid, where a
/// step down emits `First`, a step right emits `Second` and a diagonal step
/// emits `Both`. Because matching equal lines is always optimal, the walk takes
/// the diagonal whenever `old[i] == new[j]`; call a path obeying that rule
/// *snake-extended*. The walk is then the snake-extended path of minimal cost
/// (`First`s plus `Second`s) that prefers the downward step whenever both steps
/// are still optimal — and that path is the one whose column is smallest at
/// every row, since the only way to be further left is to take a down step the
/// walk declined, which it never does while down is optimal.
///
/// So the crossing column of the walk at row `a` is the leftmost column `j`
/// there with `cost(start -> (a, j)) + cost((a, j) -> end)` minimal, both halves
/// being single-row sweeps over the same grid. Split the problem at that cell
/// and recurse: a segment of the walk between two of its own cells is the walk
/// of that subproblem, because the tie-break is decided by local costs which
/// agree on the subrectangle.
fn get_diff(old: &[String], new: &[String]) -> Vec<DiffElem> {
    let mut out = Vec::new();
    diff_into(old, new, &mut out);
    out
}

/// Unreachable-cell cost. Kept far from `usize::MAX` so `+ 1` cannot overflow.
const INF: usize = usize::MAX / 4;

const fn add1(x: usize) -> usize {
    if x >= INF { INF } else { x + 1 }
}

fn diff_into(old: &[String], new: &[String], out: &mut Vec<DiffElem>) {
    if old.is_empty() {
        out.extend(new.iter().cloned().map(DiffElem::Second));
        return;
    }
    if new.is_empty() {
        out.extend(old.iter().cloned().map(DiffElem::First));
        return;
    }
    if old.len() == 1 {
        // A single old line: the walk inserts up to the first occurrence of it
        // and matches there; with no occurrence it deletes first, then inserts.
        let x = &old[0];
        if let Some(k) = new.iter().position(|y| y == x) {
            out.extend(new[..k].iter().cloned().map(DiffElem::Second));
            out.push(DiffElem::Both(x.clone()));
            out.extend(new[k + 1..].iter().cloned().map(DiffElem::Second));
        } else {
            out.push(DiffElem::First(x.clone()));
            out.extend(new.iter().cloned().map(DiffElem::Second));
        }
        return;
    }
    let row = old.len() / 2; // 1 <= row <= old.len()-1 because old.len() >= 2
    let head = forward_costs(old, new, row);
    let tail = backward_costs(old, new, row);
    // Leftmost minimizer: the walk's own crossing column at `row`.
    let mut column = 0;
    let mut best = INF;
    for (j, (h, t)) in head.iter().zip(&tail).enumerate() {
        let cost = h.saturating_add(*t);
        if cost < best {
            best = cost;
            column = j;
        }
    }
    diff_into(&old[..row], &new[..column], out);
    diff_into(&old[row..], &new[column..], out);
}

/// `cost((0,0) -> (a, j))` for every `j`, over the snake-extended grid.
///
/// A cell where `old[i] == new[j]` has only its diagonal exit, so a step into a
/// cell is available only when the cell it leaves is not such a match cell.
/// Requires `0 < a < old.len()` and `!new.is_empty()`.
fn forward_costs(old: &[String], new: &[String], a: usize) -> Vec<usize> {
    let m = new.len();
    let mut prev = vec![INF; m + 1];
    // Row 0: reachable by inserting, until a match cell forces the diagonal.
    prev[0] = 0;
    for j in 1..=m {
        prev[j] = if old[0] == new[j - 1] {
            INF
        } else {
            add1(prev[j - 1])
        };
    }
    let mut cur = vec![INF; m + 1];
    for i in 1..=a {
        // Column 0: only the down step from (i-1, 0), unless that cell matches.
        cur[0] = if old[i - 1] == new[0] {
            INF
        } else {
            add1(prev[0])
        };
        for j in 1..=m {
            let mut best = INF;
            // Down step from (i-1, j).
            if new.get(j) != Some(&old[i - 1]) {
                best = best.min(add1(prev[j]));
            }
            // Right step from (i, j-1). `i <= a < n`, so (i, j-1) is a real cell.
            if old[i] != new[j - 1] {
                best = best.min(add1(cur[j - 1]));
            }
            // Diagonal step from (i-1, j-1).
            if old[i - 1] == new[j - 1] {
                best = best.min(prev[j - 1]);
            }
            cur[j] = best;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev
}

/// `cost((a, j) -> (n, m))` for every `j`, over the same snake-extended grid.
fn backward_costs(old: &[String], new: &[String], a: usize) -> Vec<usize> {
    let n = old.len();
    let m = new.len();
    // Row n: only insertions remain.
    let mut prev: Vec<usize> = (0..=m).map(|j| m - j).collect();
    let mut cur = vec![INF; m + 1];
    for i in (a..n).rev() {
        // Column m: only the down step remains.
        cur[m] = add1(prev[m]);
        for j in (0..m).rev() {
            cur[j] = if old[i] == new[j] {
                prev[j + 1]
            } else {
                add1(prev[j]).min(add1(cur[j + 1]))
            };
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev
}

/// `groupDiff`: split the diff into runs tagged with whether they are part of a
/// hunk, keeping `CONTEXT` lines of context on each side.
///
/// This is upstream's mutually recursive `hunt`/`gather` written as a loop over
/// the same two states. Upstream accumulates each run reversed and conses onto
/// it; here `acc` holds the run the right way round and pushes onto the end, so
/// `reverse current` is `acc` itself and `splitAt CONTEXT current` is the split
/// of `acc` that many elements from its end. The loop avoids both the per-element
/// copy of the accumulator and a recursion as deep as the diff is long, either of
/// which makes a large script's diff unusable.
fn group_diff(diffs: &[DiffElem]) -> Vec<(bool, Vec<DiffElem>)> {
    enum State {
        /// `hunt`: outside a hunk.
        /// Churn through 'Both's until we find a difference
        Hunt,
        /// `gather`: inside a hunk, having seen this many trailing `Both`s.
        /// Pick out differences until we find a run of Both's
        Gather(usize),
    }

    /// `splitAt k current`, in `acc` form: the trailing `k` elements are handed
    /// on as the next run's leading context, the rest is this run.
    fn split_off_context(acc: &mut Vec<DiffElem>, k: usize) -> Vec<DiffElem> {
        let k = k.min(acc.len());
        let at = acc.len() - k;
        acc.split_off(at)
    }

    let mut out: Vec<(bool, Vec<DiffElem>)> = Vec::new();
    let mut acc: Vec<DiffElem> = Vec::new();
    let mut state = State::Hunt;
    let mut idx = 0usize;
    loop {
        match state {
            State::Hunt => {
                if idx == diffs.len() {
                    out.push((false, acc));
                    break;
                }
                if is_both(&diffs[idx]) {
                    acc.push(diffs[idx].clone());
                    idx += 1;
                } else {
                    let context = split_off_context(&mut acc, CONTEXT);
                    out.push((false, std::mem::replace(&mut acc, context)));
                    state = State::Gather(0);
                }
            }
            State::Gather(n) => {
                if idx == diffs.len() {
                    let extras = split_off_context(&mut acc, n.saturating_sub(CONTEXT));
                    out.push((true, std::mem::take(&mut acc)));
                    out.push((false, extras));
                    break;
                }
                if is_both(&diffs[idx]) {
                    if n == CONTEXT * 2 {
                        let context = split_off_context(&mut acc, CONTEXT);
                        out.push((true, std::mem::replace(&mut acc, context)));
                        state = State::Hunt;
                    } else {
                        acc.push(diffs[idx].clone());
                        idx += 1;
                        state = State::Gather(n + 1);
                    }
                } else {
                    acc.push(diffs[idx].clone());
                    idx += 1;
                    state = State::Gather(0);
                }
            }
        }
    }
    out.retain(|(_, l)| !l.is_empty());
    out
}

fn count_delta(run: &[DiffElem]) -> (i64, i64) {
    let mut left = 0;
    let mut right = 0;
    for d in run {
        match d {
            DiffElem::Both(_) => {
                left += 1;
                right += 1;
            }
            DiffElem::First(_) => left += 1,
            DiffElem::Second(_) => right += 1,
        }
    }
    (left, right)
}

struct DiffRegion {
    left: (i64, i64),
    right: (i64, i64),
    diffs: Vec<DiffElem>,
}

/// Get line numbers for hunks
fn find_regions(hunks: &[(bool, Vec<DiffElem>)]) -> Vec<DiffRegion> {
    let mut out = Vec::new();
    let mut left = 1i64;
    let mut right = 1i64;
    for (output, run) in hunks {
        let (dl, dr) = count_delta(run);
        if *output {
            out.push(DiffRegion {
                left: (left, dl),
                right: (right, dr),
                diffs: run.clone(),
            });
        }
        left += dl;
        right += dr;
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum Lf {
    Missing,
    Ok,
}

const NO_LF: &str = "\\ No newline at end of file";

fn format_line(use_color: bool, d: &DiffElem) -> String {
    match d {
        DiffElem::Both(x) => format!(" {x}"),
        DiffElem::First(x) => colorize(use_color, RED, &format!("-{x}")),
        DiffElem::Second(x) => colorize(use_color, GREEN, &format!("+{x}")),
    }
}

fn get_strings(use_color: bool, lf: Lf, list: &[DiffElem]) -> Vec<String> {
    match lf {
        Lf::Ok => list.iter().map(|d| format_line(use_color, d)).collect(),
        Lf::Missing => match list.split_first() {
            None => Vec::new(),
            Some((DiffElem::Both(_) | DiffElem::First(_), _)) => {
                let mut out = vec![NO_LF.to_string()];
                out.extend(list.iter().map(|d| format_line(use_color, d)));
                out
            }
            Some((head @ DiffElem::Second(_), rest)) => {
                let mut out = vec![format_line(use_color, head)];
                out.extend(get_strings(use_color, Lf::Missing, rest));
                out
            }
        },
    }
}

fn tup((a, b): (i64, i64)) -> String {
    format!("{a},{b}")
}

fn format_region(use_color: bool, lf: Lf, region: &DiffRegion) -> String {
    let header = colorize(
        use_color,
        CYAN,
        &format!("@@ -{} +{} @@", tup(region.left), tup(region.right)),
    );
    let rev: Vec<DiffElem> = region.diffs.iter().rev().cloned().collect();
    let body = reversed_strings(get_strings(use_color, lf, &rev));
    let mut all = vec![header];
    all.extend(body);
    unlines(&all)
}

fn reversed_strings(mut v: Vec<String>) -> Vec<String> {
    v.reverse();
    v
}

/// git patch does not like `\` on Windows
fn normalize_path(path: &str) -> String {
    path.chars()
        .map(|c| {
            if c == std::path::MAIN_SEPARATOR {
                '/'
            } else {
                c
            }
        })
        .collect()
}

/// `"a" </> name`: on POSIX, an absolute `name` (leading `/`) discards the
/// prefix, matching Haskell's `System.FilePath.</>`.
fn join_prefix(prefix: &str, name: &str) -> String {
    if name.starts_with('/') {
        name.to_string()
    } else {
        format!("{prefix}/{name}")
    }
}

fn format_doc(use_color: bool, name: &str, lf: Lf, regions: &[DiffRegion]) -> String {
    let mut s = String::new();
    s.push_str(&colorize(
        use_color,
        BOLD,
        &format!("--- {}", normalize_path(&join_prefix("a", name))),
    ));
    s.push('\n');
    s.push_str(&colorize(
        use_color,
        BOLD,
        &format!("+++ {}", normalize_path(&join_prefix("b", name))),
    ));
    s.push('\n');
    if regions.is_empty() {
        return s;
    }
    let (most, last) = regions.split_at(regions.len() - 1);
    for r in most {
        s.push_str(&format_region(use_color, Lf::Ok, r));
    }
    for r in last {
        s.push_str(&format_region(use_color, lf, r));
    }
    s
}

fn has_trailing_linefeed(s: &str) -> bool {
    s.is_empty() || s.ends_with('\n')
}

fn covers_last_line(regions: &[(bool, Vec<DiffElem>)]) -> bool {
    regions.last().is_some_and(|(o, _)| *o)
}

/// `makeDiff` + `formatDoc`: the unified diff for one file's merged fix.
fn make_diff_string(use_color: bool, name: &str, contents: &str, fix: &Fix) -> String {
    let old = hs_lines(contents);
    let new = apply_fix(fix, &old);
    let diffs = get_diff(&old, &new);
    let hunks = group_diff(&diffs);
    let lf = if covers_last_line(&hunks) && !has_trailing_linefeed(contents) {
        Lf::Missing
    } else {
        Lf::Ok
    };
    let regions = find_regions(&hunks);
    format_doc(use_color, name, lf, &regions)
}

/// Result of rendering: the diff text and whether anything was reported.
pub struct Output {
    /// The unified diff, empty when the file has no fix.
    pub text: String,
    /// Whether the file had a fix to show, as `reportedIssues` records.
    pub reported: bool,
}

/// Render the diff for one file's comments (already the file's own fixes).
#[must_use]
pub fn render_file(
    use_color: bool,
    filename: &str,
    contents: &str,
    comments: &[PositionedComment],
) -> Output {
    let fixes: Vec<Fix> = comments.iter().filter_map(|c| c.fix.clone()).collect();
    if fixes.is_empty() {
        return Output {
            text: String::new(),
            reported: false,
        };
    }
    let merged = fix_mconcat(&fixes);
    if merged.replacements.is_empty() {
        return Output {
            text: String::new(),
            reported: false,
        };
    }
    // `putStrLn $ formatDoc ...` adds a trailing newline.
    let mut text = make_diff_string(use_color, filename, contents, &merged);
    text.push('\n');
    Output {
        text,
        reported: true,
    }
}

/// The footer warning printed to stderr when issues exist but none are fixable.
pub const NONE_FIXABLE_MSG: &str =
    "Issues were detected, but none were auto-fixable. Use another format to see them.";

/// `printErr`'s coloring: bold, then red.
#[must_use]
pub fn color_bold_red(use_color: bool, s: &str) -> String {
    colorize(use_color, BOLD, &colorize(use_color, RED, s))
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;

    fn b(n: usize) -> DiffElem {
        DiffElem::Both(n.to_string())
    }
    fn l(n: usize) -> DiffElem {
        DiffElem::First(n.to_string())
    }
    fn r(n: usize) -> DiffElem {
        DiffElem::Second(n.to_string())
    }

    #[test]
    fn prop_identifiesProperContext() {
        assert_eq!(
            group_diff(&[b(1), b(2), b(3), b(4), l(5), b(6), b(7), b(8), b(9)]),
            [
                (false, vec![b(1)]),
                (true, vec![b(2), b(3), b(4), l(5), b(6), b(7), b(8)]),
                (false, vec![b(9)]),
            ]
        );
    }

    #[test]
    fn prop_includesContextFromStartIfNecessary() {
        assert_eq!(
            group_diff(&[b(4), l(5), b(6), b(7), b(8), b(9)]),
            [
                (true, vec![b(4), l(5), b(6), b(7), b(8)]),
                (false, vec![b(9)])
            ]
        );
    }

    #[test]
    fn prop_includesContextUntilEndIfNecessary() {
        assert_eq!(group_diff(&[b(4), l(5)]), [(true, vec![b(4), l(5)])]);
    }

    #[test]
    fn prop_splitsIntoMultipleHunks() {
        assert_eq!(
            group_diff(&[l(1), b(1), b(2), b(3), b(4), b(5), b(6), b(7), r(8)]),
            [
                (true, vec![l(1), b(1), b(2), b(3)]),
                (false, vec![b(4)]),
                (true, vec![b(5), b(6), b(7), r(8)]),
            ]
        );
    }

    #[test]
    fn prop_splitsIntoMultipleHunksUnlessTouching() {
        assert_eq!(
            group_diff(&[l(1), b(1), b(2), b(3), b(4), b(5), b(6), r(7)]),
            [(true, vec![l(1), b(1), b(2), b(3), b(4), b(5), b(6), r(7)])]
        );
    }

    #[test]
    fn prop_countDeltasWorks() {
        assert_eq!(count_delta(&[b(1), l(2), r(3), r(4), b(5)]), (3, 4));
    }

    #[test]
    fn prop_countDeltasWorks2() {
        assert_eq!(count_delta(&[]), (0, 0));
    }

    /// The straightforward full-matrix walk the linear-space `get_diff` must
    /// reproduce element for element: LCS by dynamic programming, then a
    /// forward walk preferring `Both`, then `First` on a tie.
    fn get_diff_reference(old: &[String], new: &[String]) -> Vec<DiffElem> {
        let n = old.len();
        let m = new.len();
        let mut dp = vec![vec![0i64; m + 1]; n + 1];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i][j] = if old[i] == new[j] {
                    dp[i + 1][j + 1] + 1
                } else {
                    dp[i + 1][j].max(dp[i][j + 1])
                };
            }
        }
        let mut out = Vec::new();
        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            if old[i] == new[j] {
                out.push(DiffElem::Both(old[i].clone()));
                i += 1;
                j += 1;
            } else if dp[i + 1][j] >= dp[i][j + 1] {
                out.push(DiffElem::First(old[i].clone()));
                i += 1;
            } else {
                out.push(DiffElem::Second(new[j].clone()));
                j += 1;
            }
        }
        while i < n {
            out.push(DiffElem::First(old[i].clone()));
            i += 1;
        }
        while j < m {
            out.push(DiffElem::Second(new[j].clone()));
            j += 1;
        }
        out
    }

    fn lines_of(s: &str) -> Vec<String> {
        s.chars().map(|c| c.to_string()).collect()
    }

    /// Every string over `alphabet` of length `0..=max_len`.
    fn all_strings(alphabet: &[char], max_len: usize) -> Vec<Vec<String>> {
        let mut out = vec![Vec::new()];
        let mut frontier = vec![Vec::<String>::new()];
        for _ in 0..max_len {
            let mut next = Vec::new();
            for s in &frontier {
                for c in alphabet {
                    let mut t = s.clone();
                    t.push(c.to_string());
                    next.push(t);
                }
            }
            out.extend(next.iter().cloned());
            frontier = next;
        }
        out
    }

    fn check_same(old: &[String], new: &[String]) {
        let want = get_diff_reference(old, new);
        let got = get_diff(old, new);
        assert_eq!(got, want, "old={old:?} new={new:?}");
    }

    #[test]
    fn matches_the_full_matrix_walk_on_every_small_pair() {
        let corpus = all_strings(&['a', 'b'], 7);
        for old in &corpus {
            for new in &corpus {
                check_same(old, new);
            }
        }
    }

    #[test]
    fn matches_the_full_matrix_walk_over_three_symbols() {
        let corpus = all_strings(&['a', 'b', 'c'], 5);
        for old in &corpus {
            for new in &corpus {
                check_same(old, new);
            }
        }
    }

    #[test]
    fn matches_the_full_matrix_walk_on_pseudorandom_larger_pairs() {
        // Deterministic xorshift so a failure is reproducible.
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for case in 0..400u64 {
            let alphabet = 1 + (case % 4);
            let n = (next() % 40) as usize;
            let m = (next() % 40) as usize;
            let mut make = |len: usize| -> Vec<String> {
                (0..len)
                    .map(|_| {
                        char::from(
                            b'a' + u8::try_from(next() % alphabet)
                                .expect("the alphabet has at most four letters"),
                        )
                    })
                    .map(|c| c.to_string())
                    .collect()
            };
            let old = make(n);
            let new = make(m);
            check_same(&old, &new);
        }
    }

    #[test]
    fn identical_inputs_are_all_both() {
        let old = lines_of("abcdef");
        let got = get_diff(&old, &old);
        assert_eq!(
            got,
            old.iter().cloned().map(DiffElem::Both).collect::<Vec<_>>()
        );
        check_same(&old, &old);
    }

    #[test]
    fn disjoint_inputs_delete_then_insert() {
        let old = lines_of("abc");
        let new = lines_of("xyz");
        assert_eq!(
            get_diff(&old, &new),
            vec![
                DiffElem::First("a".into()),
                DiffElem::First("b".into()),
                DiffElem::First("c".into()),
                DiffElem::Second("x".into()),
                DiffElem::Second("y".into()),
                DiffElem::Second("z".into()),
            ]
        );
        check_same(&old, &new);
    }

    #[test]
    fn one_sided_empty() {
        let old = lines_of("ab");
        assert_eq!(
            get_diff(&old, &[]),
            vec![DiffElem::First("a".into()), DiffElem::First("b".into())]
        );
        assert_eq!(
            get_diff(&[], &old),
            vec![DiffElem::Second("a".into()), DiffElem::Second("b".into())]
        );
        check_same(&old, &[]);
        check_same(&[], &old);
    }

    #[test]
    fn repeated_lines_match_the_earliest_row() {
        // The walk takes the diagonal as soon as the lines are equal, so the
        // surviving `a` is the first one, not the last.
        let old = lines_of("aa");
        let new = lines_of("a");
        assert_eq!(
            get_diff(&old, &new),
            vec![DiffElem::Both("a".into()), DiffElem::First("a".into())]
        );
        check_same(&old, &new);

        // The mirror case: an inserted duplicate lands after the match.
        assert_eq!(
            get_diff(&new, &old),
            vec![DiffElem::Both("a".into()), DiffElem::Second("a".into())]
        );
        check_same(&new, &old);
    }

    #[test]
    fn crossed_pair_prefers_the_deletion() {
        // Both single-line matches cost the same; the walk deletes first, so it
        // matches the second `b`, not the first `a`.
        let old = lines_of("ab");
        let new = lines_of("ba");
        assert_eq!(
            get_diff(&old, &new),
            vec![
                DiffElem::First("a".into()),
                DiffElem::Both("b".into()),
                DiffElem::Second("a".into()),
            ]
        );
        check_same(&old, &new);
    }

    #[test]
    fn moved_block() {
        let old = lines_of("abcdefgh");
        let new = lines_of("efghabcd");
        check_same(&old, &new);
    }

    #[test]
    fn duplicated_block() {
        let old = lines_of("abcd");
        let new = lines_of("abcdabcd");
        check_same(&old, &new);
        let old = lines_of("xabcdy");
        let new = lines_of("xabcdabcdy");
        check_same(&old, &new);
    }

    #[test]
    fn many_equal_lines() {
        let old = vec!["x".to_string(); 30];
        let mut new = vec!["x".to_string(); 25];
        new.push("y".to_string());
        check_same(&old, &new);
        check_same(&new, &old);
    }

    #[test]
    fn large_input_is_linear_space() {
        // A matrix for this would have been 4001 * 4001 i64 (128 MB); the real
        // 20k-line case is covered end-to-end against the oracle, and is only
        // kept out of here because the unoptimized test build is slow.
        let old: Vec<String> = (0..4_000).map(|i| format!("line {i}")).collect();
        let mut new = old.clone();
        new[2_000] = "changed".to_string();
        let got = get_diff(&old, &new);
        assert_eq!(got.len(), 4_001);
        assert_eq!(got[2_000], DiffElem::First("line 2000".to_string()));
        assert_eq!(got[2_001], DiffElem::Second("changed".to_string()));
        assert_eq!(got.iter().filter(|d| is_both(d)).count(), 3_999);
    }

    /// Upstream's recursive `hunt`/`gather`, kept as the reference the loop in
    /// `group_diff` must agree with.
    fn group_diff_reference(diffs: &[DiffElem]) -> Vec<(bool, Vec<DiffElem>)> {
        fn prepend(x: DiffElem, current: Vec<DiffElem>) -> Vec<DiffElem> {
            let mut v = Vec::with_capacity(current.len() + 1);
            v.push(x);
            v.extend(current);
            v
        }
        fn split_at_ctx(current: &[DiffElem], k: usize) -> (Vec<DiffElem>, Vec<DiffElem>) {
            let head: Vec<DiffElem> = current.iter().take(k).cloned().collect();
            let tail: Vec<DiffElem> = current.iter().skip(k).cloned().collect();
            (head, tail)
        }
        fn reversed(mut v: Vec<DiffElem>) -> Vec<DiffElem> {
            v.reverse();
            v
        }
        fn hunt(current: Vec<DiffElem>, list: &[DiffElem]) -> Vec<(bool, Vec<DiffElem>)> {
            if list.is_empty() {
                return vec![(false, reversed(current))];
            }
            if is_both(&list[0]) {
                return hunt(prepend(list[0].clone(), current), &list[1..]);
            }
            let (context, previous) = split_at_ctx(&current, CONTEXT);
            let mut out = vec![(false, reversed(previous))];
            out.extend(gather(context, 0, list));
            out
        }
        fn gather(
            current: Vec<DiffElem>,
            n: usize,
            list: &[DiffElem],
        ) -> Vec<(bool, Vec<DiffElem>)> {
            if list.is_empty() {
                let (extras, patch) = split_at_ctx(&current, n.saturating_sub(CONTEXT));
                return vec![(true, reversed(patch)), (false, reversed(extras))];
            }
            if is_both(&list[0]) && n == CONTEXT * 2 {
                let (context, previous) = split_at_ctx(&current, CONTEXT);
                let mut out = vec![(true, reversed(previous))];
                out.extend(hunt(context, list));
                return out;
            }
            if is_both(&list[0]) {
                return gather(prepend(list[0].clone(), current), n + 1, &list[1..]);
            }
            gather(prepend(list[0].clone(), current), 0, &list[1..])
        }
        hunt(Vec::new(), diffs)
            .into_iter()
            .filter(|(_, l)| !l.is_empty())
            .collect()
    }

    #[test]
    fn group_diff_matches_the_recursive_reference() {
        // Every element sequence of length 0..=9 over {Both, First, Second}.
        let mut corpus: Vec<Vec<DiffElem>> = vec![Vec::new()];
        let mut frontier: Vec<Vec<DiffElem>> = vec![Vec::new()];
        for _ in 0..9 {
            let mut next = Vec::new();
            for s in &frontier {
                for k in 0..3 {
                    let mut t = s.clone();
                    let n = t.len();
                    t.push(match k {
                        0 => b(n),
                        1 => l(n),
                        _ => r(n),
                    });
                    next.push(t);
                }
            }
            corpus.extend(next.iter().cloned());
            frontier = next;
        }
        // Only the shapes with a long enough context run reach every state, so
        // check the short ones exhaustively and a few long ones besides.
        for s in &corpus {
            assert_eq!(group_diff(s), group_diff_reference(s), "{s:?}");
        }
        let long: Vec<DiffElem> = (0..60)
            .map(|i| match i % 11 {
                4 => l(i),
                9 => r(i),
                _ => b(i),
            })
            .collect();
        assert_eq!(group_diff(&long), group_diff_reference(&long));
    }

    #[test]
    fn large_diff_groups_without_deep_recursion() {
        // The recursive form recursed once per element and copied the whole
        // accumulator each time, so this size used to overflow the stack.
        let n = 20_000;
        let old: Vec<String> = (0..n).map(|i| format!("line {i}")).collect();
        let mut new = old.clone();
        new[n / 2] = "changed".to_string();
        let d = get_diff(&old, &new);
        assert_eq!(d.len(), n + 1);
        let hunks = group_diff(&d);
        // One hunk around the change, with the untouched runs either side.
        assert_eq!(hunks.len(), 3);
        assert!(hunks[1].0);
        assert_eq!(hunks[1].1.len(), 8);
    }

    #[test]
    fn whole_line_replacement_groups_deletions_first() {
        let old = vec!["a".to_string(), "b".to_string()];
        let new = vec!["x".to_string(), "y".to_string()];
        let d = get_diff(&old, &new);
        assert_eq!(
            d,
            vec![
                DiffElem::First("a".to_string()),
                DiffElem::First("b".to_string()),
                DiffElem::Second("x".to_string()),
                DiffElem::Second("y".to_string()),
            ]
        );
    }
}
