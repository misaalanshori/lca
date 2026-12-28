#!/usr/bin/env bash
# Publish one extension as an OCI artifact to ghcr.io (Phase 5's
# "publish the reference extensions to a public registry").
#
# The artifact follows lca-registry's pull convention: the OCI config
# blob carries extension.toml, layer0 carries the component
# (application/wasm), and both blobs are uploaded before the manifest
# that references them. Two tags per release, per the authoring guide:
# an immutable version tag and the moving `abi-X.Y` line tag that
# `ext update` resolves (ADR-0009's scheme). A version tag names one
# set of bytes for ever (gh #749): the same content is skipped, other
# content is refused with exit 3.
#
# usage: publish-oci.sh [--check] <image> <tag> <component.wasm> <extension.toml>
#   --check  only read the registry and print `new` or `unchanged`
# auth:    GH_TOKEN + LCA_OCI_USER, so the registry mints a token with
#          push scope (an anonymous request only ever gets pull).
set -euo pipefail
cd "$(dirname "$0")/.."

check=false
if [ "${1:-}" = --check ]; then
    check=true
    shift
fi
image="${1:?image, e.g. misaalanshori/lca/openai-compatible}"
tag="${2:?tag, e.g. abi-0.7}"
wasm="${3:?path to the component}"
manifest_toml="${4:?path to extension.toml}"

registry="${LCA_OCI_REGISTRY:-https://ghcr.io}"
tmp="${TMPDIR:-/tmp}/lca-publish-$$"
trap 'rm -f "${tmp}-current.json" "${tmp}-body.out" "${tmp}-manifest.json"' EXIT

sha() { python3 -c "import hashlib,sys;print('sha256:'+hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())" "$1"; }

token_args=()
if [[ -n "${GH_TOKEN:-}" ]]; then
    token_args=(-u "${LCA_OCI_USER:-oauth2}:${GH_TOKEN}")
fi
scope="pull,push"
if [ "$check" = true ]; then
    scope="pull"
fi
token=$(curl -fsS "${token_args[@]}" \
    "${registry}/token?service=ghcr.io&scope=repository:${image}:${scope}" \
    | python3 -c "import json,sys;sys.stdout.write(json.load(sys.stdin)['token'])")
auth=(-H "Authorization: Bearer ${token}")

# status-code check the old curl on some runners can manage
put() { # put <url> <content-type> <file>
    local code attempt=1
    # -X PUT: --data-binary alone would make this a POST, which the
    # manifests route answers with405. The first push to a new
    # repository-scoped namespace can answer404 while the registry
    # provisions it, so a404 gets a few retries before it is real.
    while :; do
        code=$(curl -sS -X PUT "${auth[@]}" -H "Content-Type: $2" --data-binary "@$3" "$1" \
            -o "${tmp}-body.out" -w "%{http_code}")
        if [[ "$code" == 2* ]]; then
            return 0
        fi
        if [[ "$code" == "404" && "$attempt" -lt 6 ]]; then
            attempt=$((attempt + 1))
            sleep 3
            continue
        fi
        echo "request failed: HTTP $code ($1)" >&2
        cat "${tmp}-body.out" >&2
        exit 1
    done
}
post() { # post <url> <file>
    local code
    code=$(curl -sS "${auth[@]}" -H "Content-Type: application/octet-stream" \
        --data-binary "@$2" "$1" -o "${tmp}-body.out" -w "%{http_code}")
    if [[ "$code" != 2* ]]; then
        echo "upload failed: HTTP $code ($1)" >&2
        cat "${tmp}-body.out" >&2
        exit 1
    fi
}

config_digest=$(sha "$manifest_toml")
layer_digest=$(sha "$wasm")

# A version names one set of bytes for ever (gh #749). abi-*, latest, unstable
# and b<sha7> are not versions and move as before.
if [[ "$tag" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]]; then
    code=$(curl -sS "${auth[@]}" -H "Accept: application/vnd.oci.image.manifest.v1+json" \
        -o "${tmp}-current.json" -w "%{http_code}" "${registry}/v2/${image}/manifests/${tag}")
    case "$code" in
        200)
            current=$(python3 -c "import json,sys;m=json.load(open(sys.argv[1]));print(m['config']['digest'],m['layers'][0]['digest'])" "${tmp}-current.json")
            if [ "$current" = "$config_digest $layer_digest" ]; then
                echo "unchanged ${image}:${tag}"
                exit 0
            fi
            echo "${image}:${tag} is already published with other content" >&2
            exit 3
            ;;
        404) ;;
        *) echo "cannot read ${image}:${tag}: HTTP ${code}" >&2; exit 1 ;;
    esac
fi
if [ "$check" = true ]; then
    echo "new ${image}:${tag}"
    exit 0
fi

post "${registry}/v2/${image}/blobs/uploads/?digest=${config_digest}" "$manifest_toml"
post "${registry}/v2/${image}/blobs/uploads/?digest=${layer_digest}" "$wasm"
config_size=$(wc -c < "$manifest_toml")
layer_size=$(wc -c < "$wasm")

image_manifest=$(cat <<JSON
{
  "schemaVersion": 2,
  "mediaType": "application/vnd.oci.image.manifest.v1+json",
  "config": {
    "mediaType": "text/plain",
    "digest": "${config_digest}",
    "size": ${config_size}
  },
  "layers": [
    {
      "mediaType": "application/wasm",
      "digest": "${layer_digest}",
      "size": ${layer_size}
    }
  ]
}
JSON
)
printf '%s' "${image_manifest}" > "${tmp}-manifest.json"
put "${registry}/v2/${image}/manifests/${tag}" \
    "application/vnd.oci.image.manifest.v1+json" \
    "${tmp}-manifest.json"
echo "published ghcr.io/${image}:${tag}@$(sha "${tmp}-manifest.json") (component ${layer_digest})"
