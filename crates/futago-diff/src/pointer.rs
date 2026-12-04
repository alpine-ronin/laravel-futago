#[derive(Clone, Debug)]
pub(crate) struct PointerPattern {
    tokens: Vec<PatternToken>,
}

#[derive(Clone, Debug)]
enum PatternToken {
    Any,
    Recursive,
    Literal(String),
}

impl PointerPattern {
    pub(crate) fn parse(pointer: &str) -> Result<Self, String> {
        if pointer.is_empty() {
            return Ok(Self { tokens: Vec::new() });
        }
        if !pointer.starts_with('/') {
            return Err("a JSON pointer pattern must start with `/`".to_owned());
        }

        let tokens = pointer[1..]
            .split('/')
            .map(|token| match token {
                "*" => Ok(PatternToken::Any),
                "**" => Ok(PatternToken::Recursive),
                _ => decode_token(token).map(PatternToken::Literal),
            })
            .collect::<Result<_, _>>()?;

        Ok(Self { tokens })
    }

    pub(crate) fn matches(&self, path: &[String]) -> bool {
        matches_at(&self.tokens, path, 0, 0)
    }
}

fn decode_token(token: &str) -> Result<String, String> {
    let mut decoded = String::with_capacity(token.len());
    let mut chars = token.chars();
    while let Some(character) = chars.next() {
        if character != '~' {
            decoded.push(character);
            continue;
        }

        match chars.next() {
            Some('0') => decoded.push('~'),
            Some('1') => decoded.push('/'),
            Some(other) => return Err(format!("invalid escape `~{other}`")),
            None => return Err("incomplete escape `~`".to_owned()),
        }
    }
    Ok(decoded)
}

fn matches_at(
    tokens: &[PatternToken],
    path: &[String],
    token_index: usize,
    path_index: usize,
) -> bool {
    if token_index == tokens.len() {
        return path_index == path.len();
    }

    match &tokens[token_index] {
        PatternToken::Recursive => {
            matches_at(tokens, path, token_index + 1, path_index)
                || (path_index < path.len()
                    && matches_at(tokens, path, token_index, path_index + 1))
        }
        PatternToken::Any => {
            path_index < path.len() && matches_at(tokens, path, token_index + 1, path_index + 1)
        }
        PatternToken::Literal(expected) => {
            path.get(path_index) == Some(expected)
                && matches_at(tokens, path, token_index + 1, path_index + 1)
        }
    }
}

pub(crate) fn encode_token(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use super::PointerPattern;

    #[test]
    fn recursive_wildcard_matches_zero_or_more_segments() {
        let pattern = PointerPattern::parse("/props/**/updated_at").unwrap();
        assert!(pattern.matches(&segments(&["props", "updated_at"])));
        assert!(pattern.matches(&segments(&["props", "user", "profile", "updated_at"])));
        assert!(!pattern.matches(&segments(&["props", "updated_at", "nested"])));
    }

    #[test]
    fn escaped_pointer_tokens_match_literal_slash_and_tilde() {
        let pattern = PointerPattern::parse("/a~1b/~0key").unwrap();
        assert!(pattern.matches(&segments(&["a/b", "~key"])));
    }

    fn segments(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }
}
