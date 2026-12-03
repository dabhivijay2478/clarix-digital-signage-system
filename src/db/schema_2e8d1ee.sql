-- The tables as created by the last committed version (2e8d1ee), used to test
-- upgrading an existing install. Do not update when the schema changes.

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

ALTER TABLE screens ADD COLUMN operating_hours TEXT DEFAULT '{}';
ALTER TABLE active_trucks ADD COLUMN loading_duration INTEGER;
ALTER TABLE dispatched_trucks ADD COLUMN loading_duration INTEGER;
ALTER TABLE screens ADD COLUMN playlist_id TEXT;
ALTER TABLE playlist_items ADD COLUMN display_schedule TEXT DEFAULT '{}';
ALTER TABLE screens ADD COLUMN device_id TEXT;
ALTER TABLE screens ADD COLUMN endpoint TEXT;
ALTER TABLE screens ADD COLUMN pairing_status TEXT NOT NULL DEFAULT 'unpaired';
ALTER TABLE screens ADD COLUMN last_seen TEXT;
ALTER TABLE screens ADD COLUMN last_sync_revision INTEGER NOT NULL DEFAULT 0;
ALTER TABLE screens ADD COLUMN force_sync BOOLEAN NOT NULL DEFAULT 0;
ALTER TABLE device_settings ADD COLUMN content_library_path TEXT;
ALTER TABLE screens ADD COLUMN is_fullscreen BOOLEAN NOT NULL DEFAULT 0;
ALTER TABLE screens ADD COLUMN purpose TEXT NOT NULL DEFAULT 'playlist';
ALTER TABLE screens ADD COLUMN gate TEXT;
ALTER TABLE screens ADD COLUMN production_dashboard_id TEXT;
ALTER TABLE screens ADD COLUMN default_content_id TEXT;
ALTER TABLE content_items ADD COLUMN metadata_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE production_datasets ADD COLUMN selected_table_id TEXT;
