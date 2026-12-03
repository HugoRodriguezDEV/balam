//! Perfiles y archivos de equipo, con un llavero en memoria.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use balam_core::{
    Error, Place, Result, Server, Target, Tls, TlsMode,
    profiles::{Environment, Keychain, Profile, Secrets, Store},
    sharing,
    ssh::{Auth, Ssh},
};

#[derive(Clone, Default)]
struct Memory(Arc<Mutex<HashMap<String, String>>>);

impl Secrets for Memory {
    fn get(&self, id: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(id).cloned())
    }
    fn set(&self, id: &str, p: &str) -> Result<()> {
        self.0.lock().unwrap().insert(id.into(), p.into());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<()> {
        self.0.lock().unwrap().remove(id);
        Ok(())
    }
}

struct Broken;

impl Secrets for Broken {
    fn get(&self, _: &str) -> Result<Option<String>> {
        Err(Error::Other("sin llavero".into()))
    }
    fn set(&self, _: &str, _: &str) -> Result<()> {
        Err(Error::Other("sin llavero".into()))
    }
    fn delete(&self, _: &str) -> Result<()> {
        Err(Error::Other("sin llavero".into()))
    }
}

fn profile(host: &str) -> Profile {
    Profile {
        id: "p1".into(),
        name: "Selva".into(),
        environment: Environment::Production,
        target: Place::Sql(Target::Postgres(Server {
            host: host.into(),
            port: 5432,
            user: "usuario-inventado".into(),
            database: "selva".into(),
            tls: Tls {
                mode: TlsMode::VerifyFull,
                ca: Some("/ruta/inventada/ca.pem".into()),
                cert: None,
                key: Some("/ruta/inventada/llave.pem".into()),
            },
            timeout_secs: 10,
            ssh: None,
        })),
        read_only: true,
        critical: true,
        history: true,
        allow_plain: false,
        supabase: None,
        team: None,
    }
}

#[test]
fn profiles_persist_without_passwords() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config/profiles.json");
    let keys = Memory::default();
    let mut store = Store::open(&path, Box::new(keys.clone())).unwrap();
    assert!(store.profiles().is_empty());
    let p = profile("db.example.com");
    assert_eq!(
        store.save(p.clone(), Some("secreto-inventado")).unwrap(),
        None
    );

    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains("secreto-inventado") && !text.contains("password"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let mut store = Store::open(&path, Box::new(keys.clone())).unwrap();
    assert_eq!(store.profiles(), std::slice::from_ref(&p));
    assert_eq!(
        store.password(&p).unwrap().as_deref(),
        Some("secreto-inventado")
    );
    // Otro servidor nunca recibe la contraseña guardada.
    assert_eq!(store.password(&profile("otro.example.com")).unwrap(), None);
    store.save(profile("otro.example.com"), None).unwrap();
    assert!(keys.0.lock().unwrap().is_empty());

    store.save(p, Some("x")).unwrap();
    assert_eq!(store.delete("p1").unwrap(), None);
    assert!(keys.0.lock().unwrap().is_empty() && store.profiles().is_empty());
}

#[test]
fn works_without_keychain() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    let mut store = Store::open(&path, Box::new(Broken)).unwrap();
    assert!(
        store
            .save(profile("a"), Some("secreto-inventado"))
            .unwrap()
            .is_some()
    );
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains("secreto-inventado")
    );
    store.save(profile("b"), None).unwrap();
    store.delete("p1").unwrap();
    assert!(store.profiles().is_empty());
}

#[test]
fn newer_file_is_not_touched() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("profiles.json");
    std::fs::write(&path, r#"{"version": 99}"#).unwrap();
    assert!(Store::open(&path, Box::new(Memory::default())).is_err());
}

#[test]
fn team_files() {
    let dir = tempfile::tempdir().unwrap();
    let keys = Memory::default();
    let mut store = Store::open(dir.path().join("a.json"), Box::new(keys.clone())).unwrap();
    let text = sharing::export(&[&profile("db.example.com")]).unwrap();
    for private in ["usuario-inventado", "/ruta/inventada", "password", "key"] {
        assert!(!text.contains(private), "{private}");
    }

    let found = sharing::changes(&store, &text).unwrap();
    assert!(found[0].is_new && store.profiles().is_empty());
    sharing::apply(&mut store, found[0].shared.clone()).unwrap();
    assert!(sharing::changes(&store, &text).unwrap().is_empty());

    // Cada persona pone lo suyo.
    let mut mine = store.get("p1").unwrap().clone();
    let Place::Sql(Target::Postgres(s)) = &mut mine.target else {
        panic!()
    };
    s.user = "ana".into();
    store.save(mine, Some("secreto-inventado")).unwrap();

    let moved = text
        .replace("db.example.com", "malo.example.com")
        .replace("verify-full", "disabled");
    let found = sharing::changes(&store, &moved).unwrap();
    assert!(found[0].server_changed && found[0].weakens && !found[0].is_new);
    assert_eq!(
        store.get("p1").unwrap().target.server().unwrap().host,
        "db.example.com"
    );
    sharing::apply(&mut store, found[0].shared.clone()).unwrap();
    let p = store.get("p1").unwrap().clone();
    assert_eq!(p.target.server().unwrap().user, "ana");
    assert_eq!(store.password(&p).unwrap(), None);
    assert!(keys.0.lock().unwrap().is_empty());

    // Nada fuera de los campos conocidos, ni archivos locales.
    assert!(
        sharing::changes(
            &store,
            &text.replacen("\"name\"", "\"command\": \"x\", \"name\"", 1)
        )
        .is_err()
    );
    assert!(sharing::changes(&store, &text.replace("\"postgres\"", "\"sqlite\"")).is_err());
}

/// Usa el llavero del sistema: solo corre si se pide, para no tocar el de nadie.
#[test]
fn real_keychain() {
    if std::env::var_os("BALAM_TEST_KEYCHAIN").is_none() {
        return;
    }
    let key = "balam-prueba-desechable";
    assert_eq!(Keychain.get(key).unwrap(), None);
    Keychain.set(key, "secreto-inventado").unwrap();
    assert_eq!(
        Keychain.get(key).unwrap().as_deref(),
        Some("secreto-inventado")
    );
    Keychain.delete(key).unwrap();
    Keychain.delete(key).unwrap();
    assert_eq!(Keychain.get(key).unwrap(), None);
}

/// Cada secreto queda atado a su servidor SSH y a su método, y nada de SSH se comparte.
#[test]
fn ssh_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let keys = Memory::default();
    let mut store = Store::open(dir.path().join("p.json"), Box::new(keys.clone())).unwrap();
    let with = |host: &str, auth: Auth| {
        let mut p = profile("10.0.0.5");
        if let Place::Sql(Target::Postgres(s)) = &mut p.target {
            s.ssh = Some(Ssh {
                host: host.into(),
                port: 22,
                user: "persona-inventada".into(),
                auth,
            });
        }
        p
    };
    let a = with("bastion-a", Auth::Password);
    store.save(a.clone(), Some("base")).unwrap();
    store.set_ssh_secret("p1", "puente").unwrap();
    assert_eq!(store.password(&a).unwrap().as_deref(), Some("base"));
    assert_eq!(store.ssh_secret(&a).unwrap().as_deref(), Some("puente"));

    let shared = sharing::export(&[&a]).unwrap();
    assert!(!shared.contains("inventada") && !shared.contains("bastion"));

    // La misma dirección detrás de otro bastión es otro servidor.
    let b = with("bastion-b", Auth::Password);
    assert_eq!(store.password(&b).unwrap(), None);
    assert_eq!(store.ssh_secret(&b).unwrap(), None);
    // Una frase nunca se usa como contraseña, ni al revés.
    let path = "/ruta/inventada".into();
    let key = with("bastion-a", Auth::Key { path });
    assert_eq!(store.ssh_secret(&key).unwrap(), None);

    store.save(b, None).unwrap();
    assert!(
        keys.0.lock().unwrap().is_empty(),
        "se olvidan los anteriores"
    );
}

#[test]
fn production_redis_needs_encryption() {
    let server = serde_json::json!({
        "engine": "redis", "host": "h", "port": 6379, "user": "", "database": "0", "tls": { "mode": "disabled" }
    });
    let mut p = profile("h");
    p.target = serde_json::from_value(server.clone()).unwrap();
    assert!(matches!(p.target, Place::NoSql(_)));
    assert!(p.check_exposure().is_err());
    p.allow_plain = true;
    assert!(p.check_exposure().is_ok());
    p.allow_plain = false;
    p.environment = Environment::Local;
    assert!(p.check_exposure().is_ok());
    // Lo que se guarda conserva el motor.
    let saved = serde_json::to_value(&p.target).unwrap();
    assert_eq!(saved["engine"], "redis");
}

/// Cambiar los nodos es cambiar de servidor: la contraseña guardada no viaja a ellos.
#[test]
fn new_mongo_nodes_forget_the_password() {
    let secrets = Memory::default();
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(
        dir.path().join("p.json"),
        Box::new(Memory(secrets.0.clone())),
    )
    .unwrap();
    let mut p = profile("h");
    p.target = serde_json::from_value(serde_json::json!({
        "engine": "mongo", "host": "h", "port": 27017, "user": "ana", "database": "", "tls": { "mode": "disabled" }
    }))
    .unwrap();
    store.save(p.clone(), Some("secreta")).unwrap();
    assert_eq!(store.password(&p).unwrap().as_deref(), Some("secreta"));
    let text = sharing::export(&[&p]).unwrap();
    assert!(!text.contains("ana") && text.contains("cluster"));
    let moved = text.replace("\"others\": []", "\"others\": [\"ajeno:27017\"]");
    let found = sharing::changes(&store, &moved).unwrap();
    assert!(found[0].server_changed);
    sharing::apply(&mut store, found[0].shared.clone()).unwrap();
    let now = store.get(&p.id).unwrap().clone();
    assert_eq!(now.target.cluster().unwrap().others, ["ajeno:27017"]);
    assert_eq!(store.password(&now).unwrap(), None);
    assert!(secrets.0.lock().unwrap().is_empty());
}

#[test]
fn supabase_token_lives_only_in_the_keychain() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("p.json");
    let keys = Memory::default();
    let mut store = Store::open(&path, Box::new(keys.clone())).unwrap();
    let p = profile("h");
    store.save(p.clone(), None).unwrap();
    let (one, two) = ("a".repeat(20), "b".repeat(20));
    assert!(store.set_supabase(&p.id, Some(("corta", "ficha"))).is_err());
    let now = store.set_supabase(&p.id, Some((&one, "ficha"))).unwrap();
    assert_eq!(
        store.supabase_token(&now).unwrap().as_deref(),
        Some("ficha")
    );
    for text in [
        std::fs::read_to_string(&path).unwrap(),
        sharing::export(&[&now]).unwrap(),
    ] {
        assert!(!text.contains("ficha"), "{text}");
    }
    // Ni el proyecto va en el archivo del equipo, ni un servidor nuevo lo hereda.
    let text = sharing::export(&[&now]).unwrap();
    assert!(!text.contains(&one));
    // Otro proyecto pide otro token, y borrar el perfil lo borra.
    store.set_supabase(&p.id, Some((&two, "otra"))).unwrap();
    assert_eq!(keys.0.lock().unwrap().len(), 1);
    let moved = text.replace("\"host\": \"h\"", "\"host\": \"ajeno\"");
    assert_ne!(moved, text);
    let found = sharing::changes(&store, &moved).unwrap();
    sharing::apply(&mut store, found[0].shared.clone()).unwrap();
    assert_eq!(store.get(&p.id).unwrap().supabase, None);
    assert!(keys.0.lock().unwrap().is_empty());
    store.set_supabase(&p.id, Some((&one, "ficha"))).unwrap();
    store.delete(&p.id).unwrap();
    assert!(keys.0.lock().unwrap().is_empty());

    // Sin llavero no se guarda nada.
    let mut store = Store::open(dir.path().join("q.json"), Box::new(Broken)).unwrap();
    store.save(p.clone(), None).unwrap();
    assert!(store.set_supabase(&p.id, Some((&one, "ficha"))).is_err());
    assert_eq!(store.get(&p.id).unwrap().supabase, None);
}
