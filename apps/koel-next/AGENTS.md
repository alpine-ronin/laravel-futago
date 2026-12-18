# koel-next

## Signed-in user

Koel authenticates with Sanctum tokens, not the session: replay signs in with
`Authorization: Bearer <user id>|futago-<user id>`, never with the `X-Futago-Identity` header.

- Read the signed-in user with `crate::http::guards::user_id(&request).await?`: `Some(id)` for a valid token whose
  user exists, `None` for a guest. Never use `futago_laravel::identity`.
- In tests, seed the user, then `app::testing::seed_sanctum_token(<user id>).await.unwrap()`, and send
  `.header("Authorization", "Bearer 1|futago-1")`. A forged token is `"Bearer 1|futago-2"`. Don't set
  `FUTAGO_IDENTITY_SECRET`.
- `song.play`, `radio.stream`, `songs.download` and `iTunes.viewSong` also accept the token in the `api_token` or `t`
  query parameter (`AuthServiceProvider`); the guard reads only the header, so extend it when porting those routes.
