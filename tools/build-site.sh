#!/usr/bin/env bash
# Assembles the web page for GitHub Pages in a new folder: the page from this
# checkout, and the images and notes of the latest GitHub release. Needs
# host/build-web.sh to have run, and gh signed in (GH_REPO=owner/repo outside
# a clone of the repository).
#   tools/build-site.sh <folder>
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
out=${1:?usage: tools/build-site.sh <folder>}
fail() { echo "build-site: $*" >&2; exit 1; }
[ ! -e "$out" ] || fail "$out already exists"
[ -f "$root/web/pkg/openclimb_web.js" ] || fail "run host/build-web.sh first"

latest=$(gh api 'repos/{owner}/{repo}/releases/latest') || fail "no published release found"
tag=$(jq -r .tag_name <<<"$latest")
version=${tag#v}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "the latest release is tagged $tag, not v<version>"

mkdir -p "$out/firmware/$version"
cp -R "$root"/web/{index.html,design.html,style.css,js,fonts,pkg} "$out/"

images='{}'
for name in openclimb.bin openclimb-bootloader.bin openclimb-bootstrap.bin; do
  file="$out/firmware/$version/$name"
  gh release download "$tag" --pattern "$name" --output "$file" || fail "release $tag has no $name"
  sum=$(sha256sum "$file" | cut -d' ' -f1)
  published=$(jq -r --arg name "$name" '.assets[] | select(.name == $name) | .digest' <<<"$latest")
  [ "$published" = "sha256:$sum" ] || fail "$name does not match the checksum GitHub lists ($published)"
  images=$(jq --arg name "$name" --arg path "$version/$name" --arg sum "$sum" '.[$name] = {path: $path, sha256: $sum}' <<<"$images")
done

gh api --paginate --slurp 'repos/{owner}/{repo}/releases?per_page=100' |
  jq --arg latest "$version" --argjson images "$images" --arg page "$(jq -r .html_url <<<"$latest")" '{
    latest: $latest,
    images: $images,
    repository: ($page | sub("/releases/.*"; "")),
    releases: [.[][] | select((.draft or .prerelease | not) and (.tag_name | test("^v[0-9]+\\.[0-9]+\\.[0-9]+$")))
      | {version: .tag_name[1:], date: .published_at, notes: (.body // ""), url: .html_url}]
      | sort_by(.version | split(".") | map(tonumber)) | reverse
  }' > "$out/firmware/releases.json"
echo "$out: the page with openclimb $version"
