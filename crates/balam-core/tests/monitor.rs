//! Quién bloquea a quién, y detener exactamente esa sesión.

use std::time::Duration;

use balam_core::{
    Engine, Error, Guard, Server, Session, Target, Tls,
    monitor::{Activity, Stop},
};

const OPEN: Guard = Guard {
    read_only: false,
    critical: false,
};

fn targets() -> Vec<Target> {
    type Make = fn(Server) -> Target;
    let kinds: [(&str, Make); 3] = [
        ("BALAM_TEST_PG_PORT", Target::Postgres),
        ("BALAM_TEST_MYSQL_PORT", Target::Mysql),
        ("BALAM_TEST_MSSQL_PORT", Target::Mssql),
    ];
    let mut out = vec![];
    for (var, make) in kinds {
        let port = std::env::var(var).unwrap_or_default();
        if !port.is_empty() {
            out.push(make(Server {
                host: "127.0.0.1".into(),
                port: port.parse().unwrap(),
                user: "balam".into(),
                database: "balam".into(),
                tls: Tls::default(),
                timeout_secs: 10,
                ssh: None,
            }));
        }
    }
    out
}

#[tokio::test]
async fn blocked_sessions() {
    for target in targets() {
        let e = target.engine();
        let mut holder = Session::connect(&target, "balam", OPEN).await.unwrap();
        let mut waiter = Session::connect(&target, "balam", OPEN).await.unwrap();
        let mut watcher = holder.catalog().await.unwrap();
        holder
            .execute_without_policy("DROP TABLE IF EXISTS mon_a")
            .await
            .unwrap();
        let setup =
            "CREATE TABLE mon_a (id INT PRIMARY KEY, n INT); INSERT INTO mon_a VALUES (1, 1)";
        holder.execute_without_policy(setup).await.unwrap();
        let begin = match e {
            Engine::Mssql => "BEGIN TRANSACTION",
            _ => "BEGIN",
        };
        for sql in [begin, "UPDATE mon_a SET n = 2 WHERE id = 1"] {
            holder.execute_without_policy(sql).await.unwrap();
        }
        let waiting = tokio::spawn(async move {
            let sql = "UPDATE mon_a SET n = 3 WHERE id = 1 /* espera */";
            waiter.execute_without_policy(sql).await.map(drop)
        });

        // Hay quien refresca su vista de bloqueos con retraso.
        let mut found: Option<(Activity, Activity)> = None;
        let mut last = None;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let s = watcher.activity().await.unwrap();
            let blocked = s
                .sessions
                .iter()
                .find(|a| !a.blocked_by.is_empty())
                .cloned();
            found = blocked.and_then(|b| {
                let by = s.sessions.iter().find(|a| b.blocked_by.contains(&a.id))?;
                Some((b, by.clone()))
            });
            last = Some(s);
            if found.is_some() {
                break;
            }
        }
        let Some((blocked, by)) = found else {
            // Sin los permisos del servidor, al menos dice cuál falta.
            let notes = last.unwrap().notes.join(" ");
            assert!(
                notes.contains("PROCESS") || notes.contains("VIEW SERVER STATE"),
                "{e:?}: {notes}"
            );
            assert!(std::env::var("BALAM_TEST_TOOLS").is_err(), "{e:?}: {notes}");
            drop(holder);
            let _ = waiting.await;
            continue;
        };
        // SQL Server muestra la consulta con parámetros y sin comentarios.
        assert!(blocked.query.contains("mon_a"), "{e:?} {blocked:?}");
        assert_eq!(blocked.user, "balam");
        assert!(blocked.lock.is_some(), "{e:?} {blocked:?}");

        // Ni en solo lectura, ni sin escribir el nombre, ni si ya es otra consulta.
        let stop = Stop::Connection;
        let read_only = Guard {
            read_only: true,
            critical: false,
        };
        let critical = Guard {
            read_only: false,
            critical: true,
        };
        let refused = watcher.stop(&by, stop, read_only, "", "balam").await;
        assert!(matches!(refused, Err(Error::ReadOnly)));
        let refused = watcher.stop(&by, stop, critical, "otra", "balam").await;
        assert!(matches!(refused, Err(Error::WrongName)));
        let stale = Activity {
            mark: "vieja".into(),
            ..by.clone()
        };
        assert!(watcher.stop(&stale, stop, OPEN, "", "balam").await.is_err());
        assert!(!waiting.is_finished());

        if e == Engine::Mssql {
            assert!(
                watcher
                    .stop(&blocked, Stop::Query, OPEN, "", "balam")
                    .await
                    .is_err()
            );
        }
        watcher.stop(&by, stop, OPEN, "", "balam").await.unwrap();
        waiting.await.unwrap().unwrap();
        assert!(holder.execute_without_policy("SELECT 1").await.is_err());
        let mut s = Session::connect(&target, "balam", OPEN).await.unwrap();

        // Cancelar solo la consulta deja viva la conexión.
        if e != Engine::Mssql {
            let sleeping = tokio::spawn(async move {
                let sql = match e {
                    Engine::Postgres => "SELECT pg_sleep(30) /* larga */",
                    _ => {
                        "SELECT COUNT(*) /* larga */ FROM information_schema.columns a, information_schema.columns b, information_schema.columns c"
                    }
                };
                let result = s.execute_without_policy(sql).await;
                (s, result)
            });
            tokio::time::sleep(Duration::from_millis(500)).await;
            let all = watcher.activity().await.unwrap().sessions;
            let long = all
                .iter()
                .find(|a| a.query.contains("/* larga */"))
                .unwrap();
            assert!(long.seconds < 20.0, "{long:?}");
            watcher
                .stop(long, Stop::Query, OPEN, "", "balam")
                .await
                .unwrap();
            let back;
            (s, back) = sleeping.await.unwrap();
            assert!(back.is_err(), "{e:?}");
            s.execute_without_policy("SELECT 1").await.unwrap();
        }
        s.execute_without_policy("DROP TABLE mon_a").await.unwrap();
        let memory = watcher.memory().await.unwrap();
        println!("{e:?} {memory:?}");
        assert!(!memory.metrics.is_empty() || !memory.notes.is_empty());
    }
}
