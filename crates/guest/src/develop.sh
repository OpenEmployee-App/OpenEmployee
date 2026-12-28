#!/bin/sh
# Runs as an unprivileged UID inside the networkless guest mount namespace.
# $1..$4 are controller-selected, validated values, never a model command line.
set -eu
export GIT_TERMINAL_PROMPT=0
export GIT_CONFIG_NOSYSTEM=1
export GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=OpenEmployee
export GIT_AUTHOR_EMAIL=workspace@example.invalid
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME"
export GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
if [ ! -d /work/repo/.git ]; then
    printf '%s  /source.bundle\n' "$1" | /usr/bin/sha256sum -c - >/dev/null
    /usr/bin/git clone --no-checkout --no-local -- /source.bundle /work/repo
    /usr/bin/git -C /work/repo checkout -b "$3" "$2"
    test "$(/usr/bin/git -C /work/repo rev-parse HEAD)" = "$2"
    printf '%s\n' "$1" >/work/.checkout
fi
test "$(cat /work/.checkout)" = "$1"
cd /work/repo
if [ "$4" = native ]; then
    exec /usr/bin/sh -eu /program
else
    exec "/usr/libexec/openemployee-agents/$4" </program
fi
