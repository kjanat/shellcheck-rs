#!/usr/bin/env bash
# Fetch the pinned repositories whose scripts both tools are compared on.
#
# Usage: tools/real-scripts.sh
set -euo pipefail

declare -A revisions=(
	["Bash-it/bash-it"]=362e8027430b21a3478964f66902e85b2a522c0e
	["akinomyoga/ble.sh"]=152942758f567e51fd17bdc7b3783d27b3c476aa
	["community-scripts/ProxmoxVE"]=e7135ac1eab9416b47ff34346570950389166f83
	["dokku/dokku"]=8e8db39e86b53d09b321580c1ddecea956312861
	["git/git"]=dec13ab65fd1479d0d70a320aeac692fd289dcf2
	["ko1nksm/shellspec"]=f2d13f991885ef44e6b54e571e0842222251b111
	["omacom/omarchy"]=8ede5561a7fcd018d955f3a731f11ba2dcc9cde4
	["openwrt/openwrt"]=6940081090f51d46b54afe50891fa724056656e4
	["pyenv/pyenv"]=5d0b59c65816bf2b7b533ad984634a943c78bbb5
	["scop/bash-completion"]=dc94fc006f368b9f520c05e586c67a108f96abb6
)

# Git sets these for a hook, and they would point the commands below at another repository.
# Settings that the environment gives stay.
mapfile -t inherited < <(git rev-parse --local-env-vars | grep -v '^GIT_CONFIG')
unset "${inherited[@]}"

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
target="${root}/.cache/real-scripts"

# The comparison reads every script below the directory, and each checkout loses what is no part
# of its revision. So only the pinned checkouts may be there, and none through a link.
if [[ -L "${target}" ]]; then
	echo "real-scripts: ${target} is a link; remove it" >&2
	exit 1
fi
mkdir -p "${target}"
# The loop reads from a pipe, so that the script also stops when `find` fails.
find "${target}" -mindepth 1 -maxdepth 2 -print0 | while IFS= read -r -d '' entry; do
	name="${entry#"${target}/"}"
	if [[ ! -L "${entry}" && -d "${entry}" ]]; then
		[[ "${name}" == */* && -z "${revisions[${name}]:-}" ]] || continue
	fi
	echo "real-scripts: ${entry} is no checkout of a pinned repository; remove it" >&2
	exit 1
done

for repository in "${!revisions[@]}"; do
	revision="${revisions[${repository}]}"
	source="${target}/${repository}"
	# A link belongs to another directory, and so does the `.git` file of a linked worktree. The
	# comparison refuses such a file as well.
	for own in .git .git/info; do
		if [[ -L "${source}/${own}" || (-e "${source}/${own}" && ! -d "${source}/${own}") ]]; then
			echo "real-scripts: ${source}/${own} is no directory of this checkout; remove ${source}" >&2
			exit 1
		fi
	done
	head="$(git -C "${source}" rev-parse --verify --quiet HEAD 2>/dev/null)" || head=""
	if [[ "${head}" != "${revision}" ]]; then
		git init --quiet "${source}"
	fi
	# The commands below overwrite and delete files in the work tree that git finds. A setting such
	# as core.worktree can name another directory.
	worktree="$(git -C "${source}" rev-parse --show-toplevel)" || worktree=""
	if [[ ! "${worktree}" -ef "${source}" ]]; then
		echo "real-scripts: the work tree of ${source} is '${worktree}'; remove ${source}" >&2
		exit 1
	fi
	# The scripts have to hold the bytes of the revision. The settings of the user can make git write
	# others, such as core.autocrlf, and so can the attributes in the repository. This file goes
	# before both.
	mkdir -p "${source}/.git/info"
	rm -f "${source}/.git/info/attributes"
	echo '* -text -filter -ident -working-tree-encoding' >"${source}/.git/info/attributes"
	if [[ "${head}" != "${revision}" ]]; then
		git -C "${source}" fetch --quiet --depth=1 "https://github.com/${repository}.git" "${revision}"
		git -C "${source}" checkout --quiet --force --detach FETCH_HEAD
	fi
	# A sparse checkout holds a part of the revision, and the commands below leave it a part.
	# Git reads the setting as a boolean, which has more spellings than `true`.
	if [[ "$(git -C "${source}" config --type=bool --get core.sparseCheckout)" == true ]]; then
		git -C "${source}" sparse-checkout disable
	fi
	# The comparison reads the revision in `.git/HEAD`, which names a branch in a clone made by hand.
	# Forced, because git refuses to leave an index with unresolved entries, as a stash that did not
	# apply leaves it, and the reset below would never run.
	git -C "${source}" checkout --quiet --force --detach
	# The reset below leaves a file as it is when the index says that it did not change, or marks it
	# as one that git is not to look at. Without an index it writes every file.
	rm -f "${source}/.git/index"
	# A changed or added file is no part of the revision, and it would be compared as well. With
	# core.ignoreStat, git would mark each file that it writes.
	git -C "${source}" -c core.ignoreStat=false reset --quiet --hard "${revision}"
	git -C "${source}" clean --quiet -ffdx
	echo "Scripts: ${source} at ${revision}"
done
