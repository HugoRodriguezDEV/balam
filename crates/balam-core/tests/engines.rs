//! SQLite corre siempre. PostgreSQL y MySQL solo si existen
//! `BALAM_TEST_PG_PORT` / `BALAM_TEST_MYSQL_PORT` (usuario, contraseña y base: `balam`).

use balam_core::{ConnectionConfig, MAX_ROWS, ServerConfig, Session};

fn server(var: &str) -> Option<ServerConfig> {
    let port = std::env::var(var).ok()?.parse().expect("puerto inválido");
    Some(ServerConfig {
        host: "127.0.0.1".into(),
        port,
        user: "balam".into(),
        password: "balam".into(),
        database: "balam".into(),
    })
}

async fn exercise(config: ConnectionConfig, binary: &str) {
    let mut s = Session::connect(&config).await.unwrap();
    s.execute("DROP TABLE IF EXISTS jaguares").await.unwrap();
    s.execute(
        "CREATE TABLE jaguares (id INTEGER, nombre VARCHAR(50), peso DECIMAL(5,2), nacido DATE)",
    )
    .await
    .unwrap();

    let r = s
        .execute(
            "INSERT INTO jaguares VALUES (1, 'Ñandú', 80.25, '2020-01-02'), (2, NULL, NULL, NULL)",
        )
        .await
        .unwrap();
    assert_eq!(r.rows_affected, 2);

    let r = s
        .execute("SELECT * FROM jaguares ORDER BY id")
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
    let r = s.execute("SELECT 1 AS a; SELECT 2 AS b").await.unwrap();
    assert_eq!(
        (r.columns, r.rows),
        (vec!["b".into()], vec![vec![text("2")]])
    );

    // La transacción sobrevive entre ejecuciones.
    s.execute("BEGIN").await.unwrap();
    s.execute("DELETE FROM jaguares").await.unwrap();
    s.execute("ROLLBACK").await.unwrap();
    let r = s.execute("SELECT COUNT(*) FROM jaguares").await.unwrap();
    assert_eq!(r.rows[0][0], text("2"));

    // El tope de filas no corta las sentencias siguientes.
    let many = format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i <= {}) SELECT i FROM n",
        MAX_ROWS - 1
    );
    let r = s.execute(&many).await.unwrap();
    assert_eq!((r.rows.len(), r.truncated), (MAX_ROWS, false));
    // 2 filas combinadas 12 veces = 4096 filas.
    let tables: Vec<_> = (0..12).map(|i| format!("jaguares t{i}")).collect();
    let cross = format!("SELECT t0.id FROM {}", tables.join(", "));
    let r = s
        .execute(&format!("{cross}; DELETE FROM jaguares WHERE id = 2"))
        .await
        .unwrap();
    assert_eq!((r.rows.len(), r.truncated), (MAX_ROWS, true));
    let r = s.execute("SELECT COUNT(*) FROM jaguares").await.unwrap();
    assert_eq!(r.rows[0][0], text("1"));

    let r = s.execute(binary).await.unwrap();
    assert!(
        r.rows[0][0].as_deref().unwrap().ends_with("xff00"),
        "{:?}",
        r.rows
    );

    let error = s
        .execute("SELECT * FROM no_existe")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("no_existe") && !error.contains("at line"),
        "{error}"
    );
    assert!(
        s.tables()
            .await
            .unwrap()
            .iter()
            .any(|t| t.name == "jaguares")
    );
    s.execute("DROP TABLE jaguares").await.unwrap();
    s.close().await.unwrap();
}

#[tokio::test]
async fn sqlite() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = file.path().to_str().unwrap().to_owned();
    exercise(ConnectionConfig::Sqlite { path }, "SELECT x'ff00'").await;
}

#[tokio::test]
async fn sqlite_does_not_create_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("typo.db");
    let config = ConnectionConfig::Sqlite {
        path: path.to_str().unwrap().into(),
    };
    assert!(Session::connect(&config).await.is_err());
    assert!(!path.exists());
}

#[tokio::test]
async fn postgres() {
    let Some(c) = server("BALAM_TEST_PG_PORT") else {
        return;
    };
    exercise(ConnectionConfig::Postgres(c), "SELECT '\\xff00'::bytea").await;
}

#[tokio::test]
async fn mysql() {
    let Some(c) = server("BALAM_TEST_MYSQL_PORT") else {
        return;
    };
    exercise(ConnectionConfig::Mysql(c), "SELECT x'ff00'").await;
}
