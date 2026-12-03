//! Usuarios y permisos. Con `BALAM_TEST_ADMIN`, el usuario `balam` puede crear otros.

use balam_core::{
    Confirmation, Engine, Guard, Server, Session, Target, Tls,
    grid::TableRef,
    users::{Level, Principal, Scope, UserChange, UserDone},
};

const OPEN: Guard = Guard {
    read_only: false,
    critical: false,
};
const PASSWORD: &str = "Inventada-98765";

type Make = fn(Server) -> Target;

fn target(make: Make, var: &str, user: &str) -> Option<Target> {
    let port = std::env::var(var).ok()?.parse().ok()?;
    Some(make(Server {
        host: "127.0.0.1".into(),
        port,
        user: user.into(),
        database: "balam".into(),
        tls: Tls::default(),
        timeout_secs: 10,
        ssh: None,
    }))
}

async fn run(s: &mut Session, sql: &str) -> Vec<Vec<Option<String>>> {
    s.execute_without_policy(sql)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .rows
}

async fn change(s: &mut Session, change: UserChange) {
    // En MariaDB, quien crea un rol queda dentro de él: borrarlo exige escribir el nombre.
    let accepted = match &change {
        UserChange::Drop { who } => who.name.clone(),
        _ => String::new(),
    };
    let UserDone::Question(q) = s.change_user(&change, &accepted, None).await.unwrap() else {
        panic!("debe preguntar siempre");
    };
    let q = serde_json::to_value(q).unwrap();
    let sql = q["sql"].as_str().unwrap();
    assert!(!sql.contains(PASSWORD), "{sql}");
    let c: Confirmation =
        serde_json::from_value(serde_json::json!({ "token": q["token"], "typed": "" })).unwrap();
    let done = s.change_user(&change, &accepted, Some(&c)).await;
    assert!(matches!(done, Ok(UserDone::Done)), "{sql}\n{done:?}");
}

async fn find(s: &Session, name: &str) -> Option<Principal> {
    let mut catalog = s.catalog().await.unwrap();
    let all = catalog.principals().await.unwrap().list;
    catalog.close().await.unwrap();
    all.into_iter().find(|p| p.name == name)
}

#[tokio::test]
async fn create_grant_and_drop() {
    if std::env::var("BALAM_TEST_ADMIN").is_err() {
        return;
    }
    let engines: [(Make, &str); 3] = [
        (Target::Postgres, "BALAM_TEST_PG_PORT"),
        (Target::Mysql, "BALAM_TEST_MYSQL_PORT"),
        (Target::Mssql, "BALAM_TEST_MSSQL_PORT"),
    ];
    for (make, var) in engines {
        let Some(admin) = target(make, var, "balam") else {
            continue;
        };
        let mut s = Session::connect(&admin, "balam", OPEN).await.unwrap();
        let e = s.target().engine();
        run(&mut s, "DROP TABLE IF EXISTS us_datos").await;
        for name in ["balam_ana", "balam_lector"] {
            if let Some(who) = find(&s, name).await {
                if e == Engine::Postgres {
                    run(&mut s, &format!("DROP OWNED BY {name}")).await;
                }
                change(&mut s, UserChange::Drop { who }).await;
            }
        }
        if e == Engine::Mssql {
            run(
                &mut s,
                "IF SUSER_ID('balam_ana') IS NOT NULL DROP LOGIN balam_ana",
            )
            .await;
        }
        run(&mut s, "CREATE TABLE us_datos (id INT PRIMARY KEY)").await;
        let create = |name: &str, role: bool| UserChange::Create {
            name: name.into(),
            host: String::new(),
            role,
            password: if role { String::new() } else { PASSWORD.into() },
        };
        change(&mut s, create("balam_ana", false)).await;
        change(&mut s, create("balam_lector", true)).await;
        let ana = find(&s, "balam_ana").await.unwrap();
        let role = find(&s, "balam_lector").await.unwrap();
        assert!(!ana.role && role.role, "{e:?} {ana:?} {role:?}");

        let table = TableRef {
            schema: match e {
                Engine::Postgres => "public",
                Engine::Mysql => "balam",
                _ => "dbo",
            }
            .into(),
            name: "us_datos".into(),
        };
        let access =
            |who: &Principal, scope: Scope, level: Level, grant: bool| UserChange::Access {
                who: who.clone(),
                scope,
                level,
                grant,
            };
        let one = || Scope::Table {
            table: table.clone(),
        };
        // El rol lee, y la usuaria lo hereda.
        change(&mut s, access(&role, one(), Level::Read, true)).await;
        let member = |grant| UserChange::Member {
            who: ana.clone(),
            role: role.clone(),
            grant,
        };
        change(&mut s, member(true)).await;
        let ana = find(&s, "balam_ana").await.unwrap();
        assert_eq!(ana.member_of.len(), 1, "{e:?} {ana:?}");
        let mut catalog = s.catalog().await.unwrap();
        let found = catalog.access(&ana).await.unwrap().list;
        let from_role = found
            .iter()
            .find(|a| a.object.ends_with("us_datos") && a.origin == "balam_lector")
            .unwrap_or_else(|| panic!("{e:?} {found:#?}"));
        assert!(from_role.privilege.contains("SELECT"), "{e:?}");

        let mut target = admin.clone();
        match &mut target {
            Target::Postgres(x) | Target::Mysql(x) | Target::Mssql(x) => {
                x.user = "balam_ana".into()
            }
            _ => unreachable!(),
        }
        let mut theirs = Session::connect(&target, PASSWORD, OPEN).await.unwrap();
        run(&mut theirs, "SELECT * FROM us_datos").await;
        let insert = "INSERT INTO us_datos VALUES (1)";
        assert!(
            theirs.execute_without_policy(insert).await.is_err(),
            "{e:?}"
        );
        // Escritura directa en toda la base, y luego fuera: la lectura se conserva.
        change(&mut s, access(&ana, Scope::Database, Level::Write, true)).await;
        theirs.close().await.unwrap();
        let mut theirs = Session::connect(&target, PASSWORD, OPEN).await.unwrap();
        run(&mut theirs, insert).await;
        change(&mut s, access(&ana, Scope::Database, Level::Write, false)).await;
        theirs.close().await.unwrap();
        let mut theirs = Session::connect(&target, PASSWORD, OPEN).await.unwrap();
        run(&mut theirs, "SELECT * FROM us_datos").await;
        let again = "INSERT INTO us_datos VALUES (2)";
        assert!(theirs.execute_without_policy(again).await.is_err(), "{e:?}");
        if e != Engine::Mysql {
            let schema = Scope::Schema {
                schema: table.schema.clone(),
            };
            change(&mut s, access(&role, schema, Level::Admin, true)).await;
        }
        theirs.close().await.unwrap();
        change(
            &mut s,
            UserChange::Password {
                who: ana.clone(),
                password: format!("{PASSWORD}b"),
            },
        )
        .await;
        assert!(
            Session::connect(&target, PASSWORD, OPEN).await.is_err(),
            "{e:?}"
        );

        // Quitarse algo a uno mismo exige escribirlo.
        let me = {
            let all = catalog.principals().await.unwrap().list;
            all.into_iter().find(|p| p.mine && !p.role).unwrap()
        };
        let lose = access(&me, Scope::Database, Level::Admin, false);
        let error = s
            .change_user(&lose, "", None)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("perder el acceso"), "{e:?} {error}");
        let label = match &me.host {
            Some(h) => format!("{}@{h}", me.name),
            None => me.name.clone(),
        };
        let asked = s.change_user(&lose, &label, None).await.unwrap();
        assert!(matches!(asked, UserDone::Question(_)));

        change(&mut s, member(false)).await;
        run(&mut s, "DROP TABLE us_datos").await;
        if e == Engine::Postgres {
            run(&mut s, "DROP OWNED BY balam_ana, balam_lector").await;
        }
        for who in [ana, role] {
            change(&mut s, UserChange::Drop { who }).await;
        }
        if e == Engine::Mssql {
            run(&mut s, "DROP LOGIN balam_ana").await;
        }
        assert!(find(&s, "balam_ana").await.is_none(), "{e:?}");
    }
}

/// En Supabase `postgres` no es superusuario, y administra los usuarios que crea sin usarlos.
#[tokio::test]
async fn creating_a_user_is_not_using_it() {
    let Some(mut link) = target(Target::Postgres, "BALAM_TEST_SUPABASE_PORT", "postgres") else {
        return;
    };
    if let Target::Postgres(x) = &mut link {
        x.database = "postgres".into();
    }
    let mut s = Session::connect(&link, "balam", OPEN).await.unwrap();
    run(&mut s, "DROP ROLE IF EXISTS balam_nueva").await;
    let create = UserChange::Create {
        name: "balam_nueva".into(),
        host: String::new(),
        role: false,
        password: PASSWORD.into(),
    };
    change(&mut s, create).await;
    let who = find(&s, "balam_nueva").await.unwrap();
    let me = find(&s, "postgres").await.unwrap();
    assert!(!who.mine && me.mine, "{who:?} {me:?}");

    // `auth` no es de `postgres`: el servidor solo avisa, y no debe pasar por hecho.
    let table = TableRef {
        schema: "auth".into(),
        name: "audit_log_entries".into(),
    };
    for scope in [Scope::Table { table }, Scope::Database] {
        let give = UserChange::Access {
            who: who.clone(),
            scope,
            level: Level::Read,
            grant: true,
        };
        let UserDone::Question(q) = s.change_user(&give, "", None).await.unwrap() else {
            panic!("debe preguntar");
        };
        let q = serde_json::to_value(q).unwrap();
        let c: Confirmation =
            serde_json::from_value(serde_json::json!({ "token": q["token"], "typed": "" }))
                .unwrap();
        let error = s.change_user(&give, "", Some(&c)).await.unwrap_err();
        assert!(error.to_string().contains("No se cambió nada"), "{error}");
    }
    change(&mut s, UserChange::Drop { who }).await;
}
