use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use russh::keys::{self, PublicKey};

static LOCK: Mutex<()> = Mutex::new(());

pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|h| h.join(".config")))?;
    Some(base.join("rust-ssh").join("known_hosts"))
}

/// Запоминает ключ: при KeyChanged сначала удаляет старую запись, затем append.
pub fn trust(path: &Path, host: &str, port: u16, key: &PublicKey) -> anyhow::Result<()> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());

    match keys::known_hosts::check_known_hosts_path(host, port, key, path) {
        Ok(true) => return Ok(()), 
        Ok(false) => {}           
        Err(keys::Error::KeyChanged { line }) => remove_line(path, line, host, port)?,
        Err(e) => return Err(e.into()), 
    }
    keys::known_hosts::learn_known_hosts_path(host, port, key, path)?;
    Ok(())
}

/// Удаляет строку `line` (1-based)
fn remove_line(path: &Path, line: usize, host: &str, port: u16) -> anyhow::Result<()> {
    let content = fs::read_to_string(path)?;
    let expected = if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    };

    let mut out = String::new();
    let mut i = 1;
    for  l in content.lines() {
        if l.starts_with("#") {
            continue;
        }
        
        if i == line {
            // страховка: не удалить чужую запись, если номера строк съехали
            anyhow::ensure!(
                l.split(' ').next() == Some(expected.as_str()),
                "строка {line} не принадлежит {expected} — файл меняли извне?"
            );
            continue;
        }
        out.push_str(l);
        out.push('\n');
        i += 1;
    }

    // атомарная перезапись
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, out)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use russh::keys::PrivateKey;
use tempfile::TempDir;

use super::*;

    #[test]
    fn test_default_paath_xdg() {
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", "/tmp/custom_xdg");
        }
        let path = default_path().unwrap();
        assert_eq!(path, PathBuf::from("/tmp/custom_xdg/rust-ssh/known_hosts"));
        unsafe {
            std::env::remove_var("XDG_CONFIG_HOME");
        }
    }

    #[test]
    fn test_trust_new_host() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().join("known_hosts");
        
        let private_key = PrivateKey::random(
            &mut rand::rng(),
            keys::Algorithm::Ed25519,
        ).unwrap();
        let pubkey: PublicKey = private_key.public_key().clone();
        
        assert!(!path.exists());

        trust(&path, "example.com", 22, &pubkey).unwrap();
        
        assert!(path.exists());
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("example.com"));
        assert!(content.contains("ssh-ed25519"));
    }

    #[test]
    fn test_trust_existing_unchanged_key() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().join("known_hosts");
        
        let private_key = PrivateKey::random(
            &mut rand::rng(),
            keys::Algorithm::Ed25519,
        ).unwrap();
        let pubkey: PublicKey = private_key.public_key().clone();

        trust(&path, "example.com", 22, &pubkey).unwrap();
        let content_after_first = fs::read_to_string(&path).unwrap();

        trust(&path, "example.com", 22, &pubkey).unwrap();
        let content_after_second = fs::read_to_string(&path).unwrap();

        assert_eq!(content_after_first, content_after_second)
    }
    
    #[test]
    fn test_trust_changed_key_replaces_old() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().join("known_hosts");
        
        let private_key = PrivateKey::random(
            &mut rand::rng(),
            keys::Algorithm::Ed25519,
        ).unwrap();
        let pubkey_old: PublicKey = private_key.public_key().clone();
        
        let private_key = PrivateKey::random(
            &mut rand::rng(),
            keys::Algorithm::Ed25519,
        ).unwrap();
        let pubkey_new: PublicKey = private_key.public_key().clone();

        keys::known_hosts::learn_known_hosts_path("example.com", 22, &pubkey_old, &path).unwrap();
        
        let content_before = fs::read_to_string(&path).unwrap();
        assert!(content_before.contains(&pubkey_old.to_string()));

        trust(&path, "example.com", 22, &pubkey_new).unwrap();
        let content_after = fs::read_to_string(&path).unwrap();
        
        assert!(!content_after.contains(&pubkey_old.to_string()));
        
        assert!(content_after.contains(&pubkey_new.to_string()));
    }
        #[test]
    fn test_remove_line_safety_check() {
        let temp_dir = TempDir::new().unwrap();
        let path = temp_dir.path().join("known_hosts");
        
        let private_key = PrivateKey::random(
            &mut rand::rng(),
            keys::Algorithm::Ed25519,
        ).unwrap();
        let pubkey: PublicKey = private_key.public_key().clone();
        
        trust(&path, "example.com", 22, &pubkey).unwrap();
        let content_before = fs::read_to_string(&path).unwrap();
        
        let result = remove_line(&path, 1, "INCORRECT", 22);
        let content_after = fs::read_to_string(&path).unwrap();

        assert!(result.is_err());
        
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("не принадлежит"));

        assert_eq!(content_before, content_after);
    }
}
