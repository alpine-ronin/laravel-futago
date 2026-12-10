use laravel::model::Column;
use serde_json::{Map, Value};

use super::new_user::{
    USERNAME_PATTERN, php_numeric_or_string, php_size, regex_matches, unique_binding, valid_email,
};
use super::validation::ValidationErrors;
use crate::models::User;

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

/// `UpdateUserRequest`'s validated input: a field the request left out is `None`.
#[derive(Debug)]
pub struct UpdateUserRequest {
    pub username: Option<String>,
    pub email: Option<String>,
    pub bio: Option<Option<String>>,
    pub image: Option<Option<String>>,
}

impl UpdateUserRequest {
    /// `UpdateUserRequest::rules()`, every field `sometimes`; `username` and `email` are unique
    /// among the other users.
    pub async fn validate(
        data: &Map<String, Value>,
        user_id: i64,
    ) -> laravel::Result<Result<Self, ValidationErrors>> {
        let mut errors = ValidationErrors::default();

        if let Some(username) = validatable(data, "username") {
            if !username.is_string() {
                errors.add("username", "The username must be a string.");
            }
            if php_size(username) > 255 {
                errors.add(
                    "username",
                    "The username must not be greater than 255 characters.",
                );
            }
            let matches = match php_numeric_or_string(username) {
                Some(subject) => regex_matches(USERNAME_PATTERN, &subject).await?,
                None => false,
            };
            if !matches {
                errors.add("username", "The username format is invalid.");
            }
            if taken_by_another(User::username, username, user_id).await? {
                errors.add("username", "The username has already been taken.");
            }
        }

        if let Some(email) = validatable(data, "email") {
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
            if taken_by_another(User::email, email, user_id).await? {
                errors.add("email", "The email has already been taken.");
            }
        }

        if let Some(bio) = validatable(data, "bio").filter(|bio| !bio.is_null())
            && !bio.is_string()
        {
            errors.add("bio", "The bio must be a string.");
        }

        if let Some(image) = validatable(data, "image").filter(|image| !image.is_null()) {
            if !image.is_string() {
                errors.add("image", "The image must be a string.");
            }
            let valid = match image.as_str() {
                Some(image) => regex_matches(URL_PATTERN, image).await?,
                None => false,
            };
            if !valid {
                errors.add("image", "The image must be a valid URL.");
            }
        }

        if !errors.is_empty() {
            return Ok(Err(errors));
        }

        let text = |name: &str| {
            data.get(name)
                .map(|value| value.as_str().map(str::to_owned))
        };
        Ok(Ok(Self {
            username: text("username").flatten(),
            email: text("email").flatten(),
            bio: text("bio"),
            image: text("image"),
        }))
    }

    /// `empty($request->validated())`.
    pub fn is_empty(&self) -> bool {
        self.username.is_none()
            && self.email.is_none()
            && self.bio.is_none()
            && self.image.is_none()
    }
}

/// The value the field's rules run on: `sometimes` skips a missing field, and Laravel skips
/// non-implicit rules for a string PHP's `trim()` empties.
fn validatable<'a>(data: &'a Map<String, Value>, attribute: &str) -> Option<&'a Value> {
    data.get(attribute).filter(|value| match value {
        Value::String(string) => !string
            .trim_matches([' ', '\t', '\n', '\r', '\0', '\u{b}'])
            .is_empty(),
        _ => true,
    })
}

/// `Rule::unique('users', $column)->ignore($user->getKey())`.
async fn taken_by_another(
    column: Column<User, String>,
    value: &Value,
    user_id: i64,
) -> laravel::Result<bool> {
    let Some(binding) = unique_binding(value) else {
        return Ok(false);
    };

    Ok(User::query()
        .filter(column.eq(binding))
        .filter(User::id.ne(user_id))
        .first()
        .await?
        .is_some())
}
