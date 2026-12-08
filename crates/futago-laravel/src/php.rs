//! PHP's `serialize()` format, as Laravel's `file` session and cache drivers store values.
//!
//! Strings are bytes, as in PHP. Objects are kept as their class and properties so a session
//! read and written back keeps values such as `Illuminate\Support\ViewErrorBag` intact.

/// An array key: PHP turns numeric string keys into integers.
#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    /// `i:<n>;`
    Int(i64),
    /// `s:<len>:"<bytes>";`
    Str(Vec<u8>),
}

impl From<&str> for Key {
    fn from(key: &str) -> Self {
        Self::Str(key.as_bytes().to_vec())
    }
}

/// A value PHP can `serialize()`, without references or custom `Serializable` payloads.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// `N;`
    Null,
    /// `b:0;` or `b:1;`
    Bool(bool),
    /// `i:<n>;`
    Int(i64),
    /// `d:<repr>;`, kept as written so it serializes back unchanged.
    Float(String),
    /// `s:<len>:"<bytes>";`
    Str(Vec<u8>),
    /// `a:<count>:{...}`, in insertion order.
    Array(Vec<(Key, Value)>),
    /// `O:<len>:"<class>":<count>:{...}`; protected and private property names keep their NUL markers.
    Object(Vec<u8>, Vec<(Key, Value)>),
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::Str(value.as_bytes().to_vec())
    }
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Self::Str(value.into_bytes())
    }
}

impl Value {
    /// The entries of an array, or `None` for any other value.
    #[must_use]
    pub fn as_array(&self) -> Option<&[(Key, Value)]> {
        match self {
            Self::Array(entries) => Some(entries),
            _ => None,
        }
    }

    /// The string, when it is valid UTF-8.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(bytes) => std::str::from_utf8(bytes).ok(),
            _ => None,
        }
    }

    /// The value at `key` of an array.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        lookup(self.as_array()?, key)
    }
}

/// The value stored at a string `key` among array entries.
#[must_use]
pub fn lookup<'a>(entries: &'a [(Key, Value)], key: &str) -> Option<&'a Value> {
    entries
        .iter()
        .find(|(entry, _)| *entry == Key::from(key))
        .map(|(_, value)| value)
}

/// The input is not a value this module reads.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unsupported or malformed PHP serialized value at byte {0}")]
pub struct ParseError(pub usize);

/// Parses one serialized value and rejects trailing bytes.
pub fn unserialize(input: &[u8]) -> Result<Value, ParseError> {
    let mut parser = Parser { input, at: 0 };
    let value = parser.value()?;
    if parser.at == input.len() {
        Ok(value)
    } else {
        Err(ParseError(parser.at))
    }
}

/// Serializes a value as PHP's `serialize()` writes it.
#[must_use]
pub fn serialize(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    write_value(&mut out, value);
    out
}

fn write_value(out: &mut Vec<u8>, value: &Value) {
    match value {
        Value::Null => out.extend_from_slice(b"N;"),
        Value::Bool(flag) => out.extend_from_slice(if *flag { b"b:1;" } else { b"b:0;" }),
        Value::Int(number) => out.extend_from_slice(format!("i:{number};").as_bytes()),
        Value::Float(repr) => out.extend_from_slice(format!("d:{repr};").as_bytes()),
        Value::Str(bytes) => write_str(out, bytes),
        Value::Array(entries) => {
            out.extend_from_slice(format!("a:{}:", entries.len()).as_bytes());
            write_entries(out, entries);
        }
        Value::Object(class, properties) => {
            out.extend_from_slice(format!("O:{}:\"", class.len()).as_bytes());
            out.extend_from_slice(class);
            out.extend_from_slice(format!("\":{}:", properties.len()).as_bytes());
            write_entries(out, properties);
        }
    }
}

fn write_str(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(format!("s:{}:\"", bytes.len()).as_bytes());
    out.extend_from_slice(bytes);
    out.extend_from_slice(b"\";");
}

fn write_entries(out: &mut Vec<u8>, entries: &[(Key, Value)]) {
    out.push(b'{');
    for (key, value) in entries {
        match key {
            Key::Int(number) => out.extend_from_slice(format!("i:{number};").as_bytes()),
            Key::Str(bytes) => write_str(out, bytes),
        }
        write_value(out, value);
    }
    out.push(b'}');
}

struct Parser<'a> {
    input: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn error(&self) -> ParseError {
        ParseError(self.at)
    }

    fn expect(&mut self, byte: u8) -> Result<(), ParseError> {
        if self.input.get(self.at) == Some(&byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(self.error())
        }
    }

    fn until(&mut self, end: u8) -> Result<&[u8], ParseError> {
        let start = self.at;
        let length = self.input[start..]
            .iter()
            .position(|byte| *byte == end)
            .ok_or_else(|| self.error())?;
        self.at = start + length + 1;
        Ok(&self.input[start..start + length])
    }

    fn integer(&mut self, end: u8) -> Result<i64, ParseError> {
        let at = self.at;
        std::str::from_utf8(self.until(end)?)
            .ok()
            .and_then(|digits| digits.parse().ok())
            .ok_or(ParseError(at))
    }

    fn length(&mut self, end: u8) -> Result<usize, ParseError> {
        let at = self.at;
        usize::try_from(self.integer(end)?).map_err(|_| ParseError(at))
    }

    fn bytes(&mut self) -> Result<Vec<u8>, ParseError> {
        let length = self.length(b':')?;
        self.expect(b'"')?;
        let end = self.at.checked_add(length).ok_or_else(|| self.error())?;
        let bytes = self.input.get(self.at..end).ok_or_else(|| self.error())?.to_vec();
        self.at = end;
        self.expect(b'"')?;
        Ok(bytes)
    }

    fn value(&mut self) -> Result<Value, ParseError> {
        let kind = *self.input.get(self.at).ok_or_else(|| self.error())?;
        self.at += 1;
        if kind == b'N' {
            self.expect(b';')?;
            return Ok(Value::Null);
        }
        self.expect(b':')?;
        match kind {
            b'b' => match self.integer(b';')? {
                0 => Ok(Value::Bool(false)),
                1 => Ok(Value::Bool(true)),
                _ => Err(self.error()),
            },
            b'i' => Ok(Value::Int(self.integer(b';')?)),
            b'd' => {
                let repr = self.until(b';')?;
                String::from_utf8(repr.to_vec())
                    .map(Value::Float)
                    .map_err(|_| self.error())
            }
            b's' => {
                let bytes = self.bytes()?;
                self.expect(b';')?;
                Ok(Value::Str(bytes))
            }
            b'a' => {
                let count = self.length(b':')?;
                Ok(Value::Array(self.entries(count)?))
            }
            b'O' => {
                let class = self.bytes()?;
                self.expect(b':')?;
                let count = self.length(b':')?;
                Ok(Value::Object(class, self.entries(count)?))
            }
            _ => Err(ParseError(self.at - 2)),
        }
    }

    fn entries(&mut self, count: usize) -> Result<Vec<(Key, Value)>, ParseError> {
        self.expect(b'{')?;
        let mut entries = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            let key = match self.value()? {
                Value::Int(number) => Key::Int(number),
                Value::Str(bytes) => Key::Str(bytes),
                _ => return Err(self.error()),
            };
            entries.push((key, self.value()?));
        }
        self.expect(b'}')?;
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::{Value, serialize, unserialize};

    /// A session Laravel 11 wrote after a failed login, NUL markers included.
    const SESSION: &[u8] = b"a:5:{s:6:\"_token\";s:40:\"Ikv9VL73AIyAgMgMZiDDKzSnt4CCQFzJiX0TPQVi\";s:9:\"_previous\";a:1:{s:3:\"url\";s:27:\"http://127.0.0.1:8000/login\";}s:6:\"_flash\";a:2:{s:3:\"old\";a:2:{i:0;s:10:\"_old_input\";i:1;s:6:\"errors\";}s:3:\"new\";a:0:{}}s:10:\"_old_input\";a:1:{s:5:\"email\";s:12:\"not-an-email\";}s:6:\"errors\";O:31:\"Illuminate\\Support\\ViewErrorBag\":1:{s:7:\"\0*\0bags\";a:1:{s:7:\"default\";O:29:\"Illuminate\\Support\\MessageBag\":2:{s:11:\"\0*\0messages\";a:1:{s:5:\"email\";a:1:{i:0;s:46:\"The email field must be a valid email address.\";}}s:9:\"\0*\0format\";s:8:\":message\";}}}}";

    #[test]
    fn reads_and_writes_a_laravel_session_unchanged() {
        let value = unserialize(SESSION).unwrap();
        assert_eq!(
            value.get("_previous").and_then(|previous| previous.get("url")),
            Some(&Value::from("http://127.0.0.1:8000/login"))
        );
        assert_eq!(serialize(&value), SESSION);
    }

    #[test]
    fn reads_scalars() {
        assert_eq!(unserialize(b"i:-4;").unwrap(), Value::Int(-4));
        assert_eq!(unserialize(b"b:1;").unwrap(), Value::Bool(true));
        assert_eq!(unserialize(b"N;").unwrap(), Value::Null);
        assert_eq!(serialize(&unserialize(b"d:0.5;").unwrap()), b"d:0.5;");
        assert_eq!(unserialize("s:2:\"é\";".as_bytes()).unwrap(), Value::from("é"));
    }

    #[test]
    fn rejects_references_truncation_and_trailing_bytes() {
        assert!(unserialize(b"a:1:{i:0;r:1;}").is_err());
        assert!(unserialize(b"s:5:\"abc\";").is_err());
        assert!(unserialize(b"i:1;i:2;").is_err());
        assert!(unserialize(b"a:2:{i:0;N;}").is_err());
    }
}
