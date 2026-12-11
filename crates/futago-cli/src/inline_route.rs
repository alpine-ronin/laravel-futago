//! Routes whose handler is written in the route file itself, which phpgraph links to no method: a closure,
//! `Route::get('/', function () { return view('welcome'); })`, or a framework route, `Route::view('/about', 'about')`.

use std::{fs, path::Path};

use futago_graph::GraphNode;

/// What handles a route declared without a controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InlineKind {
    /// A closure or arrow function passed as the handler.
    Closure,
    /// `Route::view()`: the framework renders the named view.
    View,
    /// `Route::redirect()` or `Route::permanentRedirect()`: the framework redirects.
    Redirect,
}

/// A route declaration read at the file and line phpgraph gives for the route node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InlineRoute {
    pub(crate) kind: InlineKind,
    /// `routes/web.php:7`, relative to the PHP application.
    pub(crate) location: String,
    /// The whole statement, from `Route::` to its `;`.
    pub(crate) source: String,
}

impl InlineRoute {
    /// Reads the declaration of a route node; `None` when it names a controller or cannot be read.
    pub(crate) fn read(app_root: &Path, route: &GraphNode) -> Option<Self> {
        let file = route.file.as_deref()?;
        let line = usize::try_from(route.line?).ok()?.checked_sub(1)?;
        let text = fs::read_to_string(app_root.join(file)).ok()?;
        let offset: usize = text.split_inclusive('\n').take(line).map(str::len).sum();
        let (kind, source) = parse(text.get(offset..)?)?;
        Some(Self {
            kind,
            location: format!("{file}:{}", line + 1),
            source,
        })
    }

    /// The handler as `assess` and `port` show it: `closure at routes/web.php:7`.
    pub(crate) fn label(&self) -> String {
        let kind = match self.kind {
            InlineKind::Closure => "closure",
            InlineKind::View => "Route::view",
            InlineKind::Redirect => "Route::redirect",
        };
        format!("{kind} at {}", self.location)
    }
}

/// Reads the first `Route::<verb>(...)` statement of `text`.
fn parse(text: &str) -> Option<(InlineKind, String)> {
    let start = text.find("Route::")?;
    let rest = &text[start..];
    let verb_end = "Route::".len()
        + rest["Route::".len()..]
            .find(|character: char| !character.is_ascii_alphanumeric() && character != '_')?;
    let verb = rest["Route::".len()..verb_end].to_ascii_lowercase();
    let open = verb_end + rest[verb_end..].find(|character: char| !character.is_whitespace())?;
    if rest.as_bytes().get(open) != Some(&b'(') {
        return None;
    }
    let close = matching_paren(rest, open)?;
    let end = statement_end(rest, close)?;
    let source = rest[..=end].to_owned();

    let kind = match verb.as_str() {
        "view" => InlineKind::View,
        "redirect" | "permanentredirect" => InlineKind::Redirect,
        _ => {
            let arguments = top_level_arguments(&rest[open + 1..close]);
            let handler = arguments.get(match verb.as_str() {
                "match" => 2,
                _ => 1,
            })?;
            let handler = handler.trim_start();
            let handler = handler
                .strip_prefix("static")
                .map_or(handler, str::trim_start);
            if !(starts_with_keyword(handler, "function") || starts_with_keyword(handler, "fn")) {
                return None;
            }
            InlineKind::Closure
        }
    };
    Some((kind, source))
}

fn starts_with_keyword(text: &str, keyword: &str) -> bool {
    text.strip_prefix(keyword).is_some_and(|rest| {
        rest.chars()
            .next()
            .is_some_and(|next| next == '(' || next == '&' || next.is_whitespace())
    })
}

/// Bytes of `text` with the state of a PHP string literal: `Some(quote)` inside one.
fn scan(text: &str, from: usize) -> impl Iterator<Item = (usize, u8, bool)> + '_ {
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    text.bytes()
        .enumerate()
        .skip(from)
        .map(move |(index, byte)| {
            let in_string = quote.is_some();
            match quote {
                Some(_) if escaped => escaped = false,
                Some(_) if byte == b'\\' => escaped = true,
                Some(open) if byte == open => quote = None,
                Some(_) => {}
                None if byte == b'\'' || byte == b'"' => quote = Some(byte),
                None => {}
            }
            (index, byte, in_string || quote.is_some())
        })
}

fn matching_paren(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, byte, in_string) in scan(text, open) {
        if in_string {
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

/// The `;` ending the statement after the call's closing parenthesis, past chained calls.
fn statement_end(text: &str, close: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (index, byte, in_string) in scan(text, close + 1) {
        if in_string {
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.checked_sub(1)?,
            b';' if depth == 0 => return Some(index),
            _ => {}
        }
    }
    None
}

fn top_level_arguments(arguments: &str) -> Vec<&str> {
    let mut depth = 0usize;
    let mut parts = Vec::new();
    let mut start = 0;
    for (index, byte, in_string) in scan(arguments, 0) {
        if in_string {
            continue;
        }
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                parts.push(&arguments[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&arguments[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, fs};

    use futago_graph::GraphNode;

    use super::{InlineKind, InlineRoute, parse};

    #[test]
    fn reads_a_closure_with_its_chained_calls() {
        let (kind, source) = parse(
            "Route::get('/dashboard', function () {\n    return view('dashboard');\n})->middleware(['auth', 'verified'])->name('dashboard');\n\nRoute::get('/x', fn () => 1);",
        )
        .expect("a closure route");

        assert_eq!(kind, InlineKind::Closure);
        assert_eq!(
            source,
            "Route::get('/dashboard', function () {\n    return view('dashboard');\n})->middleware(['auth', 'verified'])->name('dashboard');"
        );
        assert_eq!(
            parse("Route::match(['GET', 'POST'], '/a;b', static fn () => ')');")
                .map(|(kind, _)| kind),
            Some(InlineKind::Closure)
        );
    }

    #[test]
    fn reads_framework_routes_and_leaves_controllers_out() {
        assert_eq!(
            parse("Route::view('/about', 'about');").map(|(kind, _)| kind),
            Some(InlineKind::View)
        );
        assert_eq!(
            parse("Route::permanentRedirect('/here', '/there');").map(|(kind, _)| kind),
            Some(InlineKind::Redirect)
        );
        assert_eq!(
            parse("Route::get('/', [HomeController::class, 'index']);"),
            None
        );
        assert_eq!(parse("Route::get('/', 'HomeController@index');"), None);
        assert_eq!(parse("Route::get('/', function_name(...));"), None);
    }

    #[test]
    fn reads_the_declaration_at_the_route_node_line() {
        let root = std::env::temp_dir().join(format!("futago-inline-route-{}", std::process::id()));
        fs::create_dir_all(root.join("routes")).expect("routes directory");
        fs::write(
            root.join("routes/web.php"),
            "<?php\n\nRoute::get('/', function () {\n    return view('welcome');\n});\n",
        )
        .expect("route file");
        let node = |line| GraphNode {
            id: "route:routes/web.php#GET /".to_owned(),
            label: "GET /".to_owned(),
            kind: "route".to_owned(),
            file: Some("routes/web.php".to_owned()),
            line: Some(line),
            alias: None,
            extra: BTreeMap::new(),
        };

        let route = InlineRoute::read(&root, &node(3)).expect("closure route");
        assert_eq!(route.label(), "closure at routes/web.php:3");
        assert!(route.source.ends_with("return view('welcome');\n});"));
        assert_eq!(InlineRoute::read(&root, &node(99)), None);
        fs::remove_dir_all(root).expect("cleanup");
    }
}
