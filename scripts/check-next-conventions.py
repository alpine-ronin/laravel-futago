#!/usr/bin/env python3
"""Check the Laravel Rust application's source conventions."""

from __future__ import annotations

import re
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
SOURCE_ROOT = ROOT / "apps/next/src"
SNAKE_CASE = re.compile(r"^[a-z][a-z0-9]*(?:_[a-z0-9]+)*$")
HANDLER_ACTIONS = {"index", "show", "create", "store", "edit", "update", "destroy", "restore"}
COMMENTS = re.compile(r"/\*.*?\*/|//[^\n]*", re.DOTALL)

HANDLER_RESPONSE_RULES = (
    (
        "plain-string response",
        re.compile(
            r"->\s*(?:(?:laravel::)?Result\s*<\s*)?"
            r"(?:&\s*(?:'static\s+)?str|(?:std::string::)?String)"
            r"(?:\s*,[^>]*)?\s*>?\s*(?=\{|;)"
        ),
        "Return a typed Inertia page, redirect, or response DTO instead of a raw string.",
    ),
    (
        "inline response body",
        re.compile(
            r"\b(?:Response|Html|TextResponse)::(?:text|html|json)\s*\(|"
            r"\b(?:Json|Html|TextResponse)\s*\(\s*\"(?:\\.|[^\"\\])*\"|"
            r"\bjson!\s*\(|"
            r"\bOk\s*\(\s*\"(?:\\.|[^\"\\])*\"|"
            r"\.\s*body\s*\(\s*\"(?:\\.|[^\"\\])*\"|"
            r"\breturn\s+\"(?:\\.|[^\"\\])*\""
        ),
        "Build response data with a typed page, redirect, or DTO; do not inline a response body.",
    ),
)

FORBIDDEN_HANDLER_APIS = (
    ("Axum Path extractor", re.compile(r"\bPath\s*<")),
    ("Eloquent-style Model::create", re.compile(r"\b[A-Z][A-Za-z0-9_]*::create\s*\(")),
    ("Laravel Rust where-chain", re.compile(r"\.\s*where\s*\(")),
    ("raw SQLx query", re.compile(r"\bsqlx::query(?:_as)?\s*!?\s*\(")),
    ("unfinished implementation", re.compile(r"\b(?:todo|unimplemented)!\s*\(")),
)


def check_file(relative_path: Path, source: str) -> list[str]:
    relative_path = Path(relative_path)
    path_parts = relative_path.parts
    code = COMMENTS.sub("", source)
    violations: list[str] = []

    def report(message: str) -> None:
        violations.append(f"{relative_path}: {message}")

    if "routes" in path_parts:
        if re.search(r"\bcrate::(?:models|policies)\b", code):
            report("Route modules wire handlers and must not depend directly on models or policies.")
        if re.search(r"\b(?:create!\s*\(|[A-Z][A-Za-z0-9_]*::(?:query|find_or_fail)\s*\()", code):
            report("Route modules must delegate model access and business logic to handlers.")

    if "models" in path_parts or "policies" in path_parts:
        if re.search(r"\b(?:crate::http|crate::routes|laravel::http)\b", code):
            report("Models and policies must not depend on HTTP handlers, routes, or HTTP response types.")

    if "handlers" in path_parts:
        if relative_path.name != "mod.rs" and not SNAKE_CASE.fullmatch(relative_path.stem):
            report("Handler module filenames must use lower snake_case.")
        if re.search(r"\bcrate::(?:routes|app)\b", code):
            report("Handlers may depend on models and policies, not on routes or application wiring.")

        for action in re.findall(r"\bpub(?:\([^)]*\))?\s+async\s+fn\s+([A-Za-z0-9_]+)", code):
            if not SNAKE_CASE.fullmatch(action):
                report(f"Public handler function `{action}` must use lower snake_case.")
            elif action not in HANDLER_ACTIONS:
                report(
                    f"Public handler function `{action}` must use a resource action "
                    f"({', '.join(sorted(HANDLER_ACTIONS))})."
                )

        for name, pattern, message in HANDLER_RESPONSE_RULES:
            if pattern.search(code):
                report(f"{name}: {message}")

        for name, pattern in FORBIDDEN_HANDLER_APIS:
            if pattern.search(code):
                report(f"Forbidden Laravel Rust API `{name}`; use the documented Laravel Rust pattern.")

    return violations


def check_application() -> tuple[list[str], int]:
    files = sorted(SOURCE_ROOT.rglob("*.rs"))
    if not SOURCE_ROOT.is_dir():
        return [f"Laravel Rust source directory not found: {SOURCE_ROOT}"], 0

    violations = [
        violation
        for path in files
        for violation in check_file(path.relative_to(ROOT), path.read_text(encoding="utf-8"))
    ]
    return violations, len(files)


def run_self_tests() -> None:
    cases = (
        (
            Path("apps/next/src/http/handlers/dashboard.rs"),
            'pub async fn show() -> Page { inertia::render("Dashboard/Index", ()) }',
            None,
        ),
        (
            Path("apps/next/src/http/handlers/probe.rs"),
            'pub async fn show() -> &\'static str { "hard-coded response" }',
            "plain-string response",
        ),
        (
            Path("apps/next/src/http/handlers/probe.rs"),
            'pub async fn show() -> Page { Ok(json!({"message": "hard-coded"})) }',
            "inline response body",
        ),
        (
            Path("apps/next/src/routes/probe.rs"),
            "use crate::models::Contact;",
            "must not depend directly on models",
        ),
        (
            Path("apps/next/src/models/contact.rs"),
            "use crate::http::handlers::contacts;",
            "must not depend on HTTP handlers",
        ),
        (
            Path("apps/next/src/http/handlers/BadName.rs"),
            "pub async fn show() -> Page { todo!() }",
            "lower snake_case",
        ),
        (
            Path("apps/next/src/http/handlers/contacts.rs"),
            "pub async fn email_contact() -> Page { inertia::render(\"Contacts/Email\", ()) }",
            "must use a resource action",
        ),
        (
            Path("apps/next/src/http/handlers/contacts.rs"),
            "pub async fn show(path: Path<i64>) -> Page { inertia::render(\"Contacts/Show\", ()) }",
            "Axum Path extractor",
        ),
    )

    for path, source, expected in cases:
        violations = check_file(path, source)
        if expected is None and violations:
            raise AssertionError(f"unexpected violations for {path}: {violations}")
        if expected is not None and not any(expected in violation for violation in violations):
            raise AssertionError(f"expected `{expected}` for {path}, got {violations}")

    print(f"Convention-check self-tests passed ({len(cases)} cases).")


def main() -> int:
    if sys.argv[1:] == ["--self-test"]:
        run_self_tests()
        return 0
    if sys.argv[1:]:
        print("Usage: check-next-conventions.py [--self-test]", file=sys.stderr)
        return 2

    violations, file_count = check_application()
    if violations:
        print("Laravel Rust convention check failed:", file=sys.stderr)
        print("\n".join(f"- {violation}" for violation in violations), file=sys.stderr)
        return 1

    print(f"Laravel Rust convention check passed ({file_count} Rust source files).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())