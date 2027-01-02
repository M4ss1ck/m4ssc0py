#!/bin/bash
# Prints the notes of a release: ./scripts/release-notes.sh v1.2.3
#
# GitHub only looks for the previous release in the history of the tag. Release tags are on their
# release branch, and squash merging leaves that commit out of main, so GitHub goes back too far
# and repeats old changes. Here the previous release is the published one with the next lower version.

set -euo pipefail

TAG=${1:?give a tag, for example: v1.2.3}
REPO=${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner --jq .nameWithOwner)}

PUBLISHED=$(gh api --paginate "repos/$REPO/releases" --jq '.[] | select(.draft | not) | .tag_name')
PREVIOUS=$(printf '%s\n' "$PUBLISHED" "$TAG" | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -Vu |
    awk -v tag="$TAG" '$0 == tag { print last; exit } { last = $0 }')
echo "Changes in $TAG since ${PREVIOUS:-the beginning}" >&2

ARGS=(-f tag_name="$TAG")
[ -z "$PREVIOUS" ] || ARGS+=(-f previous_tag_name="$PREVIOUS")
NOTES=$(gh api "repos/$REPO/releases/generate-notes" "${ARGS[@]}" --jq .body)

# The pull requests that release.sh opens only set the version.
sed -E '/^\* chore: release [0-9]+\.[0-9]+\.[0-9]+ by @/d' <<< "$NOTES"
