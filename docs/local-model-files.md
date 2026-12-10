# Local model catalog and user-picked GGUF files

Gent's local models (Claurst over llama.cpp) come from two sources that share one record type,
one listing and one launch path:

- **Curated**: the records of the active local model catalog, downloaded on request from a
  pinned Hugging Face revision into `<data dir>/models/<id>/` and verified by SHA-256. A model may
  be split into several GGUF shards; each is verified and llama-server is given the first.
- **User file**: a `.gguf` the user picked. Gentd references the file in place (it never copies,
  moves or deletes it) and persists one entry in `<data dir>/user-models.json`.

Gentd is the only writer of `user-models.json`. A malformed registry lists no user models and
refuses add/remove instead of overwriting the file. Entries are never removed automatically.

## Wire contract

Both frames ride the existing `model-catalog-v1` envelope and are accepted only when the client
also negotiates `local-model-files-v1` (advertised whenever local models are enabled). The reply
to both is the usual `modelCatalog` frame, read after the local listing is reloaded, so the added
or removed model is already reflected.

```json
{"type":"addLocalModel","body":{"requestId":"add-1","path":"C:\\Users\\me\\Models\\m.gguf"}}
{"type":"removeLocalModel","body":{"requestId":"remove-1","modelId":"user-my-model-q4-3f2a91c0"}}
```

`path` is an absolute path (at most 4096 bytes, no control characters, no surrounding space).
Adding hashes the whole file before it replies, so a client must allow minutes, not the usual unary
timeout, for a multi-gigabyte model. Each request uses its own connection, so nothing else waits.

`LocalModelAvailability` (the `local` object of a catalog model) gains two required fields:

```json
{"sizeBytes":4368439584,"install":{"state":"missing"},"removable":true,"fileName":"m.gguf"}
```

- `removable` is `true` exactly for user files, and then `fileName` is the file's name. The
  directory and full path never leave Gentd: not in catalogs, projections or remote relays.
- `install.state` adds `missing`: a user file that no longer exists or whose size or modification
  time changed since it was added. Curated models never report it.

A client that does not negotiate `local-model-files-v1` never sees user models in catalog replies
(so it never meets `missing`), and its add/remove frames are not handled.

Rejections are ordinary `error` frames; match `code`, never `message`:

| code | meaning |
|---|---|
| `localModelNotGguf` | not a `.gguf`, bad magic, version other than 2/3, truncated or malformed metadata, no `general.architecture` or `<arch>.context_length` |
| `localModelMissingChatTemplate` | no non-empty `tokenizer.chat_template` |
| `localModelContextTooSmall` | `<arch>.context_length` below 4096 |
| `localModelUnsupportedPath` | relative, network, device or UNC path; a symlink; a directory; on Windows any reparse point in the path |
| `localModelUnreadable` | missing or unreadable file, or it changed while it was being hashed |
| `localModelNotRemovable` | `removeLocalModel` named a curated or unknown model |
| `modelCatalogRejected` | registry storage failure (message is diagnostic only) |

`localModelDownloadFailure` adds `modelFileMissing`, the admission failure for a prompt whose
user model is missing.

## Derived record

Gentd reads only the GGUF header and metadata, with every length and count bounded by the file
size and a 256 MiB metadata cap; it never allocates from an untrusted count and keeps at most
4 KiB of any string. It needs no architecture allow-list: an architecture llama.cpp cannot load
fails as the existing typed launch or readiness failure.

- `id`: `user-` + a slug of the label (`[a-z0-9-]`, at most 48 bytes) + `-` + the first 8 hex
  digits of SHA-256 of the canonical path. Re-adding the same file replaces its entry.
- `label`: `general.name`, else the file stem.
- `contextTokens`: `<arch>.context_length` clamped to 4096..=32768.
- Memory: the minimum is size + a q8_0 KV-cache estimate (layers × context × KV heads ×
  key+value length × 17/16; half the size when the metadata lacks those keys) + 512 MiB of compute
  buffers; the recommended amount adds half the size again for the operating system and page
  cache. The registry persists the recommended amount as `runtimeMemoryBytes`. `info` is null.
- `agentProfile`: `compact` below 2.5 GB, otherwise `full`.
- No chat template file: llama.cpp renders the model's embedded template (`--jinja`).
- `sha256`: computed once when the file is added; size and modification time are re-checked on
  every listing, selection and launch.

## Launch

The llama-server argv is generated from the record exactly as for curated models: `-m <canonical
path>`, `--ctx-size <contextTokens>`, `--jinja`, the q8_0 cache flags and `--parallel 1`. User
models never get `--chat-template-file`, `--chat-template-kwargs` or reasoning flags (those come
from a curated record's `chat_template` and `reasoning_efforts`), and never take user-supplied
arguments or environment.

A moved, deleted or modified file is reported three ways, all typed: the listing shows `missing`,
`createConversation`/`switchSelection` fail `selectionModelUnavailable`, and the launch
re-validates immediately before spawning llama-server (`ModelFileMissing`). Adding the file again
refreshes the entry.

On Windows the contained model actor pins the file in place: it opens the canonical path without
following reparse points, holds the handle with read-only sharing for the life of the run,
re-verifies the SHA-256 through that handle and grants the sandbox read access to that one path.
It has no data-directory residency requirement, so nothing is copied.

## How well a model runs on this computer

Every local model's `local` object carries `fit`, computed by gentd for the computer it runs on:

```json
"fit":{"level":"tight","minMemoryBytes":8131568448,"recommendedMemoryBytes":10645460192,
       "hostMemoryBytes":34359738368,"hostGpuMemoryBytes":10737418240,"downloadBytes":5027783488,
       "info":"Balanced reasoning and coding; slow without a GPU."}
```

- `level` compares the memory a model can actually use with the requirements: installed RAM less
  4 GiB for the operating system, plus dedicated GPU memory less 1 GiB for the display (llama.cpp
  offloads layers to the GPU and keeps the rest in RAM, so the two add up). It is `insufficient`
  below `minMemoryBytes`, `tight` below `recommendedMemoryBytes`, otherwise `good`. A `tight`
  model runs, but only with other applications closed: Qwen4 35B-A3B Q2_K on a 32 GB computer
  with a 10 GB GPU and about 12 GB already in use by other applications answered its first turn in
  62 s and drove the system critically low on memory.
- `hostMemoryBytes` is installed RAM. `hostGpuMemoryBytes` is the dedicated memory of every
  NVIDIA GPU together (one `nvidia-smi` query, 3 s bound), else of every AMD GPU on Linux (sysfs),
  since llama.cpp splits layers across GPUs; it is null on macOS,
  where memory is unified and already counted as RAM, and when no GPU is detected. Both are
  detected once per daemon, in the background at startup; a listing never spawns a process.
- `downloadBytes` is what is still to fetch: every missing shard plus the llama.cpp build the
  model needs when it is not installed yet. It is 0 for an installed model and for user files.
- `info` is the catalog's one-sentence note, null for user-picked files.

Curated figures come from `tools/local-model-record.py`, which reads the GGUF header over an HTTP
range request and applies the same formula as for user files at the record's context size.

## Publishing the curated catalog

`crates/gentd/models.json` is the catalog source and the packaged baseline compiled into gentd.
Chat templates live beside it in `crates/gentd/templates/` and are referenced by file name and
SHA-256. The `local model catalog` workflow signs the file with the release root key
(`tools/build-local-model-catalog.py`, which embeds the referenced templates and refuses non-ASCII
content) and uploads it as `local-model-catalog.json` on the `local-model-catalog` release.

Gentd fetches that document at startup and on every `readModelCatalog` with `refresh`, in the
background, with a 1 MiB bound, and verifies it against the root keys of the packaged provider
authority (the same keys and signature format as the provider authority). A document that is not
signed by a committed root, fails validation, carries a template that does not match its hash,
or has a lower `revision` than the active catalog is refused with a typed error and the current
catalog stays; an equal revision is already current. An accepted document is stored at
`<data dir>/local-model-catalog/published.json`, replaces the active catalog immediately (no
daemon restart) and is adopted again at the next start when it is still newer than the packaged
one.

A catalog record can require a newer llama.cpp than the packaged one (`requires_llama_build`).
The catalog's `llama_cpp` names that build and its release archives per target, by URL and
SHA-256 (Windows takes the CUDA 12.4 build and its CUDA runtime archive). Downloading such a model
also downloads, verifies and unpacks that build into `<data dir>/llama-cpp/b<build>-<digest>/`
through the same download job, consent and progress as the model; extraction refuses absolute
paths, `..`, links leaving the archive and repeated file names. Models whose build has no archive
for this computer are not listed.

To add or change a model:

1. Print its record: `python tools/local-model-record.py --repo <owner/repo> --revision <full
   commit> --file <file.gguf> [--file <shard> ...] --id <id> --label <label> --info <sentence>`.
   Size and SHA-256 come from the Hugging Face API for that commit.
2. Add the record to `crates/gentd/models.json`. Add `chat_template` (a file in
   `crates/gentd/templates/` and its SHA-256) when the embedded template cannot call tools,
   `reasoning_efforts` when the model's template takes `reasoning_effort`, and
   `requires_llama_build` when it needs a llama.cpp newer than the packaged build. Raise
   `revision`.
3. Run `cargo test -p gentd local_model_catalog` and `python tools/test-build-local-model-catalog.py`,
   merge, then run the `local model catalog` workflow. Running gentd processes pick it up on their
   next refresh.

## Code map

`gent-protocol::model_catalog` (frames, `LocalModelFileRejection`, capability);
`gentd::local_model_provisioning` with its children `local_model_gguf.rs` (header parser),
`local_model_user_file.rs` (path rules, derivation, identity) and `local_model_user_registry.rs`
(persistence, ids); `model_catalog_transport.rs` (dispatch, capability gating, typed errors);
`model_catalog_local.rs` (listing); `local_model_catalog.rs` with `local_model_catalog_document.rs`
(catalog schema), `local_model_catalog_published.rs` (signed catalog), `local_model_llama_runtime.rs`
and `local_model_llama_install.rs` (catalog llama.cpp builds) and `local_model_fit.rs` (host fit); `model_catalog_selection.rs` (validation and the uncached
local reload); `claurst_local_readiness.rs` (launch re-validation).
