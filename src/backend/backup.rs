//! Database backups. One automatic copy per day plus copies made on demand.
//! Media files are not included; they are covered by the content library ZIP.

use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::db::DbPool;

const KEEP_DAILY: usize = 14;
const KEEP_MANUAL: usize = 5;
const MANUAL_SUFFIX: &str = "-manual";

/// `CLARIX_BACKUP_DIR` (for example another drive) or `backups` in the data
/// directory.
pub fn backup_dir(config_dir: &Path) -> PathBuf {
    std::env::var_os("CLARIX_BACKUP_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| config_dir.join("backups"))
}

fn daily_stem() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// Makes today's automatic backup unless it already exists.
pub fn backup_if_due(pool: &DbPool, config_dir: &Path, dir: &Path) -> Result<(), String> {
    if dir.join(format!("clarix-{}.db", daily_stem())).exists() {
        return Ok(());
    }
    write_backup(pool, config_dir, dir, &daily_stem())
}

/// A copy made by hand. It never replaces an automatic one.
pub fn backup_now(pool: &DbPool, config_dir: &Path, dir: &Path) -> Result<(), String> {
    let stamp = chrono::Local::now().format("%Y-%m-%d-%H%M%S");
    write_backup(pool, config_dir, dir, &format!("{stamp}{MANUAL_SUFFIX}"))
}

fn write_backup(pool: &DbPool, config_dir: &Path, dir: &Path, stem: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let target = dir.join(format!("clarix-{stem}.db"));
    let partial = dir.join(format!("clarix-{stem}.db.partial"));
    let _ = std::fs::remove_file(&partial);

    // VACUUM INTO gives a consistent copy while the app keeps running.
    let conn = pool.get().map_err(|e| e.to_string())?;
    conn.execute("VACUUM INTO ?1", [partial.to_string_lossy().to_string()])
        .map_err(|e| e.to_string())?;
    std::fs::rename(&partial, &target).map_err(|e| e.to_string())?;

    let gates = crate::state::gates_json_path(&config_dir.to_path_buf());
    if gates.exists() {
        std::fs::copy(gates, dir.join(format!("gates-{stem}.json"))).map_err(|e| e.to_string())?;
    }
    prune(dir);
    Ok(())
}

/// A copy taken before the tables are changed by a newer version. Its name is
/// not one that pruning recognises, so it is kept.
pub fn before_upgrade(conn: &rusqlite::Connection, config_dir: &Path) -> Result<PathBuf, String> {
    let dir = backup_dir(config_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = chrono::Local::now().format("%Y-%m-%d-%H%M%S");
    let target = dir.join(format!("before-upgrade-{stamp}.db"));
    conn.execute("VACUUM INTO ?1", [target.to_string_lossy().to_string()])
        .map_err(|e| e.to_string())?;
    let gates = crate::state::gates_json_path(&config_dir.to_path_buf());
    if gates.exists() {
        std::fs::copy(gates, dir.join(format!("before-upgrade-{stamp}-gates.json")))
            .map_err(|e| e.to_string())?;
    }
    Ok(target)
}

/// `clarix-<stem>.db` files written by this module, as their stems.
fn backup_stems(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let stem = name.strip_prefix("clarix-")?.strip_suffix(".db")?;
            is_backup_stem(stem).then(|| stem.to_string())
        })
        .collect()
}

/// Only names this module produces are ever deleted.
fn is_backup_stem(stem: &str) -> bool {
    let (stamp, format) = match stem.strip_suffix(MANUAL_SUFFIX) {
        Some(stamp) => (stamp, "dddd-dd-dd-dddddd"),
        None => (stem, "dddd-dd-dd"),
    };
    stamp.len() == format.len()
        && stamp.bytes().zip(format.bytes()).all(|(c, f)| match f {
            b'd' => c.is_ascii_digit(),
            _ => c == f,
        })
}

fn prune(dir: &Path) {
    let (mut manual, mut daily): (Vec<_>, Vec<_>) = backup_stems(dir)
        .into_iter()
        .partition(|stem| stem.ends_with(MANUAL_SUFFIX));
    for (stems, keep) in [(&mut daily, KEEP_DAILY), (&mut manual, KEEP_MANUAL)] {
        // Names start with the date, so newest sorts last.
        stems.sort();
        let excess = stems.len().saturating_sub(keep);
        for stem in stems.drain(..excess) {
            let _ = std::fs::remove_file(dir.join(format!("clarix-{stem}.db")));
            let _ = std::fs::remove_file(dir.join(format!("gates-{stem}.json")));
        }
    }
}

/// When the newest backup was written.
pub fn latest_backup(dir: &Path) -> Option<SystemTime> {
    backup_stems(dir)
        .into_iter()
        .filter_map(|stem| {
            std::fs::metadata(dir.join(format!("clarix-{stem}.db")))
                .ok()?
                .modified()
                .ok()
        })
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_opens_with_the_data_and_old_copies_are_removed() {
        let root = std::env::temp_dir().join(format!("clarix-backup-{}", uuid::Uuid::new_v4()));
        let pool = crate::db::init_db(root.to_str().unwrap()).unwrap();
        pool.get()
            .unwrap()
            .execute(
                "INSERT INTO active_trucks(id,registration_number,created_at,order_index)
                 VALUES('t','GJ05AB1234','2026-12-03T00:00:00Z',0)",
                [],
            )
            .unwrap();
        std::fs::write(root.join("gates.json"), "{}").unwrap();

        let dir = root.join("backups");
        std::fs::create_dir_all(&dir).unwrap();
        for day in 1..=20 {
            std::fs::write(dir.join(format!("clarix-2000-01-{day:02}.db")), "old").unwrap();
        }
        std::fs::write(dir.join("clarix-keep-me.db"), "not ours").unwrap();

        backup_if_due(&pool, &root, &dir).unwrap();
        backup_now(&pool, &root, &dir).unwrap();

        let copy =
            rusqlite::Connection::open(dir.join(format!("clarix-{}.db", daily_stem()))).unwrap();
        let number: String = copy
            .query_row("SELECT registration_number FROM active_trucks", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(number, "GJ05AB1234");
        assert!(dir.join(format!("gates-{}.json", daily_stem())).exists());

        let stems = backup_stems(&dir);
        assert_eq!(stems.iter().filter(|s| !s.ends_with(MANUAL_SUFFIX)).count(), KEEP_DAILY);
        assert_eq!(stems.iter().filter(|s| s.ends_with(MANUAL_SUFFIX)).count(), 1);
        assert!(!dir.join("clarix-2000-01-07.db").exists());
        assert!(dir.join("clarix-2000-01-08.db").exists());
        assert!(dir.join("clarix-keep-me.db").exists());
        assert!(latest_backup(&dir).is_some());

        drop(copy);
        drop(pool);
        let _ = std::fs::remove_dir_all(root);
    }
}
