use crate::{cookie, read_cookie, App};
use axum::{
    extract::State,
    http::{header, HeaderMap, StatusCode},
    response::{AppendHeaders, IntoResponse, Response},
    Json,
};
use serde_json::json;
use sqlx::{postgres::PgPoolOptions, PgPool, Row};
use std::{
    collections::HashMap,
    env,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;
use webauthn_rs::prelude::*;

pub const SESSION: &str = "minto_passkey";
const CHALLENGE: &str = "minto_challenge";
const WEEK: u32 = 604800;

enum Pending {
    Register(String, PasskeyRegistration),
    Login(DiscoverableAuthentication),
}

#[derive(Clone)]
pub struct Passkeys {
    pub db: PgPool,
    webauthn: Arc<Webauthn>,
    pending: Arc<Mutex<HashMap<String, (Instant, Pending)>>>,
}

pub struct User {
    pub id: String,
    pub name: String,
    pub email: String,
}

const SCHEMA: &str = "
ALTER TABLE minto_sessions ADD COLUMN IF NOT EXISTS user_id TEXT;
UPDATE minto_sessions s SET user_id = p.user_id FROM minto_passkeys p WHERE s.user_id IS NULL AND p.credential_id = s.credential_id;
ALTER TABLE minto_sessions DROP CONSTRAINT IF EXISTS minto_sessions_credential_id_fkey;
CREATE TABLE IF NOT EXISTS minto_digest (user_id TEXT NOT NULL, day DATE NOT NULL, PRIMARY KEY (user_id, day));
CREATE TABLE IF NOT EXISTS minto_recurring (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id TEXT NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('expense', 'income')),
    amount NUMERIC(14,2) NOT NULL CHECK (amount > 0),
    day SMALLINT NOT NULL CHECK (day BETWEEN 1 AND 31),
    account_id BIGINT NOT NULL,
    category TEXT
);
CREATE TABLE IF NOT EXISTS minto_reminded (recurring_id BIGINT NOT NULL, due DATE NOT NULL, PRIMARY KEY (recurring_id, due));
CREATE TABLE IF NOT EXISTS minto_seen (user_id TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS minto_profile (
    user_id TEXT PRIMARY KEY,
    phone TEXT NOT NULL DEFAULT '',
    share_phone BOOLEAN NOT NULL DEFAULT false
);
CREATE TABLE IF NOT EXISTS minto_look (
    user_id TEXT PRIMARY KEY,
    appearance TEXT NOT NULL,
    theme TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS minto_accounts (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('savings', 'cash', 'credit_card')),
    name TEXT NOT NULL,
    digits TEXT,
    digits_position TEXT NOT NULL DEFAULT 'last',
    balance NUMERIC(14,2) NOT NULL DEFAULT 0,
    min_balance NUMERIC(14,2) NOT NULL DEFAULT 0,
    upi_id TEXT,
    credit_limit NUMERIC(14,2),
    statement_date DATE,
    billed_amount NUMERIC(14,2) NOT NULL DEFAULT 0,
    statement_day SMALLINT CHECK (statement_day BETWEEN 1 AND 31),
    due_days SMALLINT CHECK (due_days BETWEEN 0 AND 60),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS minto_accounts_user_idx ON minto_accounts (user_id);
CREATE TABLE IF NOT EXISTS minto_transactions (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id TEXT NOT NULL,
    submission_key TEXT NOT NULL,
    kind TEXT NOT NULL,
    amount NUMERIC(14,2) NOT NULL CHECK (amount > 0),
    spent_on DATE NOT NULL,
    account_id BIGINT NOT NULL,
    account_name TEXT NOT NULL,
    to_name TEXT,
    category TEXT,
    person TEXT,
    note TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (user_id, submission_key)
);
CREATE INDEX IF NOT EXISTS minto_transactions_user_idx ON minto_transactions (user_id, spent_on DESC);
ALTER TABLE minto_transactions ADD COLUMN IF NOT EXISTS direction TEXT NOT NULL DEFAULT 'out';
UPDATE minto_transactions SET direction = 'in' WHERE kind IN ('income', 'repaid') AND direction = 'out';
UPDATE minto_transactions SET kind = 'lent' WHERE kind = 'repaid';
CREATE TABLE IF NOT EXISTS minto_config (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS minto_push (
    endpoint TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    p256dh TEXT NOT NULL,
    auth TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS minto_passkeys (
    credential_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    data TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS minto_sessions (
    token_hash BYTEA PRIMARY KEY,
    credential_id TEXT NOT NULL REFERENCES minto_passkeys ON DELETE CASCADE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL
);
";

impl Passkeys {
    pub async fn from_env(app_url: &str) -> Option<Self> {
        let database = env::var("DATABASE_URL").ok().filter(|v| !v.is_empty())?;
        let setup = async {
            let origin = Url::parse(app_url)?;
            let host = origin.host_str().ok_or("APP_URL has no host")?.to_string();
            let webauthn = WebauthnBuilder::new(&host, &origin)?.rp_name("Minto").build()?;
            let db = PgPoolOptions::new()
                .max_connections(5)
                .acquire_timeout(Duration::from_secs(10))
                .connect(&database)
                .await?;
            sqlx::raw_sql(SCHEMA).execute(&db).await?;
            Ok::<_, Box<dyn std::error::Error>>(Self {
                db,
                webauthn: Arc::new(webauthn),
                pending: Arc::default(),
            })
        };
        setup.await.map_err(|e| eprintln!("Biometric login disabled: {e}")).ok()
    }

    fn remember(&self, state: Pending) -> Option<String> {
        let id = Uuid::new_v4().to_string();
        let mut map = self.pending.lock().ok()?;
        map.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(300));
        if map.len() >= 1000 {
            return None;
        }
        map.insert(id.clone(), (Instant::now(), state));
        Some(id)
    }

    fn take(&self, headers: &HeaderMap) -> Option<Pending> {
        let id = read_cookie(headers, CHALLENGE)?;
        let (at, state) = self.pending.lock().ok()?.remove(&id)?;
        (at.elapsed() < Duration::from_secs(300)).then_some(state)
    }

    pub async fn user(&self, token: &str) -> Option<User> {
        let row = sqlx::query(
            r#"SELECT u.id::text AS id, u.name, u.email FROM minto_sessions s
               JOIN neon_auth."user" u ON u.id::text = s.user_id
               WHERE s.token_hash = sha256(convert_to($1, 'UTF8')) AND s.expires_at > now()
               AND NOT EXISTS (SELECT 1 FROM neon_auth.account a
                   WHERE a."userId"::text = s.user_id AND a."providerId" = 'credential' AND a."updatedAt" > s.created_at)"#,
        )
        .bind(token)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| eprintln!("Passkey session check failed: {e}"))
        .ok()??;
        Some(User { id: row.try_get("id").ok()?, name: row.try_get("name").ok()?, email: row.try_get("email").ok()? })
    }

    pub async fn first_visit(&self, user_id: &str) -> bool {
        sqlx::query("INSERT INTO minto_seen (user_id) VALUES ($1) ON CONFLICT DO NOTHING")
            .bind(user_id)
            .execute(&self.db)
            .await
            .is_ok_and(|r| r.rows_affected() == 1)
    }

    pub async fn phone(&self, user_id: &str) -> (String, bool) {
        sqlx::query("SELECT phone, share_phone FROM minto_profile WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(&self.db)
            .await
            .ok()
            .flatten()
            .and_then(|r| Some((r.try_get("phone").ok()?, r.try_get("share_phone").ok()?)))
            .unwrap_or_default()
    }

    pub async fn save_phone(&self, user_id: &str, phone: &str, share: bool) -> bool {
        sqlx::query(
            "INSERT INTO minto_profile (user_id, phone, share_phone) VALUES ($1, $2, $3)
             ON CONFLICT (user_id) DO UPDATE SET phone = $2, share_phone = $3",
        )
        .bind(user_id)
        .bind(phone)
        .bind(share)
        .execute(&self.db)
        .await
        .is_ok()
    }

    pub async fn look(&self, user_id: &str) -> Option<(String, String)> {
        let row = sqlx::query("SELECT appearance, theme FROM minto_look WHERE user_id = $1")
            .bind(user_id)
            .fetch_optional(&self.db)
            .await
            .ok()?;
        Some(match row {
            Some(r) => (r.try_get("appearance").ok()?, r.try_get("theme").ok()?),
            None => ("system".into(), "mint".into()),
        })
    }

    pub async fn save_look(&self, user_id: &str, appearance: &str, theme: &str) -> bool {
        sqlx::query(
            "INSERT INTO minto_look (user_id, appearance, theme) VALUES ($1, $2, $3)
             ON CONFLICT (user_id) DO UPDATE SET appearance = $2, theme = $3",
        )
        .bind(user_id)
        .bind(appearance)
        .bind(theme)
        .execute(&self.db)
        .await
        .is_ok()
    }

    pub async fn count(&self, user_id: &str) -> i64 {
        sqlx::query_scalar(
            r#"SELECT count(*) FROM minto_passkeys p WHERE p.user_id = $1
               AND NOT EXISTS (SELECT 1 FROM neon_auth.account a
                   WHERE a."userId"::text = p.user_id AND a."providerId" = 'credential' AND a."updatedAt" > p.created_at)"#,
        )
        .bind(user_id)
        .fetch_one(&self.db)
        .await
        .unwrap_or(0)
    }

    pub async fn remove_all(&self, user_id: &str, keep: Option<&str>) -> bool {
        let sessions = sqlx::query(
            "DELETE FROM minto_sessions WHERE user_id = $1 AND token_hash IS DISTINCT FROM sha256(convert_to($2, 'UTF8'))",
        )
        .bind(user_id)
        .bind(keep)
        .execute(&self.db)
        .await;
        let keys = sqlx::query("DELETE FROM minto_passkeys WHERE user_id = $1").bind(user_id).execute(&self.db).await;
        sessions.is_ok() && keys.is_ok()
    }

    pub async fn rename(&self, user_id: &str, name: &str) -> bool {
        sqlx::query(r#"UPDATE neon_auth."user" SET name = $1 WHERE id::text = $2"#)
            .bind(name)
            .bind(user_id)
            .execute(&self.db)
            .await
            .is_ok_and(|r| r.rows_affected() == 1)
    }

    pub async fn end_session(&self, token: &str) {
        let _ = sqlx::query("DELETE FROM minto_sessions WHERE token_hash = sha256(convert_to($1, 'UTF8'))")
            .bind(token)
            .execute(&self.db)
            .await;
    }
}

fn fail(status: StatusCode) -> Response {
    status.into_response()
}

fn challenge(app: &App, id: String, options: impl serde::Serialize) -> Response {
    (AppendHeaders([(header::SET_COOKIE, cookie(app, CHALLENGE, &id, 300))]), Json(options)).into_response()
}

pub async fn register_start(State(app): State<App>, headers: HeaderMap, _: Json<serde_json::Value>) -> Response {
    let Some(keys) = &app.passkeys else { return fail(StatusCode::NOT_FOUND) };
    let Some(user) = app.current(&headers).await else { return fail(StatusCode::UNAUTHORIZED) };
    let Ok(uid) = Uuid::parse_str(&user.id) else { return fail(StatusCode::INTERNAL_SERVER_ERROR) };
    let Ok((options, state)) = keys.webauthn.start_passkey_registration(uid, &user.email, &user.name, None) else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR);
    };
    match keys.remember(Pending::Register(user.id, state)) {
        Some(id) => challenge(&app, id, options),
        None => fail(StatusCode::TOO_MANY_REQUESTS),
    }
}

pub async fn register_finish(
    State(app): State<App>,
    headers: HeaderMap,
    Json(credential): Json<RegisterPublicKeyCredential>,
) -> Response {
    let Some(keys) = &app.passkeys else { return fail(StatusCode::NOT_FOUND) };
    let Some(user) = app.current(&headers).await else { return fail(StatusCode::UNAUTHORIZED) };
    let Some(Pending::Register(owner, state)) = keys.take(&headers) else { return fail(StatusCode::BAD_REQUEST) };
    if owner != user.id {
        return fail(StatusCode::BAD_REQUEST);
    }
    let Ok(passkey) = keys.webauthn.finish_passkey_registration(&credential, &state) else {
        return fail(StatusCode::BAD_REQUEST);
    };
    let Ok(data) = serde_json::to_string(&passkey) else { return fail(StatusCode::INTERNAL_SERVER_ERROR) };
    let saved = sqlx::query("INSERT INTO minto_passkeys (credential_id, user_id, data) VALUES ($1, $2, $3)")
        .bind(&credential.id)
        .bind(&user.id)
        .bind(data)
        .execute(&keys.db)
        .await;
    match saved {
        Ok(_) => Json(json!({})).into_response(),
        Err(e) => {
            eprintln!("Saving passkey failed: {e}");
            fail(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

pub async fn remove(State(app): State<App>, headers: HeaderMap, _: Json<serde_json::Value>) -> Response {
    let Some(keys) = &app.passkeys else { return fail(StatusCode::NOT_FOUND) };
    let Some(user) = app.current(&headers).await else { return fail(StatusCode::UNAUTHORIZED) };
    let keep = read_cookie(&headers, SESSION);
    if keys.remove_all(&user.id, keep.as_deref()).await {
        Json(json!({})).into_response()
    } else {
        fail(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

pub async fn login_start(State(app): State<App>, _: Json<serde_json::Value>) -> Response {
    let Some(keys) = &app.passkeys else { return fail(StatusCode::NOT_FOUND) };
    let Ok((options, state)) = keys.webauthn.start_discoverable_authentication() else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR);
    };
    match keys.remember(Pending::Login(state)) {
        Some(id) => challenge(&app, id, json!({ "publicKey": options.public_key })),
        None => fail(StatusCode::TOO_MANY_REQUESTS),
    }
}

pub async fn login_finish(
    State(app): State<App>,
    headers: HeaderMap,
    Json(credential): Json<PublicKeyCredential>,
) -> Response {
    let Some(keys) = &app.passkeys else { return fail(StatusCode::NOT_FOUND) };
    let Some(Pending::Login(state)) = keys.take(&headers) else { return fail(StatusCode::BAD_REQUEST) };
    let Ok((uid, _)) = keys.webauthn.identify_discoverable_authentication(&credential) else {
        return fail(StatusCode::UNAUTHORIZED);
    };
    let row = sqlx::query(
        r#"SELECT p.data FROM minto_passkeys p
           WHERE p.credential_id = $1 AND p.user_id = $2
           AND NOT EXISTS (SELECT 1 FROM neon_auth.account a
               WHERE a."userId"::text = p.user_id AND a."providerId" = 'credential' AND a."updatedAt" > p.created_at)"#,
    )
    .bind(&credential.id)
    .bind(uid.to_string())
    .fetch_optional(&keys.db)
    .await;
    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return fail(StatusCode::UNAUTHORIZED),
        Err(e) => {
            eprintln!("Passkey lookup failed: {e}");
            return fail(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    let Some(mut passkey) = row.try_get::<String, _>("data").ok().and_then(|d| serde_json::from_str::<Passkey>(&d).ok())
    else {
        return fail(StatusCode::INTERNAL_SERVER_ERROR);
    };
    let Ok(result) = keys.webauthn.finish_discoverable_authentication(&credential, state, &[(&passkey).into()]) else {
        return fail(StatusCode::UNAUTHORIZED);
    };
    passkey.update_credential(&result);
    let Ok(data) = serde_json::to_string(&passkey) else { return fail(StatusCode::INTERNAL_SERVER_ERROR) };
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let saved = async {
        sqlx::query("UPDATE minto_passkeys SET data = $1 WHERE credential_id = $2")
            .bind(data)
            .bind(&credential.id)
            .execute(&keys.db)
            .await?;
        sqlx::query("DELETE FROM minto_sessions WHERE expires_at <= now()").execute(&keys.db).await?;
        sqlx::query(
            "INSERT INTO minto_sessions (token_hash, credential_id, expires_at, user_id)
             VALUES (sha256(convert_to($1, 'UTF8')), $2, now() + interval '7 days', $3)",
        )
        .bind(&token)
        .bind(&credential.id)
        .bind(uid.to_string())
        .execute(&keys.db)
        .await
    };
    if saved.await.is_err() {
        return fail(StatusCode::INTERNAL_SERVER_ERROR);
    }
    (AppendHeaders([(header::SET_COOKIE, cookie(&app, SESSION, &token, WEEK))]), Json(json!({}))).into_response()
}
