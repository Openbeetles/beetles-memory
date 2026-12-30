#!/usr/bin/env python3
"""Minimal Rust lexical and #[cfg(test)] span stripping helpers for static gates."""
from __future__ import annotations

import re


def strip_rust_lexical(
    text: str,
    *,
    keep_strings: bool = False,
    keep_chars: bool | None = None,
    preserve_width: bool = False,
) -> str:
    """Strip Rust line/nested-block comments (and optionally string/char literals)
    while preserving exact newline count for line-accurate diagnostics."""
    out: list[str] = []
    i = 0
    n = len(text)
    if keep_chars is None:
        keep_chars = keep_strings
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        if ch == "/" and nxt == "/":
            while i < n and text[i] != "\n":
                if preserve_width:
                    out.append(" ")
                i += 1
            continue

        if ch == "/" and nxt == "*":
            depth = 1
            if preserve_width:
                out.append("  ")
            i += 2
            while i < n and depth > 0:
                if i + 1 < n and text[i] == "/" and text[i + 1] == "*":
                    depth += 1
                    if preserve_width:
                        out.append("  ")
                    i += 2
                elif i + 1 < n and text[i] == "*" and text[i + 1] == "/":
                    depth -= 1
                    if preserve_width:
                        out.append("  ")
                    i += 2
                else:
                    if text[i] == "\n":
                        out.append("\n")
                    elif preserve_width:
                        out.append(" ")
                    i += 1
            if not preserve_width:
                out.append(" ")
            continue

        if ch in ("r", "b", "c"):
            j = i + 1 if (ch in ("b", "c") and nxt == "r") else i
            if j < n and text[j] == "r":
                prev = text[i - 1] if i > 0 else ""
                if not (prev.isalnum() or prev == "_"):
                    k = j + 1
                    while k < n and text[k] == "#":
                        k += 1
                    if k < n and text[k] == '"':
                        hashes = k - (j + 1)
                        k += 1
                        end_delim = '"' + ("#" * hashes)
                        end_idx = text.find(end_delim, k)
                        lit_end = n if end_idx == -1 else end_idx + len(end_delim)
                        lit = text[i:lit_end]
                        if keep_strings:
                            out.append(lit)
                        else:
                            out.append("".join("\n" if c == "\n" else " " for c in lit))
                        i = lit_end
                        continue

        if ch == '"' or (
            ch in ("b", "c")
            and nxt == '"'
            and not (i > 0 and (text[i - 1].isalnum() or text[i - 1] == "_"))
        ):
            start = i
            i = i + 2 if ch in ("b", "c") else i + 1
            while i < n:
                c = text[i]
                if c == "\\" and i + 1 < n:
                    i += 2
                    continue
                if c == '"':
                    i += 1
                    break
                i += 1
            lit = text[start:i]
            if keep_strings:
                out.append(lit)
            else:
                out.append("".join("\n" if c == "\n" else " " for c in lit))
            continue

        if ch == "'" or (
            ch == "b"
            and nxt == "'"
            and not (i > 0 and (text[i - 1].isalnum() or text[i - 1] == "_"))
        ):
            start = i
            q = i + 1 if ch == "b" else i
            if q + 2 < n and text[q + 1] == "\\" and text[q + 2] != "\n":
                j = q + 3
                while j < n and text[j] != "'" and text[j] != "\n":
                    j += 1
                if j < n and text[j] == "'":
                    lit = text[start : j + 1]
                    out.append(lit if keep_chars else (" " * len(lit)))
                    i = j + 1
                    continue
            elif q + 2 < n and text[q + 2] == "'" and text[q + 1] != "\n":
                lit = text[start : q + 3]
                out.append(lit if keep_chars else (" " * len(lit)))
                i = q + 3
                continue

        out.append(ch)
        i += 1
    return "".join(out)


def is_cfg_test_expr(expr: str) -> bool:
    """Return True if a #[cfg(...)] argument gates compilation to cfg(test)."""
    s = expr.strip()
    if s == "test":
        return True
    if s.startswith("all(") and s.endswith(")"):
        inner = s[4:-1]
        depth = 0
        parts: list[str] = []
        buf: list[str] = []
        for ch in inner:
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
            if ch == "," and depth == 0:
                parts.append("".join(buf).strip())
                buf = []
            else:
                buf.append(ch)
        if buf:
            parts.append("".join(buf).strip())
        return any(is_cfg_test_expr(p) for p in parts)
    return False


def cfg_test_spans(clean_rust: str) -> list[tuple[int, int]]:
    """Return character spans of items/fields/expressions gated by #[cfg(test)]."""
    n = len(clean_rust)
    spans: list[tuple[int, int]] = []

    def skip_balanced(pos: int, open_ch: str, close_ch: str) -> int:
        depth = 0
        j = pos
        while j < n:
            if clean_rust[j] == open_ch:
                depth += 1
            elif clean_rust[j] == close_ch:
                depth -= 1
                if depth == 0:
                    return j + 1
            j += 1
        return n

    i = 0
    while i < n:
        if clean_rust[i] == "#" and i + 1 < n and clean_rust[i + 1] == "[":
            attr_end = skip_balanced(i + 1, "[", "]")
            attr_body = clean_rust[i + 2 : attr_end - 1].strip()
            cfg_m = re.fullmatch(r"cfg\s*\((.*)\)", attr_body, re.S)
            if cfg_m and is_cfg_test_expr(cfg_m.group(1)):
                j = attr_end
                while j < n:
                    while j < n and clean_rust[j].isspace():
                        j += 1
                    if j + 1 < n and clean_rust[j] == "#" and clean_rust[j + 1] == "[":
                        j = skip_balanced(j + 1, "[", "]")
                        continue
                    break
                head = clean_rust[j : min(n, j + 160)]
                is_item_decl = bool(
                    re.match(
                        r"^(?:pub(?:\s*\([^)]*\))?\s+)?(?:default\s+)?(?:const\s+)?"
                        r"(?:async\s+)?(?:unsafe\s+)?(?:extern(?:\s+\"[^\"]*\")?\s+)?"
                        r"(?:fn|struct|enum|union|impl|trait|mod|type|static|const|use|macro_rules)\b",
                        head,
                    )
                )
                p_depth = 0
                b_depth = 0
                while j < n:
                    ch = clean_rust[j]
                    if ch == "(":
                        p_depth += 1
                    elif ch == ")":
                        if p_depth == 0:
                            break
                        p_depth -= 1
                    elif ch == "[":
                        b_depth += 1
                    elif ch == "]":
                        if b_depth == 0:
                            break
                        b_depth -= 1
                    elif p_depth == 0 and b_depth == 0:
                        if ch == ";":
                            j += 1
                            break
                        if ch == "," and not is_item_decl:
                            j += 1
                            break
                        if ch == "{":
                            j = skip_balanced(j, "{", "}")
                            k = j
                            while k < n and clean_rust[k] in (" ", "\t"):
                                k += 1
                            if k < n and clean_rust[k] in (";", ","):
                                j = k + 1
                            break
                        if ch == "}":
                            break
                    j += 1
                spans.append((i, j))
                i = j
                continue
            i = attr_end
            continue
        i += 1
    return spans


def strip_cfg_test_items(clean_rust: str) -> str:
    """Blank out #[cfg(test)] items on already lexically-stripped Rust code."""
    out = list(clean_rust)
    for start, end in cfg_test_spans(clean_rust):
        for k in range(start, end):
            if out[k] != "\n":
                out[k] = " "
    return "".join(out)


def blank_cfg_test_items(raw_rust: str) -> str:
    """Blank out #[cfg(test)] items in raw Rust while preserving comments and line numbers."""
    masked = strip_rust_lexical(raw_rust, keep_strings=False, preserve_width=True)
    chars = list(raw_rust)
    for start, end in cfg_test_spans(masked):
        for k in range(start, min(end, len(chars))):
            if chars[k] != "\n":
                chars[k] = " "
    return "".join(chars)
