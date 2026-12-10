use std::collections::{HashMap, HashSet};

use laravel::auth::RequestGuard;
use laravel::db;
use laravel::http::StatusCode;
use laravel::model::create;
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use crate::http::guards::JwtGuard;
use crate::http::requests::new_user::{php_size, wrapped_input};
use crate::http::requests::validation::{ValidationErrorResponse, ValidationErrors};
use crate::models::{Article, Tag, User};

/// `ArticleController::FILTER_LIMIT` and `FILTER_OFFSET`.
const FILTER_LIMIT: u64 = 20;
const FILTER_OFFSET: u64 = 0;

/// `ArticleController::list()`: the latest articles, filtered by tag, author and the user who
/// favorited them. Public: a valid token only adds `favorited` and `author.following`.
pub async fn list(guard: Inject<JwtGuard>, request: Request) -> laravel::Result<Response> {
    let filter = match ArticleListRequest::validate(request.uri().query().unwrap_or_default()) {
        Ok(filter) => filter,
        Err(errors) => return Ok(ValidationErrorResponse::from(errors).into_response()),
    };

    // `Article::list()` then the `havingTag`, `ofAuthor` and `favoredByUser` scopes, each applied
    // only when its filter is truthy in PHP.
    let mut query = Article::query()
        .latest(Article::created_at)
        .limit(filter.limit)
        .offset(filter.offset);
    if let Some(tag) = filter.tag.as_deref().filter(|value| php_truthy(value)) {
        query = query.filter(db::raw!(
            "exists (select * from tags inner join article_tag on tags.id = article_tag.tag_id \
             where articles.id = article_tag.article_id and name = {tag})"
        ));
    }
    if let Some(author) = filter.author.as_deref().filter(|value| php_truthy(value)) {
        query = query.filter(db::raw!(
            "exists (select * from users where articles.author_id = users.id \
             and username = {author})"
        ));
    }
    if let Some(favorited) = filter
        .favorited
        .as_deref()
        .filter(|value| php_truthy(value))
    {
        query = query.filter(db::raw!(
            "exists (select * from users inner join article_favorite \
             on users.id = article_favorite.user_id \
             where articles.id = article_favorite.article_id and username = {favorited})"
        ));
    }
    let articles = query.get().await?;

    let viewer = guard.user(&request).await?;
    let articles = ArticleResource::collect(articles, viewer.as_ref()).await?;

    Ok(ArticlesCollection(articles).into_response())
}

/// `ArticleController::feed()`: the latest articles of the authors the viewer follows. Behind
/// `auth:api`, so the viewer fields are always there.
pub async fn feed(
    Authenticated(viewer): Authenticated<User>,
    request: Request,
) -> laravel::Result<Response> {
    let filter = match FeedRequest::validate(request.uri().query().unwrap_or_default()) {
        Ok(filter) => filter,
        Err(errors) => return Ok(ValidationErrorResponse::from(errors).into_response()),
    };

    // `followedAuthorsOf()`: `whereHas('author')` on the ids of `$user->authors`, which pivots on
    // `author_id` for the viewer and `follower_id` for the followed author.
    let viewer_id = viewer.id;
    let articles = Article::query()
        .latest(Article::created_at)
        .limit(filter.limit)
        .offset(filter.offset)
        .filter(db::raw!(
            "exists (select * from users where articles.author_id = users.id \
             and users.id in (select follower_id from author_follower \
             where author_id = {viewer_id}))"
        ))
        .get()
        .await?;

    let articles = ArticleResource::collect(articles, Some(&viewer)).await?;

    Ok(ArticlesCollection(articles).into_response())
}

/// `ArticleController::show()`: one article by its slug, wrapped in `article`. Public: a valid
/// token only adds `favorited` and `author.following`.
pub async fn show(
    Params(slug): Params<String>,
    guard: Inject<JwtGuard>,
    request: Request,
) -> laravel::Result<Response> {
    let Some(article) = Article::query()
        .filter(Article::slug.eq(slug))
        .first()
        .await?
    else {
        return Ok(model_not_found());
    };

    let viewer = guard.user(&request).await?;
    let mut articles = ArticleResource::collect(vec![article], viewer.as_ref()).await?;

    let mut body = Map::new();
    body.insert("article".to_owned(), Value::Object(articles.remove(0)));

    Ok(Json(body).into_response())
}

/// `ArticleController::create()`: validates `NewArticleRequest`, creates the article for the
/// `auth:api` user, attaches its tags and answers `201` with `ArticleResource`.
pub async fn create(
    Authenticated(viewer): Authenticated<User>,
    request: Request,
) -> laravel::Result<Response> {
    let data = wrapped_input(&request, "article");
    let input = match NewArticleRequest::validate(&data).await? {
        Ok(input) => input,
        Err(errors) => return Ok(ValidationErrorResponse::from(errors).into_response()),
    };

    // Eloquent formats fresh timestamps with the PostgreSQL grammar's `Y-m-d H:i:s`.
    let now = Timestamp::from_second(laravel::now().timestamp().as_second())
        .map_err(|error| laravel::Error::msg(error.to_string()))?;
    let article = create!(Article {
        author_id: viewer.id,
        slug: input.slug,
        title: input.title,
        description: input.description,
        body: input.body,
        created_at: now,
        updated_at: now,
    })
    .await?;

    if let Some(tags) = input.tags {
        attach_tags(&article, tags, now).await?;
    }

    let mut articles = ArticleResource::collect(vec![article], Some(&viewer)).await?;
    let mut body = Map::new();
    body.insert("article".to_owned(), Value::Object(articles.remove(0)));

    Ok((StatusCode::CREATED, Json(body)).into_response())
}

/// `ArticleController::update()`: validates `UpdateArticleRequest` before the controller runs,
/// then answers `404` for an unknown slug, `403` when the `auth:api` user isn't the author, and
/// `ArticleResource` once the validated fields are saved.
pub async fn update(
    Authenticated(viewer): Authenticated<User>,
    Params(slug): Params<String>,
    request: Request,
) -> laravel::Result<Response> {
    // `BaseArticleRequest::rules()` and the controller look the article up by the same slug.
    let article = Article::query()
        .filter(Article::slug.eq(slug))
        .first()
        .await?;

    let data = wrapped_input(&request, "article");
    let input = match UpdateArticleRequest::validate(&data, article.as_ref()).await? {
        Ok(input) => input,
        Err(errors) => return Ok(ValidationErrorResponse::from(errors).into_response()),
    };

    let Some(mut article) = article else {
        return Ok(model_not_found());
    };
    // `ArticlePolicy::update()`.
    if article.author_id != viewer.id {
        let mut body = Map::new();
        body.insert(
            "message".to_owned(),
            Value::from("This action is unauthorized."),
        );
        return Ok((StatusCode::FORBIDDEN, Json(body)).into_response());
    }

    // Eloquent's `save()` writes only the dirty attributes, and nothing at all when none is.
    let slug = input.slug.filter(|value| *value != article.slug);
    let title = input.title.filter(|value| *value != article.title);
    let description = input
        .description
        .filter(|value| *value != article.description);
    let body = input.body.filter(|value| *value != article.body);
    if slug.is_some() || title.is_some() || description.is_some() || body.is_some() {
        // Eloquent formats fresh timestamps with the PostgreSQL grammar's `Y-m-d H:i:s`.
        let now = Timestamp::from_second(laravel::now().timestamp().as_second())
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        let mut update = article.update().updated_at(now);
        if let Some(slug) = slug {
            update = update.slug(slug);
        }
        if let Some(title) = title {
            update = update.title(title);
        }
        if let Some(description) = description {
            update = update.description(description);
        }
        if let Some(body) = body {
            update = update.body(body);
        }
        update.await?;
    }

    let mut articles = ArticleResource::collect(vec![article], Some(&viewer)).await?;
    let mut body = Map::new();
    body.insert("article".to_owned(), Value::Object(articles.remove(0)));

    Ok(Json(body).into_response())
}

/// `ArticleController::delete()`: `404` for an unknown slug, `403` when the `auth:api` user isn't
/// the author, else deletes the article (its comments, tags and favorites cascade in the schema)
/// and answers `models.article.deleted`.
pub async fn delete(
    Authenticated(viewer): Authenticated<User>,
    Params(slug): Params<String>,
) -> laravel::Result<Response> {
    let Some(article) = Article::query()
        .filter(Article::slug.eq(slug))
        .first()
        .await?
    else {
        return Ok(model_not_found());
    };
    // `ArticlePolicy::delete()` defers to `update()`.
    if article.author_id != viewer.id {
        let mut body = Map::new();
        body.insert(
            "message".to_owned(),
            Value::from("This action is unauthorized."),
        );
        return Ok((StatusCode::FORBIDDEN, Json(body)).into_response());
    }

    article.delete().await?;

    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from("Article deleted."));

    Ok(Json(body).into_response())
}

/// `Article::attachTags()`:`Tag::firstOrCreate()` then `syncWithoutDetaching()` for each name,
/// so a repeated name is linked once, in the order the names came.
async fn attach_tags(article: &Article, names: Vec<String>, now: Timestamp) -> laravel::Result<()> {
    let mut unique_names: Vec<String> = Vec::new();
    for name in names {
        if !unique_names.contains(&name) {
            unique_names.push(name);
        }
    }
    if unique_names.is_empty() {
        return Ok(());
    }

    let mut ids: HashMap<String, i64> = Tag::query()
        .filter(Tag::name.is_in(unique_names.clone()))
        .get()
        .await?
        .into_iter()
        .map(|tag| (tag.name, tag.id))
        .collect();

    let mut tag_ids = Vec::with_capacity(unique_names.len());
    for name in unique_names {
        let id = match ids.get(&name) {
            Some(id) => *id,
            None => {
                let tag = create!(Tag {
                    name: name.clone(),
                    created_at: now,
                    updated_at: now,
                })
                .await?;
                ids.insert(name, tag.id);
                tag.id
            }
        };
        tag_ids.push(id);
    }

    article.tags().attach(tag_ids).await?;

    Ok(())
}

/// `NewArticleRequest`'s validated input. `tags` is `tagList` when it was sent.
struct NewArticleRequest {
    title: String,
    slug: String,
    description: String,
    body: String,
    tags: Option<Vec<String>>,
}

impl NewArticleRequest {
    /// `BaseArticleRequest::prepareForValidation()` then the rules `array_merge_recursive()`
    /// builds: the base `string|max` rules come before `required`, so a present non-string value
    /// collects both messages, and `slug` is `Str::slug()` of a string `title`, never the input's.
    async fn validate(
        data: &Map<String, Value>,
    ) -> laravel::Result<Result<Self, ValidationErrors>> {
        let mut data = data.clone();
        match data.get("title").and_then(Value::as_str).map(Str::slug) {
            Some(slug) => data.insert("slug".to_owned(), Value::from(slug)),
            None => data.remove("slug"),
        };

        let mut errors = ValidationErrors::default();

        Self::string_field(&data, "title", Some(255), &mut errors);
        errors.required(&data, "title");
        if let Some(slug) = Self::string_field(&data, "slug", Some(255), &mut errors)
            && let Some(slug) = slug.as_str()
            && Article::query()
                .filter(Article::slug.eq(slug.to_owned()))
                .first()
                .await?
                .is_some()
        {
            errors.add("slug", "The slug has already been taken.");
        }
        errors.required(&data, "slug");
        Self::string_field(&data, "description", Some(510), &mut errors);
        errors.required(&data, "description");
        Self::string_field(&data, "body", None, &mut errors);
        errors.required(&data, "body");

        // `tagList` is `sometimes|array`; Laravel shows it as `tag list`.
        let tag_list = data.get("tagList");
        if let Some(tag_list) = tag_list.filter(|value| !php_blank(value))
            && !matches!(tag_list, Value::Array(_) | Value::Object(_))
        {
            errors.add("tagList", "The tag list must be an array.");
        }
        // `tagList.*` is `required|string|max:255`, under the raw `tagList.<key>` name.
        let items: Vec<(String, &Value)> = match tag_list {
            Some(Value::Array(items)) => items
                .iter()
                .enumerate()
                .map(|(index, item)| (format!("tagList.{index}"), item))
                .collect(),
            Some(Value::Object(map)) => map
                .iter()
                .map(|(key, item)| (format!("tagList.{key}"), item))
                .collect(),
            _ => Vec::new(),
        };
        let item_data: Map<String, Value> = items
            .iter()
            .map(|(attribute, item)| (attribute.clone(), (*item).clone()))
            .collect();
        for (attribute, _) in &items {
            let Some(item) = errors.required(&item_data, attribute) else {
                continue;
            };
            if !item.is_string() {
                errors.add(attribute, &format!("The {attribute} must be a string."));
            }
            if php_size(item) > 255 {
                add_max_error(&mut errors, attribute, item, 255);
            }
        }

        if !errors.is_empty() {
            return Ok(Err(errors));
        }

        let text = |name: &str| data[name].as_str().unwrap_or_default().to_owned();
        let tags = tag_list.map(|_| {
            items
                .iter()
                .filter_map(|(_, item)| item.as_str().map(str::to_owned))
                .collect()
        });

        Ok(Ok(Self {
            title: text("title"),
            slug: text("slug"),
            description: text("description"),
            body: text("body"),
            tags,
        }))
    }

    /// The `string` and `max` rules, which Laravel skips for a missing field or a string PHP's
    /// `trim()` empties. Returns the value they ran on.
    fn string_field<'a>(
        data: &'a Map<String, Value>,
        attribute: &str,
        max: Option<usize>,
        errors: &mut ValidationErrors,
    ) -> Option<&'a Value> {
        let value = data.get(attribute).filter(|value| !php_blank(value))?;
        if !value.is_string() {
            errors.add(attribute, &format!("The {attribute} must be a string."));
        }
        if let Some(max) = max
            && php_size(value) > max
        {
            add_max_error(errors, attribute, value, max);
        }

        Some(value)
    }
}

/// `UpdateArticleRequest`'s validated input: the fields that were sent.
struct UpdateArticleRequest {
    title: Option<String>,
    slug: Option<String>,
    description: Option<String>,
    body: Option<String>,
}

impl UpdateArticleRequest {
    /// `BaseArticleRequest::prepareForValidation()` then the rules `array_merge_recursive()`
    /// builds: each field's `string|max` (and `slug`'s `unique`, ignoring `article`) come before
    /// its `required_without_all` or `required_with` rule.
    async fn validate(
        data: &Map<String, Value>,
        article: Option<&Article>,
    ) -> laravel::Result<Result<Self, ValidationErrors>> {
        let mut data = data.clone();
        match data.get("title").and_then(Value::as_str).map(Str::slug) {
            Some(slug) => data.insert("slug".to_owned(), Value::from(slug)),
            None => data.remove("slug"),
        };
        let filled = |attribute: &str| {
            ValidationErrors::default()
                .required(&data, attribute)
                .is_some()
        };

        let mut errors = ValidationErrors::default();

        NewArticleRequest::string_field(&data, "title", Some(255), &mut errors);
        if !filled("description") && !filled("body") && !filled("title") {
            errors.add(
                "title",
                "The title field is required when none of description / body are present.",
            );
        }

        if let Some(slug) = NewArticleRequest::string_field(&data, "slug", Some(255), &mut errors)
            // `unique` doesn't run once an earlier rule of the attribute has failed.
            && let Some(slug) = slug.as_str().filter(|slug| slug.chars().count() <= 255)
        {
            let mut taken = Article::query().filter(Article::slug.eq(slug.to_owned()));
            if let Some(article) = article {
                taken = taken.filter(Article::id.ne(article.id));
            }
            if taken.first().await?.is_some() {
                errors.add("slug", "The slug has already been taken.");
            }
        }
        if filled("title") && !filled("slug") {
            errors.add("slug", "The slug field is required when title is present.");
        }

        NewArticleRequest::string_field(&data, "description", Some(510), &mut errors);
        if !filled("title") && !filled("body") && !filled("description") {
            errors.add(
                "description",
                "The description field is required when none of title / body are present.",
            );
        }

        NewArticleRequest::string_field(&data, "body", None, &mut errors);
        if !filled("title") && !filled("description") && !filled("body") {
            errors.add(
                "body",
                "The body field is required when none of title / description are present.",
            );
        }

        if !errors.is_empty() {
            return Ok(Err(errors));
        }

        let text = |name: &str| data.get(name).and_then(Value::as_str).map(str::to_owned);

        Ok(Ok(Self {
            title: text("title"),
            slug: text("slug"),
            description: text("description"),
            body: text("body"),
        }))
    }
}

/// A string PHP's `trim()` empties, on which Laravel runs only implicit rules.
fn php_blank(value: &Value) -> bool {
    value.as_str().is_some_and(|string| {
        string
            .trim_matches([' ', '\t', '\n', '\r', '\0', '\u{b}'])
            .is_empty()
    })
}

/// Adds `validation.max`, by `getAttributeType()`: an array counts items, anything else characters.
fn add_max_error(errors: &mut ValidationErrors, attribute: &str, value: &Value, max: usize) {
    let message = match value {
        Value::Array(_) | Value::Object(_) => {
            format!("The {attribute} must not have more than {max} items.")
        }
        _ => format!("The {attribute} must not be greater than {max} characters."),
    };
    errors.add(attribute, &message);
}

/// `Handler::register()`'s answer to a `ModelNotFoundException`: `models.resource.404`.
fn model_not_found() -> Response {
    let mut body = Map::new();
    body.insert("message".to_owned(), Value::from("Resource not found."));

    (StatusCode::NOT_FOUND, Json(body)).into_response()
}

/// `ArticleListRequest` after `TrimStrings` and `ConvertEmptyStringsToNull`: `limit` and `offset`
/// are `sometimes|integer|min:0`; `tag`, `author` and `favorited` are `sometimes|string`.
struct ArticleListRequest {
    limit: u64,
    offset: u64,
    tag: Option<String>,
    author: Option<String>,
    favorited: Option<String>,
}

impl ArticleListRequest {
    fn validate(query: &str) -> Result<Self, ValidationErrors> {
        let input = QueryInput::parse(query);
        let mut errors = ValidationErrors::default();

        let limit = Self::non_negative_integer(&input, "limit", FILTER_LIMIT, &mut errors);
        let offset = Self::non_negative_integer(&input, "offset", FILTER_OFFSET, &mut errors);
        let tag = Self::string(&input, "tag", &mut errors);
        let author = Self::string(&input, "author", &mut errors);
        let favorited = Self::string(&input, "favorited", &mut errors);

        if !errors.is_empty() {
            return Err(errors);
        }

        Ok(Self {
            limit,
            offset,
            tag,
            author,
            favorited,
        })
    }

    fn non_negative_integer(
        input: &QueryInput,
        name: &str,
        default: u64,
        errors: &mut ValidationErrors,
    ) -> u64 {
        let Some(value) = input.get(name) else {
            return default;
        };

        let integer = match value {
            InputValue::String(string) => php_filter_int(string),
            InputValue::Null | InputValue::Array => None,
        };
        if integer.is_none() {
            errors.add(name, &format!("The {name} must be an integer."));
        }
        // `getSize()` compares the number itself only when the value is numeric; a string's
        // length, an array's count and null's `0` are never below `0`.
        let below_zero = match value {
            InputValue::String(string) => php_numeric(string).is_some_and(|number| number < 0.0),
            InputValue::Null | InputValue::Array => false,
        };
        if below_zero {
            errors.add(name, &format!("The {name} must be at least 0."));
        }

        // A negative integer has failed `min:0` above, so this value is only kept when valid.
        integer.map_or(0, i64::unsigned_abs)
    }

    fn string(input: &QueryInput, name: &str, errors: &mut ValidationErrors) -> Option<String> {
        match input.get(name)? {
            InputValue::String(string) => Some(string.clone()),
            InputValue::Null | InputValue::Array => {
                errors.add(name, &format!("The {name} must be a string."));
                None
            }
        }
    }
}

/// `FeedRequest`: only `limit` and `offset`, both `sometimes|integer|min:0`.
struct FeedRequest {
    limit: u64,
    offset: u64,
}

impl FeedRequest {
    fn validate(query: &str) -> Result<Self, ValidationErrors> {
        let input = QueryInput::parse(query);
        let mut errors = ValidationErrors::default();

        let limit =
            ArticleListRequest::non_negative_integer(&input, "limit", FILTER_LIMIT, &mut errors);
        let offset =
            ArticleListRequest::non_negative_integer(&input, "offset", FILTER_OFFSET, &mut errors);

        if !errors.is_empty() {
            return Err(errors);
        }

        Ok(Self { limit, offset })
    }
}

/// A query string value as PHP parses it and the global middleware leave it.
#[derive(Debug, PartialEq)]
enum InputValue {
    String(String),
    Null,
    /// `name[]=…` or `name[key]=…`: no rule here accepts an array, so its items don't matter.
    Array,
}

/// `$_GET` for the keys this request reads: the last value of a key wins, and a bracketed key
/// such as `limit[]` makes an array.
#[derive(Debug, Default)]
struct QueryInput(HashMap<String, InputValue>);

impl QueryInput {
    fn parse(query: &str) -> Self {
        let mut input = HashMap::new();
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            match key.split_once('[') {
                Some((name, rest)) if rest.contains(']') => {
                    input.insert(name.to_owned(), InputValue::Array);
                }
                _ => {
                    let trimmed =
                        value.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');
                    let value = match trimmed {
                        "" => InputValue::Null,
                        _ => InputValue::String(trimmed.to_owned()),
                    };
                    input.insert(key.into_owned(), value);
                }
            }
        }

        Self(input)
    }

    fn get(&self, name: &str) -> Option<&InputValue> {
        self.0.get(name)
    }
}

/// `ArticlesCollection`: the articles under `articles`, then `articlesCount`.
struct ArticlesCollection(Vec<Map<String, Value>>);

impl IntoResponse for ArticlesCollection {
    fn into_response(self) -> Response {
        let count = self.0.len();
        let mut body = Map::new();
        body.insert(
            "articles".to_owned(),
            Value::Array(self.0.into_iter().map(Value::Object).collect()),
        );
        body.insert("articlesCount".to_owned(), Value::from(count));

        Json(body).into_response()
    }
}

#[derive(db::FromRow)]
struct ArticleTag {
    article_id: i64,
    name: String,
}

#[derive(db::FromRow)]
struct FavoritesCount {
    article_id: i64,
    count: i64,
}

/// `ArticleResource` with its `ProfileResource` author. The relations PHP lazy-loads per article
/// are loaded here for the whole page at once.
pub(crate) struct ArticleResource;

impl ArticleResource {
    pub(crate) async fn collect(
        articles: Vec<Article>,
        viewer: Option<&User>,
    ) -> laravel::Result<Vec<Map<String, Value>>> {
        if articles.is_empty() {
            return Ok(Vec::new());
        }

        let ids: Vec<i64> = articles.iter().map(|article| article.id).collect();
        let author_ids: Vec<i64> = articles
            .iter()
            .map(|article| article.author_id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();

        // The `tags` relation's query, without an `ORDER BY` as in PHP.
        let mut tags: HashMap<i64, Vec<String>> = HashMap::new();
        for row in db::query!(
            "select article_tag.article_id, tags.name from tags \
             inner join article_tag on tags.id = article_tag.tag_id \
             where article_tag.article_id in ({...ids})"
        )
        .select_as::<ArticleTag>()
        .await?
        {
            tags.entry(row.article_id).or_default().push(row.name);
        }

        let favorites_counts: HashMap<i64, i64> = db::query!(
            "select article_favorite.article_id, count(*) as count from users \
             inner join article_favorite on users.id = article_favorite.user_id \
             where article_favorite.article_id in ({...ids}) \
             group by article_favorite.article_id"
        )
        .select_as::<FavoritesCount>()
        .await?
        .into_iter()
        .map(|row| (row.article_id, row.count))
        .collect();

        let authors: HashMap<i64, User> = User::find_many(author_ids.iter().copied())
            .await?
            .into_iter()
            .map(|author| (author.id, author))
            .collect();

        let (favorited, following) = match viewer {
            Some(viewer) => {
                let viewer_id = viewer.id;
                let favorited: HashSet<i64> = db::query!(
                    "select article_id from article_favorite \
                     where user_id = {viewer_id} and article_id in ({...ids})"
                )
                .select_as::<i64>()
                .await?
                .into_iter()
                .collect();
                // `User::authors()` pivots on `author_id` for the user itself and `follower_id`
                // for the related user, so `following()` reads the columns this way round.
                let following: HashSet<i64> = db::query!(
                    "select follower_id from author_follower \
                     where author_id = {viewer_id} and follower_id in ({...author_ids})"
                )
                .select_as::<i64>()
                .await?
                .into_iter()
                .collect();
                (Some(favorited), Some(following))
            }
            None => (None, None),
        };

        articles
            .into_iter()
            .map(|article| {
                let author = authors.get(&article.author_id).ok_or_else(|| {
                    laravel::Error::msg(format!(
                        "Article {} has no author {}.",
                        article.id, article.author_id
                    ))
                })?;

                let mut profile = Map::new();
                profile.insert("username".to_owned(), Value::from(author.username.clone()));
                profile.insert("bio".to_owned(), Value::from(author.bio.clone()));
                profile.insert("image".to_owned(), Value::from(author.image.clone()));
                if let Some(following) = &following {
                    profile.insert(
                        "following".to_owned(),
                        Value::from(following.contains(&author.id)),
                    );
                }

                let mut resource = Map::new();
                resource.insert("slug".to_owned(), Value::from(article.slug));
                resource.insert("title".to_owned(), Value::from(article.title));
                resource.insert("description".to_owned(), Value::from(article.description));
                resource.insert("body".to_owned(), Value::from(article.body));
                resource.insert(
                    "tagList".to_owned(),
                    Value::from(tags.remove(&article.id).unwrap_or_default()),
                );
                resource.insert("createdAt".to_owned(), json_date(article.created_at));
                resource.insert("updatedAt".to_owned(), json_date(article.updated_at));
                if let Some(favorited) = &favorited {
                    resource.insert(
                        "favorited".to_owned(),
                        Value::from(favorited.contains(&article.id)),
                    );
                }
                resource.insert(
                    "favoritesCount".to_owned(),
                    Value::from(favorites_counts.get(&article.id).copied().unwrap_or(0)),
                );
                resource.insert("author".to_owned(), Value::Object(profile));

                Ok(resource)
            })
            .collect()
    }
}

/// `Model::serializeDate()`: Carbon's `toJSON()`, in UTC with microseconds.
fn json_date(timestamp: Option<Timestamp>) -> Value {
    timestamp.map_or(Value::Null, |timestamp| {
        Value::from(timestamp.strftime("%Y-%m-%dT%H:%M:%S.%6fZ").to_string())
    })
}

/// A non-empty string other than `"0"`.
fn php_truthy(value: &str) -> bool {
    !value.is_empty() && value != "0"
}

/// `filter_var($value, FILTER_VALIDATE_INT)` on a string: optional surrounding whitespace, an
/// optional sign, then `0` or digits without a leading zero, within `PHP_INT_MIN..=PHP_INT_MAX`.
fn php_filter_int(value: &str) -> Option<i64> {
    let trimmed = value.trim_matches([' ', '\t', '\r', '\u{b}', '\0', '\n']);
    let digits = trimmed.strip_prefix(['-', '+']).unwrap_or(trimmed);
    if digits.is_empty()
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
        || (digits.len() > 1 && digits.starts_with('0'))
    {
        return None;
    }

    let unsigned = trimmed.strip_prefix('+').unwrap_or(trimmed);
    unsigned.parse().ok()
}

/// `is_numeric()` on a string, with its value: optional surrounding whitespace, an optional sign,
/// decimal digits with an optional fraction, and an optional exponent.
fn php_numeric(value: &str) -> Option<f64> {
    let trimmed = value
        .trim_start_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}'])
        .trim_end_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']);
    let bytes = trimmed.as_bytes();
    let digits_from = |start: usize| {
        bytes[start..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count()
    };

    let mut end = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let integer = digits_from(end);
    end += integer;
    let mut fraction = 0;
    if bytes.get(end) == Some(&b'.') {
        fraction = digits_from(end + 1);
        end += 1 + fraction;
    }
    if integer == 0 && fraction == 0 {
        return None;
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits_from(end + 1 + sign);
        if exponent == 0 {
            return None;
        }
        end += 1 + sign + exponent;
    }

    (end == bytes.len()).then(|| trimmed.parse().ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_int_follows_php() {
        for (value, expected) in [
            ("0", Some(0)),
            ("-0", Some(0)),
            ("+5", Some(5)),
            ("25", Some(25)),
            ("-123", Some(-123)),
            ("05", None),
            ("0.123", None),
            ("1e3", None),
            ("string", None),
            ("", None),
            ("-", None),
            ("9223372036854775807", Some(i64::MAX)),
            ("9223372036854775808", None),
        ] {
            assert_eq!(php_filter_int(value), expected, "{value}");
        }
    }

    #[test]
    fn is_numeric_follows_php() {
        for (value, expected) in [
            ("1", Some(1.0)),
            ("-1.5", Some(-1.5)),
            (".5", Some(0.5)),
            ("1.", Some(1.0)),
            ("-1e3", Some(-1000.0)),
            ("0x1A", None),
            (".", None),
            ("1e", None),
            ("abc", None),
            ("", None),
        ] {
            assert_eq!(php_numeric(value), expected, "{value}");
        }
    }

    #[test]
    fn dates_serialize_like_carbon_to_json() {
        let timestamp: Timestamp = "2021-05-23T15:08:28.5Z".parse().unwrap();

        assert_eq!(
            json_date(Some(timestamp)),
            Value::from("2021-05-23T15:08:28.500000Z")
        );
        assert_eq!(json_date(None), Value::Null);
    }

    #[test]
    fn query_input_trims_nulls_empties_and_spots_arrays() {
        let input =
            QueryInput::parse("limit=+7+&offset=&tag[]=a&author=x&author=y&favorited%5B0%5D=z");

        assert_eq!(
            input.get("limit"),
            Some(&InputValue::String("7".to_owned()))
        );
        assert_eq!(input.get("offset"), Some(&InputValue::Null));
        assert_eq!(input.get("tag"), Some(&InputValue::Array));
        assert_eq!(
            input.get("author"),
            Some(&InputValue::String("y".to_owned()))
        );
        assert_eq!(input.get("favorited"), Some(&InputValue::Array));
        assert_eq!(input.get("missing"), None);
    }

    #[test]
    fn validation_collects_every_failing_rule_in_order() {
        let Err(errors) = ArticleListRequest::validate("limit=-1.5&offset=string&tag=") else {
            panic!("the input is invalid");
        };

        let response = ValidationErrorResponse::from(errors);

        let expected: Value = serde_json::from_str(
            r#"{
                "limit": ["The limit must be an integer.", "The limit must be at least 0."],
                "offset": ["The offset must be an integer."],
                "tag": ["The tag must be a string."]
            }"#,
        )
        .unwrap();
        assert_eq!(Value::Object(response.errors), expected);
        assert_eq!(
            response.message,
            "The limit must be an integer. (and 3 more errors)"
        );
    }
}
