//! The users store: `state.users` beside the state file, owner-only JSON.
//! Members, their roles and sign-in methods, and pending invites.

use std::path::{Path, PathBuf};

use base64::Engine;
use serde::{Deserialize, Serialize};
use webauthn_rs::prelude::{Passkey, Uuid};

use crate::connect::session;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum Role {
    Admin,
    Member,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Member {
    pub id: Uuid,
    pub name: String,
    pub email: Option<String>,
    pub role: Role,
    /// Unix seconds.
    pub created: u64,
    /// The admin who invited them; `None` for the first admin.
    pub invited_by: Option<Uuid>,
    pub last_sign_in: Option<u64>,
    #[serde(default)]
    pub disabled: bool,
    /// A list, so SSO identities can join passkeys later.
    #[serde(default)]
    pub sign_in: Vec<SignInMethod>,
    /// Signed-in browsers; a session cookie names one, so signing out ends
    /// only that browser's.
    #[serde(default)]
    pub sessions: Vec<MemberSession>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct MemberSession {
    /// Random, base64url; what the cookie signs.
    pub id: String,
    /// The passkey it signed in with: removing that ends it.
    pub passkey: String,
    pub created: u64,
    pub expires: u64,
}

/// Sessions kept per member; the oldest go first.
const MAX_SESSIONS: usize = 32;

#[derive(Serialize, Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SignInMethod {
    Passkey(MemberPasskey),
}

#[derive(Serialize, Deserialize, Clone)]
pub struct MemberPasskey {
    /// The credential ID, base64url.
    pub id: String,
    pub label: String,
    pub created: u64,
    pub last_used: Option<u64>,
    pub passkey: Passkey,
}

/// A pending invite; created by admins (`oodi invite`, Settings → Members).
#[derive(Serialize, Deserialize, Clone)]
pub struct Invite {
    /// SHA-256 of the code, base64url: the code itself is only in the link.
    pub code_hash: String,
    pub role: Role,
    pub created: u64,
    pub expires: u64,
    pub created_by: Option<Uuid>,
}

#[derive(Serialize, Deserialize)]
pub struct Store {
    /// Passkeys are bound to this host (`[team] url`'s); another's are dropped.
    pub rp_id: String,
    #[serde(default)]
    pub members: Vec<Member>,
    #[serde(default)]
    pub invites: Vec<Invite>,
}

pub fn path(state_file: &Path) -> PathBuf {
    state_file.with_extension("users")
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
}

impl Member {
    pub fn passkeys(&self) -> impl Iterator<Item = &MemberPasskey> {
        self.sign_in.iter().map(|method| match method {
            SignInMethod::Passkey(passkey) => passkey,
        })
    }

    pub fn passkeys_mut(&mut self) -> impl Iterator<Item = &mut MemberPasskey> {
        self.sign_in.iter_mut().map(|method| match method {
            SignInMethod::Passkey(passkey) => passkey,
        })
    }
}

impl Store {
    pub fn empty(rp_id: &str) -> Self {
        Self {
            rp_id: rp_id.to_owned(),
            members: Vec::new(),
            invites: Vec::new(),
        }
    }

    /// Loads the store; passkeys bound to another host are dropped, so their
    /// members enroll again.
    pub fn load(path: &Path, rp_id: &str) -> Result<Self, String> {
        let mut store = match crate::discovery::read_private_file(path, 16 * 1024 * 1024) {
            Ok(text) => serde_json::from_str::<Store>(&text)
                .map_err(|e| format!("{}: {e}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::empty(rp_id))
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        if store.rp_id != rp_id {
            tracing::warn!(
                "team: passkeys were enrolled for {}, not {rp_id}; members enroll again",
                store.rp_id
            );
            store.rp_id = rp_id.to_owned();
            for member in &mut store.members {
                member
                    .sign_in
                    .retain(|method| !matches!(method, SignInMethod::Passkey(_)));
            }
        }
        Ok(store)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::connect::write_private(path, &json)
    }

    pub fn member(&self, id: Uuid) -> Option<&Member> {
        self.members.iter().find(|m| m.id == id)
    }

    pub fn member_mut(&mut self, id: Uuid) -> Option<&mut Member> {
        self.members.iter_mut().find(|m| m.id == id)
    }

    /// The enabled member whose live session `id` is, while its passkey
    /// stays enrolled.
    pub fn signed_in(&self, id: &[u8; 16], now: u64) -> Option<&Member> {
        let id = b64().encode(id);
        self.members.iter().find(|m| {
            !m.disabled
                && m.sessions.iter().any(|s| {
                    s.id == id && s.expires > now && m.passkeys().any(|p| p.id == s.passkey)
                })
        })
    }

    /// Records a new session for `member`, signed in with `passkey`; its ID
    /// goes in the cookie.
    pub fn start_session(&mut self, member: Uuid, passkey: &str, now: u64) -> Option<[u8; 16]> {
        let member = self.member_mut(member)?;
        let mut id = [0u8; 16];
        aws_lc_rs::rand::fill(&mut id).ok()?;
        member.sessions.retain(|s| s.expires > now);
        if member.sessions.len() >= MAX_SESSIONS {
            member.sessions.remove(0);
        }
        member.sessions.push(MemberSession {
            id: b64().encode(id),
            passkey: passkey.to_owned(),
            created: now,
            expires: now + session::SESSION_LIFETIME.as_secs(),
        });
        Some(id)
    }

    /// Ends session `id`, returning it and its member to put back if the
    /// store can't be saved.
    pub fn end_session(&mut self, id: &[u8; 16]) -> Option<(Uuid, MemberSession)> {
        let id = b64().encode(id);
        self.members.iter_mut().find_map(|m| {
            let index = m.sessions.iter().position(|s| s.id == id)?;
            Some((m.id, m.sessions.remove(index)))
        })
    }

    /// Drops session `id`, or puts one `end_session` took back.
    pub fn restore_session(&mut self, member: Uuid, session: MemberSession) {
        if let Some(member) = self.member_mut(member) {
            member.sessions.push(session);
        }
    }

    /// Forgets a session `start_session` just recorded.
    pub fn forget_session(&mut self, id: &[u8; 16]) {
        self.end_session(id);
    }

    /// Whether a credential ID is enrolled for anyone.
    pub fn enrolled(&self, credential_id: &str) -> bool {
        self.members
            .iter()
            .any(|m| m.passkeys().any(|p| p.id == credential_id))
    }

    /// Until an enabled admin can sign in, the access token sets one up.
    pub fn needs_bootstrap(&self) -> bool {
        !self
            .members
            .iter()
            .any(|m| m.role == Role::Admin && !m.disabled && m.passkeys().next().is_some())
    }
}

/// A passkey for a credential an authenticator already holds (tests seed
/// members this way: `oodi team-seed`).
pub fn passkey_from_p256(credential_id: &[u8], x: &[u8], y: &[u8]) -> Result<Passkey, String> {
    let json = serde_json::json!({
        "cred": {
            "cred_id": b64().encode(credential_id),
            "cred": {
                "type_": "ES256",
                "key": { "EC_EC2": { "curve": "SECP256R1", "x": b64().encode(x), "y": b64().encode(y) } },
            },
            "counter": 0,
            "transports": null,
            "user_verified": true,
            "backup_eligible": false,
            "backup_state": false,
            "registration_policy": "required",
            "extensions": {},
            "attestation": { "data": "None", "metadata": "None" },
            "attestation_format": "none",
        }
    });
    serde_json::from_value(json).map_err(|e| format!("passkey: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(role: Role, passkey: bool) -> Member {
        Member {
            id: Uuid::new_v4(),
            name: "Ada".into(),
            email: None,
            role,
            created: 0,
            invited_by: None,
            last_sign_in: None,
            disabled: false,
            sign_in: if passkey {
                vec![SignInMethod::Passkey(MemberPasskey {
                    id: b64().encode(b"credential"),
                    label: "Chrome".into(),
                    created: 0,
                    last_used: None,
                    passkey: passkey_from_p256(b"credential", &[1; 32], &[2; 32]).unwrap(),
                })]
            } else {
                Vec::new()
            },
            sessions: Vec::new(),
        }
    }

    #[test]
    fn bootstrap_lasts_until_an_admin_can_sign_in() {
        let mut store = Store::empty("oodi.example.com");
        assert!(store.needs_bootstrap());
        store.members.push(member(Role::Member, true));
        store.members.push(member(Role::Admin, false));
        assert!(store.needs_bootstrap());
        let mut admin = member(Role::Admin, true);
        admin.disabled = true;
        store.members.push(admin);
        assert!(store.needs_bootstrap());
        store.members.last_mut().unwrap().disabled = false;
        assert!(!store.needs_bootstrap());
    }

    #[test]
    fn signing_out_ends_one_session() {
        let mut store = Store::empty("oodi.example.com");
        let ada = member(Role::Member, true);
        let id = ada.id;
        store.members.push(ada);
        let passkey = b64().encode(b"credential");
        let laptop = store.start_session(id, &passkey, 1_000).unwrap();
        let phone = store.start_session(id, &passkey, 1_000).unwrap();
        assert!(store.end_session(&laptop).is_some());
        assert!(store.end_session(&laptop).is_none());
        assert!(store.signed_in(&laptop, 1_000).is_none());
        assert!(store.signed_in(&phone, 1_000).is_some());
        // Expired, or its passkey removed.
        let lifetime = session::SESSION_LIFETIME.as_secs();
        assert!(store.signed_in(&phone, 1_000 + lifetime).is_none());
        store.members[0].sign_in.clear();
        assert!(store.signed_in(&phone, 1_000).is_none());
        // Bounded, oldest first.
        let mut store = Store::empty("oodi.example.com");
        store.members.push(member(Role::Member, true));
        let id = store.members[0].id;
        let first = store.start_session(id, &passkey, 1_000).unwrap();
        for _ in 0..MAX_SESSIONS {
            store.start_session(id, &passkey, 1_000).unwrap();
        }
        assert_eq!(store.members[0].sessions.len(), MAX_SESSIONS);
        assert!(store.signed_in(&first, 1_000).is_none());
    }

    #[test]
    fn stores_round_trip_and_drop_passkeys_of_another_host() {
        let dir = std::env::temp_dir().join(format!("oodi-users-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = path(&dir.join("state.json"));
        let mut store = Store::empty("oodi.example.com");
        let admin = member(Role::Admin, true);
        let id = admin.id;
        store.members.push(admin);
        let session = store
            .start_session(id, &b64().encode(b"credential"), 1_000)
            .unwrap();
        store.save(&file).unwrap();
        let loaded = Store::load(&file, "oodi.example.com").unwrap();
        assert!(loaded.signed_in(&session, 1_000).is_some());
        assert!(loaded.enrolled(&b64().encode(b"credential")));
        let moved = Store::load(&file, "team.example.com").unwrap();
        assert_eq!(moved.members.len(), 1);
        assert!(moved.signed_in(&session, 1_000).is_none());
        assert!(moved.needs_bootstrap());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
