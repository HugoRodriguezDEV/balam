//! Copiar entre entornos: datos completos, personales enmascarados y todo o nada.
//! Con `BALAM_TEST_TOOLS`, el usuario `balam` puede crear bases en los servidores.

use balam_core::{
    Engine, Guard, Server, Session, Target, Tls,
    copy::{Action, Copied, Request, TablePlan, WAIVER},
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
    targets.push((file("cp_a.db"), file("cp_b.db")));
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
        for db in ["cp_a", "cp_b"] {
            run(&mut admin, &format!("DROP DATABASE IF EXISTS {db}")).await;
            run(&mut admin, &format!("CREATE DATABASE {db}")).await;
        }
        targets.push((at("cp_a"), at("cp_b")));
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

async fn copy(a: &mut Session, b: &mut Session, q: &Request) -> balam_core::Result<u64> {
    let Copied::Question(question) = b.copy_from(a, q, false, None).await? else {
        panic!("debe preguntar siempre");
    };
    let question = serde_json::to_value(question).unwrap();
    let confirmation =
        serde_json::from_value(serde_json::json!({ "token": question["token"], "typed": "" }))
            .unwrap();
    match b.copy_from(a, q, false, Some(&confirmation)).await? {
        Copied::Done { rows, .. } => Ok(rows.iter().map(|r| r.1).sum()),
        Copied::Question(q) => panic!("{q:?}"),
    }
}

fn plan_of<'a>(plan: &'a mut [TablePlan], table: &str, column: &str) -> &'a mut Action {
    let t = plan.iter_mut().find(|t| t.to.name == table).unwrap();
    &mut t
        .columns
        .iter_mut()
        .find(|c| c.name == column)
        .unwrap()
        .action
}

#[tokio::test]
async fn between_environments() {
    let dir = tempfile::tempdir().unwrap();
    for (mut a, mut b) in pairs(dir.path()).await {
        let e = a.target().engine();
        let (id, text, blob, hex, schema) = match e {
            Engine::Postgres => (
                "INT GENERATED ALWAYS AS IDENTITY PRIMARY KEY",
                "VARCHAR(80)",
                "BYTEA",
                "'\\x00ff'",
                "public",
            ),
            Engine::Mysql => (
                "INT AUTO_INCREMENT PRIMARY KEY",
                "VARCHAR(80)",
                "BLOB",
                "0x00ff",
                "cp_a",
            ),
            Engine::Mssql => (
                "INT IDENTITY PRIMARY KEY",
                "NVARCHAR(80)",
                "VARBINARY(50)",
                "0x00ff",
                "dbo",
            ),
            Engine::Sqlite => ("INTEGER PRIMARY KEY", "TEXT", "BLOB", "X'00ff'", "main"),
        };
        for s in [&mut a, &mut b] {
            run(s, &format!("CREATE TABLE personas (id {id}, correo {text} UNIQUE, estado {text}, jefe INT, foto {blob}, peso FLOAT, nacimiento DATE, FOREIGN KEY (jefe) REFERENCES personas (id))")).await;
            run(s, "CREATE TABLE avisos (id INT PRIMARY KEY, persona INT NOT NULL, FOREIGN KEY (persona) REFERENCES personas (id))").await;
        }
        run(&mut a, "ALTER TABLE personas ADD extra INT").await;
        // Más de un grupo, y cada persona apunta a la siguiente, que aún no llega.
        let mut sql = format!(
            "INSERT INTO personas (correo, estado, foto, peso, nacimiento) VALUES ('ana@real.mx', 'it''s', {hex}, 0.1, '2000-01-02')"
        );
        for i in 2..=800 {
            sql.push_str(&format!(", ('p{i}@real.mx', NULL, NULL, {i}, NULL)"));
        }
        run(&mut a, &sql).await;
        run(&mut a, "UPDATE personas SET jefe = id + 1 WHERE id < 800").await;
        run(&mut a, "INSERT INTO avisos VALUES (1, 1), (2, 800)").await;
        run(&mut b, "INSERT INTO personas (correo) VALUES ('viejo')").await;

        let tables = ["avisos", "personas"].map(|name| TableRef {
            schema: schema.into(),
            name: name.into(),
        });
        let mut plan = b.plan_copy(&mut a, &tables, true).await.unwrap();
        assert_eq!(*plan_of(&mut plan, "personas", "correo"), Action::Mask);
        assert_eq!(*plan_of(&mut plan, "personas", "foto"), Action::Exclude);
        assert_eq!(*plan_of(&mut plan, "personas", "extra"), Action::Exclude);
        assert_eq!(*plan_of(&mut plan, "personas", "estado"), Action::Copy);
        *plan_of(&mut plan, "personas", "foto") = Action::Copy;

        let mut q = Request {
            tables: plan,
            replace: false,
            waiver: String::new(),
        };
        // Choca con la fila que ya estaba: no queda nada.
        assert!(copy(&mut a, &mut b, &q).await.is_err(), "{e:?}");
        let count = "SELECT COUNT(*) FROM personas";
        assert_eq!(run(&mut b, count).await[0][0].as_deref(), Some("1"));

        // Vaciar solo `personas` podría arrastrar `avisos`.
        q.replace = true;
        let both = q.tables.clone();
        q.tables.retain(|t| t.to.name == "personas");
        let error = copy(&mut a, &mut b, &q).await.unwrap_err().to_string();
        assert!(error.contains("avisos"), "{error}");
        q.tables = both;
        assert_eq!(copy(&mut a, &mut b, &q).await.unwrap(), 802, "{e:?}");

        let all = "SELECT id, estado, jefe, foto, peso FROM personas ORDER BY id";
        assert_eq!(run(&mut a, all).await, run(&mut b, all).await, "{e:?}");
        let mails = run(&mut b, "SELECT correo FROM personas").await;
        assert!(
            mails
                .iter()
                .all(|m| m[0].as_ref().unwrap().ends_with("@ejemplo.invalid"))
        );
        run(&mut b, "INSERT INTO personas (correo) VALUES ('nuevo')").await;
        let max = run(&mut b, "SELECT MAX(id) FROM personas").await;
        assert_eq!(max[0][0].as_deref(), Some("801"), "{e:?}");

        // Producción exige un respaldo o renunciar por escrito.
        let error = b.copy_from(&mut a, &q, true, None).await.unwrap_err();
        assert!(error.to_string().contains(WAIVER));
        q.waiver = WAIVER.into();
        assert!(b.copy_from(&mut a, &q, true, None).await.is_ok());
        if e == Engine::Sqlite {
            q.waiver.clear();
            let options = serde_json::from_str(r#"{"content":"all"}"#).unwrap();
            b.backup(&options, &dir.path().join("r.db")).await.unwrap();
            assert!(b.copy_from(&mut a, &q, true, None).await.is_ok());
        }
    }
}
