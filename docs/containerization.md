# Container images: the static binary, volumes and secrets

LCA is a single static Rust binary with no runtime dependency. There is no
Node.js, Python, JVM or package manager to install in the image: the container
payload is the `lca` binary itself. The binary trusts the built-in webpki root
store for HTTPS, so a public provider endpoint does not need a distribution CA
bundle; add `ca-certificates` only when other tooling in the image needs it.
Installation is the same verified release path as a host install
(`docs/installation.md`): download the asset for the target, check it against
`artifacts.sha256`, and only then copy it into the final layer.

## Minimal multi-stage image

This example installs a pinned release with `install.sh`, which verifies the
SHA-256 digest before moving the binary, and then copies only the binary into a
minimal final stage:

```dockerfile
FROM debian:bookworm-slim AS fetch

ARG LCA_VERSION=0.7.0
RUN apt-get update \
 && apt-get install -y --no-install-recommends curl ca-certificates \
 && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL https://raw.githubusercontent.com/misaalanshori/lca/main/install.sh -o /tmp/install.sh \
 && sh /tmp/install.sh --version "v${LCA_VERSION}" --install-dir /out --no-path

FROM scratch
COPY --from=fetch /out/lca /usr/local/bin/lca
ENV HOME=/data
VOLUME ["/data", "/workspace"]
WORKDIR /workspace
ENTRYPOINT ["lca"]
```

The `fetch` stage runs the installer's mandatory `artifacts.sha256`
verification, so a mismatch fails the build and never publishes a bad layer.
The final `scratch` stage contains one file. If you prefer to download by hand,
fetch both the asset and `artifacts.sha256` from the release page and verify
before copying:

```sh
grep ' lca-x86_64-unknown-linux-musl$' artifacts.sha256 | sha256sum -c -
```

The `scratch` image is enough to run headless turns and the agent itself, but
`lca`'s shell tool executes commands through the container's shell: use a small
distribution image (`debian:bookworm-slim` or `alpine`) when you want the shell
tool inside the container, or mount/pass a runtime you trust. Add optional CA
certificates in the final stage only if other tools in that image require them.

## Volumes: workspace and the data home

Mount two volumes: the project workspace (the working directory) and LCA's data
home (`~/.lca`, which holds sessions, installed extensions, credentials, state
and config). In the example above `HOME=/data`, so `~/.lca` is `/data/.lca`:

```sh
docker build -t lca:0.7.0 .

docker run --rm -it \
  -v "$PWD:/workspace" \
  -v lca-data:/data \
  lca:0.7.0
```

The workspace mount is what the agent reads and edits, and what its workspace
scope confines file tools to. The data-home mount persists append-only sessions,
installed extensions, settings and `~/.lca/credentials/` across container
replacement. Without the data-home volume, every `docker run` starts fresh and
credentials are lost when the container exits.

## Secrets: environment or mounted files, never layers

Never bake API keys into a Dockerfile (`ENV`, `ARG` or `COPY` of a key file):
layers are readable from the image history and any image pulled from a
registry. Pass secrets at run time through the environment:

```sh
docker run --rm \
  -v "$PWD:/workspace" \
  -v lca-data:/data \
  -e OPENAI_API_KEY \
  lca:0.7.0 -p "summarize this repository"
```

or mount a secret file read-only and let the container's shell read it into the
environment. This needs an image with a shell (`debian:bookworm-slim` or
`alpine`, not `scratch`):

```sh
docker run --rm \
  -v "$PWD:/workspace" \
  -v lca-data:/data \
  --mount type=bind,src="$HOME/.secrets/openai-key",dst=/run/secrets/openai-key,readonly \
  --entrypoint sh lca:0.7.0 \
  -c 'OPENAI_API_KEY="$(cat /run/secrets/openai-key)" exec lca -p "summarize this repository"'

```

LCA's own credential store lives under the mounted data home with owner-only
permissions; ordinary use is to run `/login` or paste the key into the masked
field once and let the volume carry it. Environment variables and mounted
files keep the key out of the image, out of `docker history`, and out of
layers pushed to a registry.

## Headless vs TUI inside a container

Containers usually run headless:

```sh
docker run --rm -v "$PWD:/workspace" -v lca-data:/data lca:0.7.0 -p "run the tests"
docker run --rm -v "$PWD:/workspace" -v lca-data:/data lca:0.7.0 -p "..." --json
docker run --rm -i -v "$PWD:/workspace" -v lca-data:/data lca:0.7.0 acp
```

The interactive TUI needs a real terminal: allocate a TTY (`docker run -it`)
and a terminal size, or run LCA on the host. The browser mirror (`webcontrol`)
is loopback-only inside the container (`127.0.0.1`); publishing it beyond the
container is remote exposure, which LCA does not claim to support.

## npm and Nix positions

**npm is declined.** LCA distributes as one static Rust binary; an npm package
would require users to install Node.js and npm just to run a wrapper around
that binary, which directly opposes the design. The official distribution
channels remain `install.sh` and `install.ps1`, verified against
`artifacts.sha256` (gate 10 in `docs/release-policy.md`) and the GitHub release
attestations.

**Nix packaging is declined upstream.** The project does not maintain a flake
or Nix package, and no upstream support is claimed for one. Community-driven
packaging is welcome under its own support terms, but it is not an official
channel and does not carry an upstream compatibility or security promise.
