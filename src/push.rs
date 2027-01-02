use crate::{accounts::rupees, App};
use axum::{extract::State, http::{HeaderMap, StatusCode}, response::{IntoResponse, Response}, Json};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use openssl::{ec::{EcGroup, EcKey}, nid::Nid};
use serde::Deserialize;
use serde_json::json;
use sqlx::{PgPool, Row};
use web_push::{ContentEncoding, SubscriptionInfo, VapidSignatureBuilder, WebPushMessageBuilder};

#[derive(Deserialize)]
pub struct Keys {
    p256dh: String,
    auth: String,
}

#[derive(Deserialize)]
pub struct Subscription {
    endpoint: String,
    keys: Keys,
}

#[derive(Deserialize)]
pub struct Endpoint {
    endpoint: String,
}

async fn vapid(db: &PgPool) -> Option<String> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).ok()?;
    let fresh = B64.encode(EcKey::generate(&group).ok()?.private_key().to_vec_padded(32).ok()?);
    sqlx::query("INSERT INTO minto_config (key, value) VALUES ('vapid', $1) ON CONFLICT (key) DO NOTHING")
        .bind(fresh)
        .execute(db)
        .await
        .ok()?;
    sqlx::query_scalar("SELECT value FROM minto_config WHERE key = 'vapid'").fetch_one(db).await.ok()
}

fn allowed(endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str().is_some_and(|h| {
                h == "fcm.googleapis.com"
                    || h == "updates.push.services.mozilla.com"
                    || h.ends_with(".push.apple.com")
                    || h.ends_with(".notify.windows.com")
            })
    })
}

async fn send(app: &App, db: &PgPool, user_id: &str, title: &str, body: &str) -> Option<usize> {
    let private = vapid(db).await?;
    let rows = sqlx::query("SELECT endpoint, p256dh, auth FROM minto_push WHERE user_id = $1")
        .bind(user_id)
        .fetch_all(db)
        .await
        .ok()?;
    let payload = json!({ "title": title, "body": body }).to_string();
    let mut sent = 0;
    for row in rows {
        let endpoint: String = row.try_get("endpoint").ok()?;
        let info = SubscriptionInfo::new(
            endpoint.clone(),
            row.try_get::<String, _>("p256dh").ok()?,
            row.try_get::<String, _>("auth").ok()?,
        );
        let mut signature = VapidSignatureBuilder::from_base64(&private, web_push::URL_SAFE_NO_PAD, &info).ok()?;
        signature.add_claim("sub", app.url.as_str());
        let mut message = WebPushMessageBuilder::new(&info);
        message.set_vapid_signature(signature.build().ok()?);
        message.set_payload(ContentEncoding::Aes128Gcm, payload.as_bytes());
        message.set_ttl(3600);
        let Ok(message) = message.build() else { continue };
        let Some(content) = message.payload else { continue };
        let mut request = app
            .http
            .post(&endpoint)
            .header("TTL", message.ttl)
            .header("Content-Encoding", "aes128gcm")
            .header("Content-Type", "application/octet-stream");
        for (name, value) in content.crypto_headers {
            request = request.header(name, value);
        }
        match request.body(content.content).send().await {
            Ok(r) if r.status().is_success() => sent += 1,
            Ok(r) if r.status() == StatusCode::NOT_FOUND || r.status() == StatusCode::GONE => {
                let _ = sqlx::query("DELETE FROM minto_push WHERE endpoint = $1").bind(&endpoint).execute(db).await;
            }
            Ok(r) => eprintln!("Push rejected: {}", r.status()),
            Err(e) => eprintln!("Push failed: {e}"),
        }
    }
    Some(sent)
}

async fn signed_in<'a>(app: &'a App, headers: &HeaderMap) -> Result<(&'a PgPool, String), StatusCode> {
    let keys = app.passkeys.as_ref().ok_or(StatusCode::NOT_FOUND)?;
    match app.current(headers).await {
        Some(user) => Ok((&keys.db, user.id)),
        None => Err(StatusCode::UNAUTHORIZED),
    }
}

pub async fn key(State(app): State<App>) -> Response {
    let Some(keys) = &app.passkeys else { return StatusCode::NOT_FOUND.into_response() };
    let public = vapid(&keys.db).await.and_then(|private| {
        let builder = VapidSignatureBuilder::from_base64_no_sub(&private, web_push::URL_SAFE_NO_PAD).ok()?;
        Some(B64.encode(builder.get_public_key()))
    });
    match public {
        Some(key) => Json(json!({ "key": key })).into_response(),
        None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn subscribe(State(app): State<App>, headers: HeaderMap, Json(s): Json<Subscription>) -> Response {
    let (db, user) = match signed_in(&app, &headers).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    if !allowed(&s.endpoint) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let saved = sqlx::query(
        "INSERT INTO minto_push (endpoint, user_id, p256dh, auth) VALUES ($1, $2, $3, $4)
         ON CONFLICT (endpoint) DO UPDATE SET user_id = $2, p256dh = $3, auth = $4",
    )
    .bind(s.endpoint)
    .bind(user)
    .bind(s.keys.p256dh)
    .bind(s.keys.auth)
    .execute(db)
    .await;
    match saved {
        Ok(_) => Json(json!({})).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn unsubscribe(State(app): State<App>, Json(e): Json<Endpoint>) -> Response {
    let Some(keys) = &app.passkeys else { return StatusCode::NOT_FOUND.into_response() };
    match sqlx::query("DELETE FROM minto_push WHERE endpoint = $1").bind(e.endpoint).execute(&keys.db).await {
        Ok(_) => Json(json!({})).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

pub async fn test(State(app): State<App>, headers: HeaderMap, _: Json<serde_json::Value>) -> Response {
    let (db, user) = match signed_in(&app, &headers).await {
        Ok(v) => v,
        Err(e) => return e.into_response(),
    };
    match send(&app, db, &user, "Minto", "Notifications are working.").await {
        Some(sent) if sent > 0 => Json(json!({ "sent": sent })).into_response(),
        _ => StatusCode::BAD_GATEWAY.into_response(),
    }
}

const DUE: &str = "SELECT ((now() AT TIME ZONE 'Asia/Kolkata') - interval '1 day')::date::text
    WHERE extract(hour FROM now() AT TIME ZONE 'Asia/Kolkata') = 0";

async fn digest(app: &App, db: &PgPool) -> Result<(), sqlx::Error> {
    let Some(day) = sqlx::query_scalar::<_, String>(DUE).fetch_optional(db).await? else { return Ok(()) };
    let users: Vec<String> = sqlx::query_scalar(
        "INSERT INTO minto_digest (user_id, day)
         SELECT DISTINCT t.user_id, $1::date FROM minto_transactions t
         WHERE t.spent_on = $1::date AND ((t.kind = 'expense' AND t.direction = 'out') OR t.kind = 'income')
         AND EXISTS (SELECT 1 FROM minto_push p WHERE p.user_id = t.user_id)
         ON CONFLICT DO NOTHING RETURNING user_id",
    )
    .bind(&day)
    .fetch_all(db)
    .await?;
    for user in users {
        let totals = sqlx::query(
            "SELECT kind, sum(amount)::text AS total, count(*) AS entries FROM minto_transactions
             WHERE user_id = $1 AND spent_on = $2::date AND ((kind = 'expense' AND direction = 'out') OR kind = 'income')
             GROUP BY kind ORDER BY kind",
        )
        .bind(&user)
        .bind(&day)
        .fetch_all(db)
        .await?;
        for row in totals {
            let (title, verb) = match row.get::<String, _>("kind").as_str() {
                "income" => ("Daily income", "received"),
                _ => ("Daily expenses", "spent"),
            };
            let count: i64 = row.get("entries");
            let noun = if count == 1 { "entry" } else { "entries" };
            let body = format!("{} {verb} yesterday in {count} {noun}.", rupees(&row.get::<String, _>("total")));
            send(app, db, &user, title, &body).await;
        }
    }
    Ok(())
}

pub async fn daily(app: App) {
    let Some(keys) = app.passkeys.clone() else { return };
    loop {
        if let Err(e) = digest(&app, &keys.db).await {
            eprintln!("Daily summary failed: {e}");
        }
        if let Err(e) = reminders(&app, &keys.db).await {
            eprintln!("Reminders failed: {e}");
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

async fn reminders(app: &App, db: &PgPool) -> Result<(), sqlx::Error> {
    let rows = sqlx::query(
        "WITH t AS (SELECT ((now() AT TIME ZONE 'Asia/Kolkata')::date + 1) AS due
           WHERE extract(hour FROM now() AT TIME ZONE 'Asia/Kolkata') = 9),
         claimed AS (INSERT INTO minto_reminded (recurring_id, due)
           SELECT r.id, t.due FROM minto_recurring r, t
           WHERE LEAST(r.day::int, extract(day FROM date_trunc('month', t.due::timestamp) + interval '1 month - 1 day')::int) = extract(day FROM t.due)
           AND EXISTS (SELECT 1 FROM minto_push p WHERE p.user_id = r.user_id)
           ON CONFLICT DO NOTHING RETURNING recurring_id)
         SELECT r.user_id, r.name, r.kind, r.amount::text AS amount FROM minto_recurring r JOIN claimed c ON c.recurring_id = r.id",
    )
    .fetch_all(db)
    .await?;
    for row in rows {
        let body = format!(
            "{}: {} {}.",
            row.get::<String, _>("name"),
            rupees(&row.get::<String, _>("amount")),
            row.get::<String, _>("kind")
        );
        send(app, db, &row.get::<String, _>("user_id"), "Due tomorrow", &body).await;
    }
    Ok(())
}
