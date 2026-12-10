#!/usr/bin/env python3
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
import re
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
CATALOG = ROOT / "crates" / "gentd" / "models.json"
TEMPLATES = ROOT / "crates" / "gentd" / "templates"
ROOT_KEYS = ROOT / "platform" / "authority" / "root-keys.json"
KEY_ID = re.compile(r"[A-Za-z0-9._-]{1,96}")
PRIVATE_KEY_ENV = "RUNTIME_RELEASE_PRIVATE_KEY"
KEY_ID_ENV = "RUNTIME_RELEASE_KEY_ID"
MAX_BYTES = 1_048_576


def signer():
    spec = importlib.util.spec_from_file_location("gent_release_signer", ROOT / "tools" / "sign-runtime-release.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


SIGNER = signer()


def canonical(value: object) -> bytes:
    return json.dumps(value, separators=(",", ":"), ensure_ascii=True, sort_keys=True).encode("utf-8")


def trusted_roots(path: Path) -> dict[str, bytes]:
    return {key_id: bytes.fromhex(public) for key_id, public in (key.split(":", 1) for key in json.loads(path.read_text(encoding="utf-8"))["keys"])}


def root_signing_key(roots: dict[str, bytes]) -> tuple[str, bytes]:
    key_id, private_key = os.environ.get(KEY_ID_ENV, ""), os.environ.get(PRIVATE_KEY_ENV, "")
    if KEY_ID.fullmatch(key_id) is None or not private_key:
        raise ValueError(f"{KEY_ID_ENV} and {PRIVATE_KEY_ENV} must name the release root key")
    seed = SIGNER.parse_seed(private_key.encode("ascii"))
    if roots.get(key_id) != SIGNER.public_key(seed):
        raise ValueError(f"root key {key_id} is not a committed trusted root")
    return key_id, seed


def payload(catalog_path: Path, templates_dir: Path) -> dict[str, object]:
    catalog = json.loads(catalog_path.read_text(encoding="utf-8"))
    templates = {}
    for model in catalog["models"]:
        reference = model.get("chat_template")
        if reference is None:
            continue
        contents = (templates_dir / reference["file"]).read_text(encoding="utf-8")
        if hashlib.sha256(contents.encode("utf-8")).hexdigest() != reference["sha256"]:
            raise ValueError(f"{model['id']} names a template whose SHA-256 does not match {reference['file']}")
        templates[reference["file"]] = contents
    if not isinstance(catalog.get("revision"), int) or catalog["revision"] < 1:
        raise ValueError("the catalog revision must be a positive integer")
    return {**catalog, "templates": templates}


def published_revision(path: Path | None, roots: dict[str, bytes]) -> int:
    if path is None or not path.is_file():
        return 0
    envelope = json.loads(path.read_text(encoding="utf-8"))
    public = roots.get(envelope.get("key_id"), b"")
    if not SIGNER.verify(public, canonical(envelope.get("payload")), bytes.fromhex(envelope.get("signature_hex", ""))):
        raise ValueError(f"{path.name} is not a local model catalog signed by a committed root")
    return int(envelope["payload"]["revision"])


def build(catalog_path: Path, templates_dir: Path, roots_path: Path, previous: Path | None) -> bytes:
    roots = trusted_roots(roots_path)
    key_id, seed = root_signing_key(roots)
    body = payload(catalog_path, templates_dir)
    previous_revision = published_revision(previous, roots)
    if body["revision"] <= previous_revision:
        raise ValueError(f"catalog revision {body['revision']} must exceed the published revision {previous_revision}")
    message = canonical(body)
    if message != json.dumps(body, separators=(",", ":"), ensure_ascii=False, sort_keys=True).encode("utf-8"):
        raise ValueError("the catalog must be ASCII so every verifier signs the same bytes")
    document = json.dumps({"key_id": key_id, "payload": body, "signature_hex": SIGNER.sign_seed(seed, message)}, separators=(",", ":"), ensure_ascii=True).encode("utf-8") + b"\n"
    if len(document) > MAX_BYTES:
        raise ValueError("the signed catalog exceeds the size Gentd accepts")
    return document


def main() -> None:
    parser = argparse.ArgumentParser(description="Sign the local model catalog from models.json and its chat templates")
    parser.add_argument("--catalog", type=Path, default=CATALOG)
    parser.add_argument("--templates", type=Path, default=TEMPLATES)
    parser.add_argument("--root-keys", type=Path, default=ROOT_KEYS)
    parser.add_argument("--previous", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    document = build(args.catalog, args.templates, args.root_keys, args.previous)
    SIGNER.atomic_write(args.out, document)
    print(f"local model catalog signed: sha256 {hashlib.sha256(document).hexdigest()}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError) as error:
        raise SystemExit(f"local model catalog build failed: {error}") from error
