//! Comparar y migrar: tras aplicar el script completo no queda ninguna diferencia.
//! Con `BALAM_TEST_TOOLS`, el usuario `balam` puede crear bases en los servidores.

use balam_core::{
    Confirmation, Engine, Guard, Server, Session, Target, Tls,
    compare::{Comparison, script},
    data::{Chosen, ColumnRef, Privacy, RowKind, TableData},
    ddl::SchemaApplied,
    grid::TableRef,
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

/// Las pruebas usan las mismas bases: va una a la vez.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type Make = fn(Server) -> Target;

async fn pairs(dir: &std::path::Path) -> Vec<(Session, Session)> {
    let mut targets = Vec::new();
    let file = |name: &str| {
        let path = dir.join(name);
        std::fs::File::create(&path).unwrap();
        Target::Sqlite {
            path: path.to_str().unwrap().into(),
        }
    };
    targets.push((file("cm_a.db"), file("cm_b.db")));
    let kinds: [(&str, Make); 3] = [
        ("BALAM_TEST_PG_PORT", Target::Postgres),
        ("BALAM_TEST_MYSQL_PORT", Target::Mysql),
        ("BALAM_TEST_MSSQL_PORT", Target::Mssql),
    ];
    for (var, make) in kinds {
        let port = std::env::var(var).unwrap_or_default();
        if port.is_empty() || std::env::var("BALAM_TEST_TOOLS").is_err() {
            continue;
        }
        let at = |database: &str| {
            make(Server {
                host: "127.0.0.1".into(),
                port: port.parse().unwrap(),
                user: "balam".into(),
                database: database.into(),
                tls: Tls::default(),
                timeout_secs: 10,
                ssh: None,
            })
        };
        let mut admin = Session::connect(&at("balam"), "balam", OPEN).await.unwrap();
        for db in ["cm_a", "cm_b"] {
            run(&mut admin, &format!("DROP DATABASE IF EXISTS {db}")).await;
            run(&mut admin, &format!("CREATE DATABASE {db}")).await;
        }
        targets.push((at("cm_a"), at("cm_b")));
    }
    let mut out = vec![];
    for (a, b) in targets {
        out.push((
            Session::connect(&a, "balam", OPEN).await.unwrap(),
            Session::connect(&b, "balam", OPEN).await.unwrap(),
        ));
    }
    out
}

fn confirm(done: SchemaApplied) -> Confirmation {
    let SchemaApplied::Question(question) = done else {
        panic!("debe preguntar siempre: {done:?}");
    };
    let question = serde_json::to_value(question).unwrap();
    serde_json::from_value(serde_json::json!({ "token": question["token"], "typed": "" })).unwrap()
}

/// Todo lo que Balam sabe escribir, sin los posibles renombrados.
fn everything(c: &Comparison) -> Vec<usize> {
    let all = c.differences.iter();
    all.filter(|d| d.problem.is_none() && d.replaces.is_empty())
        .map(|d| d.id)
        .collect()
}

async fn migrate(b: &mut Session, c: &Comparison, chosen: &[usize]) {
    let question = confirm(b.migrate(c, chosen, None).await.unwrap());
    let done = b.migrate(c, chosen, Some(&question)).await.unwrap();
    if !matches!(done, SchemaApplied::Done) {
        let (_, plan) = b.migration(c, chosen).await.unwrap();
        panic!("{done:?}\n{}", plan.sql());
    }
}

/// El archivo, con el cliente oficial. `false` si aquí no hay uno.
async fn outside(b: &mut Session, file: &str) -> bool {
    let (tool, args) = match b.target().engine() {
        Engine::Postgres => (
            "psql",
            vec!["-qX", "-v", "ON_ERROR_STOP=1", "-Ubalam", "cm_b"],
        ),
        Engine::Mysql => ("mysql", vec!["-ubalam", "cm_b"]),
        Engine::Sqlite => {
            run(b, file).await;
            return true;
        }
        Engine::Mssql => return false,
    };
    let port = b.target().server().unwrap().port.to_string();
    let tool = std::path::Path::new(&std::env::var("BALAM_TEST_TOOLS").unwrap()).join(tool);
    let mut child = std::process::Command::new(tool)
        .args(["-h", "127.0.0.1"])
        .arg(if args[0] == "-qX" { "-p" } else { "-P" })
        .arg(port)
        .args(args)
        .env("PGPASSWORD", "balam")
        .env("MYSQL_PWD", "balam")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    let mut input = child.stdin.take().unwrap();
    input.write_all(file.as_bytes()).unwrap();
    drop(input);
    assert!(child.wait().unwrap().success(), "{file}");
    true
}

fn source(e: Engine) -> Vec<&'static str> {
    match e {
        Engine::Postgres => vec![
            "CREATE SCHEMA ventas",
            "CREATE TYPE ventas.estado AS ENUM ('nuevo', 'it''s')",
            "CREATE TABLE clientes (id SERIAL PRIMARY KEY, nombre VARCHAR(80) NOT NULL, saldo NUMERIC(10,2) DEFAULT 0, alta TIMESTAMPTZ, doble NUMERIC GENERATED ALWAYS AS (saldo * 2) STORED, CONSTRAINT saldo_ok CHECK (saldo >= 0))",
            "CREATE TABLE ventas.pedidos (id INT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, cliente INT REFERENCES clientes (id) ON DELETE CASCADE, estado ventas.estado, notas JSONB DEFAULT '{}')",
            "CREATE INDEX por_cliente ON ventas.pedidos (cliente DESC) WHERE cliente > 5",
            "CREATE UNIQUE INDEX por_nombre ON clientes (lower(nombre))",
            "CREATE FUNCTION suma(a INT, b INT) RETURNS INT LANGUAGE sql AS 'SELECT a + b; -- con ; dentro'",
            "CREATE VIEW z_base AS SELECT id, nombre, saldo FROM clientes",
            "CREATE VIEW a_encima AS SELECT id, suma(id, 1) AS otro FROM z_base",
            "CREATE MATERIALIZED VIEW resumen AS SELECT count(*) AS n FROM a_encima",
            "CREATE FUNCTION marca() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END'",
            "CREATE TRIGGER al_guardar BEFORE INSERT ON clientes FOR EACH ROW EXECUTE FUNCTION marca()",
        ],
        Engine::Mysql => vec![
            "CREATE TABLE clientes (id INT AUTO_INCREMENT PRIMARY KEY, nombre VARCHAR(80) NOT NULL, saldo DECIMAL(10,2) DEFAULT 0, alta TIMESTAMP NULL, CONSTRAINT saldo_ok CHECK (saldo >= 0))",
            "CREATE TABLE pedidos (id INT PRIMARY KEY, cliente INT, notas TEXT, CONSTRAINT de_cliente FOREIGN KEY (cliente) REFERENCES clientes (id) ON DELETE CASCADE)",
            "CREATE UNIQUE INDEX por_nombre ON clientes (nombre(10))",
            "CREATE FUNCTION suma(a INT, b INT) RETURNS INT DETERMINISTIC BEGIN DECLARE r INT; SET r = a + b; RETURN r; END",
            "CREATE PROCEDURE limpia() BEGIN DELETE FROM pedidos; DELETE FROM clientes; END",
            "CREATE VIEW z_base AS SELECT id, nombre, saldo FROM clientes",
            "CREATE VIEW a_encima AS SELECT id, suma(id, 1) AS otro FROM z_base",
            "CREATE TRIGGER al_guardar BEFORE INSERT ON clientes FOR EACH ROW SET NEW.nombre = TRIM(NEW.nombre)",
        ],
        Engine::Mssql => vec![
            "CREATE SCHEMA ventas",
            "CREATE TABLE clientes (id INT IDENTITY PRIMARY KEY, nombre NVARCHAR(80) NOT NULL UNIQUE, saldo DECIMAL(10,2) DEFAULT 0, alta DATETIME2(3), doble AS (saldo * 2), CONSTRAINT saldo_ok CHECK (saldo >= 0))",
            "CREATE TABLE ventas.pedidos (id INT PRIMARY KEY, cliente INT REFERENCES clientes (id) ON DELETE CASCADE, notas NVARCHAR(MAX))",
            "CREATE INDEX por_cliente ON ventas.pedidos (cliente DESC) INCLUDE (id) WHERE cliente > 5",
            "-- suma\nCREATE FUNCTION dbo.suma(@a INT, @b INT) RETURNS INT AS BEGIN RETURN @a + @b; END",
            "create procedure dbo.limpia AS DELETE FROM ventas.pedidos; DELETE FROM clientes;",
            "CREATE VIEW z_base AS SELECT id, nombre, saldo FROM clientes",
            "/* CREATE */ CREATE VIEW a_encima AS SELECT id, dbo.suma(id, 1) AS otro FROM z_base",
            "CREATE TRIGGER al_guardar ON clientes AFTER INSERT AS BEGIN SET NOCOUNT ON; END",
        ],
        Engine::Sqlite => vec![
            "CREATE TABLE clientes (id INTEGER PRIMARY KEY AUTOINCREMENT, nombre TEXT NOT NULL, saldo REAL DEFAULT 0, alta TEXT)",
            "CREATE TABLE pedidos (id INTEGER PRIMARY KEY, cliente INT REFERENCES clientes (id) ON DELETE CASCADE, notas TEXT CHECK (notas <> ''))",
            "CREATE INDEX por_cliente ON pedidos (cliente DESC) WHERE cliente > 5",
            "CREATE VIEW z_base AS SELECT id, nombre, saldo FROM clientes",
            "CREATE VIEW a_encima AS SELECT id, id + 1 AS otro FROM z_base",
            "CREATE TRIGGER al_guardar AFTER INSERT ON clientes BEGIN DELETE FROM pedidos WHERE id < 0; END",
        ],
    }
}

/// Otra versión: columnas, reglas, índices y vistas distintas, y cosas que sobran.
fn target(e: Engine) -> Vec<&'static str> {
    let mut out = vec![
        "CREATE TABLE sobra_padre (id INT PRIMARY KEY)",
        "CREATE TABLE a_sobra_hija (id INT PRIMARY KEY, padre INT, FOREIGN KEY (padre) REFERENCES sobra_padre (id))",
    ];
    out.extend(match e {
        Engine::Postgres => vec![
            "CREATE TABLE clientes (id SERIAL PRIMARY KEY, nombre VARCHAR(20), vieja INT, saldo NUMERIC(8,2) DEFAULT 1, CONSTRAINT saldo_ok CHECK (saldo > 100))",
            "CREATE INDEX por_nombre ON clientes (nombre)",
            "CREATE VIEW z_base AS SELECT id FROM sobra_padre",
            "CREATE VIEW sobra AS SELECT * FROM z_base",
            "CREATE FUNCTION suma(a INT, b INT) RETURNS INT LANGUAGE sql AS 'SELECT a - b'",
            "CREATE FUNCTION sobra(a TEXT) RETURNS INT LANGUAGE sql AS 'SELECT 1'",
        ],
        Engine::Mysql => vec![
            "CREATE TABLE clientes (id INT AUTO_INCREMENT PRIMARY KEY, nombre VARCHAR(20), vieja INT, saldo DECIMAL(8,2) DEFAULT 1, CONSTRAINT saldo_ok CHECK (saldo > 100))",
            "CREATE INDEX por_nombre ON clientes (nombre)",
            "CREATE VIEW z_base AS SELECT id FROM sobra_padre",
            "CREATE VIEW sobra AS SELECT * FROM z_base",
            "CREATE FUNCTION suma(a INT, b INT) RETURNS INT DETERMINISTIC RETURN a - b",
            "CREATE PROCEDURE sobra() SELECT 1",
        ],
        Engine::Mssql => vec![
            "CREATE TABLE clientes (id INT IDENTITY PRIMARY KEY, nombre NVARCHAR(20) NOT NULL UNIQUE, vieja INT, saldo DECIMAL(8,2) DEFAULT 1, CONSTRAINT saldo_ok CHECK (saldo > 100))",
            "CREATE VIEW z_base AS SELECT id FROM sobra_padre",
            "CREATE VIEW sobra AS SELECT * FROM z_base",
            "CREATE FUNCTION dbo.suma(@a INT, @b INT) RETURNS INT AS BEGIN RETURN @a - @b; END",
            "CREATE PROCEDURE sobra_p AS SELECT 1",
        ],
        Engine::Sqlite => vec![
            "CREATE TABLE clientes (id INTEGER PRIMARY KEY AUTOINCREMENT, nombre TEXT, vieja INT, saldo INT DEFAULT 1)",
            "CREATE INDEX por_nombre ON clientes (nombre)",
            "CREATE VIEW z_base AS SELECT id FROM sobra_padre",
            "CREATE VIEW sobra AS SELECT * FROM z_base",
        ],
    });
    out
}

#[tokio::test]
async fn full_script_leaves_no_difference() {
    let _turn = TURN.lock().await;
    let dir = tempfile::tempdir().unwrap();
    for (mut a, mut b) in pairs(dir.path()).await {
        let e = a.target().engine();
        for sql in source(e) {
            run(&mut a, sql).await;
        }
        // Desde vacío.
        let c = b.compare(&a).await.unwrap();
        assert!(
            c.differences
                .iter()
                .all(|d| !d.destructive && d.problem.is_none()),
            "{e:?}"
        );
        let (_, plan) = b.migration(&c, &everything(&c)).await.unwrap();
        let file = script(&plan, e, "origen\n", "destino");
        if !outside(&mut b, &file).await {
            migrate(&mut b, &c, &everything(&c)).await;
        }
        let c = b.compare(&a).await.unwrap();
        assert!(c.differences.is_empty(), "{e:?}: {:#?}", c.differences);

        // Hacia una versión distinta: lo que aquí es origen ahora se vuelve destino.
        let mut old = b;
        let reset = match e {
            Engine::Postgres => vec![
                "DROP SCHEMA ventas CASCADE",
                "DROP SCHEMA public CASCADE",
                "CREATE SCHEMA public",
            ],
            Engine::Mysql => vec!["DROP DATABASE cm_b", "CREATE DATABASE cm_b", "USE cm_b"],
            Engine::Mssql => vec![
                "DROP VIEW a_encima",
                "DROP VIEW z_base",
                "DROP FUNCTION suma",
                "DROP PROCEDURE limpia",
                "DROP TABLE ventas.pedidos",
                "DROP TABLE clientes",
                "DROP SCHEMA ventas",
            ],
            Engine::Sqlite => vec![
                "DROP VIEW a_encima",
                "DROP VIEW z_base",
                "DROP TABLE pedidos",
                "DROP TABLE clientes",
            ],
        };
        for sql in reset.into_iter().chain(target(e)) {
            run(&mut old, sql).await;
        }
        let c = old.compare(&a).await.unwrap();
        let drops = |d: &&balam_core::compare::Difference| d.text.starts_with("Eliminar la tabla");
        assert_eq!(c.differences.iter().filter(drops).count(), 2);
        assert!(c.differences.iter().filter(drops).all(|d| d.destructive));
        migrate(&mut old, &c, &everything(&c)).await;
        let c = old.compare(&a).await.unwrap();
        assert!(c.differences.is_empty(), "{e:?}: {:#?}", c.differences);
    }
}

#[tokio::test]
async fn asks_about_renames_and_notices_changes() {
    let _turn = TURN.lock().await;
    let dir = tempfile::tempdir().unwrap();
    for (mut a, mut b) in pairs(dir.path()).await.into_iter().take(1) {
        run(&mut a, "CREATE TABLE t (id INT PRIMARY KEY, correo TEXT)").await;
        run(&mut b, "CREATE TABLE t (id INT PRIMARY KEY, email TEXT)").await;
        run(&mut b, "INSERT INTO t VALUES (1, 'a')").await;
        let c = b.compare(&a).await.unwrap();
        let rename = c
            .differences
            .iter()
            .find(|d| !d.replaces.is_empty())
            .unwrap();
        assert_eq!(rename.replaces.len(), 2);
        let both = [rename.id, rename.replaces[0]];
        assert!(b.migration(&c, &both).await.is_err());

        run(&mut b, "CREATE TABLE nueva (id INT)").await;
        let error = b.migrate(&c, &[rename.id], None).await.unwrap_err();
        assert!(error.to_string().contains("cambió"), "{error}");
        run(&mut b, "DROP TABLE nueva").await;

        migrate(&mut b, &c, &[rename.id]).await;
        assert_eq!(
            run(&mut b, "SELECT correo FROM t").await[0][0].as_deref(),
            Some("a")
        );
        assert!(b.compare(&a).await.unwrap().differences.is_empty());
    }
}

fn tables(e: Engine, names: &[&str]) -> Vec<TableRef> {
    let schema = match e {
        Engine::Postgres => "public",
        Engine::Mysql => "cm_a",
        Engine::Mssql => "dbo",
        Engine::Sqlite => "main",
    };
    let one = |n: &&str| TableRef {
        schema: schema.into(),
        name: (*n).into(),
    };
    names.iter().map(one).collect()
}

fn all_rows(data: &[TableData]) -> Vec<Chosen> {
    let one = |(table, d): (usize, &TableData)| Chosen {
        table,
        rows: (0..d.rows.len()).collect(),
    };
    data.iter().enumerate().map(one).collect()
}

#[tokio::test]
async fn data_by_key() {
    let _turn = TURN.lock().await;
    let dir = tempfile::tempdir().unwrap();
    for (mut a, mut b) in pairs(dir.path()).await {
        let e = a.target().engine();
        let (id, text, blob, hex, when) = match e {
            Engine::Postgres => (
                "INT GENERATED ALWAYS AS IDENTITY PRIMARY KEY",
                "TEXT",
                "BYTEA",
                "'\\x00ff'",
                "TIMESTAMPTZ",
            ),
            Engine::Mysql => (
                "INT AUTO_INCREMENT PRIMARY KEY",
                "TEXT",
                "BLOB",
                "0x00ff",
                "TIMESTAMP NULL",
            ),
            Engine::Mssql => (
                "INT IDENTITY PRIMARY KEY",
                "NVARCHAR(MAX)",
                "VARBINARY(MAX)",
                "0x00ff",
                "DATETIME2",
            ),
            Engine::Sqlite => ("INTEGER PRIMARY KEY", "TEXT", "BLOB", "X'00ff'", "TEXT"),
        };
        let mut names = tables(e, &["hija", "personas", "par", "sin_llave"]);
        for s in [&mut a, &mut b] {
            run(s, &format!("CREATE TABLE personas (id {id}, jefe INT, nombre {text}, peso FLOAT, foto {blob}, alta {when}, FOREIGN KEY (jefe) REFERENCES personas (id))")).await;
            run(s, "CREATE TABLE hija (id INT PRIMARY KEY, persona INT NOT NULL, FOREIGN KEY (persona) REFERENCES personas (id))").await;
            run(s, "CREATE TABLE par (x VARCHAR(10) NOT NULL, y INT NOT NULL, v INT, PRIMARY KEY (x, y))").await;
            run(s, "CREATE TABLE sin_llave (x INT)").await;
            let on = e == Engine::Mssql;
            let over = if e == Engine::Postgres {
                "OVERRIDING SYSTEM VALUE"
            } else {
                ""
            };
            for from in (1..5000).step_by(1000) {
                let rows: Vec<_> = (from..from + 1000)
                    .map(|i| format!("({i}, NULL, 'n{i}', {i}.5)"))
                    .collect();
                let insert = format!(
                    "INSERT INTO personas (id, jefe, nombre, peso) {over} VALUES {}",
                    rows.join(", ")
                );
                let insert = if on {
                    format!(
                        "SET IDENTITY_INSERT personas ON; {insert}; SET IDENTITY_INSERT personas OFF"
                    )
                } else {
                    insert
                };
                run(s, &insert).await;
            }
            run(s, "INSERT INTO hija VALUES (1, 10)").await;
        }
        let data = b
            .compare_data(&mut a, &names, &Privacy::default())
            .await
            .unwrap();
        assert!(data.iter().all(|d| d.rows.is_empty()), "{e:?}");
        assert_eq!(data[1].counts, (5000, 5000));
        assert!(data[3].skipped.is_some());

        // Nuevas (una apunta a otra nueva), distintas y sobrantes.
        let n = if e == Engine::Mssql { "N" } else { "" };
        let back = if e == Engine::Mysql { "\\\\" } else { "\\" };
        let insert = |id: i32, jefe: &str, nombre: &str| {
            format!(
                "INSERT INTO personas (id, jefe, nombre, peso, foto, alta) {} VALUES ({id}, {jefe}, {nombre}, 0.1, {hex}, '2026-01-02 03:04:05')",
                if e == Engine::Postgres {
                    "OVERRIDING SYSTEM VALUE"
                } else {
                    ""
                }
            )
        };
        let wrap = |sql: String| {
            if e == Engine::Mssql {
                format!("SET IDENTITY_INSERT personas ON; {sql}; SET IDENTITY_INSERT personas OFF")
            } else {
                sql
            }
        };
        run(
            &mut a,
            &wrap(insert(
                6002,
                "NULL",
                &format!("{n}'Ñandú \'\'é; {back}n -- $1 ?'"),
            )),
        )
        .await;
        run(&mut a, &wrap(insert(6001, "6002", "''"))).await;
        run(&mut a, "INSERT INTO hija VALUES (2, 6001)").await;
        run(
            &mut a,
            "UPDATE personas SET nombre = NULL, jefe = 3 WHERE id = 7",
        )
        .await;
        run(&mut a, "UPDATE personas SET nombre = 'N8' WHERE id = 8").await;
        run(&mut a, "INSERT INTO par VALUES ('a', 1, NULL)").await;
        run(&mut b, "INSERT INTO par VALUES ('a', 2, 5)").await;
        run(&mut b, &wrap(insert(7001, "NULL", "'x'"))).await;
        run(&mut b, &wrap(insert(7002, "7001", "'x'"))).await;
        run(&mut b, "INSERT INTO hija VALUES (3, 7002)").await;

        let data = b
            .compare_data(&mut a, &names, &Privacy::default())
            .await
            .unwrap();
        let kinds: Vec<_> = data[1]
            .rows
            .iter()
            .map(|r| (r.key[0].clone().unwrap(), r.kind))
            .collect();
        let expected = [
            ("7", RowKind::Different),
            ("8", RowKind::Different),
            ("6001", RowKind::New),
            ("6002", RowKind::New),
            ("7001", RowKind::Missing),
            ("7002", RowKind::Missing),
        ];
        assert_eq!(kinds, expected.map(|(k, v)| (k.to_owned(), v)), "{e:?}");
        assert_eq!((data[0].rows.len(), data[2].rows.len()), (2, 2));
        let pair = b.row_pair(&mut a, &data[1], 1).await.unwrap();
        let odd: Vec<_> = pair
            .iter()
            .filter(|c| !c.same)
            .map(|c| c.column.as_str())
            .collect();
        assert_eq!(odd, ["nombre"]);

        // Con producción como origen, lo personal no sale sin elegirlo.
        let mut privacy = Privacy {
            protect: true,
            allowed: vec![],
        };
        let safe = b.compare_data(&mut a, &names, &privacy).await.unwrap();
        assert!(safe[1].personal.contains(&"nombre".to_owned()), "{e:?}");
        let (_, plan) = b
            .data_migration(&mut a, &safe, &all_rows(&safe))
            .await
            .unwrap();
        assert!(!plan.sql().contains("nombre"), "{e:?}");
        privacy.allowed = vec![ColumnRef {
            table: safe[1].table.clone(),
            column: "nombre".into(),
        }];
        let open = b.compare_data(&mut a, &names, &privacy).await.unwrap();
        assert!(!open[1].personal.contains(&"nombre".to_owned()), "{e:?}");

        // El destino cambió después de comparar.
        run(&mut b, "UPDATE personas SET peso = 1 WHERE id = 8").await;
        let chosen = all_rows(&data);
        let error = b
            .migrate_data(&mut a, &data, &chosen, None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("cambiaron"), "{error}");
        run(&mut b, "UPDATE personas SET peso = 8.5 WHERE id = 8").await;

        let question = confirm(b.migrate_data(&mut a, &data, &chosen, None).await.unwrap());
        let done = b
            .migrate_data(&mut a, &data, &chosen, Some(&question))
            .await
            .unwrap();
        if !matches!(done, SchemaApplied::Done) {
            let (_, plan) = b.data_migration(&mut a, &data, &chosen).await.unwrap();
            panic!("{e:?} {done:?}\n{}", plan.sql());
        }
        let data = b
            .compare_data(&mut a, &names, &Privacy::default())
            .await
            .unwrap();
        assert!(data.iter().all(|d| d.rows.is_empty()), "{e:?} {data:#?}");
        // El contador sigue después de la fila más alta.
        run(&mut b, "INSERT INTO personas (nombre) VALUES ('sigue')").await;

        // Un fallo a la mitad no deja nada.
        run(&mut a, "INSERT INTO par VALUES ('b', 1, 1)").await;
        run(&mut a, "INSERT INTO par VALUES ('c', 1, 1)").await;
        names.truncate(3);
        let data = b
            .compare_data(&mut a, &names, &Privacy::default())
            .await
            .unwrap();
        let chosen = all_rows(&data);
        run(&mut b, "CREATE UNIQUE INDEX solo_uno ON par (v)").await;
        let question = confirm(b.migrate_data(&mut a, &data, &chosen, None).await.unwrap());
        let done = b
            .migrate_data(&mut a, &data, &chosen, Some(&question))
            .await
            .unwrap();
        assert!(matches!(done, SchemaApplied::Failed { .. }), "{done:?}");
        let left = run(&mut b, "SELECT COUNT(*) FROM par WHERE x <> 'a'").await;
        assert_eq!(left[0][0].as_deref(), Some("0"), "{e:?}");

        // La lista se corta, y lo dice.
        run(&mut b, "DELETE FROM hija").await;
        run(&mut b, "UPDATE personas SET jefe = NULL").await;
        run(&mut b, "DELETE FROM personas").await;
        let data = b
            .compare_data(&mut a, &names[1..2], &Privacy::default())
            .await
            .unwrap();
        assert!(data[0].more && data[0].rows.len() == 1000, "{e:?}");
        let (_, plan) = b
            .data_migration(&mut a, &data, &all_rows(&data))
            .await
            .unwrap();
        let file = script(&plan, e, "a", "b");
        if outside(&mut b, &file).await {
            let count = run(&mut b, "SELECT COUNT(*) FROM personas").await;
            assert_eq!(count[0][0].as_deref(), Some("1000"), "{e:?}");
        }
    }
}
