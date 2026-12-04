use laravel::model::model;

#[model]
pub struct Account {
    pub id: i64,
    pub name: String,
}
