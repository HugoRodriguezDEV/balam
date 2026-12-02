//! Uso diario: transacciones, cancelación y explorador.
//! Mismas variables que `engines.rs` para probar los servidores.

use std::time::{Duration, Instant};

use balam_core::{
    Confirmation, Error, Execution, Guard, QueryResult, Server, Session, Target, Tls, TxState,
    catalog::RoutineKind,
};

const OPEN: Guard = Guard {
    read_only: false,
    critical: false,
};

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

fn servers() -> Vec<Target> {
    let server = |var: &str| {
        Some(Server {
            host: "127.0.0.1".into(),
            port: std::env::var(var).ok()?.parse().unwrap(),
            user: "balam".into(),
            database: "balam".into(),
            tls: Tls::default(),
            timeout_secs: 10,
        })
    };
    let pg = server("BALAM_TEST_PG_PORT").map(Target::Postgres);
    let my = server("BALAM_TEST_MYSQL_PORT").map(Target::Mysql);
    pg.into_iter().chain(my).collect()
}

/// Todos los motores disponibles. El archivo temporal vive mientras dure la prueba.
fn targets() -> (tempfile::NamedTempFile, Vec<Target>) {
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = file.path().to_str().unwrap().to_owned();
    let mut all = servers();
    all.push(Target::Sqlite { path });
    (file, all)
}

#[tokio::test]
async fn transactions() {
    let (_file, all) = targets();
    for target in all {
        let mut s = Session::connect(&target, "balam", OPEN).await.unwrap();
        run(&mut s, "DROP TABLE IF EXISTS cuentas").await.unwrap();
        run(&mut s, "CREATE TABLE cuentas (id INTEGER PRIMARY KEY)")
            .await
            .unwrap();
        assert_eq!(s.transaction().state, TxState::None);

        // A mano, con comentarios y en minúsculas.
        run(&mut s, "/* x */ begin").await.unwrap();
        assert_eq!(s.transaction().state, TxState::Open, "{target:?}");
        run(&mut s, "INSERT INTO cuentas VALUES (1)").await.unwrap();
        assert!(s.set_manual(true).is_err());
        s.rollback().await.unwrap();
        assert_eq!(s.transaction().state, TxState::None);

        // Manual: se abre sola al escribir, no al leer.
        s.set_manual(true).unwrap();
        run(&mut s, "SELECT * FROM cuentas").await.unwrap();
        assert_eq!(s.transaction().state, TxState::None);
        run(&mut s, "INSERT INTO cuentas VALUES (2)").await.unwrap();
        assert_eq!(s.transaction().state, TxState::Open);
        let failed = run(&mut s, "INSERT INTO cuentas VALUES (2)").await;
        assert!(failed.is_err());
        if matches!(target, Target::Postgres(_)) {
            assert_eq!(s.transaction().state, TxState::Failed);
            assert!(s.commit().await.is_err());
            s.rollback().await.unwrap();
            run(&mut s, "INSERT INTO cuentas VALUES (2)").await.unwrap();
        }
        s.commit().await.unwrap();
        let r = run(&mut s, "SELECT id FROM cuentas").await.unwrap();
        assert_eq!(r.rows, [[Some("2".to_owned())]]);

        // El DDL de MySQL confirma solo, y se avisa.
        run(&mut s, "INSERT INTO cuentas VALUES (3)").await.unwrap();
        let asked = s
            .execute("CREATE TABLE cuentas_tmp (id INTEGER)", None)
            .await
            .unwrap();
        let warned = matches!(asked, Execution::NeedsConfirmation { commits: true, .. });
        assert_eq!(warned, matches!(target, Target::Mysql(_)));
        s.rollback().await.unwrap();
        s.set_manual(false).unwrap();
        run(&mut s, "DROP TABLE cuentas").await.unwrap();
        s.close().await.unwrap();
    }
}

#[tokio::test]
async fn cancel() {
    let (_file, all) = targets();
    for target in all {
        let slow = match target {
            Target::Postgres(_) => "SELECT pg_sleep(20)",
            Target::Mysql(_) => "SELECT SLEEP(20) FROM (SELECT 1 UNION SELECT 2) t",
            Target::Sqlite { .. } => {
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n) SELECT count(*) FROM n"
            }
        };
        let mut s = Session::connect(&target, "balam", OPEN).await.unwrap();
        let canceller = s.canceller();
        assert!(!canceller.cancel().await.unwrap());
        let task = tokio::spawn(async move {
            let started = Instant::now();
            let result = s.execute(slow, None).await;
            (s, result.is_err(), started.elapsed())
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(canceller.cancel().await.unwrap());
        let (mut s, _failed, took) = task.await.unwrap();
        assert!(took < Duration::from_secs(2), "{target:?}: {took:?}");
        // La sesión sigue sirviendo.
        let r = run(&mut s, "SELECT 1").await.unwrap();
        assert_eq!(r.rows[0][0].as_deref(), Some("1"));
    }
}

#[tokio::test]
async fn catalog() {
    let (_file, all) = targets();
    for target in all {
        let mut s = Session::connect(&target, "balam", OPEN).await.unwrap();
        for sql in [
            "DROP VIEW IF EXISTS vista_peces",
            "DROP TABLE IF EXISTS peces",
            "CREATE TABLE peces (id INTEGER PRIMARY KEY, nombre VARCHAR(20) NOT NULL, nota TEXT)",
            "CREATE VIEW vista_peces AS SELECT id FROM peces",
        ] {
            run(&mut s, sql).await.unwrap();
        }
        let extra: &[&str] = match target {
            Target::Postgres(_) => &[
                "CREATE OR REPLACE FUNCTION pez(a int) RETURNS int LANGUAGE sql AS 'SELECT a'",
                "CREATE OR REPLACE FUNCTION pez(a text) RETURNS text LANGUAGE sql AS 'SELECT a'",
                "CREATE OR REPLACE PROCEDURE nadar() LANGUAGE sql AS 'SELECT 1'",
            ],
            Target::Mysql(_) => &[
                "DROP FUNCTION IF EXISTS pez",
                "CREATE FUNCTION pez(a INT) RETURNS INT DETERMINISTIC RETURN a",
                "CREATE TRIGGER pez_alta BEFORE INSERT ON peces FOR EACH ROW SET NEW.nota = 'x'",
            ],
            Target::Sqlite { .. } => {
                &["CREATE TRIGGER pez_alta AFTER INSERT ON peces BEGIN SELECT 1; END"]
            }
        };
        for sql in extra {
            run(&mut s, sql).await.unwrap();
        }

        // Con una transacción abierta en la sesión, el explorador no espera.
        let mut c = s.catalog().await.unwrap();
        let tables = c.tables().await.unwrap();
        assert!(tables.iter().any(|t| t.name == "peces" && !t.view));
        assert!(tables.iter().any(|t| t.name == "vista_peces" && t.view));
        let schema = &tables.iter().find(|t| t.name == "peces").unwrap().schema;
        let columns = c.columns(Some((schema, "peces"))).await.unwrap();
        let seen: Vec<_> = columns
            .iter()
            .map(|c| (c.name.as_str(), c.nullable))
            .collect();
        assert_eq!(seen, [("id", false), ("nombre", false), ("nota", true)]);
        assert!(columns[1].kind.contains("(20)"), "{}", columns[1].kind);
        assert!(c.columns(None).await.unwrap().len() >= 4);
        assert!(
            c.columns(Some((schema, "x' OR '1'='1")))
                .await
                .unwrap()
                .is_empty()
        );

        let routines = c.routines().await.unwrap();
        let pez: Vec<_> = routines.iter().filter(|r| r.name == "pez").collect();
        if matches!(target, Target::Postgres(_)) {
            assert_eq!(pez.len(), 2);
            assert_ne!(pez[0].signature, pez[1].signature);
            assert!(routines.iter().any(|r| r.kind == RoutineKind::Procedure));
        }
        for r in routines.iter().filter(|r| r.name.starts_with("pez")) {
            let text = c.definition(r.kind, &r.id).await.unwrap();
            assert!(text.to_uppercase().contains("CREATE"), "{text}");
        }

        if !matches!(target, Target::Sqlite { .. }) {
            let all = c.databases().await.unwrap();
            assert!(all.iter().any(|d| d == "balam"));
            let other = if matches!(target, Target::Postgres(_)) {
                "postgres"
            } else {
                "information_schema"
            };
            s.use_database(other).await.unwrap();
            assert_eq!(s.target().database_name(), other);
            s.use_database("balam").await.unwrap();
        }
        run(&mut s, "DROP VIEW vista_peces").await.unwrap();
        run(&mut s, "DROP TABLE peces").await.unwrap();
    }
}
