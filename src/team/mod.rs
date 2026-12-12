//! Team mode (`[team] url`): each member signs in as themselves with a
//! passkey at the team's URL. The users store (`users.rs`) holds members,
//! roles, passkeys, and invites; sign-in is discoverable, so the
//! authenticator picks the credential and its user handle names the member.
//!
//! Members share one Unix account: identities keep outsiders out and say who
//! did what, not walls between members. The access token no longer signs
//! browsers in (`auth::protect_team`), except to set up the first admin
//! (`bootstrap_*`) while no admin can sign in.

pub mod users;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::{
    extract::DefaultBodyLimit,
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Extension, Json, Router,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use webauthn_rs::prelude::*;

use crate::auth::Principal;
use crate::connect::passkeys::{escape, page_with, Refusal};
use crate::connect::session::{self, Keys};
use users::{Member, MemberPasskey, Role, SignInMethod, Store};

/// The member session cookie. `__Host-`, so `Secure`: browsers accept that on
/// HTTPS and on `http://localhost`, the only team URLs allowed.
pub const MEMBER_COOKIE: &str = "__Host-oodi_member";
const CEREMONY_TTL: u64 = 2 * 60;
/// Unauthenticated ceremony starts, across all clients.
const STARTS_PER_MINUTE: u32 = 60;
const BODY_LIMIT: usize = 64 * 1024;
const MAX_NAME: usize = 100;
const MAX_EMAIL: usize = 254;

static URL: OnceLock<String> = OnceLock::new();
static TEAM: OnceLock<Arc<Team>> = OnceLock::new();

/// Turns team mode on for this process, from `[team] url` at startup.
pub fn set_url(url: &str) {
    let _ = URL.set(url.to_owned());
}

/// The team's URL (an origin) in team mode.
pub fn url() -> Option<&'static str> {
    URL.get().map(String::as_str)
}

pub fn get() -> Option<&'static Arc<Team>> {
    TEAM.get()
}

/// Loads the users store and sign-in keys; team mode needs a state file.
pub fn init(state_file: Option<&Path>, token: &str) -> Result<Option<Arc<Team>>, String> {
    let Some(url) = url() else {
        return Ok(None);
    };
    let state_file = state_file.ok_or("team mode needs a state directory for its users store")?;
    let team = Arc::new(Team::new(url, state_file, token)?);
    let _ = TEAM.set(team.clone());
    Ok(Some(team))
}

pub struct Team {
    /// The team URL's origin, which passkeys and sign-in pages are bound to.
    origin: String,
    host: String,
    webauthn: Webauthn,
    token: String,
    path: PathBuf,
    /// Written under this lock, so concurrent sign-ins can't roll a counter back.
    store: Mutex<Store>,
    keys: Keys,
    /// Ceremonies already finished, until they expire.
    used: Mutex<HashMap<String, u64>>,
    starts: Mutex<(Instant, u32)>,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
}

/// Sign-in state the browser hands back, sealed (`Keys::seal`).
#[derive(Serialize, Deserialize)]
struct SignIn {
    id: String,
    expires: u64,
    state: DiscoverableAuthentication,
}

/// The first admin's enrollment, sealed likewise.
#[derive(Serialize, Deserialize)]
struct Enrollment {
    id: String,
    expires: u64,
    member: Uuid,
    name: String,
    email: Option<String>,
    state: PasskeyRegistration,
}

/// Who a request is from, for `GET /api/team/me`.
#[derive(Serialize, Debug, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct TeamMe {
    /// `null` for the access token.
    #[cfg_attr(test, ts(type = "string | null"))]
    pub id: Option<Uuid>,
    pub name: String,
    pub email: Option<String>,
    pub role: Role,
}

impl Team {
    pub(crate) fn new(url: &str, state_file: &Path, token: &str) -> Result<Self, String> {
        let origin = Url::parse(url).map_err(|e| e.to_string())?;
        let host = origin
            .host_str()
            .ok_or("[team] url has no host")?
            .to_owned();
        let webauthn = WebauthnBuilder::new(&host, &origin)
            .and_then(|builder| builder.rp_name("oodi").build())
            .map_err(|e| format!("passkeys for {host}: {e}"))?;
        let path = users::path(state_file);
        let store = Store::load(&path, &host)?;
        let mut salt = [0u8; 16];
        aws_lc_rs::rand::fill(&mut salt).map_err(|_| "no system randomness".to_owned())?;
        // Its own label, so no connect session or ceremony is valid here.
        let keys = Keys::load(state_file, &format!("team:{host}"), salt)?;
        Ok(Self {
            origin: origin.origin().ascii_serialization(),
            host,
            webauthn,
            token: token.to_owned(),
            path,
            store: Mutex::new(store),
            keys,
            used: Mutex::default(),
            starts: Mutex::new((Instant::now(), 0)),
        })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// The enabled member a request's session cookie names.
    pub fn session(&self, headers: &HeaderMap) -> Option<Uuid> {
        let cookie = session::cookie_from(headers, MEMBER_COOKIE)?;
        let session = self.keys.verify(cookie, session::now())?;
        let store = self.store.lock().unwrap();
        store.signed_in(&session.credential).map(|m| m.id)
    }

    /// Whether `principal` may administer the server.
    pub fn is_admin(&self, principal: &Principal) -> bool {
        match principal {
            Principal::Admin => true,
            Principal::Member(id) => self
                .store
                .lock()
                .unwrap()
                .member(*id)
                .is_some_and(|m| m.role == Role::Admin && !m.disabled),
            Principal::Pane { .. } | Principal::Guest(_) => false,
        }
    }

    fn me(&self, principal: &Principal) -> Option<TeamMe> {
        match principal {
            Principal::Admin => Some(TeamMe {
                id: None,
                name: "Access token".into(),
                email: None,
                role: Role::Admin,
            }),
            Principal::Member(id) => {
                let store = self.store.lock().unwrap();
                let member = store.member(*id)?;
                Some(TeamMe {
                    id: Some(member.id),
                    name: member.name.clone(),
                    email: member.email.clone(),
                    role: member.role,
                })
            }
            Principal::Pane { .. } | Principal::Guest(_) => None,
        }
    }

    pub fn needs_bootstrap(&self) -> bool {
        self.store.lock().unwrap().needs_bootstrap()
    }

    fn save(&self, store: &Store) -> Result<(), String> {
        store.save(&self.path)
    }

    /// Bounds unauthenticated ceremony starts.
    fn admit(&self) -> Result<(), Refusal> {
        let mut starts = self.starts.lock().unwrap();
        if starts.0.elapsed() > Duration::from_secs(60) {
            *starts = (Instant::now(), 0);
        }
        starts.1 += 1;
        if starts.1 > STARTS_PER_MINUTE {
            return Err(Refusal(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many sign-in attempts; try again in a minute.".into(),
            ));
        }
        Ok(())
    }

    /// Marks a sealed ceremony finished; false if it already was.
    fn spend(&self, id: String, expires: u64) -> bool {
        let now = session::now();
        let mut used = self.used.lock().unwrap();
        used.retain(|_, expires| *expires > now);
        used.insert(id, expires).is_none()
    }

    fn open<T: for<'de> Deserialize<'de>>(&self, sealed: &str) -> Option<T> {
        self.keys
            .open(sealed)
            .and_then(|plain| serde_json::from_slice(&plain).ok())
    }

    fn login_start(&self) -> Result<(String, serde_json::Value), Refusal> {
        self.admit()?;
        let (options, state) = self
            .webauthn
            .start_discoverable_authentication()
            .map_err(Refusal::from)?;
        let sealed = self.keys.seal(
            &serde_json::to_vec(&SignIn {
                id: session::random_id(),
                expires: session::now() + CEREMONY_TTL,
                state,
            })
            .unwrap(),
        );
        // webauthn-rs asks for conditional mediation (autofill); the page
        // asks from a button instead.
        let mut options = serde_json::to_value(options).unwrap();
        if let Some(options) = options.as_object_mut() {
            options.remove("mediation");
        }
        Ok((sealed, options))
    }

    fn login_finish(
        &self,
        sealed: &str,
        credential: &PublicKeyCredential,
    ) -> Result<String, Refusal> {
        let expired = || Refusal::unauthorized("This sign-in expired. Try again.");
        let unknown = || Refusal::unauthorized("This passkey isn't enrolled for a member here.");
        let ceremony: SignIn = self.open(sealed).ok_or_else(expired)?;
        if ceremony.expires <= session::now() {
            return Err(expired());
        }
        let (member, credential_id) = self
            .webauthn
            .identify_discoverable_authentication(credential)
            .map_err(Refusal::from)?;
        let credential_id = b64().encode(credential_id);
        let passkey = {
            let store = self.store.lock().unwrap();
            let member = store.member(member).ok_or_else(unknown)?;
            if member.disabled {
                return Err(Refusal(
                    StatusCode::FORBIDDEN,
                    "This member is disabled. Ask an admin.".into(),
                ));
            }
            let passkey = member
                .passkeys()
                .find(|p| p.id == credential_id)
                .ok_or_else(unknown)?;
            passkey.passkey.clone()
        };
        let result = self
            .webauthn
            .finish_discoverable_authentication_v2(credential, ceremony.state, &passkey)
            .map_err(Refusal::from)?;
        if !self.spend(ceremony.id, ceremony.expires) {
            return Err(expired());
        }
        let now = session::now();
        let mut store = self.store.lock().unwrap();
        let entry = store
            .member_mut(member)
            .filter(|m| !m.disabled)
            .and_then(|m| {
                m.last_sign_in = Some(now);
                m.passkeys_mut().find(|p| p.id == credential_id)
            })
            .ok_or_else(unknown)?;
        entry.passkey.update_credential(&result);
        entry.last_used = Some(now);
        // A failed write keeps the old counter, which only makes the next
        // check stricter.
        if let Err(error) = self.save(&store) {
            tracing::warn!("team: {error}");
        }
        drop(store);
        tracing::info!(%member, "team: signed in");
        Ok(self
            .keys
            .sign(session::credential_digest(result.cred_id()), now))
    }

    fn bootstrap_start(
        &self,
        request: BootstrapStart,
    ) -> Result<(String, serde_json::Value), Refusal> {
        self.admit()?;
        if !crate::auth::constant_time_eq(request.token.as_bytes(), self.token.as_bytes()) {
            return Err(Refusal::unauthorized("The access token is incorrect."));
        }
        if !self.needs_bootstrap() {
            return Err(already_set_up());
        }
        let name = request.name.trim().to_owned();
        let email = Some(request.email.trim().to_owned()).filter(|e| !e.is_empty());
        if name.is_empty() || name.chars().count() > MAX_NAME {
            return Err(Refusal(
                StatusCode::BAD_REQUEST,
                format!("Give a name of at most {MAX_NAME} characters."),
            ));
        }
        if email
            .as_ref()
            .is_some_and(|e| e.len() > MAX_EMAIL || !e.contains('@'))
        {
            return Err(Refusal(
                StatusCode::BAD_REQUEST,
                "That email address isn't valid.".into(),
            ));
        }
        let member = Uuid::new_v4();
        let (options, state) = self
            .webauthn
            .start_passkey_registration(member, email.as_deref().unwrap_or(&name), &name, None)
            .map_err(Refusal::from)?;
        let sealed = self.keys.seal(
            &serde_json::to_vec(&Enrollment {
                id: session::random_id(),
                expires: session::now() + CEREMONY_TTL,
                member,
                name,
                email,
                state,
            })
            .unwrap(),
        );
        Ok((sealed, discoverable(options)))
    }

    fn bootstrap_finish(
        &self,
        sealed: &str,
        credential: &RegisterPublicKeyCredential,
        label: String,
    ) -> Result<String, Refusal> {
        let expired = || Refusal::unauthorized("This enrollment expired. Try again.");
        let enrollment: Enrollment = self.open(sealed).ok_or_else(expired)?;
        if enrollment.expires <= session::now() {
            return Err(expired());
        }
        let passkey = self
            .webauthn
            .finish_passkey_registration(credential, &enrollment.state)
            .map_err(Refusal::from)?;
        if !self.spend(enrollment.id, enrollment.expires) {
            return Err(expired());
        }
        let id = b64().encode(passkey.cred_id());
        let now = session::now();
        {
            let mut store = self.store.lock().unwrap();
            // Another browser may have finished first.
            if !store.needs_bootstrap() {
                return Err(already_set_up());
            }
            if store.enrolled(&id) {
                return Err(Refusal::unauthorized("This passkey is already enrolled."));
            }
            store.members.push(Member {
                id: enrollment.member,
                name: enrollment.name.clone(),
                email: enrollment.email,
                role: Role::Admin,
                created: now,
                invited_by: None,
                last_sign_in: Some(now),
                disabled: false,
                sign_in: vec![SignInMethod::Passkey(MemberPasskey {
                    id,
                    label,
                    created: now,
                    last_used: Some(now),
                    passkey: passkey.clone(),
                })],
            });
            if let Err(error) = self.save(&store) {
                store.members.pop();
                return Err(Refusal(StatusCode::INTERNAL_SERVER_ERROR, error));
            }
        }
        tracing::info!(name = enrollment.name, "team: first admin enrolled");
        Ok(self
            .keys
            .sign(session::credential_digest(passkey.cred_id()), now))
    }

    /// The sign-in page: the first admin's setup until one can sign in.
    pub fn login_page(&self) -> Response {
        let origin = escape(&self.origin);
        let host = escape(&self.host);
        if self.needs_bootstrap() {
            return page_with(
                "Set up team mode",
                &format!(
                    " data-origin=\"{origin}\" data-bootstrap-start=\"/team/bootstrap/start\" \
                     data-bootstrap-finish=\"/team/bootstrap/finish\""
                ),
                &format!(
                    "<h1>Set up team mode for {host}</h1>\
                     <p>No admin can sign in yet. Enter the access token from the server \
                     (the file <code>oodi</code> names when it starts), name the first admin, \
                     and create their passkey. After this, the token no longer signs \
                     browsers in.</p>\
                     <form id=\"bootstrap\">\
                     <label>Access token<input name=\"token\" type=\"password\" \
                     autocomplete=\"current-password\" required></label>\
                     <label>Your name<input name=\"display-name\" autocomplete=\"name\" \
                     maxlength=\"{MAX_NAME}\" required></label>\
                     <label>Email (optional)<input name=\"email\" type=\"email\" \
                     autocomplete=\"email\" maxlength=\"{MAX_EMAIL}\"></label>\
                     <button type=\"submit\">Create the admin's passkey</button></form>"
                ),
            );
        }
        page_with(
            "Sign in",
            &format!(
                " data-origin=\"{origin}\" data-session=\"/team/session\" \
                 data-login-start=\"/team/login/start\" data-login-finish=\"/team/login/finish\""
            ),
            &format!(
                "<h1>Sign in to {host}</h1>\
                 <p>Use your passkey for this team.</p>\
                 <button id=\"login\" type=\"button\">Sign in with a passkey</button>"
            ),
        )
    }
}

#[cfg(test)]
impl Team {
    /// Adds a member with a passkey and returns its session cookie's value.
    pub(crate) fn add_test_member(&self, role: Role) -> (Uuid, String) {
        let id = Uuid::new_v4();
        let credential = id.as_bytes();
        self.store.lock().unwrap().members.push(Member {
            id,
            name: "Test".into(),
            email: None,
            role,
            created: 0,
            invited_by: None,
            last_sign_in: None,
            disabled: false,
            sign_in: vec![SignInMethod::Passkey(MemberPasskey {
                id: b64().encode(credential),
                label: "Seeded".into(),
                created: 0,
                last_used: None,
                passkey: users::passkey_from_p256(credential, &[1; 32], &[2; 32]).unwrap(),
            })],
        });
        let cookie = self
            .keys
            .sign(session::credential_digest(credential), session::now());
        (id, cookie)
    }
}

/// Registration options that ask for a discoverable credential, which
/// sign-in finds without naming it.
fn discoverable(options: CreationChallengeResponse) -> serde_json::Value {
    let mut options = serde_json::to_value(options).unwrap();
    if let Some(selection) = options
        .pointer_mut("/publicKey/authenticatorSelection")
        .and_then(serde_json::Value::as_object_mut)
    {
        selection.insert("residentKey".into(), "required".into());
        selection.insert("requireResidentKey".into(), true.into());
    }
    options
}

fn already_set_up() -> Refusal {
    Refusal(
        StatusCode::CONFLICT,
        "Team mode is already set up. Sign in with your passkey.".into(),
    )
}

/// Paths a browser reaches before signing in, in team mode.
pub fn public_route(method: &Method, path: &str) -> bool {
    match *method {
        Method::GET => matches!(
            path,
            "/connect/login" | "/connect/signin.js" | "/team/session"
        ),
        Method::POST => matches!(
            path,
            "/team/logout"
                | "/team/login/start"
                | "/team/login/finish"
                | "/team/bootstrap/start"
                | "/team/bootstrap/finish"
        ),
        _ => false,
    }
}

fn team() -> Result<&'static Arc<Team>, Refusal> {
    get().ok_or_else(|| Refusal(StatusCode::NOT_FOUND, "Team mode is off.".into()))
}

fn signed_in(cookie: String) -> Response {
    (
        StatusCode::NO_CONTENT,
        [
            (
                header::SET_COOKIE,
                HeaderValue::from_str(&session::named_cookie(MEMBER_COOKIE, &cookie)).unwrap(),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response()
}

#[derive(Deserialize)]
struct BootstrapStart {
    token: String,
    name: String,
    #[serde(default)]
    email: String,
}

#[derive(Deserialize)]
struct BootstrapFinish {
    ceremony: String,
    credential: RegisterPublicKeyCredential,
}

#[derive(Deserialize)]
struct LoginFinish {
    ceremony: String,
    credential: PublicKeyCredential,
}

pub fn routes() -> Router {
    let ceremonies = Router::new()
        .route(
            "/team/login/start",
            post(|| async {
                let (ceremony, options) = team()?.login_start()?;
                Ok::<_, Refusal>(Json(
                    serde_json::json!({ "ceremony": ceremony, "options": options }),
                ))
            }),
        )
        .route(
            "/team/login/finish",
            post(|Json(body): Json<LoginFinish>| async move {
                let cookie = team()?.login_finish(&body.ceremony, &body.credential)?;
                Ok::<_, Refusal>(signed_in(cookie))
            }),
        )
        .route(
            "/team/bootstrap/start",
            post(
                |tunneled: Option<Extension<crate::connect::Tunneled>>,
                 Json(body): Json<BootstrapStart>| async move {
                    // The token never works over a relay.
                    if tunneled.is_some() {
                        return Err(Refusal(
                            StatusCode::FORBIDDEN,
                            "Set up team mode on the server's own address.".into(),
                        ));
                    }
                    let (ceremony, options) = team()?.bootstrap_start(body)?;
                    Ok::<_, Refusal>(Json(
                        serde_json::json!({ "ceremony": ceremony, "options": options }),
                    ))
                },
            ),
        )
        .route(
            "/team/bootstrap/finish",
            post(
                |headers: HeaderMap, Json(body): Json<BootstrapFinish>| async move {
                    let label = crate::connect::passkeys::device_label(&headers);
                    let cookie =
                        team()?.bootstrap_finish(&body.ceremony, &body.credential, label)?;
                    Ok::<_, Refusal>(signed_in(cookie))
                },
            ),
        )
        .layer(DefaultBodyLimit::max(BODY_LIMIT));
    Router::new()
        .route(
            "/team/session",
            axum::routing::get(|headers: HeaderMap| async move {
                if get().and_then(|team| team.session(&headers)).is_some() {
                    StatusCode::NO_CONTENT
                } else {
                    StatusCode::UNAUTHORIZED
                }
            }),
        )
        .route(
            "/team/logout",
            post(|| async {
                (
                    StatusCode::NO_CONTENT,
                    [
                        (
                            header::SET_COOKIE,
                            session::clear_named_cookie(MEMBER_COOKIE),
                        ),
                        (header::CACHE_CONTROL, "no-store".to_owned()),
                    ],
                )
            }),
        )
        .route(
            "/api/team/me",
            axum::routing::get(|principal: Option<Extension<Principal>>| async move {
                let me = principal.and_then(|Extension(p)| team().ok()?.me(&p));
                match me {
                    Some(me) => Json(me).into_response(),
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }),
        )
        .merge(ceremonies)
}

/// `oodi team-seed`: adds members with passkeys an authenticator already
/// holds, before the server starts (browser tests' virtual authenticators).
#[derive(clap::Args, Clone, Debug)]
pub struct SeedArgs {
    /// The team URL the passkeys are bound to.
    #[arg(long)]
    url: String,
}

#[derive(Deserialize)]
struct SeedMember {
    id: Uuid,
    name: String,
    role: Role,
    /// base64url, as are the P-256 public key's coordinates.
    credential_id: String,
    x: String,
    y: String,
}

/// Reads members as JSON from stdin.
pub fn seed_cli(args: &SeedArgs, profile: Option<&str>) -> i32 {
    let run = || -> Result<(), String> {
        let origin = crate::config::parse_team_url(&args.url)?;
        let host = Url::parse(&origin)
            .map_err(|e| e.to_string())?
            .host_str()
            .unwrap_or_default()
            .to_owned();
        let state_file = crate::persistence::state_path(profile)?.ok_or("no state directory")?;
        let seeds: Vec<SeedMember> =
            serde_json::from_reader(std::io::stdin()).map_err(|e| e.to_string())?;
        let path = users::path(&state_file);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let mut store = Store::load(&path, &host)?;
        let decode = |text: &str| b64().decode(text).map_err(|e| e.to_string());
        let now = session::now();
        for seed in seeds {
            let credential_id = decode(&seed.credential_id)?;
            let passkey =
                users::passkey_from_p256(&credential_id, &decode(&seed.x)?, &decode(&seed.y)?)?;
            store.members.push(Member {
                id: seed.id,
                name: seed.name,
                email: None,
                role: seed.role,
                created: now,
                invited_by: None,
                last_sign_in: None,
                disabled: false,
                sign_in: vec![SignInMethod::Passkey(MemberPasskey {
                    id: seed.credential_id,
                    label: "Seeded".into(),
                    created: now,
                    last_used: None,
                    passkey,
                })],
            });
        }
        store.save(&path)
    };
    match run() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("oodi: {error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team(dir: &Path) -> Team {
        Team::new(
            "http://localhost:5173",
            &dir.join("state.json"),
            "t".repeat(32).as_str(),
        )
        .unwrap()
    }

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oodi-team-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn bootstrap_takes_the_token_and_a_name() {
        let dir = temp();
        let team = team(&dir);
        let start = |token: &str, name: &str, email: &str| {
            team.bootstrap_start(BootstrapStart {
                token: token.into(),
                name: name.into(),
                email: email.into(),
            })
        };
        assert_eq!(
            start("wrong", "Ada", "").err().unwrap().0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            start(&"t".repeat(32), " ", "").err().unwrap().0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            start(&"t".repeat(32), "Ada", "not an address")
                .err()
                .unwrap()
                .0,
            StatusCode::BAD_REQUEST
        );
        let (sealed, options) = start(&"t".repeat(32), "Ada", "ada@example.com").unwrap();
        let selection = &options["publicKey"]["authenticatorSelection"];
        assert_eq!(selection["residentKey"], "required");
        assert_eq!(selection["userVerification"], "required");
        assert_eq!(options["publicKey"]["rp"]["id"], "localhost");
        let enrollment: Enrollment = team.open(&sealed).unwrap();
        assert_eq!(enrollment.name, "Ada");
        assert_eq!(enrollment.email.as_deref(), Some("ada@example.com"));
        // Sealed for this process: another can't open it.
        let other = Team::new("http://localhost:5173", &dir.join("state.json"), "t").unwrap();
        assert!(other.open::<serde_json::Value>(&sealed).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sign_in_names_no_credential_and_is_rate_limited() {
        let dir = temp();
        let team = team(&dir);
        let (_, options) = team.login_start().unwrap();
        assert!(options.get("mediation").is_none());
        let allowed = &options["publicKey"]["allowCredentials"];
        assert!(allowed.is_null() || allowed.as_array().is_some_and(Vec::is_empty));
        assert_eq!(options["publicKey"]["userVerification"], "required");
        for _ in 1..STARTS_PER_MINUTE {
            team.admit().unwrap();
        }
        assert_eq!(
            team.login_start().err().unwrap().0,
            StatusCode::TOO_MANY_REQUESTS
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sessions_name_enabled_members_and_admins_administer() {
        let dir = temp();
        let team = team(&dir);
        let credential = b"credential";
        let ada = Uuid::new_v4();
        {
            let mut store = team.store.lock().unwrap();
            store.members.push(Member {
                id: ada,
                name: "Ada".into(),
                email: None,
                role: Role::Member,
                created: 0,
                invited_by: None,
                last_sign_in: None,
                disabled: false,
                sign_in: vec![SignInMethod::Passkey(MemberPasskey {
                    id: b64().encode(credential),
                    label: "Seeded".into(),
                    created: 0,
                    last_used: None,
                    passkey: users::passkey_from_p256(credential, &[1; 32], &[2; 32]).unwrap(),
                })],
            });
        }
        let mut headers = HeaderMap::new();
        let cookie = team
            .keys
            .sign(session::credential_digest(credential), session::now());
        headers.insert(
            header::COOKIE,
            format!("{MEMBER_COOKIE}={cookie}").parse().unwrap(),
        );
        assert_eq!(team.session(&headers), Some(ada));
        assert!(!team.is_admin(&Principal::Member(ada)));
        assert!(team.is_admin(&Principal::Admin));
        assert!(!team.is_admin(&Principal::Guest(None)));
        team.store.lock().unwrap().members[0].role = Role::Admin;
        assert!(team.is_admin(&Principal::Member(ada)));
        assert!(!team.needs_bootstrap());
        team.store.lock().unwrap().members[0].disabled = true;
        assert_eq!(team.session(&headers), None);
        assert!(!team.is_admin(&Principal::Member(ada)));
        // A connect session cookie under the same secret isn't a member's.
        let mut connect = HeaderMap::new();
        connect.insert(
            header::COOKIE,
            format!("{}={cookie}", session::SESSION_COOKIE)
                .parse()
                .unwrap(),
        );
        assert_eq!(team.session(&connect), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
