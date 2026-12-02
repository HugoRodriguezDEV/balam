//! Perfiles guardados. El archivo nunca lleva contraseñas: van al llavero del sistema.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Error, Guard, Result, Target, sharing::SharedProfile};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    Local,
    Staging,
    Production,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub environment: Environment,
    pub target: Target,
    pub read_only: bool,
    pub critical: bool,
    /// Guardar en esta computadora las consultas ejecutadas.
    #[serde(default = "yes")]
    pub history: bool,
    /// Lo que el equipo definió, si el perfil viene de un archivo compartido.
    #[serde(default)]
    pub team: Option<SharedProfile>,
}

fn yes() -> bool {
    true
}

impl Profile {
    pub fn guard(&self) -> Guard {
        Guard {
            read_only: self.read_only,
            critical: self.critical,
        }
    }
}

/// Dónde viven las contraseñas. Es un trait para probar sin tocar el llavero real.
pub trait Secrets: Send + Sync {
    /// `Ok(None)` si no hay contraseña guardada.
    fn get(&self, id: &str) -> Result<Option<String>>;
    fn set(&self, id: &str, password: &str) -> Result<()>;
    fn delete(&self, id: &str) -> Result<()>;
}

pub struct Keychain;

impl Keychain {
    fn entry(id: &str) -> Result<keyring::Entry> {
        let entry = keyring::Entry::new("balam", id);
        // La causa real está en el estado del llavero, no en el error de la entrada.
        if let Err(e) = keyring::Entry::store_status() {
            return Err(Error::Other(format!(
                "No hay un llavero del sistema disponible: {e}"
            )));
        }
        entry.map_err(unavailable)
    }
}

fn unavailable(e: keyring::Error) -> Error {
    Error::Other(format!("El llavero del sistema no respondió: {e}"))
}

impl Secrets for Keychain {
    fn get(&self, id: &str) -> Result<Option<String>> {
        match Self::entry(id)?.get_password() {
            Ok(p) => Ok(Some(p)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(unavailable(e)),
        }
    }
    fn set(&self, id: &str, password: &str) -> Result<()> {
        Self::entry(id)?.set_password(password).map_err(unavailable)
    }
    fn delete(&self, id: &str) -> Result<()> {
        match Self::entry(id)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(unavailable(e)),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    version: u32,
    #[serde(default)]
    profiles: Vec<Profile>,
    #[serde(default)]
    team_file: Option<String>,
}

const VERSION: u32 = 1;

/// La llave incluye el servidor y el usuario: una contraseña guardada nunca puede
/// enviarse a otro destino, aunque el perfil cambie.
fn secret_key(p: &Profile) -> String {
    match p.target.server() {
        Some(s) => format!(
            "{}:{:?}:{}@{}:{}",
            p.id,
            p.target.engine(),
            s.user,
            s.host,
            s.port
        ),
        None => p.id.clone(),
    }
}

pub struct Store {
    path: PathBuf,
    file: File,
    secrets: Box<dyn Secrets>,
}

impl Store {
    pub fn open(path: impl Into<PathBuf>, secrets: Box<dyn Secrets>) -> Result<Self> {
        let path = path.into();
        let file = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => File {
                version: VERSION,
                ..File::default()
            },
            Err(e) => return Err(e.into()),
        };
        // No se sobrescribe un archivo de una versión más nueva.
        if file.version > VERSION {
            return Err(Error::Other(
                "Los perfiles son de una versión más nueva de Balam.".into(),
            ));
        }
        Ok(Self {
            path,
            file,
            secrets,
        })
    }

    pub fn profiles(&self) -> &[Profile] {
        &self.file.profiles
    }

    pub fn get(&self, id: &str) -> Option<&Profile> {
        self.file.profiles.iter().find(|p| p.id == id)
    }

    /// Guarda el perfil. `password: None` conserva la guardada, si sigue siendo el mismo acceso.
    /// Devuelve un aviso si el perfil se guardó pero el llavero falló.
    pub fn save(&mut self, profile: Profile, password: Option<&str>) -> Result<Option<String>> {
        let key = secret_key(&profile);
        let stale = self
            .get(&profile.id)
            .map(secret_key)
            .filter(|old| *old != key);
        let mut profiles = self.file.profiles.clone();
        match profiles.iter_mut().find(|p| p.id == profile.id) {
            Some(old) => *old = profile,
            None => profiles.push(profile),
        }
        self.replace(profiles)?;

        if let Some(old) = stale
            && let Err(e) = self.secrets.delete(&old)
        {
            return Ok(Some(format!(
                "{e}. No se pudo borrar la contraseña anterior."
            )));
        }
        Ok(match password {
            Some(p) if !p.is_empty() => self.secrets.set(&key, p).err().map(|e| {
                format!("{e}. El perfil se guardó sin contraseña; Balam la pedirá cada vez.")
            }),
            _ => None,
        })
    }

    /// Borra el perfil y su contraseña. Devuelve un aviso si el llavero falló.
    pub fn delete(&mut self, id: &str) -> Result<Option<String>> {
        let Some(key) = self.get(id).map(secret_key) else {
            return Ok(None);
        };
        let mut profiles = self.file.profiles.clone();
        profiles.retain(|p| p.id != id);
        self.replace(profiles)?;
        Ok(self
            .secrets
            .delete(&key)
            .err()
            .map(|e| format!("{e}. No se pudo borrar la contraseña guardada.")))
    }

    pub fn password(&self, profile: &Profile) -> Result<Option<String>> {
        self.secrets.get(&secret_key(profile))
    }

    fn replace(&mut self, profiles: Vec<Profile>) -> Result<()> {
        let old = std::mem::replace(&mut self.file.profiles, profiles);
        // Si no se pudo escribir, la memoria no debe decir otra cosa que el disco.
        self.write().inspect_err(|_| self.file.profiles = old)
    }

    pub fn team_file(&self) -> Option<&str> {
        self.file.team_file.as_deref()
    }

    pub fn set_team_file(&mut self, path: Option<String>) -> Result<()> {
        self.file.team_file = path;
        self.write()
    }

    fn write(&self) -> Result<()> {
        write_private(&self.path, &serde_json::to_vec_pretty(&self.file)?)
    }
}

/// Escritura atómica con permisos solo para el usuario.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let temp = path.with_extension("tmp");
    let _ = fs::remove_file(&temp);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temp, path)?;
    Ok(())
}
