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
