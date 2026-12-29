#!/usr/bin/env bash
# Checks that a release has the two ready-to-play Android APKs the README links to, and that they are the right ones:
#   check-android-apks.sh <tag> [minutes to wait for them]
# They are made on the maintainer's computer (they need the ROMs and the signing key, which never leave it) and added
# to the release by hand, so the release workflow waits for them and fails when they don't come. Needs gh (GH_TOKEN,
# GITHUB_REPOSITORY), apksigner and aapt.
set -euo pipefail

tag=$1
wait_minutes=${2:-0}
files="MKDSrust-android-usa.apk MKDSrust-android-europe.apk SHA256SUMS-android.txt"
# The certificate of every APK released so far. Android installs an update only when it is signed by the same key.
cert=7df383f8fca3f0d0e3c0f093ddc2289cf8425a60c837f2cc4aea4ba5d72815d8

deadline=$((SECONDS + wait_minutes * 60))
while :; do
  missing=""
  if assets=$(gh release view "$tag" --repo "$GITHUB_REPOSITORY" --json assets --jq '.assets[].name'); then
    for f in $files; do
      grep -qxF "$f" <<< "$assets" || missing="$missing $f"
    done
    [ -z "$missing" ] && break
  else
    missing=" (the release could not be read)"
  fi
  if [ "$SECONDS" -ge "$deadline" ]; then
    echo "::error::Release $tag is missing:$missing. The README sends Android players to the latest release for them." \
      "Build both with 'mkds_builder android <ROM> --for-release --no-install', add them, then re-run this job."
    exit 1
  fi
  echo "Waiting for:$missing"
  sleep 60
done

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
for f in $files; do
  gh release download "$tag" --repo "$GITHUB_REPOSITORY" --pattern "$f" --dir "$dir"
done
cd "$dir"

bad=0
problem() { echo "::error::$1"; bad=1; }
for region in usa europe; do
  apk=MKDSrust-android-$region.apk
  hash=$(sha256sum "$apk" | cut -d' ' -f1)
  grep -qE "^$hash [ *]$apk\s*$" SHA256SUMS-android.txt || problem "$apk does not match SHA256SUMS-android.txt."
  signer=$(apksigner verify --print-certs "$apk") || problem "$apk is not signed correctly."
  grep -qi "certificate SHA-256 digest: $cert" <<< "$signer" \
    || problem "$apk is signed with another key: it would not install over earlier releases."
  badging=$(aapt dump badging "$apk") || problem "$apk cannot be read."
  grep -qF "versionName='${tag#v}'" <<< "$badging" || problem "$apk is not version ${tag#v}."
  made_for=$(unzip -p "$apk" assets/rom.txt | tail -n 1 | tr -d '\r' | tr '[:upper:]' '[:lower:]')
  [ "$made_for" = "$region" ] || problem "$apk is made for the '$made_for' cartridge."
done
[ "$bad" = 0 ] || exit 1
echo "$tag has both Android APKs: right version, cartridge, signing key and checksums."
