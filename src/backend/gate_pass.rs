//! Printable gate pass: an HTML page with a QR code, opened in the browser so
//! any installed printer can be used.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use chrono::{DateTime, Local};
use qrcode::{render::svg, QrCode};

use crate::{backend::trucks::TruckDetails, models::ActiveTruck};

const KEEP_PASSES_FOR: Duration = Duration::from_secs(24 * 3600);

/// Short number printed on the pass to find the truck again.
pub fn pass_number(truck_id: &str) -> String {
    truck_id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect::<String>()
        .to_uppercase()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The driver's phone number is deliberately left off the paper.
fn pass_html(truck: &ActiveTruck, details: &TruckDetails) -> Result<String, String> {
    let number = pass_number(&truck.id);
    let gate = truck.gate_no.as_deref().unwrap_or("-").to_uppercase();
    let queued = DateTime::parse_from_rfc3339(&truck.created_at)
        .map(|t| t.with_timezone(&Local).format("%d %b %Y, %H:%M").to_string())
        .unwrap_or_else(|_| truck.created_at.clone());

    // Plain text, so any phone camera can read it.
    let code = QrCode::new(format!(
        "CLARIX PASS {number}\nTruck {}\nGate {gate}\nQueued {queued}",
        truck.registration_number
    ))
    .map_err(|e| e.to_string())?;
    let qr = code
        .render::<svg::Color>()
        .min_dimensions(180, 180)
        .build();
    // The page embeds the drawing itself, not a second XML document.
    let qr = qr.find("<svg").map_or(qr.as_str(), |start| &qr[start..]);

    let mut rows = String::new();
    for (label, value) in [
        ("Pass", number.as_str()),
        ("Queued", queued.as_str()),
        ("Transporter", details.transporter.as_str()),
        ("Purpose", details.purpose.as_str()),
    ] {
        if !value.is_empty() {
            rows.push_str(&format!("<tr><th>{label}</th><td>{}</td></tr>", escape(value)));
        }
    }

    Ok(format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>Gate pass {number}</title><style>\
@page{{margin:8mm}}\
body{{font-family:Arial,sans-serif;color:#000;margin:0}}\
.pass{{width:72mm;border:1px solid #000;padding:4mm;text-align:center}}\
h1{{font-size:14pt;margin:0}}\
.truck{{font-size:20pt;font-weight:bold;margin:3mm 0 0}}\
.gate{{font-size:28pt;font-weight:bold;margin:1mm 0}}\
table{{margin:2mm auto;font-size:10pt;text-align:left;border-collapse:collapse}}\
th{{padding:0 3mm 0 0;font-weight:normal}}\
</style></head><body onload=\"window.print()\"><div class=\"pass\">\
<h1>Gate pass</h1>\
<div class=\"truck\">{}</div>\
<div class=\"gate\">Gate {}</div>\
<table>{rows}</table>{qr}</div></body></html>\n",
        escape(&truck.registration_number),
        escape(&gate),
    ))
}

/// Writes the pass into the data folder and removes passes older than a day.
pub fn write_gate_pass(
    config_dir: &Path,
    truck: &ActiveTruck,
    details: &TruckDetails,
) -> Result<PathBuf, String> {
    let dir = config_dir.join("passes");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|time| time.elapsed().ok())
                .is_some_and(|age| age > KEEP_PASSES_FOR);
            if old && name.starts_with("pass-") && name.ends_with(".html") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let path = dir.join(format!("pass-{}.html", pass_number(&truck.id)));
    std::fs::write(&path, pass_html(truck, details)?).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Opens a file with the program this PC uses for it.
pub fn open_with_system(path: &Path) -> Result<(), String> {
    let program = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    Command::new(program)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pass_has_the_truck_a_qr_code_and_no_phone_number() {
        let truck = ActiveTruck {
            id: "1a2b3c4d-0000".into(),
            registration_number: "GJ05<script>".into(),
            gate_no: Some("d1".into()),
            is_waiting: true,
            is_loading: false,
            is_in: false,
            is_out: false,
            waiting_at: None,
            loading_at: None,
            in_at: None,
            out_at: None,
            created_at: "2026-12-03T04:00:00Z".into(),
            loading_duration: None,
        };
        let details = TruckDetails {
            driver_phone: "9876543210".into(),
            transporter: "A & B".into(),
            purpose: String::new(),
        };
        let root = std::env::temp_dir().join(format!("clarix-pass-{}", uuid::Uuid::new_v4()));
        let path = write_gate_pass(&root, &truck, &details).unwrap();
        let html = std::fs::read_to_string(&path).unwrap();
        assert!(path.ends_with("pass-1A2B3C4D.html"));
        assert!(html.contains("GJ05&lt;script&gt;"));
        assert!(!html.contains("GJ05<script>"));
        assert!(html.contains("Gate D1") && html.contains("A &amp; B"));
        assert!(html.contains("<svg"));
        assert!(!html.contains("9876543210") && !html.contains("Purpose"));
        let _ = std::fs::remove_dir_all(root);
    }
}
