//! MongoDB de verdad: `scripts/mongo-server.sh`.

use balam_core::{
    Cluster, Confirmation, Error, Execution, Guard, Mongo, Server, Tls, TlsMode,
    mongo_db::{Doc, Edit, MongoSession, Reply},
    ssh::no_prompts,
};

const OPEN: Guard = Guard {
    read_only: false,
    critical: false,
};
const LOCKED: Guard = Guard {
    read_only: true,
    critical: true,
};

fn target(port: u16, mode: TlsMode) -> Option<Mongo> {
    let dir = std::env::var("BALAM_TEST_MONGO").ok()?;
    Some(Mongo {
        server: Server {
            host: "localhost".into(),
            port,
            user: "ana".into(),
            database: String::new(),
            tls: Tls {
                mode,
                ca: Some(format!("{dir}/ca.crt")),
                ..Tls::default()
            },
            timeout_secs: 8,
            ssh: None,
        },
        cluster: Cluster::default(),
    })
}

async fn open(t: &Mongo, guard: Guard) -> balam_core::Result<MongoSession> {
    MongoSession::open(t, "balam", None, &no_prompts(), guard).await
}

fn confirm(q: &Execution, typed: &str) -> Confirmation {
    let q = serde_json::to_value(q).unwrap();
    serde_json::from_value(serde_json::json!({ "token": q["token"], "typed": typed })).unwrap()
}

async fn run(s: &mut MongoSession, db: &str, line: &str) -> (Vec<Doc>, Option<u64>) {
    let reply = match s
        .run(db, line, None)
        .await
        .unwrap_or_else(|e| panic!("{line}: {e}"))
    {
        Reply::Question(q) => s.run(db, line, Some(&confirm(&q, ""))).await.unwrap(),
        page => page,
    };
    match reply {
        Reply::Page { docs, next } => (docs, next),
        Reply::Question(_) => panic!("{line}"),
    }
}

fn texts(docs: &[Doc]) -> Vec<&str> {
    docs.iter().map(|d| d.text.as_deref().unwrap()).collect()
}

#[tokio::test]
async fn explore_query_and_edit() {
    let Some(t) = target(57017, TlsMode::Disabled) else {
        return;
    };
    let mut s = open(&t, OPEN).await.unwrap();
    assert!(!s.encrypted() && s.note().is_none());
    let db = "balam_uno";
    run(&mut s, db, "db.dropDatabase()").await;

    let text = r#"{ _id: ObjectId("65a000000000000000000001"), n: 5, largo: NumberLong("5"), doble: 5.0,
        precio: NumberDecimal("1.50"), visto: ISODate("2026-01-02T03:04:05.678Z"), lista: [{ a: 1 }] }"#;
    let insert = Edit::Insert { text: text.into() };
    assert!(s.edit(db, "aves", &insert, None).await.unwrap().is_none());
    assert!(
        s.edit(db, "aves", &insert, None)
            .await
            .unwrap_err()
            .to_string()
            .contains("duplicate key")
    );

    // Cambiar un campo conserva el tipo de los demás, según el propio servidor.
    let find = "db.aves.find({})";
    let (docs, next) = run(&mut s, db, find).await;
    assert!(next.is_none());
    let old = docs[0].text.clone().unwrap();
    let replace = Edit::Replace {
        old: old.clone(),
        text: old.replace("n: 5", "n: 6"),
    };
    assert!(s.edit(db, "aves", &replace, None).await.unwrap().is_none());
    let kinds = "db.aves.aggregate([{$project: {_id: 0, t: [{$type: '$_id'}, {$type: '$n'}, {$type: '$largo'}, \
        {$type: '$doble'}, {$type: '$precio'}, {$type: '$visto'}]}}])";
    let (docs, _) = run(&mut s, db, kinds).await;
    let flat = texts(&docs)[0].split_whitespace().collect::<String>();
    assert_eq!(
        flat,
        r#"{t:["objectId","int","long","double","decimal","date"]}"#
    );

    // Quien leyó la versión vieja no pisa ni borra la nueva. Borrar siempre pregunta.
    let error = s.edit(db, "aves", &replace, None).await.unwrap_err();
    assert!(error.to_string().contains("cambió"), "{error}");
    let stale = Edit::Delete { old: old.clone() };
    let q = s.edit(db, "aves", &stale, None).await.unwrap().unwrap();
    let error = s
        .edit(db, "aves", &stale, Some(&confirm(&q, "")))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("cambió"), "{error}");
    let other_id = Edit::Replace {
        text: old.replace("0001", "0002"),
        old,
    };
    assert!(s.edit(db, "aves", &other_id, None).await.is_err());
    let (docs, _) = run(&mut s, db, find).await;
    let now = docs[0].text.clone().unwrap();
    assert!(now.contains("n: 6"), "{now}");
    let delete = Edit::Delete { old: now };
    let q = s.edit(db, "aves", &delete, None).await.unwrap().unwrap();
    assert_eq!(run(&mut s, db, find).await.0.len(), 1);
    assert!(
        s.edit(db, "aves", &delete, Some(&confirm(&q, "")))
            .await
            .unwrap()
            .is_none()
    );
    assert!(run(&mut s, db, find).await.0.is_empty());

    // Páginas: ningún documento se salta ni se repite.
    let many: Vec<_> = (0..120).map(|i| format!("{{_id: {i}}}")).collect();
    run(
        &mut s,
        db,
        &format!("db.muchos.insertMany([{}])", many.join(",")),
    )
    .await;
    let (mut docs, mut next) = run(&mut s, db, "db.muchos.find().sort({_id: 1})").await;
    let first = next.unwrap();
    while let Some(id) = next {
        let Reply::Page {
            docs: more,
            next: after,
        } = s.more(id).await.unwrap()
        else {
            panic!()
        };
        docs.extend(more);
        next = after;
    }
    assert_eq!(docs.len(), 120);
    assert!(texts(&docs)[119].contains("119"));
    assert!(s.more(first).await.is_err());
    assert_eq!(
        run(&mut s, db, "db.muchos.find().limit(7)").await.0.len(),
        7
    );

    // Un documento enorme se anuncia, pero no se puede editar.
    let big = format!(
        "db.grande.insertOne({{_id: 1, x: '{}'}})",
        "a".repeat(1_100_000)
    );
    run(&mut s, db, &big).await;
    let (docs, _) = run(&mut s, db, "db.grande.find()").await;
    assert!(docs[0].text.is_none());

    run(&mut s, db, "db.muchos.createIndex({nombre: 1, edad: -1})").await;
    let indexes = s.indexes(db, "muchos").await.unwrap();
    assert!(texts(&indexes)[1].contains("nombre_1_edad_-1"));
    run(
        &mut s,
        db,
        "db.createCollection('vista', {viewOn: 'muchos', pipeline: []})",
    )
    .await;
    let all = s.collections(db).await.unwrap();
    let seen: Vec<_> = all.iter().map(|c| (c.name.as_str(), c.view)).collect();
    assert!(
        seen.contains(&("vista", true)) && seen.contains(&("muchos", false)),
        "{seen:?}"
    );
    assert!(s.databases().await.unwrap().contains(&db.to_owned()));

    // Una escritura que el servidor rechaza a medias no se anuncia como hecha.
    let partial = s
        .run(
            db,
            "db.muchos.insertMany([{_id: 500}, {_id: 1}, {_id: 501}])",
            None,
        )
        .await;
    let error = partial.unwrap_err().to_string();
    assert!(
        error.contains("duplicate key") && error.ends_with("procesaron: 1."),
        "{error}"
    );
    run(&mut s, db, "db.dropDatabase()").await;
}

#[tokio::test]
async fn read_only_blocks_every_write() {
    let Some(t) = target(57017, TlsMode::Disabled) else {
        return;
    };
    let db = "balam_dos";
    let mut writer = open(&t, OPEN).await.unwrap();
    run(&mut writer, db, "db.dropDatabase()").await;
    run(&mut writer, db, "db.a.insertOne({_id: 1})").await;
    let mut s = open(&t, LOCKED).await.unwrap();

    // Cada comando del servidor que no es una lectura conocida queda bloqueado.
    let (docs, _) = run(&mut s, db, "{ listCommands: 1 }").await;
    let reply = balam_core::mongo_text::parse_document(texts(&docs)[0]).unwrap();
    let names: Vec<_> = reply
        .get_document("commands")
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert!(names.len() > 100, "{}", names.len());
    let reads = [
        "aggregate",
        "buildInfo",
        "collStats",
        "connectionStatus",
        "count",
        "dbStats",
        "distinct",
        "explain",
        "find",
        "hello",
        "listCollections",
        "listCommands",
        "listDatabases",
        "listIndexes",
        "ping",
        "serverStatus",
    ];
    for name in names.iter().filter(|n| !reads.contains(&n.as_str())) {
        assert!(
            s.run(db, &format!("{{ '{name}': 'a' }}"), None)
                .await
                .is_err(),
            "{name}"
        );
    }
    for line in [
        "db.a.aggregate([{$out: 'b'}])",
        "db.a.aggregate([{$merge: 'b'}])",
        "db.a.aggregate([{$match: {}}, {$merge: {into: 'b'}}])",
        "db.a.deleteMany({})",
        "db.a.find({$where: 'sleep(1)'})",
    ] {
        assert!(
            matches!(s.run(db, line, None).await, Err(Error::ReadOnly)),
            "{line}"
        );
    }
    let delete = Edit::Delete {
        old: "{_id: 1}".into(),
    };
    assert!(matches!(
        s.edit(db, "a", &delete, None).await,
        Err(Error::ReadOnly)
    ));
    let all = s.collections(db).await.unwrap();
    assert_eq!(all.len(), 1);

    // Para escribir hay que decir dónde, y lo destructivo pide el nombre de la base.
    assert!(matches!(s.allow_writes(db), Err(Error::WrongName)));
    s.allow_writes("localhost:57017").unwrap();
    let line = "db.a.deleteMany({})";
    let Reply::Question(q) = s.run(db, line, None).await.unwrap() else {
        panic!("debe preguntar")
    };
    assert!(s.run(db, line, Some(&confirm(&q, "otra"))).await.is_err());
    let Reply::Question(q) = s.run(db, line, None).await.unwrap() else {
        panic!("debe preguntar")
    };
    // La confirmación de una base no vale para otra.
    let elsewhere = s
        .run("balam_tres", line, Some(&confirm(&q, db)))
        .await
        .unwrap();
    assert!(matches!(elsewhere, Reply::Question(_)));
    assert_eq!(run(&mut writer, db, "db.a.find()").await.0.len(), 1);
    run(&mut writer, db, "db.dropDatabase()").await;
}

#[tokio::test]
async fn verifies_the_certificate() {
    let Some(good) = target(57018, TlsMode::VerifyFull) else {
        return;
    };
    let mut s = open(&good, OPEN).await.unwrap();
    assert!(s.encrypted());
    run(&mut s, "admin", "{ ping: 1 }").await;
    let fails = async |t: &Mongo| {
        open(t, OPEN)
            .await
            .err()
            .expect("no debía entrar")
            .to_string()
    };
    let wrong = |mode| target(57019, mode).unwrap();
    let error = fails(&wrong(TlsMode::VerifyFull)).await;
    assert!(error.contains("pertenece a otro servidor"), "{error}");
    assert!(
        open(&wrong(TlsMode::VerifyCa), OPEN)
            .await
            .unwrap()
            .encrypted()
    );
    let stranger = |mode| {
        let mut t = target(57018, mode).unwrap();
        t.server.tls.ca = t.server.tls.ca.map(|p| p.replace("ca.crt", "other.crt"));
        t
    };
    fails(&stranger(TlsMode::VerifyCa)).await;
    assert!(open(&stranger(TlsMode::Required), OPEN).await.is_ok());
    // Ningún modo con TLS baja a sin cifrar.
    for mode in [TlsMode::Preferred, TlsMode::Required] {
        fails(&target(57017, mode).unwrap()).await;
    }
    fails(&target(57018, TlsMode::Disabled).unwrap()).await;
    let wrong = MongoSession::open(&good, "mala", None, &no_prompts(), OPEN).await;
    let error = wrong.err().unwrap().to_string();
    assert!(error.contains("rechazó el usuario"), "{error}");
}

#[tokio::test]
async fn finds_the_primary() {
    let Some(mut t) = target(57022, TlsMode::Disabled) else {
        return;
    };
    t.server.host = "127.0.0.1".into();
    t.server.user = String::new();
    // El nodo indicado es el secundario, y otro de la lista está apagado.
    t.cluster.others = vec!["127.0.0.1:1".into()];
    let mut s = open(&t, OPEN).await.unwrap();
    assert_eq!((s.name().as_str(), s.note()), ("127.0.0.1:57021", None));
    run(&mut s, "balam_rs", "db.a.insertOne({})").await;
    run(&mut s, "balam_rs", "db.dropDatabase()").await;
    t.server.port = 1;
    let error = open(&t, OPEN).await.err().unwrap().to_string();
    assert!(error.contains("VPN"), "{error}");
}

/// Registros públicos que MongoDB mantiene para probar drivers; apuntan a esta máquina.
#[tokio::test]
async fn reads_srv_records() {
    if std::env::var("BALAM_TEST_SRV").is_err() {
        return;
    }
    let mut t = target(57017, TlsMode::Disabled).unwrap();
    t.cluster.srv = true;
    t.server.host = "test1.test.build.10gen.cc".into();
    // Llegó a los nodos del DNS: en esos puertos no hay nadie.
    let error = open(&t, OPEN).await.err().unwrap().to_string();
    assert!(error.contains("No se pudo abrir la conexión"), "{error}");
    t.server.host = "no-existe.test.build.10gen.cc".into();
    let error = open(&t, OPEN).await.err().unwrap().to_string();
    assert!(error.contains("SRV"), "{error}");
}
