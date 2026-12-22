#!/usr/bin/env bash
# Drafts a GitHub release of the firmware version in app/Cargo.toml, with the
# images already built by make-image.sh and tested on a Climb. Publishing the
# draft on GitHub updates the web page, which then offers it to users.
#   tools/release.sh <notes.md>
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
notes=${1:?usage: tools/release.sh <notes.md>}
fail() { echo "release: $*" >&2; exit 1; }
[ -s "$notes" ] || fail "$notes is missing or empty; the web page shows it as what is new"
notes=$(cd "$(dirname "$notes")" && pwd)/$(basename "$notes")
cd "$root"

version=$(grep -m1 '^version' app/Cargo.toml | cut -d'"' -f2)
commit=$(git rev-parse HEAD)
[ -z "$(git status --porcelain -- .)" ] || fail "fw/ has changes that are not committed"
gh api "repos/{owner}/{repo}/commits/$commit" --silent || fail "commit $commit is not on GitHub; push it first"
! gh release view "v$version" >/dev/null 2>&1 || fail "v$version already has a release; raise the version in app/Cargo.toml"

# The release has to be the image that was tested, so a rebuild must not differ.
images=(openclimb.bin openclimb-bootloader.bin openclimb-bootstrap.bin)
tested=$(mktemp -d)
trap 'rm -rf "$tested"' EXIT
[ -f "target/openclimb-$version.bin" ] || fail "openclimb $version was never built; run tools/make-image.sh and test it first"
cp "target/openclimb-$version.bin" "$tested/openclimb.bin"
cp target/openclimb-bootloader.bin target/openclimb-bootstrap.bin "$tested/"
tools/make-image.sh
for f in "${images[@]}"; do
  cmp -s "target/$f" "$tested/$f" && continue
  for g in "${images[@]}"; do cp "$tested/$g" "target/$g"; done
  cp "$tested/openclimb.bin" "target/openclimb-$version.bin"
  fail "$f differs from the one built before; run tools/make-image.sh and test it on a Climb"
done

gh release create "v$version" --draft --target "$commit" --title "openclimb $version" --notes-file "$notes" "${images[@]/#/$tested/}"
echo "Review the draft on GitHub and publish it there."
