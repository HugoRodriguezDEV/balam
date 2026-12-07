//! Uso diario: transacciones, cancelación y explorador.
//! Mismas variables que `engines.rs` para probar los servidores.

use std::time::{Duration, Instant};

use balam_core::{
    Confirmation, Error, Execution, Guard, Kind, QueryResult, Server, Session, Target, Tls,
    TxState,
    catalog::RoutineKind,
    export::Format,
    grid::{Applied, Cell, Edit, Filter, Op, PageRequest, Sort, TableRef},
    library::{Favorite, Library, NewEntry, Outcome},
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
            ssh: None,
        })
    };
    let pg = server("BALAM_TEST_PG_PORT").map(Target::Postgres);
    let my = server("BALAM_TEST_MYSQL_PORT").map(Target::Mysql);
    let ms = server("BALAM_TEST_MSSQL_PORT").map(Target::Mssql);
    pg.into_iter().chain(my).chain(ms).collect()
}

fn begin(t: &Target) -> &'static str {
    match t {
        Target::Mssql(_) => "BEGIN TRANSACTION",
        _ => "BEGIN",
    }
}

/// El esquema donde quedan las tablas de prueba.
fn schema(t: &Target) -> &'static str {
    match t {
        Target::Postgres(_) => "public",
        Target::Mysql(_) => "balam",
        Target::Mssql(_) => "dbo",
        Target::Sqlite { .. } => "main",
    }
}

/// T-SQL no tiene `RECURSIVE` y limita la recursión si no se le dice otra cosa.
fn recursive(sql: &str, t: &Target) -> String {
    match t {
        Target::Mssql(_) => sql.replace("RECURSIVE ", "") + " OPTION (MAXRECURSION 0)",
        _ => sql.into(),
    }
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
        run(
            &mut s,
            &format!("/* x */ {}", begin(&target).to_lowercase()),
        )
        .await
        .unwrap();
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
            Target::Mssql(_) => {
                "SELECT COUNT_BIG(*) FROM sys.all_columns a, sys.all_columns b, sys.all_columns c, sys.all_columns d"
            }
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
            Target::Mssql(_) => &[
                "CREATE OR ALTER FUNCTION pez(@a int) RETURNS int AS BEGIN RETURN @a END",
                "CREATE OR ALTER TRIGGER pez_alta ON peces AFTER INSERT AS SELECT 1",
                "CREATE OR ALTER PROCEDURE nadar AS SELECT 1",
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
            let other = match target {
                Target::Postgres(_) => "postgres",
                Target::Mssql(_) => "master",
                _ => "information_schema",
            };
            s.use_database(other).await.unwrap();
            assert_eq!(s.target().database_name(), other);
            s.use_database("balam").await.unwrap();
        }
        run(&mut s, "DROP VIEW vista_peces").await.unwrap();
        run(&mut s, "DROP TABLE peces").await.unwrap();
    }
}

fn text(s: &str) -> Cell {
    Cell::Text(s.into())
}

fn values(pairs: &[(&str, Cell)]) -> std::collections::BTreeMap<String, Cell> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).into(), v.clone()))
        .collect()
}

/// Acepta la pregunta y devuelve el resultado junto con el SQL mostrado.
async fn apply(s: &mut Session, t: &TableRef, edits: &[Edit]) -> Result<(Applied, String), Error> {
    let Applied::Question(Execution::NeedsConfirmation { token, sql, .. }) =
        s.apply(t, edits, None).await?
    else {
        panic!("aplicó sin preguntar")
    };
    let c = Confirmation {
        token,
        typed: String::new(),
    };
    Ok((s.apply(t, edits, Some(&c)).await?, sql))
}

#[tokio::test]
async fn grid() {
    let (_file, all) = targets();
    for target in all {
        let mut s = Session::connect(&target, "balam", OPEN).await.unwrap();
        let blob = match target {
            Target::Postgres(_) => "bytea",
            Target::Mssql(_) => "varbinary(9)",
            _ => "BLOB",
        };
        for sql in [
            "DROP TABLE IF EXISTS \"rara's\"".to_owned(),
            "DROP TABLE IF EXISTS nidos".to_owned(),
            "DROP TABLE IF EXISTS aves".to_owned(),
            "DROP TABLE IF EXISTS sin_llave".to_owned(),
            format!("CREATE TABLE aves (id INTEGER PRIMARY KEY, nombre VARCHAR(5), peso DECIMAL(8,2), foto {blob})"),
            "CREATE TABLE sin_llave (a INTEGER)".to_owned(),
            // MySQL ignora REFERENCES junto a la columna: la llave va aparte.
            "CREATE TABLE nidos (id INTEGER PRIMARY KEY, ave INTEGER, FOREIGN KEY (ave) REFERENCES aves (id))".to_owned(),
            "INSERT INTO aves (id, nombre, peso) VALUES (1, 'Tucán', 2.50), (2, '', 10), (3, NULL, 9), (4, 'a%b', 9)".to_owned(),
        ] {
            let sql = if matches!(target, Target::Mysql(_)) { sql.replace('"', "`") } else { sql };
            run(&mut s, &sql).await.unwrap();
        }
        let hex = match target {
            Target::Postgres(_) => "'\\x00ff'",
            Target::Mssql(_) => "0x00ff",
            _ => "x'00ff'",
        };
        run(
            &mut s,
            &format!("UPDATE aves SET foto = {hex} WHERE id = 1"),
        )
        .await
        .unwrap();
        let schema = schema(&target);
        let table = |name: &str| TableRef {
            schema: schema.into(),
            name: name.into(),
        };
        let t = table("aves");
        let all_rows = |filters: Vec<Filter>, sort: Vec<Sort>, limit, offset| PageRequest {
            table: t.clone(),
            filters,
            sort,
            limit,
            offset,
        };
        let filter = |column: &str, op, value: &str| {
            vec![Filter {
                column: column.into(),
                op,
                value: value.into(),
            }]
        };

        let p = s.page(&all_rows(vec![], vec![], 3, 0)).await.unwrap();
        assert!(
            p.more && p.read_only_reason.is_none(),
            "{:?}",
            p.read_only_reason
        );
        assert_eq!(p.rows.len(), 3);
        assert_eq!((&p.rows[1][1], &p.rows[2][1]), (&text(""), &Cell::Null));
        let Cell::Binary { binary } = &p.rows[0][3] else {
            panic!("{:?}", p.rows[0][3])
        };
        assert!(binary.to_lowercase().ends_with("x00ff"), "{binary}");
        assert!(p.columns[0].key && !p.columns[1].key);

        // Orden por varias columnas, numérico y en el servidor.
        let sort = vec![
            Sort {
                column: "peso".into(),
                desc: true,
            },
            Sort {
                column: "id".into(),
                desc: true,
            },
        ];
        let p = s.page(&all_rows(vec![], sort, 10, 0)).await.unwrap();
        let ids: Vec<_> = p.rows.iter().map(|r| r[0].clone()).collect();
        assert_eq!(
            ids,
            [text("2"), text("4"), text("3"), text("1")],
            "{target:?}"
        );

        for (f, expected) in [
            (filter("nombre", Op::Contains, "%"), 1),
            (filter("nombre", Op::Contains, "' OR 1=1 --"), 0),
            (filter("nombre", Op::Equals, "Tucán"), 1),
            (filter("nombre", Op::Null, ""), 1),
            (filter("nombre", Op::NotNull, ""), 3),
            (filter("peso", Op::Greater, "9"), 1),
            (filter("peso", Op::Less, "9"), 1),
            (filter("peso", Op::GreaterOrEquals, "9"), 3),
            (filter("peso", Op::LessOrEquals, "9"), 3),
            (filter("nombre", Op::NotEquals, "Tucán"), 2),
            (filter("nombre", Op::Like, "a%"), 1),
            (filter("nombre", Op::NotLike, "a%"), 2),
            (filter("id", Op::In, " 1, 3;\n4 ,"), 3),
        ] {
            let p = s.page(&all_rows(f.clone(), vec![], 10, 0)).await.unwrap();
            assert_eq!(p.rows.len(), expected, "{target:?} {f:?}");
        }
        assert!(
            s.page(&all_rows(filter("id", Op::In, " , "), vec![], 10, 0))
                .await
                .is_err()
        );

        // «Abrir en SQL»: la misma consulta, con los valores escritos, se puede ejecutar.
        let by_id = vec![Sort {
            column: "id".into(),
            desc: true,
        }];
        let sql = s
            .page_sql(&all_rows(
                filter("nombre", Op::NotEquals, "O'x"),
                by_id,
                2,
                1,
            ))
            .await
            .unwrap();
        assert!(
            sql.starts_with("SELECT * FROM") && sql.contains("'O''x'"),
            "{sql}"
        );
        let r = run(&mut s, &sql).await.unwrap();
        assert_eq!(r.rows.len(), 2, "{sql}");
        assert_eq!(r.rows[0][0].as_deref(), Some("2"), "{sql}");

        // Una llave foránea de una columna se ve como enlace a la fila de la otra tabla.
        let nidos = PageRequest {
            table: table("nidos"),
            filters: vec![],
            sort: vec![],
            limit: 10,
            offset: 0,
        };
        let p = s.page(&nidos).await.unwrap();
        let to = p.columns[1].references.as_ref().expect("sin relación");
        assert_eq!(
            (to.table.as_str(), to.column.as_str()),
            ("aves", "id"),
            "{target:?}"
        );
        assert!(p.columns[0].references.is_none());

        let unknown = filter("id\" = 1 OR 1=1 --", Op::Null, "");
        assert!(s.page(&all_rows(unknown, vec![], 10, 0)).await.is_err());

        let row =
            |p: &balam_core::grid::Page, i: usize| -> std::collections::BTreeMap<String, Cell> {
                p.columns
                    .iter()
                    .map(|c| c.name.clone())
                    .zip(p.rows[i].clone())
                    .collect()
            };
        let p = s.page(&all_rows(vec![], vec![], 10, 0)).await.unwrap();
        let (one, two, three) = (row(&p, 0), row(&p, 1), row(&p, 2));

        let edits = [
            Edit::Update {
                old: one.clone(),
                new: values(&[("nombre", text("O'x$1")), ("peso", Cell::Null)]),
            },
            Edit::Delete { old: two.clone() },
            Edit::Insert {
                values: values(&[("id", text("9")), ("nombre", text("?"))]),
            },
        ];
        let (done, sql) = apply(&mut s, &t, &edits).await.unwrap();
        assert!(matches!(done, Applied::Done), "{target:?} {done:?} {sql}");
        assert!(
            sql.contains("'O''x$1'") && sql.contains("NULL") && sql.contains("DELETE"),
            "{sql}"
        );
        assert_eq!(s.transaction().state, TxState::None);
        let r = run(
            &mut s,
            "SELECT nombre FROM aves WHERE id IN (1, 9) ORDER BY id",
        )
        .await
        .unwrap();
        assert_eq!(r.rows, [[Some("O'x$1".to_owned())], [Some("?".to_owned())]]);

        // `one` quedó vieja: no se pisa el cambio y lo demás se revierte.
        let edits = [
            Edit::Delete { old: three.clone() },
            Edit::Update {
                old: one,
                new: values(&[("nombre", text("pisa"))]),
            },
        ];
        let (conflict, _) = apply(&mut s, &t, &edits).await.unwrap();
        let Applied::Conflict {
            index: 1,
            current: Some(now),
        } = conflict
        else {
            panic!("{conflict:?}")
        };
        assert_eq!(now[1], text("O'x$1"));
        let gone = apply(&mut s, &t, &[Edit::Delete { old: two }])
            .await
            .unwrap()
            .0;
        assert!(matches!(gone, Applied::Conflict { current: None, .. }));

        // Un valor que no cabe da error; nunca se recorta. SQLite no limita la longitud.
        let long = [Edit::Update {
            old: three.clone(),
            new: values(&[("nombre", text("demasiado"))]),
        }];
        assert_eq!(
            apply(&mut s, &t, &long).await.is_ok(),
            matches!(target, Target::Sqlite { .. })
        );
        let binary = [Edit::Update {
            old: three,
            new: values(&[("foto", text("x"))]),
        }];
        assert_eq!(
            s.apply(&t, &binary, None).await.is_ok(),
            matches!(target, Target::Sqlite { .. })
        );

        // Dentro de una transacción abierta no confirma, y un error no la arruina.
        run(&mut s, begin(&target)).await.unwrap();
        let add = |id: &str| {
            [Edit::Insert {
                values: values(&[("id", text(id))]),
            }]
        };
        apply(&mut s, &t, &add("20")).await.unwrap();
        assert!(apply(&mut s, &t, &add("20")).await.is_err());
        assert_eq!(s.transaction().state, TxState::Open);
        let r = run(&mut s, "SELECT COUNT(*) FROM aves WHERE id = 20")
            .await
            .unwrap();
        assert_eq!(r.rows[0][0].as_deref(), Some("1"));
        s.rollback().await.unwrap();
        let r = run(&mut s, "SELECT COUNT(*) FROM aves WHERE id = 20")
            .await
            .unwrap();
        assert_eq!(r.rows[0][0].as_deref(), Some("0"));

        let p = s
            .page(&PageRequest {
                table: table("sin_llave"),
                ..all_rows(vec![], vec![], 5, 0)
            })
            .await
            .unwrap();
        assert!(p.read_only_reason.is_some());
        let add = [Edit::Insert {
            values: values(&[("a", text("1"))]),
        }];
        assert!(s.apply(&table("sin_llave"), &add, None).await.is_err());
        run(&mut s, "DROP TABLE nidos").await.unwrap();
        run(&mut s, "DROP TABLE aves").await.unwrap();
        run(&mut s, "DROP TABLE sin_llave").await.unwrap();

        let locked = Guard {
            read_only: true,
            critical: true,
        };
        let mut s = Session::connect(&target, "balam", locked).await.unwrap();
        assert!(s.apply(&t, &[], None).await.is_err());
    }
}

#[tokio::test]
async fn export() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("datos");
    let csv = |neutralize| Format::Csv {
        separator: ';',
        neutralize,
    };
    let (_file, all) = targets();
    for target in all {
        let mut s = Session::connect(&target, "balam", OPEN).await.unwrap();
        let sql = "SELECT 1 AS id, '=1+1' AS f, NULL AS n, '' AS v, 'a;\"b' AS c, -5 AS id";
        assert_eq!(s.export_query(sql, csv(true), &path).await.unwrap(), 1);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text, "id;f;n;v;c;id\r\n1;'=1+1;;\"\";\"a;\"\"b\";-5\r\n",
            "{target:?}"
        );
        s.export_query(sql, Format::Json, &path).await.unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!([{"id": 1, "f": "=1+1", "n": null, "v": "", "c": "a;\"b", "id_2": -5}])
        );

        // Ni escrituras ni lotes, y un fallo no toca el archivo anterior ni deja restos.
        let before = std::fs::read(&path).unwrap();
        for bad in [
            "DELETE FROM x",
            "SELECT 1; SELECT 2",
            "SELECT * FROM no_existe",
        ] {
            assert!(
                s.export_query(bad, csv(false), &path).await.is_err(),
                "{bad}"
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        let many = format!(
            "{} SELECT a.i FROM n a, n b",
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 400)"
        );
        assert_eq!(
            s.export_query(&recursive(&many, &target), csv(false), &path)
                .await
                .unwrap(),
            160_000
        );

        for sql in [
            "DROP TABLE IF EXISTS exportar",
            "CREATE TABLE exportar (id INTEGER PRIMARY KEY)",
            "INSERT INTO exportar VALUES (1), (2), (3)",
        ] {
            run(&mut s, sql).await.unwrap();
        }
        let schema = schema(&target);
        let q = PageRequest {
            table: TableRef {
                schema: schema.into(),
                name: "exportar".into(),
            },
            filters: vec![Filter {
                column: "id".into(),
                op: Op::Greater,
                value: "1".into(),
            }],
            sort: vec![Sort {
                column: "id".into(),
                desc: true,
            }],
            limit: 1,
            offset: 0,
        };
        assert_eq!(s.export_table(&q, Format::Json, &path).await.unwrap(), 2);
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, "[\n{\"id\":3},\n{\"id\":2}\n]\n");
        run(&mut s, "DROP TABLE exportar").await.unwrap();
    }
}

#[tokio::test]
async fn library() {
    use balam_core::profiles::Environment;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config/library.db");
    let mut l = Library::open(&path).await.unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let entry = |sql: &'static str, environment| NewEntry {
        sql,
        kind: Kind::Postgres,
        profile_id: "p1",
        profile: "Selva",
        environment,
        ms: 12,
        outcome: Outcome::Ok,
    };
    assert!(
        l.record(entry("SELECT 1", Environment::Local))
            .await
            .unwrap()
    );
    assert!(
        l.record(entry("SELECT password FROM u", Environment::Production))
            .await
            .unwrap()
    );
    for secret in [
        "ALTER USER a PASSWORD 'secreto-inventado'",
        "CREATE USER a IDENTIFIED BY 'secreto-inventado'",
        "SELECT 1; alter role a with password 'secreto-inventado'",
    ] {
        assert!(
            !l.record(entry(secret, Environment::Local)).await.unwrap(),
            "{secret}"
        );
    }
    let bytes = std::fs::read(&path).unwrap();
    assert!(!bytes.windows(17).any(|w| w == b"secreto-inventado"));

    let local = l.history(Some(Environment::Local), "").await.unwrap();
    assert_eq!((local.len(), local[0].sql.as_str()), (1, "SELECT 1"));
    assert_eq!(l.history(None, "PASS").await.unwrap().len(), 1);
    l.forget(None, Some(Environment::Local)).await.unwrap();
    assert_eq!(l.history(None, "").await.unwrap().len(), 1);

    assert_eq!(l.days().await.unwrap(), 90);
    l.set_days(7).await.unwrap();
    let mut l = Library::open(&path).await.unwrap();
    assert_eq!(l.days().await.unwrap(), 7);

    let mut f = Favorite {
        id: 0,
        name: "Uno".into(),
        folder: String::new(),
        sql: "SELECT 1".into(),
        profile_id: None,
    };
    l.save_favorite(&f).await.unwrap();
    f.profile_id = Some("p2".into());
    l.save_favorite(&f).await.unwrap();
    let seen = l.favorites("p1").await.unwrap();
    assert_eq!(seen.len(), 1);
    l.save_favorite(&Favorite {
        name: "Dos".into(),
        ..seen[0].clone()
    })
    .await
    .unwrap();
    assert_eq!(l.favorites("p2").await.unwrap().len(), 2);
    l.delete_favorite(seen[0].id).await.unwrap();
    l.forget_profile("p2").await.unwrap();
    l.forget_profile("p1").await.unwrap();
    assert!(l.favorites("p2").await.unwrap().is_empty());
    assert!(l.history(None, "").await.unwrap().is_empty());
}

/// Lo propio de SQL Server: lotes, triggers, nombres raros y tipos sin equivalente.
#[tokio::test(flavor = "multi_thread")]
async fn sql_server() {
    let Some(target) = servers()
        .into_iter()
        .find(|t| matches!(t, Target::Mssql(_)))
    else {
        return;
    };
    let mut s = Session::connect(&target, "balam", OPEN).await.unwrap();
    let r = run(
        &mut s,
        "CREATE TABLE #t (a int)\nGO\nINSERT #t VALUES (1)\nGO 3\nSELECT COUNT(*) FROM #t\nGO",
    )
    .await
    .unwrap();
    assert_eq!(r.rows[0][0].as_deref(), Some("3"));
    assert!(
        run(
            &mut s,
            "SELECT 1\nGO\nSELECT * FROM no_existe\nGO\nCREATE TABLE no_creada (a int)"
        )
        .await
        .is_err()
    );
    assert!(run(&mut s, "SELECT * FROM no_creada").await.is_err());

    run(&mut s, "DROP TABLE IF EXISTS [ra]]ro @P1]")
        .await
        .unwrap();
    run(
        &mut s,
        "CREATE TABLE [ra]]ro @P1] (id int IDENTITY PRIMARY KEY, dinero money, dec decimal(38,10), f float, r real, \
         d datetime, d2 datetime2(7), sd smalldatetime, o datetimeoffset(3), h time(2), g uniqueidentifier, b bit, \
         x xml, v sql_variant, geo geography, hid hierarchyid, txt text, n nvarchar(20), c char(5), ver rowversion, doble AS (id * 2))",
    )
    .await
    .unwrap();
    run(
        &mut s,
        "CREATE TRIGGER avisa ON [ra]]ro @P1] AFTER INSERT, UPDATE AS UPDATE t SET b = 1 FROM [ra]]ro @P1] t JOIN (VALUES (1), (2), (3)) z(q) ON 1 = 1",
    )
    .await
    .unwrap();
    run(
        &mut s,
        "INSERT INTO [ra]]ro @P1] (dinero, dec, f, r, d, d2, sd, o, h, g, b, x, v, geo, hid, txt, n, c) VALUES \
         (922337203685477.5807, -1234567890123456789012345678.0123456789, 0.1, 0.1, '2024-02-29T23:59:59.997', '0001-01-01T00:00:00.1234567', \
         '2024-02-29T10:30:00', '2024-01-01T01:30:00.125+05:30', '10:11:12.13', '6F9619FF-8B86-D011-B42D-00C04FC964FF', 1, '<a/>', 5, \
         geography::Point(1, 2, 4326), '/1/', 'ñ', N'日本 ', 'ab'), \
         (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL)",
    )
    .await
    .unwrap();
    // La consulta libre y la cuadrícula muestran lo mismo.
    let cols = "id, dinero, dec, f, d, d2, sd, o, h, g, b, x, v, n";
    let r = run(
        &mut s,
        &format!("SELECT {cols} FROM [ra]]ro @P1] WHERE id = 1"),
    )
    .await
    .unwrap();
    let seen: Vec<_> = r.rows[0].iter().map(|v| v.as_deref().unwrap()).collect();
    let expected = [
        "1",
        "≈922337203685477.6250",
        "-1234567890123456789012345678.0123456789",
        "0.1",
        "2024-02-29 23:59:59.997",
        "0001-01-01 00:00:00.1234567",
        "2024-02-29 10:30:00",
        "2024-01-01 01:30:00.125 +05:30",
        "10:11:12.13",
        "6F9619FF-8B86-D011-B42D-00C04FC964FF",
        "1",
        "<a/>",
        "5",
        "日本 ",
    ];
    assert_eq!(seen, expected);

    let t = TableRef {
        schema: "dbo".into(),
        name: "ra]ro @P1".into(),
    };
    let q = PageRequest {
        table: t.clone(),
        filters: vec![],
        sort: vec![Sort {
            column: "id".into(),
            desc: false,
        }],
        limit: 5,
        offset: 0,
    };
    let p = s.page(&q).await.unwrap();
    assert!(p.read_only_reason.is_none());
    assert_eq!((&p.rows[0][3], &p.rows[0][4]), (&text("0.1"), &text("0.1")));
    let old: std::collections::BTreeMap<_, _> = p
        .columns
        .iter()
        .map(|c| c.name.clone())
        .zip(p.rows[0].clone())
        .collect();
    // Cada valor editable vuelve a entrar igual que salió, aunque haya un trigger de por medio.
    let same: std::collections::BTreeMap<_, _> = p
        .columns
        .iter()
        .filter(|c| c.editable)
        .map(|c| (c.name.clone(), old[&c.name].clone()))
        .collect();
    let edit = [Edit::Update {
        old: old.clone(),
        new: same,
    }];
    let (done, sql) = apply(&mut s, &t, &edit).await.unwrap();
    assert!(matches!(done, Applied::Done), "{done:?}\n{sql}");
    assert!(
        sql.contains("[ra]]ro @P1]") && sql.contains("N'日本 '"),
        "{sql}"
    );
    let again = s.page(&q).await.unwrap();
    for (c, (a, b)) in p.columns.iter().zip(p.rows[0].iter().zip(&again.rows[0])) {
        assert!(a == b || c.name == "ver", "{}: {a:?} {b:?}", c.name);
    }
    // `rowversion` cambió: la fila vieja ya no sirve.
    let (stale, _) = apply(&mut s, &t, &[Edit::Delete { old }]).await.unwrap();
    assert!(matches!(
        stale,
        Applied::Conflict {
            index: 0,
            current: Some(_)
        }
    ));

    // Un comodín de LIKE no se interpreta.
    let wild = PageRequest {
        filters: vec![Filter {
            column: "n".into(),
            op: Op::Contains,
            value: "[a-z]".into(),
        }],
        ..q
    };
    assert!(s.page(&wild).await.unwrap().rows.is_empty());
    run(&mut s, "DROP TABLE [ra]]ro @P1]").await.unwrap();

    let r = run(&mut s, "SELECT CAST(-1234567.8901 AS money)")
        .await
        .unwrap();
    assert_eq!(r.rows[0][0].as_deref(), Some("-1234567.8901"));

    // Cancelar reconecta y avisa; las respuestas siguientes son las suyas, no las anteriores.
    run(&mut s, "DROP TABLE IF EXISTS tomada").await.unwrap();
    run(&mut s, "CREATE TABLE tomada (a int)").await.unwrap();
    run(&mut s, "BEGIN TRANSACTION").await.unwrap();
    run(&mut s, "INSERT INTO tomada VALUES (1)").await.unwrap();
    let canceller = s.canceller();
    let big = "SELECT a.name, b.name FROM sys.all_columns a, sys.all_columns b";
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(700)).await;
        canceller.cancel().await.unwrap()
    });
    let result = s.execute(big, None).await;
    assert!(matches!(result, Err(Error::CancelledWithReset)));
    assert_eq!(s.transaction().state, TxState::None);
    // El servidor ya revirtió: la tabla está vacía y sin bloqueos.
    let r = run(&mut s, "SET LOCK_TIMEOUT 3000; SELECT COUNT(*) FROM tomada")
        .await
        .unwrap();
    assert_eq!(r.rows[0][0].as_deref(), Some("0"));
    run(&mut s, "DROP TABLE tomada").await.unwrap();
    for n in ["1", "2", "3"] {
        let r = run(&mut s, &format!("SELECT {n}")).await.unwrap();
        assert_eq!(r.rows[0][0].as_deref(), Some(n));
    }
}
