use crate::{
    accounts::{filled, money, rupees, user_id},
    escape, page,
    transactions::{categories, chip, group, save, Entry, EXPENSES},
    App, Flash,
};
use axum::{
    extract::{Form, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::Row;

#[derive(Deserialize)]
pub struct Item {
    name: String,
    kind: String,
    amount: String,
    day: i16,
    account: i64,
    expense_category: Option<String>,
}

#[derive(Deserialize)]
pub struct Id {
    id: i64,
}

pub async fn list(State(app): State<App>, headers: HeaderMap, Query(q): Query<Flash>) -> Response {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session").into_response() };
    let Some(keys) = &app.passkeys else { return Redirect::to("/home").into_response() };
    let items = sqlx::query(
        "SELECT r.id, r.name, r.kind, r.amount::text AS amount, r.day, a.name AS account
         FROM minto_recurring r LEFT JOIN minto_accounts a ON a.id = r.account_id
         WHERE r.user_id = $1 ORDER BY r.day, r.id",
    )
    .bind(&uid)
    .fetch_all(&keys.db)
    .await;
    let Ok(items) = items else { return page("Recurring", Some("error"), "").into_response() };

    let mut list = String::new();
    for row in &items {
        let id: i64 = row.get("id");
        let account = row.get::<Option<String>, _>("account").unwrap_or_else(|| "Account removed".into());
        list += &format!(
            "<section><b>{}</b><div>{} · {}</div><div>Day {} · {}</div>\
<form method=post action=/recurring/record><input type=hidden name=id value={id}><button>Record now</button></form>\
<form method=post action=/recurring/remove onsubmit=\"return confirm('Remove this item?')\"><input type=hidden name=id value={id}><button class=quiet>Remove</button></form></section>",
            escape(&row.get::<String, _>("name")),
            if row.get::<String, _>("kind") == "income" { "Income" } else { "Expense" },
            rupees(&row.get::<String, _>("amount")),
            row.get::<i16, _>("day"),
            escape(&account),
        );
    }

    if list.is_empty() {
        list = "<p>No recurring items yet.</p>".into();
    }
    let body = format!("<p><a class=button href=/recurring/new>Add recurring</a></p><div class=cols>{list}</div>");
    page("Recurring", q.msg.as_deref(), &body).into_response()
}

pub async fn new_page(State(app): State<App>, headers: HeaderMap, Query(q): Query<Flash>) -> Response {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session").into_response() };
    let Some(keys) = &app.passkeys else { return Redirect::to("/home").into_response() };
    let accounts = sqlx::query("SELECT id, name FROM minto_accounts WHERE user_id = $1 ORDER BY created_at")
        .bind(&uid)
        .fetch_all(&keys.db)
        .await;
    let Ok(accounts) = accounts else { return page("Add recurring", Some("error"), "").into_response() };

    let form = if accounts.is_empty() {
        "<p>Add an account first.</p><p><a class=button href=/accounts/new>Add account</a></p>".to_string()
    } else {
        let radios: String = accounts
            .iter()
            .map(|r| chip("account", &r.get::<i64, _>("id").to_string(), &escape(&r.get::<String, _>("name")), false))
            .collect();
        format!(
            "<form method=post action=/recurring class=entry><div class=chips>{}{}</div>\
<input name=name placeholder=\"Name (e.g. Rent, Salary)\" maxlength=60 required>\
<input name=amount type=number min=0.01 step=0.01 inputmode=decimal placeholder=Amount required>\
<input name=day type=number min=1 max=31 inputmode=numeric placeholder=\"Day of month\" required>\
{}<fieldset data-for=expense>{}</fieldset><button>Save</button></form><p><a href=/recurring>Cancel</a></p><script src=/accounts.js defer></script>",
            chip("kind", "expense", "Expense", true),
            chip("kind", "income", "Income", false),
            group("Account", radios),
            categories("expense_category", &EXPENSES),
        )
    };
    page("Add recurring", q.msg.as_deref(), &form).into_response()
}

pub async fn add(State(app): State<App>, headers: HeaderMap, Form(f): Form<Item>) -> Redirect {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session") };
    let Some(keys) = &app.passkeys else { return Redirect::to("/home") };
    let name = f.name.trim().to_string();
    let amount = money(Some(f.amount));
    let valid = !name.is_empty() && name.chars().count() <= 60 && (1..=31).contains(&f.day) && (f.kind == "expense" || f.kind == "income");
    let Some(amount) = amount.filter(|_| valid) else { return Redirect::to("/recurring/new?msg=badentry") };
    let category = filled(f.expense_category).filter(|c| f.kind == "expense" && EXPENSES.contains(&c.as_str()));
    let saved = sqlx::query(
        "INSERT INTO minto_recurring (user_id, name, kind, amount, day, account_id, category)
         SELECT $1, $2, $3, $4::numeric, $5, id, $7 FROM minto_accounts WHERE id = $6 AND user_id = $1",
    )
    .bind(uid)
    .bind(name)
    .bind(f.kind)
    .bind(amount)
    .bind(f.day)
    .bind(f.account)
    .bind(category)
    .execute(&keys.db)
    .await;
    let ok = saved.is_ok_and(|r| r.rows_affected() == 1);
    Redirect::to(if ok { "/recurring?msg=recurring" } else { "/recurring/new?msg=badentry" })
}

pub async fn record(State(app): State<App>, headers: HeaderMap, Form(f): Form<Id>) -> Redirect {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session") };
    let Some(keys) = &app.passkeys else { return Redirect::to("/home") };
    let row = sqlx::query(
        "WITH d AS (SELECT (now() AT TIME ZONE 'Asia/Kolkata')::date AS today),
         r AS (SELECT * FROM minto_recurring WHERE id = $1 AND user_id = $2),
         c AS (SELECT make_date(extract(year FROM m)::int, extract(month FROM m)::int,
                 LEAST(r.day::int, extract(day FROM m + interval '1 month - 1 day')::int)) AS due
               FROM r, d, generate_series(date_trunc('month', d.today::timestamp) - interval '1 month',
                 date_trunc('month', d.today::timestamp) + interval '1 month', interval '1 month') m)
         SELECT r.name, r.kind, r.amount::text AS amount, r.account_id, r.category, d.today::text AS today,
           (SELECT to_char(due, 'YYYY-MM') FROM c ORDER BY abs(due - d.today), due LIMIT 1) AS cycle
         FROM r, d",
    )
    .bind(f.id)
    .bind(&uid)
    .fetch_optional(&keys.db)
    .await;
    let Ok(Some(row)) = row else { return Redirect::to("/recurring?msg=error") };
    let entry = Entry::recurring(
        format!("recurring-{}-{}", f.id, row.get::<String, _>("cycle")),
        row.get("kind"),
        row.get("amount"),
        row.get("today"),
        row.get("account_id"),
        row.get("category"),
        row.get("name"),
    );
    let result = save(&keys.db, &uid, entry).await.unwrap_or("badentry");
    Redirect::to(&format!("/recurring?msg={}", if result == "duplicate" { "already" } else { result }))
}

pub async fn remove(State(app): State<App>, headers: HeaderMap, Form(f): Form<Id>) -> Redirect {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session") };
    let Some(keys) = &app.passkeys else { return Redirect::to("/home") };
    let done = sqlx::query("DELETE FROM minto_recurring WHERE id = $1 AND user_id = $2")
        .bind(f.id)
        .bind(uid)
        .execute(&keys.db)
        .await;
    Redirect::to(if done.is_ok() { "/recurring" } else { "/recurring?msg=error" })
}
