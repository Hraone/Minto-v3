use axum::{
    extract::{Form, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{AppendHeaders, Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{env, error::Error, time::Duration};

const COOKIE: &str = "minto_session";

#[derive(Clone)]
struct App {
    http: reqwest::Client,
    auth: String,
    url: String,
}

#[derive(Deserialize)]
struct Credentials {
    name: Option<String>,
    email: String,
    password: String,
}

#[derive(Deserialize)]
struct Email {
    email: String,
}

#[derive(Deserialize)]
struct NewPassword {
    token: String,
    password: String,
}

#[derive(Deserialize)]
struct Flash {
    msg: Option<String>,
    token: Option<String>,
    error: Option<String>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    dotenvy::dotenv().ok();
    let base = |key: &str| env::var(key).map(|v| v.trim_end_matches('/').to_string());
    let state = App {
        http: reqwest::Client::builder().timeout(Duration::from_secs(15)).build()?,
        auth: base("NEON_AUTH_BASE_URL")?,
        url: base("APP_URL")?,
    };

    let router = Router::new()
        .route("/", get(home))
        .route("/favicon-light.svg", get(|| async { svg(include_str!("../static/favicon-light.svg")) }))
        .route("/favicon-dark.svg", get(|| async { svg(include_str!("../static/favicon-dark.svg")) }))
        .route("/logo-light.svg", get(|| async { svg(include_str!("../static/logo-light.svg")) }))
        .route("/logo-dark.svg", get(|| async { svg(include_str!("../static/logo-dark.svg")) }))
        .route("/login", get(login_page).post(login))
        .route("/register", get(register_page).post(register))
        .route("/logout", post(logout))
        .route("/forgot-password", get(forgot_page).post(forgot))
        .route("/reset-password", get(reset_page).post(reset))
        .with_state(state);

    let port = env::var("PORT").unwrap_or_else(|_| "3000".into());
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{port}")).await?;
    axum::serve(listener, router).await?;
    Ok(())
}

fn svg(data: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/svg+xml")], data)
}

fn intro() -> Html<&'static str> {
    Html(include_str!("../templates/intro.html"))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn page(title: &str, msg: Option<&str>, body: &str) -> Html<String> {
    let note = match msg {
        Some("invalid") => "Wrong email or password.",
        Some("verify") => "Verify your email first, then log in.",
        Some("failed") => "Could not register. The email may already be in use.",
        Some("registered") => "Account created. Check your email if asked to verify, then log in.",
        Some("sent") => "If that email has an account, a reset link is on its way.",
        Some("reset") => "Password updated. Log in with the new one.",
        Some("expired") => "That link is invalid or expired. Request a new one.",
        Some("error") => "Something went wrong. Try again.",
        _ => "",
    };
    let body = format!("<p>{note}</p>{body}");
    Html(include_str!("../templates/page.html").replace("{{title}}", title).replace("{{body}}", &body))
}

async fn call(app: &App, path: &str, cookie: Option<&str>, body: Value) -> Option<reqwest::Response> {
    let mut req = app.http.post(format!("{}{path}", app.auth)).header("Origin", &app.url).json(&body);
    if let Some(c) = cookie {
        req = req.header("Cookie", c);
    }
    req.send().await.ok()
}

fn session(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|c| c.trim().strip_prefix("minto_session="))
        .map(str::to_string)
}

fn cookie(app: &App, value: &str, age: u32) -> String {
    let secure = if app.url.starts_with("https://") { "; Secure" } else { "" };
    format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={age}{secure}")
}

async fn home(State(app): State<App>, headers: HeaderMap) -> Response {
    let Some(token) = session(&headers) else {
        return intro().into_response();
    };
    let res = app.http.get(format!("{}/get-session", app.auth)).header("Cookie", token).send().await;
    let data: Value = match res {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null),
        _ => return (StatusCode::BAD_GATEWAY, "Auth service unavailable").into_response(),
    };
    let Some(email) = data["user"]["email"].as_str() else {
        return intro().into_response();
    };
    let name = data["user"]["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(email);
    let body = format!(
        "<p>Welcome, {}</p><form method=post action=/logout><button>Log out</button></form>",
        escape(name)
    );
    page("Minto", None, &body).into_response()
}

async fn login_page(Query(q): Query<Flash>) -> Html<String> {
    page("Log in", q.msg.as_deref(), "<form method=post>\
<input name=email type=email placeholder=Email autocomplete=email required>\
<input name=password type=password placeholder=Password autocomplete=current-password required>\
<button>Log in</button></form>\
<p><a href=/forgot-password>Forgot password?</a></p><p><a href=/register>Create account</a></p>")
}

async fn login(State(app): State<App>, Form(f): Form<Credentials>) -> Response {
    let body = json!({ "email": f.email, "password": f.password });
    let Some(res) = call(&app, "/sign-in/email", None, body).await else {
        return Redirect::to("/login?msg=error").into_response();
    };
    let status = res.status();
    let token = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok()?.split(';').next())
        .find(|c| c.split('=').next().is_some_and(|n| n.ends_with("session_token")))
        .map(str::to_string);
    match token {
        Some(t) if status.is_success() => (
            AppendHeaders([(header::SET_COOKIE, cookie(&app, &t, 604800))]),
            Redirect::to("/"),
        )
            .into_response(),
        _ => {
            let data: Value = res.json().await.unwrap_or(Value::Null);
            let msg = match data["code"].as_str() {
                Some("EMAIL_NOT_VERIFIED") => "verify",
                _ if status.is_client_error() => "invalid",
                _ => "error",
            };
            Redirect::to(&format!("/login?msg={msg}")).into_response()
        }
    }
}

async fn register_page(Query(q): Query<Flash>) -> Html<String> {
    page("Register", q.msg.as_deref(), "<form method=post>\
<input name=name placeholder=Name autocomplete=name required>\
<input name=email type=email placeholder=Email autocomplete=email required>\
<input name=password type=password placeholder='Password (8+ characters)' minlength=8 autocomplete=new-password required>\
<button>Create account</button></form><p><a href=/login>Back to log in</a></p>")
}

async fn register(State(app): State<App>, Form(f): Form<Credentials>) -> Redirect {
    let body = json!({ "name": f.name.unwrap_or_default(), "email": f.email, "password": f.password });
    match call(&app, "/sign-up/email", None, body).await {
        Some(r) if r.status().is_success() => Redirect::to("/login?msg=registered"),
        _ => Redirect::to("/register?msg=failed"),
    }
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> impl IntoResponse {
    if let Some(token) = session(&headers) {
        call(&app, "/sign-out", Some(&token), json!({})).await;
    }
    (AppendHeaders([(header::SET_COOKIE, cookie(&app, "", 0))]), Redirect::to("/login"))
}

async fn forgot_page(Query(q): Query<Flash>) -> Html<String> {
    page("Reset password", q.msg.as_deref(), "<form method=post>\
<input name=email type=email placeholder=Email autocomplete=email required>\
<button>Send reset link</button></form><p><a href=/login>Back to log in</a></p>")
}

async fn forgot(State(app): State<App>, Form(f): Form<Email>) -> Redirect {
    let body = json!({ "email": f.email, "redirectTo": format!("{}/reset-password", app.url) });
    match call(&app, "/request-password-reset", None, body).await {
        Some(r) if r.status().is_success() => Redirect::to("/forgot-password?msg=sent"),
        _ => Redirect::to("/forgot-password?msg=error"),
    }
}

async fn reset_page(Query(q): Query<Flash>) -> Response {
    match (q.token, q.error) {
        (Some(token), None) => {
            let body = format!(
                "<form method=post><input type=hidden name=token value=\"{}\">\
<input name=password type=password placeholder='New password (8+ characters)' minlength=8 autocomplete=new-password required>\
<button>Save password</button></form>",
                escape(&token)
            );
            page("New password", q.msg.as_deref(), &body).into_response()
        }
        _ => Redirect::to("/forgot-password?msg=expired").into_response(),
    }
}

async fn reset(State(app): State<App>, Form(f): Form<NewPassword>) -> Redirect {
    let body = json!({ "token": f.token, "newPassword": f.password });
    match call(&app, "/reset-password", None, body).await {
        Some(r) if r.status().is_success() => Redirect::to("/login?msg=reset"),
        _ => Redirect::to("/forgot-password?msg=expired"),
    }
}
