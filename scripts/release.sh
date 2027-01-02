#!/bin/bash
# Publishes a release: ./scripts/release.sh 0.2.0 (or: pnpm release 0.2.0)
#
# Tests the code, sets the version, pushes the tag and waits until GitHub has built and
# published the downloads. The version change goes on its own branch, with a pull request to main.

set -Eeuo pipefail
cd "$(dirname "$0")/.."

say() { printf '\033[0;32m==>\033[0m %s\n' "$1"; }
stop() { printf '\033[0;31mStopped:\033[0m %s\n' "$1" >&2; exit 1; }

VERSION=${1:-}
TAG="v$VERSION"
BRANCH="release-$VERSION"
[[ $VERSION =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || stop "give a version, for example: pnpm release 1.2.3"
gh auth status >/dev/null 2>&1 || stop "sign in to GitHub first with: gh auth login"
[ -z "$(git status --porcelain)" ] || stop "commit or stash your changes first."

git fetch -q origin main --tags
git merge-base --is-ancestor origin/main HEAD || stop "this branch is behind main. Run: git pull"
if git rev-parse -q --verify "refs/tags/$TAG" >/dev/null; then
    stop "$TAG already exists. If its build failed, retry with: gh run rerun RUN_ID --failed"
fi
LAST=$(git tag --list 'v*' --sort=-v:refname | head -n 1)
[ "$(printf '%s\n' "$LAST" "$TAG" | sort -V | tail -n 1)" = "$TAG" ] || stop "$TAG is older than $LAST."
if ! git diff --quiet origin/main HEAD; then
    say "This release has changes that are not in main yet:"
    git log --oneline origin/main..HEAD
fi

say "Setting the version to $VERSION"
FROM=$(git symbolic-ref -q --short HEAD || git rev-parse HEAD)
git switch -qc "$BRANCH"
# Until the commit, a failure puts everything back. The files had no changes before.
VERSION_FILES=(package.json src-tauri/Cargo.toml src-tauri/Cargo.lock src-tauri/tauri.conf.json)
trap 'git checkout -q HEAD -- "${VERSION_FILES[@]}"; git switch -q "$FROM"; git branch -qD "$BRANCH"' ERR
# Only the first match in each file is the app's own version.
for file in package.json src-tauri/tauri.conf.json; do
    sed -i "0,/\"version\": /s/\"version\": \"[^\"]*\"/\"version\": \"$VERSION\"/" "$file"
done
sed -i "0,/^version = /s/^version = \".*\"/version = \"$VERSION\"/" src-tauri/Cargo.toml
(cd src-tauri && cargo update -q --workspace)

say "Running the tests"
pnpm install --frozen-lockfile
pnpm test
pnpm build
(cd src-tauri && cargo test -q --locked)

git add "${VERSION_FILES[@]}"
git commit -qm "chore: bump version to $VERSION"
trap - ERR
git tag -a "$TAG" -m "Release $TAG"
say "Pushing $TAG"
git push -q --atomic -u origin "$BRANCH" "$TAG"
gh pr create --head "$BRANCH" --base main --title "chore: release $VERSION" \
    --body "Sets the version to $VERSION. The downloads come from the tag, so they don't wait for this." ||
    say "The pull request was not opened. Open it by hand for $BRANCH."

say "Waiting for GitHub to build it"
COMMIT=$(git rev-parse HEAD)
RUN=
for _ in {1..30}; do
    RUN=$(gh run list --workflow release.yml --commit "$COMMIT" --json databaseId --jq '.[0].databaseId // empty')
    [ -z "$RUN" ] || break
    sleep 2
done
[ -n "$RUN" ] || stop "the build did not start. Look at the Actions page on GitHub."
gh run watch "$RUN" --exit-status --interval 15 >/dev/null ||
    stop "the build failed, so nothing was published. See it with: gh run view $RUN --log-failed
Retry with: gh run rerun $RUN --failed"

say "Published:"
gh release view "$TAG" --json url,assets --jq '.url, (.assets[].name | "  " + .)'
