use crate::{accounts::{filled, money, rupees, user_id}, escape, page, App, Flash};
use axum::{
    extract::{Form, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::{PgPool, Row};
use uuid::Uuid;

const KINDS: [(&str, &str); 6] = [
    ("expense", "Expense"),
    ("income", "Income"),
    ("transfer", "Transfer"),
    ("investment", "Investment"),
    ("lent", "Money lent"),
    ("repaid", "Money returned to me"),
];
const EXPENSES: [&str; 10] = ["food", "travel", "bills", "shopping", "health", "insurance", "entertainment", "groceries", "rent", "other"];
const INVESTMENTS: [&str; 9] = ["mutual_fund", "stocks", "sip", "fixed_deposit", "recurring_deposit", "gold", "ppf_nps", "crypto", "other"];

#[derive(Deserialize)]
pub struct Entry {
    key: String,
    kind: String,
    amount: String,
    date: String,
    account: Option<i64>,
    to: Option<String>,
    expense_category: Option<String>,
    investment_category: Option<String>,
    person: Option<String>,
    note: Option<String>,
}

fn title(value: &str) -> String {
    let text = value.replace('_', " ");
    let mut chars = text.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

fn choices(list: &[&str]) -> String {
    list.iter().map(|v| format!("<option value={v}>{}</option>", title(v))).collect()
}

pub async fn new_page(State(app): State<App>, headers: HeaderMap, Query(q): Query<Flash>) -> Response {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session").into_response() };
    let Some(keys) = &app.passkeys else { return Redirect::to("/transactions").into_response() };
    let accounts = sqlx::query("SELECT id, kind, name, digits, balance::text AS balance FROM minto_accounts WHERE user_id = $1 ORDER BY kind DESC, created_at")
        .bind(uid)
        .fetch_all(&keys.db)
        .await;
    let today: Result<String, _> = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Kolkata')::date::text").fetch_one(&keys.db).await;
    let (Ok(accounts), Ok(today)) = (accounts, today) else {
        return page("Add transaction", Some("error"), "").into_response();
    };
    if accounts.is_empty() {
        return page("Add transaction", None, "<p>Add an account first.</p><p><a class=button href=/accounts/new>Add account</a></p>").into_response();
    }
    let (mut radios, mut options) = (String::new(), String::new());
    for row in &accounts {
        let id: i64 = row.get("id");
        let digits = row.get::<Option<String>, _>("digits").map_or(String::new(), |d| format!(" ••{d}"));
        let owed = if row.get::<String, _>("kind") == "credit_card" { " outstanding" } else { "" };
        let label = format!("{}{digits} · {}{owed}", escape(&row.get::<String, _>("name")), rupees(&row.get::<String, _>("balance")));
        radios += &format!("<label class=check><input type=radio name=account value={id} required> {label}</label>");
        options += &format!("<option value={id}>{label}</option>");
    }
    let kinds: String = KINDS.iter().map(|(v, l)| format!("<option value={v}>{l}</option>")).collect();
    let body = format!(
        "<form method=post action=/transactions><input type=hidden name=key value={key}>\
<label>Type<select name=kind>{kinds}</select></label>\
<input name=amount type=number min=0.01 step=0.01 inputmode=decimal placeholder=Amount required>\
<input name=date type=date value={today} placeholder=Date required>\
<h2>Account</h2>{radios}\
<fieldset data-for=transfer><label>Transfer to<select name=to>{options}</select></label></fieldset>\
<fieldset data-for=expense><label>Category<select name=expense_category>{}</select></label></fieldset>\
<fieldset data-for=investment><label>Category<select name=investment_category>{}</select></label></fieldset>\
<fieldset data-for=\"lent repaid\"><input name=person placeholder=Person maxlength=60></fieldset>\
<input name=note placeholder=Note maxlength=200>\
<button>Save transaction</button></form><p><a href=/transactions>Cancel</a></p><script src=/accounts.js defer></script>",
        choices(&EXPENSES),
        choices(&INVESTMENTS),
        key = Uuid::new_v4(),
    );
    page("Add transaction", q.msg.as_deref(), &body).into_response()
}

async fn save(db: &PgPool, uid: &str, f: Entry) -> Result<&'static str, sqlx::Error> {
    let Some(account) = f.account else { return Ok("badentry") };
    let Some(amount) = money(Some(f.amount)) else { return Ok("badentry") };
    if !KINDS.iter().any(|(v, _)| *v == f.kind) {
        return Ok("badentry");
    }
    let to = if f.kind == "transfer" {
        match f.to.and_then(|v| v.parse::<i64>().ok()) {
            Some(to) if to != account => Some(to),
            _ => return Ok("sameaccount"),
        }
    } else {
        None
    };
    let category = match f.kind.as_str() {
        "expense" => filled(f.expense_category).filter(|c| EXPENSES.contains(&c.as_str())),
        "investment" => filled(f.investment_category).filter(|c| INVESTMENTS.contains(&c.as_str())),
        _ => None,
    };
    let person = filled(f.person).filter(|_| f.kind == "lent" || f.kind == "repaid");
    let mut tx = db.begin().await?;
    let added = sqlx::query(
        "INSERT INTO minto_transactions (user_id, submission_key, kind, amount, spent_on, account_id, account_name, to_name, category, person, note)
         SELECT $1, $2, $3, $4::numeric, $5::date, a.id, a.name, t.name, $8, $9, $10
         FROM minto_accounts a LEFT JOIN minto_accounts t ON t.id = $7 AND t.user_id = $1
         WHERE a.id = $6 AND a.user_id = $1 AND ($7::bigint IS NULL OR t.id IS NOT NULL)
         ON CONFLICT (user_id, submission_key) DO NOTHING",
    )
    .bind(uid)
    .bind(f.key)
    .bind(&f.kind)
    .bind(&amount)
    .bind(f.date)
    .bind(account)
    .bind(to)
    .bind(category)
    .bind(person)
    .bind(filled(f.note).map(|n| n.chars().take(200).collect::<String>()))
    .execute(&mut *tx)
    .await?;
    if added.rows_affected() != 1 {
        return Ok("duplicate");
    }
    let incoming = f.kind == "income" || f.kind == "repaid";
    let first = (account, if incoming { amount.clone() } else { format!("-{amount}") });
    for (id, delta) in std::iter::once(first).chain(to.map(|id| (id, amount.clone()))) {
        let changed = sqlx::query(
            "UPDATE minto_accounts SET balance = balance + CASE WHEN kind = 'credit_card' THEN -($1::numeric) ELSE $1::numeric END
             WHERE id = $2 AND user_id = $3 AND (kind = 'credit_card' OR balance + $1::numeric >= 0)",
        )
        .bind(delta)
        .bind(id)
        .bind(uid)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Ok("nofunds");
        }
    }
    tx.commit().await?;
    Ok("txn")
}

pub async fn add(State(app): State<App>, headers: HeaderMap, Form(f): Form<Entry>) -> Redirect {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session") };
    let Some(keys) = &app.passkeys else { return Redirect::to("/transactions") };
    let result = save(&keys.db, &uid, f).await.unwrap_or_else(|e| {
        eprintln!("Saving transaction failed: {e}");
        "badentry"
    });
    match result {
        "txn" | "duplicate" => Redirect::to("/transactions?msg=txn"),
        other => Redirect::to(&format!("/transactions/new?msg={other}")),
    }
}

pub async fn list(State(app): State<App>, headers: HeaderMap, Query(q): Query<Flash>) -> Response {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session").into_response() };
    let Some(keys) = &app.passkeys else {
        return page("Transactions", None, "<p>Transactions need the database connection.</p>").into_response();
    };
    let rows = sqlx::query(
        "SELECT kind, amount::text AS amount, to_char(spent_on, 'DD Mon YYYY') AS day, account_name, to_name, category, person, note
         FROM minto_transactions WHERE user_id = $1 ORDER BY spent_on DESC, id DESC LIMIT 50",
    )
    .bind(uid)
    .fetch_all(&keys.db)
    .await;
    let Ok(rows) = rows else { return page("Transactions", Some("error"), "").into_response() };
    let mut items = String::new();
    for row in &rows {
        let kind: String = row.get("kind");
        let label = KINDS.iter().find(|(v, _)| *v == kind).map_or("", |(_, l)| *l);
        let extra: Option<String> = row.get::<Option<String>, _>("category").map(|c| title(&c)).or_else(|| row.get("person"));
        let to = row.get::<Option<String>, _>("to_name").map_or(String::new(), |t| format!(" → {}", escape(&t)));
        let sign = match kind.as_str() { "income" | "repaid" => "+", "transfer" => "", _ => "−" };
        items += &format!(
            "<p><b>{sign}{} · {label}{}</b><br>{} · {}{to}{}</p>",
            rupees(&row.get::<String, _>("amount")),
            extra.map_or(String::new(), |e| format!(" · {}", escape(&e))),
            row.get::<String, _>("day"),
            escape(&row.get::<String, _>("account_name")),
            row.get::<Option<String>, _>("note").map_or(String::new(), |n| format!("<br>{}", escape(&n))),
        );
    }
    if items.is_empty() {
        items = "<p>No transactions yet.</p>".into();
    }
    let body = format!("<p><a class=button href=/transactions/new>Add transaction</a></p>{items}");
    page("Transactions", q.msg.as_deref(), &body).into_response()
}
