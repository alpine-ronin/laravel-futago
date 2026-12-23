use laravel::db;
use laravel::time::Timestamp;
use serde_json::Value;

use super::user::EmbedOwner;

const UNKNOWN_ALBUM: &str = "Unknown Album";
const UNKNOWN_ARTIST: &str = "Unknown Artist";
const VARIOUS_ARTISTS: &str = "Various Artists";

/// `App\Enums\EmbeddableType`.
#[derive(Clone, Copy, PartialEq)]
pub enum EmbeddableType {
    Playable,
    Playlist,
    Album,
    Artist,
    Favorites,
}

impl EmbeddableType {
    /// `EmbeddableType::tryFrom()`.
    pub fn from_value(value: &str) -> Option<Self> {
        [
            Self::Playable,
            Self::Playlist,
            Self::Album,
            Self::Artist,
            Self::Favorites,
        ]
        .into_iter()
        .find(|embeddable_type| embeddable_type.value() == value)
    }

    pub fn value(self) -> &'static str {
        match self {
            Self::Playable => "playable",
            Self::Playlist => "playlist",
            Self::Album => "album",
            Self::Artist => "artist",
            Self::Favorites => "favorites",
        }
    }
}

pub struct Embed {
    pub id: String,
    pub was_recently_created: bool,
}

/// `Embed::query()->firstOrCreate()`.
pub async fn first_or_create(
    embeddable_type: EmbeddableType,
    embeddable_id: Option<&str>,
    user_id: i64,
) -> laravel::Result<Embed> {
    let embeddable_type = embeddable_type.value();
    let found = db::query!(
        "SELECT id FROM embeds WHERE embeddable_type = {embeddable_type} \
         AND embeddable_id IS NOT DISTINCT FROM CAST({embeddable_id} AS varchar) \
         AND user_id = {user_id} LIMIT 1"
    )
    .select_one_as::<String>()
    .await?;
    if let Some(id) = found {
        return Ok(Embed {
            id,
            was_recently_created: false,
        });
    }

    let id = laravel::str::ulid().to_string().to_lowercase();
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "INSERT INTO embeds (embeddable_type, embeddable_id, user_id, id, updated_at, created_at) \
         VALUES ({embeddable_type}, {embeddable_id}, {user_id}, {id}, \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC')"
    )
    .update()
    .await?;

    Ok(Embed {
        id,
        was_recently_created: true,
    })
}

/// The columns `AlbumResource` reads from an album and its artist.
#[derive(db::FromRow)]
pub struct Album {
    pub id: String,
    name: String,
    pub cover: String,
    pub small_cover: Option<String>,
    pub created_at: Option<Timestamp>,
    pub mbid: Option<String>,
    pub year: Option<i64>,
    pub description: Option<String>,
    pub user_id: Option<i64>,
    pub artist_id: Option<String>,
    artist_name: Option<String>,
}

impl Album {
    pub fn name(&self) -> String {
        html_entity_decode(&self.name)
    }

    pub fn artist_name(&self) -> String {
        artist_name(self.artist_name.as_deref())
    }

    pub fn is_standard(&self) -> bool {
        self.name() != UNKNOWN_ALBUM
    }

    /// `AlbumRepository::isAccessibleByUser()` under a Plus license.
    pub async fn is_accessible_by(&self, user: &EmbedOwner) -> laravel::Result<bool> {
        let (id, user_id, organization_id) = (&self.id, user.id, &user.organization_id);
        let includes_public_media = user.includes_public_media();
        let accessible = db::query!(
            "SELECT EXISTS (SELECT 1 FROM albums WHERE albums.id = {id} \
             AND (albums.user_id = {user_id} OR (CAST({includes_public_media} AS boolean) \
             AND EXISTS (SELECT 1 FROM songs JOIN users ON songs.owner_id = users.id \
                 WHERE songs.album_id = albums.id AND songs.is_public \
                 AND users.organization_id = {organization_id} AND songs.owner_id <> {user_id}))))"
        )
        .select_one_as::<bool>()
        .await?;
        Ok(accessible.unwrap_or(false))
    }
}

pub async fn find_album(id: &str) -> laravel::Result<Option<Album>> {
    db::query!(
        "SELECT albums.id, albums.name, albums.cover, albums.small_cover, albums.created_at, \
         albums.mbid, albums.year::bigint AS year, albums.description, \
         albums.user_id::bigint AS user_id, artists.id AS artist_id, \
         artists.name AS artist_name \
         FROM albums LEFT JOIN artists ON artists.id = albums.artist_id \
         WHERE albums.id = {id} LIMIT 1"
    )
    .select_one_as::<Album>()
    .await
}

/// The columns `ArtistResource` reads.
#[derive(db::FromRow)]
pub struct Artist {
    pub id: String,
    name: String,
    pub image: Option<String>,
    pub description: Option<String>,
    pub created_at: Option<Timestamp>,
    pub mbid: Option<String>,
    pub user_id: Option<i64>,
}

impl Artist {
    pub fn name(&self) -> String {
        artist_name(Some(&self.name))
    }

    pub fn is_standard(&self) -> bool {
        ![UNKNOWN_ARTIST, VARIOUS_ARTISTS].contains(&self.name().as_str())
    }

    /// `ArtistRepository::isAccessibleByUser()` under a Plus license.
    pub async fn is_accessible_by(&self, user: &EmbedOwner) -> laravel::Result<bool> {
        let (id, user_id, organization_id) = (&self.id, user.id, &user.organization_id);
        let includes_public_media = user.includes_public_media();
        let accessible = db::query!(
            "SELECT EXISTS (SELECT 1 FROM artists WHERE artists.id = {id} \
             AND (artists.user_id = {user_id} OR (CAST({includes_public_media} AS boolean) \
             AND EXISTS (SELECT 1 FROM songs JOIN users ON songs.owner_id = users.id \
                 LEFT JOIN albums ON albums.id = songs.album_id \
                 WHERE (songs.artist_id = artists.id OR albums.artist_id = artists.id) \
                 AND songs.is_public AND users.organization_id = {organization_id} \
                 AND songs.owner_id <> {user_id}))))"
        )
        .select_one_as::<bool>()
        .await?;
        Ok(accessible.unwrap_or(false))
    }
}

pub async fn find_artist(id: &str) -> laravel::Result<Option<Artist>> {
    db::query!(
        "SELECT id, name, image, description, created_at, mbid, user_id::bigint AS user_id \
         FROM artists WHERE id = {id} LIMIT 1"
    )
    .select_one_as::<Artist>()
    .await
}

/// The columns `SongResource` reads from a song or episode and its relations.
#[derive(db::FromRow)]
pub struct Song {
    pub id: String,
    title: String,
    pub title_sort: String,
    lyrics: String,
    path: String,
    pub album_id: Option<String>,
    pub album_name: Option<String>,
    pub artist_id: Option<String>,
    artist_name: Option<String>,
    pub album_artist_id: Option<String>,
    album_artist_name: Option<String>,
    pub album_cover: Option<String>,
    pub album_small_cover: Option<String>,
    pub length: f64,
    pub track: Option<i64>,
    pub track_label: Option<String>,
    pub disc: i64,
    pub year: Option<i64>,
    pub is_public: bool,
    pub created_at: Option<Timestamp>,
    pub mbid: Option<String>,
    pub file_size: Option<i64>,
    pub owner_id: Option<i64>,
    pub owner_public_id: Option<String>,
    owner_organization_id: Option<String>,
    episode_metadata: Option<String>,
    podcast_id: Option<String>,
    podcast_title: Option<String>,
    podcast_image: Option<String>,
    podcast_metadata: Option<String>,
}

/// What `SongResource` adds for a podcast episode.
pub struct Episode {
    pub description: Option<String>,
    pub link: Option<String>,
    pub image: Option<String>,
    pub podcast_id: String,
    pub podcast_title: Option<String>,
    pub podcast_author: Option<String>,
}

impl Song {
    /// `SongTitleCast`: the file name without its extension when the title is falsy.
    pub fn title(&self) -> String {
        if is_truthy(&self.title) {
            return self.title.clone();
        }
        let file_name = self.path.trim_end_matches('/');
        let file_name = file_name.rsplit('/').next().unwrap_or_default();
        file_name
            .rsplit_once('.')
            .map_or(file_name, |(stem, _)| stem)
            .to_owned()
    }

    /// `SongLyricsCast`.
    pub fn lyrics(&self) -> String {
        if is_truthy(&self.lyrics) {
            strip_tags(&breaks_to_newlines(&self.lyrics))
        } else {
            String::new()
        }
    }

    pub fn artist_name(&self) -> Option<String> {
        self.artist_id
            .as_ref()
            .map(|_| artist_name(self.artist_name.as_deref()))
    }

    pub fn album_artist_name(&self) -> Option<String> {
        self.album_artist_id
            .as_ref()
            .map(|_| artist_name(self.album_artist_name.as_deref()))
    }

    /// `None` for a song.
    pub fn episode(&self) -> Option<Episode> {
        let podcast_id = self.podcast_id.clone()?;
        let metadata = json_or_null(self.episode_metadata.as_deref());
        let channel = json_or_null(self.podcast_metadata.as_deref());
        let string = |value: &Value, key: &str| value.get(key)?.as_str().map(str::to_owned);

        Some(Episode {
            description: string(&metadata, "description"),
            link: string(&metadata, "link"),
            image: string(&metadata, "image").or_else(|| self.podcast_image.clone()),
            podcast_id,
            podcast_title: self.podcast_title.clone(),
            podcast_author: string(&channel, "author"),
        })
    }

    /// `Song::accessibleBy()`, which only a Plus license consults.
    pub async fn is_accessible_by(&self, user: &EmbedOwner) -> laravel::Result<bool> {
        if let Some(podcast_id) = &self.podcast_id {
            let user_id = user.id;
            let subscribed = db::query!(
                "SELECT EXISTS (SELECT 1 FROM podcast_user \
                 WHERE podcast_id = {podcast_id} AND user_id = {user_id})"
            )
            .select_one_as::<bool>()
            .await?;
            return Ok(subscribed.unwrap_or(false));
        }

        Ok(self.owner_id == Some(user.id)
            || (self.is_public
                && self.owner_organization_id.as_ref() == Some(&user.organization_id)))
    }
}

pub async fn find_song(id: &str) -> laravel::Result<Option<Song>> {
    db::query!(
        "SELECT songs.id, songs.title, songs.title_sort, songs.lyrics, songs.path, \
         songs.album_id, songs.album_name, songs.artist_id, artists.name AS artist_name, \
         album_artists.id AS album_artist_id, album_artists.name AS album_artist_name, \
         albums.cover AS album_cover, albums.small_cover AS album_small_cover, songs.length, \
         songs.track::bigint AS track, songs.track_label, songs.disc::bigint AS disc, \
         songs.year::bigint AS year, songs.is_public, songs.created_at, songs.mbid, \
         songs.file_size, songs.owner_id::bigint AS owner_id, \
         owners.public_id AS owner_public_id, \
         owners.organization_id AS owner_organization_id, songs.episode_metadata, \
         songs.podcast_id, podcasts.title AS podcast_title, podcasts.image AS podcast_image, \
         podcasts.metadata AS podcast_metadata \
         FROM songs LEFT JOIN artists ON artists.id = songs.artist_id \
         LEFT JOIN albums ON albums.id = songs.album_id \
         LEFT JOIN artists AS album_artists ON album_artists.id = albums.artist_id \
         LEFT JOIN podcasts ON podcasts.id = songs.podcast_id \
         LEFT JOIN users AS owners ON owners.id = songs.owner_id \
         WHERE songs.id = {id} LIMIT 1"
    )
    .select_one_as::<Song>()
    .await
}

/// `HasSongAttributes::genre()`.
pub async fn genre_of_song(song_id: &str) -> laravel::Result<String> {
    let mut names = db::query!(
        "SELECT genres.name FROM genres JOIN genre_song ON genre_song.genre_id = genres.id \
         WHERE genre_song.song_id = {song_id}"
    )
    .select_as::<String>()
    .await?;
    names.sort();
    Ok(names.join(", "))
}

#[derive(db::FromRow)]
pub struct SongAnalysis {
    pub loudness: f64,
    pub true_peak: f64,
}

pub async fn analysis_of_song(song_id: &str) -> laravel::Result<Option<SongAnalysis>> {
    db::query!("SELECT loudness, true_peak FROM song_analyses WHERE song_id = {song_id} LIMIT 1")
        .select_one_as::<SongAnalysis>()
        .await
}

/// `$playlist->collaborators`, as user ids.
pub async fn playlist_collaborator_ids(playlist_id: &str) -> laravel::Result<Vec<i64>> {
    db::query!(
        "SELECT user_id::bigint FROM playlist_user \
         WHERE playlist_id = {playlist_id} AND role = 'collaborator'"
    )
    .select_as::<i64>()
    .await
}

/// `HasArtistAttributes::name()`.
fn artist_name(stored: Option<&str>) -> String {
    let name = html_entity_decode(stored.unwrap_or_default());
    if is_truthy(&name) {
        name
    } else {
        UNKNOWN_ARTIST.to_owned()
    }
}

/// PHP's `(bool)` on a string.
fn is_truthy(string: &str) -> bool {
    !string.is_empty() && string != "0"
}

/// The podcast metadata casts read anything unreadable as empty metadata.
fn json_or_null(stored: Option<&str>) -> Value {
    stored
        .and_then(|stored| serde_json::from_str(stored).ok())
        .unwrap_or(Value::Null)
}

/// `preg_replace('#<br\s*/?>#i', PHP_EOL, $value)`.
fn breaks_to_newlines(html: &str) -> String {
    let mut replaced = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        let (before, tag) = rest.split_at(start);
        replaced.push_str(before);
        if let Some(after) = after_break(tag) {
            replaced.push('\n');
            rest = after;
        } else {
            replaced.push('<');
            rest = &tag[1..];
        }
    }
    replaced.push_str(rest);
    replaced
}

/// What follows the `<br>` the text starts with.
fn after_break(tag: &str) -> Option<&str> {
    let name = tag.get(..3)?;
    if !name.eq_ignore_ascii_case("<br") {
        return None;
    }
    let rest = tag[3..].trim_start_matches(is_c_space);
    rest.strip_prefix('/').unwrap_or(rest).strip_prefix('>')
}

/// C's `isspace()`.
fn is_c_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}')
}

/// Where `strip_tags()` is in the text.
#[derive(Clone, Copy, PartialEq)]
enum Markup {
    Text,
    Tag,
    /// `<? … ?>`
    Instruction,
    /// `<! … >`
    Declaration,
    /// `<!-- … -->`
    Comment,
}

/// PHP's `strip_tags()`, except that parentheses in a `<? … ?>` don't have to be balanced.
fn strip_tags(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut state = Markup::Text;
    let mut depth = 0_usize;
    let mut quote = None;
    let (mut before_previous, mut previous) = ('\0', '\0');
    let mut characters = html.chars().peekable();

    while let Some(character) = characters.next() {
        let opens = character == '<' && !characters.peek().copied().is_some_and(is_c_space);
        match (state, character) {
            (_, '\0') => {}
            (Markup::Text, '<') if opens => state = Markup::Tag,
            (Markup::Text, _) => text.push(character),
            (Markup::Tag, '<') if opens && quote.is_none() => depth += 1,
            (Markup::Tag, '>') if depth > 0 => depth -= 1,
            (Markup::Tag, '!') if previous == '<' => state = Markup::Declaration,
            (Markup::Tag, '?') if previous == '<' => state = Markup::Instruction,
            (Markup::Declaration, '-') if previous == '-' && before_previous == '!' => {
                state = Markup::Comment;
            }
            (Markup::Comment, '>') if previous == '-' && before_previous == '-' => {
                state = Markup::Text;
                quote = None;
            }
            (Markup::Comment, _) => {}
            (Markup::Tag | Markup::Declaration, '>') if quote.is_none() => state = Markup::Text,
            (Markup::Instruction, '>') if quote.is_none() && previous == '?' => {
                state = Markup::Text;
            }
            (_, '"' | '\'') if state == Markup::Tag || previous != '\\' => match quote {
                None => quote = Some(character),
                Some(open) if open == character => quote = None,
                Some(_) => {}
            },
            _ => {}
        }
        before_previous = previous;
        previous = character;
    }
    text
}

/// PHP's `html_entity_decode()` with its default `ENT_QUOTES | ENT_SUBSTITUTE | ENT_HTML401`.
fn html_entity_decode(html: &str) -> String {
    let mut decoded = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find('&') {
        let (before, entity) = rest.split_at(start);
        decoded.push_str(before);
        let found = entity[1..]
            .split_once(';')
            .and_then(|(name, after)| Some((entity_character(name)?, after)));
        if let Some((character, after)) = found {
            decoded.push(character);
            rest = after;
        } else {
            decoded.push('&');
            rest = &entity[1..];
        }
    }
    decoded.push_str(rest);
    decoded
}

/// The character of an entity named between `&` and `;`.
fn entity_character(name: &str) -> Option<char> {
    let Some(number) = name.strip_prefix('#') else {
        return HTML_401_ENTITIES.iter().find_map(|(first, names)| {
            let offset = names.split(' ').position(|known| known == name)?;
            char::from_u32(first + u32::try_from(offset).ok()?)
        });
    };

    let (digits, radix) = match number.strip_prefix(['x', 'X']) {
        Some(digits) => (digits, 16),
        None => (number, 10),
    };
    if !digits.chars().all(|digit| digit.is_digit(radix)) {
        return None;
    }
    let code = u32::from_str_radix(digits, radix).ok()?;
    let is_allowed = matches!(code, 0x09 | 0x0A | 0x0D | 0x20..=0x7E | 0xA0..);
    char::from_u32(code).filter(|_| is_allowed)
}

/// The HTML 4.01 entities, as runs of consecutive code points from the first one's.
const HTML_401_ENTITIES: &[(u32, &str)] = &[
    (34, "quot"),
    (38, "amp"),
    (60, "lt"),
    (62, "gt"),
    (
        160,
        "nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not shy reg macr \
         deg plusmn sup2 sup3 acute micro para middot cedil sup1 ordm raquo frac14 frac12 frac34 \
         iquest Agrave Aacute Acirc Atilde Auml Aring AElig Ccedil Egrave Eacute Ecirc Euml \
         Igrave Iacute Icirc Iuml ETH Ntilde Ograve Oacute Ocirc Otilde Ouml times Oslash Ugrave \
         Uacute Ucirc Uuml Yacute THORN szlig agrave aacute acirc atilde auml aring aelig ccedil \
         egrave eacute ecirc euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde \
         ouml divide oslash ugrave uacute ucirc uuml yacute thorn yuml",
    ),
    (338, "OElig oelig"),
    (352, "Scaron scaron"),
    (376, "Yuml"),
    (402, "fnof"),
    (710, "circ"),
    (732, "tilde"),
    (
        913,
        "Alpha Beta Gamma Delta Epsilon Zeta Eta Theta Iota Kappa Lambda Mu Nu Xi Omicron Pi Rho",
    ),
    (931, "Sigma Tau Upsilon Phi Chi Psi Omega"),
    (
        945,
        "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho \
         sigmaf sigma tau upsilon phi chi psi omega",
    ),
    (977, "thetasym upsih"),
    (982, "piv"),
    (8194, "ensp emsp"),
    (8201, "thinsp"),
    (8204, "zwnj zwj lrm rlm"),
    (8211, "ndash mdash"),
    (8216, "lsquo rsquo sbquo"),
    (8220, "ldquo rdquo bdquo"),
    (8224, "dagger Dagger bull"),
    (8230, "hellip"),
    (8240, "permil"),
    (8242, "prime Prime"),
    (8249, "lsaquo rsaquo"),
    (8254, "oline"),
    (8260, "frasl"),
    (8364, "euro"),
    (8465, "image"),
    (8472, "weierp"),
    (8476, "real"),
    (8482, "trade"),
    (8501, "alefsym"),
    (8592, "larr uarr rarr darr harr"),
    (8629, "crarr"),
    (8656, "lArr uArr rArr dArr hArr"),
    (8704, "forall"),
    (8706, "part exist"),
    (8709, "empty"),
    (8711, "nabla isin notin"),
    (8715, "ni"),
    (8719, "prod"),
    (8721, "sum minus"),
    (8727, "lowast"),
    (8730, "radic"),
    (8733, "prop infin"),
    (8736, "ang"),
    (8743, "and or cap cup int"),
    (8756, "there4"),
    (8764, "sim"),
    (8773, "cong"),
    (8776, "asymp"),
    (8800, "ne equiv"),
    (8804, "le ge"),
    (8834, "sub sup nsub"),
    (8838, "sube supe"),
    (8853, "oplus"),
    (8855, "otimes"),
    (8869, "perp"),
    (8901, "sdot"),
    (8968, "lceil rceil lfloor rfloor"),
    (9001, "lang rang"),
    (9674, "loz"),
    (9824, "spades"),
    (9827, "clubs"),
    (9829, "hearts diams"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities_decode_like_php() {
        for (html, expected) in [
            ("Simon &amp; Garfunkel", "Simon & Garfunkel"),
            ("&amp;lt;", "&lt;"),
            ("&#039;&#x27;&quot;", "''\""),
            ("&eacute;&yuml;&Omega;&omega;&diams;", "éÿΩω♦"),
            (
                "&apos; &nope; & &amp &#1; &#; &#+65;",
                "&apos; &nope; & &amp &#1; &#; &#+65;",
            ),
            ("a & b &lt; c", "a & b < c"),
        ] {
            assert_eq!(html_entity_decode(html), expected, "{html}");
        }
    }

    #[test]
    fn lyrics_lose_their_tags_like_php() {
        for (html, expected) in [
            ("a<br>b<BR />c<br\t/>d", "a\nb\nc\nd"),
            ("<p class=\"a>b\">x</p>", "x"),
            ("1 < 2 > 0", "1 < 2 > 0"),
            ("a<!-- <b> -->b<?php echo 1 ?>c", "abc"),
            ("<<b>i>x", "x"),
            ("I <3 you", "I "),
            ("[00:01.00] é", "[00:01.00] é"),
        ] {
            assert_eq!(strip_tags(&breaks_to_newlines(html)), expected, "{html}");
        }
    }
}
