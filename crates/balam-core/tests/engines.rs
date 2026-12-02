//! SQLite corre siempre. PostgreSQL y MySQL solo si existen
//! `BALAM_TEST_PG_PORT` / `BALAM_TEST_MYSQL_PORT` (usuario, contraseña y base: `balam`).

use balam_core::{
    Confirmation, Error, Execution, Guard, MAX_ROWS, QueryResult, Risk, Server, Session, Target,
    Tls, TlsMode,
};

const OPEN: Guard = Guard {
    read_only: false,
    critical: false,
};

/// Ejecuta como lo haría alguien que acepta cada aviso.
async fn run(s: &mut Session, sql: &str) -> Result<QueryResult, Error> {
    match s.execute(sql, None).await? {
        Execution::Done(r) => Ok(r),
        Execution::NeedsConfirmation {
            token, type_name, ..
        } => {
            let c = Confirmation {
                token,
                typed: type_name.unwrap_or_default(),
            };
            match s.execute(sql, Some(&c)).await? {
                Execution::Done(r) => Ok(r),
                other => panic!("{other:?}"),
            }
        }
    }
}

fn server(var: &str) -> Option<Server> {
    let port = std::env::var(var).ok()?.parse().expect("puerto inválido");
    Some(Server {
        host: "127.0.0.1".into(),
        port,
        user: "balam".into(),
        database: "balam".into(),
        tls: Tls::default(),
        timeout_secs: 10,
        ssh: None,
    })
}

async fn exercise(config: Target, binary: &str) {
    let mut s = Session::connect(&config, "balam", OPEN).await.unwrap();
    run(&mut s, "DROP TABLE IF EXISTS jaguares").await.unwrap();
    run(
        &mut s,
        "CREATE TABLE jaguares (id INTEGER, nombre VARCHAR(50), peso DECIMAL(5,2), nacido DATE)",
    )
    .await
    .unwrap();

    let r = run(
        &mut s,
        "INSERT INTO jaguares VALUES (1, 'Ñandú', 80.25, '2020-01-02'), (2, NULL, NULL, NULL)",
    )
    .await
    .unwrap();
    assert_eq!(r.rows_affected, 2);

    let r = run(&mut s, "SELECT * FROM jaguares ORDER BY id")
        .await
        .unwrap();
    assert_eq!(r.columns, ["id", "nombre", "peso", "nacido"]);
    let text = |v: &str| Some(v.to_owned());
    assert_eq!(
        r.rows[0],
        [text("1"), text("Ñandú"), text("80.25"), text("2020-01-02")]
    );
    assert_eq!(r.rows[1], [text("2"), None, None, None]);

    // Varias sentencias: se muestra el último conjunto de filas.
    let r = run(&mut s, "SELECT 1 AS a; SELECT 2 AS b").await.unwrap();
    assert_eq!(
        (r.columns, r.rows),
        (vec!["b".into()], vec![vec![text("2")]])
    );

    // La transacción sobrevive entre ejecuciones.
    let mssql = matches!(config, Target::Mssql(_));
    let begin = if mssql { "BEGIN TRANSACTION" } else { "BEGIN" };
    run(&mut s, begin).await.unwrap();
    run(&mut s, "DELETE FROM jaguares").await.unwrap();
    run(&mut s, "ROLLBACK").await.unwrap();
    let r = run(&mut s, "SELECT COUNT(*) FROM jaguares").await.unwrap();
    assert_eq!(r.rows[0][0], text("2"));

    // El tope de filas no corta las sentencias siguientes.
    let mut many = format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i <= {}) SELECT i FROM n",
        MAX_ROWS - 1
    );
    if mssql {
        many = many.replace("RECURSIVE ", "") + " OPTION (MAXRECURSION 0)";
    }
    let r = run(&mut s, &many).await.unwrap();
    assert_eq!((r.rows.len(), r.truncated), (MAX_ROWS, false));
    // 2 filas combinadas 12 veces = 4096 filas.
    let tables: Vec<_> = (0..12).map(|i| format!("jaguares t{i}")).collect();
    let cross = format!("SELECT t0.id FROM {}", tables.join(", "));
    let r = run(
        &mut s,
        &format!("{cross}; DELETE FROM jaguares WHERE id = 2"),
    )
    .await
    .unwrap();
    assert_eq!((r.rows.len(), r.truncated), (MAX_ROWS, true));
    let r = run(&mut s, "SELECT COUNT(*) FROM jaguares").await.unwrap();
    assert_eq!(r.rows[0][0], text("1"));

    let r = run(&mut s, binary).await.unwrap();
    assert!(
        r.rows[0][0].as_deref().unwrap().ends_with("xff00"),
        "{:?}",
        r.rows
    );

    let error = run(&mut s, "SELECT * FROM no_existe")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no_existe") && !error.contains("at line"),
        "{error}"
    );
    assert!(
        s.catalog()
            .await
            .unwrap()
            .tables()
            .await
            .unwrap()
            .iter()
            .any(|t| t.name == "jaguares")
    );
    run(&mut s, "DROP TABLE jaguares").await.unwrap();
    s.close().await.unwrap();
}

#[tokio::test]
async fn sqlite() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = file.path().to_str().unwrap().to_owned();
    exercise(Target::Sqlite { path }, "SELECT x'ff00'").await;
}

#[tokio::test]
async fn sqlite_does_not_create_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("typo.db");
    let config = Target::Sqlite {
        path: path.to_str().unwrap().into(),
    };
    assert!(Session::connect(&config, "balam", OPEN).await.is_err());
    assert!(!path.exists());
}

#[tokio::test]
async fn postgres() {
    let Some(c) = server("BALAM_TEST_PG_PORT") else {
        return;
    };
    exercise(Target::Postgres(c), "SELECT '\\xff00'::bytea").await;
}

#[tokio::test]
async fn mysql() {
    let Some(c) = server("BALAM_TEST_MYSQL_PORT") else {
        return;
    };
    exercise(Target::Mysql(c), "SELECT x'ff00'").await;
}

/// Las dos capas de solo lectura, las confirmaciones y la salida de solo lectura.
async fn protections(target: Target) {
    let mut s = Session::connect(&target, "balam", OPEN).await.unwrap();
    run(&mut s, "DROP TABLE IF EXISTS guardias").await.unwrap();
    run(&mut s, "CREATE TABLE guardias (id INTEGER)")
        .await
        .unwrap();

    // Fuera de un entorno crítico: se confirma lo destructivo, no lo demás.
    let delete = "DELETE FROM guardias";
    let insert = "INSERT INTO guardias VALUES (1)";
    assert!(matches!(
        s.execute(insert, None).await.unwrap(),
        Execution::Done(_)
    ));
    let Execution::NeedsConfirmation {
        token,
        risk,
        type_name,
        ..
    } = s.execute(delete, None).await.unwrap()
    else {
        panic!("se ejecutó sin preguntar")
    };
    assert_eq!((risk, type_name), (Risk::Destructive, None));
    let c = Confirmation {
        token,
        typed: String::new(),
    };
    // No sirve para otro SQL, y al usarse mal se pierde.
    let other = s.execute("DROP TABLE guardias", Some(&c)).await.unwrap();
    assert!(matches!(other, Execution::NeedsConfirmation { .. }));
    let again = s.execute(delete, Some(&c)).await.unwrap();
    assert!(matches!(again, Execution::NeedsConfirmation { .. }));
    let Execution::NeedsConfirmation { token, .. } = again else {
        unreachable!()
    };
    let c = Confirmation {
        token,
        typed: String::new(),
    };
    assert!(matches!(
        s.execute(delete, Some(&c)).await.unwrap(),
        Execution::Done(_)
    ));
    // Una sola vez.
    let twice = s.execute(delete, Some(&c)).await.unwrap();
    assert!(matches!(twice, Execution::NeedsConfirmation { .. }));
    s.close().await.unwrap();

    let production = Guard {
        read_only: true,
        critical: true,
    };
    let mut s = Session::connect(&target, "balam", production)
        .await
        .unwrap();
    assert!(matches!(
        s.execute(insert, None).await,
        Err(Error::ReadOnly)
    ));
    // SQL Server no tiene un modo de solo lectura por sesión: ahí solo existe la primera capa.
    if !matches!(target, Target::Mssql(_)) {
        assert!(
            s.execute_without_policy(insert).await.is_err(),
            "falló la segunda capa"
        );
    }
    run(&mut s, "SELECT * FROM guardias").await.unwrap();

    assert!(matches!(
        s.allow_writes("otra").await,
        Err(Error::WrongName)
    ));
    assert!(matches!(
        s.execute(insert, None).await,
        Err(Error::ReadOnly)
    ));
    s.allow_writes(&target.database_name()).await.unwrap();

    // Crítico: toda escritura se confirma; lo destructivo exige el nombre, revisado aquí.
    let asked = s.execute(insert, None).await.unwrap();
    assert!(matches!(
        asked,
        Execution::NeedsConfirmation {
            type_name: None,
            ..
        }
    ));
    run(&mut s, insert).await.unwrap();
    let Execution::NeedsConfirmation {
        token, type_name, ..
    } = s.execute(delete, None).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(type_name, Some(target.database_name()));
    let c = Confirmation {
        token,
        typed: "no".into(),
    };
    assert!(matches!(
        s.execute(delete, Some(&c)).await,
        Err(Error::WrongName)
    ));
    let left = run(&mut s, "SELECT COUNT(*) FROM guardias").await.unwrap();
    assert_eq!(left.rows[0][0].as_deref(), Some("1"));
    run(&mut s, "DROP TABLE guardias").await.unwrap();
    s.close().await.unwrap();
}

#[tokio::test]
async fn sqlite_protections() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = file.path().to_str().unwrap().to_owned();
    protections(Target::Sqlite { path }).await;
}

#[tokio::test]
async fn postgres_protections() {
    if let Some(c) = server("BALAM_TEST_PG_PORT") {
        protections(Target::Postgres(c)).await;
    }
}

#[tokio::test]
async fn mysql_protections() {
    if let Some(c) = server("BALAM_TEST_MYSQL_PORT") {
        protections(Target::Mysql(c)).await;
    }
}

#[tokio::test]
async fn sql_server() {
    if let Some(c) = server("BALAM_TEST_MSSQL_PORT") {
        exercise(Target::Mssql(c.clone()), "SELECT 0xff00").await;
        protections(Target::Mssql(c)).await;
    }
}

/// Un servidor que acepta la conexión y nunca contesta, como con una VPN caída.
#[tokio::test]
async fn silent_server_times_out() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let s = Server {
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        user: "balam".into(),
        database: "balam".into(),
        tls: Tls::default(),
        timeout_secs: 1,
        ssh: None,
    };
    for target in [
        Target::Postgres(s.clone()),
        Target::Mysql(s.clone()),
        Target::Mssql(s),
    ] {
        let Err(e) = Session::connect(&target, "", OPEN).await else {
            panic!()
        };
        assert!(matches!(e, Error::Timeout(1)) && e.to_string().contains("VPN"));
    }
}

/// Necesita los servidores de `scripts/tls-servers.sh`.
#[tokio::test]
async fn tls() {
    let Ok(dir) = std::env::var("BALAM_TEST_TLS_DIR") else {
        return;
    };
    let make = |pg: bool, port: u16, mode: TlsMode, ca: &str| {
        let s = Server {
            host: "localhost".into(),
            port,
            user: "balam".into(),
            database: "balam".into(),
            tls: Tls {
                mode,
                ca: Some(format!("{dir}/{ca}.crt")),
                ..Tls::default()
            },
            timeout_secs: 10,
            ssh: None,
        };
        if pg {
            Target::Postgres(s)
        } else {
            Target::Mysql(s)
        }
    };
    for (pg, base) in [(true, 55440), (false, 53340)] {
        let (good, expired, wrong_host) = (base, base + 1, base + 2);
        for (port, mode) in [
            (good, TlsMode::VerifyFull),
            (good, TlsMode::VerifyCa),
            (good, TlsMode::Required),
            (wrong_host, TlsMode::VerifyCa),
        ] {
            let mut s = Session::connect(&make(pg, port, mode, "ca"), "balam", OPEN)
                .await
                .unwrap_or_else(|e| panic!("{port} {mode:?}: {e}"));
            assert_eq!(s.encrypted().await.unwrap(), Some(true));
        }
        let mut s = Session::connect(&make(pg, good, TlsMode::Disabled, "ca"), "balam", OPEN)
            .await
            .unwrap();
        assert_eq!(s.encrypted().await.unwrap(), Some(false));
        for (port, ca) in [(expired, "ca"), (wrong_host, "ca"), (good, "other")] {
            let target = make(pg, port, TlsMode::VerifyFull, ca);
            let Err(e) = Session::connect(&target, "balam", OPEN).await else {
                panic!("aceptó {port} con {ca}")
            };
            println!("{port} {ca}: {e}");
            assert!(e.to_string().contains("cifrada"), "{e}");
        }
    }

    // SQL Server tiene un solo certificado, a nombre de `localhost`.
    if let Some(mut s) = server("BALAM_TEST_MSSQL_PORT") {
        for (host, mode, ca, ok) in [
            ("localhost", TlsMode::VerifyFull, "ca", true),
            ("localhost", TlsMode::Required, "other", true),
            ("localhost", TlsMode::VerifyFull, "other", false),
            ("127.0.0.1", TlsMode::VerifyFull, "ca", false),
            ("localhost", TlsMode::VerifyCa, "ca", false),
        ] {
            s.host = host.into();
            s.tls.mode = mode;
            s.tls.ca = Some(format!("{dir}/{ca}.crt"));
            let result = Session::connect(&Target::Mssql(s.clone()), "balam", OPEN).await;
            if let Err(e) = &result {
                println!("SQL Server {host} {mode:?} {ca}: {e}");
            }
            assert_eq!(result.is_ok(), ok, "{host} {mode:?} {ca}");
        }
    }

    // El usuario `cert` exige un certificado de cliente.
    let Target::Mysql(mut s) = make(false, 53340, TlsMode::VerifyFull, "ca") else {
        unreachable!()
    };
    s.user = "cert".into();
    let without = Session::connect(&Target::Mysql(s.clone()), "balam", OPEN).await;
    assert!(without.is_err());
    s.tls.cert = Some(format!("{dir}/client.crt"));
    assert!(
        Session::connect(&Target::Mysql(s.clone()), "balam", OPEN)
            .await
            .is_err(),
        "falta la llave"
    );
    s.tls.key = Some(format!("{dir}/client.key"));
    Session::connect(&Target::Mysql(s), "balam", OPEN)
        .await
        .unwrap();
}

/// Un SQL Browser simulado: en Linux no existe. El servidor comprueba después el nombre.
#[tokio::test]
async fn named_instance() {
    let Some(mut s) = server("BALAM_TEST_MSSQL_PORT") else {
        return;
    };
    let browser = tokio::net::UdpSocket::bind("127.0.0.1:1434").await.unwrap();
    let port = s.port;
    tokio::spawn(async move {
        let mut ask = [0; 64];
        let (n, from) = browser.recv_from(&mut ask).await.unwrap();
        assert_eq!(&ask[1..n], b"MSSQLSERVER");
        let text = format!(
            "ServerName;PRUEBA;InstanceName;MSSQLSERVER;IsClustered;No;Version;16.0.1000.6;tcp;{port};;"
        );
        let mut reply = vec![5];
        reply.extend((text.len() as u16).to_le_bytes());
        reply.extend(text.as_bytes());
        browser.send_to(&reply, from).await.unwrap();
    });
    s.host = "127.0.0.1\\MSSQLSERVER".into();
    s.port = 1;
    let mut s = Session::connect(&Target::Mssql(s), "balam", OPEN)
        .await
        .unwrap();
    let r = run(&mut s, "SELECT 1").await.unwrap();
    assert_eq!(r.rows[0][0].as_deref(), Some("1"));
}
