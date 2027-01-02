mod accounts;
mod dashboard;
mod passkey;
mod push;
mod recurring;
mod transactions;

use axum::{
    extract::{Form, Query, State},
    http::{header, HeaderMap, StatusCode, Uri},
    response::{AppendHeaders, Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{env, error::Error, time::Duration};

const COOKIE: &str = "minto_session";

const NAV: &str = r#"<nav><div><a class="brand" href="/home"><picture><source srcset="/logo-dark.svg" media="(prefers-color-scheme: dark)"><img src="/logo-light.svg" alt=""></picture>Minto</a><span class="links"><a class="m" href="/home" aria-label="Home"><svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 11l8-7 8 7v9h-5v-6H9v6H4z"/></svg></a><a class="d" href="/transactions">Transactions</a><a class="d" href="/recurring">Recurring</a><a class="m" href="/transactions#recent" aria-label="History"><svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 6h11M9 12h11M9 18h11M4 6h.01M4 12h.01M4 18h.01"/></svg></a><a class="m plus" href="/transactions" aria-label="Add transaction"><svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/></svg></a><a class="" href="/accounts" aria-label="Accounts"><svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3 6h18v12H3zM3 10h18"/></svg><span>Accounts</span></a><a class="" href="/profile" aria-label="Profile"><svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM4 20c0-4 4-6 8-6s8 2 8 6"/></svg><span>Profile</span></a></span></div><form method="post" action="/logout"><button class="quiet" aria-label="Log out"><svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 4H5v16h4M15 8l4 4-4 4M19 12H9"/></svg><span>Log out</span></button></form></nav>"#;

#[derive(Clone)]
struct App {
    http: reqwest::Client,
    auth: String,
    url: String,
    passkeys: Option<passkey::Passkeys>,
}

struct NeonUser {
    id: String,
    name: String,
    email: String,
}

impl App {
    async fn current(&self, headers: &HeaderMap) -> Option<NeonUser> {
        if let Ok(Some(user)) = self.neon_user(headers).await {
            return Some(user);
        }
        let token = read_cookie(headers, passkey::SESSION)?;
        let user = self.passkeys.as_ref()?.user(&token).await?;
        Some(NeonUser { id: user.id, name: user.name, email: user.email })
    }

    async fn neon_user(&self, headers: &HeaderMap) -> Result<Option<NeonUser>, ()> {
        let Some(token) = read_cookie(headers, COOKIE) else {
            return Ok(None);
        };
        let res = self.http.get(format!("{}/get-session", self.auth)).header("Cookie", token).send().await;
        let data: Value = match res {
            Ok(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null),
            _ => return Err(()),
        };
        let user = &data["user"];
        let (Some(id), Some(email)) = (user["id"].as_str(), user["email"].as_str()) else {
            return Ok(None);
        };
        let name = user["name"].as_str().filter(|n| !n.is_empty()).unwrap_or(email);
        Ok(Some(NeonUser { id: id.into(), name: name.into(), email: email.into() }))
    }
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
    range: Option<String>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    dotenvy::dotenv().ok();
    let base = |key: &str| env::var(key).map(|v| v.trim_end_matches('/').to_string());
    let url = base("APP_URL")?;
    let state = App {
        http: reqwest::Client::builder().timeout(Duration::from_secs(15)).build()?,
        auth: base("NEON_AUTH_BASE_URL")?,
        passkeys: passkey::Passkeys::from_env(&url).await,
        url,
    };

    let router = Router::new()
        .route("/", get(home))
        .route("/home", get(home))
        .route("/profile", get(home))
        .route("/profile/name", post(update_name))
        .route("/profile/look", post(update_look))
        .route("/profile/password", post(change_password))
        .route("/favicon-light.svg", get(|| async { svg(include_str!("../static/favicon-light.svg")) }))
        .route("/favicon-dark.svg", get(|| async { svg(include_str!("../static/favicon-dark.svg")) }))
        .route("/logo-light.svg", get(|| async { svg(include_str!("../static/logo-light.svg")) }))
        .route("/logo-dark.svg", get(|| async { svg(include_str!("../static/logo-dark.svg")) }))
        .route("/login", get(login_page).post(login))
        .route("/register", get(register_page).post(register))
        .route("/logout", post(logout))
        .route("/accounts", get(accounts::list).post(accounts::add))
        .route("/accounts/new", get(accounts::new_page))
        .route("/transactions", get(transactions::list).post(transactions::add))
        .route("/transactions/new", get(|| async { Redirect::to("/transactions") }))
        .route("/recurring", get(recurring::list).post(recurring::add))
        .route("/recurring/new", get(recurring::new_page))
        .route("/recurring/record", post(recurring::record))
        .route("/recurring/remove", post(recurring::remove))
        .route("/accounts/remove", post(accounts::remove))
        .route("/accounts.js", get(|| async { asset("text/javascript", include_str!("../static/accounts.js").as_bytes()) }))
        .route("/push/key", get(push::key))
        .route("/push/subscribe", post(push::subscribe))
        .route("/push/unsubscribe", post(push::unsubscribe))
        .route("/push/test", post(push::test))
        .route("/push.js", get(|| async { asset("text/javascript", include_str!("../static/push.js").as_bytes()) }))
        .route("/sw.js", get(|| async { asset("text/javascript", include_str!("../static/sw.js").as_bytes()) }))
        .route("/manifest.json", get(|| async { asset("application/manifest+json", include_str!("../static/manifest.json").as_bytes()) }))
        .route("/icon.png", get(|| async { asset("image/png", include_bytes!("../static/icon.png")) }))
        .route("/verify", get(verify_page).post(verify))
        .route("/forgot-password", get(forgot_page).post(forgot))
        .route("/reset-password", get(reset_page).post(reset))
        .route("/passkey.js", get(|| async {
            ([(header::CONTENT_TYPE, "text/javascript")], include_str!("../static/passkey.js"))
        }))
        .route("/passkey/register/start", post(passkey::register_start))
        .route("/passkey/register/finish", post(passkey::register_finish))
        .route("/passkey/login/start", post(passkey::login_start))
        .route("/passkey/login/finish", post(passkey::login_finish))
        .route("/passkey/remove", post(passkey::remove))
        .with_state(state.clone());
    tokio::spawn(push::daily(state));

    let port = env::var("PORT").unwrap_or_else(|_| "3000".into());
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{port}")).await?;
    axum::serve(listener, router).await?;
    Ok(())
}

fn asset(kind: &'static str, data: &'static [u8]) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, kind)], data)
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
        Some("exists") => "That email is already registered. Log in or reset your password.",
        Some("verified") => "Email verified. You can log in.",
        Some("badlink") => "That verification link is invalid or expired. Request a new one.",
        Some("session") => "Your session ended. Log in again.",
        Some("recurring") => "Recurring item saved.",
        Some("already") => "Already recorded for this month.",
        Some("txn") => "Transaction saved.",
        Some("nofunds") => "Not enough balance in that account.",
        Some("sameaccount") => "Choose a different account to transfer to.",
        Some("badentry") => "Could not save it. Check the values.",
        Some("added") => "Account added.",
        Some("removed") => "Account removed.",
        Some("badaccount") => "Could not save the account. Check the values.",
        Some("look") => "Appearance saved.",
        Some("saved") => "Details saved.",
        Some("badphone") => "Enter a valid mobile number, 7 to 15 digits.",
        Some("changed") => "Password changed.",
        Some("badpass") => "Could not change it. Check your current password.",
        Some("resent") => "If that email needs verification, a new link is on its way.",
        Some("verify") => "Verify your email first. <a href=/verify>Resend the link</a>",
        Some("failed") => "Could not register. Check your details and try again.",
        Some("registered") => "Account created. Check your email if asked to verify, then log in.",
        Some("sent") => "If that email has an account, a reset link is on its way.",
        Some("reset") => "Password updated. Log in with the new one.",
        Some("expired") => "That link is invalid or expired. Request a new one.",
        Some("error") => "Something went wrong. Try again.",
        _ => "",
    };
    let body = format!("<p role=status>{note}</p>{body}");
    Html(include_str!("../templates/page.html").replace("{{script}}", include_str!("../static/auth.js")).replace("{{class}}", if ["Profile", "Home", "Accounts", "Add account", "Transactions", "Add transaction", "Recurring", "Add recurring"].contains(&title) { "app" } else { "" }).replace("{{nav}}", if ["Profile", "Home", "Accounts", "Add account", "Transactions", "Add transaction", "Recurring", "Add recurring"].contains(&title) { NAV } else { "" }).replace("{{title}}", title).replace("{{body}}", &body))
}

async fn call(app: &App, path: &str, cookie: Option<&str>, body: Value) -> Option<reqwest::Response> {
    let mut req = app.http.post(format!("{}{path}", app.auth)).header("Origin", &app.url).json(&body);
    if let Some(c) = cookie {
        req = req.header("Cookie", c);
    }
    req.send().await.ok()
}

fn read_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|c| c.trim().strip_prefix(name)?.strip_prefix('='))
        .map(str::to_string)
}

fn cookie(app: &App, name: &str, value: &str, age: u32) -> String {
    let secure = if app.url.starts_with("https://") { "; Secure" } else { "" };
    format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={age}{secure}")
}

async fn home(State(app): State<App>, uri: Uri, headers: HeaderMap, Query(q): Query<Flash>) -> Response {
    let neon = app.neon_user(&headers).await;
    let down = neon.is_err();
    let (name, email, id, uid) = match neon {
        Ok(Some(u)) => (u.name, u.email, Some(u.id.clone()), u.id),
        _ => {
            let mut found = None;
            if let (Some(keys), Some(token)) = (&app.passkeys, read_cookie(&headers, passkey::SESSION)) {
                found = keys.user(&token).await;
            }
            match found {
                Some(u) => (u.name, u.email, Some(u.id.clone()), u.id),
                None if down => return (StatusCode::BAD_GATEWAY, "Auth service unavailable").into_response(),
                None if read_cookie(&headers, COOKIE).is_some() || read_cookie(&headers, passkey::SESSION).is_some() => {
                    let clear = [
                        (header::SET_COOKIE, cookie(&app, COOKIE, "", 0)),
                        (header::SET_COOKIE, cookie(&app, passkey::SESSION, "", 0)),
                    ];
                    return (AppendHeaders(clear), Redirect::to("/login?msg=session")).into_response();
                }
                None => return intro().into_response(),
            }
        }
    };
    if uri.path() == "/" {
        let first = match (&id, &app.passkeys) {
            (Some(id), Some(keys)) => keys.first_visit(id).await,
            _ => false,
        };
        return Redirect::to(if first { "/profile" } else { "/home" }).into_response();
    }
    let look = match &app.passkeys {
        Some(keys) => keys.look(&uid).await,
        None => None,
    };
    let saved: Vec<_> = look.iter().map(|(a, t)| (header::SET_COOKIE, look_cookie(a, t))).collect();
    if uri.path() == "/home" {
        let data = match &app.passkeys {
            Some(keys) => dashboard::render(&keys.db, &uid, q.range.as_deref()).await.unwrap_or_else(|e| {
                eprintln!("Dashboard failed: {e}");
                "<p>Could not load your data.</p>".into()
            }),
            None => String::new(),
        };
        let body = format!("<p>Welcome, {}</p><p class=phone><a class=button href=/recurring>↻ Recurring</a></p>{data}", escape(&name));
        return (AppendHeaders(saved), page("Home", q.msg.as_deref(), &body)).into_response();
    }
    let settings = match id {
        Some(id) => {
            let toggle = match &app.passkeys {
                Some(keys) => format!(
                    "<section><h2>Security</h2><label class=switch>Biometric login<input type=checkbox role=switch data-passkey=toggle data-has={} data-user=\"{}\"></label>\
<p>Turning it off removes it from all devices.</p><p id=passkey-status role=status></p><script src=/passkey.js defer></script></section>",
                    keys.count(&id).await > 0,
                    escape(&id)
                ),
                None => String::new(),
            };
            let notifications = if app.passkeys.is_some() {
                "<section><h2>Notifications</h2><label class=switch>Phone notifications<input type=checkbox role=switch id=push-toggle></label>\
<p>A daily summary arrives at midnight.</p><button type=button id=push-test class=quiet hidden>Send test</button><p id=push-status role=status></p><script src=/push.js defer></script></section>"
            } else {
                ""
            };
            let contact = match &app.passkeys {
                Some(keys) => {
                    let (phone, share) = keys.phone(&id).await;
                    format!(
                        "<input name=phone type=tel placeholder=\"Mobile number\" value=\"{}\" autocomplete=tel maxlength=20>\
<label class=check><input type=checkbox name=share{}> Share my phone number with accepted friends</label>",
                        escape(&phone),
                        if share { " checked" } else { "" }
                    )
                }
                None => String::new(),
            };
            format!(
                "<div class=cols><section><h2>Your details</h2><form method=post action=/profile/name><input name=name placeholder=Name value=\"{}\" autocomplete=name maxlength=80 required>\
<input name=account type=email placeholder=Email value=\"{}\" readonly><p>Email can’t be changed.</p>{contact}<button>Save details</button></form></section>\
{toggle}<section><h2>Password</h2><button type=button onclick=\"document.getElementById('password-dialog').showModal()\">Change password</button>\
<dialog id=password-dialog><h2>Change password</h2><form method=post action=/profile/password>\
<input name=current type=password placeholder=\"Current password\" autocomplete=current-password required>\
<input name=password type=password placeholder=\"New password\" minlength=8 autocomplete=new-password required>\
<button>Change password</button></form><p>Changing it turns off biometric login.</p><form method=dialog><button class=quiet>Cancel</button></form></dialog></section>{notifications}</div>",
                escape(&name),
                escape(&email)
            )
        }
        None => "<p>To edit your profile, log out and log in with your password.</p>".to_string(),
    };
    let appearance = match &look {
        Some((a, t)) => format!(
            "<section><h2>Appearance</h2><form method=post action=/profile/look><label>Mode<select name=appearance>{}</select></label><button>Save appearance</button></form></section>\
<section><h2>Theme</h2><form method=post action=/profile/look><label>Accent colour<select name=theme>{}</select></label><button>Save theme</button></form></section>",
            options(&APPEARANCES, a),
            options(&THEMES, t)
        ),
        None => String::new(),
    };
    let settings = match settings.strip_suffix("</div>") {
        Some(open) => format!("{open}{appearance}</div>"),
        None => format!("{settings}<div class=cols>{appearance}</div>"),
    };
    let body = format!(
        "<p>{}<br>{}</p>{settings}",
        escape(&name),
        escape(&email)
    );
    (AppendHeaders(saved), page("Profile", q.msg.as_deref(), &body)).into_response()
}

const APPEARANCES: [(&str, &str); 3] = [("system", "System"), ("light", "Light"), ("dark", "Dark")];
const THEMES: [(&str, &str); 4] = [("mint", "Mint"), ("mono", "Black and white"), ("blue", "Blue"), ("rose", "Rose")];

fn options(list: &[(&str, &str)], chosen: &str) -> String {
    list.iter()
        .map(|(v, label)| format!("<option value={v}{}>{label}</option>", if *v == chosen { " selected" } else { "" }))
        .collect()
}

fn look_cookie(appearance: &str, theme: &str) -> String {
    format!("minto_look={appearance}.{theme}; Path=/; SameSite=Lax; Max-Age=31536000")
}

#[derive(Deserialize)]
struct Look {
    appearance: Option<String>,
    theme: Option<String>,
}

async fn update_look(State(app): State<App>, headers: HeaderMap, Form(f): Form<Look>) -> Response {
    let failed = || Redirect::to("/profile?msg=error").into_response();
    let Some(keys) = &app.passkeys else { return failed() };
    let mut uid = match app.neon_user(&headers).await {
        Ok(Some(u)) => Some(u.id),
        _ => None,
    };
    if uid.is_none() {
        if let Some(token) = read_cookie(&headers, passkey::SESSION) {
            uid = keys.user(&token).await.map(|u| u.id);
        }
    }
    let Some(uid) = uid else { return Redirect::to("/login?msg=session").into_response() };
    let Some((mode, accent)) = keys.look(&uid).await else { return failed() };
    let mode = f.appearance.unwrap_or(mode);
    let accent = f.theme.unwrap_or(accent);
    let known = APPEARANCES.iter().any(|(v, _)| *v == mode) && THEMES.iter().any(|(v, _)| *v == accent);
    if !known || !keys.save_look(&uid, &mode, &accent).await {
        return failed();
    }
    (
        AppendHeaders([(header::SET_COOKIE, look_cookie(&mode, &accent))]),
        Redirect::to("/profile?msg=look"),
    )
        .into_response()
}

#[derive(Deserialize)]
struct Details {
    name: String,
    phone: Option<String>,
    share: Option<String>,
}

#[derive(Deserialize)]
struct Change {
    current: String,
    password: String,
}

async fn update_name(State(app): State<App>, headers: HeaderMap, Form(f): Form<Details>) -> Redirect {
    let Some(user) = app.current(&headers).await else { return Redirect::to("/login?msg=session") };
    let name = f.name.trim();
    if name.is_empty() {
        return Redirect::to("/profile?msg=error");
    }
    let phone: String = f.phone.unwrap_or_default().chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    let digits = phone.strip_prefix('+').unwrap_or(&phone);
    if !phone.is_empty() && !((7..=15).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_digit())) {
        return Redirect::to("/profile?msg=badphone");
    }
    if let Some(keys) = &app.passkeys {
        if !keys.save_phone(&user.id, &phone, f.share.is_some()).await {
            return Redirect::to("/profile?msg=error");
        }
    }
    let saved = match (app.neon_user(&headers).await, read_cookie(&headers, COOKIE), &app.passkeys) {
        (Ok(Some(_)), Some(token), _) => call(&app, "/update-user", Some(&token), json!({ "name": name }))
            .await
            .is_some_and(|r| r.status().is_success()),
        (_, _, Some(keys)) => keys.rename(&user.id, name).await,
        _ => false,
    };
    Redirect::to(if saved { "/profile?msg=saved" } else { "/profile?msg=error" })
}

async fn change_password(State(app): State<App>, headers: HeaderMap, Form(f): Form<Change>) -> Response {
    let Some(user) = app.current(&headers).await else {
        return Redirect::to("/login?msg=session").into_response();
    };
    let badpass = || Redirect::to("/profile?msg=badpass").into_response();
    let token = match app.neon_user(&headers).await {
        Ok(Some(_)) => read_cookie(&headers, COOKIE),
        _ => {
            let body = json!({ "email": user.email, "password": f.current });
            call(&app, "/sign-in/email", None, body)
                .await
                .filter(|r| r.status().is_success())
                .and_then(|r| session_cookie(&r))
        }
    };
    let Some(token) = token else { return badpass() };
    let body = json!({ "currentPassword": f.current, "newPassword": f.password, "revokeOtherSessions": true });
    let Some(res) = call(&app, "/change-password", Some(&token), body).await else {
        return Redirect::to("/profile?msg=error").into_response();
    };
    if !res.status().is_success() {
        return badpass();
    }
    if let Some(keys) = &app.passkeys {
        keys.remove_all(&user.id, None).await;
    }
    let token = session_cookie(&res).unwrap_or(token);
    (
        AppendHeaders([
            (header::SET_COOKIE, cookie(&app, COOKIE, &token, 604800)),
            (header::SET_COOKIE, cookie(&app, passkey::SESSION, "", 0)),
        ]),
        Redirect::to("/profile?msg=changed"),
    )
        .into_response()
}

fn session_cookie(res: &reqwest::Response) -> Option<String> {
    res.headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok()?.split(';').next())
        .find(|c| c.split('=').next().is_some_and(|n| n.ends_with("session_token")))
        .map(str::to_string)
}

async fn login_page(State(app): State<App>, Query(q): Query<Flash>) -> Html<String> {
    let biometric = if app.passkeys.is_some() {
        "<button type=button data-passkey=signIn>Use fingerprint or face</button>\
<p id=passkey-status role=status></p><script src=/passkey.js defer></script>"
    } else {
        ""
    };
    let form = "<form method=post>\
<input name=email type=email placeholder=Email autocomplete=email required>\
<input name=password type=password placeholder=Password autocomplete=current-password required>\
<button>Log in</button></form>\
<p><a href=/forgot-password>Forgot password?</a></p><p><a href=/register>Create account</a></p>";
    page("Welcome back", if q.error.is_some() { Some("badlink") } else { q.msg.as_deref() }, &format!("{form}{biometric}"))
}

async fn login(State(app): State<App>, Form(f): Form<Credentials>) -> Response {
    let body = json!({ "email": f.email, "password": f.password });
    let Some(res) = call(&app, "/sign-in/email", None, body).await else {
        return Redirect::to("/login?msg=error").into_response();
    };
    let status = res.status();
    let token = session_cookie(&res);
    match token {
        Some(t) if status.is_success() => (
            AppendHeaders([
                (header::SET_COOKIE, cookie(&app, COOKIE, &t, 604800)),
                (header::SET_COOKIE, cookie(&app, passkey::SESSION, "", 0)),
            ]),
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

async fn register(State(app): State<App>, Form(f): Form<Credentials>) -> Response {
    let body = json!({ "name": f.name.unwrap_or_default(), "email": f.email, "password": f.password,
        "callbackURL": format!("{}/login?msg=verified", app.url) });
    let Some(res) = call(&app, "/sign-up/email", None, body).await else {
        return Redirect::to("/register?msg=error").into_response();
    };
    if res.status().is_success() {
        return match session_cookie(&res) {
            Some(t) => (
                AppendHeaders([
                    (header::SET_COOKIE, cookie(&app, COOKIE, &t, 604800)),
                    (header::SET_COOKIE, cookie(&app, passkey::SESSION, "", 0)),
                ]),
                Redirect::to("/"),
            )
                .into_response(),
            None => Redirect::to("/login?msg=registered").into_response(),
        };
    }
    let data: Value = res.json().await.unwrap_or(Value::Null);
    if data["code"].as_str().is_some_and(|c| c.starts_with("USER_ALREADY_EXISTS")) {
        Redirect::to("/register?msg=exists").into_response()
    } else {
        Redirect::to("/register?msg=failed").into_response()
    }
}

async fn verify_page(Query(q): Query<Flash>) -> Html<String> {
    page("Verify email", q.msg.as_deref(), "<form method=post>\
<input name=email type=email placeholder=Email autocomplete=email required>\
<button>Send verification link</button></form><p><a href=/login>Back to log in</a></p>")
}

async fn verify(State(app): State<App>, Form(f): Form<Email>) -> Redirect {
    let body = json!({ "email": f.email, "callbackURL": format!("{}/login?msg=verified", app.url) });
    match call(&app, "/send-verification-email", None, body).await {
        Some(r) if !r.status().is_server_error() && r.status() != StatusCode::TOO_MANY_REQUESTS => {
            Redirect::to("/verify?msg=resent")
        }
        _ => Redirect::to("/verify?msg=error"),
    }
}

async fn logout(State(app): State<App>, headers: HeaderMap) -> impl IntoResponse {
    if let Some(token) = read_cookie(&headers, COOKIE) {
        call(&app, "/sign-out", Some(&token), json!({})).await;
    }
    if let (Some(keys), Some(token)) = (&app.passkeys, read_cookie(&headers, passkey::SESSION)) {
        keys.end_session(&token).await;
    }
    let clear = [
        (header::SET_COOKIE, cookie(&app, COOKIE, "", 0)),
        (header::SET_COOKIE, cookie(&app, passkey::SESSION, "", 0)),
    ];
    (AppendHeaders(clear), Redirect::to("/login"))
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
