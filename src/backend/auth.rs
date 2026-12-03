use chrono::{Duration, Utc};
use rusqlite::{params, OptionalExtension};

use crate::{
    models::{AdminRole, AuthSession, AuthUser, TeamInvite},
    state::AppCore,
};

/// Accounts created before Argon2 use `sha256$<salt>$<hex>`.
const LEGACY_PREFIX: &str = "sha256$";
const ARGON2_PREFIX: &str = "$argon2";
pub const MIN_PASSWORD_LEN: usize = 8;

/// Argon2id hash in PHC string format.
pub fn hash_password(password: &str) -> String {
    use argon2::password_hash::{rand_core::OsRng, PasswordHasher, SaltString};
    let salt = SaltString::generate(&mut OsRng);
    argon2::Argon2::default()
        .hash_password(password.trim().as_bytes(), &salt)
        .expect("Argon2 default parameters are valid")
        .to_string()
}

/// Verify against an Argon2 hash, or a legacy SHA-256 hash (upgraded on the
/// next login). Plain-text values are never accepted.
pub fn verify_password(password: &str, stored: &str) -> bool {
    use argon2::password_hash::{PasswordHash, PasswordVerifier};
    use sha2::{Digest, Sha256};
    if let Some(rest) = stored.strip_prefix(LEGACY_PREFIX) {
        let Some((salt, hex)) = rest.split_once('$') else { return false };
        let digest = Sha256::digest(format!("{salt}:{}", password.trim()).as_bytes());
        return format!("{digest:x}") == hex;
    }
    PasswordHash::new(stored).is_ok_and(|hash| {
        argon2::Argon2::default()
            .verify_password(password.trim().as_bytes(), &hash)
            .is_ok()
    })
}

/// Hash any password an older version stored as plain text, so those accounts
/// keep working although plain text is no longer accepted at login.
pub fn hash_plaintext_passwords(conn: &rusqlite::Connection) -> rusqlite::Result<usize> {
    let rows = conn
        .prepare("SELECT id, password_hash FROM users")?
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut upgraded = 0;
    for (id, stored) in rows {
        if stored.starts_with(LEGACY_PREFIX) || stored.starts_with(ARGON2_PREFIX) {
            continue;
        }
        conn.execute(
            "UPDATE users SET password_hash = ?1 WHERE id = ?2",
            params![hash_password(&stored), id],
        )?;
        upgraded += 1;
    }
    Ok(upgraded)
}

/// True on a fresh install: no account exists yet.
pub fn needs_first_admin(conn: &rusqlite::Connection) -> rusqlite::Result<bool> {
    conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM users)", [], |row| row.get(0))
}

/// Create the first administrator. Does nothing once any account exists.
pub fn create_first_admin(
    core: &AppCore,
    name: String,
    email: String,
    password: String,
) -> Result<AuthSession, String> {
    let name = name.trim().to_string();
    let email = email.trim().to_lowercase();
    if name.is_empty() || !email.contains('@') {
        return Err("Enter your name and a valid email.".to_string());
    }
    if password.trim().chars().count() < MIN_PASSWORD_LEN {
        return Err(format!("Use a password of at least {MIN_PASSWORD_LEN} characters."));
    }
    let conn = core.pool.get().map_err(|e| e.to_string())?;
    // One statement, so two callers cannot both create a "first" admin.
    let inserted = conn
        .execute(
            "INSERT INTO users (id, name, email, password_hash, role, is_developer, created_at, updated_at)
             SELECT ?1, ?2, ?3, ?4, ?5, 1, ?6, ?6 WHERE NOT EXISTS (SELECT 1 FROM users)",
            params![
                uuid::Uuid::new_v4().to_string(),
                name,
                email,
                hash_password(&password),
                AdminRole::SuperAdmin.as_str(),
                Utc::now().to_rfc3339(),
            ],
        )
        .map_err(|e| e.to_string())?;
    drop(conn);
    if inserted == 0 {
        return Err("An account already exists. Sign in instead.".to_string());
    }
    login_user(core, email, password)
}

pub fn parse_date(value: String) -> chrono::DateTime<Utc> {
    chrono::DateTime::parse_from_rfc3339(&value)
        .map(|date| date.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

fn row_to_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuthUser> {
    let role: String = row.get(3)?;
    Ok(AuthUser {
        id: row.get(0)?,
        name: row.get(1)?,
        email: row.get(2)?,
        role: AdminRole::from_str(&role),
        is_developer: row.get(4)?,
        created_at: parse_date(row.get(5)?),
    })
}

fn query_user_by_token(core: &AppCore, token: &str) -> anyhow::Result<Option<AuthUser>> {
    let now = Utc::now().to_rfc3339();
    let conn = core.pool.get()?;
    conn.query_row(
        "SELECT users.id, users.name, users.email, users.role, users.is_developer, users.created_at
         FROM sessions
         JOIN users ON users.id = sessions.user_id
         WHERE sessions.token = ?1 AND sessions.expires_at > ?2",
        params![token, now],
        row_to_user,
    )
    .optional()
    .map_err(Into::into)
}

fn user_by_token_string(core: &AppCore, token: &str) -> Result<Option<AuthUser>, String> {
    query_user_by_token(core, token).map_err(|error| error.to_string())
}

fn ensure_super_admin(core: &AppCore, token: &str) -> anyhow::Result<AuthUser> {
    let user = query_user_by_token(core, token)?
        .ok_or_else(|| anyhow::anyhow!("Please log in again."))?;
    if !user.is_developer {
        anyhow::bail!("Only dev users can manage team access.");
    }
    Ok(user)
}

pub fn login_user(core: &AppCore, email: String, password: String) -> Result<AuthSession, String> {
    login(&core.pool, &email, &password, Duration::days(7))
}

/// Checks the password and opens a session that lasts `lifetime`.
pub fn login(
    pool: &crate::db::DbPool,
    email: &str,
    password: &str,
    lifetime: Duration,
) -> Result<AuthSession, String> {
    let normalized_email = email.trim().to_lowercase();
    let conn = pool.get().map_err(|e| e.to_string())?;

    let user_row: Option<(String, String, String, String, bool, String)> = conn
        .query_row(
            "SELECT id, name, email, role, is_developer, password_hash FROM users WHERE lower(email) = ?1",
            params![normalized_email],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;

    if let Some((user_id, name, user_email, role_str, is_developer, stored_password)) = user_row {
        if !verify_password(password, &stored_password) {
            return Err("Invalid email or password.".to_string());
        }
        if !stored_password.starts_with(ARGON2_PREFIX) {
            let _ = conn.execute(
                "UPDATE users SET password_hash = ?1 WHERE id = ?2",
                params![hash_password(password), user_id],
            );
        }

        let token = uuid::Uuid::new_v4().to_string();
        let created_at = Utc::now();
        let expires_at = created_at + lifetime;
        conn.execute(
            "INSERT INTO sessions (id, user_id, token, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                uuid::Uuid::new_v4().to_string(),
                user_id,
                token,
                created_at.to_rfc3339(),
                expires_at.to_rfc3339(),
            ],
        )
        .map_err(|e| e.to_string())?;

        return Ok(AuthSession {
            token,
            expires_at,
            user: AuthUser {
                id: user_id,
                name,
                email: user_email,
                role: AdminRole::from_str(&role_str),
                is_developer,
                created_at: parse_date(created_at.to_rfc3339()),
            },
        });
    }

    Err("Invalid email or password.".to_string())
}

pub fn logout_user(core: &AppCore, token: String) -> Result<(), String> {
    let conn = core.pool.get().map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM sessions WHERE token = ?1", params![token])
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn get_current_user(core: &AppCore, token: &str) -> Result<Option<AuthUser>, String> {
    user_by_token_string(core, token)
}

pub fn get_team_members(core: &AppCore, token: &str) -> Result<Vec<AuthUser>, String> {
    let conn = core.pool.get().map_err(|e| e.to_string())?;
    ensure_super_admin(core, token).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT id, name, email, role, is_developer, created_at FROM users ORDER BY created_at DESC")
        .map_err(|e| e.to_string())?;
    let rows = stmt.query_map([], row_to_user).map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())
}

pub fn create_team_invite(
    core: &AppCore,
    token: &str,
    email: String,
    role: String,
    is_developer: bool,
) -> Result<TeamInvite, String> {
    let conn = core.pool.get().map_err(|e| e.to_string())?;
    let creator = ensure_super_admin(core, token).map_err(|e| e.to_string())?;
    let now = Utc::now();
    let invite = TeamInvite {
        id: uuid::Uuid::new_v4().to_string(),
        email: email.trim().to_lowercase(),
        role: AdminRole::from_str(&role),
        is_developer,
        code: uuid::Uuid::new_v4().simple().to_string()[..8].to_uppercase(),
        status: "pending".to_string(),
        created_at: now,
        expires_at: now + Duration::days(14),
    };
    conn.execute(
        "INSERT INTO team_invites (id, email, role, is_developer, code, status, created_by, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            invite.id,
            invite.email,
            invite.role.as_str(),
            invite.is_developer,
            invite.code,
            invite.status,
            creator.id,
            invite.created_at.to_rfc3339(),
            invite.expires_at.to_rfc3339(),
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(invite)
}

pub fn get_team_invites(core: &AppCore, token: &str) -> Result<Vec<TeamInvite>, String> {
    let conn = core.pool.get().map_err(|e| e.to_string())?;
    ensure_super_admin(core, token).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(
            "SELECT id, email, role, is_developer, code, status, created_at, expires_at
             FROM team_invites ORDER BY created_at DESC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            let role: String = row.get(2)?;
            Ok(TeamInvite {
                id: row.get(0)?,
                email: row.get(1)?,
                role: AdminRole::from_str(&role),
                is_developer: row.get(3)?,
                code: row.get(4)?,
                status: row.get(5)?,
                created_at: parse_date(row.get(6)?),
                expires_at: parse_date(row.get(7)?),
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())
}

pub fn accept_team_invite(
    core: &AppCore,
    code: String,
    name: String,
    password: String,
) -> Result<AuthSession, String> {
    let mut conn = core.pool.get().map_err(|e| e.to_string())?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let now = Utc::now();
    let invite = tx
        .query_row(
            "SELECT id, email, role, is_developer, code, status, created_at, expires_at
             FROM team_invites WHERE code = ?1",
            params![code.trim().to_uppercase()],
            |row| {
                let role: String = row.get(2)?;
                Ok(TeamInvite {
                    id: row.get(0)?,
                    email: row.get(1)?,
                    role: AdminRole::from_str(&role),
                    is_developer: row.get(3)?,
                    code: row.get(4)?,
                    status: row.get(5)?,
                    created_at: parse_date(row.get(6)?),
                    expires_at: parse_date(row.get(7)?),
                })
            },
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Invite code not found.".to_string())?;
    if invite.status != "pending" || invite.expires_at < now {
        return Err("Invite code is no longer valid.".to_string());
    }

    let user_id = uuid::Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO users (id, name, email, password_hash, role, is_developer, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
        params![
            user_id,
            name.trim(),
            invite.email,
            hash_password(&password),
            invite.role.as_str(),
            invite.is_developer,
            now.to_rfc3339(),
        ],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "UPDATE team_invites SET status = 'accepted', accepted_at = ?1 WHERE id = ?2",
        params![now.to_rfc3339(), invite.id],
    )
    .map_err(|e| e.to_string())?;
    let token = uuid::Uuid::new_v4().to_string();
    let expires_at = now + Duration::days(7);
    tx.execute(
        "INSERT INTO sessions (id, user_id, token, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            uuid::Uuid::new_v4().to_string(),
            user_id,
            token,
            now.to_rfc3339(),
            expires_at.to_rfc3339(),
        ],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;

    let user = user_by_token_string(core, &token)?
        .ok_or_else(|| "Session failed.".to_string())?;
    Ok(AuthSession { token, expires_at, user })
}


pub fn delete_team_invite(core: &AppCore, token: &str, invite_id: String) -> Result<(), String> {
    let conn = core.pool.get().map_err(|e| e.to_string())?;
    ensure_super_admin(core, token).map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM team_invites WHERE id = ?1", params![invite_id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn delete_team_member(core: &AppCore, token: &str, user_id: String) -> Result<(), String> {
    let conn = core.pool.get().map_err(|e| e.to_string())?;
    ensure_super_admin(core, token).map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id])
        .map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM users WHERE id = ?1", params![user_id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn update_team_member(
    core: &AppCore,
    token: &str,
    user_id: String,
    role: String,
    is_developer: bool,
) -> Result<AuthUser, String> {
    let conn = core.pool.get().map_err(|e| e.to_string())?;
    ensure_super_admin(core, token).map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE users SET role = ?1, is_developer = ?2, updated_at = ?3 WHERE id = ?4",
        params![role, is_developer, now, user_id],
    )
    .map_err(|e| e.to_string())?;
    conn.query_row(
        "SELECT id, name, email, role, is_developer, created_at FROM users WHERE id = ?1",
        params![user_id],
        row_to_user,
    )
    .map_err(|e| e.to_string())
}

pub fn reset_team_member_password(
    core: &AppCore,
    token: &str,
    user_id: String,
    new_password: String,
) -> Result<(), String> {
    let conn = core.pool.get().map_err(|e| e.to_string())?;
    ensure_super_admin(core, token).map_err(|e| e.to_string())?;
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE users SET password_hash = ?1, updated_at = ?2 WHERE id = ?3",
        params![hash_password(&new_password), now, user_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_argon2_and_legacy_hashes_but_never_plain_text() {
        use sha2::{Digest, Sha256};
        let hash = hash_password("correct horse");
        assert!(hash.starts_with("$argon2id$"));
        assert_ne!(hash, hash_password("correct horse"), "salted");
        assert!(verify_password("correct horse", &hash));
        assert!(!verify_password("wrong", &hash));

        let legacy = format!("sha256$salt${:x}", Sha256::digest(b"salt:old-pass"));
        assert!(verify_password("old-pass", &legacy));
        assert!(!verify_password("wrong", &legacy));

        assert!(!verify_password("plain", "plain"));
    }

    #[test]
    fn first_run_creates_one_admin_and_hashes_old_plain_text() {
        let dir = std::env::temp_dir().join(format!("clarix-users-{}", uuid::Uuid::new_v4()));
        let pool = crate::db::init_db(&dir.to_string_lossy()).unwrap();
        let conn = pool.get().unwrap();
        // A developer shell may have ADMIN_USER set, which seeds an account.
        conn.execute("DELETE FROM users", []).unwrap();
        assert!(needs_first_admin(&conn).unwrap());
        conn.execute(
            "INSERT INTO users (id, name, email, password_hash, role, is_developer, created_at, updated_at)
             VALUES ('u1', 'Old', 'old@example.test', 'plain-pass', 'Manager', 0, '', '')",
            [],
        )
        .unwrap();
        assert!(!needs_first_admin(&conn).unwrap());
        assert_eq!(hash_plaintext_passwords(&conn).unwrap(), 1);
        assert_eq!(hash_plaintext_passwords(&conn).unwrap(), 0);
        let stored: String = conn
            .query_row("SELECT password_hash FROM users WHERE id = 'u1'", [], |r| r.get(0))
            .unwrap();
        assert!(verify_password("plain-pass", &stored));
        drop(conn);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn first_admin_can_be_created_only_once_and_can_sign_in() {
        let dir = std::env::temp_dir().join(format!("clarix-first-{}", uuid::Uuid::new_v4()));
        let pool = crate::db::init_db(&dir.to_string_lossy()).unwrap();
        pool.get().unwrap().execute("DELETE FROM users", []).unwrap();
        let runtime = std::sync::Arc::new(tokio::runtime::Runtime::new().unwrap());
        let core = AppCore::new(pool, dir.clone(), runtime);
        let create = |email: &str, password: &str| {
            create_first_admin(&core, "Asha".into(), email.into(), password.into())
        };

        assert!(create("asha@example.test", "short").is_err());
        assert!(create("not-an-email", "long-enough-1").is_err());
        let session = create(" Asha@Example.test ", "long-enough-1").unwrap();
        assert!(session.user.is_developer);
        assert_eq!(session.user.email, "asha@example.test");
        assert!(create("second@example.test", "long-enough-2").is_err());
        assert!(login_user(&core, "asha@example.test".into(), "long-enough-1".into()).is_ok());
        assert!(login_user(&core, "asha@example.test".into(), "wrong".into()).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
