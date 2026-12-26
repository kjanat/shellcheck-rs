#!/usr/bin/env bash
# Keeps the Bench comment of a pull request up to date.
#
#   bench-comment.sh pending            mark the numbers of an earlier run as old
#   bench-comment.sh result DIRECTORY   replace them with the results of this run
#
# Needs GH_TOKEN, GITHUB_REPOSITORY, PR, HEAD_SHA and RUN_URL, and for `result`
# also RESULT (how the measurement ended) and ARTIFACT_URL. Call it from the
# root of a checkout of the base branch: this is trusted code that reads data of
# the pull request, and what it cannot read becomes a link.
set -euo pipefail

start='<!-- rshellcheck-bench:start -->'
end='<!-- rshellcheck-bench:end -->'
pending='<!-- rshellcheck-bench:pending -->'
work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT

find_comment() {
	# `--paginate` applies `--jq` to each page, so take the last id overall.
	gh api --paginate "repos/${GITHUB_REPOSITORY}/issues/${PR}/comments" --jq '
    .[] | select(
      .user.login == "github-actions[bot]" and
      (.body | contains("<!-- rshellcheck-bench"))
    ) | .id
  ' | tail -n 1
}

old_body() {
	gh api "repos/${GITHUB_REPOSITORY}/issues/comments/${comment}" --jq .body >"${work}/old.md"
}

update() {
	gh api --method PATCH "repos/${GITHUB_REPOSITORY}/issues/comments/${comment}" \
		-F "body=@$1" --jq .html_url
}

mark_pending() {
	if [[ -z "${comment}" ]]; then return; fi
	old_body
	jq -nr --rawfile old "${work}/old.md" --arg start "${start}" --arg pending "${pending}" \
		--arg note "**These numbers are old.** [A newer run](${RUN_URL}) measures \`${HEAD_SHA:0:12}\` and has not reported yet." '
    ($old | rtrimstr("\n") | gsub("[^\n]*" + $pending + "\\s*"; "")) as $old
      | "\($note) \($pending)\n\n" as $note
      | ($old | split($start)) as $parts
      | if $parts | length > 1
        then $parts[0] + $start + "\n" + $note + ($parts[1:] | join($start) | ltrimstr("\n"))
        else $note + $old
      end
  ' >"${work}/comment.md"
	update "${work}/comment.md"
}

# The section for this run. `$1` is the directory with its results.
section() {
	local evidence="[run](${RUN_URL})" title="## PR #${PR} against master" revision="\`${HEAD_SHA:0:12}\`"
	if [[ -n "${ARTIFACT_URL}" ]]; then evidence+=" and its [evidence](${ARTIFACT_URL})"; fi
	echo "${start}"
	if [[ "${RESULT}" != success ]]; then
		printf '%s\n\n' "${title}"
		printf '**No result** for %s: the measurement did not finish. See the %s.\n\n' "${revision}" "${evidence}"
	elif ! render "$1"; then
		printf '%s\n\n' "${title}"
		printf 'The results for %s cannot be shown here: master does not know their format, or they could not be read. See the %s.\n\n' "${revision}" "${evidence}"
	else
		cat "${work}/head.md"
		if uv run --no-project --with-editable ./benchmarks bench summary "$1" --artifact-url "${ARTIFACT_URL}" >"${work}/report.md"; then
			printf '<details><summary>Full report</summary>\n\n'
			cat "${work}/report.md"
			printf '\n</details>\n\n'
		else
			printf 'The full report could not be shown here. See the %s.\n\n' "${evidence}"
		fi
	fi
	echo "<sub>[Bench run](${RUN_URL})</sub>"
	echo "${end}"
}

# Into a file, because jq can print a part and then fail.
render() {
	jq -r --arg pr "${PR}" --arg head "${HEAD_SHA}" --slurpfile run "$1/run.json" \
		-f .github/scripts/bench-comment.jq "$1/summary.json" >"${work}/head.md"
}

post_result() {
	section "$1" >"${work}/section.md"
	if [[ -z "${comment}" ]]; then
		# The failed check says enough when there are no old numbers to replace.
		if [[ "${RESULT}" != success ]]; then return; fi
		gh api --method POST "repos/${GITHUB_REPOSITORY}/issues/${PR}/comments" \
			-F "body=@${work}/section.md" --jq .html_url
		return
	fi
	old_body
	# Only the marked section changes, so text written around it survives.
	jq -nr --rawfile old "${work}/old.md" --rawfile section "${work}/section.md" \
		--arg start "${start}" --arg end "${end}" '
    ($old | rtrimstr("\n")) as $old
      | ($section | rtrimstr("\n")) as $section
      | if ($old | contains($start)) and ($old | contains($end))
        then ($old | split($start)[0]) + $section + ($old | split($end)[1:] | join($end))
        else $section
      end
  ' >"${work}/comment.md"
	update "${work}/comment.md"
}

comment=$(find_comment)
case "${1-}" in
	pending) mark_pending ;;
	result) post_result "$2" ;;
	*)
		echo "usage: bench-comment.sh pending | result DIRECTORY" >&2
		exit 2
		;;
esac
