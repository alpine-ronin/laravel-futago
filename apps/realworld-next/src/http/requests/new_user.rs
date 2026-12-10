use laravel::hash::MAX_PASSWORD_BYTES;
use laravel::prelude::*;
use laravel::validation::{Rule, Rules, ValidationError};
use serde_json::{Map, Number, Value};

use super::validation::ValidationErrors;
use crate::models::User;

/// `User::REGEX_USERNAME`, `/^[\pL\pM\pN._-]+$/u`.
pub(super) const USERNAME_PATTERN: &str = r"\A[\pL\pM\pN._-]+\z";

/// A character egulias' `EmailLexer` types as `INVALID`: a symbol or "other" character that its
/// token table doesn't name. `\0` and the ASCII whitespace it names are valid tokens.
const INVALID_EMAIL_CHARACTER: &str = r"[[\p{S}\p{C}]--[\x00\t\n\r\x20-\x7E\x{A1}\x{BF}]]";

/// `Arr::wrap($request->input('user'))` after the global `TrimStrings` and
/// `ConvertEmptyStringsToNull` middleware.
pub fn new_user_data(request: &Request) -> Map<String, Value> {
    wrapped_input(request, "user")
}

/// `Arr::wrap($request->input($key))` after the global `TrimStrings` and
/// `ConvertEmptyStringsToNull` middleware.
pub fn wrapped_input(request: &Request, key: &str) -> Map<String, Value> {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    let mut source = if content_type.contains("/json") || content_type.contains("+json") {
        match serde_json::from_slice(body) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        }
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        php_parse_str(body)
    } else {
        Map::new()
    };

    // `input()` is the body's input `+` the query string's, so the body's value wins.
    let input = source.remove(key).or_else(|| {
        let query = request.uri().query().unwrap_or_default();
        php_parse_str(query.as_bytes()).remove(key)
    });

    match input.map(clean_input) {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map,
        Some(Value::Array(items)) => items
            .into_iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item))
            .collect(),
        Some(scalar) => Map::from_iter([("0".to_owned(), scalar)]),
    }
}

/// `TrimStrings` then `ConvertEmptyStringsToNull` on every nested string. `TrimStrings` skips
/// only the top-level `password` keys, so `user.password` is trimmed too.
fn clean_input(value: Value) -> Value {
    match value {
        Value::String(string) => {
            let trimmed = string
                .trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}');
            match trimmed {
                "" => Value::Null,
                _ => Value::from(trimmed),
            }
        }
        Value::Array(items) => Value::Array(items.into_iter().map(clean_input).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, clean_input(value)))
                .collect(),
        ),
        other => other,
    }
}

/// PHP's `parse_str()` for a form body or query string: `user[email]=…` nests, `user[]=…`
/// appends and the last value of a key wins.
fn php_parse_str(input: &[u8]) -> Map<String, Value> {
    let mut parsed = Map::new();
    for (key, value) in form_urlencoded::parse(input) {
        let Some((name, path)) = php_variable_path(&key) else {
            continue;
        };
        let mut target = &mut parsed;
        let mut index = Some(name);
        for segment in path {
            let entry = php_array_entry(target, index);
            if !entry.is_object() {
                *entry = Value::Object(Map::new());
            }
            let Value::Object(next) = entry else {
                unreachable!("the entry was just made an array")
            };
            target = next;
            index = segment;
        }
        *php_array_entry(target, index) = Value::String(value.into_owned());
    }

    parsed
}

/// The variable name and its `[index]` path, where `None` is `[]`. A `[` without a matching `]`
/// ends the path; as the first one, it makes `_` part of the name.
fn php_variable_path(key: &str) -> Option<(String, Vec<Option<String>>)> {
    let key = key.trim_start_matches(' ');
    let (name, mut rest) = match key.find('[') {
        Some(open) if key[open..].contains(']') => (&key[..open], Some(&key[open..])),
        Some(open) => {
            let name = format!("{}_{}", php_name(&key[..open]), &key[open + 1..]);
            return (open > 0).then_some((name, Vec::new()));
        }
        None => (key, None),
    };
    if name.is_empty() {
        return None;
    }

    let mut path = Vec::new();
    while let Some(brackets) = rest.and_then(|rest| rest.strip_prefix('[')) {
        let Some(close) = brackets.find(']') else {
            break;
        };
        let index = &brackets[..close];
        path.push((!index.is_empty() && index != " ").then(|| index.to_owned()));
        rest = Some(&brackets[close + 1..]);
    }

    Some((php_name(name), path))
}

/// `register_variable` turns spaces and dots in a top-level name into underscores.
fn php_name(name: &str) -> String {
    name.replace([' ', '.'], "_")
}

/// `$array[$index]`, or `$array[]` for `None`, as an entry to write.
fn php_array_entry(array: &mut Map<String, Value>, index: Option<String>) -> &mut Value {
    let index = index.unwrap_or_else(|| {
        array
            .keys()
            .filter_map(|key| key.parse::<i64>().ok())
            .max()
            .map_or(0, |max| max + 1)
            .to_string()
    });

    array.entry(index).or_insert(Value::Null)
}

/// `NewUserRequest`'s validated input.
#[derive(Debug)]
pub struct NewUserRequest {
    pub username: String,
    pub email: String,
    pub password: String,
}

impl NewUserRequest {
    /// `NewUserRequest::rules()`, rule by rule as Laravel 9 runs them: every rule of a field runs
    /// unless `required` fails.
    pub async fn validate(
        data: &Map<String, Value>,
    ) -> laravel::Result<Result<Self, ValidationErrors>> {
        let mut errors = ValidationErrors::default();

        if let Some(username) = errors.required(data, "username") {
            if !username.is_string() {
                errors.add("username", "The username must be a string.");
            }
            let matches = match php_numeric_or_string(username) {
                Some(subject) => regex_matches(USERNAME_PATTERN, &subject).await?,
                None => false,
            };
            if !matches {
                errors.add("username", "The username format is invalid.");
            }
            if php_size(username) > 255 {
                errors.add(
                    "username",
                    "The username must not be greater than 255 characters.",
                );
            }
            if username_taken(username).await? {
                errors.add("username", "The username has already been taken.");
            }
        }

        if let Some(email) = errors.required(data, "email") {
            if !email.is_string() {
                errors.add("email", "The email must be a string.");
            }
            let valid = match email.as_str() {
                Some(email) => valid_email(email).await?,
                None => false,
            };
            if !valid {
                errors.add("email", "The email must be a valid email address.");
            }
            if php_size(email) > 255 {
                errors.add(
                    "email",
                    "The email must not be greater than 255 characters.",
                );
            }
            if email_taken(email).await? {
                errors.add("email", "The email has already been taken.");
            }
        }

        if let Some(password) = errors.required(data, "password") {
            if !password.is_string() {
                errors.add("password", "The password must be a string.");
            }
            if php_size(password) > 255 {
                errors.add(
                    "password",
                    "The password must not be greater than 255 characters.",
                );
            }
            // `Password::min(8)` runs its own `string|min:8` validator.
            if !password.is_string() {
                errors.add("password", "The password must be a string.");
            }
            if php_size(password) < 8 {
                errors.add("password", "The password must be at least 8 characters.");
            }
        }

        if !errors.is_empty() {
            return Ok(Err(errors));
        }

        let field = |name: &str| data[name].as_str().unwrap_or_default().to_owned();
        Ok(Ok(Self {
            username: field("username"),
            email: field("email"),
            password: field("password"),
        }))
    }
}

/// `validateRegex()` accepts a string or a number, which PHP converts to a string.
pub(super) fn php_numeric_or_string(value: &Value) -> Option<String> {
    match value {
        Value::String(string) => Some(string.clone()),
        Value::Number(number) => Some(php_number_string(number)),
        _ => None,
    }
}

/// `getSize()` without a numeric rule: an array's count, otherwise `mb_strlen()` of the value
/// as a string.
pub fn php_size(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(false) => 0,
        Value::Bool(true) => 1,
        Value::Number(number) => php_number_string(number).chars().count(),
        Value::String(string) => string.chars().count(),
        Value::Array(items) => items.len(),
        Value::Object(map) => map.len(),
    }
}

/// `json_decode()` keeps integers that fit in 64 bits and makes every other number a float.
fn php_number_string(number: &Number) -> String {
    match number.as_i64() {
        Some(integer) => integer.to_string(),
        None => php_float_string(number.as_f64().unwrap_or_default()),
    }
}

/// `(string) $float` with the default `precision` of 14 significant digits.
fn php_float_string(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.to_owned();
    }

    let scientific = format!("{value:.13e}");
    let (mantissa, exponent) = scientific
        .split_once('e')
        .expect("`{:e}` writes an exponent");
    let exponent: i32 = exponent.parse().expect("`{:e}` writes a decimal exponent");
    let sign = if value < 0.0 { "-" } else { "" };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_end_matches('0');

    if !(-4..14).contains(&exponent) {
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { "0" } else { rest };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{first}.{rest}E{exponent_sign}{}", exponent.abs());
    }
    if exponent < 0 {
        let zeros = "0".repeat(exponent.unsigned_abs() as usize - 1);
        return format!("{sign}0.{zeros}{digits}");
    }

    let integer_digits = exponent.unsigned_abs() as usize + 1;
    if digits.len() <= integer_digits {
        format!("{sign}{digits:0<integer_digits$}")
    } else {
        let (integer, fraction) = digits.split_at(integer_digits);
        format!("{sign}{integer}.{fraction}")
    }
}

/// The value `unique:users,…` compares the column with: the query builder binds the first
/// value of a flattened array, a boolean as an integer, and checks nothing for `null`.
pub(super) fn unique_binding(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::Bool(flag) => Some(u8::from(*flag).to_string()),
        Value::Number(number) => Some(php_number_string(number)),
        Value::String(string) => Some(string.clone()),
        Value::Array(_) | Value::Object(_) => match first_leaf(value) {
            Some(leaf) => unique_binding(leaf),
            // `head([])` is `false`.
            None => Some("0".to_owned()),
        },
    }
}

/// `head(Arr::flatten($value))`.
fn first_leaf(value: &Value) -> Option<&Value> {
    match value {
        Value::Array(items) => items.iter().find_map(first_leaf),
        Value::Object(map) => map.values().find_map(first_leaf),
        scalar => Some(scalar),
    }
}

async fn username_taken(value: &Value) -> laravel::Result<bool> {
    let Some(username) = unique_binding(value) else {
        return Ok(false);
    };

    Ok(User::query()
        .filter(User::username.eq(username))
        .first()
        .await?
        .is_some())
}

async fn email_taken(value: &Value) -> laravel::Result<bool> {
    let Some(email) = unique_binding(value) else {
        return Ok(false);
    };

    Ok(User::query()
        .filter(User::email.eq(email))
        .first()
        .await?
        .is_some())
}

/// Whether the Unicode-aware pattern matches, through the framework's `regex` rule.
pub(super) async fn regex_matches(pattern: &str, subject: &str) -> laravel::Result<bool> {
    let rule = Rule::regex(pattern).map_err(|error| laravel::Error::msg(error.to_string()))?;
    let input = Map::from_iter([("subject".to_owned(), Value::from(subject))]);

    match Rules::new().field("subject", [rule]).validate(&input).await {
        Ok(()) => Ok(true),
        Err(ValidationError::Invalid(_)) => Ok(false),
        Err(ValidationError::Failed(error)) => Err(error),
    }
}

/// Laravel's `email` rule: egulias/email-validator 3.2.1's `RFCValidation`, where warnings
/// don't fail an address.
pub async fn valid_email(email: &str) -> laravel::Result<bool> {
    Ok(!regex_matches(INVALID_EMAIL_CHARACTER, email).await? && rfc::is_valid(email))
}

/// bcrypt reads at most 72 bytes, which PHP's `Hash::make()` cuts silently. A cut inside a
/// character keeps the whole characters before it.
pub fn bcrypt_bytes(password: &str) -> &str {
    let mut end = password.len().min(MAX_PASSWORD_BYTES);
    while !password.is_char_boundary(end) {
        end -= 1;
    }

    &password[..end]
}

/// egulias/email-validator 3.2.1's `EmailParser`, run as `RFCValidation` runs it. Characters the
/// lexer types as `INVALID` outside ASCII are checked by [`INVALID_EMAIL_CHARACTER`].
mod rfc {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Kind {
        /// The lexer's null token, before the first token and after the last.
        Empty,
        Nul,
        HTab,
        Lf,
        Cr,
        Crlf,
        Space,
        DQuote,
        OpenParen,
        CloseParen,
        Comma,
        Hyphen,
        Dot,
        Slash,
        Colon,
        DoubleColon,
        Semicolon,
        LowerThan,
        GreaterThan,
        At,
        OpenBracket,
        Backslash,
        CloseBracket,
        Ipv6Tag,
        Invalid,
        /// The other characters the lexer names, such as `!`, `+` or `{`, none of which the
        /// parser checks for by name.
        Named,
        Generic,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Token<'a> {
        kind: Kind,
        value: &'a str,
    }

    const NULL_TOKEN: Token<'static> = Token {
        kind: Kind::Empty,
        value: "",
    };

    /// `EmailLexer::scan()`: letter runs with an optional `4` or `6`, single non-ASCII
    /// characters, digit runs, `\r\n`, `::`, then any single character.
    fn tokenize(input: &str) -> Vec<Token<'_>> {
        let bytes = input.as_bytes();
        let mut tokens = Vec::new();
        let mut start = 0;

        while let Some(character) = input[start..].chars().next() {
            let run = |from: usize, accept: fn(&u8) -> bool| {
                from + bytes[from..].iter().take_while(|byte| accept(byte)).count()
            };
            let end = if character.is_ascii_alphabetic() {
                let end = run(start, u8::is_ascii_alphabetic);
                end + usize::from(matches!(bytes.get(end), Some(b'4' | b'6')))
            } else if character.is_ascii_digit() {
                run(start, u8::is_ascii_digit)
            } else if input[start..].starts_with("\r\n") || input[start..].starts_with("::") {
                start + 2
            } else {
                start + character.len_utf8()
            };

            let value = &input[start..end];
            tokens.push(Token {
                kind: kind(value),
                value,
            });
            start = end;
        }

        tokens
    }

    fn kind(value: &str) -> Kind {
        match value {
            "IPv6" => Kind::Ipv6Tag,
            "\r\n" => Kind::Crlf,
            "::" => Kind::DoubleColon,
            " " => Kind::Space,
            "\t" => Kind::HTab,
            "\r" => Kind::Cr,
            "\n" => Kind::Lf,
            "\0" => Kind::Nul,
            "\"" => Kind::DQuote,
            "(" => Kind::OpenParen,
            ")" => Kind::CloseParen,
            "," => Kind::Comma,
            "-" => Kind::Hyphen,
            "." => Kind::Dot,
            "/" => Kind::Slash,
            ":" => Kind::Colon,
            ";" => Kind::Semicolon,
            "<" => Kind::LowerThan,
            ">" => Kind::GreaterThan,
            "@" => Kind::At,
            "[" => Kind::OpenBracket,
            "\\" => Kind::Backslash,
            "]" => Kind::CloseBracket,
            "{" | "}" | "'" | "`" | "*" | "!" | "&" | "^" | "$" | "%" | "~" | "|" | "_" | "="
            | "+" | "?" | "#" | "\u{A1}" | "\u{BF}" => Kind::Named,
            _ if value.starts_with(|c: char| c.is_ascii_control()) => Kind::Invalid,
            _ => Kind::Generic,
        }
    }

    /// `EmailLexer` over Doctrine's `AbstractLexer`, with the recording `DomainPart` reads.
    struct Lexer<'a> {
        tokens: Vec<Token<'a>>,
        position: usize,
        token: Token<'a>,
        lookahead: Option<Token<'a>>,
        previous: Token<'a>,
        recording: bool,
        recorded: String,
    }

    impl<'a> Lexer<'a> {
        fn new(input: &'a str) -> Self {
            Self {
                tokens: tokenize(input),
                position: 0,
                token: NULL_TOKEN,
                lookahead: None,
                previous: NULL_TOKEN,
                recording: false,
                recorded: String::new(),
            }
        }

        fn move_next(&mut self) -> bool {
            if self.recording && self.previous == NULL_TOKEN {
                self.recorded.push_str(self.token.value);
            }
            self.previous = self.token;
            self.token = self.lookahead.unwrap_or(NULL_TOKEN);
            self.lookahead = self.tokens.get(self.position).copied();
            if self.lookahead.is_some() {
                self.position += 1;
            }
            if self.recording {
                self.recorded.push_str(self.token.value);
            }

            self.lookahead.is_some()
        }

        fn is_next(&self, kind: Kind) -> bool {
            self.lookahead.is_some_and(|token| token.kind == kind)
        }

        fn is_next_any(&self, kinds: &[Kind]) -> bool {
            self.lookahead
                .is_some_and(|token| kinds.contains(&token.kind))
        }

        /// `find()`: whether a token of the kind is ahead, from the lookahead on.
        fn find(&self, kind: Kind) -> bool {
            let Some(lookahead) = self.lookahead else {
                return false;
            };

            lookahead.kind == kind
                || self.tokens[self.position..]
                    .iter()
                    .any(|token| token.kind == kind)
        }

        /// `PartParser::escaped()`.
        fn escaped(&self) -> bool {
            self.previous.kind == Kind::Backslash && self.token.kind != Kind::Generic
        }
    }

    pub(super) fn is_valid(email: &str) -> bool {
        let mut lexer = Lexer::new(email);
        if lexer.tokens.iter().any(|token| token.kind == Kind::Invalid) {
            return false;
        }

        lexer.move_next();
        lexer.move_next();
        if lexer.token.kind == Kind::At {
            return false;
        }

        local_part(&mut lexer) && domain_part(&mut lexer)
    }

    fn local_part(lexer: &mut Lexer<'_>) -> bool {
        while !matches!(lexer.token.kind, Kind::At | Kind::Empty) {
            if lexer.token.kind == Kind::Dot && lexer.previous.kind == Kind::Empty {
                return false;
            }
            if lexer.token.kind == Kind::DQuote && !double_quote(lexer) {
                return false;
            }
            if matches!(lexer.token.kind, Kind::OpenParen | Kind::CloseParen)
                && !comment(lexer, false)
            {
                return false;
            }
            if lexer.token.kind == Kind::Dot
                && (lexer.is_next(Kind::Dot) || lexer.is_next(Kind::At))
            {
                return false;
            }
            if lexer.token.kind == Kind::Backslash && lexer.is_next(Kind::Generic) {
                return false;
            }
            if matches!(
                lexer.token.kind,
                Kind::Comma
                    | Kind::CloseBracket
                    | Kind::OpenBracket
                    | Kind::GreaterThan
                    | Kind::LowerThan
                    | Kind::Colon
                    | Kind::Semicolon
                    | Kind::Invalid
            ) {
                return false;
            }
            if !folding_white_space(lexer) {
                return false;
            }
            lexer.move_next();
        }

        true
    }

    fn folding_white_space(lexer: &Lexer<'_>) -> bool {
        let kind = lexer.token.kind;
        if lexer.escaped()
            || !matches!(
                kind,
                Kind::Space | Kind::HTab | Kind::Cr | Kind::Lf | Kind::Crlf
            )
        {
            return true;
        }

        !(kind == Kind::Crlf && !lexer.is_next_any(&[Kind::Space, Kind::HTab])
            || kind == Kind::Cr
            || lexer.is_next(Kind::Generic) && lexer.previous.kind != Kind::At
            || matches!(kind, Kind::Lf | Kind::Nul))
    }

    fn check_double_quote(lexer: &Lexer<'_>) -> bool {
        !(lexer.is_next(Kind::Generic) && lexer.previous.kind == Kind::Generic)
            && lexer.find(Kind::DQuote)
    }

    fn double_quote(lexer: &mut Lexer<'_>) -> bool {
        if !check_double_quote(lexer) {
            return false;
        }

        lexer.move_next();
        while !matches!(lexer.token.kind, Kind::DQuote | Kind::Empty) {
            if lexer.token.kind == Kind::Backslash && lexer.is_next(Kind::DQuote) {
                lexer.move_next();
            }
            lexer.move_next();
            if !lexer.escaped()
                && matches!(
                    lexer.token.kind,
                    Kind::Nul | Kind::HTab | Kind::Cr | Kind::Lf
                )
            {
                return false;
            }
        }

        let previous = lexer.previous;
        if previous.kind == Kind::Backslash && !check_double_quote(lexer) {
            return false;
        }

        lexer.is_next(Kind::At) || previous.kind == Kind::Backslash
    }

    /// `Comment` with the `LocalComment` or `DomainComment` strategy.
    fn comment(lexer: &mut Lexer<'_>, in_domain: bool) -> bool {
        let mut opened = 0_i32;
        if lexer.token.kind == Kind::OpenParen {
            opened += 1;
            if !lexer.find(Kind::CloseParen) {
                return false;
            }
        }
        if lexer.token.kind == Kind::CloseParen {
            return false;
        }

        let mut more_tokens = true;
        while more_tokens
            && if in_domain {
                !(opened == 0 && lexer.is_next(Kind::Dot))
            } else {
                !lexer.is_next(Kind::At)
            }
        {
            if lexer.is_next(Kind::OpenParen) {
                opened += 1;
            }
            if lexer.is_next(Kind::CloseParen) {
                opened -= 1;
            }
            more_tokens = lexer.move_next();
        }

        opened == 0 && lexer.is_next(if in_domain { Kind::Dot } else { Kind::At })
    }

    fn domain_part(lexer: &mut Lexer<'_>) -> bool {
        lexer.recorded.clear();
        lexer.recording = true;
        lexer.move_next();

        let kind = lexer.token.kind;
        if matches!(kind, Kind::Dot | Kind::Hyphen | Kind::Empty | Kind::At)
            || kind == Kind::Space && !lexer.is_next(Kind::Generic)
        {
            return false;
        }
        if !domain_labels(lexer) {
            return false;
        }
        if matches!(lexer.previous.kind, Kind::Dot | Kind::Hyphen)
            || lexer.token.kind == Kind::Space
        {
            return false;
        }
        lexer.recording = false;

        lexer.recorded.len() <= 253
    }

    /// `DomainPart::doParseDomainPart()`.
    fn domain_labels(lexer: &mut Lexer<'_>) -> bool {
        let mut has_comments = false;
        let mut label = String::new();

        loop {
            let previous = lexer.previous;
            if matches!(lexer.token.kind, Kind::Backslash | Kind::Slash) {
                return false;
            }
            if matches!(lexer.token.kind, Kind::OpenParen | Kind::CloseParen) {
                has_comments = true;
                if !comment(lexer, true) {
                    return false;
                }
            }
            if lexer.token.kind == Kind::Dot && lexer.is_next(Kind::Dot) {
                return false;
            }
            if lexer.token.kind == Kind::OpenBracket {
                return domain_literal(lexer);
            }
            if !check_label(lexer, &mut label, false) || !folding_white_space(lexer) {
                return false;
            }

            let kind = lexer.token.kind;
            if kind == Kind::OpenBracket && previous.kind != Kind::At
                || kind == Kind::Hyphen && lexer.is_next(Kind::Dot)
                || kind == Kind::Backslash && lexer.is_next(Kind::Generic)
            {
                return false;
            }
            let allowed = matches!(kind, Kind::Generic | Kind::Hyphen | Kind::Dot)
                || has_comments && matches!(kind, Kind::OpenParen | Kind::CloseParen);
            if !allowed {
                return false;
            }

            lexer.move_next();
            if lexer.token.kind == Kind::Empty {
                break;
            }
        }

        check_label(lexer, &mut label, true)
    }

    /// `checkLabelLength()`: a label starts at its dot, so it carries the dot when measured.
    fn check_label(lexer: &Lexer<'_>, label: &mut String, end_of_domain: bool) -> bool {
        if lexer.token.kind == Kind::Dot || end_of_domain {
            if label_too_long(label) {
                return false;
            }
            label.clear();
        }
        label.push_str(lexer.token.value);

        true
    }

    /// `strlen($label) > 63`, or for a non-ASCII label, ICU's `IDNA_ERROR_LABEL_TOO_LONG`:
    /// some label of its ASCII form, `xn--` and Punycode, is longer than 63 bytes. Lowercasing
    /// stands in for UTS #46 mapping.
    fn label_too_long(label: &str) -> bool {
        if label.is_ascii() {
            return label.len() > 63;
        }

        label.to_lowercase().split('.').any(|part| {
            let length = if part.is_ascii() {
                part.len()
            } else {
                4 + punycode_length(part)
            };
            length > 63
        })
    }

    /// The length of RFC 3492's Punycode encoding of `input`.
    fn punycode_length(input: &str) -> usize {
        const BASE: u64 = 36;
        const T_MIN: u64 = 1;
        const T_MAX: u64 = 26;

        let adapt = |delta: u64, points: u64, first: bool| {
            let mut delta = if first { delta / 700 } else { delta / 2 };
            delta += delta / points;
            let mut k = 0;
            while delta > (BASE - T_MIN) * T_MAX / 2 {
                delta /= BASE - T_MIN;
                k += BASE;
            }
            k + (BASE - T_MIN + 1) * delta / (delta + 38)
        };

        let code_points: Vec<u64> = input.chars().map(|c| u64::from(u32::from(c))).collect();
        let basic = code_points.iter().filter(|&&c| c < 128).count() as u64;
        let mut length = basic as usize + usize::from(basic > 0);
        let (mut n, mut delta, mut bias, mut handled) = (128_u64, 0_u64, 72_u64, basic);

        while (handled as usize) < code_points.len() {
            let next = code_points
                .iter()
                .copied()
                .filter(|&c| c >= n)
                .min()
                .expect("an unhandled code point remains");
            delta += (next - n) * (handled + 1);
            n = next;
            for &c in &code_points {
                if c < n {
                    delta += 1;
                }
                if c == n {
                    let (mut q, mut k) = (delta, BASE);
                    loop {
                        let t = if k <= bias {
                            T_MIN
                        } else if k >= bias + T_MAX {
                            T_MAX
                        } else {
                            k - bias
                        };
                        if q < t {
                            break;
                        }
                        length += 1;
                        q = (q - t) / (BASE - t);
                        k += BASE;
                    }
                    length += 1;
                    bias = adapt(delta, handled + 1, handled == basic);
                    delta = 0;
                    handled += 1;
                }
            }
            delta += 1;
            n += 1;
        }

        length
    }

    /// `DomainLiteral::parse()`, after `find()` saw a closing bracket. Its other findings are
    /// warnings.
    fn domain_literal(lexer: &mut Lexer<'_>) -> bool {
        if !lexer.find(Kind::CloseBracket) {
            return false;
        }

        loop {
            if lexer.token.kind == Kind::Nul
                || lexer.is_next(Kind::OpenBracket)
                || lexer.is_next(Kind::Cr)
                || lexer.token.kind == Kind::Backslash
            {
                return false;
            }
            if lexer.token.kind == Kind::CloseBracket || !lexer.move_next() {
                return true;
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn accepts_what_rfc_validation_accepts() {
            for email in [
                "user@example.com",
                "first.last+tag@sub.example.co.uk",
                "user@localhost",
                "\"quoted string\"@example.com",
                "user(comment)@example.com",
                "user@[127.0.0.1]",
                "user@[IPv6:2001:db8::1]",
                "üser@exämple.com",
                "a::b@example.com",
                "o'hara@example.com",
                &format!("user@{}.com", "a".repeat(63)),
            ] {
                assert!(is_valid(email), "{email}");
            }
        }

        #[test]
        fn refuses_what_rfc_validation_refuses() {
            for email in [
                "not an email",
                "plainaddress",
                "@example.com",
                "user@",
                ".user@example.com",
                "user.@example.com",
                "us..er@example.com",
                "user@example..com",
                "user@.example.com",
                "user@-example.com",
                "user@example.com-",
                "user@example-.com",
                "user@exam_ple.com",
                "user@example.com.",
                "us,er@example.com",
                "us[er@example.com",
                "user@@example.com",
                "user@exa\\mple.com",
                "user@exa/mple.com",
                "\"unclosed@example.com",
                "user)@example.com",
                "us\u{1}er@example.com",
                "user@example\r.com",
                &format!("user@example.{}", "a".repeat(63)),
                &format!("user@{}.com", "a".repeat(250)),
            ] {
                assert!(!is_valid(email), "{email}");
            }
        }

        #[test]
        fn punycode_length_matches_the_rfc_sample() {
            // RFC 3492 7.1 (A): Arabic (Egyptian), "egbpdaj6bu4bxfgehfvwxn".
            let arabic = "\u{644}\u{64A}\u{647}\u{645}\u{627}\u{628}\u{62A}\u{643}\u{644}\u{645}\
                          \u{648}\u{634}\u{639}\u{631}\u{628}\u{64A}\u{61F}";
            assert_eq!(punycode_length(arabic), "egbpdaj6bu4bxfgehfvwxn".len());
            assert_eq!(punycode_length("bücher"), "bcher-kva".len());
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn floats_convert_like_php_strings() {
        for (value, expected) in [
            (1.5, "1.5"),
            (1.0, "1"),
            (-0.0, "-0"),
            (0.1 + 0.2, "0.3"),
            (0.0001, "0.0001"),
            (0.00001, "1.0E-5"),
            (99_999_999_999_999.0, "99999999999999"),
            (1e14, "1.0E+14"),
            (1.5e20, "1.5E+20"),
            (123_456_789.123_456_78, "123456789.12346"),
        ] {
            assert_eq!(php_float_string(value), expected, "{value}");
        }
    }

    #[test]
    fn input_is_trimmed_and_empty_strings_become_null() {
        let cleaned = clean_input(json!({
            "username": " \u{A0}name\u{FEFF}\n",
            "email": "   ",
            "password": [" secret ", "\u{85}"],
        }));

        assert_eq!(
            cleaned,
            json!({ "username": "name", "email": null, "password": ["secret", "\u{85}"] })
        );
    }

    #[test]
    fn form_keys_nest_like_parse_str() {
        let parsed = php_parse_str(
            b"user[username]=a+b&user[email]=x%40y.z&user[tags][]=1&user[tags][]=2&user[bad=1&other=3",
        );

        assert_eq!(
            Value::Object(parsed),
            json!({
                "user": { "username": "a b", "email": "x@y.z", "tags": { "0": "1", "1": "2" } },
                "user_bad": "1",
                "other": "3",
            })
        );
    }

    #[test]
    fn unique_binds_the_first_flattened_value() {
        assert_eq!(unique_binding(&json!("name")).as_deref(), Some("name"));
        assert_eq!(unique_binding(&json!(123)).as_deref(), Some("123"));
        assert_eq!(unique_binding(&json!(true)).as_deref(), Some("1"));
        assert_eq!(
            unique_binding(&json!([[], ["a"], "b"])).as_deref(),
            Some("a")
        );
        assert_eq!(unique_binding(&json!([[]])).as_deref(), Some("0"));
        assert_eq!(unique_binding(&json!([null])), None);
    }

    #[test]
    fn bcrypt_input_stops_at_72_bytes_on_a_character_boundary() {
        assert_eq!(bcrypt_bytes(&"a".repeat(80)).len(), 72);
        assert_eq!(bcrypt_bytes(&format!("{}é", "a".repeat(71))).len(), 71);
    }
}
