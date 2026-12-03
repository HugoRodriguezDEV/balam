//! Respaldos automáticos, con un llavero falso.

use std::{collections::HashMap, path::Path, sync::Mutex};

use balam_core::{
    Result, Server, Target, Tls,
    auto::{self, Keep, Os, Plan, Step},
    profiles::{Environment, Profile, Secrets, Store},
};

type Make = fn(Server) -> Target;

#[derive(Default)]
struct Fake(Mutex<HashMap<String, String>>);

impl Secrets for Fake {
    fn get(&self, id: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(id).cloned())
    }
    fn set(&self, id: &str, password: &str) -> Result<()> {
        self.0.lock().unwrap().insert(id.into(), password.into());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<()> {
        self.0.lock().unwrap().remove(id);
        Ok(())
    }
}

fn plan(id: &str, dir: &Path) -> Plan {
    Plan {
        profile: id.into(),
        dir: dir.into(),
        hour: 3,
        minute: 0,
        keep: Keep::Count(1),
        tools: std::env::var("BALAM_TEST_TOOLS").ok().map(Into::into),
        since: 0,
    }
}

fn profile(id: &str, target: Target) -> Profile {
    Profile {
        id: id.into(),
        name: format!("Perfil {id}"),
        environment: Environment::Local,
        target: target.into(),
        read_only: true,
        critical: true,
        history: false,
        allow_plain: false,
        supabase: None,
        team: None,
    }
}

#[tokio::test]
async fn backs_up_and_records_failures() {
    if std::env::var("BALAM_TEST_TOOLS").is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut store =
        Store::open(dir.path().join("profiles.json"), Box::new(Fake::default())).unwrap();
    let engines: [(Make, &str, &str); 2] = [
        (Target::Postgres, "BALAM_TEST_PG_PORT", "pg-1"),
        (Target::Mysql, "BALAM_TEST_MYSQL_PORT", "my-1"),
    ];
    for (make, var, id) in engines {
        let Some(port) = std::env::var(var).ok().and_then(|p| p.parse().ok()) else {
            continue;
        };
        let target = make(Server {
            host: "127.0.0.1".into(),
            port,
            user: "balam".into(),
            database: "balam".into(),
            tls: Tls::default(),
            timeout_secs: 10,
            ssh: None,
        });
        let out = tempfile::tempdir().unwrap();
        store
            .save(profile(id, target.clone()), Some("balam"))
            .unwrap();
        auto::save(dir.path(), &plan(id, out.path())).unwrap();
        for _ in 0..2 {
            let path = auto::run(dir.path(), &store, &format!("Perfil {id}"))
                .await
                .unwrap();
            assert!(std::fs::metadata(path).unwrap().len() > 0);
            tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        }
        let files = || std::fs::read_dir(out.path()).unwrap().count();
        assert_eq!(files(), 1);
        // Un fallo se anota, y no borra el respaldo que hay.
        store.save(profile(id, target), Some("mala")).unwrap();
        assert!(auto::run(dir.path(), &store, id).await.is_err());
        assert_eq!(files(), 1);
        let all = auto::statuses(dir.path(), auto::now()).unwrap();
        let mine = all.iter().find(|s| s.plan.profile == id).unwrap();
        assert!(mine.problem.is_some() && !mine.last.as_ref().unwrap().ok);
        auto::forget(dir.path(), id).unwrap();
    }
}

/// Registra un timer de verdad: solo en una máquina desechable.
#[test]
fn registers_a_timer() {
    if std::env::var("BALAM_TEST_SYSTEMD").is_err() {
        return;
    }
    let home = std::env::var("HOME").unwrap();
    let home = Path::new(&home);
    let out = tempfile::tempdir().unwrap();
    let plan = plan("prueba-1", out.path());
    let steps = auto::install(Os::Linux, home, "", "/bin/echo", &plan).unwrap();
    assert!(matches!(steps[0], Step::Write(..)));
    auto::apply(&steps).unwrap();
    let systemctl = |args: &[&str]| {
        let out = std::process::Command::new("systemctl")
            .arg("--user")
            .args(args)
            .output();
        let out = out.unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    assert!(systemctl(&["is-active", "balam-backup-prueba-1.timer"]).0);
    assert!(systemctl(&["start", "balam-backup-prueba-1.service"]).0);
    auto::apply(&auto::uninstall(Os::Linux, home, "", "prueba-1").unwrap()).unwrap();
    assert!(!systemctl(&["is-active", "balam-backup-prueba-1.timer"]).0);
    assert!(
        !home
            .join(".config/systemd/user/balam-backup-prueba-1.timer")
            .exists()
    );
}
