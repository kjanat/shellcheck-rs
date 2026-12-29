#!/bin/sh
# smoke.sh VERSION COMMAND...: the CLI that COMMAND runs prints VERSION, passes a clean script and reports SC2086.
set -eu
version=$1
shift
unset SHELLCHECK_OPTS
"$@" --version | grep -Fqx "version: ${version}"
clean=$(printf '#!/bin/sh\necho hello\n' | "$@" --norc -f gcc -)
test -z "${clean}"
status=0
dirty=$(printf '#!/bin/sh\necho %s\n' "\$x" | "$@" --norc -f gcc -) || status=$?
test "${status}" -eq 1
case ${dirty} in *SC2086*) ;; *) exit 1 ;; esac
