use crate::cloud::CancelToken;
use std::{
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
const FAILURE: &str = "Offline English translation failed";

pub fn translate(text: &str, cancel: &CancelToken) -> Result<String, String> {
    if !text.chars().any(
        |c| matches!(c,'\u{0600}'..='\u{06ff}'|'\u{fb50}'..='\u{fdff}'|'\u{fe70}'..='\u{feff}'),
    ) {
        return Ok(text.into());
    }
    let exe = std::env::current_exe().map_err(|_| FAILURE)?;
    run(&exe.parent().ok_or(FAILURE)?.join("bergamot"), text, cancel)
}

fn run(dir: &Path, text: &str, cancel: &CancelToken) -> Result<String, String> {
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    if cancel.is_cancelled() {
        return Err("Cancelled".into());
    }
    let mut child = Command::new(dir.join("node.exe"))
        .current_dir(dir)
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .arg("run.mjs")
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Offline translator unavailable")?;
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let start = Instant::now();
    thread::scope(|scope| {
        let writer = scope.spawn(move || input.write_all(text.as_bytes()));
        let reader = scope.spawn(move || {
            let mut data = String::new();
            output.read_to_string(&mut data).map(|_| data)
        });
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return Err(FAILURE.into()),
                Ok(None) if !cancel.is_cancelled() && start.elapsed() < Duration::from_secs(60) => {
                    thread::sleep(Duration::from_millis(15))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(FAILURE.into());
                }
            }
        }
        writer.join().map_err(|_| FAILURE)?.map_err(|_| FAILURE)?;
        let data = reader.join().map_err(|_| FAILURE)?.map_err(|_| FAILURE)?;
        if cancel.is_cancelled() || data.trim().is_empty() {
            return Err(FAILURE.into());
        }
        Ok(data)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn english_is_unchanged() {
        assert_eq!(
            translate("Hello, Hex!", &CancelToken::default()).unwrap(),
            "Hello, Hex!"
        );
    }
    #[test]
    fn missing_model_fails_locally() {
        assert!(
            run(
                Path::new("missing-hex-runtime"),
                "سلام",
                &CancelToken::default()
            )
            .is_err()
        );
    }
    #[test]
    #[ignore = "requires packaged Mozilla runtime"]
    fn offline_bundle() {
        let path = std::env::current_exe().unwrap();
        let dir = path.parent().unwrap().parent().unwrap().join("bergamot");
        let token = CancelToken::default();
        let stop = token.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(70));
            stop.cancel()
        });
        assert!(run(&dir, "سلام", &token).is_err());
        t.join().unwrap();
        let text = format!("فردا ساعت سه و نیم بهم زنگ بزن.\n{}", "abc ".repeat(20000));
        let result = run(&dir, &text, &CancelToken::default()).unwrap();
        assert_eq!(
            result,
            format!(
                "Call me tomorrow at half past three.\n{}",
                "abc ".repeat(20000).trim()
            )
        );
    }
}

#[test]
#[ignore = "requires packaged Mozilla runtime and synthetic Persian PCM fixture"]
fn offline_speech_fixture() {
    use crate::local::{Language, Model, transcribe};
    let samples: Vec<f32> = std::fs::read("../ganji.pcm")
        .unwrap()
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    let cancel = CancelToken::default();
    let source = transcribe(&Model::default(), &samples, Language::Auto, &cancel).unwrap();
    assert!(source.contains("رنگین"));
    let exe = std::env::current_exe().unwrap();
    let dir = exe.parent().unwrap().parent().unwrap().join("bergamot");
    let english = run(&dir, &source, &cancel).unwrap();
    println!("{english}");
    assert!(english.to_lowercase().contains("rainbow"));
}
