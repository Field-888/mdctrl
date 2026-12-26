#!/usr/bin/env python3
"""Check links, anchors, code fences and text hygiene in docs/**/*.md."""

from __future__ import annotations

import argparse
import json
import re
import sys
import tempfile
import unicodedata
from pathlib import Path
from urllib.parse import unquote

FENCE_RE = re.compile(r"^[ \t]*(`{3,}|~{3,})(.*)$")
HEADING_RE = re.compile(r"^[ \t]{0,3}(#{1,6})[ \t]+(.*?)[ \t]*#*[ \t]*$")
INLINE_CODE_RE = re.compile(r"`[^`\n]*`")
SCHEME_RE = re.compile(r"^[a-zA-Z][a-zA-Z0-9+.-]*:")
HTML_ANCHOR_RE = re.compile(r"""(?:name|id)\s*=\s*["']([^"']+)["']""", re.I)
HTML_LINK_RE = re.compile(r"""href\s*=\s*["']([^"']+)["']""", re.I)


def slugify(heading: str) -> str:
    text = INLINE_CODE_RE.sub(lambda match: match.group(0)[1:-1], heading)
    text = re.sub(r"!\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = text.replace("<", "").replace(">", "")
    text = re.sub(r"[*_~]", "", text)
    text = text.strip().lower()
    output = []
    for character in text:
        category = unicodedata.category(character)
        if character in "-_" or category[0] in {"L", "N"}:
            output.append(character)
        elif character.isspace():
            output.append("-")
    return "".join(output)


def extract_parenthesized(line: str):
    index = 0
    while index < len(line):
        if line.startswith("](", index):
            start = index + 2
            depth = 1
            cursor = start
            while cursor < len(line) and depth:
                character = line[cursor]
                if character == "\\":
                    cursor += 2
                    continue
                if character == "(":
                    depth += 1
                elif character == ")":
                    depth -= 1
                cursor += 1
            if depth == 0:
                yield line[start : cursor - 1]
                index = cursor
                continue
        index += 1


def link_target(raw: str) -> str:
    raw = raw.strip()
    if raw.startswith("<") and ">" in raw:
        return raw[1 : raw.index(">")]
    if not raw:
        return ""
    return raw.split(None, 1)[0]


def anchors_for(path: Path) -> tuple[set[str], list[str]]:
    text = path.read_text(encoding="utf-8")
    counts: dict[str, int] = {}
    anchors: set[str] = set()
    errors: list[str] = []
    fence: tuple[str, int] | None = None
    for number, line in enumerate(text.splitlines(), 1):
        match = FENCE_RE.match(line)
        if fence is not None:
            if match and match.group(1)[0] == fence[0] and len(match.group(1)) >= fence[1]:
                fence = None
            continue
        if match:
            fence = (match.group(1)[0], len(match.group(1)))
            continue
        heading = HEADING_RE.match(line)
        if heading:
            base = slugify(heading.group(2))
            count = counts.get(base, 0)
            counts[base] = count + 1
            anchors.add(base if count == 0 else f"{base}-{count}")
        for html in HTML_ANCHOR_RE.finditer(line):
            anchors.add(html.group(1))
    if fence is not None:
        errors.append("unclosed code fence")
    return anchors, errors


def validate_json_block(lines: list[str]):
    content = "\n".join(lines).strip()
    if not content:
        return None
    try:
        json.loads(content)
        return None
    except json.JSONDecodeError as whole_error:
        if len(lines) <= 1:
            return str(whole_error)
        parsed_lines = False
        for line in lines:
            stripped = line.strip()
            if not stripped:
                continue
            try:
                json.loads(stripped)
                parsed_lines = True
            except json.JSONDecodeError as line_error:
                return f"{whole_error}; line {line_error.lineno}: {line_error.msg}"
        return None if parsed_lines else str(whole_error)


def check_file(path: Path, root: Path, anchor_cache: dict[Path, set[str]]) -> list[str]:
    errors: list[str] = []
    try:
        raw = path.read_bytes()
    except OSError as error:
        return [f"cannot read file: {error}"]
    if raw.startswith(b"\xef\xbb\xbf"):
        errors.append("UTF-8 BOM is not allowed")
    if b"\r" in raw:
        errors.append("CRLF or CR line endings are not allowed")
    if raw and not raw.endswith(b"\n"):
        errors.append("file must end with a newline")
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as error:
        return errors + [f"invalid UTF-8: {error}"]

    fence: tuple[str, int, int, str, list[str]] | None = None
    relative = path.relative_to(root)
    for number, line in enumerate(text.splitlines(), 1):
        if line.rstrip(" \t") != line:
            errors.append(f"line {number}: trailing whitespace")
        fence_match = FENCE_RE.match(line)
        if fence is not None:
            marker, length, start_line, language, block = fence
            if fence_match and fence_match.group(1)[0] == marker and len(fence_match.group(1)) >= length:
                if language == "json":
                    json_error = validate_json_block(block)
                    if json_error:
                        errors.append(f"line {start_line}: invalid JSON block: {json_error}")
                fence = None
            else:
                block.append(line)
            continue
        if fence_match:
            marker = fence_match.group(1)[0]
            info = fence_match.group(2).strip().split(None, 1)[0].lower()
            fence = (marker, len(fence_match.group(1)), number, info, [])
            continue
        if HEADING_RE.match(line):
            continue
        cleaned = INLINE_CODE_RE.sub("", line)
        targets = list(extract_parenthesized(cleaned))
        targets.extend(HTML_LINK_RE.findall(cleaned))
        for raw_target in targets:
            target = link_target(raw_target)
            if not target or target.startswith("//") or SCHEME_RE.match(target):
                continue
            path_part, _, fragment = target.partition("#")
            path_part = unquote(path_part)
            fragment = unquote(fragment)
            if path_part:
                resolved = (path.parent / path_part).resolve()
                if not resolved.exists():
                    errors.append(f"line {number}: missing relative link target {target}")
                    continue
                if not resolved.is_file() or resolved.suffix.lower() != ".md":
                    continue
            else:
                resolved = path.resolve()
            if fragment:
                anchors = anchor_cache.get(resolved)
                if anchors is None:
                    anchors, anchor_errors = anchors_for(resolved)
                    anchor_cache[resolved] = anchors
                    for error in anchor_errors:
                        errors.append(f"{resolved.relative_to(root)}: {error}")
                if fragment not in anchors:
                    errors.append(
                        f"line {number}: anchor #{fragment} not found in {resolved.relative_to(root)}"
                    )
    if fence is not None:
        errors.append(f"line {fence[2]}: unclosed code fence")
    return errors


def check_root(root: Path) -> tuple[int, list[str]]:
    docs = root / "docs"
    files = sorted(docs.rglob("*.md"))
    errors: list[str] = []
    anchor_cache: dict[Path, set[str]] = {}
    for path in files:
        for error in check_file(path, root, anchor_cache):
            errors.append(f"{path.relative_to(root)}: {error}")
    return len(files), errors


def self_test() -> int:
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "docs").mkdir()
        (root / "docs" / "b.md").write_text(
            "# B\n\n## Section One\n\n```text\nunclosed?\n```\n", encoding="utf-8"
        )
        (root / "docs" / "a.md").write_text(
            "# A\n\n[ok](b.md#section-one)\n\n```json\n{\"ok\": true}\n```\n",
            encoding="utf-8",
        )
        _, errors = check_root(root)
        if errors:
            print("self-test valid fixture failed:", errors, file=sys.stderr)
            return 1
        (root / "docs" / "bad.md").write_text(
            "# Bad\n\n[missing](nope.md) [anchor](a.md#nope)\n\n```text\nunclosed\n",
            encoding="utf-8",
        )
        _, errors = check_root(root)
        if not any("missing relative link target" in error for error in errors):
            print("self-test missing link was not detected", file=sys.stderr)
            return 1
        if not any("anchor #nope not found" in error for error in errors):
            print("self-test missing anchor was not detected", file=sys.stderr)
            return 1
        if not any("unclosed code fence" in error for error in errors):
            print("self-test unclosed fence was not detected", file=sys.stderr)
            return 1
    print("check_docs self-test: ok")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args(argv)
    if args.self_test:
        return self_test()
    root = args.root.resolve()
    count, errors = check_root(root)
    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        print(f"check_docs: {len(errors)} error(s) in {count} file(s)", file=sys.stderr)
        return 1
    print(f"check_docs: {count} file(s) ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
