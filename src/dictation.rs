use std::ptr::{null, null_mut};
use std::{fs, path::PathBuf, sync::Mutex};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

fn folder() -> std::io::Result<PathBuf> {
    let dir = dirs::data_local_dir()
        .ok_or_else(|| std::io::Error::other("Local app data unavailable"))?
        .join("Hex API");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

#[derive(Default, Clone)]
pub struct Dictionary(Vec<(String, String)>);

impl Dictionary {
    pub fn load() -> Self {
        let Ok(dir) = folder() else {
            return Self::default();
        };
        let file = dir.join("dictionary.txt");
        let starter = include_str!("../dictionary.example.txt");
        if !file.exists() {
            use std::io::Write;
            if let Ok(mut f) = fs::File::create_new(&file) {
                let _ = f.write_all(starter.as_bytes());
            }
        }
        Self::parse(&fs::read_to_string(file).unwrap_or_default())
    }
    fn parse(raw: &str) -> Self {
        let mut entries = Vec::new();
        for line in raw.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (aliases, value) = line.split_once('=').unwrap_or((line, line));
            let value = value.trim();
            if value.is_empty() {
                continue;
            }
            for alias in aliases.split('|').map(str::trim).chain([value]) {
                if !alias.is_empty() {
                    entries.push((alias.to_string(), value.to_string()));
                }
            }
        }
        entries.sort_by_key(|(key, _)| std::cmp::Reverse(key.len()));
        Self(entries)
    }
    pub fn apply(&self, input: &str) -> String {
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '\u{200c}';
        let mut result = String::new();
        let mut rest = input;
        let mut boundary = true;
        while let Some(c) = rest.chars().next() {
            if boundary
                && let Some((key, value)) = self.0.iter().find(|(k, _)| {
                    rest.get(..k.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(k))
                        && !rest[k.len()..].chars().next().is_some_and(word)
                })
            {
                result.push_str(value);
                rest = &rest[key.len()..];
                boundary = false;
            } else {
                result.push(c);
                rest = &rest[c.len_utf8()..];
                boundary = !word(c);
            }
        }
        result
    }
}

fn protect(mut bytes: Vec<u8>, encrypt: bool) -> std::io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_mut_ptr(),
    };
    unsafe {
        let mut out = std::mem::zeroed();
        let ok = if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let data = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let result = data.to_vec();
        data.fill(0);
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}

static STORAGE: Mutex<()> = Mutex::new(());
pub fn save(samples: &[f32]) -> std::io::Result<()> {
    save_in(folder()?, samples)
}
fn save_in(dir: PathBuf, samples: &[f32]) -> std::io::Result<()> {
    let _guard = STORAGE.lock().unwrap();

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = dir.join("pending.tmp");
    let bytes = samples.iter().flat_map(|x| x.to_le_bytes()).collect();
    fs::write(&tmp, protect(bytes, true)?)?;
    fs::rename(tmp, dir.join(format!("failed-{stamp}.dpapi")))
}

pub fn keep(samples: &[f32]) {
    if let Err(e) = save(samples) {
        tracing::error!(%e,"Failed to save dictation for retry");
    }
}

static RETRY: Mutex<()> = Mutex::new(());
pub fn retry(deliver: impl FnOnce(&[f32]) -> Result<(), String>) -> Result<(), String> {
    retry_in(
        folder().map_err(|_| "Recovery folder unavailable")?,
        deliver,
    )
}
fn retry_in(
    dir: PathBuf,
    deliver: impl FnOnce(&[f32]) -> Result<(), String>,
) -> Result<(), String> {
    let _guard = RETRY.try_lock().map_err(|_| "Recovery already running")?;

    let mut files = fs::read_dir(dir)
        .map_err(|_| "Could not list recordings")?
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name().to_string_lossy().starts_with("failed-")
                && e.path().extension().is_some_and(|x| x == "dpapi")
        })
        .map(|e| e.path())
        .collect::<Vec<_>>();
    files.sort();
    for path in files.into_iter().rev() {
        let Ok(raw) = fs::read(&path).and_then(|data| protect(data, false)) else {
            continue;
        };
        if raw.is_empty() || raw.len() % 4 != 0 || raw.len() > 16000 * 300 * 4 {
            continue;
        }
        let audio: Vec<_> = raw
            .chunks_exact(4)
            .map(|part| f32::from_le_bytes(part.try_into().unwrap()))
            .collect();
        if !audio.iter().all(|x| x.is_finite()) {
            continue;
        }
        deliver(&audio)?;
        return fs::remove_file(path)
            .map_err(|_| "Could not remove recovered recording".to_owned());
    }
    Err("No recoverable dictation".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn personal_dictionary_and_protected_clip() {
        let dir = std::env::temp_dir().join(format!("hex-recovery-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let audio = vec![0.125; 16000];
        save_in(dir.clone(), &audio).unwrap();
        assert!(retry_in(dir.clone(), |_| Err("failed to paste".into())).is_err());
        retry_in(dir.clone(), |got| {
            assert_eq!(got, audio);
            Ok(())
        })
        .unwrap();
        assert!(retry_in(dir.clone(), |_| Ok(())).is_err());
        fs::remove_dir(dir).unwrap();
        let dict = Dictionary::parse("گیت هاب|گیت‌هاب=GitHub\nای پی آی=API");
        assert_eq!(
            dict.apply("گیت هاب، گیت‌هاب و api در rapid"),
            "GitHub، GitHub و API در rapid"
        );
        let data = vec![7u8; 32000];
        let cipher = protect(data.clone(), true).unwrap();
        assert_ne!(cipher, data);
        assert_eq!(protect(cipher, false).unwrap(), data);
    }
}
