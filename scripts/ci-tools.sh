#!/usr/bin/env bash
set -euo pipefail

case "${1:-}" in
  core|enterprise) manifest=".github/actions/$1-tools/action.yml" ;;
  *) echo "Usage: bash scripts/ci-tools.sh core|enterprise" >&2; exit 2 ;;
esac
# Local uses: paths resolve from the runner workspace, not the run-step cwd.
stage=${GITHUB_WORKSPACE:-$PWD}/.oe-ci-tools
mkdir "$stage"
if [[ ${RUNNER_ENVIRONMENT:-} != self-hosted ]]; then
  cp "$manifest" "$stage/action.yml"
  exit
fi

# Fetch only the pinned tree, then hydrate the files that the action runs.
# At 4 KiB/s even a 256 KiB range can outlast the runner's transfer window.
export GIT_TERMINAL_PROMPT=0 GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_COUNT=0 GIT_NO_LAZY_FETCH=1
scratch=$(mktemp -d "${TMPDIR:-/tmp}/oe-actions.XXXXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
hydrate() {
  local file=$1 oid=$2 start attempt candidate
  : > "$scratch/blob"
  for ((start=0; start<8388608; start+=65536)); do
    for attempt in 1 2 3; do
      if curl -q --proto '=https' --http1.1 -fsS --connect-timeout 10 --max-time 60 \
        --range "$start-$((start+65535))" --max-filesize 65536 -o "$scratch/part" \
        "https://raw.githubusercontent.com/actions/$name/$commit/$file"; then
        # A short response is the final range only if it completes this
        # exact pinned object. Retry other short reads at the same offset.
        candidate=$(cat "$scratch/blob" "$scratch/part" | git -C "$repo" hash-object --stdin)
        if [[ $candidate == "$oid" ]]; then
          cat "$scratch/blob" "$scratch/part" | git -C "$repo" hash-object -w --stdin >/dev/null
          return 0
        fi
        if [[ $(wc -c < "$scratch/part") == 65536 ]]; then
          cat "$scratch/part" >> "$scratch/blob"
          break
        fi
      fi
      echo "Range starting at $start failed for actions/$name/$file (attempt $attempt/3)" >&2
      (( attempt < 3 )) || return 1
      sleep "$((attempt * 3))"
    done
  done
  return 1
}
pin='^    - uses: actions/(setup-python|setup-node|setup-java)@([a-f0-9]{40})( #.*)?$'
while IFS= read -r line; do
  if [[ $line =~ $pin ]]; then
    name=${BASH_REMATCH[1]}
    commit=${BASH_REMATCH[2]}
    repo="$scratch/$name"
    dest="$stage/$name"
    echo "Fetching actions/$name at $commit" >&2
    git init --quiet --bare --template= "$repo"
    origin="https://github.com/actions/$name.git"
    git -C "$repo" remote add origin "$origin"
    for attempt in 1 2 3; do
      if timeout --kill-after=5s 180s git -C "$repo" -c credential.helper= -c fetch.fsckObjects=true \
        -c http.version=HTTP/1.1 -c http.lowSpeedLimit=1024 -c http.lowSpeedTime=60 fetch --quiet \
        --no-tags --depth=1 --filter=blob:none origin "$commit"; then
        break
      fi
      (( attempt < 3 )) || exit 1
      sleep "$((attempt * 5))"
    done
    [[ $(git -C "$repo" rev-parse --verify 'FETCH_HEAD^{commit}') == "$commit" ]]
    git -C "$repo" remote remove origin
    mkdir "$dest"
    # Some pinned setup actions load small matcher/config files from .github
    # at runtime. Stage those verified files alongside action.yml and dist;
    # do not copy arbitrary repository content.
    git -C "$repo" ls-tree -r "$commit" -- action.yml dist .github > "$scratch/files"
    packs=yes
    while read -r mode type oid file; do
      # `ls-tree -- .github` is recursive. Ignore unrelated workflows and
      # metadata instead of failing the whole staging step; only the
      # allowlisted action files are copied below.
      [[ $type == blob && $mode == 100644 ]] || continue
      [[ $file =~ ^(action\.yml|dist/[a-zA-Z0-9_./-]+|\.github/[a-zA-Z0-9_.-]+)$ && $file != */../* ]] || continue
      if ! git -C "$repo" cat-file -e "$oid"; then
        # A compressed blob is normally much smaller than raw JavaScript.
        # If Git stalls, use independently retriable ranges for this action.
        if [[ $packs == yes ]] && timeout --kill-after=5s 300s git -C "$repo" \
            -c credential.helper= -c http.followRedirects=false -c fetch.fsckObjects=true \
            -c http.version=HTTP/1.1 -c http.lowSpeedLimit=1024 -c http.lowSpeedTime=60 \
            fetch --quiet --no-tags --no-recurse-submodules --no-write-fetch-head \
            --no-auto-maintenance "$origin" "$oid" && git -C "$repo" cat-file -e "$oid"; then
          :
        else
          if [[ $packs == yes ]]; then
            echo "Switching actions/$name to verified byte ranges" >&2
            packs=no
          fi
          hydrate "$file" "$oid"
        fi
      fi
      mkdir -p -- "$dest/$(dirname "$file")"
      git -C "$repo" cat-file blob "$oid" > "$dest/$file"
      [[ $(git -C "$repo" hash-object --stdin < "$dest/$file") == "$oid" ]]
    done < "$scratch/files"
    if [[ ! -s $dest/action.yml ]]; then
      echo "Missing action.yml for actions/$name at $commit" >&2
      exit 1
    fi
    echo "    - uses: ./.oe-ci-tools/$name"
  elif [[ $line == *uses:* ]]; then
    echo "Unexpected tool action reference in $manifest" >&2
    exit 1
  else
    printf '%s\n' "$line"
  fi
done < "$manifest" > "$stage/action.yml"
