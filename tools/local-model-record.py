#!/usr/bin/env python3
from __future__ import annotations

import argparse
import json
import struct
import urllib.request

HUB = "https://huggingface.co"
COMPUTE_RESERVE_BYTES = 512 * 1024 * 1024
FIRST_READ_BYTES = 8 * 1024 * 1024
MAX_READ_BYTES = 256 * 1024 * 1024
SCALARS = {0: "<B", 1: "<b", 2: "<H", 3: "<h", 4: "<I", 5: "<i", 6: "<f", 7: "<?", 10: "<Q", 11: "<q", 12: "<d"}


class Truncated(Exception):
    pass


class Reader:
    def __init__(self, data: bytes):
        self.data, self.offset = data, 0

    def take(self, count: int) -> bytes:
        if self.offset + count > len(self.data):
            raise Truncated
        chunk = self.data[self.offset:self.offset + count]
        self.offset += count
        return chunk

    def scalar(self, kind: int):
        layout = SCALARS[kind]
        return struct.unpack(layout, self.take(struct.calcsize(layout)))[0]

    def text(self) -> str:
        return self.take(self.scalar(10)).decode("utf-8", "replace")

    def value(self, kind: int):
        if kind == 8:
            return self.text()
        if kind == 9:
            item, count = self.scalar(4), self.scalar(10)
            return [self.value(item) for _ in range(count)]
        return self.scalar(kind)


def metadata(data: bytes) -> dict[str, object]:
    reader = Reader(data)
    if reader.take(4) != b"GGUF" or reader.scalar(4) not in (2, 3):
        raise ValueError("not a GGUF file")
    reader.scalar(10)
    values = {}
    for _ in range(reader.scalar(10)):
        key = reader.text()
        values[key] = reader.value(reader.scalar(4))
    return values


def read_metadata(url: str) -> dict[str, object]:
    size = FIRST_READ_BYTES
    while True:
        request = urllib.request.Request(url, headers={"Range": f"bytes=0-{size - 1}"})
        with urllib.request.urlopen(request) as response:
            data = response.read()
        try:
            return metadata(data)
        except Truncated:
            if size >= MAX_READ_BYTES or len(data) < size:
                raise ValueError("GGUF metadata exceeds the bounded read")
            size *= 4


def largest(value) -> int | None:
    if isinstance(value, list):
        return max((int(item) for item in value), default=None)
    return None if value is None else int(value)


def kv_cache_bytes(values: dict[str, object], context: int) -> int | None:
    arch = values.get("general.architecture")
    field = lambda suffix: largest(values.get(f"{arch}.{suffix}"))
    layers, heads = field("block_count"), field("attention.head_count")
    kv_heads = field("attention.head_count_kv") or heads
    key, value = field("attention.key_length"), field("attention.value_length")
    per_head = key + value if key and value else (2 * field("embedding_length") // heads if heads and field("embedding_length") else None)
    if not (layers and kv_heads and per_head):
        return None
    return layers * context * kv_heads * per_head * 17 // 16


def repository_files(repo: str, revision: str) -> dict[str, dict[str, object]]:
    with urllib.request.urlopen(f"{HUB}/api/models/{repo}/revision/{revision}?blobs=true") as response:
        listing = json.load(response)
    if listing["sha"] != revision:
        raise ValueError(f"{repo} revision {revision} is not a full commit id")
    return {entry["rfilename"]: entry for entry in listing["siblings"]}


def record(args: argparse.Namespace) -> dict[str, object]:
    listed = repository_files(args.repo, args.revision)
    files = []
    for name in args.file:
        entry = listed[name]
        files.append({
            "huggingface_url": f"{HUB}/{args.repo}/resolve/{args.revision}/{name}",
            "local_filename": name.rsplit("/", 1)[-1],
            "size_bytes": entry["lfs"]["size"],
            "sha256": entry["lfs"]["sha256"],
        })
    weights = sum(file["size_bytes"] for file in files)
    kv = kv_cache_bytes(read_metadata(files[0]["huggingface_url"]), args.context)
    minimum = weights + (kv if kv is not None else weights // 2) + COMPUTE_RESERVE_BYTES
    return {
        "id": args.id,
        "label": args.label,
        "provider_model_id": args.id,
        "files": files,
        "context_tokens": args.context,
        "min_memory_bytes": minimum,
        "recommended_memory_bytes": minimum + weights // 2,
        "info": args.info,
        "agent_profile": "compact" if weights < 2_500_000_000 else "full",
    }


def main() -> None:
    parser = argparse.ArgumentParser(description="Print a models.json record measured from a pinned Hugging Face GGUF")
    parser.add_argument("--repo", required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--file", action="append", required=True)
    parser.add_argument("--id", required=True)
    parser.add_argument("--label", required=True)
    parser.add_argument("--info", required=True)
    parser.add_argument("--context", type=int, default=32_768)
    print(json.dumps(record(parser.parse_args()), indent=2))


if __name__ == "__main__":
    main()
