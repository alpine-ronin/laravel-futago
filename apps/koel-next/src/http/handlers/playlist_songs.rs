use laravel::prelude::*;

use crate::http::handlers::playlist_folder_playlists;

/// `Route::apiResource('playlists.songs', PlaylistSongController::class)->except('destroy')`
/// behind `auth`: `PlaylistSongController` has no `show` method, so PHP gives the same answer as
/// the playlist-folder playlist routes, Koel's unauthenticated body for a guest and Laravel's
/// non-debug server error otherwise, without resolving the playlist or the song.
pub async fn show(request: Request) -> laravel::Result<Response> {
    playlist_folder_playlists::show(request).await
}
