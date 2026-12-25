use laravel::http::Method;
use laravel::http::middleware::Throttle;
use laravel::prelude::*;

use crate::http::handlers::{
    accept_playlist_collaboration_invite, activate_license, album, album_songs, api, artist,
    artist_albums, artist_songs, change_password, confirm, confirm_email_change,
    confirmation_options, create_playlist_collaboration_token, disable,
    discard_all_duplicate_uploads, discard_duplicate_upload, disconnect_from_lastfm, embed,
    embed_options, enroll, equalizer_preset, excerpt_search, fetch_demo_credits,
    fetch_duplicate_uploads, fetch_subfolders, forgot_password, get_lastfm_authorization_url,
    get_one_time_token, listen_brainz_token, log_out_other_sessions, login, login_options,
    login_with_credentials, login_with_one_time_token, logout, move_favorite_songs, passkey,
    playlist, playlist_collaborator, playlist_folder, playlist_folder_playlist,
    playlist_folder_playlists, playlist_songs, presign_upload, profile, queue_state, radio_station,
    regenerate_recovery_codes, regenerate_subsonic_api_key, registration_options, reset_password,
    set_lastfm_session_key, theme, two_factor_challenge, update_ai_settings, update_branding,
    update_user_preference, update_you_tube_settings, user, user_invitation,
};

/// JSON API routes; Laravel serves them under `/api` in the stateless `api` middleware group.
pub fn routes(route: &mut Router) {
    route.get("/ping", api::show);
    route.put("/settings/ai", update_ai_settings::update);
    route.put("/settings/branding", update_branding::update);
    route.put("/settings/youtube", update_you_tube_settings::update);
    route.post("/albums", album::store);
    route.delete("/albums/{album}", album::destroy);
    route.post("/albums/{album}/songs", album_songs::store);
    route.get("/albums/{album}/songs/{song}", album_songs::show);
    // `AlbumSongController` lacks `update` just as it lacks `show`: both answer the same.
    route.on(
        &[Method::PUT, Method::PATCH],
        "/albums/{album}/songs/{song}",
        album_songs::show,
    );
    route.delete("/albums/{album}/songs/{song}", album_songs::destroy);
    route.post("/artists", artist::store);
    route.delete("/artists/{artist}", artist::destroy);
    // `ArtistAlbumController` lacks `store` just as it lacks `show`: both answer the same.
    route.post("/artists/{artist}/albums", artist_albums::show);
    route.get("/artists/{artist}/albums/{album}", artist_albums::show);
    // `ArtistAlbumController` lacks `update` just as it lacks `show`: both answer the same.
    route.on(
        &[Method::PUT, Method::PATCH],
        "/artists/{artist}/albums/{album}",
        artist_albums::show,
    );
    route.delete("/artists/{artist}/albums/{album}", artist_albums::destroy);
    // `ArtistSongController` lacks `store` just as it lacks `show`: both answer the same.
    route.post("/artists/{artist}/songs", artist_songs::show);
    route.get("/artists/{artist}/songs/{song}", artist_songs::show);
    // `ArtistSongController` lacks `update` just as it lacks `show`: both answer the same.
    route.on(
        &[Method::PUT, Method::PATCH],
        "/artists/{artist}/songs/{song}",
        artist_songs::show,
    );
    route.delete("/artists/{artist}/songs/{song}", artist_songs::destroy);
    route.post("/songs", api::store);
    route.get("/me", profile::show);
    route.put("/me", profile::update);
    // Outside PHP's `auth` group; shares its `throttle:10,1` count with `/forgot-password`.
    route
        .post("/me", login_with_credentials::store)
        .middleware(Throttle::per_minute(10));
    route
        .delete("/me", logout::destroy)
        .middleware(Throttle::per_minute(10));
    route
        .post("/me/otp", login_with_one_time_token::store)
        .middleware(Throttle::per_minute(10));
    route
        .post("/me/two-factor-challenge", two_factor_challenge::store)
        .middleware(Throttle::per_minute(10));
    route
        .get("/me/passkey-login-options", login_options::show)
        .middleware(Throttle::per_minute(10));
    route
        .post("/me/passkey-login", login::store)
        .middleware(Throttle::per_minute(10));
    route.put("/me/password", change_password::update);
    route.get("/one-time-token", get_one_time_token::show);
    route.delete("/me/sessions/others", log_out_other_sessions::destroy);
    route.post(
        "/me/subsonic-api-key/regenerate",
        regenerate_subsonic_api_key::store,
    );
    route.get("/user", user::index);
    route.post("/user", user::store);
    route.on(&[Method::PUT, Method::PATCH], "/user/{user}", user::update);
    route.delete("/user/{user}", user::destroy);
    route.get("/users", user::index);
    route.post("/users", user::store);
    route.on(&[Method::PUT, Method::PATCH], "/users/{user}", user::update);
    route.delete("/users/{user}", user::destroy);
    route.post("/me/two-factor", enroll::store);
    route.post("/me/two-factor/confirm", confirm::store);
    route.delete("/me/two-factor", disable::destroy);
    route.post(
        "/me/two-factor/recovery-codes",
        regenerate_recovery_codes::store,
    );
    route.patch("/me/preferences", update_user_preference::update);
    route.post("/me/equalizer-presets", equalizer_preset::store);
    route.delete("/me/equalizer-presets/{id}", equalizer_preset::destroy);
    route.get("/me/passkeys", passkey::index);
    route.post("/me/passkeys", passkey::store);
    route.delete("/me/passkeys/{passkey}", passkey::destroy);
    route.get(
        "/me/passkeys/confirmation-options",
        confirmation_options::show,
    );
    route.post(
        "/me/passkeys/registration-options",
        registration_options::store,
    );
    route.get("/playlist-folders", playlist_folder::index);
    route.post("/playlist-folders", playlist_folder::store);
    route.get("/playlist-folders/{playlist_folder}", playlist_folder::show);
    route.on(
        &[Method::PUT, Method::PATCH],
        "/playlist-folders/{playlist_folder}",
        playlist_folder::update,
    );
    route.delete(
        "/playlist-folders/{playlist_folder}",
        playlist_folder::destroy,
    );
    route.get(
        "/playlist-folders/{playlist_folder}/playlists",
        playlist_folder_playlists::index,
    );
    route.post(
        "/playlist-folders/{playlist_folder}/playlists",
        playlist_folder_playlist::store,
    );
    route.delete(
        "/playlist-folders/{playlist_folder}/playlists",
        playlist_folder_playlist::destroy,
    );
    route.get(
        "/playlist-folders/{playlist_folder}/playlists/{playlist}",
        playlist_folder_playlists::show,
    );
    // `PlaylistFolderPlaylistController` lacks `update` just as it lacks `show`: both answer the
    // same.
    route.on(
        &[Method::PUT, Method::PATCH],
        "/playlist-folders/{playlist_folder}/playlists/{playlist}",
        playlist_folder_playlists::show,
    );
    route.get("/playlists", playlist::index);
    route.get("/playlists/{playlist}", playlist::show);
    route.on(
        &[Method::PUT, Method::PATCH],
        "/playlists/{playlist}",
        playlist::update,
    );
    route.delete("/playlists/{playlist}", playlist::destroy);
    route.get(
        "/playlists/{playlist}/collaborators",
        playlist_collaborator::index,
    );
    route.post(
        "/playlists/{playlist}/collaborators/invite",
        create_playlist_collaboration_token::store,
    );
    route.post(
        "/playlists/collaborators/accept",
        accept_playlist_collaboration_invite::store,
    );
    route.get("/playlists/{playlist}/songs/{song}", playlist_songs::show);
    // `PlaylistSongController` lacks `update` just as it lacks `show`: both answer the same.
    route.on(
        &[Method::PUT, Method::PATCH],
        "/playlists/{playlist}/songs/{song}",
        playlist_songs::show,
    );
    route.post("/favorites/move", move_favorite_songs::store);
    route.put("/queue/state", queue_state::update);
    route.get("/radio/stations/{station}", radio_station::show);
    route.get("/demo/credits", fetch_demo_credits::show);
    route.post("/upload/presign", presign_upload::store);
    route.get("/duplicate-uploads", fetch_duplicate_uploads::index);
    route.delete("/duplicate-uploads", discard_all_duplicate_uploads::destroy);
    route.delete(
        "/duplicate-uploads/{duplicateUpload}",
        discard_duplicate_upload::destroy,
    );
    route.get("/themes", theme::index);
    route.post("/themes", theme::store);
    route.delete("/themes/{theme}", theme::destroy);
    // PHP excludes `update` from the `themes` resource: its router answers 405.
    route.on(
        &[Method::PUT, Method::PATCH],
        "/themes/{theme}",
        api::update,
    );
    route.get("/browse/folders", fetch_subfolders::index);
    route.get("/search", excerpt_search::index);
    route
        .post("/forgot-password", forgot_password::store)
        .middleware(Throttle::per_minute(10));
    route
        .post("/reset-password", reset_password::store)
        .middleware(Throttle::per_minute(10));
    route
        .post("/email-change/confirm/{user}", confirm_email_change::store)
        .middleware(Throttle::per_minute(10));
    route.get("/invitations", user_invitation::show);
    route.post("/invitations", user_invitation::store);
    route.delete("/invitations", user_invitation::destroy);
    route
        .post("/invitations/accept", user_invitation::update)
        .middleware(Throttle::per_minute(10));
    route.get(
        "/lastfm/authorization-url",
        get_lastfm_authorization_url::show,
    );
    route.post("/lastfm/session-key", set_lastfm_session_key::store);
    route.delete("/lastfm/disconnect", disconnect_from_lastfm::destroy);
    route.post("/listenbrainz/token", listen_brainz_token::store);
    route.delete("/listenbrainz/token", listen_brainz_token::destroy);
    route.post("/licenses/activate", activate_license::store);
    route.post("/embeds/resolve", embed::store);
    // `throttle:60,1,embeds`: PHP's prefix keeps this count apart from the other throttles'.
    route
        .get("/embeds/{embed}/{options}", embed::show)
        .middleware(Throttle::per_minute(60).bucket("embeds"));
    route
        .post("/embed-options", embed_options::store)
        .middleware(Throttle::per_minute(60).bucket("embeds"));
}
