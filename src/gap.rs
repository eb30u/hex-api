//! Credentials are bound to the current Windows user. Neither the key nor the
//! decrypted value belongs in the shared app settings or in diagnostic logs.
use crate::cloud::{Profile, Provider};
use std::{
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

pub const MODEL: &str = "gapgpt/whisper-1";
pub const BASE: &str = "https://api.gapgpt.ir/v1";
pub const SWITCH: std::time::Duration = std::time::Duration::from_millis(1500);

fn path() -> Option<PathBuf> {
    let dir = std::env::var_os("LOCALAPPDATA")?;
    Some(
        PathBuf::from(dir)
            .join("Programs")
            .join("Hex API")
            .join("gapgpt.dpapi"),
    )
}
pub fn enabled() -> bool {
    path().is_some_and(|p| p.is_file())
}
fn key() -> Option<String> {
    let mut data = std::fs::read(path()?).ok()?;
    if data.is_empty() || data.len() > 16384 {
        return None;
    }
    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_mut_ptr(),
        };
        let mut out = std::mem::zeroed();
        if CryptUnprotectData(
            &input,
            null_mut(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        ) == 0
        {
            return None;
        }
        if out.pbData.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let result = std::str::from_utf8(bytes).ok().map(str::to_owned);
        for byte in bytes {
            std::ptr::write_volatile(byte, 0)
        }
        LocalFree(out.pbData.cast());
        result
    }
}
pub fn profile(language: &str) -> Result<Profile, String> {
    let p = Profile {
        id: "hex-gapgpt-backup".into(),
        name: "GapGPT Whisper".into(),
        provider: Provider::OpenAi,
        endpoint: BASE.into(),
        model: MODEL.into(),
        language: language.to_owned(),
        api_keys: vec![key().ok_or("GapGPT credential unavailable")?],
    };
    p.validate()?;
    Ok(p)
}
#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "Opt-in remote smoke test. Sends only a silent WAV, never microphone data."]
    fn endpoint() {
        let cfg = crate::config::Config::load().unwrap();
        let p = super::profile("fa").unwrap();
        let start = std::time::Instant::now();
        let result = crate::cloud::transcribe(&p, &[0.0; 16000], &cfg.proxy, &Default::default());
        println!(
            "GapGPT response after {:?}, valid JSON text: {}",
            start.elapsed(),
            result.is_ok()
        );
        if let Err(e) = result {
            panic!("{e}")
        }
    }
}

type Transcript = Result<String, String>;
use crate::cloud::CancelToken;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

// Only this coordinator returns a transcript to the paste path. A late provider
// can never paste a second result. Do not send anything to the backup on success.
pub fn choose(
    primary: impl FnOnce() -> Transcript + Send + 'static,
    backup: impl FnOnce() -> Transcript + Send + 'static,
    cancel: &CancelToken,
    grace: Duration,
    limit: Duration,
) -> Transcript {
    if cancel.is_cancelled() {
        return Err("Cancelled".into());
    }
    let (tx, rx) = mpsc::channel();
    let first = tx.clone();
    let _ = std::thread::Builder::new()
        .name("hex-primary".into())
        .spawn(move || {
            let _ = first.send((false, primary()));
        })
        .map_err(|_| "Cannot start Gemini worker")?;
    let good = |r: &Transcript| r.as_ref().is_ok_and(|s| !s.trim().is_empty());
    let mut waiting = match rx.recv_timeout(grace) {
        Ok((_, r)) if good(&r) => return r,
        Ok(_) => {
            tracing::warn!("Gemini failed or returned no text; switching to GapGPT");
            false
        }
        Err(_) => {
            tracing::warn!("Gemini deadline reached; switching to GapGPT");
            true
        }
    };
    if cancel.is_cancelled() {
        return Err("Cancelled".into());
    }
    let _ = std::thread::Builder::new()
        .name("hex-whisper".into())
        .spawn(move || {
            let _ = tx.send((true, backup()));
        })
        .map_err(|_| "Cannot start GapGPT worker")?;
    let mut deadline = Instant::now() + limit;
    let mut backup_error = None;
    loop {
        if cancel.is_cancelled() {
            return Err("Cancelled".into());
        }
        let budget = deadline.saturating_duration_since(Instant::now());
        if budget.is_zero() {
            break;
        }
        let Ok((is_backup, r)) = rx.recv_timeout(budget) else {
            break;
        };
        if good(&r) {
            tracing::info!(backup = is_backup, "selected single transcript");
            return r;
        }
        if is_backup {
            // If the backup already failed, do not wait for the entire network budget.
            deadline = deadline.min(Instant::now() + Duration::from_millis(650));
            backup_error = Some(r.err().unwrap_or_else(|| "No text from GapGPT".into()));
        } else {
            waiting = false;
        }
        if backup_error.is_some() && !waiting {
            break;
        }
    }
    Err(backup_error.unwrap_or_else(|| "Speech recognition timed out".into()))
}

#[cfg(test)]
mod routing {
    use super::*;
    const SECOND: Duration = Duration::from_secs(1);
    #[test]
    fn successful_gemini_never_uploads_to_backup() {
        let (tx, rx) = mpsc::channel();
        let result = choose(
            || Ok("primary".into()),
            move || {
                tx.send(()).unwrap();
                Ok("backup".into())
            },
            &Default::default(),
            SECOND,
            SECOND,
        );
        assert_eq!(result.unwrap(), "primary");
        assert!(rx.recv().is_err());
    }
    #[test]
    fn immediate_error_and_empty_result_skip_grace() {
        for r in [Ok("  ".into()), Err("unavailable".into())] {
            let t = Instant::now();
            assert_eq!(
                choose(
                    move || r,
                    || Ok("متن".into()),
                    &Default::default(),
                    SECOND,
                    SECOND
                )
                .unwrap(),
                "متن"
            );
            assert!(t.elapsed() < Duration::from_millis(500));
        }
    }
    #[test]
    fn stalled_primary_does_not_block_backup() {
        let (tx, rx) = mpsc::channel();
        let t = Instant::now();
        let r = choose(
            move || {
                let _ = rx.recv();
                Ok("late".into())
            },
            || Ok("fast".into()),
            &Default::default(),
            Duration::from_millis(40),
            SECOND,
        );
        assert!(t.elapsed() >= Duration::from_millis(40) && t.elapsed() < SECOND);
        assert_eq!(r.unwrap(), "fast");
        let _ = tx.send(());
    }
    #[test]
    fn late_primary_can_rescue_failed_backup() {
        let (tx, rx) = mpsc::channel();
        let r = choose(
            move || {
                rx.recv().unwrap();
                Ok("saved".into())
            },
            move || {
                tx.send(()).unwrap();
                Err("unavailable".into())
            },
            &Default::default(),
            Duration::from_millis(15),
            SECOND,
        );
        assert_eq!(r.unwrap(), "saved");
    }
    #[test]
    fn cancellation_does_not_send() {
        let c = CancelToken::default();
        c.cancel();
        assert!(choose(|| panic!(), || panic!(), &c, SECOND, SECOND).is_err());
    }
}

#[test]
fn backup_uses_production_grace_when_gemini_hangs() {
    let (tx, rx) = std::sync::mpsc::channel();
    let started = Instant::now();
    let answer = choose(
        move || {
            let _ = rx.recv();
            Err("late".into())
        },
        move || {
            let elapsed = started.elapsed();
            println!("Backup invoked after {elapsed:?}");
            assert!(elapsed >= SWITCH && elapsed < SWITCH + Duration::from_millis(500));
            Ok("backup".into())
        },
        &CancelToken::default(),
        SWITCH,
        Duration::from_secs(2),
    );
    let _ = tx.send(());
    assert_eq!(answer.unwrap(), "backup");
}
#[test]
fn both_unavailable() {
    let t = Instant::now();
    let r = choose(
        || Err("primary".into()),
        || Err("backup".into()),
        &CancelToken::default(),
        SWITCH,
        Duration::from_secs(1),
    );
    assert!(r.is_err() && t.elapsed() < Duration::from_millis(500));
}
