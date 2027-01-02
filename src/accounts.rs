use crate::{escape, page, passkey, read_cookie, App, Flash};
use axum::{
    extract::{Form, Query, State},
    http::HeaderMap,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use sqlx::Row;

const CARD_ART: &str = r##"<svg viewBox="0 0 100 100" fill="none" stroke="#a9c6db" aria-hidden="true"><circle cx="65" cy="55" r="36" stroke-width="6" stroke-dasharray="110 50"/><rect x="42" y="42" width="38" height="24" rx="4" stroke-width="2" transform="rotate(-12 61 54)"/></svg>"##;
const CASH_ART: &str = r##"<svg viewBox="0 0 100 100" fill="none" aria-hidden="true"><path d="M92 16C62 20 34 45 28 86" stroke="#9fcba7" stroke-width="6" stroke-linecap="round"/><circle cx="66" cy="60" r="15" stroke="#9fcba7" stroke-width="2"/><text x="66" y="66" text-anchor="middle" fill="#9fcba7" font-size="18" font-weight="600">₹</text><text x="44" y="38" fill="#9fcba7" font-size="11" opacity=".7" transform="rotate(-14 44 38)">₹</text></svg>"##;
const BANK_ART: &str = r##"<svg viewBox="0 0 100 100" fill="none" stroke="#d9c08a" aria-hidden="true"><path d="M18 82C38 46 66 28 96 24" stroke-width="6" stroke-linecap="round"/><path d="M65 40L72 56L88 63L72 70L65 86L58 70L42 63L58 56Z" stroke-width="2" stroke-linejoin="round"/></svg>"##;

const KINDS: [(&str, &str); 3] = [("savings", "Bank accounts"), ("cash", "Cash"), ("credit_card", "Credit cards")];

#[derive(Deserialize)]
pub struct NewAccount {
    kind: String,
    name: String,
    digits: Option<String>,
    position: Option<String>,
    balance: Option<String>,
    min_balance: Option<String>,
    upi: Option<String>,
    cash: Option<String>,
    limit: Option<String>,
    outstanding: Option<String>,
    statement_date: Option<String>,
    billed: Option<String>,
    statement_day: Option<String>,
    due_days: Option<String>,
}

#[derive(Deserialize)]
pub struct Remove {
    id: i64,
}

pub(crate) async fn user_id(app: &App, headers: &HeaderMap) -> Option<String> {
    if let Ok(Some(user)) = app.neon_user(headers).await {
        return Some(user.id);
    }
    let token = read_cookie(headers, passkey::SESSION)?;
    app.passkeys.as_ref()?.user(&token).await.map(|u| u.id)
}

pub(crate) fn filled(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

pub(crate) fn money(value: Option<String>) -> Option<String> {
    let text = filled(value).unwrap_or_else(|| "0".into());
    let number: f64 = text.parse().ok()?;
    (0.0..1e11).contains(&number).then_some(text)
}

pub(crate) fn rupees(amount: &str) -> String {
    let (sign, amount) = amount.strip_prefix('-').map_or(("", amount), |a| ("-", a));
    let (whole, cents) = amount.split_once('.').unwrap_or((amount, "00"));
    let (mut head, tail) = whole.split_at(whole.len().saturating_sub(3));
    let mut grouped = tail.to_string();
    while !head.is_empty() {
        let (rest, pair) = head.split_at(head.len().saturating_sub(2));
        grouped = format!("{pair},{grouped}");
        head = rest;
    }
    format!("{sign}₹{grouped}.{cents}")
}

const FORM: &str = r#"<form method=post action=/accounts>
<label>Type<select name=kind><option value=savings>Bank account</option><option value=cash>Cash</option><option value=credit_card>Credit card</option></select></label>
<input name=name placeholder="Name (e.g. Kotak, ICICI Amex)" maxlength=60 autocomplete=off required>
<fieldset data-for="savings credit_card"><input name=digits placeholder="Any 4 digits (optional)" maxlength=4 pattern="[0-9]{4}" inputmode=numeric autocomplete=off>
<label>Those are the<select name=position><option value=last>Last 4</option><option value=first>First 4</option></select></label></fieldset>
<fieldset data-for=savings><input name=balance type=number min=0 step=0.01 placeholder="Current balance">
<input name=min_balance type=number min=0 step=0.01 placeholder="Minimum balance required">
<input name=upi placeholder="UPI ID" maxlength=100 autocomplete=off></fieldset>
<fieldset data-for=cash><input name=cash type=number min=0 step=0.01 placeholder="Cash on hand right now"></fieldset>
<fieldset data-for=credit_card><input name=limit type=number min=0.01 step=0.01 placeholder="Credit limit" required>
<input name=outstanding type=number min=0 step=0.01 placeholder="Current outstanding balance">
<input name=statement_date type=date placeholder="Statement date">
<input name=billed type=number min=0 step=0.01 placeholder="Billed amount">
<input name=statement_day type=number min=1 max=31 placeholder="Statement day">
<input name=due_days type=number min=0 max=60 placeholder="Days until payment due"></fieldset>
<button>Save account</button></form><p><a href=/accounts>Cancel</a></p>
<script src=/accounts.js defer></script>"#;

pub async fn list(State(app): State<App>, headers: HeaderMap, Query(q): Query<Flash>) -> Response {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session").into_response() };
    let Some(keys) = &app.passkeys else {
        return page("Accounts", None, "<p>Accounts need the database connection.</p>").into_response();
    };
    let rows = sqlx::query(
        "SELECT id, kind, name, digits, digits_position, balance::text AS balance, upi_id,
                min_balance::text AS min_balance, credit_limit::text AS credit_limit, statement_day, due_days
         FROM minto_accounts WHERE user_id = $1 ORDER BY created_at",
    )
    .bind(uid)
    .fetch_all(&keys.db)
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(e) => {
            eprintln!("Loading accounts failed: {e}");
            return page("Accounts", Some("error"), "").into_response();
        }
    };
    let mut cards = String::new();
    for (kind, _) in KINDS {
        for row in rows.iter().filter(|r| r.get::<String, _>("kind") == kind) {
            let digits: Option<String> = row.get("digits");
            let mut sub = escape(&row.get::<String, _>("name"));
            if let Some(d) = digits {
                sub += &format!(" · {d}");
            }
            let balance = rupees(&row.get::<String, _>("balance"));
            let mut extra = Vec::new();
            let (title, art, left, right) = match kind {
                "credit_card" => {
                    if let Some(day) = row.get::<Option<i16>, _>("statement_day") {
                        extra.push(format!("Statement on day {day}"));
                    }
                    if let Some(days) = row.get::<Option<i16>, _>("due_days") {
                        extra.push(format!("Due {days} days later"));
                    }
                    ("▤ Credit Card", CARD_ART, format!("Limit · {}", rupees(&row.get::<String, _>("credit_limit"))), "CARD")
                }
                "cash" => ("₹ Cash", CASH_ART, "Physical money".to_string(), "WALLET"),
                _ => {
                    if let Some(upi) = row.get::<Option<String>, _>("upi_id") {
                        extra.push(escape(&upi));
                    }
                    let minimum: String = row.get("min_balance");
                    let left = if minimum == "0.00" { "Savings".to_string() } else { format!("Minimum · {}", rupees(&minimum)) };
                    ("⌂ Savings Account", BANK_ART, left, "BANK")
                }
            };
            cards += &format!(
                "<article class=acct>{art}<b>{title}</b><div class=sub>{sub}</div><div class=amt>{balance}</div><div class=sub>{}</div>\
<div class=foot><span>{left}</span><span>{right}</span></div>\
<form method=post action=/accounts/remove onsubmit=\"return confirm('Remove this account?')\"><input type=hidden name=id value={}><button class=quiet>Remove</button></form></article>",
                extra.join(" · "),
                row.get::<i64, _>("id")
            );
        }
    }
    if cards.is_empty() {
        cards = "<p>No accounts yet.</p>".into();
    }
    let body = format!("<p><a class=button href=/accounts/new>Add account</a></p><div class=accts>{cards}</div>");
    page("Accounts", q.msg.as_deref(), &body).into_response()
}

pub async fn new_page(State(app): State<App>, headers: HeaderMap, Query(q): Query<Flash>) -> Response {
    if user_id(&app, &headers).await.is_none() {
        return Redirect::to("/login?msg=session").into_response();
    }
    page("Add account", q.msg.as_deref(), FORM).into_response()
}

pub async fn add(State(app): State<App>, headers: HeaderMap, Form(f): Form<NewAccount>) -> Redirect {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session") };
    let bad = || Redirect::to("/accounts/new?msg=badaccount");
    let Some(keys) = &app.passkeys else { return bad() };
    let name = f.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 60 || !KINDS.iter().any(|(k, _)| *k == f.kind) {
        return bad();
    }
    let (bank, card) = (f.kind == "savings", f.kind == "credit_card");
    let digits = filled(f.digits).filter(|_| bank || card);
    if digits.as_ref().is_some_and(|d| d.len() != 4 || !d.chars().all(|c| c.is_ascii_digit())) {
        return bad();
    }
    let position = if f.position.as_deref() == Some("first") { "first" } else { "last" };
    let balance = money(match f.kind.as_str() {
        "savings" => f.balance,
        "cash" => f.cash,
        _ => f.outstanding,
    });
    let minimum = money(f.min_balance.filter(|_| bank));
    let billed = money(f.billed.filter(|_| card));
    let limit = filled(f.limit).filter(|_| card);
    let (Some(balance), Some(minimum), Some(billed)) = (balance, minimum, billed) else { return bad() };
    if card && limit.as_ref().and_then(|v| money(Some(v.clone()))).is_none() {
        return bad();
    }
    let saved = sqlx::query(
        "INSERT INTO minto_accounts (user_id, kind, name, digits, digits_position, balance, min_balance, upi_id,
             credit_limit, statement_date, billed_amount, statement_day, due_days)
         VALUES ($1, $2, $3, $4, $5, $6::numeric, $7::numeric, $8, $9::numeric, $10::date, $11::numeric, $12::smallint, $13::smallint)",
    )
    .bind(uid)
    .bind(&f.kind)
    .bind(name)
    .bind(digits)
    .bind(position)
    .bind(balance)
    .bind(minimum)
    .bind(filled(f.upi).filter(|v| bank && v.len() <= 100))
    .bind(limit)
    .bind(filled(f.statement_date).filter(|_| card))
    .bind(billed)
    .bind(filled(f.statement_day).filter(|_| card))
    .bind(filled(f.due_days).filter(|_| card))
    .execute(&keys.db)
    .await;
    match saved {
        Ok(_) => Redirect::to("/accounts?msg=added"),
        Err(e) => {
            eprintln!("Saving account failed: {e}");
            bad()
        }
    }
}

pub async fn remove(State(app): State<App>, headers: HeaderMap, Form(f): Form<Remove>) -> Redirect {
    let Some(uid) = user_id(&app, &headers).await else { return Redirect::to("/login?msg=session") };
    let Some(keys) = &app.passkeys else { return Redirect::to("/accounts?msg=error") };
    let done = sqlx::query("DELETE FROM minto_accounts WHERE id = $1 AND user_id = $2")
        .bind(f.id)
        .bind(uid)
        .execute(&keys.db)
        .await;
    Redirect::to(if done.is_ok() { "/accounts?msg=removed" } else { "/accounts?msg=error" })
}
