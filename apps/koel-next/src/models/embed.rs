use futago_laravel::cast::{php_int, php_number_string};
use laravel::db::{self, Builder, Condition, Expr, Raw, col};
use laravel::prelude::*;
use laravel::time::{Timestamp, civil::Date};
use serde_json::Value;

use super::playlist::{Playlist, php_numeric};
use super::theme::is_ulid;
use super::user::EmbedOwner;

/// `SongRepository::LIST_SIZE_LIMIT`.
const LIST_SIZE_LIMIT: i64 = 500;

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

/// An embed as the database has it.
#[derive(db::FromRow)]
pub struct StoredEmbed {
    pub id: String,
    pub user_id: i64,
    pub embeddable_type: String,
    pub embeddable_id: Option<String>,
}

/// Route binding by `id`. `HasUlids` refuses anything but a ULID before querying.
pub async fn find(id: &str) -> laravel::Result<Option<StoredEmbed>> {
    if !is_ulid(id) {
        return Ok(None);
    }
    db::query!(
        "SELECT id, user_id::bigint AS user_id, embeddable_type, embeddable_id \
         FROM embeds WHERE id = {id} LIMIT 1"
    )
    .select_one_as::<StoredEmbed>()
    .await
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
    pub loudness: Option<f64>,
    pub true_peak: Option<f64>,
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
    Ok(songs_by_ids(&[id.to_owned()]).await?.pop())
}

/// The songs with these ids, in their order. The ids are bound as one JSON list, as a playlist can
/// have more songs than a statement has parameters.
async fn songs_by_ids(ids: &[String]) -> laravel::Result<Vec<Song>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = Value::from(ids).to_string();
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
         podcasts.metadata AS podcast_metadata, song_analyses.loudness, song_analyses.true_peak \
         FROM json_array_elements_text(CAST({ids} AS json)) \
         WITH ORDINALITY AS wanted(id, position) JOIN songs ON songs.id = wanted.id \
         LEFT JOIN artists ON artists.id = songs.artist_id \
         LEFT JOIN albums ON albums.id = songs.album_id \
         LEFT JOIN artists AS album_artists ON album_artists.id = albums.artist_id \
         LEFT JOIN podcasts ON podcasts.id = songs.podcast_id \
         LEFT JOIN users AS owners ON owners.id = songs.owner_id \
         LEFT JOIN song_analyses ON song_analyses.song_id = songs.id \
         ORDER BY wanted.position"
    )
    .select_as::<Song>()
    .await
}

/// `Resolver::getPlayables()`: the songs of an embeddable its embed's owner may access. Hidden
/// songs, favorites and access differ between the Community and Plus licenses.
pub struct Playables<'a> {
    pub owner: &'a EmbedOwner,
    pub is_plus: bool,
}

impl Playables<'_> {
    pub async fn of_song(&self, id: &str) -> laravel::Result<Vec<Song>> {
        self.load(self.accessible().filter(col("songs.id").eq(id)))
            .await
    }

    /// `SongRepository::getByAlbum()`.
    pub async fn of_album(&self, id: &str) -> laravel::Result<Vec<Song>> {
        let songs = self
            .accessible()
            .filter(col("songs.album_id").eq(id))
            .order_by(col("songs.disc"))
            .order_by(col("songs.track"))
            .order_by(col("songs.title_sort"));
        self.load(songs).await
    }

    /// `SongRepository::getByArtist()`: the artist's songs and those on its albums.
    pub async fn of_artist(&self, id: &str) -> laravel::Result<Vec<Song>> {
        let songs = self
            .accessible()
            .filter(col("songs.podcast_id").is_null())
            .filter(db::raw!(
                "songs.artist_id = {id} \
                 OR songs.album_id IN (SELECT albums.id FROM albums WHERE albums.artist_id = {id})"
            ))
            .order_by(col("songs.album_name"))
            .order_by(col("songs.disc"))
            .order_by(col("songs.track"))
            .order_by(col("songs.title_sort"));
        self.load(songs).await
    }

    /// `SongRepository::getFavorites()`.
    pub async fn of_favorites(&self) -> laravel::Result<Vec<Song>> {
        let songs = self
            .accessible()
            .join(
                "favorites",
                col("favorites.favoriteable_id").eq(col("songs.id"))
                    & col("favorites.favoriteable_type").eq("playable")
                    & col("favorites.user_id").eq(self.owner.id),
            )
            .order_by(col("favorites.position"));
        self.load(songs).await
    }

    /// `SongRepository::getByPlaylist()`.
    pub async fn of_playlist(&self, playlist: &Playlist) -> laravel::Result<Vec<Song>> {
        if let Some(rule_groups) = playlist.rule_groups()
            && Playlist::is_smart(Some(&rule_groups))
        {
            return self.of_smart_playlist(playlist, &rule_groups).await;
        }

        let songs = self
            .accessible()
            .join(
                "playlist_song",
                col("playlist_song.song_id").eq(col("songs.id")),
            )
            .filter(col("playlist_song.playlist_id").eq(playlist.id.as_str()))
            .order_by(col("playlist_song.position"));
        self.load(songs).await
    }

    /// `SongRepository::getBySmartPlaylist()`.
    async fn of_smart_playlist(
        &self,
        playlist: &Playlist,
        rule_groups: &Value,
    ) -> laravel::Result<Vec<Song>> {
        let owner_id = self.owner.id;
        // Eloquent leaves a group without rules out of the query.
        let mut groups = Vec::new();
        for group in items(rule_groups) {
            let mut rules = Vec::new();
            for rule in items(&group["rules"]) {
                rules.push(self.rule(rule)?);
            }
            groups.push((!rules.is_empty()).then(|| db::all(rules)));
        }

        let songs = self
            .accessible()
            .left_join(
                "interactions",
                col("interactions.song_id").eq(col("songs.id"))
                    & col("interactions.user_id").eq(owner_id),
            )
            .filter(col("songs.podcast_id").is_null())
            .filter(self.is_plus.then(|| {
                !Condition::from(db::raw!(
                    "EXISTS (SELECT 1 FROM hidden_songs WHERE hidden_songs.song_id = songs.id \
                     AND hidden_songs.user_id = {owner_id})"
                ))
            }))
            .filter(db::any_present(groups));

        let limit = playlist.smart_playlist_limit()?;
        let value = limit["value"].as_i64().unwrap_or(LIST_SIZE_LIMIT);
        let (count, seconds) = match limit["unit"].as_str() {
            Some("minutes") => (LIST_SIZE_LIMIT, Some(value.saturating_mul(60))),
            Some("hours") => (LIST_SIZE_LIMIT, Some(value.saturating_mul(3600))),
            _ => (value.clamp(0, LIST_SIZE_LIMIT), None),
        };
        let order = playlist.smart_order()?;
        let songs = self.smart_order(songs, order.as_str().unwrap_or("title"));

        let mut songs = self.load(songs.limit(count.unsigned_abs())).await?;
        if let Some(seconds) = seconds {
            let mut total = 0.0;
            let within_limit = songs
                .iter()
                .take_while(|song| {
                    total += song.length;
                    total <= seconds as f64
                })
                .count();
            songs.truncate(within_limit);
        }
        Ok(songs)
    }

    /// `SongRepository::orderSmartPlaylistSongs()`.
    fn smart_order(&self, songs: Builder, order: &str) -> Builder {
        let play_count = || db::raw!("COALESCE(interactions.play_count, 0)");
        let last_played_at = || col("interactions.last_played_at");
        let songs = match order {
            "random" => return songs.order_by(db::random()),
            "most_played" => songs.order_by(play_count().desc()),
            "least_played" => songs.order_by(play_count().asc()),
            "recently_added" => songs.order_by(col("songs.created_at").desc()),
            "recently_played" => songs
                .order_by(db::raw!("interactions.last_played_at IS NULL").asc())
                .order_by(last_played_at().desc()),
            "least_recently_played" => songs
                .order_by(db::raw!("interactions.last_played_at IS NOT NULL").asc())
                .order_by(last_played_at().asc()),
            "highest_rated" => songs.order_by(self.rating().desc()),
            _ => songs,
        };
        songs
            .order_by(col("songs.title_sort"))
            .order_by(col("songs.id"))
    }

    /// `SongBuilder::accessible()`: in the Community Edition, every song.
    fn accessible(&self) -> Builder {
        let (user_id, organization_id) = (self.owner.id, &self.owner.organization_id);
        let includes_public_media = self.owner.includes_public_media();
        db::table("songs").filter(self.is_plus.then(|| {
            db::raw!(
                "CASE WHEN songs.podcast_id IS NOT NULL THEN EXISTS (SELECT 1 FROM podcast_user \
                     WHERE podcast_user.podcast_id = songs.podcast_id \
                     AND podcast_user.user_id = {user_id}) \
                 ELSE songs.owner_id = {user_id} OR (CAST({includes_public_media} AS boolean) \
                     AND songs.is_public AND EXISTS (SELECT 1 FROM users \
                         WHERE users.id = songs.owner_id \
                         AND users.organization_id = {organization_id})) END"
            )
        }))
    }

    async fn load(&self, songs: Builder) -> laravel::Result<Vec<Song>> {
        let ids = songs.pluck::<String>(col("songs.id")).await?;
        songs_by_ids(&ids).await
    }

    /// `SmartPlaylistUserScopedRules::ratingColumn()`.
    fn rating(&self) -> Raw {
        let owner_id = self.owner.id;
        db::raw!(
            "COALESCE((SELECT ratings.rating FROM ratings WHERE ratings.rateable_id = songs.id \
             AND ratings.rateable_type = 'playable' AND ratings.user_id = {owner_id}), 0)"
        )
    }

    /// `SmartPlaylistUserScopedRules::apply()` or `SmartPlaylistQueryModifier::applyRule()` on a
    /// rule `Playlist::rule_groups()` accepted.
    fn rule(&self, rule: &Value) -> laravel::Result<Condition> {
        let operator = rule["operator"].as_str().unwrap_or_default();
        let model = rule["model"].as_str().unwrap_or_default();
        let Some(values) = rule["value"].as_array() else {
            return Err(laravel::Error::msg("Undefined array key 0"));
        };
        let owner_id = self.owner.id;

        let (column, kind) = match model {
            "favorite" => {
                let is_favorite = Condition::from(db::raw!(
                    "EXISTS (SELECT 1 FROM favorites WHERE favorites.favoriteable_id = songs.id \
                     AND favorites.favoriteable_type = 'playable' AND favorites.user_id = {owner_id})"
                ));
                let wanted = (operator == "is") == (values[0] == Value::Bool(true));
                return Ok(if wanted { is_favorite } else { !is_favorite });
            }
            "playlist" => {
                let playlist_id = values[0].as_str().unwrap_or_default();
                let is_plus = self.is_plus;
                let is_in_playlist = Condition::from(db::raw!(
                    "EXISTS (SELECT 1 FROM playlist_song JOIN playlist_user \
                     ON playlist_user.playlist_id = playlist_song.playlist_id \
                     WHERE playlist_song.song_id = songs.id \
                     AND playlist_song.playlist_id = {playlist_id} \
                     AND playlist_user.user_id = {owner_id} \
                     AND (CAST({is_plus} AS boolean) OR playlist_user.role = 'owner'))"
                ));
                let wanted = operator == "is";
                return Ok(if wanted {
                    is_in_playlist
                } else {
                    !is_in_playlist
                });
            }
            "rating" => {
                let ratings: Vec<String> = values
                    .iter()
                    .map(|rating| php_int(rating).to_string())
                    .collect();
                return Ok(compare(
                    &self.rating().into(),
                    ColumnKind::Integer,
                    operator,
                    &ratings,
                ));
            }
            "album.name" => (db::raw!("LOWER(songs.album_name)"), ColumnKind::Text),
            "artist.name" => (db::raw!("LOWER(songs.artist_name)"), ColumnKind::Text),
            "title" => (db::raw!("LOWER(songs.title)"), ColumnKind::Text),
            "genre" => (db::raw!("LOWER(genres.name)"), ColumnKind::Text),
            "created_at" => (db::raw!("songs.created_at"), ColumnKind::Date),
            "updated_at" => (db::raw!("songs.updated_at"), ColumnKind::Date),
            "interactions.last_played_at" => {
                (db::raw!("interactions.last_played_at"), ColumnKind::Date)
            }
            "length" => (db::raw!("songs.length"), ColumnKind::Float),
            "year" => (db::raw!("songs.year"), ColumnKind::Integer),
            "interactions.user_id" => (db::raw!("interactions.user_id"), ColumnKind::Integer),
            "interactions.play_count" => (
                db::raw!("COALESCE(interactions.play_count, 0)"),
                ColumnKind::Integer,
            ),
            _ => return Err(laravel::Error::msg("Unknown smart playlist model.")),
        };
        let column = Expr::from(column);
        let is_pattern = matches!(
            operator,
            "contains" | "notContain" | "beginsWith" | "endsWith"
        );
        if model == "interactions.play_count" && is_pattern {
            // PostgreSQL refuses PHP's raw `LIKE` on an integer.
            return Err(laravel::Error::msg("operator does not exist: integer ~~"));
        }

        let (operator, operands) = operands(kind, operator, values)?;
        let is_negative = matches!(operator, "isNot" | "notContain" | "isNotBetween");
        if model == "genre" {
            let positive = match operator {
                "isNot" => "is",
                "notContain" => "contains",
                "isNotBetween" => "isBetween",
                positive => positive,
            };
            let has_genre = db::exists(
                db::table("genres")
                    .join(
                        "genre_song",
                        col("genre_song.genre_id").eq(col("genres.id")),
                    )
                    .filter(col("genre_song.song_id").eq(col("songs.id")))
                    .filter(compare(&column, kind, positive, &operands)),
            );
            return Ok(if is_negative { !has_genre } else { has_genre });
        }

        let matching = compare(&column, kind, operator, &operands);
        let matches_unset =
            model != "interactions.play_count" && (is_negative || operator == "notInLast");
        Ok(if matches_unset {
            // `LOWER()` keeps null, so this is the column's own nullness.
            matching | column.is_null()
        } else {
            matching
        })
    }
}

/// The items of a PHP array, whether it is a list or not.
fn items(array: &Value) -> Vec<&Value> {
    match array {
        Value::Array(items) => items.iter().collect(),
        Value::Object(fields) => fields.values().collect(),
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ColumnKind {
    Text,
    Integer,
    Float,
    Date,
}

/// The operator and the operands `SmartPlaylistQueryModifier` binds: a rule on a day covers it up
/// to its end, and a number of days becomes the moment that long ago.
fn operands<'a>(
    kind: ColumnKind,
    operator: &'a str,
    values: &[Value],
) -> laravel::Result<(&'a str, Vec<String>)> {
    if matches!(operator, "inLast" | "notInLast") {
        let days = php_numeric(&values[0]).unwrap_or_default() as i64;
        let moment = laravel::now()
            .timestamp()
            .as_second()
            .saturating_sub(days.saturating_mul(86_400));
        let moment = Timestamp::from_second(moment)?.strftime("%Y-%m-%d %H:%M:%S");
        return Ok((operator, vec![moment.to_string()]));
    }

    let mut operands: Vec<String> = values
        .iter()
        .map(|value| match value {
            Value::String(text) if kind == ColumnKind::Text => text.to_lowercase(),
            Value::String(text) => text.clone(),
            Value::Number(number) => php_number_string(number),
            _ => String::new(),
        })
        .collect();
    let operator = match operator {
        "is" if kind == ColumnKind::Date => "isBetween",
        "isNot" if kind == ColumnKind::Date => "isNotBetween",
        operator => operator,
    };
    if kind == ColumnKind::Date && matches!(operator, "isBetween" | "isNotBetween") {
        let last_day = next_day(&operands[operands.len() - 1])?;
        operands.truncate(1);
        operands.push(last_day);
    }
    Ok((operator, operands))
}

/// `Carbon::createFromFormat('Y-m-d', $day)->addDay()`, which carries `02-31` over to March.
fn next_day(day: &str) -> laravel::Result<String> {
    let parts: Vec<i16> = day
        .split('-')
        .filter_map(|part| part.parse().ok())
        .collect();
    let [year, month, day] = parts[..] else {
        return Err(laravel::Error::msg(
            "Not enough data available to satisfy format",
        ));
    };
    let first_of_month = Date::new(year, i8::try_from(month)?, 1)?;
    Ok(first_of_month
        .checked_add(i64::from(day).days())?
        .to_string())
}

/// `SmartPlaylistQueryModifier`'s clause. PHP binds text, which PostgreSQL reads as the column's
/// type.
fn compare(column: &Expr, kind: ColumnKind, operator: &str, operands: &[String]) -> Condition {
    let typed = |text: &String| match kind {
        ColumnKind::Text => db::raw!("CAST({text} AS text)"),
        ColumnKind::Integer => db::raw!("CAST(CAST({text} AS text) AS integer)"),
        ColumnKind::Float => db::raw!("CAST(CAST({text} AS text) AS double precision)"),
        ColumnKind::Date => db::raw!("CAST(CAST({text} AS text) AS timestamp)"),
    };
    let first = &operands[0];
    let last = &operands[operands.len() - 1];
    let column = column.clone();

    match operator {
        "isNot" => column.ne(typed(first)),
        "contains" => column.like_case_sensitive(format!("%{first}%")),
        "notContain" => !column.like_case_sensitive(format!("%{first}%")),
        "beginsWith" => column.like_case_sensitive(format!("{first}%")),
        "endsWith" => column.like_case_sensitive(format!("%{first}")),
        "isBetween" => column.between(typed(first), typed(last)),
        "isNotBetween" => !column.between(typed(first), typed(last)),
        "isGreaterThan" => column.gt(typed(first)),
        "inLast" => column.ge(typed(first)),
        "isLessThan" | "notInLast" => column.lt(typed(first)),
        _ => column.eq(typed(first)),
    }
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
    fn the_next_day_carries_over_like_carbon() {
        for (day, expected) in [
            ("2025-01-02", "2025-01-03"),
            ("2024-12-31", "2025-01-01"),
            ("2025-02-31", "2025-03-04"),
        ] {
            assert_eq!(next_day(day).unwrap(), expected);
        }
    }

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
