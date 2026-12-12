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
}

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

    /// Whether a session naming `digest` belongs to one of this member's passkeys.
    pub fn holds(&self, digest: &[u8; 16]) -> bool {
        self.passkeys().any(|p| {
            b64()
                .decode(&p.id)
                .is_ok_and(|id| &session::credential_digest(&id) == digest)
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

    /// The enabled member a session's credential digest belongs to.
    pub fn signed_in(&self, digest: &[u8; 16]) -> Option<&Member> {
        self.members.iter().find(|m| !m.disabled && m.holds(digest))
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
    fn stores_round_trip_and_drop_passkeys_of_another_host() {
        let dir = std::env::temp_dir().join(format!("oodi-users-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = path(&dir.join("state.json"));
        let mut store = Store::empty("oodi.example.com");
        store.members.push(member(Role::Admin, true));
        store.save(&file).unwrap();
        let digest = session::credential_digest(b"credential");
        let loaded = Store::load(&file, "oodi.example.com").unwrap();
        assert!(loaded.signed_in(&digest).is_some());
        assert!(loaded.enrolled(&b64().encode(b"credential")));
        let moved = Store::load(&file, "team.example.com").unwrap();
        assert_eq!(moved.members.len(), 1);
        assert!(moved.signed_in(&digest).is_none());
        assert!(moved.needs_bootstrap());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
