//! Perfiles guardados. El archivo nunca lleva contraseñas: van al llavero del sistema.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Error, Guard, Place, Result, TlsMode, sharing::SharedProfile, ssh::Auth};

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
    pub target: Place,
    pub read_only: bool,
    pub critical: bool,
    /// Guardar en esta computadora las consultas ejecutadas.
    #[serde(default = "yes")]
    pub history: bool,
    /// Acepta un motor NoSQL en producción sin SSH ni TLS.
    #[serde(default)]
    pub allow_plain: bool,
    /// Referencia del proyecto de Supabase. Sin ella, Balam nunca lo contacta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supabase: Option<String>,
    /// Lo que el equipo definió, si el perfil viene de un archivo compartido.
    #[serde(default)]
    pub team: Option<SharedProfile>,
}

fn yes() -> bool {
    true
}

impl Profile {
    /// MongoDB y Redis suelen quedar abiertos en la red: en producción, sin cifrar no se entra.
    pub fn check_exposure(&self) -> Result<()> {
        let Place::NoSql(_) = &self.target else {
            return Ok(());
        };
        let covered = self
            .target
            .server()
            .is_some_and(|s| s.ssh.is_some() || s.tls.mode != TlsMode::Disabled);
        if covered || self.allow_plain || self.environment != Environment::Production {
            return Ok(());
        }
        Err(Error::Other(
            "Es producción y la conexión no usa SSH ni TLS: la contraseña y los datos viajarían sin cifrar. Actívalos, o acéptalo en el perfil.".into(),
        ))
    }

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
        Some(s) => {
            let key = format!(
                "{}:{:?}:{}@{}:{}",
                p.id,
                p.target.kind(),
                s.user,
                s.host,
                s.port
            );
            // Los otros nodos también reciben la contraseña, y con SRV los decide el DNS.
            let key = match p.target.cluster() {
                Some(c) => format!("{key}:srv={}:{}", c.srv, c.others.join(",")),
                None => key,
            };
            // `10.0.0.5` detrás de otro bastión es otro servidor.
            match &s.ssh {
                Some(ssh) => format!("{key}:via:{}:{}", ssh.host, ssh.port),
                None => key,
            }
        }
        None => p.id.clone(),
    }
}

/// Incluye el método: la frase de una llave nunca se envía como contraseña.
fn ssh_key(p: &Profile) -> Option<String> {
    let ssh = p.target.server()?.ssh.as_ref()?;
    let method = match &ssh.auth {
        Auth::Agent => return None,
        Auth::Key { path } => format!("key:{path}"),
        Auth::Password => "password".into(),
    };
    Some(format!(
        "{}:ssh:{}@{}:{}:{method}",
        p.id, ssh.user, ssh.host, ssh.port
    ))
}

/// Un token por perfil y proyecto: cambiar de proyecto lo olvida.
fn supabase_key(p: &Profile) -> Option<String> {
    let reference = p.supabase.as_ref()?;
    Some(format!("{}:supabase:{reference}", p.id))
}

fn secret_keys(p: &Profile) -> Vec<String> {
    std::iter::once(secret_key(p))
        .chain(ssh_key(p))
        .chain(supabase_key(p))
        .collect()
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
        let keep = secret_keys(&profile);
        let mut stale = self.get(&profile.id).map(secret_keys).unwrap_or_default();
        stale.retain(|old| !keep.contains(old));
        let mut profiles = self.file.profiles.clone();
        match profiles.iter_mut().find(|p| p.id == profile.id) {
            Some(old) => *old = profile,
            None => profiles.push(profile),
        }
        self.replace(profiles)?;

        if let Err(e) = self.forget(&stale) {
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
        let Some(keys) = self.get(id).map(secret_keys) else {
            return Ok(None);
        };
        let mut profiles = self.file.profiles.clone();
        profiles.retain(|p| p.id != id);
        self.replace(profiles)?;
        Ok(self
            .forget(&keys)
            .err()
            .map(|e| format!("{e}. No se pudo borrar la contraseña guardada.")))
    }

    /// Intenta borrar todas aunque alguna falle.
    fn forget(&self, keys: &[String]) -> Result<()> {
        let mut result = Ok(());
        for key in keys {
            result = result.and(self.secrets.delete(key));
        }
        result
    }

    /// Contraseña SSH o frase de la llave. `None` si no hay o no se usa.
    pub fn ssh_secret(&self, profile: &Profile) -> Result<Option<String>> {
        ssh_key(profile).map_or(Ok(None), |k| self.secrets.get(&k))
    }

    pub fn supabase_token(&self, profile: &Profile) -> Result<Option<String>> {
        supabase_key(profile).map_or(Ok(None), |k| self.secrets.get(&k))
    }

    /// Conecta el perfil con un proyecto, o lo olvida. Sin llavero no se guarda nada: el token da
    /// acceso a toda la cuenta.
    pub fn set_supabase(&mut self, id: &str, project: Option<(&str, &str)>) -> Result<Profile> {
        let mut profile = self
            .get(id)
            .cloned()
            .ok_or_else(|| Error::Other("El perfil ya no existe.".into()))?;
        if !matches!(profile.target, Place::Sql(crate::Target::Postgres(_))) {
            return Err(Error::Other("Supabase usa PostgreSQL.".into()));
        }
        let old = supabase_key(&profile);
        profile.supabase = project.map(|(reference, _)| reference.to_owned());
        if let Some((reference, token)) = project {
            crate::supabase::check_reference(reference)?;
            if let Some(key) = supabase_key(&profile) {
                self.secrets.set(&key, token)?;
            }
        } else if let Some(key) = old {
            // Si el llavero falla, el perfil sigue conectado y se puede reintentar.
            self.secrets.delete(&key)?;
        }
        self.save(profile.clone(), None)?;
        Ok(profile)
    }

    /// Guarda el secreto SSH de un perfil ya guardado.
    pub fn set_ssh_secret(&self, id: &str, secret: &str) -> Result<()> {
        match self.get(id).and_then(ssh_key) {
            Some(key) => self.secrets.set(&key, secret),
            None => Ok(()),
        }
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
