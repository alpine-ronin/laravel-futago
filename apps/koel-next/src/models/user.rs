use std::collections::HashMap;

use futago_laravel::json_api::json_date;
use laravel::db;
use serde_json::{Map, Value};

use super::playlist;

/// `Relation::getMorphClass()` of `App\Models\User`, which Koel's morph map leaves out.
const USER_MORPH_TYPE: &str = "App\\Models\\User";

/// The role `HasUserAttributes::role()` falls back to.
const DEFAULT_ROLE: &str = "user";

/// The columns `UserResource` reads for the signed-in user.
#[derive(db::FromRow)]
struct SignedInUserRow {
    name: String,
    email: String,
    avatar: Option<String>,
    preferences: Option<String>,
    invitation_token: Option<String>,
    sso_provider: Option<String>,
    sso_id: Option<String>,
    public_id: Option<String>,
    subsonic_api_key: Option<String>,
    password: Option<String>,
    two_factor: bool,
}

/// The signed-in user with its role and the abilities of its roles.
pub struct SignedInUser {
    pub name: String,
    pub email: String,
    pub avatar: Option<String>,
    pub preferences: Option<String>,
    pub invitation_token: Option<String>,
    pub sso_provider: Option<String>,
    pub sso_id: Option<String>,
    pub public_id: Option<String>,
    pub subsonic_api_key: Option<String>,
    pub password: Option<String>,
    pub two_factor: bool,
    pub role: String,
    pub abilities: Vec<String>,
}

/// A user of an organization, as `UserResource` shows it to another user.
#[derive(db::FromRow)]
pub struct OrganizationUser {
    pub id: i64,
    pub public_id: Option<String>,
    pub name: String,
    pub email: String,
    pub avatar: Option<String>,
    pub invitation_token: Option<String>,
    pub sso_provider: Option<String>,
    pub sso_id: Option<String>,
}

#[derive(db::FromRow)]
struct UserRole {
    user_id: i64,
    name: String,
}

/// The signed-in user, `None` when it no longer exists.
pub async fn signed_in(user_id: i64) -> laravel::Result<Option<SignedInUser>> {
    let Some(row) = db::query!(
        "SELECT name, email, avatar, preferences, invitation_token, sso_provider, sso_id, \
         public_id, subsonic_api_key, password, two_factor_confirmed_at IS NOT NULL AS two_factor \
         FROM users WHERE id = {user_id}"
    )
    .select_one_as::<SignedInUserRow>()
    .await?
    else {
        return Ok(None);
    };

    Ok(Some(SignedInUser {
        name: row.name,
        email: row.email,
        avatar: row.avatar,
        preferences: row.preferences,
        invitation_token: row.invitation_token,
        sso_provider: row.sso_provider,
        sso_id: row.sso_id,
        public_id: row.public_id,
        subsonic_api_key: row.subsonic_api_key,
        password: row.password,
        two_factor: row.two_factor,
        role: role(user_id).await?,
        abilities: abilities(user_id).await?,
    }))
}

/// The user's `organization_id`, `None` when the user no longer exists.
pub async fn organization_id(user_id: i64) -> laravel::Result<Option<String>> {
    db::query!("SELECT organization_id FROM users WHERE id = {user_id}")
        .select_one_as::<String>()
        .await
}

/// The user's `public_id`, `None` when it has none or no longer exists.
pub async fn public_id(user_id: i64) -> laravel::Result<Option<String>> {
    db::query!("SELECT public_id FROM users WHERE id = {user_id} AND public_id IS NOT NULL")
        .select_one_as::<String>()
        .await
}

/// The signed-in user as the owner of an embed.
#[derive(db::FromRow)]
pub struct EmbedOwner {
    pub id: i64,
    pub public_id: Option<String>,
    pub name: String,
    pub organization_id: String,
    preferences: Option<String>,
}

impl EmbedOwner {
    /// `User::shouldIncludePublicMedia()` of a user who is not a guest: the preference, true by
    /// default, through `FILTER_VALIDATE_BOOLEAN`.
    pub fn includes_public_media(&self) -> bool {
        let preferences: Value = self
            .preferences
            .as_deref()
            .and_then(|stored| serde_json::from_str(stored).ok())
            .unwrap_or(Value::Null);
        match preferences.get("include_public_media") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(include)) => *include,
            Some(Value::Number(number)) => number.as_f64() == Some(1.0),
            Some(Value::String(include)) => {
                let include = include.trim().to_ascii_lowercase();
                ["1", "true", "on", "yes"].contains(&include.as_str())
            }
            Some(_) => false,
        }
    }
}

/// The user as an embed's owner, `None` when it no longer exists.
pub async fn find_embed_owner(user_id: i64) -> laravel::Result<Option<EmbedOwner>> {
    db::query!(
        "SELECT id::bigint AS id, public_id, name, organization_id, preferences \
         FROM users WHERE id = {user_id}"
    )
    .select_one_as::<EmbedOwner>()
    .await
}

/// `UserRepository::getAllInOrganization()`: no `ORDER BY`, as in PHP.
pub async fn all_in_organization(organization_id: &str) -> laravel::Result<Vec<OrganizationUser>> {
    db::query!(
        "SELECT id, public_id, name, email, avatar, invitation_token, sso_provider, sso_id \
         FROM users WHERE organization_id = {organization_id}"
    )
    .select_as::<OrganizationUser>()
    .await
}

/// `HasUserAttributes::role()`: the user's sole Spatie role as `App\Enums\Acl\Role`.
pub async fn role(user_id: i64) -> laravel::Result<String> {
    let names = db::query!(
        "SELECT roles.name FROM roles \
         JOIN model_has_roles ON model_has_roles.role_id = roles.id \
         WHERE model_has_roles.model_type = {USER_MORPH_TYPE} AND model_has_roles.model_id = {user_id}"
    )
    .select_as::<String>()
    .await?;
    sole_role(names)
}

/// `HasUserAttributes::role()` from the user's role names: its sole role, `user` when it has
/// none or an unknown one. `sole()` fails on several roles.
pub fn sole_role(names: Vec<String>) -> laravel::Result<String> {
    match names.as_slice() {
        [name] if ["admin", "manager", DEFAULT_ROLE, "guest"].contains(&name.as_str()) => {
            Ok(name.clone())
        }
        [] | [_] => Ok(DEFAULT_ROLE.to_owned()),
        _ => Err(laravel::Error::msg(format!(
            "{} items were found.",
            names.len()
        ))),
    }
}

/// `Role::level()`.
pub fn role_level(role: &str) -> u8 {
    match role {
        "admin" => 3,
        "manager" => 2,
        "user" => 1,
        _ => 0,
    }
}

/// `getPermissionsViaRoles()->pluck('name')`: the permissions of the user's roles, sorted as
/// models, which compares their attributes from `id` on.
async fn abilities(user_id: i64) -> laravel::Result<Vec<String>> {
    db::query!(
        "SELECT permissions.name FROM permissions \
         JOIN role_has_permissions ON role_has_permissions.permission_id = permissions.id \
         JOIN model_has_roles ON model_has_roles.role_id = role_has_permissions.role_id \
         WHERE model_has_roles.model_type = {USER_MORPH_TYPE} AND model_has_roles.model_id = {user_id} \
         ORDER BY permissions.id"
    )
    .select_as::<String>()
    .await
}

/// Spatie's `hasPermissionTo($name)`: the `web` permission of that name, given directly or
/// through a role. A permission that does not exist fails as `PermissionDoesNotExist`.
pub async fn has_permission_to(user_id: i64, name: &str) -> laravel::Result<bool> {
    let Some(permission_id) =
        db::query!("SELECT id FROM permissions WHERE name = {name} AND guard_name = 'web' LIMIT 1")
            .select_one_as::<i64>()
            .await?
    else {
        return Err(laravel::Error::msg(format!(
            "There is no permission named `{name}` for guard `web`."
        )));
    };

    let granted = db::query!(
        "SELECT EXISTS ( \
             SELECT 1 FROM model_has_permissions \
             WHERE permission_id = {permission_id} AND model_type = {USER_MORPH_TYPE} \
             AND model_id = {user_id} \
         ) OR EXISTS ( \
             SELECT 1 FROM role_has_permissions \
             JOIN model_has_roles ON model_has_roles.role_id = role_has_permissions.role_id \
             WHERE role_has_permissions.permission_id = {permission_id} \
             AND model_has_roles.model_type = {USER_MORPH_TYPE} \
             AND model_has_roles.model_id = {user_id} \
         )"
    )
    .select_one_as::<bool>()
    .await?;
    Ok(granted.unwrap_or(false))
}

/// The role names of every user of the organization, loaded at once.
pub async fn roles_in_organization(
    organization_id: &str,
) -> laravel::Result<HashMap<i64, Vec<String>>> {
    let rows = db::query!(
        "SELECT users.id AS user_id, roles.name FROM roles \
         JOIN model_has_roles ON model_has_roles.role_id = roles.id \
         JOIN users ON users.id = model_has_roles.model_id \
         WHERE model_has_roles.model_type = {USER_MORPH_TYPE} \
         AND users.organization_id = {organization_id}"
    )
    .select_as::<UserRole>()
    .await?;

    let mut roles: HashMap<i64, Vec<String>> = HashMap::new();
    for row in rows {
        roles.entry(row.user_id).or_default().push(row.name);
    }
    Ok(roles)
}

/// `UserRepository::findOneByEmail()`: the id of the first user with that email.
pub async fn find_id_by_email(email: &str) -> laravel::Result<Option<i64>> {
    db::query!("SELECT id::bigint FROM users WHERE email = {email} LIMIT 1")
        .select_one_as::<i64>()
        .await
}

/// The user an email change link is for.
#[derive(db::FromRow)]
pub struct EmailChangeUser {
    pub id: i64,
    pub email: String,
    pub sso_provider: Option<String>,
    /// `EmailChangeService::latestRequestCacheKey()`, an MD5 PostgreSQL computes.
    pub latest_request_cache_key: String,
}

/// Route binding by `public_id`.
pub async fn find_for_email_change(public_id: &str) -> laravel::Result<Option<EmailChangeUser>> {
    db::query!(
        "SELECT id::bigint AS id, email, sso_provider, \
         md5('koel-hash:latest email change request.' || id) AS latest_request_cache_key \
         FROM users WHERE public_id = {public_id} LIMIT 1"
    )
    .select_one_as::<EmailChangeUser>()
    .await
}

/// `$user->update(['email' => $email])`, then the `updated` audit.
pub async fn change_email(
    user: &EmailChangeUser,
    email: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let id = user.id;
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE users SET email = {email}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
    )
    .update()
    .await?;

    let entry = AuditEntry {
        auditable_id: id.to_string(),
        old_values: audited_values([("email", Value::from(user.email.as_str()))]),
        new_values: audited_values([("email", Value::from(email))]),
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// The user a password reset is for.
#[derive(db::FromRow)]
pub struct PasswordResetUser {
    pub id: i64,
    pub name: String,
    pub email: String,
    /// `HasUserAttributes::isProspect()`, a truthy `invitation_token`.
    is_prospect: bool,
    invitation_accepted_at: Option<String>,
    /// `EmailChangeService::latestRequestCacheKey()`, an MD5 PostgreSQL computes.
    pub latest_email_change_cache_key: String,
}

/// `PasswordBroker::getUser()`.
pub async fn find_for_password_reset(email: &str) -> laravel::Result<Option<PasswordResetUser>> {
    db::query!(
        "SELECT id::bigint AS id, name, email, \
         COALESCE(invitation_token NOT IN ('', '0'), false) AS is_prospect, \
         invitation_accepted_at::text AS invitation_accepted_at, \
         md5('koel-hash:latest email change request.' || id) AS latest_email_change_cache_key \
         FROM users WHERE email = {email} LIMIT 1"
    )
    .select_one_as::<PasswordResetUser>()
    .await
}

/// Saves the user's new password, a prospect accepting its invitation, then the `updated` audit,
/// which `User::$auditExclude` leaves empty but for `invitation_accepted_at`.
pub async fn reset_password(
    user: &PasswordResetUser,
    hashed_password: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let id = user.id;
    let now = laravel::now().timestamp();
    let seconds = now.as_second();
    let (old_values, new_values) = if user.is_prospect {
        db::query!(
            "UPDATE users SET password = {hashed_password}, invitation_token = NULL, \
             invitation_accepted_at = to_timestamp({seconds}) AT TIME ZONE 'UTC', \
             updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
        )
        .update()
        .await?;
        let previous = Value::from(user.invitation_accepted_at.as_deref());
        (
            audited_values([("invitation_accepted_at", previous)]),
            // The attribute has no cast, so the audit encodes the Carbon instance itself.
            audited_values([("invitation_accepted_at", json_date(Some(now)))]),
        )
    } else {
        db::query!(
            "UPDATE users SET password = {hashed_password}, \
             updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
        )
        .update()
        .await?;
        ("[]".to_owned(), "[]".to_owned())
    };

    let entry = AuditEntry {
        auditable_id: id.to_string(),
        old_values,
        new_values,
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// The user who logs in with a password.
#[derive(db::FromRow)]
pub struct LoginUser {
    pub id: i64,
    pub password: Option<String>,
    /// `User::hasTwoFactorEnabled()`.
    pub has_two_factor: bool,
    pub is_pending_deletion: bool,
    /// `EmailChangeService::latestRequestCacheKey()`, an MD5 PostgreSQL computes.
    pub latest_email_change_cache_key: String,
}

/// `UserRepository::findFirstWhere('email', $email)`.
pub async fn find_for_login(email: &str) -> laravel::Result<Option<LoginUser>> {
    db::query!(
        "SELECT id::bigint AS id, password, \
         two_factor_confirmed_at IS NOT NULL AS has_two_factor, \
         deletion_requested_at IS NOT NULL AS is_pending_deletion, \
         md5('koel-hash:latest email change request.' || id) AS latest_email_change_cache_key \
         FROM users WHERE email = {email} LIMIT 1"
    )
    .select_one_as::<LoginUser>()
    .await
}

/// The signed-in user who changes its password.
#[derive(db::FromRow)]
pub struct PasswordOwner {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub password: Option<String>,
    pub sso_provider: Option<String>,
    /// `EmailChangeService::latestRequestCacheKey()`, an MD5 PostgreSQL computes.
    pub latest_email_change_cache_key: String,
}

/// The user as the owner of its password, `None` when it no longer exists.
pub async fn find_password_owner(user_id: i64) -> laravel::Result<Option<PasswordOwner>> {
    db::query!(
        "SELECT id::bigint AS id, name, email, password, sso_provider, \
         md5('koel-hash:latest email change request.' || id) AS latest_email_change_cache_key \
         FROM users WHERE id = {user_id}"
    )
    .select_one_as::<PasswordOwner>()
    .await
}

/// `$user->password = $password; $user->save()`, then the `updated` audit, which
/// `User::$auditExclude` leaves empty.
pub async fn save_password(
    user_id: i64,
    hashed_password: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE users SET password = {hashed_password}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {user_id}"
    )
    .update()
    .await?;

    let entry = AuditEntry {
        auditable_id: user_id.to_string(),
        old_values: "[]".to_owned(),
        new_values: "[]".to_owned(),
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// `TokenManager::destroyTokens()`.
pub async fn destroy_tokens(user_id: i64) -> laravel::Result<()> {
    db::query!(
        "DELETE FROM personal_access_tokens \
         WHERE tokenable_type = {USER_MORPH_TYPE} AND tokenable_id = {user_id}"
    )
    .delete()
    .await?;

    Ok(())
}

/// Every token of the user but those with these plain texts, `<id>|<token>`.
pub async fn destroy_tokens_except(user_id: i64, kept: &[&str]) -> laravel::Result<()> {
    use sha2::{Digest, Sha256};

    let kept: Vec<String> = kept
        .iter()
        .filter_map(|token| token.split_once('|'))
        .map(|(id, plain_text)| {
            let hash = hex::encode(Sha256::digest(plain_text.as_bytes()));
            format!("{id}|{hash}")
        })
        .collect();
    db::query!(
        "DELETE FROM personal_access_tokens \
         WHERE tokenable_type = {USER_MORPH_TYPE} AND tokenable_id = {user_id} \
         AND id || '|' || token NOT IN ({...kept})"
    )
    .delete()
    .await?;

    Ok(())
}

/// `User::isPendingDeletion()`, `None` when the user does not exist.
pub async fn is_pending_deletion(user_id: i64) -> laravel::Result<Option<bool>> {
    db::query!("SELECT deletion_requested_at IS NOT NULL FROM users WHERE id = {user_id}")
        .select_one_as::<bool>()
        .await
}

/// `TokenManager::createToken()`: stores a Sanctum token with these JSON-encoded abilities and
/// returns its plain text, `<id>|<token>`.
pub async fn create_token(user_id: i64, abilities: &str) -> laravel::Result<String> {
    use sha2::{Digest, Sha256};

    let entropy = laravel::str::random(40);
    let plain_text = format!("{entropy}{:08x}", crc32(entropy.as_bytes()));
    let hash = hex::encode(Sha256::digest(plain_text.as_bytes()));
    let seconds = laravel::now().timestamp().as_second();

    let id = db::query!(
        "INSERT INTO personal_access_tokens \
         (name, token, abilities, expires_at, tokenable_id, tokenable_type, updated_at, created_at) \
         VALUES ('Koel', {hash}, {abilities}, NULL, {user_id}, {USER_MORPH_TYPE}, \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC') \
         RETURNING id"
    )
    .select_one_as::<i64>()
    .await?
    .ok_or_else(|| laravel::Error::msg("the token insert returned no id"))?;

    Ok(format!("{id}|{plain_text}"))
}

/// PHP's `hash('crc32b', $data)`, as a number.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(u32::MAX, |crc, byte| {
        (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
            (crc >> 1) ^ (0xEDB8_8320 * (crc & 1))
        })
    })
}

/// What `UserService::createUser()` stores for a user created without SSO or avatar.
pub struct NewUser<'a> {
    pub name: &'a str,
    pub email: &'a str,
    pub plain_text_password: &'a str,
    pub organization_id: &'a str,
}

/// The request details `owen-it/laravel-auditing`'s resolvers record with an audit.
pub struct AuditContext {
    pub user_id: Option<i64>,
    pub url: String,
    pub ip_address: String,
    pub user_agent: Option<String>,
}

/// `UserService::createUser()`'s insert for a user created with a password.
pub async fn create(user: &NewUser<'_>, audit: &AuditContext) -> laravel::Result<i64> {
    let password = laravel::hash::make(user.plain_text_password)
        .await?
        .into_string();
    let attributes = UserAttributes {
        name: user.name,
        email: user.email,
        password: Some(&password),
        avatar: None,
        sso_id: None,
        sso_provider: None,
        organization_id: user.organization_id,
    };
    insert(&attributes, audit).await
}

/// `SsoUser`: a user as its SSO provider describes it.
pub struct SsoUser {
    pub provider: &'static str,
    pub id: String,
    pub email: String,
    pub name: String,
    pub avatar: Option<String>,
}

/// `UserService::createUser()`'s insert for a user created from SSO, who has no password. `avatar`
/// is the stored one.
pub async fn create_from_sso(
    sso_user: &SsoUser,
    avatar: Option<&str>,
    organization_id: &str,
    audit: &AuditContext,
) -> laravel::Result<i64> {
    let attributes = UserAttributes {
        name: &sso_user.name,
        email: &sso_user.email,
        password: None,
        avatar,
        sso_id: Some(&sso_user.id),
        sso_provider: Some(sso_user.provider),
        organization_id,
    };
    insert(&attributes, audit).await
}

/// The user an SSO sign-in is for.
#[derive(db::FromRow)]
pub struct ExistingSsoUser {
    pub id: i64,
    name: String,
    /// `HasUserAttributes::isProspect()`, a truthy `invitation_token`.
    is_prospect: bool,
    invitation_accepted_at: Option<String>,
    avatar: Option<String>,
    /// `HasUserAttributes::hasCustomAvatar()`, a truthy `avatar`.
    has_custom_avatar: bool,
    sso_provider: Option<String>,
    sso_id: Option<String>,
}

/// `UserRepository::findOneBySso()`: the user with that SSO id, else the one with that email.
pub async fn find_by_sso(sso_user: &SsoUser) -> laravel::Result<Option<ExistingSsoUser>> {
    let (provider, id, email) = (sso_user.provider, &sso_user.id, &sso_user.email);
    db::query!(
        "SELECT id::bigint AS id, name, \
         COALESCE(invitation_token NOT IN ('', '0'), false) AS is_prospect, \
         invitation_accepted_at::text AS invitation_accepted_at, avatar, \
         COALESCE(avatar NOT IN ('', '0'), false) AS has_custom_avatar, sso_provider, sso_id \
         FROM users WHERE (sso_id = {id} AND sso_provider = {provider}) OR email = {email} \
         ORDER BY (sso_id = {id} AND sso_provider = {provider}) IS TRUE DESC LIMIT 1"
    )
    .select_one_as::<ExistingSsoUser>()
    .await
}

/// `UserService::createOrUpdateUserFromSso()` on an existing user, a prospect accepting its
/// invitation, then the `updated` audit, without `User::$auditExclude`. Nothing is written when
/// nothing changes.
pub async fn update_from_sso(
    user: &ExistingSsoUser,
    sso_user: &SsoUser,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let accepts_invitation = user.is_prospect;
    let now = laravel::now().timestamp();
    let name = if accepts_invitation {
        &sso_user.name
    } else {
        &user.name
    };
    let avatar = if user.has_custom_avatar {
        user.avatar.as_deref()
    } else {
        sso_user.avatar.as_deref()
    };
    let (sso_provider, sso_id) = (sso_user.provider, sso_user.id.as_str());

    let mut old_values = Map::new();
    let mut new_values = Map::new();
    let mut record = |column: &str, old: Value, new: Value| {
        if old != new {
            old_values.insert(column.to_owned(), old);
            new_values.insert(column.to_owned(), new);
        }
    };
    record(
        "name",
        Value::from(user.name.as_str()),
        Value::from(name.as_str()),
    );
    if accepts_invitation {
        // The attribute has no cast, so the audit encodes the Carbon instance itself.
        record(
            "invitation_accepted_at",
            Value::from(user.invitation_accepted_at.as_deref()),
            json_date(Some(now)),
        );
    }
    record(
        "avatar",
        Value::from(user.avatar.as_deref()),
        Value::from(avatar),
    );
    record(
        "sso_provider",
        Value::from(user.sso_provider.as_deref()),
        Value::from(sso_provider),
    );
    record(
        "sso_id",
        Value::from(user.sso_id.as_deref()),
        Value::from(sso_id),
    );
    if new_values.is_empty() {
        return Ok(());
    }

    let (id, seconds) = (user.id, now.as_second());
    db::query!(
        "UPDATE users SET name = {name}, avatar = {avatar}, sso_provider = {sso_provider}, \
         sso_id = {sso_id}, \
         invitation_token = CASE WHEN {accepts_invitation} THEN NULL ELSE invitation_token END, \
         invitation_accepted_at = CASE WHEN {accepts_invitation} \
         THEN to_timestamp({seconds}) AT TIME ZONE 'UTC' ELSE invitation_accepted_at END, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
    )
    .update()
    .await?;

    let entry = AuditEntry {
        auditable_id: id.to_string(),
        old_values: php_json_encode(&Value::Object(old_values)),
        new_values: php_json_encode(&Value::Object(new_values)),
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// `User::hasTwoFactorEnabled()`, `None` when the user does not exist.
pub async fn has_two_factor(user_id: i64) -> laravel::Result<Option<bool>> {
    db::query!("SELECT two_factor_confirmed_at IS NOT NULL FROM users WHERE id = {user_id}")
        .select_one_as::<bool>()
        .await
}

/// The attributes a new user is created with, its password already hashed.
struct UserAttributes<'a> {
    name: &'a str,
    email: &'a str,
    password: Option<&'a str>,
    avatar: Option<&'a str>,
    sso_id: Option<&'a str>,
    sso_provider: Option<&'a str>,
    organization_id: &'a str,
}

/// `$organization->users()->create($data)`, with `UserObserver::creating()`'s `public_id` and
/// Subsonic API key (stored `encrypted`, with its HMAC under `APP_KEY`), then the `created` audit.
/// Returns the new user's id.
async fn insert(user: &UserAttributes<'_>, audit: &AuditContext) -> laravel::Result<i64> {
    let public_id = laravel::str::uuid().to_string();
    let subsonic_api_key = laravel::str::uuid().to_string();
    let subsonic_api_key_hash = subsonic_api_key_hash(&subsonic_api_key)?;
    let encrypted_subsonic_api_key = laravel::crypt::encrypt_string(&subsonic_api_key)?;
    let seconds = laravel::now().timestamp().as_second();
    let (name, email, organization_id) = (user.name, user.email, user.organization_id);
    let (password, avatar, sso_id, sso_provider) =
        (user.password, user.avatar, user.sso_id, user.sso_provider);

    let Some(id) = db::query!(
        "INSERT INTO users (name, email, password, avatar, sso_id, sso_provider, organization_id, \
         public_id, subsonic_api_key, subsonic_api_key_hash, updated_at, created_at) \
         VALUES ({name}, {email}, {password}, {avatar}, {sso_id}, {sso_provider}, \
         {organization_id}, {public_id}, {encrypted_subsonic_api_key}, {subsonic_api_key_hash}, \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC') \
         RETURNING id::bigint"
    )
    .select_one_as::<i64>()
    .await?
    else {
        return Err(laravel::Error::msg("the users insert returned no id"));
    };

    let new_values = audited_values([
        ("name", serde_json::Value::from(name)),
        ("email", serde_json::Value::from(email)),
        ("avatar", serde_json::Value::from(avatar)),
        ("sso_id", serde_json::Value::from(sso_id)),
        ("sso_provider", serde_json::Value::from(sso_provider)),
        ("organization_id", serde_json::Value::from(organization_id)),
        ("public_id", serde_json::Value::from(public_id)),
        (
            "subsonic_api_key",
            serde_json::Value::from(encrypted_subsonic_api_key),
        ),
        (
            "subsonic_api_key_hash",
            serde_json::Value::from(subsonic_api_key_hash),
        ),
        ("id", serde_json::Value::from(id)),
    ]);
    let auditable_id = id.to_string();
    let user_type = audit.user_id.map(|_| USER_MORPH_TYPE);
    let (audit_user_id, url, ip_address, user_agent) = (
        audit.user_id,
        &audit.url,
        &audit.ip_address,
        &audit.user_agent,
    );
    db::query!(
        "INSERT INTO audits (old_values, new_values, event, auditable_id, auditable_type, user_id, \
         user_type, tags, ip_address, user_agent, url, updated_at, created_at) \
         VALUES ('[]', {new_values}, 'created', {auditable_id}, {USER_MORPH_TYPE}, {audit_user_id}, \
         {user_type}, NULL, CAST({ip_address} AS inet), {user_agent}, {url}, \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC')"
    )
    .update()
    .await?;

    Ok(id)
}

/// The user's name, `None` when the user no longer exists.
pub async fn name(user_id: i64) -> laravel::Result<Option<String>> {
    db::query!("SELECT name FROM users WHERE id = {user_id}")
        .select_one_as::<String>()
        .await
}

/// Those of the emails a user already has.
pub async fn taken_emails(emails: &[&str]) -> laravel::Result<Vec<String>> {
    if emails.is_empty() {
        return Ok(Vec::new());
    }

    db::query!("SELECT email FROM users WHERE email IN ({...emails})")
        .select_as::<String>()
        .await
}

/// Who invites, to which organization and as which role.
pub struct Invitation<'a> {
    pub invited_by_id: i64,
    pub organization_id: &'a str,
    pub role: &'a str,
}

/// An invited user who has yet to accept.
pub struct Prospect {
    pub public_id: String,
    pub email: String,
    pub invitation_token: String,
}

#[derive(db::FromRow)]
struct CreatedProspect {
    id: i64,
    public_id: String,
}

/// What `UserInvitationService::inviteOne()` stores for each email, in order: the user with
/// `UserObserver::creating()`'s attributes, its `created` audit and its role. An email that is
/// already taken fails them all.
pub async fn create_prospects(
    emails: &[String],
    invitation: &Invitation<'_>,
    audit: &AuditContext,
) -> laravel::Result<Vec<Prospect>> {
    if emails.is_empty() {
        return Ok(Vec::new());
    }

    let (invited_by_id, organization_id, role) = (
        invitation.invited_by_id,
        invitation.organization_id,
        invitation.role,
    );
    let Some(role_id) =
        db::query!("SELECT id FROM roles WHERE name = {role} AND guard_name = 'web' LIMIT 1")
            .select_one_as::<i64>()
            .await?
    else {
        return Err(laravel::Error::msg(format!(
            "There is no role named `{role}` for guard `web`."
        )));
    };

    let mut prospects = Vec::with_capacity(emails.len());
    let mut api_keys = Vec::with_capacity(emails.len());
    let mut rows = Vec::with_capacity(emails.len());
    for (position, email) in emails.iter().enumerate() {
        let prospect = Prospect {
            public_id: laravel::str::uuid().to_string(),
            email: email.clone(),
            invitation_token: laravel::str::uuid().to_string(),
        };
        let api_key = laravel::str::uuid().to_string();
        let api_key_hash = subsonic_api_key_hash(&api_key)?;
        let encrypted_api_key = laravel::crypt::encrypt_string(&api_key)?;
        rows.push(serde_json::json!({
            "position": position,
            "email": prospect.email,
            "invitation_token": prospect.invitation_token,
            "public_id": prospect.public_id,
            "api_key": encrypted_api_key,
            "api_key_hash": api_key_hash,
        }));
        api_keys.push((encrypted_api_key, api_key_hash));
        prospects.push(prospect);
    }

    // PHP's `hashed` cast hashes the empty password too.
    let password = laravel::hash::make("").await?.into_string();
    let rows = Value::Array(rows).to_string();
    let now = laravel::now().timestamp();
    let seconds = now.as_second();
    let created: HashMap<String, i64> = db::query!(
        "INSERT INTO users (name, email, password, invited_by_id, invitation_token, invited_at, \
         organization_id, public_id, subsonic_api_key, subsonic_api_key_hash, updated_at, \
         created_at) \
         SELECT '', prospects.email, CAST({password} AS text), CAST({invited_by_id} AS bigint), \
         prospects.invitation_token, to_timestamp({seconds}) AT TIME ZONE 'UTC', \
         CAST({organization_id} AS text), prospects.public_id, prospects.api_key, \
         prospects.api_key_hash, to_timestamp({seconds}) AT TIME ZONE 'UTC', \
         to_timestamp({seconds}) AT TIME ZONE 'UTC' \
         FROM json_to_recordset(CAST({rows} AS json)) AS prospects(position integer, email text, \
         invitation_token text, public_id text, api_key text, api_key_hash text) \
         ORDER BY prospects.position RETURNING id::bigint AS id, public_id"
    )
    .select_as::<CreatedProspect>()
    .await?
    .into_iter()
    .map(|created| (created.public_id, created.id))
    .collect();

    let mut ids = Vec::with_capacity(prospects.len());
    let mut entries = Vec::with_capacity(prospects.len());
    for (prospect, (api_key, api_key_hash)) in prospects.iter().zip(api_keys) {
        let Some(id) = created.get(&prospect.public_id).copied() else {
            return Err(laravel::Error::msg("the users insert returned no id"));
        };
        ids.push(id);
        entries.push(AuditEntry {
            auditable_id: id.to_string(),
            old_values: "[]".to_owned(),
            new_values: audited_values([
                ("name", Value::from("")),
                ("email", Value::from(prospect.email.as_str())),
                ("invited_by_id", Value::from(invited_by_id)),
                // The attribute has no cast, so the audit encodes the Carbon instance itself.
                ("invited_at", json_date(Some(now))),
                ("organization_id", Value::from(organization_id)),
                ("public_id", Value::from(prospect.public_id.as_str())),
                ("subsonic_api_key", Value::from(api_key)),
                ("subsonic_api_key_hash", Value::from(api_key_hash)),
                ("id", Value::from(id)),
            ]),
        });
    }
    insert_audits("created", USER_MORPH_TYPE, &entries, audit).await?;

    db::query!(
        "INSERT INTO model_has_roles (role_id, model_type, model_id) \
         SELECT CAST({role_id} AS bigint), CAST({USER_MORPH_TYPE} AS text), id \
         FROM users WHERE id IN ({...ids})"
    )
    .update()
    .await?;

    Ok(prospects)
}

/// The prospect who accepts an invitation.
#[derive(db::FromRow)]
pub struct InvitedUser {
    pub id: i64,
    name: String,
    invitation_accepted_at: Option<String>,
    /// `User::hasTwoFactorEnabled()`.
    pub has_two_factor: bool,
    pub is_pending_deletion: bool,
    /// `EmailChangeService::latestRequestCacheKey()`, an MD5 PostgreSQL computes.
    pub latest_email_change_cache_key: String,
}

/// `UserInvitationService::getUserProspectByToken()`, for an invitation sent since `cutoff`.
pub async fn find_invited(token: &str, cutoff: &str) -> laravel::Result<Option<InvitedUser>> {
    db::query!(
        "SELECT id::bigint AS id, name, invitation_accepted_at::text AS invitation_accepted_at, \
         two_factor_confirmed_at IS NOT NULL AS has_two_factor, \
         deletion_requested_at IS NOT NULL AS is_pending_deletion, \
         md5('koel-hash:latest email change request.' || id) AS latest_email_change_cache_key \
         FROM users WHERE invitation_token = {token} \
         AND invited_at >= CAST({cutoff} AS timestamp) ORDER BY id LIMIT 1"
    )
    .select_one_as::<InvitedUser>()
    .await
}

/// The `$user->update()` of `UserInvitationService::accept()`, then the `updated` audit, without
/// `User::$auditExclude` nor an unchanged name.
pub async fn accept_invitation(
    user: &InvitedUser,
    name: &str,
    hashed_password: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let id = user.id;
    let now = laravel::now().timestamp();
    let seconds = now.as_second();
    db::query!(
        "UPDATE users SET name = {name}, password = {hashed_password}, invitation_token = NULL, \
         invitation_accepted_at = to_timestamp({seconds}) AT TIME ZONE 'UTC', \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
    )
    .update()
    .await?;

    let old_accepted_at = (
        "invitation_accepted_at",
        Value::from(user.invitation_accepted_at.as_deref()),
    );
    // The attribute has no cast, so the audit encodes the Carbon instance itself.
    let new_accepted_at = ("invitation_accepted_at", json_date(Some(now)));
    let (old_values, new_values) = if user.name == name {
        (
            audited_values([old_accepted_at]),
            audited_values([new_accepted_at]),
        )
    } else {
        (
            audited_values([("name", Value::from(user.name.as_str())), old_accepted_at]),
            audited_values([("name", Value::from(name)), new_accepted_at]),
        )
    };
    let entry = AuditEntry {
        auditable_id: id.to_string(),
        old_values,
        new_values,
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// The preferences `UserPreferencesCast` encrypts.
const ENCRYPTED_PREFERENCES: &[&str] = &["lastfm_session_key", "listenbrainz_token"];

/// `$user->save()` after a change to `$user->preferences`: `UserPreferencesCast::set()`, then the
/// `updated` audit. Nothing is written when the encoded preferences equal the `stored` ones.
pub async fn save_preferences(
    user_id: i64,
    stored: Option<&str>,
    mut preferences: Map<String, Value>,
    audit: &AuditContext,
) -> laravel::Result<()> {
    for key in ENCRYPTED_PREFERENCES {
        if let Some(Value::String(secret)) = preferences.get_mut(*key) {
            *secret = laravel::crypt::encrypt_string(secret)?;
        }
    }
    let encoded = php_json_encode(&Value::Object(preferences));
    if stored == Some(encoded.as_str()) {
        return Ok(());
    }

    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE users SET preferences = {encoded}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {user_id}"
    )
    .update()
    .await?;

    let old_values = audited_preferences(Value::from(stored));
    let new_values = audited_preferences(Value::from(encoded));
    let auditable_id = user_id.to_string();
    let user_type = audit.user_id.map(|_| USER_MORPH_TYPE);
    let (audit_user_id, url, ip_address, user_agent) = (
        audit.user_id,
        &audit.url,
        &audit.ip_address,
        &audit.user_agent,
    );
    db::query!(
        "INSERT INTO audits (old_values, new_values, event, auditable_id, auditable_type, user_id, \
         user_type, tags, ip_address, user_agent, url, updated_at, created_at) \
         VALUES ({old_values}, {new_values}, 'updated', {auditable_id}, {USER_MORPH_TYPE}, \
         {audit_user_id}, {user_type}, NULL, CAST({ip_address} AS inet), {user_agent}, {url}, \
         to_timestamp({seconds}) AT TIME ZONE 'UTC', to_timestamp({seconds}) AT TIME ZONE 'UTC')"
    )
    .update()
    .await?;

    Ok(())
}

/// `UserService::updatePreferences()`: saves what `change` makes of the locked user's preferences,
/// so that concurrent changes don't overwrite each other.
pub async fn update_preferences(
    user_id: i64,
    audit: &AuditContext,
    change: impl Fn(SignedInUser) -> laravel::Result<Map<String, Value>>,
) -> laravel::Result<()> {
    let change = &change;
    db::transaction_with_attempts(3, async |_| {
        db::query!("SELECT id::bigint FROM users WHERE id = {user_id} FOR UPDATE")
            .select_one_as::<i64>()
            .await?;
        let Some(user) = signed_in(user_id).await? else {
            return Err(laravel::Error::msg(
                "No query results for model [App\\Models\\User].",
            ));
        };

        let stored = user.preferences.clone();
        save_preferences(user_id, stored.as_deref(), change(user)?, audit).await
    })
    .await
}

/// A user's two-factor state, its secrets as stored.
#[derive(db::FromRow)]
pub struct TwoFactor {
    pub name: String,
    pub email: String,
    /// `User::hasTwoFactorEnabled()`.
    pub confirmed: bool,
    confirmed_at: Option<String>,
    secret: Option<String>,
    recovery_codes: Option<String>,
}

impl TwoFactor {
    /// `$user->two_factor_secret`.
    pub fn secret(&self) -> laravel::Result<Option<String>> {
        match self.secret.as_deref() {
            Some(secret) => Ok(Some(laravel::crypt::decrypt_string(secret)?)),
            None => Ok(None),
        }
    }

    /// `$user->two_factor_recovery_codes ?? []`: null and invalid JSON are no codes; another
    /// scalar fails, as `array_search()` does on it.
    pub fn recovery_codes(&self) -> laravel::Result<Vec<Value>> {
        let Some(stored) = self.recovery_codes.as_deref() else {
            return Ok(Vec::new());
        };
        let decrypted = laravel::crypt::decrypt_string(stored)?;
        match serde_json::from_str(&decrypted).unwrap_or(Value::Null) {
            Value::Null => Ok(Vec::new()),
            Value::Array(codes) => Ok(codes),
            Value::Object(codes) => Ok(codes.into_iter().map(|(_, code)| code).collect()),
            _ => Err(laravel::Error::msg(
                "The stored two-factor recovery codes are not an array.",
            )),
        }
    }
}

/// `$user->two_factor_recovery_codes = $codes; $user->save()`: stored `encrypted:array`, then the
/// `updated` audit. `stored` follows, so that it can be saved again.
pub async fn save_recovery_codes(
    user_id: i64,
    stored: &mut TwoFactor,
    codes: Value,
    audit: &AuditContext,
) -> laravel::Result<()> {
    // Eloquent decrypts the stored codes to compare them with the new ones, so unreadable ones
    // fail the save, unless previous keys are configured.
    if laravel::config().app.previous_keys.is_empty()
        && let Some(stored) = stored.recovery_codes.as_deref()
    {
        laravel::crypt::decrypt_string(stored)?;
    }

    let encrypted = laravel::crypt::encrypt_string(&php_json_encode(&codes))?;
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE users SET two_factor_recovery_codes = {encrypted}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {user_id}"
    )
    .update()
    .await?;

    let previous = stored.recovery_codes.replace(encrypted.clone());
    let entry = AuditEntry {
        auditable_id: user_id.to_string(),
        old_values: audited_values([("two_factor_recovery_codes", Value::from(previous))]),
        new_values: audited_values([("two_factor_recovery_codes", Value::from(encrypted))]),
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// The user's two-factor state, `None` when the user no longer exists.
pub async fn two_factor(user_id: i64) -> laravel::Result<Option<TwoFactor>> {
    db::query!(
        "SELECT name, email, two_factor_confirmed_at IS NOT NULL AS confirmed, \
         two_factor_confirmed_at::text AS confirmed_at, two_factor_secret AS secret, \
         two_factor_recovery_codes AS recovery_codes FROM users WHERE id = {user_id}"
    )
    .select_one_as::<TwoFactor>()
    .await
}

/// What confirms the identity of a user who adds a passkey, and names them in the authenticator.
#[derive(db::FromRow)]
pub struct PasskeyOwner {
    pub name: String,
    pub email: String,
    pub password: Option<String>,
    pub sso_provider: Option<String>,
    /// `PasskeyAuthenticatable::hasPasskeysEnabled()`.
    pub has_passkeys: bool,
}

/// The user as the owner of its passkeys, `None` when it no longer exists.
pub async fn find_passkey_owner(user_id: i64) -> laravel::Result<Option<PasskeyOwner>> {
    db::query!(
        "SELECT name, email, password, sso_provider, \
         EXISTS (SELECT 1 FROM passkeys WHERE passkeys.user_id = users.id) AS has_passkeys \
         FROM users WHERE id = {user_id}"
    )
    .select_one_as::<PasskeyOwner>()
    .await
}

/// `TwoFactorAuthenticator::enroll()` for a user whose two-factor is not confirmed: stores the
/// `encrypted` secret and drops the recovery codes, then the `updated` audit of what changed.
pub async fn enroll_two_factor(
    user_id: i64,
    stored: &TwoFactor,
    secret: &str,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let secret = laravel::crypt::encrypt_string(secret)?;
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE users SET two_factor_secret = {secret}, two_factor_recovery_codes = NULL, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {user_id}"
    )
    .update()
    .await?;

    let old_secret = ("two_factor_secret", Value::from(stored.secret.as_deref()));
    let new_secret = ("two_factor_secret", Value::from(secret));
    let (old_values, new_values) = match stored.recovery_codes.as_deref() {
        Some(codes) => (
            audited_values([
                old_secret,
                ("two_factor_recovery_codes", Value::from(codes)),
            ]),
            audited_values([new_secret, ("two_factor_recovery_codes", Value::Null)]),
        ),
        None => (audited_values([old_secret]), audited_values([new_secret])),
    };
    let entry = AuditEntry {
        auditable_id: user_id.to_string(),
        old_values,
        new_values,
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// `TwoFactorAuthenticator::confirm()` before its notice: stores the `encrypted:array` recovery
/// codes and the confirmation time, then the `updated` audit of what changed.
pub async fn confirm_two_factor(
    user_id: i64,
    stored: &TwoFactor,
    codes: Value,
    audit: &AuditContext,
) -> laravel::Result<()> {
    // As in `save_recovery_codes()`, unreadable stored codes fail the save.
    if laravel::config().app.previous_keys.is_empty()
        && let Some(stored) = stored.recovery_codes.as_deref()
    {
        laravel::crypt::decrypt_string(stored)?;
    }

    let encrypted = laravel::crypt::encrypt_string(&php_json_encode(&codes))?;
    let now = laravel::now()
        .timestamp()
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string();
    db::query!(
        "UPDATE users SET two_factor_recovery_codes = {encrypted}, \
         two_factor_confirmed_at = CAST({now} AS timestamp), \
         updated_at = CAST({now} AS timestamp) WHERE id = {user_id}"
    )
    .update()
    .await?;

    let old_codes = (
        "two_factor_recovery_codes",
        Value::from(stored.recovery_codes.as_deref()),
    );
    let new_codes = ("two_factor_recovery_codes", Value::from(encrypted));
    // Confirming again within the same second leaves the confirmation time unchanged.
    let (old_values, new_values) = if stored.confirmed_at.as_deref() == Some(now.as_str()) {
        (audited_values([old_codes]), audited_values([new_codes]))
    } else {
        let previous = Value::from(stored.confirmed_at.as_deref());
        (
            audited_values([old_codes, ("two_factor_confirmed_at", previous)]),
            audited_values([new_codes, ("two_factor_confirmed_at", Value::from(now))]),
        )
    };
    let entry = AuditEntry {
        auditable_id: user_id.to_string(),
        old_values,
        new_values,
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// `TwoFactorAuthenticator::disable()` before its notice: clears the two-factor columns, then the
/// `updated` audit of those that were set.
pub async fn disable_two_factor(
    user_id: i64,
    stored: &TwoFactor,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let cleared: Vec<(String, Value)> = [
        ("two_factor_secret", &stored.secret),
        ("two_factor_recovery_codes", &stored.recovery_codes),
        ("two_factor_confirmed_at", &stored.confirmed_at),
    ]
    .into_iter()
    .filter_map(|(column, value)| Some((column.to_owned(), Value::from(value.as_deref()?))))
    .collect();
    if cleared.is_empty() {
        return Ok(());
    }

    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE users SET two_factor_secret = NULL, two_factor_recovery_codes = NULL, \
         two_factor_confirmed_at = NULL, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {user_id}"
    )
    .update()
    .await?;

    let nulls = cleared
        .iter()
        .map(|(column, _)| (column.clone(), Value::Null));
    let new_values = php_json_encode(&Value::Object(nulls.collect()));
    let entry = AuditEntry {
        auditable_id: user_id.to_string(),
        old_values: php_json_encode(&Value::Object(cleared.into_iter().collect())),
        new_values,
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// An audit's values when only the raw `preferences` attribute changed.
fn audited_preferences(raw: Value) -> String {
    php_json_encode(&Value::Object(Map::from_iter([(
        "preferences".to_owned(),
        raw,
    )])))
}

/// `json_encode()` with its default flags: `/` and everything but ASCII escaped, floats without a
/// zero fraction.
pub(crate) fn php_json_encode(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(php_json_encode).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(fields) => {
            let fields: Vec<String> = fields
                .iter()
                .map(|(key, value)| format!("{}:{}", php_json_string(key), php_json_encode(value)))
                .collect();
            format!("{{{}}}", fields.join(","))
        }
        Value::String(string) => php_json_string(string),
        Value::Number(number) if number.is_f64() => {
            php_json_float(number.as_f64().unwrap_or_default())
        }
        scalar => scalar.to_string(),
    }
}

fn php_json_string(string: &str) -> String {
    let mut encoded = String::new();
    for character in Value::from(string).to_string().chars() {
        match character {
            '/' => encoded.push_str("\\/"),
            character if character.is_ascii() => encoded.push(character),
            character => {
                for unit in character.encode_utf16(&mut [0; 2]) {
                    encoded.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    encoded
}

/// A float with `serialize_precision = -1`: the shortest digits that read back, in exponent form
/// below `1.0e-4` or from `1.0e+17`.
fn php_json_float(value: f64) -> String {
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or_default();
    if (-4..17).contains(&exponent) {
        return value.to_string();
    }
    let fraction = if mantissa.contains('.') { "" } else { ".0" };
    format!("{mantissa}{fraction}e{exponent:+}")
}

/// Spatie's `syncRoles($role)`: detaches every role, then attaches the `web` role of that name.
/// A role that does not exist fails as `RoleDoesNotExist`.
pub async fn sync_role(user_id: i64, name: &str) -> laravel::Result<()> {
    let Some(role_id) =
        db::query!("SELECT id FROM roles WHERE name = {name} AND guard_name = 'web' LIMIT 1")
            .select_one_as::<i64>()
            .await?
    else {
        return Err(laravel::Error::msg(format!(
            "There is no role named `{name}` for guard `web`."
        )));
    };

    db::query!(
        "DELETE FROM model_has_roles \
         WHERE model_type = {USER_MORPH_TYPE} AND model_id = {user_id}"
    )
    .update()
    .await?;
    db::query!(
        "INSERT INTO model_has_roles (role_id, model_type, model_id) \
         VALUES ({role_id}, {USER_MORPH_TYPE}, {user_id})"
    )
    .update()
    .await?;

    Ok(())
}

/// The raw attributes of a user to delete, which its `deleted` audit records.
#[derive(db::FromRow)]
pub struct DeletableUser {
    pub id: i64,
    name: String,
    email: String,
    preferences: Option<String>,
    invited_at: Option<String>,
    invitation_accepted_at: Option<String>,
    invited_by_id: Option<i64>,
    avatar: Option<String>,
    sso_provider: Option<String>,
    sso_id: Option<String>,
    public_id: Option<String>,
    pub organization_id: String,
    subsonic_api_key: Option<String>,
    subsonic_api_key_hash: Option<String>,
    two_factor_secret: Option<String>,
    two_factor_recovery_codes: Option<String>,
    two_factor_confirmed_at: Option<String>,
    deletion_requested_at: Option<String>,
}

impl DeletableUser {
    /// The attributes in column order, without the timestamps and `User::$auditExclude`.
    fn audited_values(&self) -> String {
        audited_values([
            ("id", Value::from(self.id)),
            ("name", Value::from(self.name.as_str())),
            ("email", Value::from(self.email.as_str())),
            ("preferences", Value::from(self.preferences.as_deref())),
            ("invited_at", Value::from(self.invited_at.as_deref())),
            (
                "invitation_accepted_at",
                Value::from(self.invitation_accepted_at.as_deref()),
            ),
            ("invited_by_id", Value::from(self.invited_by_id)),
            ("avatar", Value::from(self.avatar.as_deref())),
            ("sso_provider", Value::from(self.sso_provider.as_deref())),
            ("sso_id", Value::from(self.sso_id.as_deref())),
            ("public_id", Value::from(self.public_id.as_deref())),
            (
                "organization_id",
                Value::from(self.organization_id.as_str()),
            ),
            (
                "subsonic_api_key",
                Value::from(self.subsonic_api_key.as_deref()),
            ),
            (
                "subsonic_api_key_hash",
                Value::from(self.subsonic_api_key_hash.as_deref()),
            ),
            (
                "two_factor_secret",
                Value::from(self.two_factor_secret.as_deref()),
            ),
            (
                "two_factor_recovery_codes",
                Value::from(self.two_factor_recovery_codes.as_deref()),
            ),
            (
                "two_factor_confirmed_at",
                Value::from(self.two_factor_confirmed_at.as_deref()),
            ),
            (
                "deletion_requested_at",
                Value::from(self.deletion_requested_at.as_deref()),
            ),
        ])
    }
}

/// Route binding by `public_id`.
pub async fn find_deletable(public_id: &str) -> laravel::Result<Option<DeletableUser>> {
    db::query!(
        "SELECT id::bigint AS id, name, email, preferences, invited_at::text AS invited_at, \
         invitation_accepted_at::text AS invitation_accepted_at, \
         invited_by_id::bigint AS invited_by_id, avatar, sso_provider, sso_id, public_id, \
         organization_id, subsonic_api_key, subsonic_api_key_hash, two_factor_secret, \
         two_factor_recovery_codes, two_factor_confirmed_at::text AS two_factor_confirmed_at, \
         deletion_requested_at::text AS deletion_requested_at \
         FROM users WHERE public_id = {public_id} LIMIT 1"
    )
    .select_one_as::<DeletableUser>()
    .await
}

/// `UserRepository::findOneByEmail()` when that user `is_prospect`, a truthy `invitation_token`.
pub async fn find_deletable_prospect(email: &str) -> laravel::Result<Option<DeletableUser>> {
    db::query!(
        "SELECT id::bigint AS id, name, email, preferences, invited_at::text AS invited_at, \
         invitation_accepted_at::text AS invitation_accepted_at, \
         invited_by_id::bigint AS invited_by_id, avatar, sso_provider, sso_id, public_id, \
         organization_id, subsonic_api_key, subsonic_api_key_hash, two_factor_secret, \
         two_factor_recovery_codes, two_factor_confirmed_at::text AS two_factor_confirmed_at, \
         deletion_requested_at::text AS deletion_requested_at \
         FROM users WHERE email = {email} AND invitation_token NOT IN ('', '0') LIMIT 1"
    )
    .select_one_as::<DeletableUser>()
    .await
}

/// The user an admin edits.
#[derive(db::FromRow)]
pub struct EditableUser {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub organization_id: String,
    pub sso_provider: Option<String>,
    /// `HasUserAttributes::isProspect()`, a truthy `invitation_token`.
    pub is_prospect: bool,
    /// `EmailChangeService::latestRequestCacheKey()`, an MD5 PostgreSQL computes.
    pub latest_email_change_cache_key: String,
}

/// Route binding by `public_id`.
pub async fn find_editable(public_id: &str) -> laravel::Result<Option<EditableUser>> {
    db::query!(
        "SELECT id::bigint AS id, name, email, organization_id, sso_provider, \
         COALESCE(invitation_token NOT IN ('', '0'), false) AS is_prospect, \
         md5('koel-hash:latest email change request.' || id) AS latest_email_change_cache_key \
         FROM users WHERE public_id = {public_id} LIMIT 1"
    )
    .select_one_as::<EditableUser>()
    .await
}

/// The user as `UserResource` shows it to another user, `None` when it no longer exists.
pub async fn find_organization_user(user_id: i64) -> laravel::Result<Option<OrganizationUser>> {
    db::query!(
        "SELECT id::bigint AS id, public_id, name, email, avatar, invitation_token, sso_provider, \
         sso_id FROM users WHERE id = {user_id}"
    )
    .select_one_as::<OrganizationUser>()
    .await
}

/// The `$user->update($data)` of `UserService::applyUpdate()`, then the `updated` audit of the
/// changed name and email, `User::$auditExclude` leaving the password out. Nothing is written when
/// nothing changes.
pub async fn update_account(
    user: &EditableUser,
    name: &str,
    email: &str,
    hashed_password: Option<&str>,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let changes: Vec<(&str, &str, &str)> = [
        ("name", user.name.as_str(), name),
        ("email", user.email.as_str(), email),
    ]
    .into_iter()
    .filter(|(_, old, new)| old != new)
    .collect();
    if changes.is_empty() && hashed_password.is_none() {
        return Ok(());
    }

    let id = user.id;
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE users SET name = {name}, email = {email}, \
         password = COALESCE(CAST({hashed_password} AS text), password), \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
    )
    .update()
    .await?;

    let (old_values, new_values) = if changes.is_empty() {
        ("[]".to_owned(), "[]".to_owned())
    } else {
        let old = changes
            .iter()
            .map(|(column, old, _)| ((*column).to_owned(), Value::from(*old)));
        let new = changes
            .iter()
            .map(|(column, _, new)| ((*column).to_owned(), Value::from(*new)));
        (
            php_json_encode(&Value::Object(old.collect())),
            php_json_encode(&Value::Object(new.collect())),
        )
    };
    let entry = AuditEntry {
        auditable_id: id.to_string(),
        old_values,
        new_values,
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// The signed-in user who edits their own profile.
#[derive(db::FromRow)]
pub struct ProfileOwner {
    pub id: i64,
    pub public_id: Option<String>,
    pub name: String,
    pub email: String,
    pub avatar: Option<String>,
    pub sso_provider: Option<String>,
    /// `HasUserAttributes::isProspect()`, a truthy `invitation_token`.
    pub is_prospect: bool,
    /// `EmailChangeService::latestRequestCacheKey()`, an MD5 PostgreSQL computes.
    pub latest_email_change_cache_key: String,
}

/// The user as the owner of its profile, `None` when it no longer exists.
pub async fn find_profile_owner(user_id: i64) -> laravel::Result<Option<ProfileOwner>> {
    db::query!(
        "SELECT id::bigint AS id, public_id, name, email, avatar, sso_provider, \
         COALESCE(invitation_token NOT IN ('', '0'), false) AS is_prospect, \
         md5('koel-hash:latest email change request.' || id) AS latest_email_change_cache_key \
         FROM users WHERE id = {user_id}"
    )
    .select_one_as::<ProfileOwner>()
    .await
}

/// The `$user->update($data)` of `UserService::applyUpdate()` on one's own profile, then the
/// `updated` audit of what changed. Nothing is written when nothing changes.
pub async fn update_profile(
    user: &ProfileOwner,
    name: &str,
    email: &str,
    avatar: Option<&str>,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let changes: Vec<(&str, Option<&str>, Option<&str>)> = [
        ("name", Some(user.name.as_str()), Some(name)),
        ("email", Some(user.email.as_str()), Some(email)),
        ("avatar", user.avatar.as_deref(), avatar),
    ]
    .into_iter()
    .filter(|(_, old, new)| old != new)
    .collect();
    if changes.is_empty() {
        return Ok(());
    }

    let id = user.id;
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE users SET name = {name}, email = {email}, avatar = {avatar}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {id}"
    )
    .update()
    .await?;

    let old_values = changes
        .iter()
        .map(|(column, old, _)| ((*column).to_owned(), Value::from(*old)));
    let new_values = changes
        .iter()
        .map(|(column, _, new)| ((*column).to_owned(), Value::from(*new)));
    let entry = AuditEntry {
        auditable_id: id.to_string(),
        old_values: php_json_encode(&Value::Object(old_values.collect())),
        new_values: php_json_encode(&Value::Object(new_values.collect())),
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await
}

/// `Rule::unique('users', 'email')->ignore($user_id)`: whether another user has that email.
pub async fn email_taken_by_another(email: &str, user_id: i64) -> laravel::Result<bool> {
    let taken =
        db::query!("SELECT EXISTS (SELECT 1 FROM users WHERE email = {email} AND id <> {user_id})")
            .select_one_as::<bool>()
            .await?;
    Ok(taken.unwrap_or(false))
}

/// Whether a user of another organization has that email.
pub async fn email_taken_outside_organization(
    email: &str,
    organization_id: &str,
) -> laravel::Result<bool> {
    let taken = db::query!(
        "SELECT EXISTS (SELECT 1 FROM users \
         WHERE email = {email} AND organization_id <> {organization_id})"
    )
    .select_one_as::<bool>()
    .await?;
    Ok(taken.unwrap_or(false))
}

/// `UserService::scheduleUserDeletion()` before its job: marks the user, with the `updated` audit,
/// then `TokenManager::destroyTokens()`.
pub async fn request_deletion(
    user: &mut DeletableUser,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let id = user.id;
    let now = laravel::now()
        .timestamp()
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string();
    db::query!(
        "UPDATE users SET deletion_requested_at = CAST({now} AS timestamp), \
         updated_at = CAST({now} AS timestamp) WHERE id = {id}"
    )
    .update()
    .await?;

    let previous = user.deletion_requested_at.replace(now.clone());
    let entry = AuditEntry {
        auditable_id: id.to_string(),
        old_values: audited_values([("deletion_requested_at", Value::from(previous))]),
        new_values: audited_values([("deletion_requested_at", Value::from(now))]),
    };
    insert_audits("updated", USER_MORPH_TYPE, &[entry], audit).await?;

    destroy_tokens(id).await
}

/// A file location with the `SongStorageType` its song is stored under.
#[derive(db::FromRow)]
pub struct StoredFile {
    pub location: String,
    storage: Option<String>,
}

impl StoredFile {
    /// `SongStorageType::LOCAL`, stored as `null` or an empty string.
    pub fn is_local(&self) -> bool {
        self.storage.as_deref().is_none_or(str::is_empty)
    }
}

/// The files a deleted user leaves behind.
#[derive(Default)]
pub struct OrphanedFiles {
    pub songs: Vec<StoredFile>,
    pub transcodes: Vec<StoredFile>,
    /// File names on the `images` disk.
    pub images: Vec<String>,
}

/// `DeleteUserJob`, i.e. `$user->delete()` with `UserObserver`: hands the scanned library over to
/// another admin, then deletes what belongs to the user, the foreign keys doing the rest. All in
/// one transaction, so that the files are only removed once their records are gone.
pub async fn delete(user: &DeletableUser, audit: &AuditContext) -> laravel::Result<OrphanedFiles> {
    db::transaction(async |_| {
        let id = user.id;
        db::query!(
            "DELETE FROM model_has_permissions \
             WHERE model_type = {USER_MORPH_TYPE} AND model_id = {id}"
        )
        .delete()
        .await?;
        db::query!(
            "DELETE FROM model_has_roles \
             WHERE model_type = {USER_MORPH_TYPE} AND model_id = {id}"
        )
        .delete()
        .await?;

        let mut files = OrphanedFiles::default();
        hand_over_scanned_library(user, audit).await?;
        delete_songs(id, &mut files).await?;
        for playlist in playlist::all_owned_by(id).await? {
            playlist::delete(&playlist, audit).await?;
            files.images.extend(playlist.cover);
        }
        delete_radio_stations(id, &mut files, audit).await?;
        unsubscribe_from_all_podcasts(id).await?;
        db::query!("DELETE FROM favorites WHERE user_id = {id}")
            .delete()
            .await?;

        db::query!("DELETE FROM users WHERE id = {id}")
            .delete()
            .await?;
        files.images.extend(user.avatar.clone());
        let entry = AuditEntry {
            auditable_id: id.to_string(),
            old_values: user.audited_values(),
            new_values: "[]".to_owned(),
        };
        insert_audits("deleted", USER_MORPH_TYPE, &[entry], audit).await?;

        Ok(files)
    })
    .await
}

/// `LibraryManager::handOverScannedLibraryOfUser()` on the community license, which never merges
/// an artist or album into one the heir has. `_` is a wildcard in the uploads pattern, as in PHP.
async fn hand_over_scanned_library(
    user: &DeletableUser,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let (id, organization_id) = (user.id, &user.organization_id);
    let Some(heir_id) = db::query!(
        "SELECT users.id::bigint FROM users \
         WHERE organization_id = {organization_id} AND users.id <> {id} \
         AND invitation_token IS NULL AND deletion_requested_at IS NULL \
         AND EXISTS ( \
             SELECT 1 FROM model_has_roles \
             JOIN roles ON roles.id = model_has_roles.role_id \
             WHERE model_has_roles.model_type = {USER_MORPH_TYPE} \
             AND model_has_roles.model_id = users.id \
             AND roles.name = 'admin' AND roles.guard_name = 'web' \
         ) ORDER BY created_at LIMIT 1"
    )
    .select_one_as::<i64>()
    .await?
    else {
        return Ok(());
    };

    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE songs SET owner_id = {heir_id}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' \
         WHERE owner_id = {id} AND (storage IS NULL OR storage = '') AND podcast_id IS NULL \
         AND path NOT LIKE '%__KOEL_UPLOADS_%'"
    )
    .update()
    .await?;

    let artist_ids = db::query!(
        "UPDATE artists SET user_id = {heir_id}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' \
         WHERE user_id = {id} AND (EXISTS ( \
             SELECT 1 FROM songs WHERE songs.artist_id = artists.id AND songs.owner_id <> {id} \
         ) OR EXISTS ( \
             SELECT 1 FROM albums JOIN songs ON songs.album_id = albums.id \
             WHERE albums.artist_id = artists.id AND songs.owner_id <> {id} \
         )) RETURNING id"
    )
    .select_as::<String>()
    .await?;
    let album_ids = db::query!(
        "UPDATE albums SET user_id = {heir_id}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' \
         WHERE user_id = {id} AND EXISTS ( \
             SELECT 1 FROM songs WHERE songs.album_id = albums.id AND songs.owner_id <> {id} \
         ) RETURNING id"
    )
    .select_as::<String>()
    .await?;

    for (morph_type, ids) in [("artist", artist_ids), ("album", album_ids)] {
        let entries: Vec<AuditEntry> = ids
            .into_iter()
            .map(|auditable_id| AuditEntry {
                auditable_id,
                old_values: audited_values([("user_id", Value::from(id))]),
                new_values: audited_values([("user_id", Value::from(heir_id))]),
            })
            .collect();
        insert_audits("updated", morph_type, &entries, audit).await?;
    }

    Ok(())
}

/// `SongService::deleteSongsByUser()`, then the `PruneLibrary` listener, which covers the pruning
/// of the songs' own albums, artists and genres.
async fn delete_songs(user_id: i64, files: &mut OrphanedFiles) -> laravel::Result<()> {
    files.songs = db::query!(
        "SELECT path AS location, storage FROM songs WHERE owner_id = {user_id} ORDER BY id"
    )
    .select_as::<StoredFile>()
    .await?;
    if files.songs.is_empty() {
        return Ok(());
    }
    files.transcodes = db::query!(
        "SELECT transcodes.location, songs.storage FROM transcodes \
         JOIN songs ON songs.id = transcodes.song_id WHERE songs.owner_id = {user_id}"
    )
    .select_as::<StoredFile>()
    .await?;

    db::query!("DELETE FROM songs WHERE owner_id = {user_id}")
        .delete()
        .await?;
    db::query!(
        "DELETE FROM albums \
         WHERE NOT EXISTS (SELECT 1 FROM songs WHERE songs.album_id = albums.id)"
    )
    .delete()
    .await?;
    db::query!(
        "DELETE FROM artists \
         WHERE NOT EXISTS (SELECT 1 FROM songs WHERE songs.artist_id = artists.id) \
         AND NOT EXISTS (SELECT 1 FROM albums WHERE albums.artist_id = artists.id)"
    )
    .delete()
    .await?;
    db::query!(
        "DELETE FROM genres \
         WHERE NOT EXISTS (SELECT 1 FROM genre_song WHERE genre_song.genre_id = genres.id)"
    )
    .delete()
    .await?;

    Ok(())
}

#[derive(db::FromRow)]
struct RadioStationRow {
    id: String,
    user_id: i64,
    name: String,
    url: String,
    logo: Option<String>,
    description: Option<String>,
    is_public: bool,
    homepage_url: Option<String>,
}

/// `RadioService::deleteRadioStationsByUser()`, with each station's `deleted` audit.
async fn delete_radio_stations(
    user_id: i64,
    files: &mut OrphanedFiles,
    audit: &AuditContext,
) -> laravel::Result<()> {
    let stations = db::query!(
        "DELETE FROM radio_stations WHERE user_id = {user_id} \
         RETURNING id, user_id::bigint AS user_id, name, url, logo, description, is_public, \
         homepage_url"
    )
    .select_as::<RadioStationRow>()
    .await?;

    let mut entries = Vec::with_capacity(stations.len());
    for station in stations {
        entries.push(AuditEntry {
            auditable_id: station.id.clone(),
            old_values: audited_values([
                ("id", Value::from(station.id)),
                ("user_id", Value::from(station.user_id)),
                ("name", Value::from(station.name)),
                ("url", Value::from(station.url)),
                ("logo", Value::from(station.logo.as_deref())),
                ("description", Value::from(station.description)),
                ("is_public", Value::Bool(station.is_public)),
                ("homepage_url", Value::from(station.homepage_url)),
            ]),
            new_values: "[]".to_owned(),
        });
        files.images.extend(station.logo);
    }

    insert_audits("deleted", "radio-station", &entries, audit).await
}

/// `PodcastService::unsubscribeUserFromAllPodcasts()`, then the `DeletePodcastIfNoSubscribers`
/// listener of each podcast.
async fn unsubscribe_from_all_podcasts(user_id: i64) -> laravel::Result<()> {
    let podcast_ids =
        db::query!("DELETE FROM podcast_user WHERE user_id = {user_id} RETURNING podcast_id")
            .select_as::<String>()
            .await?;
    if podcast_ids.is_empty() {
        return Ok(());
    }

    db::query!(
        "DELETE FROM podcasts WHERE id IN ({...podcast_ids}) \
         AND NOT EXISTS (SELECT 1 FROM podcast_user WHERE podcast_user.podcast_id = podcasts.id)"
    )
    .delete()
    .await?;

    Ok(())
}

/// What an audit records of one model, its values already encoded.
struct AuditEntry {
    auditable_id: String,
    old_values: String,
    new_values: String,
}

/// An audit's values, encoded as `Audit`'s `json` cast does.
fn audited_values<const N: usize>(fields: [(&str, Value); N]) -> String {
    php_json_encode(&Value::Object(Map::from_iter(
        fields.map(|(key, value)| (key.to_owned(), value)),
    )))
}

/// One audit of `event` per entry, in order.
async fn insert_audits(
    event: &str,
    auditable_type: &str,
    entries: &[AuditEntry],
    audit: &AuditContext,
) -> laravel::Result<()> {
    if entries.is_empty() {
        return Ok(());
    }

    let entries: Vec<Value> = entries
        .iter()
        .map(|entry| {
            serde_json::json!({
                "auditable_id": entry.auditable_id,
                "old_values": entry.old_values,
                "new_values": entry.new_values,
            })
        })
        .collect();
    let entries = Value::Array(entries).to_string();
    let seconds = laravel::now().timestamp().as_second();
    let user_type = audit.user_id.map(|_| USER_MORPH_TYPE);
    let (audit_user_id, url, ip_address, user_agent) = (
        audit.user_id,
        &audit.url,
        &audit.ip_address,
        &audit.user_agent,
    );
    db::query!(
        "INSERT INTO audits (old_values, new_values, event, auditable_id, auditable_type, user_id, \
         user_type, tags, ip_address, user_agent, url, updated_at, created_at) \
         SELECT entries.old_values, entries.new_values, {event}, entries.auditable_id, \
         {auditable_type}, {audit_user_id}, {user_type}, NULL, CAST({ip_address} AS inet), \
         {user_agent}, {url}, to_timestamp({seconds}) AT TIME ZONE 'UTC', \
         to_timestamp({seconds}) AT TIME ZONE 'UTC' \
         FROM json_to_recordset(CAST({entries} AS json)) \
         AS entries(auditable_id text, old_values text, new_values text)"
    )
    .update()
    .await?;

    Ok(())
}

/// `AuthenticationService::assignApiKey($user)`: a new key, stored `encrypted` with its hash.
/// `saveQuietly()` records no audit.
pub async fn regenerate_subsonic_api_key(user_id: i64) -> laravel::Result<()> {
    // Eloquent decrypts the stored key to compare it with the new one, so an unreadable one fails
    // the save, unless previous keys are configured.
    if laravel::config().app.previous_keys.is_empty() {
        let stored = db::query!(
            "SELECT subsonic_api_key FROM users \
             WHERE id = {user_id} AND subsonic_api_key IS NOT NULL"
        )
        .select_one_as::<String>()
        .await?;
        if let Some(stored) = stored {
            laravel::crypt::decrypt_string(&stored)?;
        }
    }

    let api_key = laravel::str::uuid().to_string();
    let hash = subsonic_api_key_hash(&api_key)?;
    let encrypted = laravel::crypt::encrypt_string(&api_key)?;
    let seconds = laravel::now().timestamp().as_second();
    db::query!(
        "UPDATE users SET subsonic_api_key = {encrypted}, subsonic_api_key_hash = {hash}, \
         updated_at = to_timestamp({seconds}) AT TIME ZONE 'UTC' WHERE id = {user_id}"
    )
    .update()
    .await?;

    Ok(())
}

/// `ApiKeyAuthenticator::hash()`: `hash_hmac('sha256', $apiKey, config('app.key'))`.
fn subsonic_api_key_hash(api_key: &str) -> laravel::Result<String> {
    let Some(app_key) = laravel::config().app.key.clone() else {
        return Err(laravel::Error::msg(
            "No application encryption key has been specified.",
        ));
    };
    Ok(hex::encode(hmac_sha256(
        app_key.as_bytes(),
        api_key.as_bytes(),
    )))
}

/// RFC 2104 HMAC over SHA-256.
pub(crate) fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};

    const BLOCK_SIZE: usize = 64;
    let mut block = [0_u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }

    let inner_pad: Vec<u8> = block.iter().map(|byte| byte ^ 0x36).collect();
    let outer_pad: Vec<u8> = block.iter().map(|byte| byte ^ 0x5c).collect();
    let mut inner = Sha256::new();
    inner.update(&inner_pad);
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(&outer_pad);
    outer.update(inner.finalize());
    outer.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::crc32;

    #[test]
    fn crc32_matches_its_check_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}
