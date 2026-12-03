//! Respaldar y restaurar en una base vacía da el mismo esquema y los mismos datos.
//! `BALAM_TEST_TOOLS`: carpeta de `scripts/db-tools.sh`. El usuario `balam` debe poder crear bases.

use std::path::PathBuf;

use balam_core::{
    Confirmation, Error, Execution, Guard, Server, Session, Target, Tls,
    backup::{Content, Options},
    schema::TableSchema,
};

const OPEN: Guard = Guard {
    read_only: false,
    critical: false,
};

async fn run(s: &mut Session, sql: &str) -> Vec<Vec<Option<String>>> {
    s.execute_without_policy(sql)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .rows
}

async fn snapshot(s: &mut Session) -> (Vec<TableSchema>, Vec<Vec<Option<String>>>) {
    let mut c = s.catalog().await.unwrap();
    let mut model = c.schema(None).await.unwrap();
    c.close().await.unwrap();
    for i in model.iter_mut().flat_map(|t| &mut t.indexes) {
        (i.bytes, i.scans) = (None, None);
    }
    // En MySQL el esquema es el nombre de la base, y aquí cambia a propósito.
    for t in &mut model {
        t.schema.clear();
        t.foreign_keys.iter_mut().for_each(|f| f.ref_schema.clear());
    }
    let mut rows = run(s, "SELECT * FROM res_a ORDER BY id").await;
    rows.extend(run(s, "SELECT * FROM res_b ORDER BY id").await);
    rows.extend(run(s, "SELECT * FROM res_v ORDER BY id").await);
    (model, rows)
}

const TABLES: &str = "CREATE TABLE res_a (id INT PRIMARY KEY, t VARCHAR(80), CONSTRAINT res_ch CHECK (id > 0));\
    INSERT INTO res_a VALUES (1, 'jaguar; -- \"ñandú\" ''x'' \\ 🐆'), (2, NULL), (3, '');\
    CREATE TABLE res_b (id INT PRIMARY KEY, a_id INT, FOREIGN KEY (a_id) REFERENCES res_a (id) ON DELETE CASCADE);\
    CREATE INDEX res_i ON res_b (a_id);\
    INSERT INTO res_b VALUES (1, 1), (2, NULL);\
    CREATE VIEW res_v AS SELECT id FROM res_a WHERE id > 1";

fn servers() -> Vec<Server> {
    let server = |var: &str| {
        Some(Server {
            host: "127.0.0.1".into(),
            port: std::env::var(var).ok()?.parse().unwrap(),
            user: "balam".into(),
            database: "balam".into(),
            tls: Tls::default(),
            timeout_secs: 10,
            ssh: None,
        })
    };
    ["BALAM_TEST_PG_PORT", "BALAM_TEST_MYSQL_PORT"]
        .into_iter()
        .filter_map(server)
        .collect()
}

#[tokio::test]
async fn servers_round_trip() {
    let Ok(tools) = std::env::var("BALAM_TEST_TOOLS") else {
        return;
    };
    let tools = PathBuf::from(tools);
    let dir = tempfile::tempdir().unwrap();
    for (n, server) in servers().into_iter().enumerate() {
        let is_pg = std::env::var("BALAM_TEST_PG_PORT").is_ok_and(|p| p == server.port.to_string());
        let at = |database: &str| {
            let s = Server {
                database: database.into(),
                ..server.clone()
            };
            if is_pg {
                Target::Postgres(s)
            } else {
                Target::Mysql(s)
            }
        };
        let mut admin = Session::connect(&at("balam"), "balam", OPEN).await.unwrap();
        for db in ["res_origen", "res_destino"] {
            run(&mut admin, &format!("DROP DATABASE IF EXISTS {db}")).await;
            run(&mut admin, &format!("CREATE DATABASE {db}")).await;
        }
        let mut from = Session::connect(&at("res_origen"), "balam", OPEN)
            .await
            .unwrap();
        run(&mut from, TABLES).await;
        let path = dir.path().join(format!("{n}.respaldo"));
        let options = Options {
            content: Content::All,
            tables: vec![],
            tools: Some(tools.clone()),
        };
        assert!(from.backup(&options, &path).await.unwrap() > 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Nunca encima de datos.
        assert!(from.restore(&path, Some(&tools), None).await.is_err());
        let mut to = Session::connect(&at("res_destino"), "balam", OPEN)
            .await
            .unwrap();
        let Some(Execution::NeedsConfirmation { token, .. }) =
            to.restore(&path, Some(&tools), None).await.unwrap()
        else {
            panic!("restaurar siempre pregunta")
        };
        let c = Confirmation {
            token,
            typed: String::new(),
        };
        assert!(
            to.restore(&path, Some(&tools), Some(&c))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(snapshot(&mut to).await, snapshot(&mut from).await);

        // Un fallo no deja archivo, ni siquiera parcial.
        let mut gone = options.clone();
        gone.tables = vec![balam_core::grid::TableRef {
            schema: "public".into(),
            name: "no_existe".into(),
        }];
        let bad = dir.path().join("malo");
        assert!(from.backup(&gone, &bad).await.is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), n + 1);

        let guard = Guard {
            read_only: true,
            critical: false,
        };
        from.close().await.unwrap();
        to.close().await.unwrap();
        run(&mut admin, "DROP DATABASE res_destino").await;
        run(&mut admin, "CREATE DATABASE res_destino").await;
        let mut reader = Session::connect(&at("res_destino"), "balam", guard)
            .await
            .unwrap();
        assert!(matches!(
            reader.restore(&path, Some(&tools), None).await,
            Err(Error::ReadOnly)
        ));
        reader.close().await.unwrap();
        for db in ["res_origen", "res_destino"] {
            run(&mut admin, &format!("DROP DATABASE {db}")).await;
        }
        admin.close().await.unwrap();
    }
}

#[tokio::test]
async fn sqlite_copy() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.db");
    std::fs::File::create(&file).unwrap();
    let open = |p: &std::path::Path| Target::Sqlite {
        path: p.to_str().unwrap().into(),
    };
    let mut s = Session::connect(&open(&file), "", OPEN).await.unwrap();
    run(&mut s, TABLES).await;
    let copy = dir.path().join("b'ñ.db");
    s.backup(&Options::default(), &copy).await.unwrap();
    let mut c = Session::connect(&open(&copy), "", OPEN).await.unwrap();
    assert_eq!(snapshot(&mut c).await, snapshot(&mut s).await);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[tokio::test]
async fn sql_server_round_trip() {
    let Ok(port) = std::env::var("BALAM_TEST_MSSQL_PORT") else {
        return;
    };
    let at = |database: &str| {
        Target::Mssql(Server {
            host: "127.0.0.1".into(),
            port: port.parse().unwrap(),
            user: "balam".into(),
            database: database.into(),
            tls: Tls::default(),
            timeout_secs: 10,
            ssh: None,
        })
    };
    let mut s = Session::connect(&at("balam"), "balam", OPEN).await.unwrap();
    for db in ["res_origen", "res_destino"] {
        run(&mut s, &format!("DROP DATABASE IF EXISTS {db}")).await;
    }
    run(&mut s, "CREATE DATABASE res_origen").await;
    let mut from = Session::connect(&at("res_origen"), "balam", OPEN)
        .await
        .unwrap();
    for sql in TABLES.replace("\\ 🐆", "").split(";CREATE VIEW") {
        // Una vista debe ir sola en su lote.
        let sql = if sql.starts_with("CREATE TABLE") {
            sql.into()
        } else {
            format!("CREATE VIEW{sql}")
        };
        run(&mut from, &sql).await;
    }
    let name = format!("balam-{}.bak", std::process::id());
    assert!(from.backup_on_server("../x.bak").await.is_err());
    let path = from.backup_on_server(&name).await.unwrap();
    // Nunca se agrega a una copia que ya existe.
    assert!(from.backup_on_server(&name).await.is_err());
    assert!(
        s.restore_on_server(&path, "res_origen", None)
            .await
            .is_err()
    );
    let Some(Execution::NeedsConfirmation { token, .. }) = s
        .restore_on_server(&path, "res_destino", None)
        .await
        .unwrap()
    else {
        panic!("restaurar siempre pregunta")
    };
    let c = Confirmation {
        token,
        typed: String::new(),
    };
    let done = s.restore_on_server(&path, "res_destino", Some(&c)).await;
    assert!(done.unwrap().is_none());
    let mut to = Session::connect(&at("res_destino"), "balam", OPEN)
        .await
        .unwrap();
    assert_eq!(snapshot(&mut to).await, snapshot(&mut from).await);
    to.close().await.unwrap();
    from.close().await.unwrap();
    for db in ["res_origen", "res_destino"] {
        run(&mut s, &format!("DROP DATABASE {db}")).await;
    }
    s.close().await.unwrap();
}
