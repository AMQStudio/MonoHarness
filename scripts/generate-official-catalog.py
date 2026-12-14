#!/usr/bin/env python3
"""Regenerate crates/gateway/src/official-catalog.json from extraction manifests.

Sources are the per-plugin plugin-metadata.json files owned by the plugin
extraction change (Mono-Telegram / Mono-WhatsApp siblings of this repo).
The generated catalog embeds only manifest text and capability data: it
contains no filesystem paths and has no runtime dependency on the sibling
repositories. Re-running with the same manifests produces byte-identical
output (fixed field order, sorted locales/labels, indent 2, trailing LF).

Usage (from repo root):
    python3 scripts/generate-official-catalog.py
    python3 scripts/generate-official-catalog.py \
        --telegram /path/to/telegram/plugin-metadata.json \
        --whatsapp /path/to/whatsapp/plugin-metadata.json
"""

import argparse
import json
import os
import sys
import tempfile
from pathlib import Path

CATALOG_VERSION = "1.1.0"
EXPECTED_FALLBACK = ["requested", "en", "canonical_name"]
LOCALE_FIELDS = ("display_name", "summary", "description", "setup_guidance", "permissions", "labels")


def fail(message):
    print(f"generate-official-catalog: error: {message}", file=sys.stderr)
    sys.exit(1)


def _validate_safe_path(raw: str, allowed_roots: list[Path], label: str) -> Path:
    if not isinstance(raw, str) or not raw.strip() or chr(0) in raw:
        fail(f"{label}: invalid path")
    resolved = Path(os.path.realpath(raw))
    for root in allowed_roots:
        root_resolved = Path(os.path.realpath(str(root)))
        if resolved == root_resolved or resolved.is_relative_to(root_resolved):
            return resolved
    fail(f"{label}: path outside allowed roots")


def load_manifest(raw_path, expected_id, allowed_roots):
    path = _validate_safe_path(raw_path, allowed_roots, "manifest")
    try:
        manifest = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        fail(f"cannot read manifest {path}: {exc}")
    if manifest.get("schema") != 1:
        fail(f"{path}: unsupported manifest schema {manifest.get('schema')!r}")
    if manifest.get("id") != expected_id:
        fail(f"{path}: expected id {expected_id!r}, got {manifest.get('id')!r}")
    if manifest.get("fallback") != EXPECTED_FALLBACK:
        fail(f"{path}: unexpected fallback {manifest.get('fallback')!r}")
    canonical = manifest.get("canonical_name", "")
    if not canonical or canonical.startswith(("Mono-", "Mono ")):
        fail(f"{path}: canonical_name must be an unprefixed brand title")
    locales = manifest.get("locales", {})
    for required in ("id", "en"):
        if required not in locales:
            fail(f"{path}: missing required locale {required!r}")
    for tag, copy in locales.items():
        for field in LOCALE_FIELDS:
            if field not in copy:
                fail(f"{path}: locale {tag!r} missing field {field!r}")
        if copy["display_name"].startswith(("Mono-", "Mono ")):
            fail(f"{path}: locale {tag!r} display_name uses the Mono prefix")
    technical = manifest.get("technical", {})
    if not technical.get("binary") or not technical.get("capabilities"):
        fail(f"{path}: technical.binary and technical.capabilities are required")
    return manifest


def localized_copy(manifest):
    result = {}
    for tag in sorted(manifest["locales"]):
        copy = manifest["locales"][tag]
        result[tag] = {
            "display_name": copy["display_name"],
            "summary": copy["summary"],
            "description": copy["description"],
            "setup_guidance": copy["setup_guidance"],
            "permissions": copy["permissions"],
            "labels": {key: copy["labels"][key] for key in sorted(copy["labels"])},
        }
    return result


def main():
    repo_root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--telegram",
        default=str(repo_root.parent / "Mono-Telegram" / "plugin-metadata.json"),
        help="path to the Telegram plugin-metadata.json manifest",
    )
    parser.add_argument(
        "--whatsapp",
        default=str(repo_root.parent / "Mono-WhatsApp" / "plugin-metadata.json"),
        help="path to the WhatsApp plugin-metadata.json manifest",
    )
    parser.add_argument(
        "--catalog",
        default=str(repo_root / "crates" / "gateway" / "src" / "official-catalog.json"),
        help="path to the official catalog JSON to regenerate",
    )
    args = parser.parse_args()

    manifest_roots = [repo_root, repo_root.parent, Path.cwd(), Path(tempfile.gettempdir())]
    manifests = {
        "telegram": load_manifest(args.telegram, "telegram", manifest_roots),
        "whatsapp": load_manifest(args.whatsapp, "whatsapp", manifest_roots),
    }
    catalog_path = _validate_safe_path(
        args.catalog,
        [repo_root, Path.cwd(), Path(tempfile.gettempdir())],
        "--catalog",
    )
    try:
        base = json.loads(catalog_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        fail(f"cannot read base catalog {args.catalog}: {exc}")

    entries = []
    for entry in base["entries"]:
        manifest = manifests.get(entry["id"])
        if manifest is None:
            fail(f"base catalog entry {entry['id']!r} has no source manifest")
        entries.append(
            {
                "id": entry["id"],
                "display_name": entry["display_name"],
                "description": entry["description"],
                "publisher": entry["publisher"],
                "version": entry["version"],
                "platform": entry["platform"],
                "kind": entry["kind"],
                "tier": entry["tier"],
                "binary": manifest["technical"]["binary"],
                "capabilities": list(manifest["technical"]["capabilities"]),
                "waist2_compatibility": entry["waist2_compatibility"],
                "requested_access": entry["requested_access"],
                "localized_copy": localized_copy(manifest),
                "artifact": entry["artifact"],
            }
        )

    catalog = {
        "schema_version": base["schema_version"],
        "catalog_version": CATALOG_VERSION,
        "publisher": base["publisher"],
        "default_locale": base["default_locale"],
        "entries": entries,
    }
    text = json.dumps(catalog, indent=2, ensure_ascii=False) + "\n"
    catalog_path.write_text(text, encoding="utf-8")
    print(f"wrote {catalog_path} ({len(entries)} entries, catalog_version {CATALOG_VERSION})")


if __name__ == "__main__":
    main()
