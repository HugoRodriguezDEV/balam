//! Edge Functions de un proyecto de Supabase, con su Management API. Es lo único de Balam que
//! habla con un servicio ajeno, y solo si el perfil lo tiene configurado.

use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, StatusCode,
    body::Bytes,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST, HeaderValue, USER_AGENT},
};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;

use crate::{
    Confirmation, Error, Execution, Guard, Result, Risk, Server, Tls, TlsMode,
    session::{Asked, Gate},
    tls,
};

const API: &str = "api.supabase.com";
const WAIT: Duration = Duration::from_secs(60);
const MAX_BODY: usize = 20 * 1024 * 1024;
const MAX_FILE: u64 = 2 * 1024 * 1024;
const MAX_FILES: usize = 500;

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

pub fn check_reference(reference: &str) -> Result<()> {
    match reference.len() == 20 && reference.bytes().all(|b| b.is_ascii_lowercase()) {
        true => Ok(()),
        false => Err(other(
            "La referencia del proyecto son 20 letras minúsculas. Está en la dirección del panel: supabase.com/dashboard/project/…",
        )),
    }
}

fn check_slug(slug: &str) -> Result<()> {
    let first = slug.starts_with(|c: char| c.is_ascii_alphabetic());
    match first
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        true => Ok(()),
        false => Err(other(
            "El nombre de la función empieza con una letra y solo lleva letras, números, guiones y guiones bajos.",
        )),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Function {
    pub slug: String,
    pub name: String,
    pub status: String,
    pub version: i64,
    /// Milisegundos desde 1970.
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default)]
    pub verify_jwt: Option<bool>,
    #[serde(default)]
    pub entrypoint_path: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Overview {
    /// El nombre del proyecto, que se escribe para confirmar en producción.
    pub project: String,
    pub functions: Vec<Function>,
    /// Solo los nombres: el valor que manda la API ni siquiera se lee.
    pub secrets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct File {
    /// Relativa a la carpeta de la función, como `index.ts` o `../_shared/cors.ts`.
    pub path: String,
    /// `None`: no es texto.
    pub text: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Source {
    pub files: Vec<File>,
    /// Por qué no se pudo leer el código.
    pub problem: Option<String>,
}

/// Lo que se subirá desde una carpeta con la estructura de la CLI de Supabase.
#[derive(Debug, Serialize)]
pub struct Local {
    pub slug: String,
    pub files: Vec<File>,
    /// Lo que queda fuera, como `.env` y los archivos que no son texto.
    pub skipped: Vec<String>,
    #[serde(skip)]
    entrypoint: String,
    #[serde(skip)]
    import_map: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Publish {
    pub folder: PathBuf,
    pub slug: String,
    pub verify_jwt: bool,
    /// La versión que la persona vio; `None` si la función no existía.
    pub seen: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Done {
    Done {
        warning: Option<String>,
    },
    #[serde(untagged)]
    Question(Execution),
}

struct Reply {
    kind: String,
    body: Bytes,
}

// Sin `Debug`: contiene el token.
pub struct Supabase {
    server: Server,
    reference: String,
    token: String,
    gate: Gate,
}

impl Supabase {
    /// Falla si el perfil no tiene proyecto o token: nada se conecta por omisión.
    pub fn new(reference: Option<&str>, token: Option<String>) -> Result<Self> {
        let server = Server {
            host: API.into(),
            port: 443,
            user: String::new(),
            database: String::new(),
            tls: Tls::default(),
            timeout_secs: 10,
            ssh: None,
        };
        Self::at(server, reference, token)
    }

    /// Contra otro servidor, para las pruebas. El certificado se verifica siempre.
    pub fn at(mut server: Server, reference: Option<&str>, token: Option<String>) -> Result<Self> {
        let (Some(reference), Some(token)) = (reference, token) else {
            return Err(other(
                "Este perfil no está conectado con un proyecto de Supabase.",
            ));
        };
        check_reference(reference)?;
        server.tls.mode = TlsMode::VerifyFull;
        Ok(Self {
            server,
            reference: reference.to_owned(),
            token,
            gate: Gate::default(),
        })
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        accept: &str,
        body: Option<(String, Vec<u8>)>,
    ) -> Result<Reply> {
        let writes = method != Method::GET;
        let work = self.exchange(method, path, accept, body);
        let result = tokio::time::timeout(WAIT, work).await;
        result.unwrap_or_else(|_| {
            Err(other(match writes {
                true => "Supabase no respondió en 60 segundos. No se sabe si el cambio se aplicó y no se reintentó: vuelve a cargar la lista.",
                false => "Supabase no respondió en 60 segundos.",
            }))
        })
    }

    async fn exchange(
        &self,
        method: Method,
        path: &str,
        accept: &str,
        body: Option<(String, Vec<u8>)>,
    ) -> Result<Reply> {
        let writes = method != Method::GET;
        let address = (self.server.host.as_str(), self.server.port);
        let tcp = TcpStream::connect(address)
            .await
            .map_err(|e| other(format!("No se pudo llegar a Supabase: {e}")))?;
        let stream = tls::wrap(&self.server, tcp).await?;
        let lost = |e: hyper::Error| {
            other(match writes {
                true => format!(
                    "Se cortó la conexión con Supabase: {e}. No se sabe si el cambio se aplicó: vuelve a cargar la lista."
                ),
                false => format!("Se cortó la conexión con Supabase: {e}"),
            })
        };
        let (mut sender, driver) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(lost)?;
        let driver = tokio::spawn(driver);
        let mut token = HeaderValue::from_str(&format!("Bearer {}", self.token))
            .map_err(|_| other("El token tiene caracteres que no son válidos."))?;
        token.set_sensitive(true);
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/v1/projects/{}{path}", self.reference))
            .header(HOST, &self.server.host)
            .header(USER_AGENT, "Balam")
            .header(ACCEPT, accept)
            .header(AUTHORIZATION, token);
        let body = match body {
            Some((kind, bytes)) => {
                request = request.header(CONTENT_TYPE, kind);
                bytes
            }
            None => vec![],
        };
        let request = request
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| other("No se pudo armar la petición a Supabase."))?;
        let result = async {
            let reply = sender.send_request(request).await.map_err(lost)?;
            let status = reply.status();
            let kind = reply.headers().get(CONTENT_TYPE);
            let kind = kind
                .and_then(|k| k.to_str().ok())
                .unwrap_or_default()
                .to_owned();
            let body = Limited::new(reply.into_body(), MAX_BODY).collect().await;
            let body = body
                .map_err(|_| other("La respuesta de Supabase se cortó o pasa de 20 MB."))?
                .to_bytes();
            match status.is_success() {
                true => Ok(Reply { kind, body }),
                false => Err(self.explain(status, &body)),
            }
        }
        .await;
        driver.abort();
        result
    }

    fn explain(&self, status: StatusCode, body: &[u8]) -> Error {
        // Se quita antes de recortar, para que no quede un pedazo.
        let text = String::from_utf8_lossy(body).replace(&self.token, "•••");
        let message = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_owned))
            .unwrap_or(text);
        let message: String = message.chars().take(500).collect();
        let hint = match status.as_u16() {
            300..=399 => "Quiso mandar la petición a otra dirección; Balam no la siguió.",
            401 => "El token no es válido o se revocó.",
            403 => "El token no tiene permiso para esto.",
            404 => "El proyecto o la función no existe, o el token no lo ve.",
            429 => "Se hicieron demasiadas peticiones; espera un minuto.",
            _ => "",
        };
        other(
            format!("Supabase respondió {}. {hint} {message}", status.as_u16())
                .trim()
                .to_owned(),
        )
    }

    async fn json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let reply = self
            .send(Method::GET, path, "application/json", None)
            .await?;
        // El detalle de `serde` podría citar la respuesta, que en los secretos trae valores.
        serde_json::from_slice(&reply.body).map_err(|_| {
            other("Supabase respondió algo que Balam no entiende. Puede que su API haya cambiado.")
        })
    }

    async fn project(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct Project {
            name: String,
        }
        Ok(self.json::<Project>("").await?.name)
    }

    pub async fn overview(&self) -> Result<Overview> {
        #[derive(Deserialize)]
        struct Secret {
            name: String,
        }
        let project = self.project().await?;
        let mut functions: Vec<Function> = self.json("/functions").await?;
        functions.sort_unstable_by(|a, b| a.slug.cmp(&b.slug));
        let secrets: Vec<Secret> = self.json("/secrets").await?;
        let mut secrets: Vec<_> = secrets.into_iter().map(|s| s.name).collect();
        secrets.sort_unstable();
        Ok(Overview {
            project,
            functions,
            secrets,
        })
    }

    async fn find(&self, slug: &str) -> Result<Option<Function>> {
        check_slug(slug)?;
        let all: Vec<Function> = self.json("/functions").await?;
        Ok(all.into_iter().find(|f| f.slug == slug))
    }

    pub async fn source(&self, slug: &str) -> Result<Source> {
        match self.find(slug).await? {
            Some(f) => self.source_of(&f).await,
            None => Err(other("Esa función ya no existe.")),
        }
    }

    async fn source_of(&self, function: &Function) -> Result<Source> {
        let path = format!("/functions/{}/body", function.slug);
        let reply = self
            .send(Method::GET, &path, "multipart/form-data", None)
            .await?;
        let failed = |why: &str| Source {
            files: vec![],
            problem: Some(why.to_owned()),
        };
        let Some(boundary) = boundary(&reply.kind) else {
            return Ok(failed(
                "Supabase solo entregó el paquete compilado de esta función, no su código.",
            ));
        };
        let Some(parts) = split_parts(&reply.body, &boundary) else {
            return Ok(failed(
                "El código llegó en un formato que Balam no entiende.",
            ));
        };
        let mut entry = function.entrypoint_path.clone();
        for part in parts
            .iter()
            .filter(|p| p.path.is_none() && p.field == "metadata")
        {
            let meta: serde_json::Value = serde_json::from_slice(part.body).unwrap_or_default();
            let found = ["deno2_entrypoint_path", "entrypoint_path"]
                .iter()
                .find_map(|k| meta[k].as_str().filter(|s| !s.is_empty()));
            entry = found.map(str::to_owned).or(entry);
        }
        let entry = entry.unwrap_or_else(|| "file:///src/index.ts".into());
        let mut files: Vec<_> = parts
            .iter()
            .filter_map(|p| {
                Some(File {
                    path: relative(&entry, p.path.as_deref()?),
                    text: String::from_utf8(p.body.to_vec()).ok(),
                })
            })
            .collect();
        if files.is_empty() {
            return Ok(failed(
                "Supabase no entregó ningún archivo de esta función.",
            ));
        }
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        Ok(Source {
            files,
            problem: None,
        })
    }

    fn permit(
        &mut self,
        guard: Guard,
        project: &str,
        text: &str,
        confirmation: Option<&Confirmation>,
    ) -> Result<Option<Execution>> {
        let asked = Asked {
            risk: Risk::Destructive,
            commits: false,
            always: true,
            sql: text,
        };
        self.gate.check(guard, asked, project, confirmation)
    }

    /// La versión que la persona vio debe ser la actual.
    async fn current(&self, slug: &str, seen: Option<i64>) -> Result<Option<Function>> {
        let found = self.find(slug).await?;
        match (found.as_ref().map(|f| f.version), seen) {
            (now, seen) if now == seen => Ok(found),
            (None, _) => Err(other(
                "Alguien eliminó la función mientras tanto. No se hizo nada: vuelve a cargar la lista.",
            )),
            (Some(now), _) => Err(other(format!(
                "Alguien publicó la versión {now} mientras tanto. No se hizo nada: vuelve a cargar la lista y revisa su cambio."
            ))),
        }
    }

    pub async fn publish(
        &mut self,
        guard: Guard,
        publish: &Publish,
        confirmation: Option<&Confirmation>,
    ) -> Result<Done> {
        // Antes de leer o mandar nada.
        if guard.read_only {
            return Err(Error::ReadOnly);
        }
        let slug = &publish.slug;
        let local = read_local(&publish.folder, slug)?;
        let project = self.project().await?;
        let current = self.current(slug, publish.seen).await?;
        let remote = match &current {
            Some(f) => self.source_of(f).await?,
            None => Source {
                files: vec![],
                problem: None,
            },
        };
        // El texto incluye el contenido nuevo completo, como diferencias: si un archivo o la
        // versión cambian antes de confirmar, la confirmación deja de valer.
        let text = summary(
            &self.reference,
            &project,
            publish,
            current.as_ref(),
            &remote,
            &local,
        );
        if let Some(q) = self.permit(guard, &project, &text, confirmation)? {
            return Ok(Done::Question(q));
        }
        let (kind, body) = form(&local, publish.verify_jwt)?;
        let path = format!("/functions/deploy?slug={slug}");
        let reply = self
            .send(Method::POST, &path, "application/json", Some((kind, body)))
            .await?;
        let version = serde_json::from_slice::<serde_json::Value>(&reply.body)
            .ok()
            .and_then(|v| v["version"].as_i64());
        let expected = publish.seen.map(|v| v + 1);
        // La API no permite publicar «solo si sigue en la versión N».
        let warning = match (expected, version) {
            (Some(e), Some(v)) if v > e => Some(format!(
                "Se publicó como versión {v}, pero se esperaba la {e}: alguien más publicó a la vez. Revisa que no falte su cambio."
            )),
            (_, None) => Some("Supabase aceptó la publicación, pero no informó la versión. Vuelve a cargar la lista.".into()),
            _ => None,
        };
        Ok(Done::Done { warning })
    }

    pub async fn delete(
        &mut self,
        guard: Guard,
        slug: &str,
        seen: i64,
        confirmation: Option<&Confirmation>,
    ) -> Result<Done> {
        if guard.read_only {
            return Err(Error::ReadOnly);
        }
        let project = self.project().await?;
        self.current(slug, Some(seen)).await?;
        let text = format!(
            "Eliminar la función «{slug}», versión {seen}\nProyecto: {project} ({})\n\nQuien la llame recibirá un error. No se puede deshacer.",
            self.reference
        );
        if let Some(q) = self.permit(guard, &project, &text, confirmation)? {
            return Ok(Done::Question(q));
        }
        let path = format!("/functions/{slug}");
        self.send(Method::DELETE, &path, "application/json", None)
            .await?;
        Ok(Done::Done { warning: None })
    }
}

fn boundary(kind: &str) -> Option<String> {
    let (media, params) = kind.split_once(';')?;
    if !media.trim().to_lowercase().starts_with("multipart/") {
        return None;
    }
    let value = params.split(';').find_map(|p| {
        let (k, v) = p.trim().split_once('=')?;
        k.eq_ignore_ascii_case("boundary")
            .then(|| v.trim_matches('"').to_owned())
    })?;
    (!value.is_empty()).then_some(value)
}

struct Part<'a> {
    field: String,
    path: Option<String>,
    body: &'a [u8],
}

fn find_bytes(all: &[u8], wanted: &[u8]) -> Option<usize> {
    all.windows(wanted.len()).position(|w| w == wanted)
}

fn split_parts<'a>(body: &'a [u8], boundary: &str) -> Option<Vec<Part<'a>>> {
    let mark = format!("--{boundary}");
    let between = format!("\r\n{mark}");
    let mut rest = &body[find_bytes(body, mark.as_bytes())? + mark.len()..];
    let mut out = Vec::new();
    while !rest.starts_with(b"--") {
        rest = rest.strip_prefix(b"\r\n")?;
        let head = find_bytes(rest, b"\r\n\r\n")?;
        let headers = String::from_utf8_lossy(&rest[..head]).into_owned();
        rest = &rest[head + 4..];
        let end = find_bytes(rest, between.as_bytes())?;
        let header = |name: &str| {
            headers.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case(name)
                    .then(|| v.trim().to_owned())
            })
        };
        let disposition = header("content-disposition").unwrap_or_default();
        let param = |name: &str| {
            disposition.split(';').find_map(|p| {
                let (k, v) = p.trim().split_once('=')?;
                (k == name).then(|| v.trim_matches('"').to_owned())
            })
        };
        out.push(Part {
            field: param("name").unwrap_or_default(),
            path: header("supabase-path")
                .or_else(|| param("filename"))
                .filter(|p| !p.is_empty()),
            body: &rest[..end],
        });
        rest = &rest[end + between.len()..];
    }
    Some(out)
}

/// Igual que la CLI: las rutas publicadas se entienden desde la carpeta del archivo de entrada.
fn relative(entry: &str, path: &str) -> String {
    let clean = |p: &str| p.strip_prefix("file://").unwrap_or(p).replace('\\', "/");
    let (entry, path) = (clean(entry), clean(path));
    if entry.starts_with('/') != path.starts_with('/') {
        return path
            .trim_start_matches("./")
            .trim_start_matches('/')
            .to_owned();
    }
    let parts = |p: &str| {
        let parts = p.split('/').filter(|s| !s.is_empty() && *s != ".");
        parts.map(str::to_owned).collect::<Vec<_>>()
    };
    let (mut base, path) = (parts(&entry), parts(&path));
    base.pop();
    let common = base.iter().zip(&path).take_while(|(a, b)| a == b).count();
    let up = std::iter::repeat_n("..".to_owned(), base.len() - common);
    up.chain(path[common..].iter().cloned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Las funciones que hay en una carpeta de proyecto.
pub fn local_functions(folder: &Path) -> Result<Vec<String>> {
    let root = folder.join("supabase/functions");
    let entries = fs::read_dir(&root).map_err(|_| {
        other("Esa carpeta no tiene supabase/functions. Elige la carpeta principal del proyecto.")
    })?;
    let mut out: Vec<_> = entries
        .flatten()
        .filter(|e| e.path().join("index.ts").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| check_slug(n).is_ok())
        .collect();
    out.sort_unstable();
    Ok(out)
}

pub fn read_local(folder: &Path, slug: &str) -> Result<Local> {
    check_slug(slug)?;
    let root = folder.join("supabase/functions");
    let mut local = Local {
        slug: slug.to_owned(),
        files: vec![],
        skipped: vec![],
        entrypoint: format!("supabase/functions/{slug}/index.ts"),
        import_map: None,
    };
    collect(&root.join(slug), "", &mut local)?;
    if !local.files.iter().any(|f| f.path == "index.ts") {
        return Err(other(format!("Falta supabase/functions/{slug}/index.ts.")));
    }
    if root.join("_shared").is_dir() {
        collect(&root.join("_shared"), "../_shared/", &mut local)?;
    }
    for name in ["deno.json", "deno.jsonc", "import_map.json"] {
        if local.files.iter().any(|f| f.path == name) {
            local.import_map = Some(format!("supabase/functions/{slug}/{name}"));
            break;
        }
    }
    local.files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(local)
}

fn collect(dir: &Path, prefix: &str, local: &mut Local) -> Result<()> {
    let mut entries = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_unstable_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
        let kind = entry.file_type()?;
        let name = entry.file_name().to_string_lossy().to_lowercase();
        let odd = path.chars().any(|c| c.is_control() || "\"\\".contains(c));
        // Los ocultos incluyen `.env`. Un enlace podría llevar a cualquier archivo del equipo.
        let private = name.starts_with('.')
            || name == "node_modules"
            || name.ends_with(".env")
            || [".pem", ".key", ".p12", ".pfx"]
                .iter()
                .any(|e| name.ends_with(e));
        if private || odd || kind.is_symlink() {
            local.skipped.push(path);
            continue;
        }
        if kind.is_dir() {
            collect(&entry.path(), &format!("{path}/"), local)?;
            continue;
        }
        let small = entry.metadata()?.len() <= MAX_FILE;
        let text = if small {
            String::from_utf8(fs::read(entry.path())?).ok()
        } else {
            None
        };
        match text {
            Some(text) => local.files.push(File {
                path,
                text: Some(text),
            }),
            None => local.skipped.push(path),
        }
        if local.files.len() > MAX_FILES {
            return Err(other(
                "La función tiene más de 500 archivos. Publícala con la CLI de Supabase.",
            ));
        }
    }
    Ok(())
}

/// `../_shared/a.ts` desde la carpeta de la función, como ruta del proyecto.
fn project_path(slug: &str, path: &str) -> String {
    let mut out = PathBuf::from("supabase/functions").join(slug);
    for part in Path::new(path).components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out.to_string_lossy().replace('\\', "/")
}

fn form(local: &Local, verify_jwt: bool) -> Result<(String, Vec<u8>)> {
    let mut mark = "balam-formulario".to_owned();
    let texts = || {
        local
            .files
            .iter()
            .filter_map(|f| Some((&f.path, f.text.as_ref()?)))
    };
    while texts().any(|(_, t)| t.contains(&mark)) {
        mark.push('x');
    }
    let metadata = serde_json::json!({
        "name": local.slug,
        "entrypoint_path": local.entrypoint,
        "import_map_path": local.import_map.as_deref().unwrap_or_default(),
        "static_patterns": [],
        "verify_jwt": verify_jwt,
    });
    let mut out = format!(
        "--{mark}\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n{metadata}\r\n"
    );
    for (path, text) in texts() {
        let path = project_path(&local.slug, path);
        out.push_str(&format!(
            "--{mark}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{path}\"\r\n\
             Content-Type: application/octet-stream\r\n\r\n{text}\r\n"
        ));
    }
    out.push_str(&format!("--{mark}--\r\n"));
    if out.len() > MAX_BODY {
        return Err(other(
            "La función pesa más de 20 MB. Publícala con la CLI de Supabase.",
        ));
    }
    Ok((
        format!("multipart/form-data; boundary={mark}"),
        out.into_bytes(),
    ))
}

fn summary(
    reference: &str,
    project: &str,
    publish: &Publish,
    current: Option<&Function>,
    remote: &Source,
    local: &Local,
) -> String {
    let mut out = match current {
        Some(f) => format!(
            "Publicar «{}» sobre la versión {}\n",
            publish.slug, f.version
        ),
        None => format!("Publicar «{}», que todavía no existe\n", publish.slug),
    };
    out.push_str(&format!("Proyecto: {project} ({reference})\n"));
    let jwt = |v: bool| {
        if v {
            "sí"
        } else {
            "no: cualquiera podrá llamarla"
        }
    };
    out.push_str(&format!("Exigir JWT: {}\n", jwt(publish.verify_jwt)));
    if let Some(old) = current
        .and_then(|f| f.verify_jwt)
        .filter(|v| *v != publish.verify_jwt)
    {
        out.push_str(&format!("  Antes: {}\n", jwt(old)));
    }
    if !local.skipped.is_empty() {
        out.push_str(&format!("No se suben: {}\n", local.skipped.join(", ")));
    }
    if let Some(problem) = &remote.problem {
        out.push_str(&format!("No hay con qué comparar. {problem}\n"));
    }
    let before: BTreeMap<_, _> = remote.files.iter().map(|f| (&f.path, &f.text)).collect();
    let after: BTreeMap<_, _> = local.files.iter().map(|f| (&f.path, &f.text)).collect();
    let mut paths: Vec<_> = before.keys().chain(after.keys()).copied().collect();
    paths.sort_unstable();
    paths.dedup();
    let mut same = true;
    for path in paths {
        let (old, new) = (before.get(path), after.get(path));
        if old == new {
            continue;
        }
        same = false;
        let what = match (old, new) {
            (None, _) => "nuevo",
            (_, None) => "ya no se incluye",
            _ => "cambia",
        };
        out.push_str(&format!("\n=== {path} ({what})\n"));
        let text = |f: Option<&&Option<String>>| {
            f.and_then(|t| t.as_deref()).unwrap_or_default().to_owned()
        };
        out.push_str(&diff(&text(old), &text(new)));
    }
    if same {
        out.push_str("\nEl código es igual al publicado.\n");
    }
    out
}

/// Diferencias por línea. Lo igual al inicio y al final se resume.
fn diff(old: &str, new: &str) -> String {
    const MAX_CELLS: usize = 4_000_000;
    let (a, b): (Vec<_>, Vec<_>) = (old.split('\n').collect(), new.split('\n').collect());
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let left = a.len().min(b.len()) - start;
    let end = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(left)
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[start..a.len() - end], &b[start..b.len() - end]);
    let mut out = String::new();
    let mut line = |sign: char, text: &str| {
        out.push(sign);
        out.push(' ');
        out.push_str(text);
        out.push('\n');
    };
    if start > 0 {
        line('…', &format!("líneas iguales: {start}"));
    }
    if a.len() * b.len() > MAX_CELLS {
        a.iter().for_each(|l| line('-', l));
        b.iter().for_each(|l| line('+', l));
    } else {
        let width = b.len() + 1;
        let mut common = vec![0_u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                common[i * width + j] = match a[i] == b[j] {
                    true => common[(i + 1) * width + j + 1] + 1,
                    false => common[(i + 1) * width + j].max(common[i * width + j + 1]),
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                line(' ', a[i]);
                i += 1;
                j += 1;
            } else if j == b.len()
                || (i < a.len() && common[(i + 1) * width + j] >= common[i * width + j + 1])
            {
                line('-', a[i]);
                i += 1;
            } else {
                line('+', b[j]);
                j += 1;
            }
        }
    }
    if end > 0 {
        line('…', &format!("líneas iguales: {end}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_shows_only_changes() {
        assert_eq!(
            diff("a\nb\nc\nd", "a\nx\nc\nd"),
            "… líneas iguales: 1\n- b\n+ x\n… líneas iguales: 2\n"
        );
        assert_eq!(
            diff("a\nb\nc\nd\ne", "x\nb\ny\nd\nz"),
            "- a\n+ x\n  b\n- c\n+ y\n  d\n- e\n+ z\n"
        );
        assert_eq!(diff("a\na", "a"), "… líneas iguales: 1\n- a\n");
    }

    #[test]
    fn paths_are_read_from_the_entrypoint() {
        let entry = "file:///tmp/x/source/supabase/functions/hola/index.ts";
        assert_eq!(
            relative(entry, "/tmp/x/source/supabase/functions/hola/index.ts"),
            "index.ts"
        );
        assert_eq!(
            relative(entry, "/tmp/x/source/supabase/functions/_shared/a.ts"),
            "../_shared/a.ts"
        );
        assert_eq!(
            relative(
                "supabase/functions/hola/index.ts",
                "supabase/functions/hola/b/c.ts"
            ),
            "b/c.ts"
        );
        assert_eq!(relative(entry, "index.ts"), "index.ts");
        assert_eq!(
            project_path("hola", "../_shared/a.ts"),
            "supabase/functions/_shared/a.ts"
        );
    }

    #[test]
    fn private_files_stay_home() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("supabase/functions");
        for (path, text) in [
            ("hola/index.ts", "1"),
            ("hola/.env", "PRIVADO"),
            ("hola/prod.env", "PRIVADO"),
            ("hola/llave.pem", "PRIVADO"),
            ("hola/deno.json", "{}"),
            ("_shared/a.ts", "2"),
            ("otra/index.ts", "3"),
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fs::write(root.join("hola/foto.png"), [255, 0]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/hostname", root.join("hola/enlace.ts")).unwrap();
        assert_eq!(local_functions(dir.path()).unwrap(), ["hola", "otra"]);
        let local = read_local(dir.path(), "hola").unwrap();
        let paths: Vec<_> = local.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["../_shared/a.ts", "deno.json", "index.ts"]);
        assert!(local.skipped.iter().any(|s| s == ".env"));
        let (_, body) = form(&local, true).unwrap();
        let body = String::from_utf8(body).unwrap();
        assert!(
            !body.contains("PRIVADO")
                && body.contains("filename=\"supabase/functions/_shared/a.ts\"")
        );
        assert!(read_local(dir.path(), "../hola").is_err());
        assert!(local_functions(Path::new("/no/existe")).is_err());
    }
}
