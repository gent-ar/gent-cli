# Release artifacts

Gent releases are tag-only GitHub releases. The repository never treats an
ordinary CI build, an unsigned archive, or a local developer binary as a
release artifact. A tag workflow fails closed until its protected signing
configuration is present and agrees; this source revision is not itself a
published release.

## What a release creates

Pushing a `v*` tag builds `gent` and `gentd` for Linux x86_64, macOS x86_64
and arm64, and Windows x86_64. Each target produces exactly these published
files:

- one archive containing the immutable `gent`/`gentd` pair. Windows also
  contains the signed `gent-launcher.exe`, copied to the stable PATH entries
  so no command-shell wrapper re-parses user arguments;
- a SHA-256 sidecar;
- a JSON manifest naming the archive, target, version, digest, size, and
  contained binaries;
- a Sigstore bundle for each of the preceding files.
- a target-specific `*.runtime-release.json` envelope signed with the release
  Ed25519 key, its Sigstore bundle, and a Sigstore-signed public trust file;
- an expiring, Ed25519-signed `gent-vX.Y.Z.runtime-release-index.json` with
  digest-bound, channel/target-specific pointers to those envelopes, plus its
  Sigstore bundle; it is discovery metadata only and cannot authorize an
  archive without independently verified referenced release metadata;
- signed `gent-install.sh`, `gent-install.ps1`, `gent-activate-install.py`,
  `gent-supervise-runtime-activation.py`, and the macOS/Linux external
  `gent-auto-update.py` helper, each with a Sigstore bundle.

The package tool fixes archive metadata to `SOURCE_DATE_EPOCH`, derived from
the tagged commit. This makes archive construction deterministic for identical
binary inputs. It does not claim independently rebuilt Rust binaries are
bit-for-bit reproducible across hosts.

The workflow signs every published file keylessly with GitHub Actions OIDC.
It also uses the repository’s `GENT_RUNTIME_RELEASE_PRIVATE_KEY` secret only
to sign the compact runtime-update envelope. Its matching key id and public
key live in protected repository variables and are published in the signed
trust file; neither private key material nor credentials are stored in the
repository. High-assurance
deployments should download the release bootstrap and verify its bundle before
execution rather than using a moving source URL.

`GENT_RUNTIME_RELEASE_PRIVATE_KEY` is an Ed25519 PKCS#8 PEM. The metadata
signer uses only the Python standard library so the same signed envelope can
be produced and verified by the repository's macOS, Linux, and Windows gates.
The same protected key is also Gent's ordinary-provider-authority root: it
signs the one release artifact that binds provider evidence, compatibility, and
the exact npm package policy. Its public half is committed in
`platform/authority/root-keys.json`, which ships in every archive so an
installed daemon can revalidate the authority offline, and the release
workflow's `authority` job derives the nested compatibility, package-policy and
evidence signing keys from that one root. This does not add a second signing
setup or let runtime-update metadata itself authorize a provider.

Between releases the `provider authority` workflow signs a newer authority from
`pins.json` with the same root and publishes it as the `provider-authority`
release asset. An installed `gentd` adopts it only after it verifies exactly as
the packaged one does and expires later (`docs/model-catalog.md`).

Before the first runtime-update release, generate the protected key material
locally (the output file is mode `0600` on Unix and is never added to the repository):

```sh
python3 tools/generate-runtime-release-key.py \
  --key-id runtime-2026-01 \
  --private-key-out /secure/path/gent-runtime-release.pem
```

Set the PEM contents as `GENT_RUNTIME_RELEASE_PRIVATE_KEY`, and set the printed
`GENT_RUNTIME_RELEASE_KEY_ID` and `GENT_RUNTIME_RELEASE_PUBLIC_KEY` as protected
repository variables. The release workflow fails closed until all three values
exist and agree; do not substitute a provider credential or archive-signing key.

The runtime trust document is not itself permission to replace a running
daemon. The macOS/Linux signed installer uses it only to let the staged `gentd`
validate the matching metadata and exact archive before it stores a
revalidatable local cache. Windows currently installs the immutable pair but
does not yet persist runtime-release cache material. Its signed default helper
uses a per-user Scheduled Task, verifies the selected tag bootstrap, and
requires a staged local-IPC health check before its idle-lock selection. Runtime
metadata authority and durable recovery remain separate daemon authority gates
on every platform.

The signed external helper is enabled at installation: `gent update auto` manages a per-user
LaunchAgent on macOS, systemd-user timer on Linux, or Scheduled Task on Windows.
A tag publishes a GitHub prerelease. Automatic updaters skip prereleases, while the
Gent app can already bundle one by its tag. Promote it only after the app that
bundles it is published, because a standalone install shares its daemon and data
directory with the app:

```sh
gh release edit "$version" --repo gent-ar/gent-cli --prerelease=false --latest
```

GitHub `latest` is only an untrusted stable-tag hint. Before activation, the
helper verifies the selected tag's signed bootstrap and delegates to the same
paired idle-lock and health-check path as `gent update apply`; it never makes
`gentd` self-updating. Only the signed installers enable it. `gent runtime activate`
never does: the application that activates its bundled runtime also updates it.

## Workflow shape

Every job that does not consume another job's output starts at once: the
`verify` prerequisites, the Node runtimes and the `build and gate` job per
target. That job runs the ignored `staged_release_gate` test against the staged
Claurst beside the release build, in its own target directory with the
`release-gate` profile (the release profile without LTO or optimization), so
the gate never waits for a fat-LTO test build. `package` waits for its target's
build and the signed authority; `publish` waits for `verify` and every package.
`x86_64-apple-darwin` builds on the Apple Silicon runner with
`--target x86_64-apple-darwin`, and its gate and authority check run the
x86_64 binaries under Rosetta; only its Node runtime is measured on an Intel
runner. CI runs for branch pushes only, so a tag does not take a macOS runner
from its release.

`gh workflow run release.yml --ref <branch>` rehearses the whole pipeline,
signing included, and packages as `v0.0.0-dispatch`. `publish` and the
published install smoke run only for a tag push, so a dispatch cannot create or
change a GitHub release. The release build restores a dependency cache saved
only by a dispatch on `main`; run one after a `Cargo.lock` or toolchain change
to warm the next tag.

## Verify a downloaded archive

First check the archive digest and manifest without network access:

```sh
python3 tools/verify-release.py gent-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz \
  --manifest gent-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz.manifest.json \
  --checksum gent-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz.sha256
```

Then verify the corresponding Sigstore bundle. The certificate issuer must be
GitHub and its identity must name this repository’s `release.yml` workflow and
a version tag:

```sh
cosign verify-blob gent-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz \
  --bundle gent-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz.sigstore.json \
  --certificate-identity-regexp '^https://github.com/gent-ar/gent-cli/.github/workflows/release.yml@refs/tags/v.+$' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

Reject a release if either verification fails, the manifest’s target/version
does not match the intended download, or a required sidecar is missing. Signed
Gent release artifacts are separate from signed provider-compatibility entries
and never authorize a provider binary by themselves.
