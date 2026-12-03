use anyhow::Result;
use r2d2::Pool;
use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{params, OptionalExtension};
use std::path::Path;
use crate::auth_config::{configured_admin_user, AdminUserConfig};
use crate::models::{DeviceIdentity, DeviceRole, NETWORK_PROTOCOL_VERSION};

pub type DbPool = Pool<SqliteConnectionManager>;

/// Initialize the SQLite database with connection pooling and schema.
pub fn init_db(app_data_dir: &str) -> Result<DbPool> {
    // Ensure the app data directory exists
    std::fs::create_dir_all(app_data_dir)?;

    let mut db_path = Path::new(app_data_dir).join("clarix.db");
    if !db_path.exists() {
        let old_path = Path::new(app_data_dir).join("signalos.db");
        if old_path.exists() {
            if let Err(e) = std::fs::rename(&old_path, &db_path) {
                tracing::warn!("Failed to rename old database from {} to {}: {}", old_path.display(), db_path.display(), e);
                db_path = old_path;
            } else {
                tracing::info!("Successfully migrated database from signalos.db to clarix.db");
            }
        }
    }
    tracing::info!("Initializing SQLite database at: {}", db_path.display());
    let existed = db_path.exists();

    let manager = SqliteConnectionManager::file(db_path);
    let pool = r2d2::Pool::builder()
        .max_size(8)
        .build(manager)?;

    // Enable WAL mode and busy timeout
    let conn = pool.get()?;
    conn.pragma_update(None, "journal_mode", &"WAL")?;
    conn.pragma_update(None, "busy_timeout", &5000)?;

    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if existed && version < SCHEMA_VERSION {
        // Nothing is changed unless this copy succeeds.
        let copy = crate::backend::backup::before_upgrade(&conn, Path::new(app_data_dir))
            .map_err(|error| anyhow::anyhow!("Could not back up before upgrading: {error}"))?;
        tracing::info!("Database copied to {} before upgrading", copy.display());
    }

    // Run schema migrations
    conn.execute_batch(SCHEMA)?;
    seed_admin_user(&conn)?;
    let upgraded = crate::backend::auth::hash_plaintext_passwords(&conn)?;
    if upgraded > 0 {
        tracing::info!("Hashed {upgraded} plain-text password(s)");
    }

    // Run dynamic migrations (in SQLite, we gracefully ignore column addition errors if they already exist)
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN operating_hours TEXT DEFAULT '{}'", []);
    let _ = conn.execute("ALTER TABLE active_trucks ADD COLUMN loading_duration INTEGER", []);
    let _ = conn.execute("ALTER TABLE dispatched_trucks ADD COLUMN loading_duration INTEGER", []);
    
    // Backfill loading_duration for historical records
    let _ = conn.execute(
        "UPDATE dispatched_trucks
         SET loading_duration = CAST((julianday(out_at) - julianday(loading_at)) * 86400 AS INTEGER)
         WHERE loading_duration IS NULL AND loading_at IS NOT NULL AND out_at IS NOT NULL",
        [],
    );
    let _ = conn.execute(
        "UPDATE active_trucks
         SET loading_duration = CAST((julianday(out_at) - julianday(loading_at)) * 86400 AS INTEGER)
         WHERE loading_duration IS NULL AND loading_at IS NOT NULL AND out_at IS NOT NULL",
        [],
    );
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN playlist_id TEXT", []);
    let _ = conn.execute("ALTER TABLE playlist_items ADD COLUMN display_schedule TEXT DEFAULT '{}'", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN device_id TEXT", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN endpoint TEXT", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN pairing_status TEXT NOT NULL DEFAULT 'unpaired'", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN last_seen TEXT", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN last_sync_revision INTEGER NOT NULL DEFAULT 0", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN force_sync BOOLEAN NOT NULL DEFAULT 0", []);
    let _ = conn.execute("ALTER TABLE device_settings ADD COLUMN content_library_path TEXT", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN is_fullscreen BOOLEAN NOT NULL DEFAULT 0", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN purpose TEXT NOT NULL DEFAULT 'playlist'", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN gate TEXT", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN production_dashboard_id TEXT", []);
    let _ = conn.execute("ALTER TABLE screens ADD COLUMN default_content_id TEXT", []);
    let _ = conn.execute("ALTER TABLE content_items ADD COLUMN metadata_json TEXT NOT NULL DEFAULT '{}'", []);
    let _ = conn.execute("ALTER TABLE production_datasets ADD COLUMN selected_table_id TEXT", []);
    let _ = conn.execute(
        "UPDATE screens SET endpoint = ip_address, pairing_status = 'repair_required'
         WHERE ip_address IS NOT NULL AND endpoint IS NULL AND device_id IS NULL",
        [],
    );

    let device_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM device_settings WHERE singleton = 1",
        [],
        |row| row.get(0),
    )?;
    if device_count == 0 {
        let device_id = uuid::Uuid::new_v4().to_string();
        let hostname = gethostname::gethostname().to_string_lossy().to_string();
        conn.execute(
            "INSERT INTO device_settings
             (singleton, device_id, display_name, role, service_port, protocol_version, current_revision)
             VALUES (1, ?1, ?2, 'Controller', 7420, ?3, 1)",
            rusqlite::params![device_id, hostname, NETWORK_PROTOCOL_VERSION],
        )?;
    }

    // Reset stale ports left by old port-scanning fallback logic.
    // The canonical default is 7420; runtime overrides use CLARIX_PORT or SIGNALOS_PORT env var.
    let _ = conn.execute(
        "UPDATE device_settings SET service_port = 7420 WHERE singleton = 1 AND service_port != 7420",
        [],
    );
    seed_default_marquee(&conn)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;

    tracing::info!("SQLite Database initialized successfully with WAL mode");
    Ok(pool)
}

/// Raise this with every change to the tables, so that existing installs are
/// copied before they are changed.
const SCHEMA_VERSION: i64 = 1;

/// Small device-local settings.
pub fn setting(pool: &DbPool, key: &str) -> Option<String> {
    pool.get().ok().and_then(|conn| {
        conn.query_row(
            "SELECT value FROM app_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .ok()
    })
}

pub fn set_setting(pool: &DbPool, key: &str, value: &str) -> Result<(), String> {
    let conn = pool.get().map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR REPLACE INTO app_settings (key, value) VALUES (?1, ?2)",
        params![key, value],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

const SCHEMA: &str = r#"
    CREATE TABLE IF NOT EXISTS screens (
        id           TEXT PRIMARY KEY,
        name         TEXT NOT NULL,
        location     TEXT NOT NULL DEFAULT '',
        ip_address   TEXT,
        mac_address  TEXT,
        resolution_w INTEGER DEFAULT 1920,
        resolution_h INTEGER DEFAULT 1080,
        brightness   INTEGER DEFAULT 80,
        power_on     BOOLEAN DEFAULT TRUE,
        orientation  TEXT DEFAULT 'Landscape',
        group_id     TEXT,
        operating_hours TEXT DEFAULT '{}',
        playlist_id  TEXT,
        force_sync   BOOLEAN NOT NULL DEFAULT 0,
        is_fullscreen BOOLEAN NOT NULL DEFAULT 0,
        purpose      TEXT NOT NULL DEFAULT 'playlist',
        gate         TEXT,
        production_dashboard_id TEXT,
        default_content_id TEXT,
        created_at   TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS dispatched_trucks (
        id                  TEXT PRIMARY KEY,
        registration_number TEXT NOT NULL,
        gate_no             TEXT,
        waiting_at          TEXT,
        loading_at          TEXT,
        in_at               TEXT,
        out_at              TEXT,
        created_at          TEXT NOT NULL,
        loading_duration    INTEGER
    );

    CREATE TABLE IF NOT EXISTS active_trucks (
        id                  TEXT PRIMARY KEY,
        registration_number TEXT NOT NULL,
        gate_no             TEXT,
        waiting_at          TEXT,
        loading_at          TEXT,
        in_at               TEXT,
        out_at              TEXT,
        created_at          TEXT NOT NULL,
        order_index         INTEGER NOT NULL DEFAULT 0,
        loading_duration    INTEGER
    );

    CREATE TABLE IF NOT EXISTS truck_events (
        id                  INTEGER PRIMARY KEY AUTOINCREMENT,
        truck_id            TEXT NOT NULL,
        registration_number TEXT NOT NULL,
        gate_no             TEXT,
        action              TEXT NOT NULL,
        actor               TEXT NOT NULL,
        at                  TEXT NOT NULL
    );

    -- Kept apart from active_trucks so personal data never reaches TV players.
    CREATE TABLE IF NOT EXISTS truck_details (
        truck_id     TEXT PRIMARY KEY,
        driver_phone TEXT NOT NULL DEFAULT '',
        transporter  TEXT NOT NULL DEFAULT '',
        purpose      TEXT NOT NULL DEFAULT ''
    );

    CREATE TABLE IF NOT EXISTS app_settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS content_items (
        id            TEXT PRIMARY KEY,
        name          TEXT NOT NULL,
        content_type  TEXT NOT NULL,
        file_path     TEXT,
        url           TEXT,
        duration_secs INTEGER NOT NULL DEFAULT 30,
        tags          TEXT DEFAULT '[]',
        metadata_json TEXT NOT NULL DEFAULT '{}',
        created_at    TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS playlists (
        id            TEXT PRIMARY KEY,
        name          TEXT NOT NULL,
        loop_enabled  BOOLEAN DEFAULT TRUE,
        transition    TEXT DEFAULT 'Fade',
        created_at    TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS playlist_items (
        id                TEXT PRIMARY KEY,
        playlist_id       TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
        content_id        TEXT NOT NULL REFERENCES content_items(id),
        order_index       INTEGER NOT NULL,
        override_duration INTEGER,
        display_schedule  TEXT DEFAULT '{}',
        UNIQUE(playlist_id, order_index)
    );

    CREATE TABLE IF NOT EXISTS schedule_slots (
        id            TEXT PRIMARY KEY,
        name          TEXT NOT NULL,
        screen_ids    TEXT NOT NULL DEFAULT '[]',
        playlist_id   TEXT NOT NULL REFERENCES playlists(id),
        start_time    TEXT NOT NULL,
        duration_mins INTEGER NOT NULL,
        days_of_week  TEXT NOT NULL DEFAULT '["Mon","Tue","Wed","Thu","Fri"]',
        priority      INTEGER DEFAULT 1,
        is_active     BOOLEAN DEFAULT TRUE,
        created_at    TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS analytics_events (
        id          TEXT PRIMARY KEY,
        screen_id   TEXT NOT NULL,
        content_id  TEXT NOT NULL,
        event_type  TEXT NOT NULL,
        timestamp   TEXT NOT NULL,
        dwell_secs  REAL
    );

    CREATE TABLE IF NOT EXISTS device_settings (
        singleton          INTEGER PRIMARY KEY CHECK (singleton = 1),
        device_id          TEXT NOT NULL,
        display_name       TEXT NOT NULL,
        role               TEXT NOT NULL DEFAULT 'Controller',
        controller_url     TEXT,
        controller_id      TEXT,
        auth_token         TEXT,
        screen_id          TEXT,
        pending_pairing_id TEXT,
        selected_interface TEXT,
        service_port       INTEGER NOT NULL DEFAULT 7420,
        protocol_version   TEXT NOT NULL DEFAULT '1',
        current_revision   INTEGER NOT NULL DEFAULT 1,
        last_successful_sync TEXT
    );

    CREATE TABLE IF NOT EXISTS pairing_requests (
        id            TEXT PRIMARY KEY,
        code          TEXT NOT NULL,
        device_id     TEXT NOT NULL,
        device_name   TEXT NOT NULL,
        player_kind   TEXT NOT NULL,
        screen_id     TEXT,
        status        TEXT NOT NULL DEFAULT 'pending',
        token         TEXT,
        controller_id TEXT,
        created_at    TEXT NOT NULL,
        expires_at    TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS player_heartbeats (
        device_id        TEXT PRIMARY KEY,
        screen_id        TEXT NOT NULL,
        device_name      TEXT NOT NULL,
        player_kind      TEXT NOT NULL,
        current_revision INTEGER NOT NULL DEFAULT 0,
        last_seen        TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS asset_checksums (
        content_id TEXT PRIMARY KEY,
        sha256     TEXT NOT NULL,
        file_path  TEXT NOT NULL,
        file_size  INTEGER NOT NULL,
        updated_at TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS production_datasets (
        id                TEXT PRIMARY KEY,
        name              TEXT NOT NULL,
        source_name       TEXT NOT NULL,
        selected_table_id TEXT,
        tables_json       TEXT NOT NULL DEFAULT '[]',
        created_at        TEXT NOT NULL,
        updated_at        TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS production_dashboards (
        id           TEXT PRIMARY KEY,
        name         TEXT NOT NULL,
        dataset_id   TEXT NOT NULL REFERENCES production_datasets(id) ON DELETE CASCADE,
        widgets_json TEXT NOT NULL DEFAULT '[]',
        layout_json  TEXT NOT NULL DEFAULT '{}',
        created_at   TEXT NOT NULL,
        updated_at   TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS users (
        id            TEXT PRIMARY KEY,
        name          TEXT NOT NULL,
        email         TEXT NOT NULL UNIQUE,
        password_hash TEXT NOT NULL,
        role          TEXT NOT NULL,
        is_developer  BOOLEAN NOT NULL DEFAULT 0,
        created_at    TEXT NOT NULL,
        updated_at    TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS sessions (
        id         TEXT PRIMARY KEY,
        user_id    TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        token      TEXT NOT NULL UNIQUE,
        created_at TEXT NOT NULL,
        expires_at TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS team_invites (
        id           TEXT PRIMARY KEY,
        email        TEXT NOT NULL,
        role         TEXT NOT NULL,
        is_developer BOOLEAN NOT NULL DEFAULT 0,
        code         TEXT NOT NULL UNIQUE,
        status       TEXT NOT NULL DEFAULT 'pending',
        created_by   TEXT REFERENCES users(id) ON DELETE SET NULL,
        created_at   TEXT NOT NULL,
        expires_at   TEXT NOT NULL,
        accepted_at  TEXT
    );

    CREATE TABLE IF NOT EXISTS role_permissions (
        role        TEXT PRIMARY KEY,
        permissions TEXT NOT NULL DEFAULT '[]'
    );

    CREATE TABLE IF NOT EXISTS screen_defaults (
        screen_id          TEXT PRIMARY KEY REFERENCES screens(id) ON DELETE CASCADE,
        default_content_id TEXT REFERENCES content_items(id) ON DELETE SET NULL,
        updated_at         TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS production_live_sources (
        id               TEXT PRIMARY KEY,
        dataset_id        TEXT NOT NULL REFERENCES production_datasets(id) ON DELETE CASCADE,
        source_path       TEXT,
        source_name       TEXT NOT NULL DEFAULT '',
        enabled           BOOLEAN NOT NULL DEFAULT 1,
        last_imported_at  TEXT,
        created_at        TEXT NOT NULL,
        updated_at        TEXT NOT NULL
    );

    CREATE TABLE IF NOT EXISTS marquee_settings (
        singleton  INTEGER PRIMARY KEY CHECK (singleton = 1),
        enabled    BOOLEAN NOT NULL DEFAULT 0,
        text       TEXT NOT NULL DEFAULT '',
        speed      INTEGER NOT NULL DEFAULT 45,
        updated_at TEXT NOT NULL
    );

    CREATE TRIGGER IF NOT EXISTS revision_content_insert AFTER INSERT ON content_items
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_content_update AFTER UPDATE ON content_items
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_content_delete AFTER DELETE ON content_items
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_playlist_insert AFTER INSERT ON playlists
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_playlist_update AFTER UPDATE ON playlists
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_playlist_delete AFTER DELETE ON playlists
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_item_insert AFTER INSERT ON playlist_items
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_item_update AFTER UPDATE ON playlist_items
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_item_delete AFTER DELETE ON playlist_items
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_schedule_insert AFTER INSERT ON schedule_slots
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_schedule_update AFTER UPDATE ON schedule_slots
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_schedule_delete AFTER DELETE ON schedule_slots
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_production_dataset_insert AFTER INSERT ON production_datasets
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_production_dataset_update AFTER UPDATE ON production_datasets
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_production_dataset_delete AFTER DELETE ON production_datasets
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_production_dashboard_insert AFTER INSERT ON production_dashboards
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_production_dashboard_update AFTER UPDATE ON production_dashboards
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;
    CREATE TRIGGER IF NOT EXISTS revision_production_dashboard_delete AFTER DELETE ON production_dashboards
    WHEN (SELECT role FROM device_settings WHERE singleton = 1) = 'Controller'
    BEGIN UPDATE device_settings SET current_revision = current_revision + 1 WHERE singleton = 1; END;

    -- Performance indexes
    CREATE INDEX IF NOT EXISTS idx_analytics_screen    ON analytics_events(screen_id);
    CREATE INDEX IF NOT EXISTS idx_analytics_ts        ON analytics_events(timestamp);
    CREATE INDEX IF NOT EXISTS idx_analytics_type      ON analytics_events(event_type);
    CREATE INDEX IF NOT EXISTS idx_schedule_active     ON schedule_slots(is_active);
    CREATE INDEX IF NOT EXISTS idx_playlist_items_pid  ON playlist_items(playlist_id);
    CREATE INDEX IF NOT EXISTS idx_production_dashboard_dataset ON production_dashboards(dataset_id);
"#;

fn seed_default_marquee(conn: &rusqlite::Connection) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO marquee_settings (singleton, enabled, text, speed, updated_at)
         VALUES (1, 0, '', 45, ?1)",
        rusqlite::params![chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

fn seed_admin_user(conn: &rusqlite::Connection) -> Result<()> {
    if let Some(admin) = configured_admin_user() {
        upsert_admin_user(conn, &admin)?;
        tracing::info!("Configured admin user ensured from ADMIN_USER");
    } else {
        tracing::debug!("ADMIN_USER is not configured; no admin user was seeded");
    }

    Ok(())
}

fn upsert_admin_user(conn: &rusqlite::Connection, admin: &AdminUserConfig) -> Result<()> {
    let normalized_email = admin.email.trim().to_lowercase();
    let now = chrono::Utc::now().to_rfc3339();
    let existing_id: Option<String> = conn
        .query_row(
            "SELECT id FROM users WHERE lower(email) = ?1",
            params![normalized_email],
            |row| row.get(0),
        )
        .optional()?;

    if let Some(user_id) = existing_id {
        conn.execute(
            "UPDATE users
             SET name = ?1, email = ?2, password_hash = ?3, role = ?4, is_developer = ?5, updated_at = ?6
             WHERE id = ?7",
            params![
                admin.name.trim(),
                admin.email.trim(),
                crate::backend::auth::hash_password(&admin.password),
                admin.role.trim(),
                admin.is_developer,
                now,
                user_id,
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO users (id, name, email, password_hash, role, is_developer, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![
                uuid::Uuid::new_v4().to_string(),
                admin.name.trim(),
                admin.email.trim(),
                crate::backend::auth::hash_password(&admin.password),
                admin.role.trim(),
                admin.is_developer,
                now,
            ],
        )?;
    }

    Ok(())
}

pub fn get_device_identity(pool: &DbPool) -> Result<DeviceIdentity> {
    let conn = pool.get()?;
    conn.query_row(
        "SELECT device_id, display_name, role, controller_url, controller_id,
                auth_token, screen_id, pending_pairing_id, selected_interface,
                service_port, protocol_version, current_revision
         FROM device_settings WHERE singleton = 1",
        [],
        |row| {
            let role: String = row.get(2)?;
            Ok(DeviceIdentity {
                device_id: row.get(0)?,
                display_name: row.get(1)?,
                role: if role == "Player" { DeviceRole::Player } else { DeviceRole::Controller },
                controller_url: row.get(3)?,
                controller_id: row.get(4)?,
                auth_token: row.get(5)?,
                screen_id: row.get(6)?,
                pending_pairing_id: row.get(7)?,
                selected_interface: row.get(8)?,
                service_port: row.get::<_, i64>(9)? as u16,
                protocol_version: row.get(10)?,
                current_revision: row.get(11)?,
            })
        },
    ).map_err(Into::into)
}

#[cfg(test)]
mod upgrade_tests {
    use super::*;

    #[test]
    fn an_older_database_is_copied_once_before_it_is_changed() {
        let dir = std::env::temp_dir().join(format!("clarix-upgrade-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        {
            let old = rusqlite::Connection::open(dir.join("clarix.db")).unwrap();
            old.execute_batch("CREATE TABLE marker(value TEXT); INSERT INTO marker VALUES('old');")
                .unwrap();
        }
        let copies = || {
            std::fs::read_dir(dir.join("backups"))
                .map(|entries| entries.flatten().map(|e| e.path()).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        drop(init_db(&dir.to_string_lossy()).unwrap());
        drop(init_db(&dir.to_string_lossy()).unwrap());
        let made = copies();
        assert_eq!(made.len(), 1);
        let copy = rusqlite::Connection::open(&made[0]).unwrap();
        let tables: i64 = copy
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(tables, 1, "the copy is from before the upgrade");

        // A new install has nothing to protect.
        let fresh = dir.join("fresh");
        drop(init_db(&fresh.to_string_lossy()).unwrap());
        assert!(!fresh.join("backups").exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod existing_install_tests {
    use super::*;

    /// The old tables repeat some columns that later `ALTER TABLE` lines add.
    fn create_old_database(path: &Path) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open(path).unwrap();
        let (tables, alters): (Vec<&str>, Vec<&str>) = include_str!("schema_2e8d1ee.sql")
            .split_inclusive('\n')
            .partition(|line| !line.starts_with("ALTER TABLE"));
        conn.execute_batch(&tables.concat()).unwrap();
        for alter in alters {
            let _ = conn.execute(alter.trim(), []);
        }
        conn
    }

    #[test]
    fn an_existing_install_keeps_its_users_trucks_and_gates() {
        let dir = std::env::temp_dir().join(format!("clarix-existing-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = create_old_database(&dir.join("clarix.db"));
        old.execute_batch(
            "INSERT INTO device_settings (singleton, device_id, display_name, role, service_port, protocol_version, current_revision)
             VALUES (1, 'main', 'Main PC', 'Controller', 7420, 1, 9);
             INSERT INTO users (id, name, email, password_hash, role, is_developer, created_at, updated_at)
             VALUES ('u', 'Dispatch', 'dispatch@example.test', 'old plain pass', 'Manager', 0,
                     '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
             INSERT INTO screens (id, name, purpose, gate, created_at)
             VALUES ('s', 'Gate TV', 'truck_gate', 'd1', '2026-01-01T00:00:00Z');
             INSERT INTO active_trucks (id, registration_number, gate_no, waiting_at, created_at, order_index)
             VALUES ('b', 'SECOND', 'd1', '2026-12-01T05:00:00Z', '2026-12-01T05:00:00Z', 1),
                    ('a', 'FIRST', 'd1', '2026-12-01T04:00:00Z', '2026-12-01T04:00:00Z', 0);
             INSERT INTO dispatched_trucks (id, registration_number, gate_no, loading_at, out_at, created_at)
             VALUES ('c', 'GONE', 'd1', '2026-12-01T04:10:00Z', '2026-12-01T04:40:00Z', '2026-12-01T04:00:00Z');",
        )
        .unwrap();
        drop(old);
        std::fs::write(
            dir.join("gates.json"),
            r#"{"gates":[{"id":"g","number":"d1","purpose":"truck_gate","production_dashboard_id":null,"playlist_id":null,"loading_duration_mins":45}],"assignments":{"d1":["s"]}}"#,
        )
        .unwrap();

        let pool = init_db(&dir.to_string_lossy()).unwrap();

        let login = |password: &str| {
            crate::backend::auth::login(&pool, "dispatch@example.test", password, chrono::Duration::days(1))
        };
        assert!(login("old plain pass").is_ok());
        assert!(login("wrong").is_err());
        let stored: String = pool
            .get()
            .unwrap()
            .query_row("SELECT password_hash FROM users WHERE id = 'u'", [], |r| r.get(0))
            .unwrap();
        assert!(!stored.contains("old plain pass"));

        let queue = crate::backend::trucks::get_active_trucks(&pool).unwrap();
        let numbers: Vec<&str> = queue.iter().map(|t| t.registration_number.as_str()).collect();
        assert_eq!(numbers, ["FIRST", "SECOND"]);
        let at = |text: &str| text.parse::<chrono::DateTime<chrono::Utc>>().unwrap();
        let report = crate::backend::trucks::truck_report(
            &pool,
            at("2026-12-01T00:00:00Z"),
            at("2026-12-02T00:00:00Z"),
        )
        .unwrap();
        assert_eq!(report[0].registration_number, "GONE");
        assert_eq!(report[0].total_secs(), Some(40 * 60));

        let gates = crate::state::load_gate_store(&dir);
        assert_eq!((gates.gates[0].capacity, gates.gates[0].loading_duration_mins), (2, 45));
        assert_eq!(get_device_identity(&pool).unwrap().device_id, "main");
        assert_eq!(std::fs::read_dir(dir.join("backups")).unwrap().count(), 2);

        // The new tables work on the upgraded file.
        let mut queue = queue;
        queue.pop();
        crate::backend::trucks::save_active_trucks(&pool, queue, "upgrade-test").unwrap();
        assert_eq!(crate::backend::trucks::recent_truck_events(&pool, 5).unwrap().len(), 1);
        drop(pool);
        let _ = std::fs::remove_dir_all(dir);
    }
}
