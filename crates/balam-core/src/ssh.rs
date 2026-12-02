//! Túnel SSH dentro del núcleo, sin depender del programa `ssh`.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::future::BoxFuture;
use russh::{
    client::{self, AuthResult, KeyboardInteractiveAuthResponse as Interactive},
    keys::{
        Algorithm, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate,
        agent::{AgentIdentity, client::AgentClient},
        known_hosts::{known_host_keys_path, learn_known_hosts_path},
    },
};
use serde::{Deserialize, Serialize};
use tokio::{net::TcpListener, task::JoinHandle};

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ssh {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: Auth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Auth {
    Agent,
    Key { path: String },
    Password,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Question {
    pub text: String,
    /// `false`: es secreto y no se muestra al escribirlo.
    pub echo: bool,
}

/// Lo que solo una persona puede contestar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Prompt {
    /// Primera vez con este servidor: ¿es su huella?
    HostKey { host: String, fingerprint: String },
    Questions {
        title: String,
        instructions: String,
        questions: Vec<Question>,
    },
}

/// `None`: la persona canceló. Las respuestas nunca se guardan.
pub type Prompter = Arc<dyn Fn(Prompt) -> BoxFuture<'static, Option<Vec<String>>> + Send + Sync>;

/// Para pruebas y usos sin interfaz: cancela todo.
pub fn no_prompts() -> Prompter {
    Arc::new(|_| Box::pin(async { None }))
}

pub struct Tunnel {
    local: SocketAddr,
    listener: JoinHandle<()>,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        // Cierra el puerto local y, con él, la conexión SSH.
        self.listener.abort();
    }
}

const CANCELLED: &str = "Se canceló la conexión SSH.";

impl From<russh::Error> for Error {
    fn from(e: russh::Error) -> Self {
        Self::Other(format!("Falló la conexión SSH: {e}"))
    }
}

#[derive(Default)]
struct Seen {
    key: Option<PublicKey>,
}

struct Handler {
    known: Vec<PublicKey>,
    seen: Arc<Mutex<Seen>>,
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        // No se anuncian certificados de host, así que no deberían llegar.
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        self.seen.lock().unwrap().key = Some(key.clone());
        Ok(self.known.iter().any(|k| k.key_data() == key.key_data()))
    }
}

fn default_known_hosts() -> Result<PathBuf> {
    std::env::home_dir()
        .map(|h| h.join(".ssh").join("known_hosts"))
        .ok_or_else(|| Error::Other("No se encontró la carpeta personal.".into()))
}

/// Las líneas `@revoked` no pertenecen a un host concreto para `russh`; aquí bloquean la llave.
fn is_revoked(path: &Path, key: &PublicKey) -> bool {
    let Ok(wanted) = key.to_openssh() else {
        return true;
    };
    let body = wanted.split(' ').nth(1).unwrap_or_default();
    std::fs::read_to_string(path).is_ok_and(|text| {
        text.lines()
            .any(|l| l.starts_with("@revoked") && l.split_whitespace().nth(3) == Some(body))
    })
}

async fn limited<T, E: Into<Error>>(
    secs: u64,
    f: impl Future<Output = std::result::Result<T, E>>,
) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(secs), f)
        .await
        .map_err(|_| Error::Timeout(secs))?
        .map_err(Into::into)
}

type Handle = client::Handle<Handler>;

impl Tunnel {
    pub async fn open(
        ssh: &Ssh,
        secret: Option<&str>,
        to: (&str, u16),
        timeout_secs: u64,
        prompter: &Prompter,
    ) -> Result<Self> {
        let known_hosts = default_known_hosts()?;
        Self::open_with(ssh, secret, to, timeout_secs, prompter, &known_hosts).await
    }

    /// `known_hosts` se puede indicar para no tocar el archivo real en las pruebas.
    pub async fn open_with(
        ssh: &Ssh,
        secret: Option<&str>,
        to: (&str, u16),
        timeout_secs: u64,
        prompter: &Prompter,
        known_hosts: &Path,
    ) -> Result<Self> {
        let mut handle = connect(ssh, timeout_secs, prompter, known_hosts).await?;
        authenticate(&mut handle, ssh, secret, timeout_secs, prompter).await?;
        // Comprueba ahora que el bastión llega a la base, para dar un error claro.
        let probe = handle.channel_open_direct_tcpip(to.0, to.1.into(), "127.0.0.1", 0);
        let channel = limited(timeout_secs, probe).await.map_err(|e| {
            Error::Other(format!(
                "Se entró a {} por SSH, pero desde ahí no se alcanza {}:{}. {e}",
                ssh.host, to.0, to.1
            ))
        })?;
        let _ = channel.close().await;

        // Solo esta computadora puede usar el puerto, y solo mientras dure la sesión.
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let local = listener.local_addr()?;
        let (host, port) = (to.0.to_owned(), to.1);
        let task = tokio::spawn(async move {
            // Vive aquí: al abortar la tarea se cierran también las conexiones abiertas.
            let mut relays = tokio::task::JoinSet::new();
            let mut alive = tokio::time::interval(Duration::from_secs(1));
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((mut socket, from)) = accepted else { break };
                        let opened = handle
                            .channel_open_direct_tcpip(host.as_str(), port.into(), "127.0.0.1", from.port().into())
                            .await;
                        // Si falla, soltar el socket avisa a quien se conectó.
                        if let Ok(channel) = opened {
                            relays.spawn(async move {
                                let mut remote = channel.into_stream();
                                let _ = tokio::io::copy_bidirectional(&mut socket, &mut remote).await;
                            });
                        }
                    }
                    // Al caer el SSH se cierran los sockets locales y la sesión se entera.
                    _ = alive.tick() => if handle.is_closed() { break },
                    _ = relays.join_next(), if !relays.is_empty() => {}
                }
            }
        });
        Ok(Self {
            local,
            listener: task,
        })
    }

    pub fn port(&self) -> u16 {
        self.local.port()
    }
}

async fn connect(
    ssh: &Ssh,
    timeout_secs: u64,
    prompter: &Prompter,
    known_hosts: &Path,
) -> Result<Handle> {
    for attempt in 0..2 {
        let known: Vec<_> = known_host_keys_path(&ssh.host, ssh.port, known_hosts)
            .map_err(|e| Error::Other(format!("No se pudo leer known_hosts: {e}")))?
            .into_iter()
            .map(|(_, key)| key)
            .filter(|k| !is_revoked(known_hosts, k))
            .collect();
        let mut config = client::Config {
            // Una red muda se detecta tras cuatro intervalos: 48 s.
            keepalive_interval: Some(Duration::from_secs(12)),
            keepalive_max: 3,
            nodelay: true,
            ..Default::default()
        };
        if !known.is_empty() {
            // Pedir el tipo de llave que ya se conoce evita un falso "cambió".
            let algorithms: Vec<Algorithm> = config
                .preferred
                .key
                .iter()
                .filter(|a| known.iter().any(|k| same_family(a, &k.algorithm())))
                .cloned()
                .collect();
            if !algorithms.is_empty() {
                config.preferred.key = algorithms.into();
            }
        }
        let seen = Arc::new(Mutex::new(Seen::default()));
        let handler = Handler {
            known: known.clone(),
            seen: Arc::clone(&seen),
        };
        let connecting = client::connect(Arc::new(config), (ssh.host.as_str(), ssh.port), handler);
        let limit = Duration::from_secs(timeout_secs);
        let error = match tokio::time::timeout(limit, connecting).await {
            Ok(Ok(handle)) => return Ok(handle),
            // El servidor ya no ofrece ningún tipo de llave conocido: también es un cambio.
            Ok(Err(russh::Error::NoCommonAlgo {
                kind: russh::AlgorithmKind::Key,
                ..
            })) if !known.is_empty() => return Err(changed(ssh)),
            Ok(Err(e)) => e.into(),
            Err(_) => Error::Other(format!(
                "El servidor SSH {} no respondió en {timeout_secs} segundos.",
                ssh.host
            )),
        };
        let Some(key) = seen.lock().unwrap().key.take() else {
            return Err(error);
        };
        if is_revoked(known_hosts, &key) {
            return Err(Error::Other(format!(
                "La llave de {} está revocada en known_hosts.",
                ssh.host
            )));
        }
        if known.iter().any(|k| k.key_data() == key.key_data()) {
            return Err(error);
        }
        if !known.is_empty() {
            return Err(changed(ssh));
        }
        if attempt == 1 {
            return Err(error);
        }
        // La pregunta va fuera del saludo SSH: así el límite de tiempo no corre mientras se lee.
        let fingerprint = key.fingerprint(Default::default()).to_string();
        let host = format!("{}:{}", ssh.host, ssh.port);
        prompter(Prompt::HostKey { host, fingerprint })
            .await
            .ok_or_else(|| Error::Other(CANCELLED.into()))?;
        learn_known_hosts_path(&ssh.host, ssh.port, &key, known_hosts)
            .map_err(|e| Error::Other(format!("No se pudo guardar la huella: {e}")))?;
    }
    unreachable!()
}

fn same_family(a: &Algorithm, b: &Algorithm) -> bool {
    matches!((a, b), (Algorithm::Rsa { .. }, Algorithm::Rsa { .. })) || a == b
}

fn changed(ssh: &Ssh) -> Error {
    Error::Other(format!(
        "La huella de {} cambió y no se abrió la conexión. Puede ser un servidor reinstalado o alguien \
         haciéndose pasar por él. Confírmalo con quien lo administra antes de editar known_hosts.",
        ssh.host
    ))
}

async fn authenticate(
    handle: &mut Handle,
    ssh: &Ssh,
    secret: Option<&str>,
    secs: u64,
    prompter: &Prompter,
) -> Result<()> {
    let first = match &ssh.auth {
        Auth::Password => {
            let password = match secret {
                Some(s) => s.to_owned(),
                None => ask(prompter, format!("Contraseña SSH de {}", ssh.user)).await?,
            };
            limited(secs, handle.authenticate_password(&ssh.user, password)).await?
        }
        Auth::Key { path } => {
            let key = load_key(path, secret, prompter).await?;
            let hash = limited(secs, handle.best_supported_rsa_hash())
                .await?
                .flatten();
            let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
            limited(secs, handle.authenticate_publickey(&ssh.user, key)).await?
        }
        Auth::Agent => with_agent(handle, &ssh.user, secs).await?,
    };
    let AuthResult::Failure {
        remaining_methods,
        partial_success,
    } = first
    else {
        return Ok(());
    };
    if !remaining_methods.contains(&russh::MethodKind::KeyboardInteractive) {
        return Err(Error::Other(format!(
            "{} no aceptó el acceso SSH de {}.",
            ssh.host, ssh.user
        )));
    }
    // Segundo factor, o un servidor que pide la contraseña en forma de pregunta.
    // La contraseña guardada solo responde a una pregunta de contraseña que aún no se hizo.
    let untried = ssh.auth == Auth::Password
        && !partial_success
        && !remaining_methods.contains(&russh::MethodKind::Password);
    let saved = secret.filter(|_| untried);
    second_factor(handle, ssh, saved, secs, prompter).await
}

/// Un código vencido se puede repetir sin volver a empezar.
async fn second_factor(
    handle: &mut Handle,
    ssh: &Ssh,
    saved: Option<&str>,
    secs: u64,
    prompter: &Prompter,
) -> Result<()> {
    let mut saved = saved;
    for _ in 0..3 {
        let start = handle.authenticate_keyboard_interactive_start(&ssh.user, None);
        let mut reply = limited(secs, start).await?;
        loop {
            match reply {
                Interactive::Success => return Ok(()),
                Interactive::Failure { .. } => break,
                Interactive::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => {
                    let answers = if prompts.is_empty() {
                        Vec::new()
                    } else if let (Some(password), [only]) = (saved, prompts.as_slice())
                        && !only.echo
                        && asks_password(&only.prompt)
                    {
                        saved = None;
                        vec![password.to_owned()]
                    } else {
                        let title = if name.is_empty() {
                            format!("Verificación de {}", ssh.host)
                        } else {
                            name
                        };
                        let questions: Vec<_> = prompts
                            .into_iter()
                            .map(|p| Question {
                                text: p.prompt,
                                echo: p.echo,
                            })
                            .collect();
                        let expected = questions.len();
                        prompter(Prompt::Questions {
                            title,
                            instructions,
                            questions,
                        })
                        .await
                        .filter(|a| a.len() == expected)
                        .ok_or_else(|| Error::Other(CANCELLED.into()))?
                    };
                    let respond = handle.authenticate_keyboard_interactive_respond(answers);
                    reply = limited(secs, respond).await?;
                }
            }
        }
    }
    Err(Error::Other(
        "El servidor no aceptó el código de verificación.".into(),
    ))
}

/// "One-time password" es un código, no la contraseña.
fn asks_password(prompt: &str) -> bool {
    let p = prompt.trim().to_lowercase();
    p.ends_with("password:") && !p.contains("one-time") && !p.contains("otp")
}

async fn ask(prompter: &Prompter, text: String) -> Result<String> {
    prompter(Prompt::Questions {
        title: "SSH".into(),
        instructions: String::new(),
        questions: vec![Question { text, echo: false }],
    })
    .await
    .and_then(|mut a| a.pop())
    .ok_or_else(|| Error::Other(CANCELLED.into()))
}

async fn load_key(
    path: &str,
    passphrase: Option<&str>,
    prompter: &Prompter,
) -> Result<russh::keys::PrivateKey> {
    use russh::keys::{Error as KeyError, load_secret_key};
    let failed = |e: KeyError| Error::Other(format!("No se pudo usar la llave SSH: {e}"));
    match load_secret_key(path, passphrase) {
        Ok(key) => Ok(key),
        Err(KeyError::KeyIsEncrypted) => {
            let typed = ask(prompter, "Frase de la llave SSH".into()).await?;
            load_secret_key(path, Some(&typed)).map_err(failed)
        }
        Err(e) if passphrase.is_some() => Err(Error::Other(format!(
            "No se pudo abrir la llave SSH con esa frase: {e}"
        ))),
        Err(e) => Err(failed(e)),
    }
}

async fn with_agent(handle: &mut Handle, user: &str, secs: u64) -> Result<AuthResult> {
    let failed =
        |e: &dyn std::fmt::Display| Error::Other(format!("El agente SSH no respondió: {e}"));
    #[cfg(unix)]
    let mut agent = AgentClient::connect_env()
        .await
        .map_err(|e| failed(&e))?
        .dynamic();
    #[cfg(windows)]
    let mut agent = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent")
        .await
        .map_err(|e| failed(&e))?
        .dynamic();
    let identities = agent.request_identities().await.map_err(|e| failed(&e))?;
    let hash = limited(secs, handle.best_supported_rsa_hash())
        .await?
        .flatten();
    let mut last = None;
    for identity in identities {
        let AgentIdentity::PublicKey { key, .. } = identity else {
            continue;
        };
        let hash = hash.filter(|_| matches!(key.algorithm(), Algorithm::Rsa { .. }));
        // Sin límite corto: el agente puede pedir tocar una llave física.
        let result = handle
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await
            .map_err(|e| failed(&e))?;
        match result {
            AuthResult::Failure {
                partial_success: false,
                ..
            } => last = Some(result),
            done => return Ok(done),
        }
    }
    last.ok_or_else(|| Error::Other("El agente SSH no tiene llaves cargadas.".into()))
}
