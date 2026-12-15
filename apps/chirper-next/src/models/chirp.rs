use laravel::event::{Event, listener};
use laravel::mail::Message;
use laravel::model::{BelongsTo, Created, model};
use laravel::notification;
use laravel::prelude::*;
use laravel::time::Timestamp;
use laravel::view::minijinja::{Environment, context};

use crate::models::User;

#[model]
pub struct Chirp {
    pub id: i64,
    pub creator_id: i64,
    pub message: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to]
    pub creator: BelongsTo<User>,
}

/// `ChirpObserver::created`: tells every other user. Sent now, as the PHP app's `sync` queue does.
#[listener]
pub async fn notify_other_users(event: Event<Created<Chirp>>) -> laravel::Result<()> {
    let chirp = &event.model;
    let others = User::query()
        .filter(User::id.ne(chirp.creator_id))
        .get()
        .await?;
    if others.is_empty() {
        return Ok(());
    }

    let creator = User::find_or_fail(chirp.creator_id).await?;
    notification::to(&others)
        .send(ChirpCreated {
            creator_name: creator.name,
            message: chirp.message.clone(),
        })
        .await?;
    Ok(())
}

/// The `ChirpCreated` notification.
pub struct ChirpCreated {
    pub creator_name: String,
    pub message: String,
}

#[notification]
impl ChirpCreated {
    fn mail(&self, _user: &User) -> laravel::Result<Message> {
        let title = format!("New Chirp from {}", self.creator_name);
        let excerpt = one_line(&self.message.limit(50));
        let url = laravel::url::to("/");
        let app_name = &laravel::config().app.name;

        let html = Environment::new().render_named_str(
            "chirp-created.html",
            MAIL_HTML,
            context! { title, excerpt, url, app_name },
        )?;
        let text = format!(
            "{title}\n\n{excerpt}\n\nGo to Chirper: {url}\n\n\
             Thank you for using our application!\n\nRegards,\n{app_name}\n"
        );
        Ok(Message::new().subject(title).html(html).text(text))
    }
}

/// The lines of PHP's `MailMessage`. The `.html` name above makes MiniJinja escape the values.
const MAIL_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head><meta charset="utf-8"><title>{{ title }}</title></head>
<body>
    <h1>{{ title }}</h1>
    <p>{{ excerpt }}</p>
    <p><a href="{{ url }}">Go to Chirper</a></p>
    <p>Thank you for using our application!</p>
    <p>Regards,<br>{{ app_name }}</p>
    <p>If you're having trouble clicking the "Go to Chirper" button, copy and paste the URL below into your web browser: <a href="{{ url }}">{{ url }}</a></p>
</body>
</html>
"#;

/// `SimpleMessage::formatLine`: the trimmed lines of the text, joined by spaces.
fn one_line(text: &str) -> String {
    text.lines().map(str::trim).collect::<Vec<_>>().join(" ")
}
