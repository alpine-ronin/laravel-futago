#!/usr/bin/env python3
"""Check the Laravel Rust application's source conventions."""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_SOURCE = Path("apps/next/src")
SNAKE_CASE = re.compile(r"^[a-z][a-z0-9]*(?:_[a-z0-9]+)*$")
HANDLER_ACTIONS = {"index", "show", "create", "store", "edit", "update", "destroy", "restore"}
COMMENTS = re.compile(r"/\*.*?\*/|//[^\n]*", re.DOTALL)
PUBLIC_ASYNC_FN = re.compile(r"\bpub(?:\([^)]*\))?\s+async\s+fn\s+([A-Za-z0-9_]+)")
IDENTIFIER = re.compile(r"\b[A-Za-z_][A-Za-z0-9_]*\b")

HANDLER_RESPONSE_RULES = (
    (
        "plain-string response",
        # Checked on a wired handler's own text: a helper may return a string that is not the response.
        re.compile(
            r"\bpub(?:\([^)]*\))?\s+async\s+fn\s+[A-Za-z0-9_]+[^{;]*?"
            r"->\s*(?:(?:laravel::)?Result\s*<\s*)?"
            r"(?:&\s*(?:'static\s+)?str|(?:std::string::)?String)"
            r"(?:\s*,[^>]*)?\s*>?\s*(?=\{|;)"
        ),
        "Return a typed Inertia page, redirect, or response DTO instead of a raw string; "
        "for a body PHP sends as it is, `futago_laravel::php_response::{PhpJson, PhpText}`.",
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
        "Build response data with a typed page, redirect, or DTO; do not inline a response body; "
        "for a body PHP sends as it is, `futago_laravel::php_response::{PhpJson, PhpText}`.",
    ),
)

FORBIDDEN_HANDLER_APIS = (
    ("Axum Path extractor", re.compile(r"\bPath\s*<")),
    ("Eloquent-style Model::create", re.compile(r"\b[A-Z][A-Za-z0-9_]*::create\s*\(")),
    ("Laravel Rust where-chain", re.compile(r"\.\s*where\s*\(")),
    ("raw SQLx query", re.compile(r"\bsqlx::query(?:_as)?\s*!?\s*\(")),
    ("unfinished implementation", re.compile(r"\b(?:todo|unimplemented)!\s*\(")),
)


def item_end(code: str, start: int) -> int:
    """End of the item starting at `start`: its matching `}` or a `;` before any `{`."""
    depth = 0
    index = start
    while index < len(code):
        character = code[index]
        if character == '"' or (character == "r" and re.match(r'r#*"', code[index:])):
            raw = re.match(r'r(#*)"', code[index:])
            if raw:
                closing = '"' + raw.group(1)
                found = code.find(closing, index + len(raw.group(0)))
                index = len(code) if found < 0 else found + len(closing)
                continue
            index += 1
            while index < len(code) and code[index] != '"':
                index += 2 if code[index] == "\\" else 1
        elif character == "'" and re.match(r"'(?:\\.|[^\\'])'", code[index:]):
            index += len(re.match(r"'(?:\\.|[^\\'])'", code[index:]).group(0))
            continue
        elif character == "{":
            depth += 1
        elif character == "}":
            depth -= 1
            if depth == 0:
                return index + 1
        elif character == ";" and depth == 0:
            return index + 1
        index += 1
    return len(code)


def handler_functions(code: str, wired: frozenset[str] | None) -> list[tuple[str, str]]:
    """The public async functions the routes wire, with their text; all of them without routes."""
    return [
        (match.group(1), code[match.start() : item_end(code, match.start())])
        for match in PUBLIC_ASYNC_FN.finditer(code)
        if wired is None or match.group(1) in wired
    ]


def wired_names(files: list[tuple[Path, str]]) -> frozenset[str]:
    """Every identifier the route modules use: a handler function is wired when it is among them."""
    return frozenset(
        name
        for path, source in files
        if "routes" in path.parts
        for name in IDENTIFIER.findall(COMMENTS.sub("", source))
    )


def check_file(
    relative_path: Path,
    source: str,
    extra_actions: frozenset[str] = frozenset(),
    wired: frozenset[str] | None = None,
) -> list[str]:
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

        # A public async helper the routes do not wire is not a handler: only wired ones are checked.
        handlers = handler_functions(code, wired)
        for action, _ in handlers:
            if not SNAKE_CASE.fullmatch(action):
                report(f"Public handler function `{action}` must use lower snake_case.")
            elif action not in HANDLER_ACTIONS | extra_actions:
                report(
                    f"Public handler function `{action}` must use a resource action "
                    f"({', '.join(sorted(HANDLER_ACTIONS | extra_actions))}); a route with no "
                    "controller action takes its HTTP method's action (GET show, POST store, "
                    "PUT/PATCH update, DELETE destroy). A helper the routes do not use may keep its name."
                )

        for name, pattern, message in HANDLER_RESPONSE_RULES:
            if any(pattern.search(text) for _, text in handlers):
                report(f"{name}: {message}")

        for name, pattern in FORBIDDEN_HANDLER_APIS:
            if pattern.search(code):
                report(f"Forbidden Laravel Rust API `{name}`; use the documented Laravel Rust pattern.")

    return violations


def check_application(source: Path, extra_actions: frozenset[str]) -> tuple[list[str], int]:
    source_root = (ROOT / source).resolve()
    if not source_root.is_relative_to(ROOT) or not source_root.is_dir():
        return [f"Laravel Rust source directory not found in the repository: {source}"], 0

    files = [
        (path.relative_to(ROOT), path.read_text(encoding="utf-8"))
        for path in sorted(source_root.rglob("*.rs"))
    ]
    wired = wired_names(files)
    violations = [
        violation
        for path, source in files
        for violation in check_file(path, source, extra_actions, wired)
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
            "pub async fn store(\n    request: Request,\n) -> laravel::Result<String> {\n    Ok(user.token.clone())\n}",
            "plain-string response",
        ),
        (
            Path("apps/next/src/http/handlers/session.rs"),
            "async fn remember(user: &mut User) -> laravel::Result<String> {\n    Ok(user.token.clone())\n}",
            None,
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

    feed = "pub async fn feed() -> ArticleList { articles::feed().await }"
    if not any("must use a resource action" in v for v in check_file(Path("apps/x/src/http/handlers/articles.rs"), feed)):
        raise AssertionError("`feed` must be refused without --allow-action")
    if check_file(Path("apps/x/src/http/handlers/articles.rs"), feed, frozenset({"feed"})):
        raise AssertionError("`feed` must be accepted with --allow-action feed")

    handlers = Path("apps/x/src/http/handlers/embed_options.rs")
    helper = (
        "pub async fn ensure_embeds_enabled() -> laravel::Result<()> { Ok(()) }\n"
        "pub fn cache_key(joined: &str) -> String { joined.to_owned() }\n"
        "fn session_key(value: bool) -> laravel::Result<String> { if value { Ok(\"1\".to_owned()) } else { Ok(String::new()) } }\n"
        "pub async fn store() -> Response { PhpText(StatusCode::OK, session_key(true)?).into_response() }"
    )
    wired = wired_names([(Path("apps/x/src/routes/api.rs"), "route.post(\"/embed-options\", embed_options::store)")])
    if violations := check_file(handlers, helper, frozenset(), wired):
        raise AssertionError(f"unwired helpers and a PhpText body must pass, got {violations}")
    if not any("must use a resource action" in v for v in check_file(handlers, helper)):
        raise AssertionError("without routes every public async fn is a handler")
    inline = 'pub async fn store() -> Response { let body = "{ \\"}"; Ok(json!({"auth": body})) }'
    if not any("inline response body" in v for v in check_file(handlers, inline, frozenset(), wired)):
        raise AssertionError("a wired handler's inline body must be refused")

    for path, source, expected in cases:
        violations = check_file(path, source)
        if expected is None and violations:
            raise AssertionError(f"unexpected violations for {path}: {violations}")
        if expected is not None and not any(expected in violation for violation in violations):
            raise AssertionError(f"expected `{expected}` for {path}, got {violations}")

    print(f"Convention-check self-tests passed ({len(cases) + 5} cases).")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", help="run the checker's own tests")
    parser.add_argument(
        "--source",
        type=Path,
        default=DEFAULT_SOURCE,
        help="Laravel Rust source directory, relative to the repository (default: apps/next/src)",
    )
    parser.add_argument(
        "--allow-action",
        action="append",
        default=[],
        metavar="NAME",
        help="handler name allowed besides the resource actions (repeatable)",
    )
    arguments = parser.parse_args()
    if arguments.self_test:
        run_self_tests()
        return 0

    violations, file_count = check_application(arguments.source, frozenset(arguments.allow_action))
    if violations:
        print("Laravel Rust convention check failed:", file=sys.stderr)
        print("\n".join(f"- {violation}" for violation in violations), file=sys.stderr)
        return 1

    print(f"Laravel Rust convention check passed ({file_count} Rust source files).")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())