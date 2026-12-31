#!/usr/bin/env python3
"""Merge per-platform updater JSON files into latest.json.

Also:
- fills every manifest's notes from docs/releases/<version>.md
- copies latest-macos-*.json to latest-darwin-*.json (Tauri {{target}}=darwin)
- injects windows-* platform entries into latest-macos-x86_64.json so already
  installed Windows apps (which still request the macOS Intel manifest) can
  find windows-x86_64-nsis / windows-x86_64.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path


def load_manifests(directory: Path) -> list[tuple[Path, dict]]:
    items: list[tuple[Path, dict]] = []
    for path in sorted(directory.glob("latest*.json")):
        if path.name == "latest.json":
            continue
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as exc:
            raise ValueError(f"无法读取更新清单 {path}: {exc}") from exc
        if not isinstance(data, dict):
            raise ValueError(f"更新清单必须为 JSON 对象: {path}")
        items.append((path, data))
    return items


def merge_manifests(items: list[tuple[Path, dict]]) -> dict | None:
    if not items:
        return None
    merged: dict = {
        "version": "",
        "notes": "",
        "pub_date": "",
        "platforms": {},
    }
    for _, data in items:
        version = str(data.get("version") or "").strip()
        if version:
            merged["version"] = version
        notes = data.get("notes")
        if isinstance(notes, str) and notes:
            merged["notes"] = notes
        pub_date = str(data.get("pub_date") or "")
        if pub_date > str(merged.get("pub_date") or ""):
            merged["pub_date"] = pub_date
        platforms = data.get("platforms")
        if isinstance(platforms, dict):
            merged["platforms"].update(platforms)
    if not merged["version"] or not merged["platforms"]:
        return None
    return merged


def inject_windows_into_macos_intel(directory: Path, merged: dict) -> None:
    macos_intel = directory / "latest-macos-x86_64.json"
    if not macos_intel.is_file():
        return
    try:
        data = json.loads(macos_intel.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return
    if not isinstance(data, dict):
        return
    platforms = data.setdefault("platforms", {})
    if not isinstance(platforms, dict):
        return
    changed = False
    for key, value in merged.get("platforms", {}).items():
        if str(key).startswith("windows-") and platforms.get(key) != value:
            platforms[key] = value
            changed = True
    if changed:
        macos_intel.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def copy_macos_to_darwin(directory: Path) -> None:
    for macos_path in directory.glob("latest-macos-*.json"):
        suffix = macos_path.name[len("latest-macos-") :]
        darwin_path = directory / f"latest-darwin-{suffix}"
        darwin_path.write_bytes(macos_path.read_bytes())


def read_release_notes(version: str, notes_directory: Path | None = None) -> str:
    if not version or any(char in version for char in ("/", "\\", "\0")):
        raise ValueError(f"无效发布版本: {version!r}")
    if notes_directory is None:
        notes_directory = Path(__file__).resolve().parents[1] / "docs" / "releases"
    path = notes_directory / f"{version}.md"
    notes = path.read_text(encoding="utf-8")
    if not notes.strip():
        raise ValueError(f"发布说明不能为空: {path}")
    return notes


def merge_directory(
    directory: Path,
    notes_directory: Path | None = None,
    expected_version: str | None = None,
) -> Path | None:
    items = load_manifests(directory)
    if not items:
        return None
    versions = {str(data.get("version") or "").strip() for _, data in items}
    if len(versions) != 1 or "" in versions:
        raise ValueError(f"更新清单版本不一致或为空: {sorted(versions)}")
    merged = merge_manifests(items)
    if merged is None:
        return None
    version = merged["version"]
    if expected_version is not None and version != expected_version:
        raise ValueError(f"更新清单版本 {version} 与发布版本 {expected_version} 不一致")
    notes = read_release_notes(version, notes_directory)
    # 先完成校验，再同时更新平台清单、兼容别名和聚合清单。
    for path, data in items:
        data["notes"] = notes
        path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    merged["notes"] = notes
    latest = directory / "latest.json"
    latest.write_text(json.dumps(merged, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    inject_windows_into_macos_intel(directory, merged)
    copy_macos_to_darwin(directory)
    return latest


def _self_test() -> None:
    import tempfile

    with tempfile.TemporaryDirectory() as raw:
        root = Path(raw)
        notes_directory = root / "release-notes"
        notes_directory.mkdir()
        notes_file = notes_directory / "0.1.19.md"
        notes = "## 更新内容\n\n- 支持查看版本说明。\n"
        notes_file.write_text(notes, encoding="utf-8")
        (root / "latest-macos-aarch64.json").write_text(
            json.dumps(
                {
                    "version": "0.1.19",
                    "notes": "",
                    "pub_date": "2026-08-21T00:00:00Z",
                    "platforms": {
                        "darwin-aarch64": {
                            "signature": "mac-arm",
                            "url": "https://example/mac-arm.app.tar.gz",
                        }
                    },
                }
            ),
            encoding="utf-8",
        )
        (root / "latest-macos-x86_64.json").write_text(
            json.dumps(
                {
                    "version": "0.1.19",
                    "notes": "stale generated notes",
                    "pub_date": "2026-08-21T00:00:01Z",
                    "platforms": {
                        "darwin-x86_64": {
                            "signature": "mac-intel",
                            "url": "https://example/mac-intel.app.tar.gz",
                        }
                    },
                }
            ),
            encoding="utf-8",
        )
        (root / "latest-windows-x86_64.json").write_text(
            json.dumps(
                {
                    "version": "0.1.19",
                    "notes": "",
                    "pub_date": "2026-08-21T00:00:02Z",
                    "platforms": {
                        "windows-x86_64-nsis": {
                            "signature": "win",
                            "url": "https://example/win-setup.exe",
                        },
                        "windows-x86_64": {
                            "signature": "win",
                            "url": "https://example/win-setup.exe",
                        },
                    },
                }
            ),
            encoding="utf-8",
        )
        latest = merge_directory(root, notes_directory, expected_version="0.1.19")
        assert latest is not None
        merged = json.loads(latest.read_text(encoding="utf-8"))
        assert merged["version"] == "0.1.19"
        assert set(merged["platforms"]) == {
            "darwin-aarch64",
            "darwin-x86_64",
            "windows-x86_64-nsis",
            "windows-x86_64",
        }
        macos_intel = json.loads((root / "latest-macos-x86_64.json").read_text(encoding="utf-8"))
        assert "windows-x86_64-nsis" in macos_intel["platforms"]
        assert "windows-x86_64" in macos_intel["platforms"]
        assert "darwin-x86_64" in macos_intel["platforms"]
        darwin = json.loads((root / "latest-darwin-x86_64.json").read_text(encoding="utf-8"))
        assert darwin == macos_intel
        for path in root.glob("latest*.json"):
            assert json.loads(path.read_text(encoding="utf-8"))["notes"] == notes, path
        # 重复合并也应保留全部平台、说明及兼容别名。
        merge_directory(root, notes_directory, expected_version="0.1.19")
        assert json.loads(latest.read_text(encoding="utf-8")) == merged

        def expect_failure(action, error_type, text):
            before = {path: path.read_bytes() for path in root.glob("latest*.json")}
            try:
                action()
            except error_type as exc:
                assert text in str(exc), str(exc)
            else:
                raise AssertionError(f"expected {error_type.__name__}: {text}")
            assert {path: path.read_bytes() for path in root.glob("latest*.json")} == before

        expect_failure(
            lambda: merge_directory(root, notes_directory, expected_version="0.1.20"),
            ValueError,
            "与发布版本",
        )
        notes_file.write_text(" \n", encoding="utf-8")
        expect_failure(lambda: merge_directory(root, notes_directory), ValueError, "不能为空")
        notes_file.unlink()
        expect_failure(lambda: merge_directory(root, notes_directory), FileNotFoundError, "0.1.19.md")
        notes_file.write_text(notes, encoding="utf-8")
        windows = root / "latest-windows-x86_64.json"
        data = json.loads(windows.read_text(encoding="utf-8"))
        data["version"] = "0.1.20"
        windows.write_text(json.dumps(data), encoding="utf-8")
        expect_failure(lambda: merge_directory(root, notes_directory), ValueError, "版本不一致")
        windows.write_text("{", encoding="utf-8")
        expect_failure(lambda: merge_directory(root, notes_directory), ValueError, "无法读取更新清单")
        print("merge-update-manifests: self-test ok")


def main() -> int:
    # Windows CI may default to cp1252 even when release notes are UTF-8.
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="backslashreplace")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", nargs="?", type=Path, default=Path("."))
    parser.add_argument("--version", help="Require this release version in every manifest")
    parser.add_argument("--check-notes", metavar="VERSION", help="Validate the release notes only")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        _self_test()
        return 0
    try:
        if args.check_notes:
            read_release_notes(args.check_notes)
            print(f"merge-update-manifests: 发布说明有效 {args.check_notes}")
            return 0
        latest = merge_directory(args.directory, expected_version=args.version)
    except (OSError, ValueError) as exc:
        print(f"merge-update-manifests: {exc}", file=sys.stderr)
        return 1
    if latest is None:
        print("merge-update-manifests: 未找到可合并的 latest-*.json", file=sys.stderr)
        return 1
    print(f"merge-update-manifests: 已生成 {latest}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
