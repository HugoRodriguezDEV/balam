//! Perfiles de equipo: un archivo sin usuarios, contraseñas, llaves ni rutas locales.

use serde::{Deserialize, Serialize};

use crate::{
    Cluster, Error, Kind, Mongo, NoSql, Place, Result, Server, Target, Tls, TlsMode,
    default_timeout,
    profiles::{Environment, Profile, Store},
};

/// `deny_unknown_fields`: un archivo ajeno solo puede traer estos datos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedProfile {
    pub id: String,
    pub name: String,
    pub environment: Environment,
    pub engine: Kind,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub tls: TlsMode,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    pub read_only: bool,
    pub critical: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster: Option<Cluster>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SharedFile {
    balam_team_profiles: u32,
    profiles: Vec<SharedProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    pub shared: SharedProfile,
    pub is_new: bool,
    /// Cambia el servidor: al aplicarlo se olvida la contraseña guardada.
    pub server_changed: bool,
    /// Quita protecciones que el perfil local tiene hoy.
    pub weakens: bool,
}

/// Texto exacto que se guardará. SQLite se omite porque su destino es una ruta local.
pub fn export(profiles: &[&Profile]) -> Result<String> {
    let profiles: Vec<_> = profiles.iter().filter_map(|p| to_shared(p)).collect();
    if profiles.is_empty() {
        return Err(Error::Other(
            "No hay perfiles de servidor para compartir.".into(),
        ));
    }
    Ok(serde_json::to_string_pretty(&SharedFile {
        balam_team_profiles: 1,
        profiles,
    })?)
}

fn to_shared(p: &Profile) -> Option<SharedProfile> {
    let s = p.target.server()?;
    Some(SharedProfile {
        id: p.id.clone(),
        name: p.name.clone(),
        environment: p.environment,
        engine: p.target.kind(),
        host: s.host.clone(),
        port: s.port,
        database: s.database.clone(),
        tls: s.tls.mode,
        timeout_secs: s.timeout_secs,
        read_only: p.read_only,
        critical: p.critical,
        cluster: p.target.cluster().cloned(),
    })
}

/// Qué cambiaría en los perfiles locales. No modifica nada.
pub fn changes(store: &Store, text: &str) -> Result<Vec<Change>> {
    let file: SharedFile = serde_json::from_str(text)?;
    if file.balam_team_profiles != 1 {
        return Err(Error::Other(
            "El archivo es de una versión más nueva de Balam.".into(),
        ));
    }
    if file.profiles.iter().any(|p| p.engine == Kind::Sqlite) {
        return Err(Error::Other(
            "Un perfil de equipo no puede abrir archivos locales.".into(),
        ));
    }
    Ok(file
        .profiles
        .into_iter()
        .filter_map(|shared| {
            let local = store.get(&shared.id);
            if local.is_some_and(|l| l.team.as_ref() == Some(&shared)) {
                return None;
            }
            let server_changed = local.is_some_and(|l| {
                l.target.kind() != shared.engine
                    || l.target
                        .server()
                        .is_none_or(|s| s.host != shared.host || s.port != shared.port)
                    // Los nodos también reciben la contraseña.
                    || l.target.cluster() != shared.cluster.as_ref()
            });
            Some(Change {
                weakens: local.is_some_and(|l| weakens(l, &shared)),
                is_new: local.is_none(),
                server_changed,
                shared,
            })
        })
        .collect())
}

fn weakens(local: &Profile, shared: &SharedProfile) -> bool {
    (local.read_only && !shared.read_only)
        || (local.critical && !shared.critical)
        || (local.environment == Environment::Production
            && shared.environment != Environment::Production)
        || local
            .target
            .server()
            .is_some_and(|s| shared.tls < s.tls.mode)
}

/// Aplica un cambio ya aceptado por el usuario. Conserva su usuario y sus certificados.
pub fn apply(store: &mut Store, shared: SharedProfile) -> Result<()> {
    let history = store.get(&shared.id).is_none_or(|p| p.history);
    // Es una decisión personal: un archivo del equipo no la toma ni la conserva en otro servidor.
    let same_server = store.get(&shared.id).is_some_and(|p| {
        p.target
            .server()
            .is_some_and(|s| s.host == shared.host && s.port == shared.port)
            && p.target.cluster() == shared.cluster.as_ref()
    });
    let allow_plain = same_server && store.get(&shared.id).is_some_and(|p| p.allow_plain);
    let supabase = store
        .get(&shared.id)
        .filter(|_| same_server && shared.engine == Kind::Postgres)
        .and_then(|p| p.supabase.clone());
    let old = store
        .get(&shared.id)
        .and_then(|p| p.target.server().cloned());
    let server = Server {
        // El bastión es un acceso personal: no viaja en el archivo.
        ssh: old.as_ref().and_then(|s| s.ssh.clone()),
        host: shared.host.clone(),
        port: shared.port,
        database: shared.database.clone(),
        timeout_secs: shared.timeout_secs,
        user: old.as_ref().map(|s| s.user.clone()).unwrap_or_default(),
        tls: Tls {
            mode: shared.tls,
            ..old.map(|s| s.tls).unwrap_or_default()
        },
    };
    let target = match shared.engine {
        Kind::Postgres => Target::Postgres(server).into(),
        Kind::Mysql => Target::Mysql(server).into(),
        Kind::Mssql => Target::Mssql(server).into(),
        Kind::Redis => Place::NoSql(NoSql::Redis(server)),
        Kind::Mongo => Place::NoSql(NoSql::Mongo(Mongo {
            server,
            cluster: shared.cluster.clone().unwrap_or_default(),
        })),
        Kind::Sqlite => {
            return Err(Error::Other(
                "Un perfil de equipo no puede abrir archivos locales.".into(),
            ));
        }
    };
    store
        .save(
            Profile {
                id: shared.id.clone(),
                name: shared.name.clone(),
                environment: shared.environment,
                target,
                read_only: shared.read_only,
                critical: shared.critical,
                history,
                allow_plain,
                supabase,
                team: Some(shared),
            },
            None,
        )
        .map(|_| ())
}
