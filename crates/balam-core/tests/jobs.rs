//! Tareas en el servidor. Con `BALAM_TEST_SUPABASE_PORT`, también `pg_cron`, `pg_net` y Vault.

use balam_core::{
    Confirmation, Engine, Guard, Server, Session, Target, Tls,
    catalog::Catalog,
    edge::{EdgeCall, PLAIN},
    jobs::{Job, JobChange, JobDone, When},
};

const OPEN: Guard = Guard {
    read_only: false,
    critical: false,
};

async fn connect(make: fn(Server) -> Target, var: &str, user: &str, db: &str) -> Option<Session> {
    let port = std::env::var(var).ok()?.parse().ok()?;
    let target = make(Server {
        host: "127.0.0.1".into(),
        port,
        user: user.into(),
        database: db.into(),
        tls: Tls::default(),
        timeout_secs: 10,
        ssh: None,
    });
    Some(Session::connect(&target, "balam", OPEN).await.unwrap())
}

async fn run(s: &mut Session, sql: &str) -> Vec<Vec<Option<String>>> {
    s.execute_without_policy(sql)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .rows
}

fn answer(done: JobDone) -> (Confirmation, String) {
    let JobDone::Question(q) = done else {
        panic!("debe preguntar siempre");
    };
    let q = serde_json::to_value(q).unwrap();
    let c = serde_json::json!({ "token": q["token"], "typed": "" });
    let sql = q["sql"].as_str().unwrap().to_owned();
    (serde_json::from_value(c).unwrap(), sql)
}

async fn change(s: &mut Session, change: JobChange) {
    let (c, sql) = answer(s.change_job(&change, None).await.unwrap());
    let done = s.change_job(&change, Some(&c)).await;
    assert!(matches!(done, Ok(JobDone::Done)), "{sql}\n{done:?}");
}

async fn job(catalog: &mut Catalog, name: &str) -> Option<Job> {
    let jobs = catalog.jobs().await.unwrap();
    assert!(jobs.missing.is_none(), "{jobs:?}");
    jobs.jobs.into_iter().find(|j| j.name == name)
}

#[tokio::test]
async fn create_pause_and_delete() {
    let mut all = [
        connect(
            Target::Postgres,
            "BALAM_TEST_SUPABASE_PORT",
            "postgres",
            "postgres",
        )
        .await,
        connect(Target::Mysql, "BALAM_TEST_MYSQL_PORT", "balam", "balam").await,
        connect(Target::Mssql, "BALAM_TEST_MSSQL_PORT", "balam", "balam").await,
    ];
    for s in all.iter_mut().flatten() {
        let e = s.target().engine();
        let mut catalog = s.catalog().await.unwrap();
        let name = "balam d'prueba";
        if let Some(job) = job(&mut catalog, name).await {
            change(s, JobChange::Delete { job }).await;
        }
        let create = |when| JobChange::Create {
            name: name.into(),
            when,
            command: "SELECT 'it''s' AS x".into(),
        };
        let week = When::Week {
            days: vec![1],
            hour: 6,
            minute: 5,
        };
        change(s, create(week)).await;
        let found = job(&mut catalog, name).await.unwrap();
        assert_eq!(found.command, "SELECT 'it''s' AS x", "{e:?}");
        assert!(found.active && found.next.len() == 5, "{e:?} {found:?}");
        assert!(
            found.next.iter().all(|n| n.ends_with("06:05:00")),
            "{e:?} {found:?}"
        );
        // El mismo nombre no sustituye a la otra.
        let again = s.change_job(&create(When::Minutes { n: 5 }), None).await;
        assert!(again.unwrap_err().to_string().contains("Ya hay"), "{e:?}");

        change(s, JobChange::Pause { job: found.clone() }).await;
        let paused = job(&mut catalog, name).await.unwrap();
        assert!(!paused.active && paused.next.is_empty(), "{e:?}");
        change(s, JobChange::Resume { job: paused }).await;
        assert!(job(&mut catalog, name).await.unwrap().active, "{e:?}");
        catalog.job_runs(&found).await.unwrap();
        // Una tarea que cambió no se elimina a ciegas.
        let mut old = found.clone();
        old.command = "SELECT 2".into();
        assert!(
            s.change_job(&JobChange::Delete { job: old }, None)
                .await
                .is_err()
        );
        change(s, JobChange::Delete { job: found }).await;
        assert!(job(&mut catalog, name).await.is_none(), "{e:?}");
        for when in [
            When::Minutes { n: 15 },
            When::Hours { n: 6, minute: 30 },
            When::Day {
                hour: 23,
                minute: 59,
            },
            When::Month {
                day: 28,
                hour: 0,
                minute: 0,
            },
        ] {
            let text = format!("{e:?} {when:?}");
            change(s, create(when)).await;
            let found = job(&mut catalog, name).await.unwrap();
            assert_eq!(found.next.len(), 5, "{text} {found:?}");
            change(s, JobChange::Delete { job: found }).await;
        }
    }
}

#[tokio::test]
async fn says_what_is_missing() {
    let var = "BALAM_TEST_PG_PORT";
    let Some(s) = connect(Target::Postgres, var, "balam", "balam").await else {
        return;
    };
    let mut catalog = s.catalog().await.unwrap();
    let missing = catalog.jobs().await.unwrap().missing.unwrap();
    assert!(missing.contains("pg_cron"), "{missing}");
    assert!(catalog.edge_status().await.unwrap().missing.is_some());
}

#[tokio::test]
async fn calls_a_function_on_schedule() {
    let var = "BALAM_TEST_SUPABASE_PORT";
    let Some(mut s) = connect(Target::Postgres, var, "postgres", "postgres").await else {
        return;
    };
    assert_eq!(s.target().engine(), Engine::Postgres);
    run(
        &mut s,
        "SELECT cron.unschedule(jobid) FROM cron.job WHERE jobname = 'saluda'",
    )
    .await;
    run(
        &mut s,
        "DELETE FROM vault.secrets WHERE name = 'llave d''prueba'",
    )
    .await;

    // Hace de Edge Function: guarda lo que llegó y responde.
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/functions/v1/saluda",
        server.local_addr().unwrap()
    );
    let heard = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut c, _) = server.accept().await.unwrap();
        let mut text = Vec::new();
        while !String::from_utf8_lossy(&text).contains("{\"a\"") {
            let mut part = [0; 4096];
            let n = c.read(&mut part).await.unwrap();
            text.extend_from_slice(&part[..n]);
        }
        let reply = "HTTP/1.1 201 Created\r\nContent-Length: 4\r\nConnection: close\r\n\r\nhola";
        c.write_all(reply.as_bytes()).await.unwrap();
        String::from_utf8(text).unwrap()
    });

    let key = "inventada-secreta-123";
    let mut call = EdgeCall {
        name: "saluda".into(),
        when: When::Cron {
            expression: "1 seconds".into(),
        },
        url,
        body: "{\"a\": \"it's\"}".into(),
        secret: "llave d'prueba".into(),
        key: key.into(),
        accepted: String::new(),
    };
    let (c, sql) = answer(s.schedule_call(&call, None).await.unwrap());
    assert!(!sql.contains(key) && sql.contains("•••"), "{sql}");
    let done = s.schedule_call(&call, Some(&c)).await.unwrap();
    assert!(matches!(done, JobDone::Done));
    let wait = std::time::Duration::from_secs(60);
    let heard = tokio::time::timeout(wait, heard).await.unwrap().unwrap();
    assert!(heard.contains(&format!("Bearer {key}")), "{heard}");
    assert!(heard.contains("it's"), "{heard}");

    let mut catalog = s.catalog().await.unwrap();
    let found = job(&mut catalog, "saluda").await.unwrap();
    assert!(!found.command.contains(key), "{}", found.command);
    let mut responses = vec![];
    for _ in 0..40 {
        responses = catalog.edge_responses().await.unwrap();
        if responses.iter().any(|r| r.content == "hola") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    let ok = responses.iter().find(|r| r.content == "hola").unwrap();
    assert_eq!(ok.status.as_deref(), Some("201"));
    assert!(!catalog.job_runs(&found).await.unwrap().is_empty());
    let status = catalog.edge_status().await.unwrap();
    assert!(status.vault && status.secrets.contains(&"llave d'prueba".into()));

    // El secreto que ya existe se reutiliza sin escribir la llave, pero no se pisa.
    call.name = "otra".into();
    assert!(s.schedule_call(&call, None).await.is_err());
    call.key.clear();
    answer(s.schedule_call(&call, None).await.unwrap());
    call.url = "http://ejemplo.invalid".into();
    assert!(s.schedule_call(&call, None).await.is_err());

    // Sin Vault la llave queda legible: hay que aceptarlo por escrito.
    run(&mut s, "DROP EXTENSION supabase_vault CASCADE").await;
    call.url = "https://ejemplo.invalid/f".into();
    call.key = key.into();
    let error = s.schedule_call(&call, None).await.unwrap_err().to_string();
    assert!(error.contains(PLAIN) && !error.contains(key), "{error}");
    call.accepted = PLAIN.into();
    let (c, sql) = answer(s.schedule_call(&call, None).await.unwrap());
    assert!(!sql.contains(key), "{sql}");
    s.schedule_call(&call, Some(&c)).await.unwrap();
    let open = job(&mut catalog, "otra").await.unwrap();
    assert!(open.command.contains(key));
    change(&mut s, JobChange::Delete { job: open }).await;
    run(&mut s, "CREATE EXTENSION supabase_vault CASCADE").await;

    change(&mut s, JobChange::Delete { job: found }).await;
    run(
        &mut s,
        "DELETE FROM vault.secrets WHERE name = 'llave d''prueba'",
    )
    .await;
}
