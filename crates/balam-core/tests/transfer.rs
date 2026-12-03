//! Exportar e importar conserva los datos, y un error nunca deja algo a medias.

use std::path::Path;

use balam_core::{
    Engine, Guard, QueryResult, Server, Session, Target, Tls,
    export::{Content, Format, SHEET_ROWS, export_visible},
    grid::TableRef,
    import::{self, Imported, Mapping, Report, Request, Source},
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

type Make = fn(Server) -> Target;

async fn sessions(dir: &Path) -> Vec<Session> {
    let mut targets = vec![Target::Sqlite {
        path: dir.join("t.db").to_str().unwrap().into(),
    }];
    let kinds: [(&str, Make); 3] = [
        ("BALAM_TEST_PG_PORT", Target::Postgres),
        ("BALAM_TEST_MYSQL_PORT", Target::Mysql),
        ("BALAM_TEST_MSSQL_PORT", Target::Mssql),
    ];
    for (var, make) in kinds {
        let port = std::env::var(var).unwrap_or_default();
        if port.is_empty() {
            continue;
        }
        targets.push(make(Server {
            host: "127.0.0.1".into(),
            port: port.parse().unwrap(),
            user: "balam".into(),
            database: "balam".into(),
            tls: Tls::default(),
            timeout_secs: 10,
            ssh: None,
        }));
    }
    std::fs::File::create(dir.join("t.db")).unwrap();
    let mut out = vec![];
    for t in targets {
        out.push(Session::connect(&t, "balam", OPEN).await.unwrap());
    }
    out
}

fn table(e: Engine, name: &str) -> TableRef {
    TableRef {
        schema: match e {
            Engine::Postgres => "public",
            Engine::Mysql => "balam",
            Engine::Mssql => "dbo",
            Engine::Sqlite => "main",
        }
        .into(),
        name: name.into(),
    }
}

async fn import(s: &mut Session, q: &Request) -> balam_core::Result<Report> {
    let Imported::Question(question) = s.import(q, None).await? else {
        panic!("debe preguntar siempre");
    };
    let question = serde_json::to_value(question).unwrap();
    let confirmation = serde_json::from_value(serde_json::json!({
        "token": question["token"], "typed": "t.db"
    }))
    .unwrap();
    match s.import(q, Some(&confirmation)).await? {
        Imported::Done(r) => Ok(r),
        Imported::Question(q) => panic!("{q:?}"),
    }
}

fn request(path: &Path, source: Source, table: TableRef, columns: &[&str]) -> Request {
    Request {
        path: path.into(),
        source,
        table,
        mapping: columns
            .iter()
            .map(|c| Mapping {
                from: (*c).into(),
                to: (*c).into(),
            })
            .collect(),
        skip_rejected: false,
    }
}

const CSV: Format = Format::Csv {
    separator: ',',
    neutralize: false,
};
const COMMA: Source = Source::Csv { separator: ',' };

#[tokio::test]
async fn every_format_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    for (n, mut s) in sessions(dir.path()).await.into_iter().enumerate() {
        let e = s.target().engine();
        for t in ["tr_hija", "tr_vacia", "tr_datos"] {
            run(&mut s, &format!("DROP TABLE IF EXISTS {t}")).await;
        }
        let (id, text, blob, stamp, hex) = match e {
            Engine::Postgres => (
                "INT GENERATED ALWAYS AS IDENTITY PRIMARY KEY",
                "TEXT",
                "BYTEA",
                "TIMESTAMP",
                "'\\x00ff'",
            ),
            Engine::Mysql => (
                "INT AUTO_INCREMENT PRIMARY KEY",
                "VARCHAR(200) CHARACTER SET utf8mb4",
                "BLOB",
                "DATETIME",
                "0x00ff",
            ),
            Engine::Mssql => (
                "INT IDENTITY PRIMARY KEY",
                "NVARCHAR(200)",
                "VARBINARY(50)",
                "DATETIME",
                "0x00ff",
            ),
            Engine::Sqlite => ("INTEGER PRIMARY KEY", "TEXT", "BLOB", "TEXT", "X'00ff'"),
        };
        let long = if e == Engine::Sqlite {
            "TEXT"
        } else {
            "DECIMAL(30,4)"
        };
        run(&mut s, &format!("CREATE TABLE tr_datos (id {id}, clave {text} NOT NULL, cp {text}, largo {long}, peso FLOAT, visto {stamp}, foto {blob})")).await;
        run(&mut s, "CREATE INDEX tr_i ON tr_datos (peso)").await;
        run(&mut s, "CREATE TABLE tr_hija (id INT PRIMARY KEY, dato INT, CONSTRAINT tr_fk FOREIGN KEY (dato) REFERENCES tr_datos (id))").await;
        let string = if e == Engine::Mssql { "N" } else { "" };
        let slash = if e == Engine::Mysql { "\\\\" } else { "\\" };
        run(&mut s, &format!(
            "INSERT INTO tr_datos (clave, cp, largo, peso, visto, foto) VALUES \
             ({string}'ñandú 🐆, \"x\"; ''y'' {slash} $1 ?\n=1+1', '01234', '12345678901234567890.1234', 0.5, '2024-02-03 04:05:06', {hex}), \
             ('', NULL, NULL, NULL, NULL, NULL)"
        )).await;
        run(&mut s, "INSERT INTO tr_hija VALUES (1, 2), (2, NULL)").await;
        let all = "SELECT * FROM tr_datos ORDER BY id";
        let before = run(&mut s, all).await;
        assert_eq!(before.len(), 2);

        // SQL: el script rehace las dos tablas, aunque la hija vaya primero.
        let script = dir.path().join(format!("{n}.sql"));
        let both = [table(e, "tr_hija"), table(e, "tr_datos")];
        let rows = s.export_script(&both, Content::All, &script).await.unwrap();
        assert_eq!(rows, 4);
        run(&mut s, "DROP TABLE tr_hija").await;
        run(&mut s, "DROP TABLE tr_datos").await;
        let sql = std::fs::read_to_string(&script).unwrap();
        run(&mut s, &sql).await;
        assert_eq!(run(&mut s, all).await, before, "{e:?}\n{sql}");
        let mut c = s.catalog().await.unwrap();
        let model = c.schema(None).await.unwrap();
        c.close().await.unwrap();
        let made = |name: &str| model.iter().find(|t| t.name == name).unwrap();
        assert_eq!(made("tr_hija").foreign_keys.len(), 1);
        assert!(made("tr_datos").indexes.iter().any(|i| i.name == "tr_i"));
        // La secuencia sigue donde iba.
        run(&mut s, "INSERT INTO tr_datos (clave) VALUES ('z')").await;
        assert_eq!(run(&mut s, all).await[2][0].as_deref(), Some("3"), "{e:?}");
        run(&mut s, "DELETE FROM tr_datos WHERE id = 3").await;

        // CSV, JSON y Excel: de ida y de vuelta, salvo la llave.
        let columns = ["clave", "cp", "largo", "peso", "visto", "foto"];
        let body = |rows: &[Vec<Option<String>>]| -> Vec<_> {
            rows.iter().map(|r| r[1..].to_vec()).collect()
        };
        for (format, source, ext) in [
            (CSV, COMMA, "csv"),
            (Format::Json, Source::Json, "json"),
            (Format::Xlsx, Source::Xlsx, "xlsx"),
        ] {
            let folder = dir.path().join(format!("{n}-{ext}"));
            std::fs::create_dir(&folder).unwrap();
            let path = if format == Format::Xlsx {
                folder.join("libro.xlsx")
            } else {
                folder.clone()
            };
            // La primera tabla es la primera hoja.
            let both = [table(e, "tr_datos"), table(e, "tr_hija")];
            assert_eq!(s.export_tables(&both, format, &path).await.unwrap(), 4);
            let file = if format == Format::Xlsx {
                path
            } else {
                // Una segunda vez no pisa lo que hay.
                assert!(s.export_tables(&both, format, &path).await.is_err());
                folder.join(format!("{}.tr_datos.{ext}", table(e, "x").schema))
            };
            let preview = import::preview(&file, &source).unwrap();
            assert_eq!(preview.columns.len(), 7, "{e:?} {ext}");
            assert_eq!(preview.rows.len(), 2);
            if ext == "xlsx" {
                // Ni ceros perdidos, ni cifras, ni fórmulas.
                assert_eq!(preview.rows[0][2].as_deref(), Some("01234"));
                assert_eq!(
                    preview.rows[0][3].as_deref(),
                    Some("12345678901234567890.1234")
                );
            }
            let mut q = request(&file, source, table(e, "tr_datos"), &columns);
            if ext == "xlsx" {
                // Excel no distingue el texto vacío de una celda vacía.
                q.skip_rejected = true;
            }
            let report = import(&mut s, &q).await.unwrap();
            let got = body(&run(&mut s, all).await);
            let want = body(&before);
            assert_eq!(got[2], want[0], "{e:?} {ext}");
            if ext == "xlsx" {
                assert_eq!((report.inserted, report.rejected), (1, 1), "{e:?}");
                assert_eq!(report.examples[0].row, 2);
            } else {
                assert_eq!((report.inserted, report.rejected), (2, 0), "{e:?} {ext}");
                assert_eq!(got[3], want[1], "{e:?} {ext}");
            }
            run(&mut s, "DELETE FROM tr_datos WHERE id > 2").await;
        }
        for t in ["tr_hija", "tr_datos"] {
            run(&mut s, &format!("DROP TABLE {t}")).await;
        }
    }
}

#[tokio::test]
async fn rejected_rows() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("malas.csv");
    // Repetida, sin llave y, donde hay tipos, un número que no lo es y uno que no cabe.
    std::fs::write(
        &file,
        "id,n\n1,10\n2,20\n2,30\n,40\n5,abc\n6,99999999999\n7,70\n",
    )
    .unwrap();
    for mut s in sessions(dir.path()).await {
        let e = s.target().engine();
        run(&mut s, "DROP TABLE IF EXISTS tr_malas").await;
        run(
            &mut s,
            "CREATE TABLE tr_malas (id INT NOT NULL, n INT, PRIMARY KEY (id), CHECK (n < 1000))",
        )
        .await;
        run(&mut s, "INSERT INTO tr_malas VALUES (100, 1)").await;
        let count = "SELECT COUNT(*) FROM tr_malas";
        let mut q = request(&file, COMMA, table(e, "tr_malas"), &["id", "n"]);
        let report = import(&mut s, &q).await.unwrap();
        let rows: Vec<_> = report.examples.iter().map(|r| r.row).collect();
        assert_eq!(rows, [3, 4, 5, 6], "{e:?} {:?}", report.examples);
        assert!(report.rolled_back && report.inserted == 0);
        assert_eq!(run(&mut s, count).await[0][0].as_deref(), Some("1"));

        q.skip_rejected = true;
        let report = import(&mut s, &q).await.unwrap();
        assert_eq!((report.inserted, report.rejected), (3, 4), "{e:?}");
        assert!(!report.rolled_back);
        assert_eq!(run(&mut s, count).await[0][0].as_deref(), Some("4"));

        // Un archivo roto a la mitad tampoco deja nada, ni con «omitir».
        let broken = dir.path().join("rota.csv");
        let mut text = String::from("id,n\n");
        for i in 200..2000 {
            text.push_str(&format!("{i},1\n"));
        }
        std::fs::write(&broken, text + "3000,1,sobra\n").unwrap();
        q.path = broken;
        assert!(import(&mut s, &q).await.is_err());
        assert_eq!(
            run(&mut s, count).await[0][0].as_deref(),
            Some("4"),
            "{e:?}"
        );
        q.mapping[0].from = "otra".into();
        assert!(import(&mut s, &q).await.is_err());
        run(&mut s, "DROP TABLE tr_malas").await;
    }
}

/// Memoria máxima del proceso, en KiB.
#[cfg(target_os = "linux")]
fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("VmHWM")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// Lento en modo de depuración: se pide aparte con `--ignored`.
#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore]
async fn million_rows() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("millon.csv");
    let mut out = std::io::BufWriter::new(std::fs::File::create(&file).unwrap());
    writeln!(out, "id,n,t").unwrap();
    for i in 0..1_000_000 {
        writeln!(out, "{i},{},{}", i % 7, "jaguar ".repeat(20)).unwrap();
    }
    drop(out);
    assert!(std::fs::metadata(&file).unwrap().len() > 140_000_000);
    for mut s in sessions(dir.path()).await {
        let e = s.target().engine();
        run(&mut s, "DROP TABLE IF EXISTS tr_millon").await;
        run(
            &mut s,
            "CREATE TABLE tr_millon (id INT PRIMARY KEY, n INT, t VARCHAR(200))",
        )
        .await;
        let start = std::time::Instant::now();
        let q = request(&file, COMMA, table(e, "tr_millon"), &["id", "n", "t"]);
        assert_eq!(import(&mut s, &q).await.unwrap().inserted, 1_000_000);
        println!("{e:?}: {:?}, máximo {} MiB", start.elapsed(), peak() / 1024);
        let book = dir.path().join("grande.xlsx");
        let tables = [table(e, "tr_millon")];
        let rows = s.export_tables(&tables, Format::Xlsx, &book).await.unwrap();
        assert_eq!(rows, 1_000_000);
        println!(
            "{e:?} xlsx: {:?}, máximo {} MiB",
            start.elapsed(),
            peak() / 1024
        );
        assert!(peak() < 130 * 1024, "{} KiB", peak());
        run(&mut s, "DROP TABLE tr_millon").await;
    }
}

#[test]
fn excel_refuses_what_does_not_fit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.xlsx");
    let result = QueryResult {
        columns: vec!["a".into()],
        kinds: vec!["int4".into()],
        rows: vec![vec![Some("1".into())]; SHEET_ROWS as usize + 1],
        ..QueryResult::default()
    };
    let error = export_visible(&result, Format::Xlsx, &path).unwrap_err();
    assert!(error.to_string().contains("no caben"), "{error}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn cancelling_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("larga.csv");
    let mut text = String::from("id\n");
    for i in 0..300_000 {
        text.push_str(&format!("{i}\n"));
    }
    std::fs::write(&file, text).unwrap();
    for mut s in sessions(dir.path()).await {
        let e = s.target().engine();
        run(&mut s, "DROP TABLE IF EXISTS tr_larga").await;
        run(&mut s, "CREATE TABLE tr_larga (id INT PRIMARY KEY)").await;
        let mut q = request(&file, COMMA, table(e, "tr_larga"), &["id"]);
        q.skip_rejected = true;
        let canceller = s.canceller();
        let cancel = tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                if canceller.cancel().await.unwrap() {
                    break;
                }
            }
        });
        let result = import(&mut s, &q).await;
        let error = result.expect_err(&format!("{e:?}")).to_string();
        cancel.abort();
        assert!(error.contains("ancel"), "{e:?}: {error}");
        let count = run(&mut s, "SELECT COUNT(*) FROM tr_larga").await;
        assert_eq!(count[0][0].as_deref(), Some("0"), "{e:?}");
        run(&mut s, "DROP TABLE tr_larga").await;
    }
}

/// Interrumpir SQLite a media inserción revierte toda la transacción, con sus puntos de retorno.
#[tokio::test]
async fn cancelling_sqlite_at_any_moment_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("larga.csv");
    let ids: Vec<_> = (0..100_000).map(|i| i.to_string()).collect();
    std::fs::write(&file, format!("id\n{}\n", ids.join("\n"))).unwrap();
    let mut s = sessions(dir.path()).await.remove(0);
    let e = s.target().engine();
    assert_eq!(e, Engine::Sqlite);
    run(&mut s, "CREATE TABLE tr_corte (id INT PRIMARY KEY)").await;
    let mut q = request(&file, COMMA, table(e, "tr_corte"), &["id"]);
    q.skip_rejected = true;
    let mut cancelled = 0;
    for i in 0..60 {
        let canceller = s.canceller();
        let cancel = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_micros(3000 + i * 337)).await;
            while !canceller.cancel().await.unwrap() {
                tokio::task::yield_now().await;
            }
        });
        let result = import(&mut s, &q).await;
        cancel.abort();
        // Una cancelación tardía puede llegar cuando ya se guardó.
        if let Err(error) = result {
            cancelled += 1;
            assert!(error.to_string().contains("ancelada"), "{error}");
            let count = run(&mut s, "SELECT COUNT(*) FROM tr_corte").await;
            assert_eq!(count[0][0].as_deref(), Some("0"));
        }
        run(&mut s, "DELETE FROM tr_corte").await;
    }
    assert!(cancelled > 10, "{cancelled}");
}
