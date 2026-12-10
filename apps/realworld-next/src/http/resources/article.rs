use std::collections::{HashMap, HashSet};

use laravel::db;
use laravel::time::Timestamp;
use serde_json::{Map, Value};

use crate::models::{Article, User};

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
pub struct ArticleResource;

impl ArticleResource {
    pub async fn collect(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_serialize_like_carbon_to_json() {
        let timestamp: Timestamp = "2021-05-23T15:08:28.5Z".parse().unwrap();

        assert_eq!(
            json_date(Some(timestamp)),
            Value::from("2021-05-23T15:08:28.500000Z")
        );
        assert_eq!(json_date(None), Value::Null);
    }
}
