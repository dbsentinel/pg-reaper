use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;

pub const APP_NAME: &str = "pg_reaper";
const ENTROPY: &[u8] = b"pg_reaper/v2/dpapi";

/// Diretório de dados do usuário: `%LOCALAPPDATA%\pg_reaper`.
pub fn data_dir() -> PathBuf {
    let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join(APP_NAME)
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn secrets_path() -> PathBuf {
    data_dir().join("secrets.dat")
}

pub fn audit_log_path() -> PathBuf {
    data_dir().join("audit.jsonl")
}

/// Cofre local usando Windows DPAPI (CurrentUser).
/// Fora do Windows, mantém mapa vazio/texto base64 apenas para build cross-platform.
pub fn load_all() -> BTreeMap<String, String> {
    let path = secrets_path();
    let Ok(raw) = fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    let mut map = BTreeMap::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let Ok(blob) = B64.decode(v.trim()) else {
            continue;
        };
        if let Ok(plain) = dpapi_unprotect(&blob) {
            if let Ok(s) = String::from_utf8(plain) {
                map.insert(k.trim().to_string(), s);
            }
        }
    }
    map
}

pub fn get(name: &str) -> Option<String> {
    load_all().remove(name)
}

pub fn set(name: &str, value: &str) -> Result<(), String> {
    let mut all = load_all();
    all.insert(name.to_string(), value.to_string());
    write_all(&all)
}

pub fn remove(name: &str) -> Result<(), String> {
    let mut all = load_all();
    if all.remove(name).is_some() {
        if all.is_empty() {
            let _ = fs::remove_file(secrets_path());
            return Ok(());
        }
        write_all(&all)?;
    }
    Ok(())
}

fn write_all(all: &BTreeMap<String, String>) -> Result<(), String> {
    fs::create_dir_all(data_dir()).map_err(|e| format!("falha ao criar diretorio de dados: {e}"))?;
    let mut lines = vec![
        "# PG REAPER — segredos cifrados com Windows DPAPI (escopo CurrentUser).".to_string(),
        "# Ilegivel para outro usuario ou outra maquina. Nao edite a mao.".to_string(),
    ];
    for (k, v) in all {
        let protected = dpapi_protect(v.as_bytes())?;
        lines.push(format!("{k}={}", B64.encode(protected)));
    }
    fs::write(secrets_path(), lines.join("\n") + "\n")
        .map_err(|e| format!("falha ao gravar secrets.dat: {e}"))
}

#[cfg(windows)]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    use windows_sys::Win32::Foundation::LocalFree;

    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: plain.len() as u32,
            pbData: plain.as_ptr() as *mut u8,
        };
        let entropy = CRYPT_INTEGER_BLOB {
            cbData: ENTROPY.len() as u32,
            pbData: ENTROPY.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        let ok = CryptProtectData(
            &input,
            ptr::null(),
            &entropy,
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        );
        if ok == 0 {
            return Err("CryptProtectData falhou".to_string());
        }
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData as *mut _);
        Ok(slice)
    }
}

#[cfg(windows)]
fn dpapi_unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    use windows_sys::Win32::Foundation::LocalFree;

    unsafe {
        let input = CRYPT_INTEGER_BLOB {
            cbData: blob.len() as u32,
            pbData: blob.as_ptr() as *mut u8,
        };
        let entropy = CRYPT_INTEGER_BLOB {
            cbData: ENTROPY.len() as u32,
            pbData: ENTROPY.as_ptr() as *mut u8,
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        let ok = CryptUnprotectData(
            &input,
            ptr::null_mut(),
            &entropy,
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        );
        if ok == 0 {
            return Err("CryptUnprotectData falhou".to_string());
        }
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData as *mut _);
        Ok(slice)
    }
}

#[cfg(not(windows))]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    Ok(plain.to_vec())
}

#[cfg(not(windows))]
fn dpapi_unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
    Ok(blob.to_vec())
}
