use futago_laravel::cast::php_float_string;
use futago_laravel::form_request::wrapped_input;
use futago_laravel::json_api::json_date;
use futago_laravel::php;
use futago_laravel::php_response::json_encode;
use laravel::config::Section;
use laravel::http::{StatusCode, client};
use laravel::prelude::*;
use serde_json::{Map, Value};

use super::profile::{ProfileConfig, php_json_response, php_truthy_str, unauthenticated};
use super::remote::KoelGlobals;
use crate::http::guards;
use crate::models::embed::{self as embeds, Album, Artist, EmbeddableType, Playables, Song};
use crate::models::license::{self, STATUS_CACHE_TTL, UNKNOWN_STATUS_CACHE_TTL};
use crate::models::playlist::{self as playlists, Owner, Playlist};
use crate::models::theme::{self, Theme};
use crate::models::user::{self, EmbedOwner};

/// `Permission::MANAGE_SONGS`.
const MANAGE_SONGS: &str = "manage songs";
/// `ValidateLicenseRequest`'s endpoint on `LemonSqueezyConnector`.
const VALIDATE_LICENSE_URL: &str = "https://licenses.koel.dev/v1/licenses/validate";

const DEFAULT_THEME: &str = "classic";
const DEFAULT_LAYOUT: &str = "full";
/// `now()->addDay()`, in seconds.
const STREAM_URL_LIFETIME: i64 = 86_400;

#[derive(Clone, Section)]
pub struct EmbedConfig {
    /// `config('koel.embed.enabled')`.
    #[env("EMBED_ENABLED", default = true)]
    enabled: bool,
    /// `MusicBrainzService::enabled()`.
    #[env("USE_MUSICBRAINZ", default = true)]
    musicbrainz: bool,
}

/// A model `EmbedService::findEmbeddable()` found. `Favorites` stands for the user's own.
enum Embeddable {
    Song(Box<Song>),
    Album(Album),
    Artist(Artist),
    Playlist(Playlist),
    Favorites,
}

/// What the embeddables' resources read besides the model.
struct ResourceContext<'a> {
    user: &'a EmbedOwner,
    is_plus: bool,
    musicbrainz: bool,
    koel: &'a KoelGlobals,
    profile: &'a ProfileConfig,
}

/// `EmbedController::resolveForEmbeddable` behind `auth`, then `embeds.enabled`: validates, finds
/// the embeddable, authorizes `embed` on it, then answers 201 for a new embed and 200 for the one
/// the user already has.
pub async fn store(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    config: Section<EmbedConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(user_id) = guards::user_id(&request).await? else {
        return Ok(unauthenticated());
    };
    if !config.enabled {
        return Ok(not_found());
    }

    let (embeddable_type, embeddable_id) = match validated(
        present_input(&request, "embeddable_id"),
        present_input(&request, "embeddable_type"),
    ) {
        Ok(input) => input,
        Err(errors) => return Ok(validation_failed(errors)),
    };
    let embeddable_id = embeddable_id.unwrap_or_default();
    let Some(embeddable) = find_embeddable(embeddable_type, &embeddable_id).await? else {
        return Ok(not_found());
    };

    // Every policy refuses a guest before it looks at the embeddable.
    if user::role(user_id).await? == "guest" {
        return Ok(forbidden());
    }
    let Some(user) = user::find_embed_owner(user_id).await? else {
        return Ok(unauthenticated());
    };
    let context = ResourceContext {
        user: &user,
        is_plus: is_plus().await?,
        musicbrainz: config.musicbrainz,
        koel: &koel,
        profile: &profile,
    };

    let (stored_id, resource) = match embeddable {
        Embeddable::Song(song) => {
            if context.is_plus && !song.is_accessible_by(&user).await? {
                return Ok(forbidden());
            }
            let resource = song_resource(&song, &context).await?;
            (Some(song.id), resource)
        }
        Embeddable::Album(album) => {
            if context.is_plus && !album.is_accessible_by(&user).await? {
                return Ok(forbidden());
            }
            let resource = album_resource(&album, &context).await?;
            (Some(album.id), resource)
        }
        Embeddable::Artist(artist) => {
            if context.is_plus && !artist.is_accessible_by(&user).await? {
                return Ok(forbidden());
            }
            let resource = artist_resource(&artist, &context).await?;
            (Some(artist.id), Some(resource))
        }
        Embeddable::Playlist(playlist) => {
            let mut owners = playlists::owners(std::slice::from_ref(&playlist.id)).await?;
            let Some(owner) = owners.remove(&playlist.id) else {
                return Ok(server_error());
            };
            let collaborators = embeds::playlist_collaborator_ids(&playlist.id).await?;
            if owner.id != user_id && !collaborators.contains(&user_id) {
                return Ok(forbidden());
            }
            let has_collaborators = !collaborators.is_empty();
            let resource =
                playlist_resource(&playlist, &owner, has_collaborators, &context).await?;
            (Some(playlist.id), Some(resource))
        }
        Embeddable::Favorites => {
            let resource = object([
                ("type", Value::from("favorites")),
                ("owner_name", Value::from(user.name.as_str())),
            ]);
            (None, Some(resource))
        }
    };

    // PHP stores the embed before its resource fails on a missing relation.
    let embed = embeds::first_or_create(embeddable_type, stored_id.as_deref(), user_id).await?;
    let Some(resource) = resource else {
        return Ok(server_error());
    };

    let status = if embed.was_recently_created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    let body = object([
        ("type", Value::from("embeds")),
        ("id", Value::from(embed.id)),
        ("embeddable_type", Value::from(embeddable_type.value())),
        ("embeddable_id", Value::from(stored_id)),
        ("user_id", Value::from(user.public_id.as_deref())),
        ("embeddable", resource),
    ]);
    Ok(php_json_response(status, &body))
}

/// `EmbedController::getPayload`, open to guests. `SubstituteBindings` answers a missing embed
/// before `embeds.enabled` runs. The payload is what the embed's owner may access.
pub async fn show(
    koel: Section<KoelGlobals>,
    profile: Section<ProfileConfig>,
    config: Section<EmbedConfig>,
    request: Request,
) -> laravel::Result<Response> {
    let embed_id = request.route("embed").unwrap_or_default();
    let encrypted_options = request.route("options").unwrap_or_default();
    let Some(embed) = embeds::find(embed_id).await? else {
        return Ok(exception_response(
            StatusCode::NOT_FOUND,
            &format!("No query results for model [App\\Models\\Embed] {embed_id}"),
        ));
    };
    if !config.enabled {
        return Ok(not_found());
    }

    let (Some(embeddable_type), Some(owner)) = (
        EmbeddableType::from_value(&embed.embeddable_type),
        user::find_embed_owner(embed.user_id).await?,
    ) else {
        return Ok(server_error());
    };
    let embeddable_id = embed.embeddable_id.as_deref().unwrap_or_default();
    let Some(embeddable) = find_embeddable(embeddable_type, embeddable_id).await? else {
        return Ok(not_found());
    };
    let is_plus = is_plus().await?;
    if !can_embed(&embeddable, &owner, is_plus).await? {
        return Ok(not_found());
    }

    let Some(stored_options) = decrypt_options(encrypted_options) else {
        // `UnreadableEmbedOptionsException::render()`.
        let body = object([("message", Value::from("Not found."))]);
        return Ok(php_json_response(StatusCode::NOT_FOUND, &body));
    };
    let Some(options) = EmbedOptions::from_stored(&stored_options, is_plus) else {
        return Ok(server_error());
    };
    let theme = if is_plus {
        theme::find_of_user(&options.theme, owner.id).await?
    } else {
        None
    };

    let context = ResourceContext {
        user: &owner,
        is_plus,
        musicbrainz: config.musicbrainz,
        koel: &koel,
        profile: &profile,
    };
    let playables = Playables {
        owner: &owner,
        is_plus,
    };
    let playables = match &embeddable {
        Embeddable::Song(song) => playables.of_song(&song.id).await?,
        Embeddable::Album(album) => playables.of_album(&album.id).await?,
        Embeddable::Artist(artist) => playables.of_artist(&artist.id).await?,
        Embeddable::Playlist(playlist) => {
            // `PlaylistResource` reads these even though the payload leaves them out: an unknown
            // unit or order fails.
            playlist.smart_playlist_limit()?;
            playlist.smart_order()?;
            playables.of_playlist(playlist).await?
        }
        Embeddable::Favorites => playables.of_favorites().await?,
    };

    let app_config = laravel::config();
    let streams = StreamUrls {
        embed_id: &embed.id,
        encrypted_options,
        expires: laravel::now().timestamp().as_second() + STREAM_URL_LIFETIME,
        app_key: app_config.app.key.as_deref().unwrap_or_default(),
    };
    let songs: Option<Vec<Value>> = playables
        .iter()
        .map(|song| context.embedded_song(song, &streams))
        .collect();
    let (Some(resource), Some(songs)) = (context.embedded_resource(&embeddable, &streams), songs)
    else {
        return Ok(server_error());
    };

    let body = object([
        (
            "embed",
            object([
                ("type", Value::from("embeds")),
                ("id", Value::from(embed.id)),
                ("embeddable_type", Value::from(embeddable_type.value())),
                ("embeddable_id", Value::from(embed.embeddable_id)),
                ("embeddable", resource),
                ("playables", Value::Array(songs)),
            ]),
        ),
        (
            "options",
            object([
                ("type", Value::from("embed-options")),
                ("theme", Value::from(options.theme)),
                ("layout", Value::from(options.layout)),
                ("preview", Value::Bool(options.preview)),
            ]),
        ),
        (
            "theme",
            theme.map_or(Value::Null, |theme| context.theme_resource(&theme)),
        ),
    ]);
    Ok(php_json_response(StatusCode::OK, &body))
}

/// The `embed` ability of each embeddable's policy.
async fn can_embed(
    embeddable: &Embeddable,
    user: &EmbedOwner,
    is_plus: bool,
) -> laravel::Result<bool> {
    if user::role(user.id).await? == "guest" {
        return Ok(false);
    }
    match embeddable {
        Embeddable::Song(song) => Ok(!is_plus || song.is_accessible_by(user).await?),
        Embeddable::Album(album) => Ok(!is_plus || album.is_accessible_by(user).await?),
        Embeddable::Artist(artist) => Ok(!is_plus || artist.is_accessible_by(user).await?),
        Embeddable::Playlist(playlist) => {
            let owners = playlists::owners(std::slice::from_ref(&playlist.id)).await?;
            let Some(owner) = owners.get(&playlist.id) else {
                return Err(laravel::Error::msg("Playlist has no owner"));
            };
            Ok(owner.id == user.id
                || embeds::playlist_collaborator_ids(&playlist.id)
                    .await?
                    .contains(&user.id))
        }
        Embeddable::Favorites => Ok(true),
    }
}

/// The options a payload is asked with.
struct EmbedOptions {
    theme: String,
    layout: String,
    preview: bool,
}

/// The array `EmbedOptions::encrypt()` encrypted, `None` for anything else.
fn decrypt_options(encrypted: &str) -> Option<php::Value> {
    let serialized = laravel::crypt::decrypt_string(encrypted).ok()?;
    php::unserialize(serialized.as_bytes())
        .ok()
        .filter(|options| options.as_array().is_some())
}

impl EmbedOptions {
    /// `EmbedOptions::fromEncrypted()`, whose theme and preview only Koel Plus customizes. `None`
    /// for a value of another type, on which PHP fails.
    fn from_stored(stored: &php::Value, is_plus: bool) -> Option<Self> {
        let string = |key: &str, default: &str| match stored.get(key) {
            None => Some(default.to_owned()),
            Some(value) => value.as_str().map(str::to_owned),
        };
        let theme = string("theme", DEFAULT_THEME)?;
        let layout = string("layout", DEFAULT_LAYOUT)?;
        let preview = match stored.get("preview") {
            None => false,
            Some(php::Value::Bool(preview)) => *preview,
            Some(_) => return None,
        };

        Some(if is_plus {
            Self {
                theme,
                layout,
                preview,
            }
        } else {
            Self {
                theme: DEFAULT_THEME.to_owned(),
                layout,
                preview: false,
            }
        })
    }
}

/// What the signed stream URLs of an embed's songs share.
struct StreamUrls<'a> {
    embed_id: &'a str,
    encrypted_options: &'a str,
    expires: i64,
    /// Never empty: the options were decrypted with it.
    app_key: &'a str,
}

impl StreamUrls<'_> {
    /// `URL::temporarySignedRoute('embeds.stream')`. The options need no encoding: those that
    /// decrypt are base64 of ASCII, and Laravel leaves `=` as it is in a path.
    fn url(&self, song_id: &str) -> String {
        let url = laravel::url::to(&format!(
            "embeds/{}/stream/{song_id}/{}?expires={}",
            self.embed_id, self.encrypted_options, self.expires
        ));
        let signature = user::hmac_sha256(self.app_key.as_bytes(), url.as_bytes());
        format!("{url}&signature={}", hex::encode(signature))
    }
}

async fn find_embeddable(
    embeddable_type: EmbeddableType,
    id: &str,
) -> laravel::Result<Option<Embeddable>> {
    Ok(match embeddable_type {
        EmbeddableType::Playable => embeds::find_song(id)
            .await?
            .map(|song| Embeddable::Song(Box::new(song))),
        EmbeddableType::Album => embeds::find_album(id).await?.map(Embeddable::Album),
        EmbeddableType::Artist => embeds::find_artist(id).await?.map(Embeddable::Artist),
        EmbeddableType::Playlist => playlists::find(id).await?.map(Embeddable::Playlist),
        EmbeddableType::Favorites => Some(Embeddable::Favorites),
    })
}

/// A field and its message.
type FieldError = (&'static str, &'static str);

/// `ResolveEmbedRequest`: `embeddable_id` is a string every type but `favorites` requires. A
/// failed `required` stops the field's other rules, so each field has one message at most.
fn validated(
    id: Option<Value>,
    embeddable_type: Option<Value>,
) -> Result<(EmbeddableType, Option<String>), Vec<FieldError>> {
    let is_empty = |value: &Option<Value>| match value {
        None | Some(Value::Null) => true,
        Some(Value::Object(items)) => items.is_empty(),
        Some(_) => false,
    };
    let known_type = embeddable_type
        .as_ref()
        .and_then(Value::as_str)
        .and_then(EmbeddableType::from_value);

    let mut errors = Vec::new();
    if known_type != Some(EmbeddableType::Favorites) && is_empty(&id) {
        errors.push(("embeddable_id", "The embeddable id field is required."));
    } else if !matches!(id, None | Some(Value::Null | Value::String(_))) {
        errors.push(("embeddable_id", "The embeddable id must be a string."));
    }
    if is_empty(&embeddable_type) {
        errors.push(("embeddable_type", "The embeddable type field is required."));
    } else if known_type.is_none() {
        errors.push((
            "embeddable_type",
            "The selected embeddable type is invalid.",
        ));
    }

    match known_type {
        Some(known_type) if errors.is_empty() => Ok((
            known_type,
            id.as_ref().and_then(Value::as_str).map(str::to_owned),
        )),
        _ => Err(errors),
    }
}

/// `SongResource::toArray()` outside the embed payload. The repository finds the song without the
/// user's context, so its favorite, rating, play count and hidden state are the empty ones.
/// `None` when a song has no owner, on which PHP fails.
async fn song_resource(
    song: &Song,
    context: &ResourceContext<'_>,
) -> laravel::Result<Option<Value>> {
    let episode = song.episode();
    let genre = embeds::genre_of_song(&song.id).await?;
    let small_cover = song
        .album_small_cover
        .as_deref()
        .filter(|cover| php_truthy_str(cover))
        .or(song.album_cover.as_deref());

    let Value::Object(mut fields) = object([
        (
            "type",
            Value::from(if episode.is_some() {
                "episodes"
            } else {
                "songs"
            }),
        ),
        ("id", Value::from(song.id.as_str())),
        ("title", Value::from(song.title())),
        ("title_sort", Value::from(song.title_sort.as_str())),
        ("lyrics", Value::from(song.lyrics())),
        ("album_id", Value::from(song.album_id.as_deref())),
        ("album_name", Value::from(song.album_name.as_deref())),
        ("artist_id", Value::from(song.artist_id.as_deref())),
        ("artist_name", Value::from(song.artist_name())),
        (
            "album_artist_id",
            Value::from(song.album_artist_id.as_deref()),
        ),
        ("album_artist_name", Value::from(song.album_artist_name())),
        ("album_cover", context.image(song.album_cover.as_deref())),
        ("album_small_cover", context.image(small_cover)),
        ("length", Value::from(song.length)),
        ("liked", Value::Null),
        ("favorite", Value::Null),
        ("rating", Value::from(0)),
        ("play_count", Value::from(0)),
        ("track", Value::from(song.track)),
        ("track_label", Value::from(song.track_label.as_deref())),
        ("disc", Value::from(song.disc)),
        ("genre", Value::from(genre)),
        ("year", Value::from(song.year)),
        ("is_public", Value::Bool(song.is_public)),
        ("created_at", json_date(song.created_at)),
    ]) else {
        return Ok(None);
    };
    let mut add = |key: &str, value: Value| {
        fields.insert(key.to_owned(), value);
    };

    if context.musicbrainz {
        add("mbid", Value::from(song.mbid.as_deref()));
    }
    if context.is_plus {
        add("loudness", Value::from(song.loudness));
        add("true_peak", Value::from(song.true_peak));
        add("hidden", Value::Bool(false));
    }

    if let Some(episode) = episode {
        add("episode_description", Value::from(episode.description));
        add("episode_link", Value::from(episode.link));
        add("episode_image", Value::from(episode.image));
        add("podcast_id", Value::from(episode.podcast_id));
        add("podcast_title", Value::from(episode.podcast_title));
        add("podcast_author", Value::from(episode.podcast_author));
    } else {
        let Some(owner_id) = song.owner_id else {
            return Ok(None);
        };
        add("owner_id", Value::from(song.owner_public_id.as_deref()));
        add("file_size", Value::from(song.file_size));
        add(
            "is_external",
            Value::Bool(context.is_plus && owner_id != context.user.id),
        );
    }
    Ok(Some(Value::Object(fields)))
}

/// `AlbumResource::toArray()` outside the embed payload, for an album found without the user's
/// context. `None` when the album has no artist, on which PHP fails.
async fn album_resource(
    album: &Album,
    context: &ResourceContext<'_>,
) -> laravel::Result<Option<Value>> {
    let Some(artist_id) = album.artist_id.as_deref() else {
        return Ok(None);
    };
    let small_cover = album
        .small_cover
        .as_deref()
        .filter(|cover| php_truthy_str(cover))
        .unwrap_or(&album.cover);
    let can_edit = context.can_edit(album.is_standard(), album.user_id).await?;

    let mut fields = vec![
        ("type", Value::from("albums")),
        ("id", Value::from(album.id.as_str())),
        ("name", Value::from(album.name())),
        ("artist_id", Value::from(artist_id)),
        ("artist_name", Value::from(album.artist_name())),
        ("cover", context.image(Some(&album.cover))),
        ("small_cover", context.image(Some(small_cover))),
        ("created_at", json_date(album.created_at)),
    ];
    if context.musicbrainz {
        fields.push(("mbid", Value::from(album.mbid.as_deref())));
    }
    fields.extend([
        ("year", Value::from(album.year)),
        ("description", Value::from(album.description.as_deref())),
        ("is_external", context.is_external(album.user_id)),
        ("favorite", Value::Null),
        ("length", Value::from(0)),
        ("rating", Value::from(0)),
        ("permissions", object([("edit", Value::Bool(can_edit))])),
    ]);
    Ok(Some(object(fields)))
}

/// `ArtistResource::toArray()` outside the embed payload, for an artist found without the user's
/// context.
async fn artist_resource(artist: &Artist, context: &ResourceContext<'_>) -> laravel::Result<Value> {
    let can_edit = context
        .can_edit(artist.is_standard(), artist.user_id)
        .await?;

    let mut fields = vec![
        ("type", Value::from("artists")),
        ("id", Value::from(artist.id.as_str())),
        ("name", Value::from(artist.name())),
        ("image", context.image(artist.image.as_deref())),
        ("album_cover", Value::Null),
        ("description", Value::from(artist.description.as_deref())),
        ("created_at", json_date(artist.created_at)),
    ];
    if context.musicbrainz {
        fields.push(("mbid", Value::from(artist.mbid.as_deref())));
    }
    fields.extend([
        ("is_external", context.is_external(artist.user_id)),
        ("favorite", Value::Null),
        ("rating", Value::from(0)),
        ("permissions", object([("edit", Value::Bool(can_edit))])),
    ]);
    Ok(object(fields))
}

/// `PlaylistResource::toArray()` outside the embed payload.
async fn playlist_resource(
    playlist: &Playlist,
    owner: &Owner,
    has_collaborators: bool,
    context: &ResourceContext<'_>,
) -> laravel::Result<Value> {
    let user_id = context.user.id;
    let folder_id = playlists::folder_ids_of_user(std::slice::from_ref(&playlist.id), user_id)
        .await?
        .remove(&playlist.id);
    let rule_groups = playlist.rule_groups();
    let is_smart = Playlist::is_smart(rule_groups.as_ref());
    let is_collaborative = !is_smart && context.is_plus && has_collaborators;
    let owned_by_user = Value::Bool(owner.id == user_id);

    Ok(object([
        ("type", Value::from("playlists")),
        ("id", Value::from(playlist.id.as_str())),
        ("name", Value::from(playlist.name.as_str())),
        ("description", Value::from(playlist.description.as_str())),
        ("folder_id", Value::from(folder_id)),
        ("user_id", Value::from(owner.public_id.as_deref())),
        ("owner_id", Value::from(owner.public_id.as_deref())),
        ("is_smart", Value::Bool(is_smart)),
        ("is_collaborative", Value::Bool(is_collaborative)),
        ("rules", rule_groups.unwrap_or(Value::Null)),
        ("limit", playlist.smart_playlist_limit()?),
        ("order", playlist.smart_order()?),
        ("cover", context.image(playlist.cover.as_deref())),
        ("created_at", json_date(playlist.created_at)),
        (
            "permissions",
            object([("edit", owned_by_user.clone()), ("delete", owned_by_user)]),
        ),
    ]))
}

impl ResourceContext<'_> {
    /// The embeddable's resource in an embed's payload, which leaves out most fields. `None` when
    /// PHP fails on a missing relation.
    fn embedded_resource(
        &self,
        embeddable: &Embeddable,
        streams: &StreamUrls<'_>,
    ) -> Option<Value> {
        Some(match embeddable {
            Embeddable::Song(song) => self.embedded_song(song, streams)?,
            Embeddable::Album(album) => {
                let small_cover = album.small_cover.as_deref();
                object([
                    ("type", Value::from("albums")),
                    ("id", Value::from(album.id.as_str())),
                    ("name", Value::from(album.name())),
                    ("artist_id", Value::from(album.artist_id.as_deref()?)),
                    ("artist_name", Value::from(album.artist_name())),
                    ("cover", self.image(Some(&album.cover))),
                    (
                        "small_cover",
                        self.small_cover(small_cover, Some(&album.cover)),
                    ),
                    ("year", Value::from(album.year)),
                ])
            }
            Embeddable::Artist(artist) => object([
                ("type", Value::from("artists")),
                ("id", Value::from(artist.id.as_str())),
                ("name", Value::from(artist.name())),
                ("image", self.image(artist.image.as_deref())),
                ("album_cover", Value::Null),
            ]),
            Embeddable::Playlist(playlist) => object([
                ("type", Value::from("playlists")),
                ("id", Value::from(playlist.id.as_str())),
                ("name", Value::from(playlist.name.as_str())),
                ("description", Value::from(playlist.description.as_str())),
                ("cover", self.image(playlist.cover.as_deref())),
            ]),
            Embeddable::Favorites => object([
                ("type", Value::from("favorites")),
                ("owner_name", Value::from(self.user.name.as_str())),
            ]),
        })
    }

    /// `SongResource::toArray()` in an embed's payload. `None` when a song has no owner, on which
    /// PHP fails.
    fn embedded_song(&self, song: &Song, streams: &StreamUrls<'_>) -> Option<Value> {
        let episode = song.episode();
        if episode.is_none() && song.owner_id.is_none() {
            return None;
        }

        let kind = if episode.is_some() {
            "episodes"
        } else {
            "songs"
        };
        let cover = song.album_cover.as_deref();
        let mut fields = vec![
            ("type", Value::from(kind)),
            ("id", Value::from(song.id.as_str())),
            ("title", Value::from(song.title())),
            ("title_sort", Value::from(song.title_sort.as_str())),
            ("album_name", Value::from(song.album_name.as_deref())),
            ("artist_name", Value::from(song.artist_name())),
            ("album_cover", self.image(cover)),
            (
                "album_small_cover",
                self.small_cover(song.album_small_cover.as_deref(), cover),
            ),
            ("length", Value::from(song.length)),
            ("track", Value::from(song.track)),
            ("track_label", Value::from(song.track_label.as_deref())),
        ];
        if self.is_plus {
            fields.push(("loudness", Value::from(song.loudness)));
            fields.push(("true_peak", Value::from(song.true_peak)));
        }
        fields.push(("embed_stream_url", Value::from(streams.url(&song.id))));
        if let Some(episode) = episode {
            fields.extend([
                ("episode_link", Value::from(episode.link)),
                ("episode_image", Value::from(episode.image)),
                ("podcast_title", Value::from(episode.podcast_title)),
                ("podcast_author", Value::from(episode.podcast_author)),
            ]);
        }
        Some(object(fields))
    }

    /// `ThemeResource::toArray()`.
    fn theme_resource(&self, theme: &Theme) -> Value {
        let properties = theme.properties();
        let bg_image = match self.image(Some(&properties.bg_image)) {
            Value::String(url) => format!("url(\"{url}\")"),
            _ => String::new(),
        };
        let font_size = if properties.font_size == 0.0 {
            "13.0px".to_owned()
        } else {
            format!("{}px", php_float_string(properties.font_size))
        };
        let thumbnail = match self.image(theme.thumbnail.as_deref()) {
            Value::Null => Value::from(""),
            url => url,
        };

        object([
            ("type", Value::from("themes")),
            ("id", Value::from(theme.id.as_str())),
            ("name", Value::from(theme.name.as_str())),
            ("thumbnail_color", Value::from(properties.bg_color.as_str())),
            ("thumbnail_image", thumbnail),
            (
                "properties",
                object([
                    ("--color-fg", Value::from(properties.fg_color)),
                    ("--color-bg", Value::from(properties.bg_color)),
                    ("--bg-image", Value::from(bg_image)),
                    ("--color-highlight", Value::from(properties.highlight_color)),
                    ("--font-family", Value::from(properties.font_family)),
                    ("--font-size", Value::from(font_size)),
                ]),
            ),
            ("is_custom", Value::Bool(true)),
        ])
    }

    /// `image_storage_url($small_cover ?: $cover)`.
    fn small_cover(&self, small_cover: Option<&str>, cover: Option<&str>) -> Value {
        self.image(small_cover.filter(|name| php_truthy_str(name)).or(cover))
    }

    /// `AlbumPolicy::edit()` and `ArtistPolicy::edit()`.
    async fn can_edit(&self, is_standard: bool, owner_id: Option<i64>) -> laravel::Result<bool> {
        if !is_standard {
            return Ok(false);
        }
        let can_manage_songs = user::has_permission_to(self.user.id, MANAGE_SONGS).await?;
        Ok(if self.is_plus {
            owner_id == Some(self.user.id)
        } else {
            can_manage_songs
        })
    }

    fn is_external(&self, owner_id: Option<i64>) -> Value {
        Value::Bool(self.is_plus && owner_id != Some(self.user.id))
    }

    /// `image_storage_url()`: the images disk's URL when one is set, as its local adapter joins
    /// it, otherwise `static_url()` of the image storage directory.
    fn image(&self, file_name: Option<&str>) -> Value {
        let Some(file_name) = file_name.filter(|name| php_truthy_str(name)) else {
            return Value::Null;
        };
        let disk_url = self.profile.image_storage_url.as_deref();
        Value::from(match disk_url.filter(|url| php_truthy_str(url)) {
            Some(url) => format!(
                "{}/{}",
                url.trim_end_matches('/'),
                file_name.trim_start_matches('/')
            ),
            None => static_url(
                &self.koel.cdn_url,
                &format!("{}/{file_name}", self.profile.image_storage_dir),
            ),
        })
    }
}

/// Koel's `static_url()`: the CDN when one is set, otherwise `asset()`.
fn static_url(cdn_url: &str, name: &str) -> String {
    let cdn_url = cdn_url.trim_matches(['/', ' ']);
    if cdn_url.is_empty() {
        laravel::url::to(name)
    } else {
        format!("{cdn_url}/{}", name.trim_start_matches('/').trim())
    }
}

fn object<'a>(fields: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

/// `$request->input($field)`, `None` when the field is absent. An array comes as an object.
/// `wrapped_input()` alone answers alike for a scalar and a list of one.
fn present_input(request: &Request, field: &str) -> Option<Value> {
    let mut input = wrapped_input(request, field);
    match input_is_array(request, field) {
        Some(true) => Some(Value::Object(input)),
        None if input.is_empty() => None,
        _ => Some(input.remove("0").unwrap_or_default()),
    }
}

/// Whether the field is an array, `None` when it is absent. The body's field wins over the query
/// string's.
fn input_is_array(request: &Request, field: &str) -> Option<bool> {
    let content_type = request.header("content-type").unwrap_or_default();
    let body = request
        .content()
        .map(|bytes| bytes.as_ref())
        .unwrap_or_default();

    let from_body = if content_type.contains("/json") || content_type.contains("+json") {
        serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|input| input.get(field).map(|v| v.is_array() || v.is_object()))
    } else if content_type
        .to_ascii_lowercase()
        .starts_with("application/x-www-form-urlencoded")
    {
        last_field_is_array(&String::from_utf8_lossy(body), field)
    } else {
        None
    };

    from_body.or_else(|| last_field_is_array(request.uri().query().unwrap_or_default(), field))
}

/// Whether the last `field` of URL-encoded input is a `field[…]`, `None` when it has no `field`.
fn last_field_is_array(input: &str, field: &str) -> Option<bool> {
    input.rsplit('&').find_map(|pair| {
        let name = pair.split('=').next().unwrap_or_default();
        let name = name
            .replace("%5B", "[")
            .replace("%5b", "[")
            .replace("%5D", "]")
            .replace("%5d", "]");
        match name.strip_prefix(field)? {
            "" => Some(false),
            rest => (rest.starts_with('[') && rest.contains(']')).then_some(true),
        }
    })
}

/// `LicenseService::isPlus()`, as `activate_license` checks it: whether the latest license is
/// valid, asking the license API when its status is not cached.
async fn is_plus() -> laravel::Result<bool> {
    let Some(license) = license::latest().await? else {
        return Ok(false);
    };
    if let Some(is_valid) = license::cached_status(license.id).await? {
        return Ok(is_valid);
    }

    let Ok(serialized_key) = license.decrypt_key() else {
        license::cache_status(license.id, false, STATUS_CACHE_TTL).await?;
        return Ok(false);
    };
    let (key, instance_id) = match license.credentials(&serialized_key) {
        Ok(credentials) => credentials,
        Err(error) => {
            laravel::report(error);
            return Ok(false);
        }
    };

    let validation = client::post(VALIDATE_LICENSE_URL)
        .header("accept", "application/json")
        .form([
            ("license_key", key.as_str()),
            ("instance_id", instance_id.as_str()),
        ])
        .ensure_successful()
        .await;
    let response = match validation {
        Ok(response) => response,
        Err(client::Error::Status(response)) if matches!(response.status().as_u16(), 400 | 404) => {
            license::cache_status(license.id, false, STATUS_CACHE_TTL).await?;
            return Ok(false);
        }
        Err(error) => {
            laravel::report(error);
            license::cache_status(license.id, false, UNKNOWN_STATUS_CACHE_TTL).await?;
            return Ok(false);
        }
    };

    match store_validated(&response).await {
        Ok(license_id) => {
            license::cache_status(license_id, true, STATUS_CACHE_TTL).await?;
            Ok(true)
        }
        Err(error) => {
            laravel::report(error);
            Ok(false)
        }
    }
}

async fn store_validated(response: &client::Response) -> laravel::Result<i64> {
    license::update_or_create(&response.json()?).await
}

/// Laravel's `ValidationException` rendered as JSON, for one message per field.
fn validation_failed(errors: Vec<(&str, &str)>) -> Response {
    let first = errors.first().map_or("", |(_, message)| message);
    let message = if errors.len() > 1 {
        format!("{first} (and 1 more error)")
    } else {
        first.to_owned()
    };
    let errors: Map<String, Value> = errors
        .into_iter()
        .map(|(field, message)| (field.to_owned(), Value::from(vec![message])))
        .collect();
    let body = object([
        ("message", Value::from(message)),
        ("errors", Value::Object(errors)),
    ]);
    php_json_response(StatusCode::UNPROCESSABLE_ENTITY, &body)
}

/// Both `EnsureEmbedsEnabled` and `EmbeddableNotFoundException` leave the message empty.
fn not_found() -> Response {
    exception_response(StatusCode::NOT_FOUND, "")
}

fn forbidden() -> Response {
    exception_response(StatusCode::FORBIDDEN, "This action is unauthorized.")
}

fn server_error() -> Response {
    exception_response(StatusCode::INTERNAL_SERVER_ERROR, "Server Error")
}

/// Laravel's non-debug exception JSON, pretty-printed and with its slashes unescaped, which
/// `futago_laravel::json_api::model_not_found`'s compact body does not match byte for byte.
fn exception_response(status: StatusCode, message: &str) -> Response {
    let message = json_encode(&Value::from(message)).replace("\\/", "/");
    let body = format!("{{\n    \"message\": {message}\n}}");
    (status, body).with_header("content-type", "application/json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_validated_like_laravel() {
        const ID_REQUIRED: (&str, &str) = ("embeddable_id", "The embeddable id field is required.");
        const ID_STRING: (&str, &str) = ("embeddable_id", "The embeddable id must be a string.");
        const TYPE_REQUIRED: (&str, &str) =
            ("embeddable_type", "The embeddable type field is required.");
        const TYPE_INVALID: (&str, &str) = (
            "embeddable_type",
            "The selected embeddable type is invalid.",
        );

        let empty = || Value::Object(Map::new());
        let list = || object([("0", Value::from("favorites"))]);
        for (id, embeddable_type, expected) in [
            (None, None, vec![ID_REQUIRED, TYPE_REQUIRED]),
            (
                Some(empty()),
                Some(empty()),
                vec![ID_REQUIRED, TYPE_REQUIRED],
            ),
            (None, Some(list()), vec![ID_REQUIRED, TYPE_INVALID]),
            (
                Some(5.into()),
                Some("song".into()),
                vec![ID_STRING, TYPE_INVALID],
            ),
            (Some(Value::Null), Some("album".into()), vec![ID_REQUIRED]),
            (Some(empty()), Some("favorites".into()), vec![ID_STRING]),
            (Some("a".into()), Some("album".into()), vec![]),
            (None, Some("favorites".into()), vec![]),
        ] {
            let errors = validated(id, embeddable_type).err().unwrap_or_default();
            assert_eq!(errors, expected);
        }
    }
}
