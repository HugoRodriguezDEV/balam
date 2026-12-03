//! Redis de verdad: `scripts/redis-server.sh`. La base 5 es la de esta prueba.

use balam_core::{
    Confirmation, Error, Execution, Guard, Server, Tls, TlsMode,
    redis_db::{Bytes, Content, Edit, Edited, RedisSession, Reply},
    ssh::no_prompts,
};

const OPEN: Guard = Guard {
    read_only: false,
    critical: false,
};

fn server(port: u16, mode: TlsMode) -> Option<Server> {
    let dir = std::env::var("BALAM_TEST_REDIS").ok()?;
    Some(Server {
        host: "localhost".into(),
        port,
        user: "ana".into(),
        database: "5".into(),
        tls: Tls {
            mode,
            ca: Some(format!("{dir}/ca.crt")),
            cert: None,
            key: None,
        },
        timeout_secs: 5,
        ssh: None,
    })
}

async fn open(s: &Server, guard: Guard) -> balam_core::Result<RedisSession> {
    RedisSession::open(s, "balam", None, &no_prompts(), guard).await
}

fn t(text: &str) -> Bytes {
    Bytes::Text(text.into())
}

fn confirm(q: Execution, typed: &str) -> Confirmation {
    let q = serde_json::to_value(q).unwrap();
    serde_json::from_value(serde_json::json!({ "token": q["token"], "typed": typed })).unwrap()
}

async fn run(s: &mut RedisSession, line: &str) -> String {
    let reply = match s
        .run(line, None)
        .await
        .unwrap_or_else(|e| panic!("{line}: {e}"))
    {
        Reply::Question(q) => s.run(line, Some(&confirm(q, ""))).await.unwrap(),
        answer => answer,
    };
    match reply {
        Reply::Answer { text } => text,
        Reply::Question(_) => panic!("{line}"),
    }
}

async fn edit(s: &mut RedisSession, key: &str, edit: Edit) -> balam_core::Result<()> {
    match s.edit(&t(key), &edit, None).await? {
        Edited::Done => Ok(()),
        Edited::Question(q) => s
            .edit(&t(key), &edit, Some(&confirm(q, "")))
            .await
            .map(drop),
    }
}

async fn read(s: &mut RedisSession, key: &str) -> Content {
    s.read(&t(key), None).await.unwrap()
}

fn values(c: &Content) -> Vec<Bytes> {
    c.items.iter().map(|i| i.value.clone()).collect()
}

#[tokio::test]
async fn explore_and_edit() {
    let Some(server) = server(56379, TlsMode::Disabled) else {
        return;
    };
    let mut s = open(&server, OPEN).await.unwrap();
    assert!(!s.encrypted());
    run(&mut s, "FLUSHDB").await;

    // Editar conserva el TTL, y una edición vieja no pisa a otra.
    run(&mut s, "SET texto uno PX 500000").await;
    let set = |old: Option<&str>, value: &str| Edit::SetString {
        old: old.map(t),
        value: t(value),
    };
    edit(&mut s, "texto", set(Some("uno"), "dos"))
        .await
        .unwrap();
    let c = read(&mut s, "texto").await;
    assert_eq!(values(&c), [t("dos")]);
    assert!(c.ttl.is_some_and(|ms| ms > 400_000));
    let error = edit(&mut s, "texto", set(Some("uno"), "tres"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("cambió"), "{error}");
    assert!(edit(&mut s, "texto", set(None, "x")).await.is_err());
    edit(&mut s, "texto", Edit::Ttl { ms: None }).await.unwrap();
    assert_eq!(read(&mut s, "texto").await.ttl, None);
    assert!(
        edit(&mut s, "texto", Edit::Ttl { ms: Some(0) })
            .await
            .is_err()
    );

    // Binario sin pérdida.
    run(&mut s, r#"SET bin "\xff\x00""#).await;
    assert_eq!(
        values(&read(&mut s, "bin").await),
        [Bytes::Hex { hex: "ff00".into() }]
    );

    run(&mut s, "HSET h a 1 b 2").await;
    run(&mut s, "PEXPIRE h 500000").await;
    let field = |old: Option<&str>, value: &str| Edit::SetField {
        field: t("a"),
        old: old.map(t),
        value: t(value),
    };
    edit(&mut s, "h", field(Some("1"), "9")).await.unwrap();
    assert!(edit(&mut s, "h", field(None, "0")).await.is_err());
    edit(&mut s, "h", Edit::DeleteField { field: t("b") })
        .await
        .unwrap();
    assert!(
        edit(&mut s, "h", Edit::DeleteField { field: t("b") })
            .await
            .is_err()
    );
    let c = read(&mut s, "h").await;
    assert_eq!((values(&c), c.size), (vec![t("9")], 1));
    assert!(c.ttl.is_some());

    // En una lista con repetidos solo se borra la posición elegida.
    run(&mut s, "RPUSH l x y x").await;
    let delete = |index, old: &str| Edit::DeleteAt { index, old: t(old) };
    assert!(edit(&mut s, "l", delete(2, "y")).await.is_err());
    edit(&mut s, "l", delete(2, "x")).await.unwrap();
    let at = Edit::SetAt {
        index: 1,
        old: t("y"),
        value: t("z"),
    };
    edit(&mut s, "l", at).await.unwrap();
    let push = Edit::Push {
        value: t("p"),
        front: true,
    };
    edit(&mut s, "l", push).await.unwrap();
    assert_eq!(values(&read(&mut s, "l").await), [t("p"), t("x"), t("z")]);

    edit(&mut s, "c", Edit::Add { value: t("uno") })
        .await
        .unwrap();
    assert!(
        edit(&mut s, "c", Edit::Add { value: t("uno") })
            .await
            .is_err()
    );
    assert_eq!(read(&mut s, "c").await.kind, "set");
    let score = Edit::Score {
        value: t("m"),
        score: 1.5,
    };
    edit(&mut s, "z", score).await.unwrap();
    let z = read(&mut s, "z").await;
    assert_eq!(
        (&z.items[0].at, &z.items[0].value),
        (&Some(t("1.5")), &t("m"))
    );
    let entry = Edit::AddEntry {
        fields: vec![(t("campo"), t("valor"))],
    };
    edit(&mut s, "s", entry).await.unwrap();
    let stream = read(&mut s, "s").await;
    let Some(Bytes::Text(id)) = stream.items[0].at.clone() else {
        panic!()
    };
    edit(&mut s, "s", Edit::DeleteEntry { id }).await.unwrap();
    assert_eq!(read(&mut s, "s").await.size, 0);
    edit(&mut s, "z", Edit::Unscore { value: t("m") })
        .await
        .unwrap();
    edit(&mut s, "c", Edit::DeleteKey).await.unwrap();

    // Páginas de una lista larga y recorrido completo con SCAN.
    for i in 0..5 {
        let many: Vec<_> = (0..100).map(|n| format!("{}", i * 100 + n)).collect();
        run(&mut s, &format!("RPUSH larga {}", many.join(" "))).await;
        let pairs: Vec<_> = (0..300).map(|n| format!("k:{i}:{n} v")).collect();
        run(&mut s, &format!("MSET {}", pairs.join(" "))).await;
    }
    let (mut seen, mut from) = (0, None::<String>);
    loop {
        let c = s.read(&t("larga"), from.as_deref()).await.unwrap();
        seen += c.items.len();
        from = c.next;
        if from.is_none() {
            break;
        }
    }
    assert_eq!(seen, 500);
    let (mut found, mut cursor) = (std::collections::HashSet::new(), "0".to_owned());
    loop {
        let page = s.keys("k:*", &cursor).await.unwrap();
        found.extend(page.keys.into_iter().map(|k| format!("{:?}", k.key)));
        cursor = page.cursor;
        if cursor == "0" {
            break;
        }
    }
    assert_eq!(found.len(), 1500);
    assert!(
        s.databases()
            .await
            .unwrap()
            .iter()
            .any(|(db, n)| *db == 5 && *n > 1500)
    );
    assert!(
        run(&mut s, "LRANGE l 0 -1")
            .await
            .starts_with("1) \"p\"\n2) \"x\"")
    );
    run(&mut s, "FLUSHDB").await;
}

#[tokio::test]
async fn read_only_blocks_every_write() {
    let Some(mut server) = server(56379, TlsMode::Disabled) else {
        return;
    };
    server.database = "6".into();
    let mut writer = open(&server, OPEN).await.unwrap();
    run(&mut writer, "FLUSHDB").await;
    run(&mut writer, "SET a 1").await;
    let guard = Guard {
        read_only: true,
        critical: true,
    };
    let mut s = open(&server, guard).await.unwrap();
    // Todo lo que el servidor marca como escritura o administración debe quedar bloqueado.
    let all = run(&mut s, "COMMAND LIST").await;
    let names: Vec<_> = all
        .split('"')
        .filter(|w| w.chars().all(|c| c.is_alphanumeric() || "-_.".contains(c)) && !w.is_empty())
        .collect();
    assert!(names.len() > 200, "{}", names.len());
    let mut checked = 0;
    for name in names {
        let info = run(&mut s, &format!("COMMAND INFO {name}")).await;
        if !["write", "admin", "noscript", "dangerous"]
            .iter()
            .any(|f| info.contains(&format!(" {f}\n")) || info.contains(&format!("@{f}")))
        {
            continue;
        }
        let reads = ["role", "info", "lastsave", "sort_ro"];
        if reads.contains(&name) {
            continue;
        }
        checked += 1;
        let line = format!("{name} a a a");
        assert!(s.run(&line, None).await.is_err(), "{name}");
    }
    assert!(checked > 100, "{checked}");
    for line in [
        "set a 2",
        "flushall",
        "eval \"return 1\" 0",
        "config get *",
        "inventado a",
        "keys *",
    ] {
        assert!(s.run(line, None).await.is_err(), "{line}");
    }
    assert!(matches!(
        s.edit(&t("a"), &Edit::DeleteKey, None).await,
        Err(Error::ReadOnly)
    ));
    assert_eq!(run(&mut writer, "GET a").await, "\"1\"");

    // Para escribir hay que decir dónde; lo destructivo pide el nombre otra vez.
    assert!(matches!(s.allow_writes("6"), Err(Error::WrongName)));
    s.allow_writes("localhost/6").unwrap();
    let Reply::Question(q) = s.run("FLUSHDB", None).await.unwrap() else {
        panic!("debe preguntar")
    };
    assert!(s.run("FLUSHDB", Some(&confirm(q, "otra"))).await.is_err());
    assert_eq!(run(&mut writer, "GET a").await, "\"1\"");
}

#[tokio::test]
async fn verifies_the_certificate() {
    let Some(good) = server(56380, TlsMode::VerifyFull) else {
        return;
    };
    let mut s = open(&good, OPEN).await.unwrap();
    assert!(s.encrypted());
    run(&mut s, "PING").await;
    // El otro servidor tiene una CA conocida y un nombre ajeno.
    let wrong = |mode| server(56381, mode).unwrap();
    let error = open(&wrong(TlsMode::VerifyFull), OPEN).await.err().unwrap();
    assert!(
        error.to_string().contains("pertenece a otro servidor"),
        "{error}"
    );
    assert!(
        open(&wrong(TlsMode::VerifyCa), OPEN)
            .await
            .unwrap()
            .encrypted()
    );
    let stranger = |mode| {
        let mut s = server(56380, mode).unwrap();
        s.tls.ca = s.tls.ca.map(|p| p.replace("ca.crt", "other.crt"));
        s
    };
    assert!(open(&stranger(TlsMode::VerifyCa), OPEN).await.is_err());
    assert!(
        open(&stranger(TlsMode::Required), OPEN)
            .await
            .unwrap()
            .encrypted()
    );
    // Ningún modo con TLS baja a sin cifrar.
    for mode in [TlsMode::Preferred, TlsMode::Required] {
        assert!(open(&server(56379, mode).unwrap(), OPEN).await.is_err());
    }
    let wrong = RedisSession::open(&good, "mala", None, &no_prompts(), OPEN).await;
    assert!(wrong.is_err());
}
