//! Usuarios, roles y permisos. Ninguna vista previa lleva una contraseña.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{
    Confirmation, Engine, Error, Execution, Result, Risk, Session, TxState,
    catalog::{Catalog, literal, quote},
    grid::{TableRef, table_name},
    jobs::{cell, other},
    session::begin,
};

const HIDDEN: &str = "•••";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Principal {
    pub name: String,
    /// Solo MySQL: desde dónde entra. Los roles de MariaDB no tienen.
    pub host: Option<String>,
    pub role: bool,
    /// Puede todo: los permisos sueltos no lo limitan.
    pub admin: bool,
    /// Directos. Los heredados salen en `access`.
    pub member_of: Vec<String>,
    /// Es la sesión actual o un rol que tiene: quitarle algo puede dejarte fuera.
    pub mine: bool,
    /// Del motor: no se toca desde aquí.
    pub system: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Principals {
    pub list: Vec<Principal>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Access {
    /// «Servidor», «Base x», «Esquema x» o la tabla.
    pub object: String,
    pub privilege: String,
    /// «Directo», el rol del que lo hereda, «Dueño» o «PUBLIC».
    pub origin: String,
    pub denied: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Effective {
    pub list: Vec<Access>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Read,
    Write,
    Admin,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "on", rename_all = "lowercase")]
pub enum Scope {
    Database,
    Schema { schema: String },
    Table { table: TableRef },
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum UserChange {
    Create {
        name: String,
        #[serde(default)]
        host: String,
        role: bool,
        #[serde(default)]
        password: String,
    },
    Password {
        who: Principal,
        password: String,
    },
    Drop {
        who: Principal,
    },
    Member {
        who: Principal,
        role: Principal,
        grant: bool,
    },
    Access {
        who: Principal,
        scope: Scope,
        level: Level,
        grant: bool,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum UserDone {
    Done,
    #[serde(untagged)]
    Question(Execution),
}

fn account(name: &str, host: Option<&str>) -> String {
    let lit = |s: &str| literal(s, Engine::Mysql);
    match host {
        Some(host) => format!("{}@{}", lit(name), lit(host)),
        None => lit(name),
    }
}

impl Principal {
    fn sql(&self, e: Engine) -> String {
        match e {
            Engine::Mysql => account(&self.name, self.host.as_deref()),
            _ => quote(&self.name, e),
        }
    }

    fn label(&self) -> String {
        match &self.host {
            Some(h) => format!("{}@{h}", self.name),
            None => self.name.clone(),
        }
    }
}

/// Una línea de `SHOW GRANTS`: permisos sobre un objeto, o un rol.
#[derive(Debug, PartialEq)]
enum Grant {
    On(String, String),
    Role(String, Option<String>),
}

/// Lee un nombre entre comillas, o sin ellas, y devuelve lo que sigue.
fn name(text: &str) -> Option<(String, &str)> {
    let q = text.chars().next()?;
    if !matches!(q, '`' | '\'' | '"') {
        let end = text.find(['@', ' ', ',']).unwrap_or(text.len());
        return Some((text[..end].to_owned(), &text[end..]));
    }
    let (mut out, mut rest) = (String::new(), &text[1..]);
    loop {
        let i = rest.find(q)?;
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        match rest.strip_prefix(q) {
            Some(more) => {
                out.push(q);
                rest = more;
            }
            None => return Some((out, rest)),
        }
    }
}

fn user(text: &str) -> Option<(String, Option<String>, &str)> {
    let (user, rest) = name(text)?;
    match rest.strip_prefix('@') {
        Some(rest) => {
            let (host, rest) = name(rest)?;
            Some((user, Some(host), rest))
        }
        None => Some((user, None, rest)),
    }
}

fn grantee(line: &str) -> Option<String> {
    let at = line.rfind(" TO ").map(|i| i + 4);
    let at = at.or_else(|| line.rfind(" FROM ").map(|i| i + 6))?;
    name(&line[at..]).map(|(name, _)| name)
}

fn parse_grant(line: &str) -> Vec<Grant> {
    let Some(rest) = line.strip_prefix("GRANT ") else {
        return vec![];
    };
    // Un rol empieza con comillas; un permiso, con su nombre.
    if rest.starts_with(['`', '\'', '"']) {
        let (mut out, mut rest) = (Vec::new(), rest);
        while let Some((name, host, more)) = user(rest) {
            out.push(Grant::Role(name, host));
            match more.trim_start().strip_prefix(',') {
                Some(more) => rest = more.trim_start(),
                None => break,
            }
        }
        return out;
    }
    let Some((privileges, rest)) = rest.split_once(" ON ") else {
        return vec![];
    };
    let on = rest.rfind(" TO ").map_or(rest, |i| &rest[..i]);
    let grantable = if line.ends_with("WITH GRANT OPTION") {
        ", y puede darlos a otros"
    } else {
        ""
    };
    vec![Grant::On(on.to_owned(), format!("{privileges}{grantable}"))]
}

impl Catalog {
    async fn mariadb(&mut self) -> Result<bool> {
        let r = self.rows("SELECT VERSION()").await?;
        Ok(cell(&r[0], 0).contains("MariaDB"))
    }

    async fn pg16(&mut self) -> Result<bool> {
        let version = self.rows("SHOW server_version_num").await?;
        Ok(cell(&version[0], 0)
            .parse()
            .is_ok_and(|v: u32| v >= 160_000))
    }

    pub async fn principals(&mut self) -> Result<Principals> {
        match self.engine() {
            Engine::Postgres => self.pg_roles().await,
            Engine::Mysql => self.mysql_users().await,
            Engine::Mssql => self.mssql_users().await,
            Engine::Sqlite => Err(other(
                "SQLite no tiene usuarios: los permisos son los del archivo.",
            )),
        }
    }

    async fn pg_roles(&mut self) -> Result<Principals> {
        // Desde PostgreSQL 16, quien crea un rol lo administra sin heredarlo ni poder usarlo.
        let uses = if self.pg16().await? {
            "(pg_has_role(current_user, r.oid, 'USAGE') OR pg_has_role(current_user, r.oid, 'SET'))"
        } else {
            "pg_has_role(current_user, r.oid, 'MEMBER')"
        };
        let sql = "SELECT r.rolname, r.rolcanlogin, r.rolsuper, \
            ARRAY(SELECT m.rolname FROM pg_auth_members a JOIN pg_roles m ON m.oid = a.roleid WHERE a.member = r.oid ORDER BY 1)::text[]::text, \
            {uses} AND (NOT (SELECT rolsuper FROM pg_roles WHERE rolname = current_user) OR r.rolname = current_user \
              OR EXISTS (SELECT 1 FROM pg_auth_members a WHERE a.roleid = r.oid AND a.member = (SELECT oid FROM pg_roles WHERE rolname = current_user))), \
            r.rolname LIKE 'pg\\_%' OR r.oid = 10, \
            (SELECT COALESCE(json_agg(m.rolname ORDER BY m.rolname), '[]') FROM pg_auth_members a JOIN pg_roles m ON m.oid = a.roleid WHERE a.member = r.oid)::text \
            FROM pg_roles r ORDER BY 1"
            .replace("{uses}", uses);
        let yes = |v: &Option<String>| v.as_deref() == Some("t");
        let mut out = Principals::default();
        for r in self.rows(&sql).await? {
            out.list.push(Principal {
                name: cell(&r, 0),
                host: None,
                role: !yes(&r[1]),
                admin: yes(&r[2]),
                member_of: serde_json::from_str(&cell(&r, 6))?,
                mine: yes(&r[4]),
                system: yes(&r[5]),
            });
        }
        out.notes
            .push("Los usuarios y roles son de todo el servidor, no solo de esta base.".into());
        Ok(out)
    }

    async fn mysql_grants(&mut self, name: &str, host: Option<&str>) -> Result<Vec<Grant>> {
        let who = account(name, host);
        let rows = self.rows(&format!("SHOW GRANTS FOR {who}")).await?;
        // MariaDB añade los permisos de los roles que tiene un rol.
        let lines = rows.iter().map(|r| cell(r, 0));
        let own = lines.filter(|l| grantee(l).is_some_and(|g| g == name));
        Ok(own.flat_map(|l| parse_grant(&l)).collect())
    }

    async fn mysql_users(&mut self) -> Result<Principals> {
        let mut out = Principals::default();
        let mariadb = self.mariadb().await?;
        let me = cell(&self.rows("SELECT CURRENT_USER()").await?[0], 0);
        let sql = if mariadb {
            "SELECT user, host, is_role = 'Y', super_priv = 'Y', user IN ('mariadb.sys', 'root') FROM mysql.user ORDER BY 1, 2"
        } else {
            // En MySQL un rol es una cuenta bloqueada y sin contraseña.
            "SELECT user, host, account_locked = 'Y' AND authentication_string = '', super_priv = 'Y', \
             user LIKE 'mysql.%' OR user = 'root' FROM mysql.user ORDER BY 1, 2"
        };
        let Ok(rows) = self.rows(sql).await else {
            let (name, host) = me.rsplit_once('@').unwrap_or((&me, "%"));
            out.list.push(Principal {
                name: name.into(),
                host: Some(host.into()),
                mine: true,
                ..Principal::default()
            });
            out.notes.push(
                "Solo ves tu usuario. Para ver los demás necesitas SELECT en la base mysql.".into(),
            );
            return Ok(out);
        };
        for r in rows {
            let role = cell(&r, 2) == "1";
            let mut p = Principal {
                name: cell(&r, 0),
                host: (!(role && mariadb)).then(|| cell(&r, 1)),
                role,
                admin: cell(&r, 3) == "1",
                system: cell(&r, 4) == "1",
                ..Principal::default()
            };
            p.mine = p.label() == me;
            // Una cuenta rota no debe impedir ver las demás.
            let grants = self.mysql_grants(&p.name, p.host.as_deref()).await;
            for g in grants.unwrap_or_default() {
                if let Grant::Role(name, host) = g {
                    p.member_of.push(match host {
                        Some(h) if !mariadb => format!("{name}@{h}"),
                        _ => name,
                    });
                }
            }
            out.list.push(p);
        }
        let mut mine: HashSet<String> = HashSet::new();
        let mut todo: Vec<String> = out
            .list
            .iter()
            .filter(|p| p.mine)
            .map(Principal::label)
            .collect();
        while let Some(label) = todo.pop() {
            if mine.insert(label.clone()) {
                let found = out.list.iter().find(|p| p.label() == label);
                todo.extend(found.iter().flat_map(|p| p.member_of.clone()));
            }
        }
        for p in &mut out.list {
            p.mine = mine.contains(&p.label());
        }
        Ok(out)
    }

    async fn mssql_users(&mut self) -> Result<Principals> {
        let sql = "SELECT p.name, IIF(p.type = 'R', 1, 0), IIF(p.name IN ('db_owner', 'dbo'), 1, 0), \
            (SELECT r.name FROM sys.database_role_members m JOIN sys.database_principals r ON r.principal_id = m.role_principal_id \
              WHERE m.member_principal_id = p.principal_id ORDER BY r.name FOR JSON PATH), \
            IIF(p.principal_id = DATABASE_PRINCIPAL_ID() OR (p.type = 'R' AND p.name <> 'public' AND IS_ROLEMEMBER(p.name) = 1), 1, 0), \
            IIF(p.is_fixed_role = 1 OR p.principal_id < 5 OR p.name = 'public', 1, 0) \
            FROM sys.database_principals p WHERE p.type IN ('S', 'U', 'G', 'E', 'X', 'R') ORDER BY 1";
        #[derive(Deserialize)]
        struct Name {
            name: String,
        }
        let mut out = Principals::default();
        for r in self.rows(sql).await? {
            let roles: Vec<Name> = match &r[3] {
                Some(json) => serde_json::from_str(json)?,
                None => vec![],
            };
            let one = |i: usize| cell(&r, i) == "1";
            out.list.push(Principal {
                name: cell(&r, 0),
                host: None,
                role: one(1),
                admin: one(2),
                member_of: roles.into_iter().map(|r| r.name).collect(),
                mine: one(4),
                system: one(5),
            });
        }
        out.notes.push(
            "Son los usuarios de esta base. El inicio de sesión con el que entran es del servidor."
                .into(),
        );
        Ok(out)
    }

    /// Todo lo que puede hacer, con su origen. Solo lo de esta base y lo del servidor.
    pub async fn access(&mut self, who: &Principal) -> Result<Effective> {
        match self.engine() {
            Engine::Postgres => self.pg_access(who).await,
            Engine::Mysql => self.mysql_access(who).await,
            Engine::Mssql => self.mssql_access(who).await,
            Engine::Sqlite => Err(other("SQLite no tiene usuarios.")),
        }
    }

    async fn pg_access(&mut self, who: &Principal) -> Result<Effective> {
        let me = literal(&who.name, Engine::Postgres);
        let sql = format!(
            "WITH o AS ( \
               SELECT 1 AS n, 'Base ' || datname AS object, datdba AS owner, COALESCE(datacl, acldefault('d', datdba)) AS acl \
                 FROM pg_database WHERE datname = current_database() \
               UNION ALL SELECT 2, 'Esquema ' || nspname, nspowner, COALESCE(nspacl, acldefault('n', nspowner)) \
                 FROM pg_namespace WHERE nspname !~ '^pg_' AND nspname <> 'information_schema' \
               UNION ALL SELECT 3, n.nspname || '.' || c.relname, c.relowner, \
                 COALESCE(c.relacl, acldefault(CASE c.relkind WHEN 'S' THEN 's'::\"char\" ELSE 'r'::\"char\" END, c.relowner)) \
                 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S') AND n.nspname !~ '^pg_' AND n.nspname <> 'information_schema'), \
             a AS (SELECT o.n, o.object, o.owner, x.grantee, x.privilege_type AS p, x.is_grantable AS g FROM o, aclexplode(o.acl) x) \
             SELECT object, string_agg(DISTINCT p || CASE WHEN g AND grantee <> owner THEN ' (puede darlo)' ELSE '' END, ', '), \
               CASE WHEN grantee = 0 THEN 'PUBLIC' WHEN grantee = u.oid AND owner = u.oid THEN 'Dueño' WHEN grantee = u.oid THEN 'Directo' \
                 WHEN grantee = owner THEN 'Dueño: ' || r.rolname ELSE r.rolname END \
             FROM a CROSS JOIN (SELECT oid FROM pg_roles WHERE rolname = {me}) u LEFT JOIN pg_roles r ON r.oid = a.grantee \
             WHERE a.grantee = 0 OR a.grantee = u.oid \
               OR EXISTS (WITH RECURSIVE m AS (SELECT roleid, inherit_option AS i FROM pg_auth_members WHERE member = u.oid \
                    UNION SELECT x.roleid, m.i AND x.inherit_option FROM pg_auth_members x JOIN m ON x.member = m.roleid) \
                  SELECT 1 FROM m WHERE m.roleid = a.grantee AND m.i) \
             GROUP BY a.n, object, 3 ORDER BY a.n, object, 3"
        );
        // Antes de PostgreSQL 16 la herencia se decide por usuario, no por membresía.
        let old = sql
            .replace("inherit_option AS i", "true AS i")
            .replace(
                "m.i AND x.inherit_option",
                "m.i AND (SELECT rolinherit FROM pg_roles WHERE oid = x.member)",
            )
            .replace(
                "AND m.i)",
                "AND m.i AND (SELECT rolinherit FROM pg_roles WHERE oid = u.oid))",
            );
        let recent = self.pg16().await?;
        let mut out = Effective::default();
        for r in self.rows(if recent { &sql } else { &old }).await? {
            out.list.push(Access {
                object: cell(&r, 0),
                privilege: cell(&r, 1),
                origin: cell(&r, 2),
                denied: false,
            });
        }
        if who.admin {
            out.notes
                .push("Es superusuario: puede todo, aunque no aparezca aquí.".into());
        }
        out.notes.push("No incluye permisos de una sola columna, funciones ni políticas de filas, que pueden ampliar o limitar lo que ves.".into());
        Ok(out)
    }

    async fn mysql_access(&mut self, who: &Principal) -> Result<Effective> {
        let mut out = Effective::default();
        let mariadb = self.mariadb().await?;
        let mut seen = HashSet::new();
        let mut todo = vec![(who.name.clone(), who.host.clone(), "Directo".to_owned())];
        while let Some((name, host, origin)) = todo.pop() {
            if !seen.insert((name.clone(), host.clone())) {
                continue;
            }
            for g in self.mysql_grants(&name, host.as_deref()).await? {
                match g {
                    // «Sin permisos»: solo puede entrar.
                    Grant::On(_, privilege) if privilege == "USAGE" => {}
                    Grant::On(on, privilege) => out.list.push(Access {
                        object: match on.as_str() {
                            "*.*" => "Servidor".into(),
                            on => on.replace('`', "").trim_end_matches(".*").to_owned(),
                        },
                        privilege,
                        origin: origin.clone(),
                        denied: false,
                    }),
                    Grant::Role(name, host) => {
                        todo.push((name.clone(), host.filter(|_| !mariadb), name));
                    }
                }
            }
        }
        if !who.member_of.is_empty() {
            out.notes.push("Los permisos de un rol solo cuentan cuando la sesión lo activa: con SET ROLE o como rol por omisión. Al dar el primero, Balam lo deja por omisión.".into());
        }
        Ok(out)
    }

    async fn mssql_access(&mut self, who: &Principal) -> Result<Effective> {
        let sql = format!(
            "WITH m AS (SELECT principal_id, CAST(NULL AS sysname) AS origin FROM sys.database_principals WHERE name = {} \
               UNION ALL SELECT r.principal_id, r.name FROM m JOIN sys.database_role_members x ON x.member_principal_id = m.principal_id \
               JOIN sys.database_principals r ON r.principal_id = x.role_principal_id) \
             SELECT CASE p.class WHEN 0 THEN 'Base ' + DB_NAME() WHEN 3 THEN 'Esquema ' + SCHEMA_NAME(p.major_id) \
                 WHEN 1 THEN OBJECT_SCHEMA_NAME(p.major_id) + '.' + OBJECT_NAME(p.major_id) + IIF(p.minor_id > 0, '.' + COL_NAME(p.major_id, p.minor_id), '') \
                 ELSE p.class_desc END, p.permission_name + IIF(p.state = 'W', ' (puede darlo)', ''), \
               COALESCE(m.origin, 'Directo'), IIF(p.state = 'D', 1, 0), p.class \
             FROM (SELECT DISTINCT * FROM m UNION SELECT 0, 'public') m JOIN sys.database_permissions p ON p.grantee_principal_id = m.principal_id \
             WHERE p.major_id >= 0 \
             UNION ALL SELECT 'Base ' + DB_NAME(), CASE m.origin WHEN 'db_owner' THEN 'Todo' WHEN 'db_datareader' THEN 'SELECT en todas las tablas' \
               WHEN 'db_datawriter' THEN 'INSERT, UPDATE y DELETE en todas las tablas' WHEN 'db_ddladmin' THEN 'Cambiar la estructura' \
               WHEN 'db_securityadmin' THEN 'Administrar roles y permisos' WHEN 'db_accessadmin' THEN 'Administrar usuarios' \
               WHEN 'db_backupoperator' THEN 'Respaldar' WHEN 'db_denydatareader' THEN 'SELECT en todas las tablas' \
               ELSE 'INSERT, UPDATE y DELETE en todas las tablas' END, m.origin, IIF(m.origin LIKE 'db_deny%', 1, 0), -1 \
             FROM (SELECT DISTINCT * FROM m) m JOIN sys.database_principals r ON r.principal_id = m.principal_id WHERE r.is_fixed_role = 1 AND m.origin IS NOT NULL \
             ORDER BY 5, 1, 2",
            literal(&who.name, Engine::Mssql)
        );
        let mut out = Effective::default();
        for r in self.rows(&sql).await? {
            out.list.push(Access {
                object: cell(&r, 0),
                privilege: cell(&r, 1),
                origin: cell(&r, 2),
                denied: cell(&r, 3) == "1",
            });
        }
        if who.name == "dbo" {
            out.notes.push("Es el dueño de la base: puede todo.".into());
        }
        out.notes.push("Una negación gana a cualquier permiso, salvo para db_owner y administradores. No incluye los roles del servidor: un sysadmin puede todo.".into());
        Ok(out)
    }
}

/// Las sentencias. Donde iría una contraseña, `secret`.
fn statements(
    e: Engine,
    change: &UserChange,
    database: &str,
    schemas: &[String],
    secret: &str,
) -> Result<Vec<String>> {
    let pass = literal(secret, e);
    Ok(match change {
        UserChange::Create {
            name,
            host,
            role,
            password,
        } => {
            let name = name.trim();
            if name.is_empty() {
                return Err(other("Escribe un nombre."));
            }
            if !role && password.is_empty() && e != Engine::Mssql {
                return Err(other("Escribe una contraseña."));
            }
            let id = quote(name, e);
            match (e, role) {
                (Engine::Postgres, true) => vec![format!("CREATE ROLE {id} NOLOGIN")],
                (Engine::Postgres, false) => {
                    vec![format!("CREATE ROLE {id} LOGIN PASSWORD {pass}")]
                }
                (Engine::Mysql, true) => vec![format!("CREATE ROLE {}", account(name, None))],
                (Engine::Mysql, false) => {
                    let host = match host.trim() {
                        "" => "%",
                        h => h,
                    };
                    vec![format!(
                        "CREATE USER {} IDENTIFIED BY {pass}",
                        account(name, Some(host))
                    )]
                }
                (_, true) => vec![format!("CREATE ROLE {id}")],
                // Sin contraseña, el inicio de sesión ya existe.
                (_, false) if password.is_empty() => {
                    vec![format!("CREATE USER {id} FOR LOGIN {id}")]
                }
                (_, false) => vec![
                    format!(
                        "CREATE LOGIN {id} WITH PASSWORD = {pass}, DEFAULT_DATABASE = {}",
                        quote(database, e)
                    ),
                    format!("CREATE USER {id} FOR LOGIN {id}"),
                ],
            }
        }
        UserChange::Password { who, password } => {
            if password.is_empty() {
                return Err(other("Escribe una contraseña."));
            }
            let id = who.sql(e);
            vec![match e {
                Engine::Postgres => format!("ALTER ROLE {id} PASSWORD {pass}"),
                Engine::Mysql => format!("ALTER USER {id} IDENTIFIED BY {pass}"),
                _ => format!("ALTER LOGIN {id} WITH PASSWORD = {pass}"),
            }]
        }
        UserChange::Drop { who } => {
            let kind = match (e, who.role) {
                (Engine::Postgres, _) | (_, true) => "ROLE",
                _ => "USER",
            };
            vec![format!("DROP {kind} {}", who.sql(e))]
        }
        UserChange::Member { who, role, grant } => {
            let (who, role) = (who.sql(e), role.sql(e));
            match (e, grant) {
                (Engine::Mssql, true) => vec![format!("ALTER ROLE {role} ADD MEMBER {who}")],
                (Engine::Mssql, false) => vec![format!("ALTER ROLE {role} DROP MEMBER {who}")],
                (_, true) => vec![format!("GRANT {role} TO {who}")],
                (_, false) => vec![format!("REVOKE {role} FROM {who}")],
            }
        }
        UserChange::Access {
            who,
            scope,
            level,
            grant,
        } => access(e, &who.sql(e), scope, *level, *grant, database, schemas),
    })
}

fn access(
    e: Engine,
    who: &str,
    scope: &Scope,
    level: Level,
    grant: bool,
    database: &str,
    schemas: &[String],
) -> Vec<String> {
    let (verb, to) = if grant {
        ("GRANT", "TO")
    } else {
        ("REVOKE", "FROM")
    };
    // Quitar la escritura conserva la lectura.
    let rights = match (level, grant, e) {
        (Level::Read, _, _) => "SELECT",
        (Level::Write, true, _) => "SELECT, INSERT, UPDATE, DELETE",
        (Level::Write, false, _) => "INSERT, UPDATE, DELETE",
        (Level::Admin, _, Engine::Mssql) => "CONTROL",
        (Level::Admin, _, _) => "ALL PRIVILEGES",
    };
    let one = |rights: &str, on: &str| format!("{verb} {rights} ON {on} {to} {who}");
    match e {
        Engine::Postgres => {
            let schema = |s: &String| {
                let id = quote(s, e);
                let mut out = Vec::new();
                match (level, grant) {
                    (Level::Admin, _) => out.push(one("ALL PRIVILEGES", &format!("SCHEMA {id}"))),
                    (_, true) => out.push(one("USAGE", &format!("SCHEMA {id}"))),
                    _ => {}
                }
                out.push(one(rights, &format!("ALL TABLES IN SCHEMA {id}")));
                let sequences = format!("ALL SEQUENCES IN SCHEMA {id}");
                match level {
                    Level::Read => {}
                    Level::Write => out.push(one("USAGE", &sequences)),
                    Level::Admin => out.push(one("ALL PRIVILEGES", &sequences)),
                }
                out
            };
            match scope {
                Scope::Database => {
                    let base = format!("DATABASE {}", quote(database, e));
                    let mut out = match (level, grant) {
                        (Level::Admin, _) => vec![one("ALL PRIVILEGES", &base)],
                        (_, true) => vec![one("CONNECT", &base)],
                        _ => vec![],
                    };
                    out.extend(schemas.iter().flat_map(schema));
                    out
                }
                Scope::Schema { schema: s } => schema(s),
                Scope::Table { table } => {
                    let mut out = Vec::new();
                    if grant {
                        out.push(one("USAGE", &format!("SCHEMA {}", quote(&table.schema, e))));
                    }
                    out.push(one(rights, &format!("TABLE {}", table_name(table, e))));
                    out
                }
            }
        }
        Engine::Mysql => {
            // En el nombre de la base, `_` y `%` son comodines: alcanzarían a otras.
            let base = |s: &str| {
                let s = s
                    .replace('\\', "\\\\")
                    .replace('_', "\\_")
                    .replace('%', "\\%");
                quote(&s, e)
            };
            vec![match scope {
                Scope::Table { table } => one(rights, &table_name(table, e)),
                Scope::Schema { schema } => one(rights, &format!("{}.*", base(schema))),
                Scope::Database => one(rights, &format!("{}.*", base(database))),
            }]
        }
        _ => match scope {
            Scope::Database => {
                let roles: &[&str] = match (level, grant) {
                    (Level::Read, _) => &["db_datareader"],
                    (Level::Write, true) => &["db_datareader", "db_datawriter"],
                    (Level::Write, false) => &["db_datawriter"],
                    (Level::Admin, _) => &["db_owner"],
                };
                let verb = if grant { "ADD" } else { "DROP" };
                let all = roles.iter();
                all.map(|r| format!("ALTER ROLE {r} {verb} MEMBER {who}"))
                    .collect()
            }
            Scope::Schema { schema } => {
                vec![one(rights, &format!("SCHEMA::{}", quote(schema, e)))]
            }
            Scope::Table { table } => {
                vec![one(rights, &format!("OBJECT::{}", table_name(table, e)))]
            }
        },
    }
}

/// PostgreSQL contesta solo con un aviso si no tienes derecho a dar o quitar algo. Lista los
/// objetos en los que el cambio no quedó hecho.
fn unmet(change: &UserChange, database: &str, schemas: &[String]) -> Option<String> {
    let e = Engine::Postgres;
    let lit = |s: &str| literal(s, e);
    let (who, scope, level, grant) = match change {
        UserChange::Access {
            who,
            scope,
            level,
            grant,
        } => (lit(&who.name), scope, *level, *grant),
        UserChange::Member {
            who,
            role,
            grant: false,
        } => {
            return Some(format!(
                "SELECT 'el rol ' || r.rolname FROM pg_auth_members m JOIN pg_roles r ON r.oid = m.roleid \
                 JOIN pg_roles u ON u.oid = m.member WHERE r.rolname = {} AND u.rolname = {}",
                lit(&role.name),
                lit(&who.name)
            ));
        }
        _ => return None,
    };
    let rights: &[&str] = match (level, grant) {
        (Level::Read, _) => &["SELECT"],
        (Level::Write, true) => &["SELECT", "INSERT", "UPDATE", "DELETE"],
        (Level::Write, false) => &["INSERT", "UPDATE", "DELETE"],
        (Level::Admin, _) => &[
            "SELECT",
            "INSERT",
            "UPDATE",
            "DELETE",
            "TRUNCATE",
            "REFERENCES",
            "TRIGGER",
        ],
    };
    let rights: Vec<_> = rights.iter().map(|r| format!("({})", lit(r))).collect();
    let rights = rights.join(", ");
    let (names, table) = match scope {
        Scope::Database => (schemas.to_vec(), None),
        Scope::Schema { schema } => (vec![schema.clone()], None),
        Scope::Table { table } => (vec![table.schema.clone()], Some(&table.name)),
    };
    let names: Vec<_> = names.iter().map(|s| lit(s)).collect();
    // Sin esquemas no hay nada que comprobar en ellos.
    let names = if names.is_empty() {
        "NULL".into()
    } else {
        names.join(", ")
    };
    let only = table.map_or(String::new(), |t| format!(" AND c.relname = {}", lit(t)));
    // Al dar cuenta lo efectivo; al quitar, que no quede nada directo.
    let held = |acl: &str, right: &str| {
        format!(
            "EXISTS (SELECT 1 FROM aclexplode({acl}) x JOIN pg_roles u ON u.oid = x.grantee \
             WHERE u.rolname = {who} AND x.privilege_type = {right})"
        )
    };
    let table_test = if grant {
        format!("NOT has_table_privilege({who}, c.oid, p.v)")
    } else {
        held("c.relacl", "p.v")
    };
    let mut parts = vec![format!(
        "SELECT DISTINCT n.nspname || '.' || c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         CROSS JOIN (VALUES {rights}) p(v) WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') AND n.nspname IN ({names}){only} AND {table_test}"
    )];
    let whole = level == Level::Admin && table.is_none();
    let schema_test = match (grant, whole) {
        (true, true) => Some(format!(
            "NOT (has_schema_privilege({who}, n.oid, 'USAGE') AND has_schema_privilege({who}, n.oid, 'CREATE'))"
        )),
        (true, false) => Some(format!("NOT has_schema_privilege({who}, n.oid, 'USAGE')")),
        (false, true) => Some(format!(
            "({} OR {})",
            held("n.nspacl", "'USAGE'"),
            held("n.nspacl", "'CREATE'")
        )),
        _ => None,
    };
    if let Some(test) = schema_test {
        parts.push(format!(
            "SELECT 'esquema ' || n.nspname FROM pg_namespace n WHERE n.nspname IN ({names}) AND {test}"
        ));
    }
    // Las secuencias, donde el cambio las toca.
    let sequences: &[&str] = match (level, table.is_none()) {
        (_, false) | (Level::Read, _) => &[],
        (Level::Write, _) => &["USAGE"],
        (Level::Admin, _) => &["USAGE", "SELECT", "UPDATE"],
    };
    if !sequences.is_empty() {
        let list: Vec<_> = sequences.iter().map(|r| format!("({})", lit(r))).collect();
        let test = if grant {
            // Falla con lo que no es secuencia, y PostgreSQL no garantiza el orden de los filtros.
            format!(
                "CASE WHEN c.relkind = 'S' THEN NOT has_sequence_privilege({who}, c.oid, p.v) ELSE false END"
            )
        } else {
            held("c.relacl", "p.v")
        };
        parts.push(format!(
            "SELECT DISTINCT 'secuencia ' || n.nspname || '.' || c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             CROSS JOIN (VALUES {}) p(v) WHERE c.relkind = 'S' AND n.nspname IN ({names}) AND {test}",
            list.join(", ")
        ));
    }
    if matches!(scope, Scope::Database) && (grant || whole) {
        let rights = if whole {
            ["CONNECT", "CREATE"]
        } else {
            ["CONNECT", "CONNECT"]
        };
        let tests: Vec<_> = rights
            .iter()
            .map(|right| {
                if grant {
                    format!("NOT has_database_privilege({who}, d.oid, '{right}')")
                } else {
                    held("d.datacl", &lit(right))
                }
            })
            .collect();
        parts.push(format!(
            "SELECT 'base ' || d.datname FROM pg_database d WHERE d.datname = {} AND ({})",
            lit(database),
            tests.join(" OR ")
        ));
    }
    Some(parts.join(" UNION ALL "))
}

impl UserChange {
    /// A quién le quita algo, si lo hace.
    fn loses(&self) -> Option<&Principal> {
        match self {
            Self::Drop { who }
            | Self::Member {
                who, grant: false, ..
            }
            | Self::Access {
                who, grant: false, ..
            } => Some(who),
            _ => None,
        }
    }

    fn secret(&self) -> &str {
        match self {
            Self::Create { password, .. } | Self::Password { password, .. } => password,
            _ => "",
        }
    }
}

impl Session {
    /// Cambia un usuario, un rol o sus permisos. Siempre pregunta, con el SQL exacto salvo la
    /// contraseña. `accepted`: el nombre, escrito, para quitarse algo a uno mismo.
    pub async fn change_user(
        &mut self,
        change: &UserChange,
        accepted: &str,
        confirmation: Option<&Confirmation>,
    ) -> Result<UserDone> {
        let e = self.target().engine();
        if self.transaction().state != TxState::None {
            return Err(other(
                "Termina la transacción abierta antes de cambiar permisos.",
            ));
        }
        let mut catalog = self.catalog().await?;
        let found = catalog.principals().await;
        let schemas = match e {
            Engine::Postgres => {
                catalog
                    .rows("SELECT nspname FROM pg_namespace WHERE nspname !~ '^pg_' AND nspname <> 'information_schema' ORDER BY 1")
                    .await
            }
            _ => Ok(vec![]),
        };
        let mariadb = e == Engine::Mysql && catalog.mariadb().await.unwrap_or(false);
        let _ = catalog.close().await;
        let list = found?.list;
        let schemas: Vec<String> = schemas?.iter().map(|r| cell(r, 0)).collect();

        if let Some(who) = change.loses() {
            // Lo que diga la interfaz no basta: se busca otra vez en el servidor.
            let mine = list
                .iter()
                .any(|p| p.mine && p.name == who.name && p.host == who.host);
            if mine && accepted != who.label() {
                return Err(other(format!(
                    "{0} es tu usuario o un rol que usas: puedes perder el acceso. Para aceptarlo escribe {0}.",
                    who.label()
                )));
            }
        }
        if let UserChange::Drop { who } | UserChange::Password { who, .. } = change {
            let system = list
                .iter()
                .any(|p| p.system && p.name == who.name && p.host == who.host);
            if system {
                return Err(other(format!(
                    "{} es del motor: no se cambia desde aquí.",
                    who.label()
                )));
            }
        }
        let database = self.target().database_name();
        let secret = change.secret();
        let build = |secret: &str| statements(e, change, &database, &schemas, secret);
        let (mut real, mut preview) = (build(secret)?, build(HIDDEN)?);
        if let UserChange::Member {
            who,
            role,
            grant: true,
        } = change
        {
            // En MySQL un rol no cuenta hasta activarlo. Si ya tiene otros, se respeta su elección.
            let first = list.iter().any(|p| {
                p.name == who.name && p.host == who.host && !p.role && p.member_of.is_empty()
            });
            if e == Engine::Mysql && first {
                let word = if mariadb { "FOR" } else { "TO" };
                let sql = format!("SET DEFAULT ROLE {} {word} {}", role.sql(e), who.sql(e));
                real.push(sql.clone());
                preview.push(sql);
            }
        }
        let preview: Vec<_> = preview.iter().map(|s| format!("{s};")).collect();
        let risk = match change {
            UserChange::Drop { .. } => Risk::Destructive,
            _ if change.loses().is_some() => Risk::Destructive,
            _ => Risk::Write,
        };
        if let Some(q) = self.gate(risk, false, true, &preview.join("\n"), confirmation)? {
            return Ok(UserDone::Question(q));
        }
        // MySQL confirma cada sentencia por su cuenta.
        let together = e != Engine::Mysql;
        let check = match e {
            Engine::Postgres => unmet(change, &database, &schemas),
            _ => None,
        };
        let work = async {
            if together {
                self.conn.run(begin(e)).await?;
            }
            for sql in &real {
                self.conn.run(sql).await?;
            }
            if let Some(sql) = check {
                let left = self.conn.run(&sql).await?.rows;
                if !left.is_empty() {
                    let names: Vec<_> = left.iter().take(5).map(|r| cell(r, 0)).collect();
                    let more = if left.len() > 5 { ", …" } else { "" };
                    return Err(other(format!(
                        "No se cambió nada: el servidor no hizo el cambio en {}{more}. \
                         Solo puede hacerlo su dueño, quien dio el permiso o un superusuario.",
                        names.join(", ")
                    )));
                }
            }
            if together {
                self.conn.run("COMMIT").await?;
            }
            Ok::<_, Error>(())
        }
        .await;
        if work.is_err() && together {
            let _ = self.conn.run("ROLLBACK").await;
        }
        // Quitarse el acceso a uno mismo puede cerrar la sesión: el cambio ya se hizo.
        let _ = self.probe().await;
        match work {
            Ok(()) => Ok(UserDone::Done),
            Err(error) if !secret.is_empty() && error.to_string().contains(secret) => {
                Err(other(error.to_string().replace(secret, HIDDEN)))
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_grants() {
        let one = |s: &str| parse_grant(s).pop().unwrap();
        assert_eq!(
            one("GRANT SELECT, INSERT ON `a b`.* TO `ana`@`%` WITH GRANT OPTION"),
            Grant::On(
                "`a b`.*".into(),
                "SELECT, INSERT, y puede darlos a otros".into()
            )
        );
        assert_eq!(
            parse_grant("GRANT `lec``tor`@`%`,`otro`@`h` TO `ana`@`%`"),
            [
                Grant::Role("lec`tor".into(), Some("%".into())),
                Grant::Role("otro".into(), Some("h".into()))
            ]
        );
        assert_eq!(
            one("GRANT `lector` TO `ana`@`%`"),
            Grant::Role("lector".into(), None)
        );
        let line = "GRANT USAGE ON *.* TO `a`@`%` IDENTIFIED BY PASSWORD '*AB'";
        assert_eq!(grantee(line).as_deref(), Some("a"));
        assert!(parse_grant("SET DEFAULT ROLE `x` FOR `a`@`%`").is_empty());
    }

    #[test]
    fn escapes_mysql_wildcards() {
        let sql = access(
            Engine::Mysql,
            "'a'@'%'",
            &Scope::Database,
            Level::Read,
            true,
            "mi_base",
            &[],
        );
        assert_eq!(sql, ["GRANT SELECT ON `mi\\_base`.* TO 'a'@'%'"]);
    }
}
