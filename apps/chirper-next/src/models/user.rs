use laravel::hash::PasswordHash;
use laravel::mail::Address;
use laravel::model::model;
use laravel::notification::ReceivesMail;
use laravel::time::Timestamp;

/// `created_at` is left out: the PHP model has no timestamps, so the database default fills it.
#[model]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    pub email_verified_at: Option<Timestamp>,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<String>,
}

impl ReceivesMail for User {
    fn mail_address(&self) -> Option<Address> {
        Some(Address::new(&self.email))
    }
}
