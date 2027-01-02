#!/usr/bin/env python3
"""Create one deterministic Gent binary archive and its checksum manifest."""

from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import os
import re
import tarfile
import zipfile
from pathlib import Path

from windows_build_binding import require_windows_provider_coverage, verify_windows_build_binding


TAR_EXECUTABLES = frozenset({
    "gent",
    "gentd",
    "runtime/node/bin/node",
    "runtime/node/bin/npm",
    "runtime/claurst/claurst",
    "runtime/claurst/llama/llama-server",
})


def arguments() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--out-dir", type=Path, required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--format", choices=("tar.gz", "zip"), required=True)
    parser.add_argument("--suffix", default="")
    parser.add_argument("--node-runtime-dir", type=Path, required=True)
    parser.add_argument("--claurst-runtime-dir", type=Path, required=True)
    parser.add_argument("--authority-release", type=Path, required=True)
    parser.add_argument("--authority-root-keys", type=Path, required=True)
    parser.add_argument("--windows-sandbox-runtime-dir", type=Path)
    parser.add_argument("--windows-sandbox-descriptor-sha256")
    parser.add_argument("--windows-proxy-package", type=Path)
    parser.add_argument("--windows-sign-tool", type=Path)
    parser.add_argument("--windows-build-binding", type=Path)
    parser.add_argument("--linux-sandbox-bundle-root",type=Path)
    parser.add_argument("--linux-sandbox-descriptor-sha256")
    parser.add_argument("--linux-sandbox-verifier",type=Path)
    parser.add_argument("--linux-sandbox-verifier-sha256")
    return parser.parse_args()


def source_date_epoch() -> int:
    value = os.environ.get("SOURCE_DATE_EPOCH", "0")
    try:
        return max(0, int(value))
    except ValueError as error:
        raise SystemExit("SOURCE_DATE_EPOCH must be an integer") from error


def binaries(target_dir: Path, suffix: str) -> list[Path]:
    paths = [target_dir / f"gent{suffix}", target_dir / f"gentd{suffix}"]
    if suffix == ".exe":
        paths.append(target_dir / "gent-launcher.exe")
    missing = [str(path) for path in paths if not path.is_file()]
    if missing:
        raise SystemExit(f"missing release binary: {', '.join(missing)}")
    return paths


def runtime_files(runtime_dir: Path, suffix: str) -> list[tuple[Path, str]]:
    node_name = f"node{suffix}"
    npm_name = "npm.cmd" if suffix == ".exe" else "npm"
    required = [
        runtime_dir / "bin" / node_name,
        runtime_dir / "bin" / npm_name,
        runtime_dir / "lib" / "node_modules" / "npm" / "bin" / "npm-cli.js",
    ]
    missing = [str(path) for path in required if not path.exists()]
    if missing:
        raise SystemExit(f"missing Node runtime file: {', '.join(missing)}")
    root = runtime_dir.resolve()
    files: list[tuple[Path, str]] = []
    for path in sorted(runtime_dir.rglob("*")):
        if not path.is_file() and not path.is_symlink():
            continue
        resolved = path.resolve()
        if not resolved.is_file() or root not in resolved.parents and resolved != root:
            raise SystemExit(f"Node runtime contains an unsafe file: {path}")
        files.append((resolved, path.relative_to(runtime_dir).as_posix()))
    return files


def claurst_files(runtime_dir: Path, suffix: str) -> list[tuple[Path, str]]:
    names = [f"claurst{suffix}", f"llama/llama-server{suffix}"]
    missing = [str(runtime_dir / name) for name in names if not (runtime_dir / name).is_file()]
    if missing:
        raise SystemExit(f"missing Claurst runtime file: {', '.join(missing)}")
    root = runtime_dir.resolve()
    files: list[tuple[Path, str]] = []
    for path in sorted(runtime_dir.rglob("*")):
        if not path.is_file():
            continue
        resolved = path.resolve()
        if not resolved.is_file() or (root not in resolved.parents and resolved != root):
            raise SystemExit(f"Claurst runtime contains an unsafe file: {path}")
        files.append((resolved, path.relative_to(runtime_dir).as_posix()))
    return files


def authority_json(path: Path) -> object:
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise SystemExit(f"authority release input must be UTF-8 JSON without a byte order mark: {path}") from error


def authority_files(release: Path, root_keys: Path) -> list[tuple[Path, str]]:
    for path in (release, root_keys):
        if not path.is_file() or path.is_symlink() or path.stat().st_size > 1024 * 1024:
            raise SystemExit(f"invalid authority release input: {path}")
    envelope = authority_json(release)
    roots = authority_json(root_keys)
    if not isinstance(envelope, dict) or set(envelope) != {"key_id", "payload", "signature_hex"}:
        raise SystemExit("ordinary authority release envelope is invalid")
    key_id = envelope["key_id"]
    signature = envelope["signature_hex"]
    if not isinstance(key_id, str) or re.fullmatch(r"[A-Za-z0-9._-]{1,128}", key_id) is None or not isinstance(envelope["payload"], dict):
        raise SystemExit("ordinary authority release envelope is invalid")
    if not isinstance(signature, str) or re.fullmatch(r"[0-9a-f]{128}", signature) is None:
        raise SystemExit("ordinary authority release envelope is invalid")
    if not isinstance(roots, dict) or set(roots) != {"version", "keys"} or roots["version"] != 1 or not isinstance(roots["keys"], list):
        raise SystemExit("ordinary authority root metadata is invalid")
    keys = roots["keys"]
    pattern = re.compile(r"[A-Za-z0-9._-]{1,128}:[0-9a-f]{64}")
    if not 1 <= len(keys) <= 8 or len(set(keys)) != len(keys) or any(not isinstance(key, str) or pattern.fullmatch(key) is None for key in keys):
        raise SystemExit("ordinary authority root metadata is invalid")
    if key_id not in {key.partition(":")[0] for key in keys}:
        raise SystemExit("ordinary authority release key is not trusted")
    return [(release.resolve(), "authority/ordinary-authority.json"), (root_keys.resolve(), "authority/root-keys.json")]


def archive_name(version: str, target: str, archive_format: str) -> str:
    return f"gent-{version}-{target}.{archive_format}"


def add_tar_file(archive: tarfile.TarFile, source: Path, name: str, root: str, epoch: int) -> None:
    info = archive.gettarinfo(str(source), arcname=f"{root}/{name}")
    info.mode = 0o755 if name in TAR_EXECUTABLES or info.mode & 0o111 else 0o644
    info.uid = info.gid = 0
    info.uname = info.gname = ""
    info.mtime = epoch
    with source.open("rb") as input_file:
        archive.addfile(info, input_file)


def write_tar(archive_path: Path, files: list[tuple[Path, str]], root: str, epoch: int) -> None:
    with archive_path.open("wb") as output:
        with gzip.GzipFile(filename="", mode="wb", fileobj=output, mtime=epoch) as compressed:
            with tarfile.open(fileobj=compressed, mode="w", format=tarfile.PAX_FORMAT) as archive:
                for source, name in files:
                    add_tar_file(archive, source, name, root, epoch)


def write_zip(archive_path: Path, files: list[tuple[Path, str]], root: str, epoch: int) -> None:
    timestamp = max(epoch, 315532800)
    date_time = tuple(__import__("time").gmtime(timestamp)[:6])
    with zipfile.ZipFile(archive_path, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        for source, name in files:
            info = zipfile.ZipInfo(f"{root}/{name}", date_time=date_time)
            info.external_attr = (0o755 << 16)
            archive.writestr(info, source.read_bytes(), compress_type=zipfile.ZIP_DEFLATED)


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def write_metadata(out_dir: Path, name: str, version: str, target: str, files: list[Path], windows_sandbox: bool = False, linux_sandbox: bool = False) -> None:
    archive = out_dir / name
    checksum = sha256(archive)
    (out_dir / f"{name}.sha256").write_text(f"{checksum}  {name}\n", encoding="utf-8")
    manifest = {
        "schemaVersion": 1,
        "version": version,
        "target": target,
        "archive": {"name": name, "sha256": checksum, "size": archive.stat().st_size},
        "binaries": [path.name for path in files],
        "capabilities": [
            "agent-chat-conversations-v1",
            "agent-chat-intents-v1",
            "agent-chat-transcript-import-v1",
            "agent-chat-projection-v1",
            "agent-chat-transcript-v1",
            "agent-chat-turn-follow-v1",
            "agent-chat-permissions-v1",
            "attachments-v1",
            "local-models-v1",
            "workspace-git-v2",
            "agent-chat-conversation-config-v1",
            "agent-chat-checkpoint-v2",
            "agent-chat-side-question-v1",
            "provider-auth-v1",
            "provider-readiness-v2",
            "permission-policy-v2",
            "prompt-provider-provision-v1",
            "agent-chat-steer-turn-v1",
            "agent-chat-steer-enqueue-v1",
            "agent-chat-archive-v1",
            "agent-chat-rename-v1",
            "agent-chat-carry-over-v1",
            "conversation-background-work-v1",
            "agent-chat-user-command-v1",
            "runtime-owner-control-v1",
            "provider-auth-handoff-v1",
        ],
        "runtimes": ["runtime/node", "runtime/claurst"] + (["runtime/windows"] if windows_sandbox else []) + (["runtime/linux-sandbox"] if linux_sandbox else []),
    }
    (out_dir / f"{name}.manifest.json").write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )


def main() -> None:
    args = arguments()
    files = binaries(args.target_dir, args.suffix)
    runtime = runtime_files(args.node_runtime_dir, args.suffix)
    claurst = claurst_files(args.claurst_runtime_dir, args.suffix)
    authority = authority_files(args.authority_release, args.authority_root_keys)
    sandbox = []
    sandbox_args = (args.windows_sandbox_runtime_dir, args.windows_sandbox_descriptor_sha256,
                    args.windows_proxy_package, args.windows_sign_tool)
    binding = getattr(args, "windows_build_binding", None)
    bound_binaries = None
    if any(sandbox_args) or binding:
        if not all(sandbox_args) or not binding or args.suffix != ".exe" or args.format != "zip":
            raise SystemExit("Windows sandbox packaging requires a built binding, runtime, reviewed descriptor pin, signed proxy MSIX and SDK SignTool")
        from windows_sandbox_package import collect
        sandbox = collect(*sandbox_args, args.target, claurst_runtime=args.claurst_runtime_dir)
        require_windows_provider_coverage(args.windows_sandbox_runtime_dir, args.windows_sandbox_descriptor_sha256)
        bound_binaries = verify_windows_build_binding(binding, args.target, files, sandbox)

    if sandbox:
        from windows_sandbox_package import merge_components
        merged = merge_components([(path, f"runtime/claurst/{name}") for path, name in claurst], sandbox)
        claurst = []
        sandbox = merged

    linux = []
    linux_args=(args.linux_sandbox_bundle_root,args.linux_sandbox_descriptor_sha256,args.linux_sandbox_verifier,args.linux_sandbox_verifier_sha256)
    if any(linux_args):
        if not all(linux_args) or sandbox or args.suffix or args.format!="tar.gz":
            raise SystemExit("Linux companion packaging requires bundle, descriptor pin, independent verifier+pin and native tar target")
        from linux_release_archive import collect
        base={p.name:p for p in files}
        base.update({"runtime/node/"+n:p for p,n in runtime})
        base.update({"runtime/claurst/"+n:p for p,n in claurst})
        base.update({n:p for p,n in authority})
        linux=collect(*linux_args[:2],args.target,*linux_args[2:],Path(__file__).resolve().parents[1]/"platform/authority/root-keys.json",base)

    args.out_dir.mkdir(parents=True, exist_ok=True)
    name = archive_name(args.version, args.target, args.format)
    archive = args.out_dir / name
    root = f"gent-{args.version}-{args.target}"
    if archive.exists():
        if linux:raise SystemExit("refusing to replace an existing Linux companion archive")
        archive.unlink()
    if args.format == "tar.gz":
        write_tar(archive, [(path, path.name) for path in files] + [(path, f"runtime/node/{name}") for path, name in runtime] + [(path, f"runtime/claurst/{name}") for path, name in claurst] + authority + sandbox + linux, root, source_date_epoch())
    else:
        write_zip(archive, [(path, path.name) for path in files] + [(path, f"runtime/node/{name}") for path, name in runtime] + [(path, f"runtime/claurst/{name}") for path, name in claurst] + authority + sandbox + linux, root, source_date_epoch())
    if sandbox:
        from windows_sandbox_package import verify_archive
        verify_archive(archive, root, sandbox)
        with zipfile.ZipFile(archive) as package:
            for filename, expected in bound_binaries.items():
                with package.open(root + "/" + filename) as content:
                    if hashlib.file_digest(content, "sha256").hexdigest() != expected:
                        raise ValueError("archived Windows binary differs from its build binding: " + filename)
    if linux:
        from linux_release_archive import verify_archive
        generation=archive.stat()
        try:verify_archive(archive,root,linux)
        except BaseException:
            current=archive.stat()
            if (current.st_dev,current.st_ino)==(generation.st_dev,generation.st_ino):archive.unlink()
            raise
    write_metadata(args.out_dir, name, args.version, args.target, files, bool(sandbox), bool(linux))


if __name__ == "__main__":
    main()
