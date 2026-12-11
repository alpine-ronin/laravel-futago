//! A FormRequest's input and the validation rules laravel-rust doesn't answer like Laravel 9.

use laravel::prelude::*;
use laravel::validation::{Rule, Rules, ValidationError};
use serde_json::{Map, Value};

/// `Arr::wrap($request->input($key))` after the global `TrimStrings` and
/// `ConvertEmptyStringsToNull` middleware.
pub fn wrapped_input(request: &Request, key: &str) -> Map<String, Value> {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request.content().map(|bytes| bytes.as_ref()).unwrap_or_default();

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
            let trimmed = string.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}');
            match trimmed {
                "" => Value::Null,
                _ => Value::from(trimmed),
            }
        }
        Value::Array(items) => Value::Array(items.into_iter().map(clean_input).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(key, value)| (key, clean_input(value))).collect()),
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

/// Whether the Unicode-aware pattern matches, through the framework's `regex` rule.
pub async fn regex_matches(pattern: &str, subject: &str) -> laravel::Result<bool> {
    let rule = Rule::regex(pattern).map_err(|error| laravel::Error::msg(error.to_string()))?;
    let input = Map::from_iter([("subject".to_owned(), Value::from(subject))]);

    match Rules::new().field("subject", [rule]).validate(&input).await {
        Ok(()) => Ok(true),
        Err(ValidationError::Invalid(_)) => Ok(false),
        Err(ValidationError::Failed(error)) => Err(error),
    }
}

/// Laravel's `url` rule.
pub async fn valid_url(value: &str) -> laravel::Result<bool> {
    regex_matches(URL_PATTERN, value).await
}

/// Laravel 9's `validateUrl()` pattern, derived from Symfony's `UrlValidator` 5.0.7, with its
/// `~^…$~ixu` flags.
const URL_PATTERN: &str = r#"(?ix)\A
    (aaa|aaas|about|acap|acct|acd|acr|adiumxtra|adt|afp|afs|aim|amss|android|appdata|apt|ark|attachment|aw|barion|beshare|bitcoin|bitcoincash|blob|bolo|browserext|calculator|callto|cap|cast|casts|chrome|chrome-extension|cid|coap|coap\+tcp|coap\+ws|coaps|coaps\+tcp|coaps\+ws|com-eventbrite-attendee|content|conti|crid|cvs|dab|data|dav|diaspora|dict|did|dis|dlna-playcontainer|dlna-playsingle|dns|dntp|dpp|drm|drop|dtn|dvb|ed2k|elsi|example|facetime|fax|feed|feedready|file|filesystem|finger|first-run-pen-experience|fish|fm|ftp|fuchsia-pkg|geo|gg|git|gizmoproject|go|gopher|graph|gtalk|h323|ham|hcap|hcp|http|https|hxxp|hxxps|hydrazone|iax|icap|icon|im|imap|info|iotdisco|ipn|ipp|ipps|irc|irc6|ircs|iris|iris\.beep|iris\.lwz|iris\.xpc|iris\.xpcs|isostore|itms|jabber|jar|jms|keyparc|lastfm|ldap|ldaps|leaptofrogans|lorawan|lvlt|magnet|mailserver|mailto|maps|market|message|mid|mms|modem|mongodb|moz|ms-access|ms-browser-extension|ms-calculator|ms-drive-to|ms-enrollment|ms-excel|ms-eyecontrolspeech|ms-gamebarservices|ms-gamingoverlay|ms-getoffice|ms-help|ms-infopath|ms-inputapp|ms-lockscreencomponent-config|ms-media-stream-id|ms-mixedrealitycapture|ms-mobileplans|ms-officeapp|ms-people|ms-project|ms-powerpoint|ms-publisher|ms-restoretabcompanion|ms-screenclip|ms-screensketch|ms-search|ms-search-repair|ms-secondary-screen-controller|ms-secondary-screen-setup|ms-settings|ms-settings-airplanemode|ms-settings-bluetooth|ms-settings-camera|ms-settings-cellular|ms-settings-cloudstorage|ms-settings-connectabledevices|ms-settings-displays-topology|ms-settings-emailandaccounts|ms-settings-language|ms-settings-location|ms-settings-lock|ms-settings-nfctransactions|ms-settings-notifications|ms-settings-power|ms-settings-privacy|ms-settings-proximity|ms-settings-screenrotation|ms-settings-wifi|ms-settings-workplace|ms-spd|ms-sttoverlay|ms-transit-to|ms-useractivityset|ms-virtualtouchpad|ms-visio|ms-walk-to|ms-whiteboard|ms-whiteboard-cmd|ms-word|msnim|msrp|msrps|mss|mtqp|mumble|mupdate|mvn|news|nfs|ni|nih|nntp|notes|ocf|oid|onenote|onenote-cmd|opaquelocktoken|openpgp4fpr|pack|palm|paparazzi|payto|pkcs11|platform|pop|pres|prospero|proxy|pwid|psyc|pttp|qb|query|redis|rediss|reload|res|resource|rmi|rsync|rtmfp|rtmp|rtsp|rtsps|rtspu|s3|secondlife|service|session|sftp|sgn|shttp|sieve|simpleledger|sip|sips|skype|smb|sms|smtp|snews|snmp|soap\.beep|soap\.beeps|soldat|spiffe|spotify|ssh|steam|stun|stuns|submit|svn|tag|teamspeak|tel|teliaeid|telnet|tftp|tg|things|thismessage|tip|tn3270|tool|ts3server|turn|turns|tv|udp|unreal|urn|ut2004|v-event|vemmi|ventrilo|videotex|vnc|view-source|wais|webcal|wpid|ws|wss|wtai|wyciwyg|xcon|xcon-userid|xfire|xmlrpc\.beep|xmlrpc\.beeps|xmpp|xri|ymsgr|z39\.50|z39\.50r|z39\.50s)://                                 # protocol
    (((?:[_.\pL\pN-]|%[0-9A-Fa-f]{2})+:)?((?:[_.\pL\pN-]|%[0-9A-Fa-f]{2})+)@)?  # basic auth
    (
        ([\pL\pN\pS\-_.])+(\.?([\pL\pN]|xn--[\pL\pN-]+)+\.?) # a domain name
            |                                                 # or
        \d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}                    # an IP address
            |                                                 # or
        \[
            (?:(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){6})(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:::(?:(?:(?:[0-9a-f]{1,4})):){5})(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:[0-9a-f]{1,4})))?::(?:(?:(?:[0-9a-f]{1,4})):){4})(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,1}(?:(?:[0-9a-f]{1,4})))?::(?:(?:(?:[0-9a-f]{1,4})):){3})(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,2}(?:(?:[0-9a-f]{1,4})))?::(?:(?:(?:[0-9a-f]{1,4})):){2})(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,3}(?:(?:[0-9a-f]{1,4})))?::(?:(?:[0-9a-f]{1,4})):)(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,4}(?:(?:[0-9a-f]{1,4})))?::)(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,5}(?:(?:[0-9a-f]{1,4})))?::)(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,6}(?:(?:[0-9a-f]{1,4})))?::))))
        \]  # an IPv6 address
    )
    (:[0-9]+)?                              # a port (optional)
    (?:/ (?:[\pL\pN\-._~!$&'()*+,;=:@]|%[0-9A-Fa-f]{2})* )*          # a path
    (?:\? (?:[\pL\pN\-._~!$&'\[\]()*+,;=:@/?]|%[0-9A-Fa-f]{2})* )?   # a query (optional)
    (?:\# (?:[\pL\pN\-._~!$&'()*+,;=:@/?]|%[0-9A-Fa-f]{2})* )?       # a fragment (optional)
\z"#;

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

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
        let parsed =
            php_parse_str(b"user[username]=a+b&user[email]=x%40y.z&user[tags][]=1&user[tags][]=2&user[bad=1&other=3");

        assert_eq!(
            Value::Object(parsed),
            json!({
                "user": { "username": "a b", "email": "x@y.z", "tags": { "0": "1", "1": "2" } },
                "user_bad": "1",
                "other": "3",
            })
        );
    }
}
