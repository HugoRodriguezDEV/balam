//! Estructura: crear, leer, modificar y volver a generar esquemas en todos los motores.
//! Mismas variables que `engines.rs` para probar los servidores.

use balam_core::{
    Confirmation, Error, Execution, Guard, QueryResult, Server, Session, Target, Tls,
    ddl::{Change, SchemaApplied, recreate},
    explain::{Explained, Node},
    grid::TableRef,
    schema::{Action, ColumnDef, ForeignKey, Index, IndexColumn, TableSchema},
};

async fn run(s: &mut Session, sql: &str) -> Result<QueryResult, Error> {
    let mut answer = None;
    loop {
        match s.execute(sql, answer.as_ref()).await? {
            Execution::Done(r) => return Ok(r),
            Execution::NeedsConfirmation {
                token, type_name, ..
            } => {
                assert!(answer.is_none());
                answer = Some(Confirmation {
                    token,
                    typed: type_name.unwrap_or_default(),
                });
            }
        }
    }
}

async fn apply(s: &mut Session, changes: &[Change]) -> Result<SchemaApplied, Error> {
    let SchemaApplied::Question(Execution::NeedsConfirmation { token, .. }) =
        s.apply_schema(changes, None).await?
    else {
        panic!("un cambio de estructura siempre pregunta")
    };
    let c = Confirmation {
        token,
        typed: String::new(),
    };
    s.apply_schema(changes, Some(&c)).await
}

async fn done(s: &mut Session, changes: &[Change]) {
    match apply(s, changes).await {
        Ok(SchemaApplied::Done) => {}
        other => panic!("{:?}: {other:?}", s.target()),
    }
}

/// Cada prueba usa sus tablas, con un prefijo, porque comparten los servidores.
async fn read(s: &mut Session, prefix: &str) -> Vec<TableSchema> {
    let mut c = s.catalog().await.unwrap();
    let all = c.schema(None).await.unwrap();
    c.close().await.unwrap();
    all.into_iter()
        .filter(|t| t.name.starts_with(prefix))
        .collect()
}

fn targets() -> (tempfile::NamedTempFile, Vec<Target>) {
    let file = tempfile::NamedTempFile::new().unwrap();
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
    let mut all: Vec<_> = server("BALAM_TEST_PG_PORT")
        .map(Target::Postgres)
        .into_iter()
        .chain(server("BALAM_TEST_MYSQL_PORT").map(Target::Mysql))
        .chain(server("BALAM_TEST_MSSQL_PORT").map(Target::Mssql))
        .collect();
    all.push(Target::Sqlite {
        path: file.path().to_str().unwrap().into(),
    });
    (file, all)
}

fn at(t: &Target, name: &str) -> TableRef {
    let schema = match t {
        Target::Postgres(_) => "public",
        Target::Mysql(_) => "balam",
        Target::Mssql(_) => "dbo",
        Target::Sqlite { .. } => "main",
    };
    TableRef {
        schema: schema.into(),
        name: name.into(),
    }
}

fn column(name: &str, kind: &str, nullable: bool, default: Option<&str>) -> ColumnDef {
    ColumnDef {
        name: name.into(),
        kind: kind.into(),
        nullable,
        default: default.map(Into::into),
        ..ColumnDef::default()
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

async fn open(target: &Target) -> Session {
    let guard = Guard {
        read_only: false,
        critical: false,
    };
    Session::connect(target, "balam", guard).await.unwrap()
}

async fn clean(s: &mut Session, tables: &[&str]) {
    for t in tables {
        run(s, &format!("DROP TABLE IF EXISTS {t}")).await.unwrap();
    }
}

async fn count(s: &mut Session, sql: &str) -> String {
    run(s, sql).await.unwrap().rows[0][0].clone().unwrap()
}

fn base(t: &Target) -> Vec<Change> {
    let relation = ForeignKey {
        name: "est_turnos_fk".into(),
        columns: names(&["zona", "numero"]),
        ref_schema: at(t, "").schema,
        ref_table: "est_puestos".into(),
        ref_columns: names(&["zona", "numero"]),
        on_delete: Action::Cascade,
        on_update: Action::NoAction,
    };
    vec![
        Change::CreateTable {
            table: at(t, "est_puestos"),
            columns: vec![
                column("zona", "varchar(20)", false, None),
                column("numero", "int", false, None),
                column("nota", "varchar(40)", true, Some("'it''s; -- ok'")),
            ],
            primary_key: names(&["zona", "numero"]),
            checks: vec![],
        },
        Change::CreateTable {
            table: at(t, "est_turnos"),
            columns: vec![
                column("id", "int", false, None),
                column("zona", "varchar(20)", true, None),
                column("numero", "int", true, None),
                column("horas", "int", false, Some("8")),
            ],
            primary_key: names(&["id"]),
            checks: vec![],
        },
        Change::AddForeignKey {
            table: at(t, "est_turnos"),
            key: relation,
        },
        Change::CreateIndex {
            table: at(t, "est_turnos"),
            index: Index {
                name: "est_por_horas".into(),
                unique: true,
                columns: vec![
                    IndexColumn {
                        name: "horas".into(),
                        desc: true,
                        length: None,
                    },
                    IndexColumn {
                        name: "id".into(),
                        ..IndexColumn::default()
                    },
                ],
                ..Index::default()
            },
            concurrently: false,
        },
    ]
}

/// El tamaño y el uso cambian solos; los nombres que pone el motor, también.
fn comparable(mut model: Vec<TableSchema>) -> Vec<TableSchema> {
    for t in &mut model {
        for i in &mut t.indexes {
            (i.bytes, i.scans) = (None, None);
        }
        for c in &mut t.columns {
            c.default_name = None;
        }
        if let Some(k) = &mut t.primary_key {
            k.name.clear();
        }
    }
    model
}

#[tokio::test]
async fn create_read_and_regenerate() {
    let (_file, all) = targets();
    for target in all {
        let mut s = open(&target).await;
        clean(&mut s, &["est_turnos", "est_puestos", "est_auto"]).await;
        done(&mut s, &base(&target)).await;
        // Identidad, en la forma de cada motor.
        let auto = match &target {
            Target::Postgres(_) => {
                "CREATE TABLE est_auto (a serial PRIMARY KEY, b int GENERATED ALWAYS AS IDENTITY, c int GENERATED ALWAYS AS (a * 2) STORED, d text COLLATE \"C\" UNIQUE, e text DEFAULT 'x', CONSTRAINT est_ch CHECK (e <> 'it''s'))"
            }
            Target::Mysql(_) => {
                "CREATE TABLE est_auto (a int AUTO_INCREMENT PRIMARY KEY, c int GENERATED ALWAYS AS (a2 * 2) STORED, a2 int, d varchar(50) CHARACTER SET latin1 COLLATE latin1_bin UNIQUE COMMENT 'it''s', t timestamp NOT NULL DEFAULT current_timestamp() ON UPDATE current_timestamp(), e text, g varchar(80) GENERATED ALWAYS AS (concat(d, 'it''s')) STORED, h varchar(80) DEFAULT (concat('a', 'it''s')), KEY pre (e(10)), CONSTRAINT est_ch CHECK (a2 > 0 AND d <> 'it''s'))"
            }
            Target::Mssql(_) => {
                "CREATE TABLE est_auto (a int IDENTITY(5,2) PRIMARY KEY, c AS (a * 2) PERSISTED, d varchar(50) COLLATE Latin1_General_BIN2 UNIQUE, v rowversion, e nvarchar(max) DEFAULT N'x', CONSTRAINT est_ch CHECK (d <> 'it''s'))"
            }
            Target::Sqlite { .. } => "CREATE TABLE est_auto (a INTEGER PRIMARY KEY)",
        };
        run(&mut s, auto).await.unwrap();
        let first = read(&mut s, "est_").await;
        assert_eq!(first.len(), 3, "{first:#?}");
        let auto = first.iter().find(|t| t.name == "est_auto").unwrap();
        assert!(auto.checks.len() == 1 || matches!(target, Target::Sqlite { .. }));
        let turnos = first.iter().find(|t| t.name == "est_turnos").unwrap();
        assert_eq!(turnos.foreign_keys[0].columns, names(&["zona", "numero"]));
        assert_eq!(turnos.foreign_keys[0].on_delete, Action::Cascade);
        let index = turnos.indexes.iter().find(|i| i.name == "est_por_horas");
        let index = index.unwrap();
        assert!(index.unique && index.columns.len() == 2);
        // MariaDB 10.5 acepta DESC pero no lo guarda.
        assert!(index.columns[0].desc || matches!(target, Target::Mysql(_)));

        clean(&mut s, &["est_turnos", "est_puestos", "est_auto"]).await;
        done(&mut s, &recreate(&first)).await;
        assert_eq!(comparable(read(&mut s, "est_").await), comparable(first));
        clean(&mut s, &["est_turnos", "est_puestos", "est_auto"]).await;
        s.close().await.unwrap();
    }
}

#[tokio::test]
async fn changes_keep_data() {
    let (_file, all) = targets();
    for target in all {
        let mut s = open(&target).await;
        let lite = matches!(target, Target::Sqlite { .. });
        clean(&mut s, &["cam_c", "cam_nueva", "cam_a", "cam_b"]).await;
        let t = |n: &str| at(&target, n);
        done(
            &mut s,
            &[
                Change::CreateTable {
                    table: t("cam_a"),
                    columns: vec![
                        column("id", "int", false, None),
                        column("texto", "varchar(10)", true, Some("'a'")),
                        column("sobra", "int", true, Some("3")),
                    ],
                    primary_key: names(&["id"]),
                    checks: vec![],
                },
                Change::CreateTable {
                    table: t("cam_b"),
                    columns: vec![
                        column("id", "int", false, None),
                        column("a_id", "int", true, None),
                    ],
                    primary_key: names(&["id"]),
                    checks: vec![],
                },
            ],
        )
        .await;
        run(&mut s, "INSERT INTO cam_a (id, texto) VALUES (1, 'uno')")
            .await
            .unwrap();
        run(
            &mut s,
            "INSERT INTO cam_b VALUES (1, 1), (2, 99), (3, NULL)",
        )
        .await
        .unwrap();

        // La relación que no cabe: se ven las filas y no se aplica nada.
        let key = ForeignKey {
            name: "cam_fk".into(),
            columns: names(&["a_id"]),
            ref_schema: t("").schema,
            ref_table: "cam_a".into(),
            ref_columns: names(&["id"]),
            on_delete: Action::SetNull,
            on_update: Action::Cascade,
        };
        let bad = s.violations(&t("cam_b"), &key).await.unwrap();
        assert_eq!(bad.rows, vec![vec![Some("2".into()), Some("99".into())]]);
        let add = Change::AddForeignKey {
            table: t("cam_b"),
            key: key.clone(),
        };
        let extra = Change::AddColumn {
            table: t("cam_b"),
            column: column("nueva", "int", true, None),
        };
        let SchemaApplied::Failed { applied, .. } =
            apply(&mut s, &[extra.clone(), add.clone()]).await.unwrap()
        else {
            panic!("debía fallar")
        };
        // Solo MySQL deja la mitad, y lo dice.
        let half = matches!(target, Target::Mysql(_));
        assert_eq!(applied.len(), usize::from(half), "{target:?}");
        let b = read(&mut s, "cam_b").await.remove(0);
        assert_eq!(b.columns.len(), if half { 3 } else { 2 });
        if half {
            run(&mut s, "ALTER TABLE cam_b DROP COLUMN nueva")
                .await
                .unwrap();
        }
        run(&mut s, "DELETE FROM cam_b WHERE a_id = 99")
            .await
            .unwrap();
        done(&mut s, &[extra, add]).await;

        if lite {
            run(&mut s, "CREATE TABLE cam_log (x)").await.unwrap();
            run(
                &mut s,
                "CREATE INDEX cam_i ON cam_a (texto) WHERE texto <> ''",
            )
            .await
            .unwrap();
            run(&mut s, "CREATE TRIGGER cam_t AFTER INSERT ON cam_a BEGIN INSERT INTO cam_log VALUES (new.id); END").await.unwrap();
        }
        // Modificar, renombrar y eliminar juntos. La fila y la relación siguen ahí.
        done(
            &mut s,
            &[
                Change::AlterColumn {
                    table: t("cam_a"),
                    column: column("texto", "varchar(40)", false, Some("'b'")),
                },
                Change::RenameColumn {
                    table: t("cam_a"),
                    column: "texto".into(),
                    to: "nombre".into(),
                },
                Change::DropColumn {
                    table: t("cam_a"),
                    column: "sobra".into(),
                },
                Change::RenameTable {
                    table: t("cam_a"),
                    to: "cam_nueva".into(),
                },
            ],
        )
        .await;
        run(&mut s, "INSERT INTO cam_nueva (id) VALUES (2)")
            .await
            .unwrap();
        let rows = run(&mut s, "SELECT id, nombre FROM cam_nueva ORDER BY id")
            .await
            .unwrap()
            .rows;
        let cell = |x: &str| Some(x.to_owned());
        assert_eq!(
            rows,
            vec![vec![cell("1"), cell("uno")], vec![cell("2"), cell("b")]]
        );
        let model = read(&mut s, "cam_").await;
        let a = model.iter().find(|t| t.name == "cam_nueva").unwrap();
        assert!(
            !a.columns[1].nullable && a.columns[1].kind.ends_with("(40)"),
            "{a:?}"
        );
        let b = model.iter().find(|t| t.name == "cam_b").unwrap();
        assert_eq!(b.foreign_keys[0].ref_table, "cam_nueva", "{target:?}");
        assert_eq!(b.foreign_keys[0].on_delete, Action::SetNull);
        if lite {
            assert_eq!(count(&mut s, "SELECT COUNT(*) FROM cam_log").await, "1");
            assert!(
                a.indexes
                    .iter()
                    .any(|i| i.name == "cam_i" && i.filter.is_some())
            );
            assert_eq!(count(&mut s, "PRAGMA foreign_keys").await, "1");
        }

        // Quitar la relación y cambiar la llave primaria.
        let fk = b.foreign_keys[0].clone();
        done(
            &mut s,
            &[
                Change::DropForeignKey {
                    table: t("cam_b"),
                    key: fk,
                },
                Change::DropPrimaryKey { table: t("cam_b") },
            ],
        )
        .await;
        let b = read(&mut s, "cam_b").await.remove(0);
        assert!(b.foreign_keys.is_empty() && b.primary_key.is_none());
        done(
            &mut s,
            &[Change::AddPrimaryKey {
                table: t("cam_b"),
                columns: names(&["id"]),
            }],
        )
        .await;
        let b = read(&mut s, "cam_b").await.remove(0);
        assert_eq!(b.primary_key.unwrap().columns, names(&["id"]));
        assert_eq!(count(&mut s, "SELECT COUNT(*) FROM cam_b").await, "2");

        clean(&mut s, &["cam_b", "cam_nueva"]).await;
        s.close().await.unwrap();
    }
}

#[tokio::test]
async fn safeguards() {
    let (_file, all) = targets();
    for target in all {
        let mut s = open(&target).await;
        clean(&mut s, &["seg_a"]).await;
        let t = at(&target, "seg_a");
        let create = |kind: &str, default: Option<&str>| {
            vec![Change::CreateTable {
                table: t.clone(),
                columns: vec![column("id", kind, true, default)],
                primary_key: vec![],
                checks: vec![],
            }]
        };
        // Nada escrito en un campo puede convertirse en otra sentencia.
        for bad in [
            "int); DROP TABLE x; --",
            "int, b int",
            "int /* x */",
            "",
            "int(",
        ] {
            assert!(s.plan_schema(&create(bad, None)).await.is_err(), "{bad}");
        }
        assert!(s.plan_schema(&create("int", Some("1) --"))).await.is_err());

        // Con una transacción abierta no se toca la estructura.
        s.set_manual(true).unwrap();
        run(&mut s, "SELECT 1").await.unwrap();
        if s.transaction().state != balam_core::TxState::None {
            assert!(s.apply_schema(&create("int", None), None).await.is_err());
        }
        s.rollback().await.ok();
        s.set_manual(false).unwrap();

        done(&mut s, &create("int", None)).await;
        s.close().await.unwrap();

        let guard = Guard {
            read_only: true,
            critical: false,
        };
        let mut reader = Session::connect(&target, "balam", guard).await.unwrap();
        let drop = [Change::DropTable { table: t.clone() }];
        assert!(matches!(
            reader.apply_schema(&drop, None).await,
            Err(Error::ReadOnly)
        ));
        reader.close().await.unwrap();

        // En producción, eliminar exige escribir el nombre de la base.
        let guard = Guard {
            read_only: false,
            critical: true,
        };
        let mut s = Session::connect(&target, "balam", guard).await.unwrap();
        let refused = apply(&mut s, &drop).await;
        assert!(
            matches!(refused, Err(Error::WrongName)),
            "{target:?}: {refused:?}"
        );
        s.close().await.unwrap();
        let mut s = open(&target).await;
        done(&mut s, &drop).await;
        assert!(read(&mut s, "seg_a").await.is_empty());
        s.close().await.unwrap();
    }
}

#[tokio::test]
async fn postgres_concurrent_indexes() {
    let (_file, all) = targets();
    let Some(target) = all.iter().find(|t| matches!(t, Target::Postgres(_))) else {
        return;
    };
    let mut s = open(target).await;
    clean(&mut s, &["con_a"]).await;
    run(&mut s, "CREATE TABLE con_a (a int)").await.unwrap();
    run(&mut s, "INSERT INTO con_a VALUES (1), (1)")
        .await
        .unwrap();
    let index = |unique| Change::CreateIndex {
        table: at(target, "con_a"),
        index: Index {
            name: "con_i".into(),
            unique,
            columns: vec![IndexColumn {
                name: "a".into(),
                ..IndexColumn::default()
            }],
            filter: Some("a > 0".into()),
            ..Index::default()
        },
        concurrently: true,
    };
    let plan = s.plan_schema(&[index(true)]).await.unwrap();
    assert!(plan.steps[0].outside && plan.sql().contains("CONCURRENTLY"));
    assert!(matches!(
        apply(&mut s, &[index(true)]).await.unwrap(),
        SchemaApplied::Failed { .. }
    ));
    let i = read(&mut s, "con_a").await.remove(0).indexes.remove(0);
    assert!(i.invalid && i.bytes.is_some() && i.scans.is_some(), "{i:?}");
    let drop = Change::DropIndex {
        table: at(target, "con_a"),
        index: "con_i".into(),
        concurrently: true,
    };
    done(&mut s, &[drop]).await;
    done(&mut s, &[index(false)]).await;
    assert!(!read(&mut s, "con_a").await[0].indexes[0].invalid);
    clean(&mut s, &["con_a"]).await;
    s.close().await.unwrap();
}

fn any(n: &Node, f: &dyn Fn(&Node) -> bool) -> bool {
    f(n) || n.children.iter().any(|c| any(c, f))
}

#[tokio::test]
async fn plans() {
    let (_file, all) = targets();
    for target in all {
        let mut s = open(&target).await;
        let lite = matches!(target, Target::Sqlite { .. });
        clean(&mut s, &["pla_a"]).await;
        run(&mut s, "CREATE TABLE pla_a (id INT PRIMARY KEY, b INT)")
            .await
            .unwrap();
        let rows: Vec<_> = (0..500).map(|i| format!("({i}, {})", i % 7)).collect();
        run(
            &mut s,
            &format!("INSERT INTO pla_a VALUES {}", rows.join(", ")),
        )
        .await
        .unwrap();
        let sql = "SELECT x.id FROM pla_a x JOIN pla_a y ON x.b = y.b WHERE y.id = 3 ORDER BY x.b";
        let Explained::Done(plan) = s.explain(sql, false, None).await.unwrap() else {
            panic!("el plan estimado no pregunta")
        };
        assert!(any(&plan.root, &|n| n.full_scan), "{plan:#?}");
        assert!(!plan.text.is_empty() && !plan.actual);
        // MariaDB 10.5 y SQLite no publican costos.
        let version = match &target {
            Target::Mysql(_) => count(&mut s, "SELECT VERSION()").await,
            _ => String::new(),
        };
        if !lite && !version.contains("MariaDB") {
            assert!(any(&plan.root, &|n| n.costliest), "{plan:#?}");
        }

        // El estimado de una escritura no escribe.
        let delete = "DELETE FROM pla_a WHERE id = 1";
        assert!(matches!(
            s.explain(delete, false, None).await.unwrap(),
            Explained::Done(_)
        ));
        assert_eq!(count(&mut s, "SELECT COUNT(*) FROM pla_a").await, "500");
        assert!(
            s.explain("SELECT * FROM no_hay", false, None)
                .await
                .is_err()
        );

        if lite {
            assert!(s.explain(sql, true, None).await.is_err());
        } else {
            let Explained::Question(Execution::NeedsConfirmation { token, .. }) =
                s.explain(sql, true, None).await.unwrap()
            else {
                panic!("el plan real siempre pregunta")
            };
            let c = Confirmation {
                token,
                typed: String::new(),
            };
            let Explained::Done(plan) = s.explain(sql, true, Some(&c)).await.unwrap() else {
                panic!()
            };
            assert!(any(&plan.root, &|n| n.actual_rows.is_some()), "{plan:#?}");
            assert!(any(&plan.root, &|n| n.costliest), "{plan:#?}");
        }
        // La sesión sigue normal, también tras el error.
        assert_eq!(count(&mut s, "SELECT COUNT(*) FROM pla_a").await, "500");
        clean(&mut s, &["pla_a"]).await;
        s.close().await.unwrap();

        let guard = Guard {
            read_only: true,
            critical: false,
        };
        let mut reader = Session::connect(&target, "balam", guard).await.unwrap();
        if !lite {
            assert!(matches!(
                reader.explain(delete, true, None).await,
                Err(Error::ReadOnly)
            ));
        }
        reader.close().await.unwrap();
    }
}
