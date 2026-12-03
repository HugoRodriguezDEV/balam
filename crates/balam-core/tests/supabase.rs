//! Supabase simulado, con TLS de verdad: usa los certificados de `scripts/tls-servers.sh`.
//! Las respuestas siguen su OpenAPI pública; no sustituyen una prueba contra un proyecto real.

use std::sync::{Arc, Mutex};

use balam_core::{
    Confirmation, Error, Guard, Server, Tls,
    supabase::{Done, Publish, Supabase},
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const PROJECT: &str = "abcdefghijklmnopqrst";
const TOKEN: &str = "ficha-de-mentira";
const OPEN: Guard = Guard {
    read_only: false,
    critical: false,
};

#[derive(Default)]
struct State {
    version: i64,
    source: String,
    requests: Vec<String>,
    /// Respuesta forzada, en vez de la normal.
    forced: Option<String>,
    /// Versión que informa al publicar, si no es la siguiente.
    jump: i64,
}

type Shared = Arc<Mutex<State>>;

fn answer(state: &mut State, request: &str) -> String {
    state.requests.push(request.to_owned());
    if let Some(forced) = &state.forced {
        return forced.clone();
    }
    let line = request.lines().next().unwrap();
    let base = format!("/v1/projects/{PROJECT}");
    let function = format!(
        r#"{{"id":"1","slug":"hola","name":"hola","status":"ACTIVE","version":{},"created_at":1,"updated_at":2,"verify_jwt":true,"entrypoint_path":"file:///tmp/s/supabase/functions/hola/index.ts"}}"#,
        state.version
    );
    let (status, kind, body) = match line.split(' ').take(2).collect::<Vec<_>>()[..] {
        ["GET", p] if p == base => (
            200,
            "application/json",
            r#"{"id":"x","name":"Aves"}"#.to_owned(),
        ),
        ["GET", p] if p == format!("{base}/functions") => {
            let list = if state.version > 0 {
                function
            } else {
                String::new()
            };
            (200, "application/json", format!("[{list}]"))
        }
        ["GET", p] if p == format!("{base}/secrets") => (
            200,
            "application/json",
            r#"[{"name":"PAGOS","value":"VALOR-SECRETO"}]"#.to_owned(),
        ),
        ["GET", p] if p == format!("{base}/functions/hola/body") => {
            let body = format!(
                "--lim\r\nContent-Disposition: form-data; name=\"metadata\"\r\n\r\n{{}}\r\n--lim\r\n\
                 Content-Disposition: form-data; name=\"file\"; filename=\"index.ts\"\r\n\
                 Supabase-Path: /tmp/s/supabase/functions/hola/index.ts\r\n\r\n{}\r\n--lim--\r\n",
                state.source
            );
            (200, "multipart/form-data; boundary=lim", body)
        }
        ["POST", p] if p == format!("{base}/functions/deploy?slug=hola") => {
            state.version += 1 + state.jump;
            let start = request
                .find("filename=\"supabase/functions/hola/index.ts\"")
                .unwrap();
            let text = request[start..].split("\r\n\r\n").nth(1).unwrap();
            state.source = text.split("\r\n--").next().unwrap().to_owned();
            (
                201,
                "application/json",
                format!(r#"{{"version":{}}}"#, state.version),
            )
        }
        ["DELETE", p] if p == format!("{base}/functions/hola") => {
            state.version = 0;
            (200, "application/json", String::new())
        }
        _ => (
            404,
            "application/json",
            r#"{"message":"no existe"}"#.to_owned(),
        ),
    };
    reply(status, &format!("Content-Type: {kind}\r\n"), &body)
}

fn reply(status: u16, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} X\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// `cert`: 0 es de `localhost` y 2, de otro servidor.
async fn fake(cert: u8) -> Option<(Server, Shared)> {
    let dir = std::env::var("BALAM_TEST_TLS_DIR").ok()?;
    let chain = CertificateDer::pem_file_iter(format!("{dir}/{cert}.crt")).unwrap();
    let key = PrivateKeyDer::from_pem_file(format!("{dir}/{cert}.key")).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain.collect::<Result<_, _>>().unwrap(), key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = Server {
        host: "localhost".into(),
        port: listener.local_addr().unwrap().port(),
        user: String::new(),
        database: String::new(),
        tls: Tls {
            ca: Some(format!("{dir}/ca.crt")),
            ..Tls::default()
        },
        timeout_secs: 5,
        ssh: None,
    };
    let state = Shared::default();
    let shared = state.clone();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let Ok(mut tls) = acceptor.accept(tcp).await else {
                continue;
            };
            let mut all = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let n = tls.read(&mut chunk).await.unwrap_or(0);
                all.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&all);
                let Some((head, body)) = text.split_once("\r\n\r\n") else {
                    if n == 0 {
                        break;
                    }
                    continue;
                };
                let length = head
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "));
                if n == 0 || body.len() >= length.map_or(0, |l| l.parse().unwrap()) {
                    break;
                }
            }
            if all.is_empty() {
                continue;
            }
            let out = answer(&mut shared.lock().unwrap(), &String::from_utf8_lossy(&all));
            let _ = tls.write_all(out.as_bytes()).await;
            let _ = tls.shutdown().await;
        }
    });
    Some((server, state))
}

fn api(server: &Server) -> Supabase {
    Supabase::at(server.clone(), Some(PROJECT), Some(TOKEN.into())).unwrap()
}

fn confirm(done: &Done, typed: &str) -> Confirmation {
    let q = serde_json::to_value(done).unwrap();
    serde_json::from_value(serde_json::json!({ "token": q["token"], "typed": typed })).unwrap()
}

fn folder(text: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("supabase/functions/hola");
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(at.join("index.ts"), text).unwrap();
    dir
}

fn publish(dir: &tempfile::TempDir, seen: Option<i64>) -> Publish {
    serde_json::from_value(serde_json::json!({
        "folder": dir.path(), "slug": "hola", "verify_jwt": true, "seen": seen
    }))
    .unwrap()
}

#[tokio::test]
async fn nothing_is_contacted_without_setup() {
    let Some((server, state)) = fake(0).await else {
        return;
    };
    assert!(Supabase::new(None, None).is_err());
    assert!(Supabase::new(None, Some(TOKEN.into())).is_err());
    assert!(Supabase::new(Some(PROJECT), None).is_err());
    assert!(Supabase::at(server.clone(), None, Some(TOKEN.into())).is_err());
    assert!(Supabase::at(server.clone(), Some("../otro"), Some(TOKEN.into())).is_err());
    // Solo conectar un perfil tampoco habla con nadie.
    let _idle = api(&server);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(state.lock().unwrap().requests.is_empty());
}

#[tokio::test]
async fn lists_names_and_never_values() {
    let Some((server, state)) = fake(0).await else {
        return;
    };
    state.lock().unwrap().version = 3;
    state.lock().unwrap().source = "uno".into();
    let overview = api(&server).overview().await.unwrap();
    let json = serde_json::to_string(&overview).unwrap();
    assert!(json.contains("PAGOS") && json.contains("Aves") && json.contains("\"version\":3"));
    assert!(!json.contains("VALOR-SECRETO") && !json.contains(TOKEN));
    let source = api(&server).source("hola").await.unwrap();
    assert_eq!(
        (
            source.files[0].path.as_str(),
            source.files[0].text.as_deref()
        ),
        ("index.ts", Some("uno"))
    );
    for request in &state.lock().unwrap().requests {
        assert!(
            request.contains(&format!("authorization: Bearer {TOKEN}")),
            "{request}"
        );
        assert!(request.contains("user-agent: Balam\r\n"));
    }
    // Sin código fuente, lo dice. Esta respuesta sirve de lista y, por no ser un formulario, de paquete.
    let list = r#"[{"slug":"hola","name":"hola","status":"ACTIVE","version":3}]"#;
    let json = "Content-Type: application/json\r\n";
    state.lock().unwrap().forced = Some(reply(200, json, list));
    let source = api(&server).source("hola").await.unwrap();
    assert!(source.problem.unwrap().contains("compilado"));
}

#[tokio::test]
async fn publishes_without_stepping_on_others() {
    let Some((server, state)) = fake(0).await else {
        return;
    };
    state.lock().unwrap().version = 3;
    state.lock().unwrap().source = "uno\nigual".into();
    let dir = folder("dos\nigual");
    let mut api = api(&server);
    let locked = Guard {
        read_only: true,
        critical: true,
    };
    let blocked = api.publish(locked, &publish(&dir, Some(3)), None).await;
    assert!(matches!(blocked, Err(Error::ReadOnly)));
    assert!(matches!(
        api.delete(locked, "hola", 3, None).await,
        Err(Error::ReadOnly)
    ));
    assert!(state.lock().unwrap().requests.is_empty());

    let question = api
        .publish(OPEN, &publish(&dir, Some(3)), None)
        .await
        .unwrap();
    let text = serde_json::to_value(&question).unwrap()["sql"]
        .as_str()
        .unwrap()
        .to_owned();
    for part in ["Proyecto: Aves", PROJECT, "versión 3", "- uno", "+ dos"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // Si el archivo cambia después de leer las diferencias, hay que volver a confirmar.
    std::fs::write(dir.path().join("supabase/functions/hola/index.ts"), "tres").unwrap();
    let again = api
        .publish(OPEN, &publish(&dir, Some(3)), Some(&confirm(&question, "")))
        .await
        .unwrap();
    assert!(matches!(again, Done::Question(_)));
    assert_eq!(state.lock().unwrap().version, 3);

    // Alguien publica entre la pregunta y la respuesta.
    state.lock().unwrap().version = 4;
    let error = api
        .publish(OPEN, &publish(&dir, Some(3)), Some(&confirm(&again, "")))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("versión 4 mientras tanto"),
        "{error}"
    );

    let critical = Guard {
        read_only: false,
        critical: true,
    };
    let q = api
        .publish(critical, &publish(&dir, Some(4)), None)
        .await
        .unwrap();
    let wrong = api
        .publish(
            critical,
            &publish(&dir, Some(4)),
            Some(&confirm(&q, "Otra")),
        )
        .await;
    assert!(matches!(wrong, Err(Error::WrongName)));
    let q = api
        .publish(critical, &publish(&dir, Some(4)), None)
        .await
        .unwrap();
    let done = api
        .publish(
            critical,
            &publish(&dir, Some(4)),
            Some(&confirm(&q, "Aves")),
        )
        .await
        .unwrap();
    assert!(matches!(done, Done::Done { warning: None }));
    assert_eq!(state.lock().unwrap().source, "tres");

    // Si alguien publica en el mismo instante, al menos se sabe.
    state.lock().unwrap().jump = 1;
    let q = api
        .publish(OPEN, &publish(&dir, Some(5)), None)
        .await
        .unwrap();
    let Done::Done { warning } = api
        .publish(OPEN, &publish(&dir, Some(5)), Some(&confirm(&q, "")))
        .await
        .unwrap()
    else {
        panic!()
    };
    assert!(warning.unwrap().contains("a la vez"));

    let error = api.delete(OPEN, "hola", 5, None).await.unwrap_err();
    assert!(error.to_string().contains("mientras tanto"), "{error}");
    let q = api.delete(OPEN, "hola", 7, None).await.unwrap();
    api.delete(OPEN, "hola", 7, Some(&confirm(&q, "")))
        .await
        .unwrap();
    assert_eq!(state.lock().unwrap().version, 0);
    let q = api.publish(OPEN, &publish(&dir, None), None).await.unwrap();
    assert!(
        serde_json::to_string(&q)
            .unwrap()
            .contains("todavía no existe")
    );
}

#[tokio::test]
async fn the_token_stays_put() {
    let Some((server, state)) = fake(0).await else {
        return;
    };
    let (other, other_state) = fake(0).await.unwrap();
    let to = format!("Location: https://localhost:{}/robo\r\n", other.port);
    state.lock().unwrap().forced = Some(reply(302, &to, ""));
    let error = api(&server).overview().await.unwrap_err().to_string();
    assert!(
        error.contains("302") && error.contains("no la siguió"),
        "{error}"
    );
    assert!(other_state.lock().unwrap().requests.is_empty());

    let echo = format!(r#"{{"message":"token {TOKEN} inválido"}}"#);
    state.lock().unwrap().forced = Some(reply(401, "", &echo));
    let error = api(&server).overview().await.unwrap_err().to_string();
    assert!(error.contains("•••") && !error.contains(TOKEN), "{error}");
    // Una respuesta rara de secretos tampoco se cita.
    state.lock().unwrap().forced = Some(reply(200, "", "VALOR-SECRETO"));
    let error = api(&server).overview().await.unwrap_err().to_string();
    assert!(!error.contains("VALOR-SECRETO"), "{error}");

    // Con un certificado ajeno no se manda ni la petición.
    let (wrong, wrong_state) = fake(2).await.unwrap();
    let error = api(&wrong).overview().await.unwrap_err().to_string();
    assert!(error.contains("otro servidor"), "{error}");
    assert!(wrong_state.lock().unwrap().requests.is_empty());
}
