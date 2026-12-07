//! El canal entre `balam-cli` y la app de Balam abierta.
//!
//! La app atiende en un socket local que solo tu usuario puede abrir (una tubería con
//! nombre en Windows). Cada llamada es una línea JSON de ida; de vuelta llegan cero o
//! más avisos (`waiting`) y una respuesta final. Las contraseñas nunca pasan por aquí:
//! la app abre la conexión con lo que ya tiene.

use std::{
    io::{self, BufRead, BufReader, Write},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Lo más grande que se acepta en una petición: un SQL enorme no debe tumbar la app.
pub const MAX_REQUEST: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum Request {
    /// Las conexiones guardadas, sin contraseñas.
    List,
    Tables {
        connection: String,
    },
    Columns {
        connection: String,
        table: String,
    },
    Query {
        connection: String,
        sql: String,
    },
    /// Cierra la sesión que la terminal abrió con esa conexión.
    Close {
        connection: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fail {
    /// La terminal está apagada en Configuración.
    Disabled,
    /// No hay una conexión con ese nombre.
    NotFound,
    /// Una persona dijo que no en la ventana de Balam.
    Refused,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Response {
    /// Algo tarda porque espera a una persona; no es la respuesta final.
    Waiting {
        message: String,
    },
    Ok {
        data: Value,
    },
    Error {
        kind: Fail,
        message: String,
    },
}

impl Response {
    pub fn is_final(&self) -> bool {
        !matches!(self, Response::Waiting { .. })
    }
}

/// Dónde atiende la app para este usuario.
pub fn address() -> PathBuf {
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap_or_default();
        let user: String = user.chars().filter(|c| c.is_alphanumeric()).collect();
        PathBuf::from(format!(r"\\.\pipe\balam-terminal-{user}"))
    }
    #[cfg(not(windows))]
    {
        let base = dirs::runtime_dir()
            .or_else(dirs::cache_dir)
            .unwrap_or_else(std::env::temp_dir);
        base.join("balam").join("terminal.sock")
    }
}

#[derive(Debug)]
pub enum CallError {
    /// No hay ninguna app de Balam atendiendo.
    NotRunning,
    Io(io::Error),
    /// La app respondió algo que este CLI no entiende: versiones distintas.
    Garbled(String),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::NotRunning => write!(
                f,
                "Balam no está abierto. Ábrelo y activa Configuración › Terminal."
            ),
            CallError::Io(e) => write!(f, "No se pudo hablar con Balam: {e}"),
            CallError::Garbled(line) => write!(
                f,
                "Balam respondió algo inesperado; ¿balam-cli y la app son de versiones distintas? {line}"
            ),
        }
    }
}

impl std::error::Error for CallError {}

/// Llama a la app. `on_wait` recibe los avisos mientras una persona decide.
pub fn call(request: &Request, on_wait: impl FnMut(&str)) -> Result<Response, CallError> {
    call_at(&address(), request, on_wait)
}

pub fn call_at(
    at: &std::path::Path,
    request: &Request,
    mut on_wait: impl FnMut(&str),
) -> Result<Response, CallError> {
    let stream = open(at)?;
    let mut writer = stream.try_clone_stream().map_err(CallError::Io)?;
    let mut line = serde_json::to_string(request).map_err(|e| CallError::Garbled(e.to_string()))?;
    line.push('\n');
    writer.write_all(line.as_bytes()).map_err(CallError::Io)?;
    writer.flush().map_err(CallError::Io)?;
    let mut reader = BufReader::new(stream);
    loop {
        let mut got = String::new();
        if reader.read_line(&mut got).map_err(CallError::Io)? == 0 {
            return Err(CallError::Garbled(
                "la conexión se cerró sin respuesta".into(),
            ));
        }
        let response: Response =
            serde_json::from_str(got.trim_end()).map_err(|_| CallError::Garbled(got.clone()))?;
        match response {
            Response::Waiting { message } => on_wait(&message),
            last => return Ok(last),
        }
    }
}

trait CloneStream: Sized {
    fn try_clone_stream(&self) -> io::Result<Self>;
}

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(unix)]
impl CloneStream for Stream {
    fn try_clone_stream(&self) -> io::Result<Self> {
        self.try_clone()
    }
}
#[cfg(unix)]
fn open(at: &std::path::Path) -> Result<Stream, CallError> {
    Stream::connect(at).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => CallError::NotRunning,
        _ => CallError::Io(e),
    })
}

#[cfg(windows)]
type Stream = std::fs::File;
#[cfg(windows)]
impl CloneStream for Stream {
    fn try_clone_stream(&self) -> io::Result<Self> {
        self.try_clone()
    }
}
#[cfg(windows)]
fn open(at: &std::path::Path) -> Result<Stream, CallError> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(at)
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => CallError::NotRunning,
            _ => CallError::Io(e),
        })
}

#[cfg(any(feature = "server", test))]
pub mod server {
    //! Lo que usa la app para atender.

    use std::{future::Future, path::Path};

    use tokio::{
        io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
        sync::mpsc,
    };

    use super::{Fail, MAX_REQUEST, Request, Response};

    /// Por dónde la respuesta vuelve al CLI: avisos y, al final, el resultado.
    pub type Reply = mpsc::UnboundedSender<Response>;

    /// Atiende hasta que falle el socket. Cada llamada corre en su propia tarea.
    pub async fn serve<H, F>(at: &Path, handler: H) -> std::io::Result<()>
    where
        H: Fn(Request, Reply) -> F + Clone + Send + Sync + 'static,
        F: Future<Output = ()> + Send + 'static,
    {
        listen(at, handler).await
    }

    async fn answer<S, H, F>(stream: S, handler: H)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
        H: Fn(Request, Reply) -> F,
        F: Future<Output = ()> + Send + 'static,
    {
        let (read, mut write) = tokio::io::split(stream);
        let mut reader = BufReader::new(read.take(MAX_REQUEST));
        let mut line = String::new();
        let (tx, mut rx) = mpsc::unbounded_channel();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) => match serde_json::from_str::<Request>(line.trim_end()) {
                Ok(request) => {
                    tokio::spawn(handler(request, tx));
                }
                Err(e) => {
                    let _ = tx.send(Response::Error {
                        kind: Fail::Failed,
                        message: format!("Petición no válida: {e}"),
                    });
                }
            },
        }
        while let Some(response) = rx.recv().await {
            let last = response.is_final();
            let Ok(mut text) = serde_json::to_string(&response) else {
                break;
            };
            text.push('\n');
            if write.write_all(text.as_bytes()).await.is_err() || last {
                break;
            }
        }
        let _ = write.shutdown().await;
    }

    #[cfg(unix)]
    async fn listen<H, F>(at: &Path, handler: H) -> std::io::Result<()>
    where
        H: Fn(Request, Reply) -> F + Clone + Send + Sync + 'static,
        F: Future<Output = ()> + Send + 'static,
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if let Some(dir) = at.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        if at.exists() {
            // Si otra ventana de Balam ya atiende, no se le quita el socket.
            if std::os::unix::net::UnixStream::connect(at).is_ok() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AddrInUse,
                    "otra ventana de Balam ya atiende a la terminal",
                ));
            }
            std::fs::remove_file(at)?;
        }
        let listener = tokio::net::UnixListener::bind(at)?;
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o600))?;
        loop {
            let (stream, _) = listener.accept().await?;
            tokio::spawn(answer(stream, handler.clone()));
        }
    }

    #[cfg(windows)]
    async fn listen<H, F>(at: &Path, handler: H) -> std::io::Result<()>
    where
        H: Fn(Request, Reply) -> F + Clone + Send + Sync + 'static,
        F: Future<Output = ()> + Send + 'static,
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let mut first = true;
        loop {
            let pipe = ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create(at)?;
            first = false;
            pipe.connect().await?;
            tokio::spawn(answer(pipe, handler.clone()));
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_call_gets_its_notices_and_answer() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join("b").join("t.sock");
        let serving = at.clone();
        tokio::spawn(async move {
            server::serve(&serving, |request, reply: server::Reply| async move {
                let _ = reply.send(Response::Waiting {
                    message: "espera".into(),
                });
                let _ = reply.send(Response::Ok {
                    data: serde_json::to_value(request).unwrap(),
                });
            })
            .await
        });
        while !at.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&at).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(at.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        let asked = Request::Query {
            connection: "Aves".into(),
            sql: "select 'ñ'".into(),
        };
        let (at2, asked2) = (at.clone(), asked.clone());
        let (notices, got) = tokio::task::spawn_blocking(move || {
            let mut notices = vec![];
            let got = call_at(&at2, &asked2, |m| notices.push(m.to_owned())).unwrap();
            (notices, got)
        })
        .await
        .unwrap();
        assert_eq!(notices, ["espera"]);
        assert_eq!(
            got,
            Response::Ok {
                data: serde_json::to_value(&asked).unwrap()
            }
        );

        // Una segunda app no le quita el socket a la primera.
        let second = server::serve(&at, |_, _: server::Reply| async {}).await;
        assert_eq!(second.unwrap_err().kind(), io::ErrorKind::AddrInUse);
    }

    #[test]
    fn without_the_app_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let err = call_at(&dir.path().join("nadie.sock"), &Request::List, |_| {}).unwrap_err();
        assert!(matches!(err, CallError::NotRunning), "{err:?}");
    }
}
