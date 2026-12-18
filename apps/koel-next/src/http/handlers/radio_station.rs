use laravel::prelude::*;

use crate::http::handlers::playlist_folder_playlists;

/// `Route::apiResource('stations', RadioStationController::class)` under `radio` behind `auth`
/// and `radio.enabled` (on by default): `RadioStationController` has no `show` method, so PHP
/// answers a guest with Koel's unauthenticated body and a signed-in user with Laravel's
/// non-debug server error, without resolving the station.
pub async fn show(request: Request) -> laravel::Result<Response> {
    playlist_folder_playlists::show(request).await
}
