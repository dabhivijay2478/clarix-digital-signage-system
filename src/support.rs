//! The log file and the ZIP a customer can send when something is wrong.

use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use tracing_subscriber::fmt::writer::MakeWriterExt;

use crate::db::DbPool;

const LOG_NAME: &str = "clarix.log";
const OLD_LOG_NAME: &str = "clarix.log.1";
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

fn log_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("logs")
}

/// Appends to one file and keeps a single older one once it is full.
#[derive(Clone)]
struct RollingLog(Arc<Mutex<LogState>>);

struct LogState {
    dir: PathBuf,
    limit: u64,
    file: Option<File>,
    size: u64,
}

fn append_to(path: &Path) -> std::io::Result<File> {
    OpenOptions::new().create(true).append(true).open(path)
}

impl RollingLog {
    fn open(dir: PathBuf, limit: u64) -> std::io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let file = append_to(&dir.join(LOG_NAME))?;
        let size = file.metadata()?.len();
        Ok(Self(Arc::new(Mutex::new(LogState {
            dir,
            limit,
            file: Some(file),
            size,
        }))))
    }
}

impl Write for RollingLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut state = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.size > 0 && state.size + bytes.len() as u64 > state.limit {
            // Closed first: Windows cannot rename an open file.
            state.file = None;
            let _ = std::fs::rename(state.dir.join(LOG_NAME), state.dir.join(OLD_LOG_NAME));
            state.size = 0;
        }
        if state.file.is_none() {
            state.file = Some(append_to(&state.dir.join(LOG_NAME))?);
        }
        if let Some(file) = state.file.as_mut() {
            file.write_all(bytes)?;
        }
        state.size += bytes.len() as u64;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Logs to the console and to `logs/clarix.log`, including crashes.
pub fn init_logging(config_dir: &Path) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,clarix=debug"));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false);
    match RollingLog::open(log_dir(config_dir), MAX_LOG_BYTES) {
        Ok(log) => builder
            .with_writer(std::io::stdout.and(move || log.clone()))
            .init(),
        Err(error) => {
            builder.init();
            tracing::warn!("No log file: {error}");
        }
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        tracing::error!("Crash: {panic}");
        default_hook(panic);
    }));
}

/// Setup facts that help diagnose a problem. No names of people, passwords,
/// tokens or driver details.
fn setup_summary(pool: &DbPool, config_dir: &Path) -> Result<String, String> {
    let identity = crate::db::get_device_identity(pool).map_err(|e| e.to_string())?;
    let conn = pool.get().map_err(|e| e.to_string())?;
    let count = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap_or(-1);
    let mut text = format!(
        "Clarix {}\nSystem: {} {}\nWritten: {}\nRole: {}\nPort: {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        chrono::Local::now().format("%Y-%m-%d %H:%M %:z"),
        identity.role.as_str(),
        identity.service_port,
    );
    for (label, sql) in [
        ("Trucks in queue", "SELECT COUNT(*) FROM active_trucks WHERE out_at IS NULL"),
        ("Trucks dispatched", "SELECT COUNT(*) FROM dispatched_trucks"),
        ("Users", "SELECT COUNT(*) FROM users"),
        ("Content items", "SELECT COUNT(*) FROM content_items"),
    ] {
        text.push_str(&format!("{label}: {}\n", count(sql)));
    }
    text.push_str(&format!(
        "Long-wait alert (min): {}\n",
        crate::backend::trucks::long_wait_minutes(pool)
    ));
    let backup_dir = crate::backend::backup::backup_dir(config_dir);
    let last_backup = crate::backend::backup::latest_backup(&backup_dir)
        .map(|t| {
            chrono::DateTime::<chrono::Local>::from(t)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "none".to_string());
    text.push_str(&format!("Last backup: {last_backup}\n\nGates:\n"));
    for gate in crate::state::load_gate_store(&config_dir.to_path_buf()).gates {
        text.push_str(&format!(
            "  {} purpose={} loading_mins={}\n",
            gate.number, gate.purpose, gate.loading_duration_mins
        ));
    }
    text.push_str("\nScreens:\n");
    for screen in crate::backend::screens::get_screens(pool)? {
        text.push_str(&format!(
            "  {} purpose={} gate={} pairing={}\n",
            screen.name,
            screen.purpose,
            screen.gate.as_deref().unwrap_or("-"),
            screen.pairing_status,
        ));
    }
    Ok(text)
}

pub fn export_support_file(pool: &DbPool, config_dir: &Path, target: &Path) -> Result<(), String> {
    let summary = setup_summary(pool, config_dir)?;
    let file = File::create(target).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("summary.txt", options)
        .map_err(|e| e.to_string())?;
    zip.write_all(summary.as_bytes()).map_err(|e| e.to_string())?;
    for name in [LOG_NAME, OLD_LOG_NAME] {
        let Ok(bytes) = std::fs::read(log_dir(config_dir).join(name)) else {
            continue;
        };
        zip.start_file(name, options).map_err(|e| e.to_string())?;
        zip.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn log_rolls_over_and_the_support_file_leaves_out_private_data() {
        let root = std::env::temp_dir().join(format!("clarix-support-{}", uuid::Uuid::new_v4()));
        let pool = crate::db::init_db(root.to_str().unwrap()).unwrap();
        let mut log = RollingLog::open(log_dir(&root), 12).unwrap();
        log.write_all(b"first line\n").unwrap();
        log.write_all(b"second\n").unwrap();
        crate::backend::trucks::save_truck_details(
            &pool,
            "t",
            &crate::backend::trucks::TruckDetails {
                driver_phone: "9876543210".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();

        let target = root.join("support.zip");
        export_support_file(&pool, &root, &target).unwrap();
        let mut zip = zip::ZipArchive::new(File::open(&target).unwrap()).unwrap();
        assert_eq!(zip.len(), 3);
        let mut read = |name: &str| {
            let mut text = String::new();
            zip.by_name(name).unwrap().read_to_string(&mut text).unwrap();
            text
        };
        assert_eq!(read(OLD_LOG_NAME), "first line\n");
        assert_eq!(read(LOG_NAME), "second\n");
        let summary = read("summary.txt");
        assert!(summary.contains("Role: Controller"));
        assert!(!summary.contains("9876543210"));
        drop(pool);
        let _ = std::fs::remove_dir_all(root);
    }
}
