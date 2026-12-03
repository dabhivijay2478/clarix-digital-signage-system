//! Spoken truck calls. Recorded WAV clips are joined into one sentence per
//! language; without recordings the computer's own voice reads it in English.
//! Playback uses the operating system, so no audio library is linked.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use crate::db::DbPool;

/// Folder name and label, in the order they are announced.
pub const LANGUAGES: [(&str, &str); 3] = [("hi", "Hindi"), ("gu", "Gujarati"), ("en", "English")];
const SETTING_KEY: &str = "voice_announce";
const PLAYBACK_LIMIT: Duration = Duration::from_secs(60);

/// Per device: only the PC with the speaker should have this on.
pub fn enabled(pool: &DbPool) -> bool {
    crate::db::setting(pool, SETTING_KEY).is_some_and(|value| value == "on")
}

pub fn set_enabled(pool: &DbPool, on: bool) -> Result<(), String> {
    crate::db::set_setting(pool, SETTING_KEY, if on { "on" } else { "off" })
}

pub fn voice_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("voice")
}

pub fn create_folders(config_dir: &Path) -> Result<(), String> {
    for (code, _) in LANGUAGES {
        std::fs::create_dir_all(voice_dir(config_dir).join(code)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Letters and digits only; spaces and dashes are not spoken.
fn spoken(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
}

/// Clips a language still needs before it can announce any truck.
pub fn missing_clips(language_dir: &Path) -> Vec<String> {
    ["start".to_string(), "gate".to_string()]
        .into_iter()
        .chain(('0'..='9').chain('a'..='z').map(String::from))
        .filter(|name| !language_dir.join(format!("{name}.wav")).is_file())
        .collect()
}

/// start, truck number, [gate, gate number], optional end.
fn clip_names(truck: &str, gate: Option<&str>) -> Vec<String> {
    let mut names = vec!["start".to_string()];
    names.extend(spoken(truck).map(String::from));
    if let Some(gate) = gate {
        names.push("gate".to_string());
        names.extend(spoken(gate).map(String::from));
    }
    names
}

/// The format description and the samples of a PCM WAV file.
fn read_wav(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    if bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut format, mut data) = (None, None);
    let mut at = 12;
    while let Some(header) = bytes.get(at..at + 8) {
        let size = u32::from_le_bytes(header[4..8].try_into().ok()?) as usize;
        let body = bytes.get(at + 8..(at + 8).checked_add(size)?)?;
        match &header[0..4] {
            b"fmt " => format = body.get(0..16),
            b"data" => data = Some(body),
            _ => {}
        }
        // Chunks are padded to an even length.
        at += 8 + size + size % 2;
    }
    let format = format?;
    // 1 = uncompressed PCM.
    (format[0..2] == [1, 0]).then_some((format, data?))
}

fn join_wavs(clips: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    let mut format: Option<&[u8]> = None;
    let mut samples = Vec::new();
    for clip in clips {
        let (this_format, data) =
            read_wav(clip).ok_or("A recording is not an uncompressed (PCM) WAV file")?;
        if *format.get_or_insert(this_format) != this_format {
            return Err("Recordings in one language must share the same sample rate, bit depth and channels".into());
        }
        samples.extend_from_slice(data);
    }
    let format = format.ok_or("No recordings")?;
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(format);
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(samples.len() as u32).to_le_bytes());
    wav.extend_from_slice(&samples);
    Ok(wav)
}

/// One sentence per language that has every clip this call needs. A language
/// with a gap is skipped so that a truck number is never half spoken.
fn compose(config_dir: &Path, truck: &str, gate: Option<&str>) -> Vec<Vec<u8>> {
    let names = clip_names(truck, gate);
    let mut sentences = Vec::new();
    for (code, label) in LANGUAGES {
        let dir = voice_dir(config_dir).join(code);
        let Ok(mut clips) = names
            .iter()
            .map(|name| std::fs::read(dir.join(format!("{name}.wav"))))
            .collect::<std::io::Result<Vec<_>>>()
        else {
            continue;
        };
        if let Ok(end) = std::fs::read(dir.join("end.wav")) {
            clips.push(end);
        }
        match join_wavs(&clips) {
            Ok(sentence) => sentences.push(sentence),
            Err(error) => tracing::warn!("{label} announcement skipped: {error}"),
        }
    }
    sentences
}

fn english_text(truck: &str, gate: Option<&str>) -> String {
    let letters = |text: &str| {
        spoken(text)
            .map(|c| c.to_ascii_uppercase().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    };
    match gate {
        Some(gate) => format!(
            "Truck number {}, please come to gate {}.",
            letters(truck),
            letters(gate)
        ),
        None => format!("Truck number {}.", letters(truck)),
    }
}

/// Runs a speech or playback program and waits for it, but not forever.
/// Values reach PowerShell through the environment, never inside the script.
fn run(program: &str, args: &[&std::ffi::OsStr], env: Option<(&str, &std::ffi::OsStr)>) -> Result<(), String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some((name, value)) = env {
        command.env(name, value);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // No console window flashing up for each announcement.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|e| format!("{program}: {e}"))?;
    let started = Instant::now();
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(format!("{program} ended with {status}")),
            None if started.elapsed() > PLAYBACK_LIMIT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} did not finish"));
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn powershell(script: &str, name: &str, value: &std::ffi::OsStr) -> Result<(), String> {
    let args = ["-NoProfile", "-NonInteractive", "-Command", script].map(std::ffi::OsStr::new);
    run("powershell", &args, Some((name, value)))
}

fn play_file(path: &Path) -> Result<(), String> {
    if cfg!(target_os = "windows") {
        powershell(
            "(New-Object System.Media.SoundPlayer $env:CLARIX_WAV).PlaySync()",
            "CLARIX_WAV",
            path.as_os_str(),
        )
    } else {
        let program = if cfg!(target_os = "macos") { "afplay" } else { "aplay" };
        run(program, &[path.as_os_str()], None)
    }
}

fn speak(text: &str) -> Result<(), String> {
    if cfg!(target_os = "windows") {
        powershell(
            "Add-Type -AssemblyName System.Speech; (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak($env:CLARIX_TEXT)",
            "CLARIX_TEXT",
            text.as_ref(),
        )
    } else if cfg!(target_os = "macos") {
        run("say", &[text.as_ref()], None)
    } else {
        run("spd-say", &["-w".as_ref(), text.as_ref()], None)
    }
}

/// Blocks until the call has been spoken.
pub fn announce(config_dir: &Path, truck: &str, gate: Option<&str>) -> Result<(), String> {
    let sentences = compose(config_dir, truck, gate);
    if sentences.is_empty() {
        return speak(&english_text(truck, gate));
    }
    let playing = voice_dir(config_dir).join("playing.wav");
    for sentence in sentences {
        std::fs::write(&playing, sentence).map_err(|e| e.to_string())?;
        play_file(&playing)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, samples: &[u8]) -> Vec<u8> {
        let mut format = vec![1, 0, 1, 0];
        format.extend_from_slice(&rate.to_le_bytes());
        format.extend_from_slice(&rate.to_le_bytes());
        format.extend_from_slice(&[1, 0, 8, 0]);
        let mut bytes = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0".to_vec();
        bytes.extend(format);
        // An extra chunk of odd length, which must be skipped with its padding.
        bytes.extend_from_slice(b"LIST\x01\0\0\0x\0data");
        bytes.extend_from_slice(&(samples.len() as u32).to_le_bytes());
        bytes.extend_from_slice(samples);
        bytes
    }

    #[test]
    fn a_sentence_is_built_only_from_a_complete_matching_set() {
        let root = std::env::temp_dir().join(format!("clarix-voice-{}", uuid::Uuid::new_v4()));
        create_folders(&root).unwrap();
        let hindi = voice_dir(&root).join("hi");
        for (index, name) in ["start", "g", "j", "5", "gate", "d", "1"].iter().enumerate() {
            std::fs::write(hindi.join(format!("{name}.wav")), wav(8000, &[index as u8, 0]))
                .unwrap();
        }
        let sentences = compose(&root, "GJ-5", Some("d1"));
        assert_eq!(sentences.len(), 1);
        let (_, samples) = read_wav(&sentences[0]).unwrap();
        assert_eq!(samples, [0, 0, 1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0]);

        // No clip for 6: say nothing in Hindi rather than part of the number.
        assert!(compose(&root, "GJ-6", Some("d1")).is_empty());
        std::fs::write(hindi.join("g.wav"), wav(16000, &[9, 9])).unwrap();
        assert!(compose(&root, "GJ-5", Some("d1")).is_empty());
        assert!(join_wavs(&[b"not a wav".to_vec()]).is_err());

        assert!(missing_clips(&hindi).contains(&"a".to_string()));
        assert!(!missing_clips(&hindi).contains(&"start".to_string()));
        assert_eq!(
            english_text("GJ 05;rm", Some("d1")),
            "Truck number G J 0 5 R M, please come to gate D 1."
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
