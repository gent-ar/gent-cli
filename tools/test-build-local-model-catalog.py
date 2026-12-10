#!/usr/bin/env python3
from __future__ import annotations

import base64
import hashlib
import importlib.util
import json
import os
import tempfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
PKCS8_ED25519_PREFIX = bytes.fromhex("302e020100300506032b657004220420")
KEY_ID = "test-root"
SEED = hashlib.sha256(b"gent-local-model-catalog-test-root").digest()


def module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded


BUILDER = module("gent_local_model_catalog", ROOT / "tools" / "build-local-model-catalog.py")


def private_key_pem(seed: bytes) -> str:
    body = base64.b64encode(PKCS8_ED25519_PREFIX + seed).decode("ascii")
    return f"-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n"


def expect_failure(action, fragment: str) -> None:
    try:
        action()
    except ValueError as error:
        assert fragment in str(error), error
        return
    raise AssertionError(f"expected a failure mentioning {fragment!r}")


def main() -> None:
    os.environ[BUILDER.KEY_ID_ENV] = KEY_ID
    os.environ[BUILDER.PRIVATE_KEY_ENV] = private_key_pem(SEED)
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        roots = work / "root-keys.json"
        roots.write_text(json.dumps({"version": 1, "keys": [f"{KEY_ID}:{BUILDER.SIGNER.public_key(SEED).hex()}"]}), encoding="utf-8")
        document = json.loads(BUILDER.build(BUILDER.CATALOG, BUILDER.TEMPLATES, roots, None))
        message = BUILDER.canonical(document["payload"])
        assert BUILDER.SIGNER.verify(BUILDER.SIGNER.public_key(SEED), message, bytes.fromhex(document["signature_hex"]))
        templates = document["payload"]["templates"]
        for model in document["payload"]["models"]:
            reference = model.get("chat_template")
            if reference:
                assert hashlib.sha256(templates[reference["file"]].encode("utf-8")).hexdigest() == reference["sha256"]

        published = work / "published.json"
        published.write_text(json.dumps(document), encoding="utf-8")
        expect_failure(lambda: BUILDER.build(BUILDER.CATALOG, BUILDER.TEMPLATES, roots, published), "must exceed the published revision")

        altered = work / "templates"
        altered.mkdir()
        for template in BUILDER.TEMPLATES.iterdir():
            (altered / template.name).write_text(template.read_text(encoding="utf-8") + " ", encoding="utf-8")
        expect_failure(lambda: BUILDER.build(BUILDER.CATALOG, altered, roots, None), "SHA-256 does not match")

        foreign = work / "foreign-roots.json"
        foreign.write_text(json.dumps({"version": 1, "keys": [f"{KEY_ID}:{'11' * 32}"]}), encoding="utf-8")
        expect_failure(lambda: BUILDER.build(BUILDER.CATALOG, BUILDER.TEMPLATES, foreign, None), "not a committed trusted root")

        catalog = json.loads(BUILDER.CATALOG.read_text(encoding="utf-8"))
        catalog["models"][0]["info"] = "café"
        non_ascii = work / "models.json"
        non_ascii.write_text(json.dumps(catalog), encoding="utf-8")
        expect_failure(lambda: BUILDER.build(non_ascii, BUILDER.TEMPLATES, roots, None), "must be ASCII")
    print("local model catalog builder tests passed")


if __name__ == "__main__":
    main()
