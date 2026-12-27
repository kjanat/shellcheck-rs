# Renders the head of the Bench pull request comment from `summary.json`.
# Usage: jq -r --arg pr N --arg head SHA --slurpfile run run.json -f bench-comment.jq summary.json
# The base branch owns this file, but the measured revision writes the data. So
# it fails on a version it does not know, and `bench-comment.sh` posts a link.
def f2: (. * 100 | round) as $n | "\($n / 100 | floor).\($n % 100 | tostring | if length < 2 then "0" + . else . end)";
def percent: (. - 1) * 1000 | round / 10 | if . == 0 then 0 else . end;
def positive: type == "number" and . > 0;
def oneline: gsub("\\s+"; " ");
def count: if . == 1 then "1 workload" else "\(.) workloads" end;
# "3 workloads", or "2 of 3 workloads" when some are left out.
def of($all): if . == $all then count else "\(.) of \($all | count)" end;
def name($s): $run[0].scenarios[$s] as $x
  | (if ($x.label // "") != "" then $x.label else $s end) + " (" + ({gcc: "GCC", json1: "JSON"}[$x.format] // $x.format) + ")";
def commit($sha): "[`\($sha[0:12])`](\(.repo | rtrimstr("/") | rtrimstr(".git"))/commit/\($sha))";
def candidate($name): [$run[0].candidates[] | select(.name == $name)][0] // error("no candidate \($name)");
def flagged($prefix): map(select(startswith($prefix)));
def blocked: (flagged("not comparable") + flagged("excluded") + flagged("timed once"))[0];
# The first reason of the pull request, or else that of master, which is named.
def reason(f): (.pr | f) // (.master | f | values | "master: \(.)");
def interval: "**\(.[0] | f2)×** [\(.[1] | f2), \(.[2] | f2)]";
def bounds: (min / 5 | floor) * 5 - 5, (max / 5 | ceil) * 5 + 5;
def chart($title; $axis; $series):
  ([$series[].values[]] + [0]) as $all
  | [$all | bounds] as [$low, $high]
  | "```mermaid",
    "---",
    "config:",
    "  xyChart:",
    "    width: 900",
    "    height: 320",
    "---",
    "xychart-beta",
    "    title \"\($title)\"",
    "    x-axis [\($axis | map("\"\(.)\"") | join(", "))]",
    "    y-axis \"%\" \($low) --> \($high)",
    ($series[] | "    \(.kind) \"\(.name)\" [\(.values | map(tostring) | join(", "))]"),
    "```";
if .version != 1 or $run[0].version != 2 then
  error("unknown result format: summary \(.version), run \($run[0].version)")
else . end
| . as $summary
# One row for each workload that was planned, also when it has no numbers.
| [$run[0].scenarios | keys_unsorted[] as $s
    | $run[0].precheck[$s] as $check
    | $summary.descriptives[$s] as $cell
    | ([$summary.flags[$s] | .pr[]?, .master[]?]) as $flags
    | [$summary.comparisons[] | select(.scenario == $s and .candidate == "pr" and .reference == "master")][0] as $pair
    | ($check.pr.parity // "unknown") as $parity
    # A cell without samples still has the time of its one run in the output check.
    | [("pr", "master") as $c | $cell[$c].median // ($check[$c] | select(.status == "slow") | .wall_s)] as $seconds
    | [$cell.pr.peak_rss_median, $cell.master.peak_rss_median] as $peaks
    | [$pair.speedup_median, $pair.speedup_median_ci[1], $pair.speedup_median_ci[0]] as $speedups
    | {
        s: $s,
        name: name($s),
        parity: $parity,
        deviations: ($check.pr.deviations // []),
        unchecked: ($check | reason(select(. and .status != "ok" and .status != "slow") | .reason) // "no result" | oneline),
        verdict: $pair.verdict,
        # The time ratio with its interval, only where the analysis allows one.
        ratio: (if $pair.verdict != "n/a" and ($speedups | all(positive)) then $speedups | map(1 / .) else null end),
        unsteady: [
          if $flags | flagged("noisy") != [] then "noisy" else empty end,
          if $flags | flagged("drift") != [] then "drift" else empty end,
          if $flags | flagged("only ") != [] then "few samples" else empty end
        ],
        once: (if ($parity == "identical" or $parity == "sanctioned") and ($flags | flagged("timed once") != [] and flagged("not comparable") == [])
            and ($seconds | length == 2 and all(positive)) then $seconds else null end),
        withheld: ($summary.flags[$s] | reason(. // [] | blocked) // (if $cell.pr and $cell.master then "no usable interval" else "no timed runs" end) | oneline),
        memory: (if ($flags | flagged("not comparable") == []) and ($peaks | all(positive)) then $peaks[0] / $peaks[1] else null end)
      }] as $rows
| ($rows | length) as $all
| [$rows[] | select(.parity == "identical")] as $same
| [$rows[] | select(.parity == "differs")] as $differs
| [$rows[] | select(.parity == "sanctioned")] as $sanctioned
| ($rows - $same - $differs - $sanctioned) as $unchecked
| [$rows[] | select(.ratio)] as $compared
| [$compared[] | select(.unsteady == [])] as $steady
| ($compared - $steady) as $unsteady
| [$steady[] | select(.verdict == "slower" or .verdict == "faster")] as $changed
| [$rows[] | select(.ratio == null and .once)] as $once
| ($rows - $compared - $once) as $withheld
| [$rows[] | select(.memory)] as $memory
| (candidate("pr") as $merge | candidate("master") as $master
  | "## PR #\($pr) against master",
    "",
    "Measured \($merge | commit($merge.pin)), which is \($merge | commit($head)) merged into master, against master \($master | commit($master.pin))."),
  "",
  (if $all == 0 then "- **Output** was not checked on any workload"
   elif $differs != [] then "- **Output differs** from master on \($differs | length | of($all))"
   elif $same == [] then "- **Output** has no exact match with master on \($all | count)"
   else "- **Output** matches master exactly on \($same | length | of($all))" end),
  ($differs[] | "  - **differs**: \(.name)"),
  ($sanctioned[] | if .deviations == [] then "  - same findings, other bytes: \(.name)"
    else "  - sanctioned differences only: \(.name), \(.deviations | map("`\(.)`") | join(", "))" end),
  ($unchecked[] | "  - not checked: \(.name), \(.unchecked)"),
  (if $steady == [] then "- **Time** has no steady comparison"
   elif $changed == [] then "- **Time** shows no significant change on \($steady | length | of($all))"
   else "- **Time** changed on \($changed | length | of($all))" end),
  ($changed[] | "  - **\(.verdict)** \(.name): \(.ratio | interval)"),
  ($once[] | "  - timed once, no interval: \(.name): about **\(.once[0] / .once[1] | f2)×**, \(.once[0] | f2) s against \(.once[1] | f2) s"),
  ($unsteady[] | "  - measure again (\(.unsteady | join(", "))): \(.name): \(.ratio | interval)"),
  ($withheld[] | "  - no comparison: \(.name), \(.withheld)"),
  (if $memory == [] then "- **Peak memory** was not compared"
   else ($memory | max_by(.memory)) as $top
     | "- **Peak memory** is at most **\($top.memory | f2)×** that of master on \($memory | length | of($all)), the most on \($top.name)" end),
  "",
  "Ratios are the pull request over master, with 95% intervals.",
  "",
  (if $compared != [] then
    chart("Median time change against master in %"; [$compared[].s];
      [{kind: "bar", name: "median", values: [$compared[].ratio[0] | percent]},
       {kind: "line", name: "95% CI high", values: [$compared[].ratio[2] | percent]},
       {kind: "line", name: "95% CI low", values: [$compared[].ratio[1] | percent]}]), ""
   else empty end),
  (if $memory != [] then
    chart("Peak memory change against master in %"; [$memory[].s];
      [{kind: "bar", name: "peak RSS", values: [$memory[].memory | percent]}]), ""
   else empty end)
