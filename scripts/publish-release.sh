#!/usr/bin/env bash
set -euo pipefail

# 由正式标签的工作流调用。复跑时复用已公开的 ZIP 及其校验文件。
tag=${1:?需要版本标签}
dir=${2:?需要构建物目录}
[[ "$tag" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]
config=.github/scoop.json
app=$(jq -er .name "$config")
version=${tag#v}
dest=huanfeng/scoop-bucket
release="$app-$tag"
asset="$app-$version-x64.zip"
url="https://github.com/$dest/releases/download/$release/$asset"
temp=$(mktemp -d)
trap 'rm -f "$temp"/{error,release,manifest,payload,"$asset","$asset.sha256"}; rmdir "$temp"' EXIT

# 查询失败时，只在确认 Release 不存在的情况下初始化草稿。
if ! gh release view "$release" --repo "$dest" --json isDraft >"$temp/release" 2>"$temp/error"; then
    if ! grep -qi 'release not found\|HTTP 404' "$temp/error"; then
        cat "$temp/error" >&2
        exit 1
    fi
    gh release create "$release" --repo "$dest" --title "WindFM $tag" \
        --notes-file "$dir/notes.md" --draft --latest=false
    echo '{"isDraft":true}' >"$temp/release"
fi

if jq -e '.isDraft' "$temp/release" >/dev/null; then
    (cd "$dir" && sha256sum --strict --check "$asset.sha256")
    gh release upload "$release" --repo "$dest" --clobber "$dir/$asset" "$dir/$asset.sha256"
    gh release edit "$release" --repo "$dest" --draft=false --latest=false
fi

# 用匿名下载验证 Scoop 实际会取得的文件和校验值。
curl -fsSL --retry 4 --retry-all-errors -o "$temp/$asset" "$url"
curl -fsSL --retry 4 --retry-all-errors -o "$temp/$asset.sha256" "$url.sha256"
(cd "$temp" && sha256sum --strict --check "$asset.sha256")
hash=$(sha256sum "$temp/$asset" | cut -d ' ' -f 1)
endpoint="repos/$dest/contents/bucket/$app.json"
actor=${GITHUB_ACTOR:-}
actor_id=${GITHUB_ACTOR_ID:-}
if [[ -z "$actor" || -z "$actor_id" ]]; then
    identity=$(gh api user --jq '[.login, (.id | tostring)] | @tsv')
    IFS=$'\t' read -r actor actor_id <<<"$identity"
fi
[[ "$actor" =~ ^[[:alnum:]_-]+(\[bot\])?$ && "$actor_id" =~ ^[0-9]+$ ]]
actor_email="$actor_id+$actor@users.noreply.github.com"

# 只更新本应用的清单。GitHub 以文件 SHA 拒绝并发覆盖。
for attempt in 1 2 3; do
    sha=
    if gh api "$endpoint?ref=main" --jq '{sha,content}' >"$temp/payload" 2>"$temp/error"; then
        sha=$(jq -er .sha "$temp/payload")
        jq -je .content "$temp/payload" | base64 -d >"$temp/manifest"
        current=$(jq -er .version "$temp/manifest")
        if [[ "$current" != "$version" && "$(printf '%s\n' "$current" "$version" | sort -V | tail -n1)" == "$current" ]]; then
            echo "Scoop 已有更新版本 $current"
            exit 0
        fi
    elif grep -q 'HTTP 404' "$temp/error"; then
        echo '{}' >"$temp/manifest"
    else
        cat "$temp/error" >&2
        exit 1
    fi

    manifest=$(jq --slurpfile config "$config" --arg version "$version" --arg url "$url" --arg hash "$hash" '
        $config[0] as $app |
        . + {version: $version, description: $app.description, homepage: $app.homepage, license: $app.license} |
        .architecture."64bit" = {url: $url, hash: $hash, bin: [$app.bin]}
    ' "$temp/manifest")
    if diff -q <(jq -S . "$temp/manifest") <(jq -S . <<<"$manifest") >/dev/null; then
        echo "Scoop 已更新到 $version"
        exit 0
    fi
    jq -n --arg message "Update $app to $version" --arg sha "$sha" \
          --arg name "$actor" --arg email "$actor_email" \
        --arg content "$(printf '%s\n' "$manifest" | base64 -w0)" \
          '{message: $message, branch: "main", content: $content, author: {name: $name, email: $email}} |
           .committer = .author | . + (if $sha == "" then {} else {sha: $sha} end)' \
        >"$temp/payload"
    if gh api --method PUT "$endpoint" --input "$temp/payload" --silent 2>"$temp/error"; then
        echo "Scoop 已更新到 $version"
        exit 0
    fi
    if ! grep -Eq 'HTTP (409|422)' "$temp/error" || [[ "$attempt" == 3 ]]; then
        cat "$temp/error" >&2
        exit 1
    fi
done
