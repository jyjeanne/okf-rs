#!/usr/bin/env bash
# Regenerates v08-plain/ from project-a/ with the released okf-rs 0.8.0 binary.
#
# Usage: tests/fixtures/upgrade-0.8/generate-v08-plain.sh <path-to-okf-rs-0.8.0-binary>
#
# The project is copied into a temporary git repository with a fixed author,
# committer and date, so the commit id that okf-rs 0.8.0 records as the root
# index's `source_revision` is the same on every run. v08-edited/ is not
# touched: its hand edits are listed in README.md.
set -euo pipefail

if [ "$#" -ne 1 ]; then
    echo "usage: $0 <path-to-okf-rs-0.8.0-binary>" >&2
    exit 2
fi
bin=$1
version=$("$bin" --version)
if [ "$version" != "okf-rs 0.8.0" ]; then
    echo "expected okf-rs 0.8.0, got: $version" >&2
    exit 1
fi

here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

cp -R "$here/project-a" "$work/project"
cd "$work/project"

export GIT_AUTHOR_NAME="okf-rs fixtures"
export GIT_AUTHOR_EMAIL="fixtures@example.invalid"
export GIT_AUTHOR_DATE="2026-11-01T12:00:00Z"
export GIT_COMMITTER_NAME="$GIT_AUTHOR_NAME"
export GIT_COMMITTER_EMAIL="$GIT_AUTHOR_EMAIL"
export GIT_COMMITTER_DATE="$GIT_AUTHOR_DATE"
git -c init.defaultBranch=main init --quiet
git -c core.autocrlf=false add -A
git -c core.autocrlf=false commit --quiet -m "Upgrade fixture, state A"
echo "state A commit: $(git rev-parse HEAD)"

"$bin" generate --no-cache --output knowledge .

rm -rf "$here/v08-plain"
cp -R knowledge "$here/v08-plain"
echo "wrote $here/v08-plain"
