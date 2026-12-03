//! Necesita `scripts/ssh-server.sh` (`BALAM_TEST_SSH_DIR`) y los servidores de `tls-servers.sh`.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use balam_core::{
    Cluster, Error, Guard, Link, Mongo, Result, Server, Session, Target, Tls, TlsMode,
    mongo_db::MongoSession,
    redis_db::RedisSession,
    ssh::{Auth, Prompt, Prompter, Ssh, Tunnel},
};

const PASSWORD: &str = "contraseña-inventada";
const PHRASE: &str = "frase inventada";

fn dir() -> Option<PathBuf> {
    std::env::var_os("BALAM_TEST_SSH_DIR").map(PathBuf::from)
}

fn ssh(user: &str, auth: Auth) -> Ssh {
    Ssh {
        host: "127.0.0.1".into(),
        // El segundo puerto es el que acepta contraseñas.
        port: if auth == Auth::Password { 52223 } else { 52222 },
        user: user.into(),
        auth,
    }
}

fn key(dir: &Path, name: &str) -> Auth {
    Auth::Key {
        path: dir.join(name).to_str().unwrap().into(),
    }
}

type Log = Arc<Mutex<Vec<Prompt>>>;

/// Acepta la huella y contesta a las preguntas con `answers`, en orden.
fn person(answers: &[&str]) -> (Prompter, Log) {
    let log = Log::default();
    let seen = Arc::clone(&log);
    let left = Arc::new(Mutex::new(
        answers.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
    ));
    let prompter: Prompter = Arc::new(move |p| {
        let answer = match &p {
            Prompt::HostKey { .. } => Some(vec![]),
            Prompt::Questions { .. } => {
                let mut left = left.lock().unwrap();
                (!left.is_empty()).then(|| vec![left.remove(0)])
            }
        };
        seen.lock().unwrap().push(p);
        Box::pin(async move { answer })
    });
    (prompter, log)
}

async fn open(
    ssh: &Ssh,
    secret: Option<&str>,
    prompter: &Prompter,
    known: &Path,
    to: (&str, u16),
) -> Result<Tunnel> {
    Tunnel::open_with(ssh, secret, to, 10, prompter, known).await
}

fn fails<T>(r: Result<T>) -> String {
    match r {
        Ok(_) => panic!("no debía conectar"),
        Err(e) => {
            println!("{e}");
            e.to_string()
        }
    }
}

#[tokio::test]
async fn authentication() {
    let Some(dir) = dir() else { return };
    let temp = tempfile::tempdir().unwrap();
    let known = temp.path().join("known_hosts");
    let db = ("127.0.0.1", 55440);

    // La huella se pregunta una vez por servidor.
    let (p, log) = person(&[]);
    let llave = ssh("llave", key(&dir, "plain"));
    open(&llave, None, &p, &known, db).await.unwrap();
    open(&llave, None, &p, &known, db).await.unwrap();
    let asked = std::mem::take(&mut *log.lock().unwrap());
    assert!(
        matches!(asked.as_slice(), [Prompt::HostKey { fingerprint, .. }] if fingerprint.starts_with("SHA256:")),
        "{asked:?}"
    );

    // Llave con frase: guardada, escrita y equivocada.
    let locked = ssh("llave", key(&dir, "locked"));
    open(&locked, Some(PHRASE), &p, &known, db).await.unwrap();
    let (typed, _) = person(&[PHRASE]);
    open(&locked, None, &typed, &known, db).await.unwrap();
    fails(open(&locked, Some("otra"), &p, &known, db).await);

    let clave = ssh("clave", Auth::Password);
    open(&clave, Some(PASSWORD), &p, &known, db).await.unwrap();
    let (typed, _) = person(&[PASSWORD]);
    open(&clave, None, &typed, &known, db).await.unwrap();
    assert!(fails(open(&clave, Some("otra"), &p, &known, db).await).contains("no aceptó"));
    assert!(fails(open(&clave, None, &p, &known, db).await).contains("canceló"));

    // Un destino al que el bastión no llega.
    let closed = open(&llave, None, &p, &known, ("127.0.0.1", 1)).await;
    assert!(fails(closed).contains("no se alcanza"));
}

/// Con un agente propio que tenga cargada `plain` (`BALAM_TEST_SSH_AGENT`).
#[tokio::test]
async fn agent() {
    let (Some(_), Ok(_)) = (dir(), std::env::var("BALAM_TEST_SSH_AGENT")) else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let known = temp.path().join("known_hosts");
    let (p, _) = person(&[]);
    let db = ("127.0.0.1", 55440);
    let llave = ssh("llave", Auth::Agent);
    open(&llave, None, &p, &known, db).await.unwrap();
}

/// Llave y después un código. Uno ya usado se puede corregir sin empezar de nuevo.
#[tokio::test]
async fn one_time_codes() {
    let Some(dir) = dir() else { return };
    let temp = tempfile::tempdir().unwrap();
    let known = temp.path().join("known_hosts");
    let codigo = ssh("codigo", key(&dir, "plain"));
    let db = ("127.0.0.1", 55440);
    // Cada ejecución gasta códigos: el contenedor trae tres pares.
    let mut used = None;
    for pair in [
        ["11111111", "22222222"],
        ["33333333", "44444444"],
        ["55555555", "66666666"],
    ] {
        let (p, log) = person(&pair[..1]);
        if let Ok(tunnel) = open(&codigo, None, &p, &known, ("otro.example.com", 57019)).await {
            if let Some(target) = mongo(57019, TlsMode::VerifyFull) {
                MongoSession::through(&target, "balam", Some(tunnel), Guard::default())
                    .await
                    .unwrap();
            }
            assert!(log.lock().unwrap().iter().any(|p| matches!(
                p,
                Prompt::Questions { questions, .. } if !questions[0].echo
            )));
            used = Some(pair);
            break;
        }
    }
    let [old, fresh] = used.expect("no quedan códigos: reinicia scripts/ssh-server.sh");
    let (p, log) = person(&[old, fresh]);
    let to = ("otro.example.com", 56381);
    let tunnel = open(&codigo, None, &p, &known, to).await.unwrap();
    if let Some(server) = redis(56381, TlsMode::VerifyFull) {
        RedisSession::through(&server, "balam", Some(tunnel), Guard::default())
            .await
            .unwrap();
    }
    println!("{:?}", log.lock().unwrap());
    let (p, _) = person(&[]);
    assert!(fails(open(&codigo, None, &p, &known, db).await).contains("canceló"));
}

#[tokio::test]
async fn changed_host_key_blocks() {
    let Some(dir) = dir() else { return };
    let temp = tempfile::tempdir().unwrap();
    let known = temp.path().join("known_hosts");
    let llave = ssh("llave", key(&dir, "plain"));
    let db = ("127.0.0.1", 55440);
    let other = |name: &str| {
        let text = std::fs::read_to_string(dir.join(name)).unwrap();
        text.split(' ').take(2).collect::<Vec<_>>().join(" ")
    };
    // Mismo tipo, y otro tipo que el servidor también ofrece.
    for name in ["plain.pub", "locked.pub"] {
        std::fs::write(&known, format!("[127.0.0.1]:52222 {}\n", other(name))).unwrap();
        let (p, log) = person(&[]);
        assert!(fails(open(&llave, None, &p, &known, db).await).contains("cambió"));
        assert!(log.lock().unwrap().is_empty(), "no se ofrece aceptarla");
    }

    // Una llave revocada se bloquea aunque el servidor sea desconocido.
    std::fs::remove_file(&known).unwrap();
    let (p, _) = person(&[]);
    open(&llave, None, &p, &known, db).await.unwrap();
    let line = std::fs::read_to_string(&known).unwrap();
    std::fs::write(&known, format!("@revoked {}\n", line.trim())).unwrap();
    assert!(fails(open(&llave, None, &p, &known, db).await).contains("revocada"));

    // Quien no acepta la huella no deja rastro.
    std::fs::remove_file(&known).unwrap();
    let no = balam_core::ssh::no_prompts();
    assert!(fails(open(&llave, None, &no, &known, db).await).contains("canceló"));
    assert!(!known.exists());
}

/// `otro.example.com` solo existe para el bastión, y su certificado lleva ese nombre.
#[tokio::test]
async fn tls_through_tunnel() {
    let (Some(dir), Ok(tls)) = (dir(), std::env::var("BALAM_TEST_TLS_DIR")) else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let known = temp.path().join("known_hosts");
    let llave = ssh("llave", key(&dir, "plain"));
    for (pg, base) in [(true, 55440), (false, 53340)] {
        for (port, ok) in [(base + 2, true), (base, false)] {
            let server = Server {
                host: "otro.example.com".into(),
                port,
                user: "balam".into(),
                database: "balam".into(),
                tls: Tls {
                    mode: TlsMode::VerifyFull,
                    ca: Some(format!("{tls}/ca.crt")),
                    ..Tls::default()
                },
                timeout_secs: 10,
                ssh: Some(llave.clone()),
            };
            let (p, _) = person(&[]);
            let to = (server.host.as_str(), port);
            let tunnel = Arc::new(open(&llave, None, &p, &known, to).await.unwrap());
            let local = tunnel.port();
            let target = if pg {
                Target::Postgres(server.clone())
            } else {
                Target::Mysql(server.clone())
            };
            let link = Link::with_tunnel(&target, "balam", Some(tunnel));
            let guard = Guard::default();
            let session = Session::open(&link, guard).await;
            drop(link);
            if !ok {
                assert!(fails(session).contains("cifrada"));
                continue;
            }
            let mut session = session.unwrap();
            assert_eq!(session.encrypted().await.unwrap(), Some(true));
            let mut catalog = session.catalog().await.unwrap();
            catalog.tables().await.unwrap();
            let _ = catalog.close().await;
            // El puerto solo vive mientras la sesión.
            assert!(std::net::TcpStream::connect(("127.0.0.1", local)).is_ok());
            session.close().await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(std::net::TcpStream::connect(("127.0.0.1", local)).is_err());
        }
    }
}

/// Un intermediario que se puede "desenchufar": sigue abierto pero no pasa nada, ni acepta más.
async fn cable(to: u16) -> (u16, tokio::sync::watch::Sender<bool>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::watch::channel(true);
    tokio::spawn(async move {
        let mut up = rx.clone();
        let mut kept = Vec::new();
        loop {
            tokio::select! {
                _ = up.changed() => {}
                Ok((mut a, _)) = listener.accept(), if *rx.borrow() => {
                    let mut down = rx.clone();
                    kept.push(tokio::spawn(async move {
                        let mut b = tokio::net::TcpStream::connect(("127.0.0.1", to)).await.unwrap();
                        tokio::select! {
                            _ = tokio::io::copy_bidirectional(&mut a, &mut b) => {}
                            _ = async { let _ = down.wait_for(|up| !up).await; } => std::future::pending().await,
                        }
                    }));
                }
            }
            if !*rx.borrow() {
                // Ni siquiera acepta conexiones nuevas.
                break;
            }
        }
        drop(listener);
        std::future::pending::<()>().await;
    });
    (port, tx)
}

/// La red muere sin avisar durante una consulta. Tarda casi un minuto.
#[tokio::test]
async fn silent_drop_is_reported() {
    let Some(dir) = dir() else { return };
    let direct = async {
        for (pg, db) in [(true, 55440), (false, 53340)] {
            let (port, plug) = cable(db).await;
            let server = Server {
                host: "127.0.0.1".into(),
                port,
                user: "balam".into(),
                database: "balam".into(),
                tls: Tls::default(),
                timeout_secs: 10,
                ssh: None,
            };
            let (target, sql) = if pg {
                (Target::Postgres(server), "SELECT pg_sleep(300)")
            } else {
                (Target::Mysql(server), "SELECT SLEEP(300)")
            };
            let session = Session::connect(&target, "balam", Guard::default()).await;
            lost(session.unwrap(), sql, plug).await;
        }
    };
    let mssql = async {
        let Ok(db) = std::env::var("BALAM_TEST_MSSQL_PORT") else {
            return;
        };
        let (port, plug) = cable(db.parse().unwrap()).await;
        let target = Target::Mssql(Server {
            host: "127.0.0.1".into(),
            port,
            user: "balam".into(),
            database: "balam".into(),
            tls: Tls::default(),
            timeout_secs: 10,
            ssh: None,
        });
        let session = Session::connect(&target, "balam", Guard::default()).await;
        lost(session.unwrap(), "WAITFOR DELAY '00:05:00'", plug).await;
    };
    let tunneled = async {
        let temp = tempfile::tempdir().unwrap();
        let (port, plug) = cable(52222).await;
        let bastion = Ssh {
            port,
            ..ssh("llave", key(&dir, "plain"))
        };
        let (p, _) = person(&[]);
        let known = temp.path().join("known_hosts");
        let to = ("127.0.0.1", 55440);
        let tunnel = open(&bastion, None, &p, &known, to).await.unwrap();
        let target = Target::Postgres(Server {
            host: to.0.into(),
            port: to.1,
            user: "balam".into(),
            database: "balam".into(),
            tls: Tls::default(),
            timeout_secs: 10,
            ssh: Some(bastion),
        });
        let link = Link::with_tunnel(&target, "balam", Some(Arc::new(tunnel)));
        let session = Session::open(&link, Guard::default()).await.unwrap();
        lost(session, "SELECT pg_sleep(300)", plug).await;
    };
    tokio::join!(direct, tunneled, mssql);
}

async fn lost(mut session: Session, sql: &str, plug: tokio::sync::watch::Sender<bool>) {
    let start = Instant::now();
    let cut = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        plug.send(false).unwrap();
    };
    let (result, ()) = tokio::join!(session.execute(sql, None), cut);
    let took = start.elapsed();
    println!("{sql}: {took:?}");
    assert!(matches!(result, Err(Error::Lost)), "{result:?}");
    assert!(took < Duration::from_secs(61), "{took:?}");
    // Nada se reintenta: la sesión queda inservible de inmediato.
    let again = session.execute("SELECT 1", None).await;
    assert!(matches!(again, Err(Error::Lost)));
    session.close().await.unwrap();
}

/// SQL Server por el túnel: el certificado es de `localhost` y el puerto local, otro.
#[tokio::test]
async fn sql_server_through_tunnel() {
    let (Some(dir), Ok(tls), Ok(port)) = (
        dir(),
        std::env::var("BALAM_TEST_TLS_DIR"),
        std::env::var("BALAM_TEST_MSSQL_PORT"),
    ) else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let known = temp.path().join("known_hosts");
    let llave = ssh("llave", key(&dir, "plain"));
    let port = port.parse().unwrap();
    for (host, ok) in [("localhost", true), ("127.0.0.1", false)] {
        let (p, _) = person(&[]);
        let tunnel = open(&llave, None, &p, &known, (host, port)).await.unwrap();
        let target = Target::Mssql(Server {
            host: host.into(),
            port,
            user: "balam".into(),
            database: "balam".into(),
            tls: Tls {
                mode: TlsMode::VerifyFull,
                ca: Some(format!("{tls}/ca.crt")),
                ..Tls::default()
            },
            timeout_secs: 10,
            ssh: Some(llave.clone()),
        });
        let link = Link::with_tunnel(&target, "balam", Some(Arc::new(tunnel)));
        let session = Session::open(&link, Guard::default()).await;
        assert_eq!(session.is_ok(), ok);
    }
}

/// Una consulta larga con la red sana no se interrumpe.
#[tokio::test]
async fn long_queries_survive() {
    if dir().is_none() {
        return;
    }
    let target = Target::Postgres(Server {
        host: "127.0.0.1".into(),
        port: 55440,
        user: "balam".into(),
        database: "balam".into(),
        tls: Tls::default(),
        timeout_secs: 10,
        ssh: None,
    });
    let mut s = Session::connect(&target, "balam", Guard::default())
        .await
        .unwrap();
    s.execute("SELECT pg_sleep(40)", None).await.unwrap();
}

/// Lo lanza `scripts/vpn-test.sh`: la base solo existe dentro de una VPN que se corta sola.
#[tokio::test]
async fn vpn() {
    let Ok(host) = std::env::var("BALAM_TEST_VPN_HOST") else {
        return;
    };
    let target = Target::Postgres(Server {
        host,
        port: 5432,
        user: "balam".into(),
        database: "balam".into(),
        tls: Tls::default(),
        timeout_secs: 10,
        ssh: None,
    });
    let mut s = Session::connect(&target, "balam", Guard::default())
        .await
        .unwrap();
    s.execute("SELECT 1", None).await.unwrap();
    println!("conectado por la VPN");
    let start = Instant::now();
    let result = s.execute("SELECT pg_sleep(300)", None).await;
    println!("{:?}", start.elapsed());
    assert!(matches!(result, Err(Error::Lost)), "{result:?}");
    // El corte llega a los 5 s.
    assert!(start.elapsed() < Duration::from_secs(65));
}

fn hidden(port: u16, mode: TlsMode, tls: &str, database: &str) -> Server {
    Server {
        // El nombre solo lo conoce el bastión, y el certificado se comprueba contra él.
        host: "otro.example.com".into(),
        port,
        user: "ana".into(),
        database: database.into(),
        tls: Tls {
            mode,
            ca: Some(format!("{tls}/ca.crt")),
            ..Tls::default()
        },
        timeout_secs: 10,
        ssh: None,
    }
}

fn redis(port: u16, mode: TlsMode) -> Option<Server> {
    let tls = std::env::var("BALAM_TEST_REDIS").ok()?;
    Some(hidden(port, mode, &tls, "7"))
}

fn mongo(port: u16, mode: TlsMode) -> Option<Mongo> {
    let tls = std::env::var("BALAM_TEST_MONGO").ok()?;
    Some(Mongo {
        server: hidden(port, mode, &tls, ""),
        cluster: Cluster::default(),
    })
}

#[tokio::test]
async fn redis_through_tunnel() {
    let Some(dir) = dir() else { return };
    let temp = tempfile::tempdir().unwrap();
    let known = temp.path().join("known_hosts");
    let llave = ssh("llave", key(&dir, "plain"));
    let (p, _) = person(&[]);
    for (port, mode, ok) in [
        (56379, TlsMode::Disabled, true),
        (56381, TlsMode::VerifyFull, true),
        (56380, TlsMode::VerifyFull, false),
    ] {
        let Some(server) = redis(port, mode) else {
            return;
        };
        let to = (server.host.as_str(), port);
        let tunnel = open(&llave, None, &p, &known, to).await.unwrap();
        let result = RedisSession::through(&server, "balam", Some(tunnel), Guard::default()).await;
        if ok {
            let mut s = result.unwrap();
            assert_eq!(s.encrypted(), mode != TlsMode::Disabled);
            s.databases().await.unwrap();
        } else {
            assert!(fails(result).contains("otro servidor"));
        }
    }
}

#[tokio::test]
async fn mongo_through_tunnel() {
    let Some(dir) = dir() else { return };
    let temp = tempfile::tempdir().unwrap();
    let known = temp.path().join("known_hosts");
    let llave = ssh("llave", key(&dir, "plain"));
    let (p, _) = person(&[]);
    for (port, mode, ok) in [
        (57017, TlsMode::Disabled, true),
        (57019, TlsMode::VerifyFull, true),
        (57018, TlsMode::VerifyFull, false),
    ] {
        let Some(target) = mongo(port, mode) else {
            return;
        };
        let to = (target.server.host.as_str(), port);
        let tunnel = open(&llave, None, &p, &known, to).await.unwrap();
        let result = MongoSession::through(&target, "balam", Some(tunnel), Guard::default()).await;
        if ok {
            let mut s = result.unwrap();
            assert_eq!(s.encrypted(), mode != TlsMode::Disabled);
            assert!(s.databases().await.unwrap().contains(&"admin".into()));
        } else {
            assert!(fails(result).contains("otro servidor"));
        }
    }
    // En un conjunto de réplicas se queda en el nodo indicado, y lo avisa.
    for (port, says) in [(57021, "un túnel por cada uno"), (57022, "secundario")] {
        let mut target = mongo(port, TlsMode::Disabled).unwrap();
        target.server.host = "127.0.0.1".into();
        target.server.user = String::new();
        let tunnel = open(&llave, None, &p, &known, ("127.0.0.1", port))
            .await
            .unwrap();
        let s = MongoSession::through(&target, "", Some(tunnel), Guard::default())
            .await
            .unwrap();
        assert_eq!(s.name(), format!("127.0.0.1:{port}"));
        assert!(s.note().unwrap().contains(says), "{:?}", s.note());
    }
    let mut srv = mongo(57017, TlsMode::Disabled).unwrap();
    srv.cluster.srv = true;
    let tunnel = open(&llave, None, &p, &known, ("127.0.0.1", 57017))
        .await
        .unwrap();
    let result = MongoSession::through(&srv, "", Some(tunnel), Guard::default()).await;
    assert!(fails(result).contains("un solo nodo"));
}
