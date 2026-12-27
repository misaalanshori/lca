#!/usr/bin/env python3
"""Can everybody install what a catalog offers? (gh #745)

usage: catalog-check.py <catalog.toml> [--tag TAG] [--host X.Y.Z] [--only "NAME NAME"]
  --tag   check this tag instead of the one in oci_ref (the unstable channel)
  --host  also fail when a row's min_host is newer than this release
  --only  check these rows and skip the others
"""
import argparse, json, os, sys, time, tomllib, urllib.error, urllib.request

MANIFEST = "application/vnd.oci.image.manifest.v1+json"


def get(url, token=None, accept="*/*"):
    """(status, body). Tries again after no connection, 429 and 5xx."""
    problem = ""
    for attempt in range(5):
        request = urllib.request.Request(url, headers={"Accept": accept})
        if token:
            # Unredirected: a blob lives on another host, which must not get this header.
            request.add_unredirected_header("Authorization", f"Bearer {token}")
        try:
            with urllib.request.urlopen(request, timeout=30) as answer:
                return answer.status, answer.read()
        except urllib.error.HTTPError as err:
            if err.code != 429 and err.code < 500:
                return err.code, b""
            problem = f"HTTP {err.code}"
        except OSError as err:
            problem = str(err)
        time.sleep(3 * (attempt + 1))
    sys.exit(f"catalog-check: cannot reach {url}: {problem}")


def triple(version):
    return tuple(int(part) for part in version.split("-")[0].split("."))


def problem_with(row, tag, host):
    registry, rest = row["oci_ref"].split("/", 1)
    image, own_tag = rest.rsplit(":", 1)
    tag = tag or own_tag
    base = os.environ.get("LCA_OCI_REGISTRY", f"https://{registry}")
    status, body = get(f"{base}/token?service={registry}&scope=repository:{image}:pull")
    if status != 200:
        owner, package = image.split("/", 1)
        settings = f"https://github.com/users/{owner}/packages/container/{package.replace('/', '%2F')}/settings"
        return f"{image} is missing or private. If it was published, make it public by hand: {settings}"
    token = json.loads(body)["token"]
    status, body = get(f"{base}/v2/{image}/manifests/{tag}", token, MANIFEST)
    if status != 200:
        return f"{image} has no tag {tag} (HTTP {status})"
    config = json.loads(body)["config"]["digest"]
    status, body = get(f"{base}/v2/{image}/blobs/{config}", token)
    if status != 200:
        return f"{image}:{tag} has no readable extension.toml (HTTP {status})"
    manifest = tomllib.loads(body.decode())
    if manifest["version"].split("-unstable.b")[0] != row["version"]:
        return f"{image}:{tag} holds version {manifest['version']}, the list says {row['version']}"
    unnamed = set(manifest.get("capabilities", {})) - set(row["capabilities"])
    if unnamed:
        return f"{image}:{tag} needs {', '.join(sorted(unnamed))}, which the row does not name, so the hub refuses it"
    if host and "min_host" in row and triple(row["min_host"]) > triple(host):
        return f"min_host {row['min_host']} is newer than this release ({host}), so nobody would see the row"
    return None


args = argparse.ArgumentParser()
args.add_argument("catalog")
for name in ("--tag", "--host", "--only"):
    args.add_argument(name)
args = args.parse_args()
with open(args.catalog, "rb") as file:
    rows = tomllib.load(file)["extension"]
if args.only:
    rows = [row for row in rows if row["name"] in args.only.split()]
if not rows:
    sys.exit("catalog-check: nothing to check")
failed = 0
for row in rows:
    problem = problem_with(row, args.tag, args.host)
    failed += problem is not None
    print(f"::error file={args.catalog}::{row['name']}: {problem}" if problem else f"ok {row['name']} {row['version']}")
print(f"catalog-check: {len(rows) - failed} of {len(rows)} can be installed")
sys.exit(1 if failed else 0)
