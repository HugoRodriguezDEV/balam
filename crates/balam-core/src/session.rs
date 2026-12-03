//! Una conexión abierta y sus protecciones.

use std::{sync::Arc, time::Instant};

use serde::{Deserialize, Serialize};

use crate::{
    Engine, Error, Result, Risk, Target,
    conn::{Canceller, Conn, Link, QueryResult},
    policy,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct Guard {
    pub read_only: bool,
    /// Toda escritura pide confirmación.
    pub critical: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Execution {
    Done(QueryResult),
    NeedsConfirmation {
        token: u64,
        risk: Risk,
        /// Si viene, hay que escribir este nombre para confirmar.
        type_name: Option<String>,
        /// La transacción abierta se confirmará sola al ejecutar esto.
        commits: bool,
        sql: String,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct Confirmation {
    pub token: u64,
    #[serde(default)]
    pub typed: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TxState {
    None,
    Open,
    /// PostgreSQL rechaza todo hasta revertir.
    Failed,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Transaction {
    pub state: TxState,
    pub seconds: u64,
    pub manual: bool,
}

/// Las confirmaciones pendientes. La comparten todos los motores, para que las reglas sean una.
#[derive(Default)]
pub(crate) struct Gate {
    pending: Option<(u64, String)>,
    last_token: u64,
}

pub(crate) struct Asked<'a> {
    pub risk: Risk,
    pub commits: bool,
    pub always: bool,
    pub sql: &'a str,
}

impl Gate {
    /// `name`: lo que hay que escribir para confirmar algo destructivo en un entorno crítico.
    pub(crate) fn check(
        &mut self,
        guard: Guard,
        asked: Asked<'_>,
        name: &str,
        confirmation: Option<&Confirmation>,
    ) -> Result<Option<Execution>> {
        let Asked {
            risk,
            commits,
            always,
            sql,
        } = asked;
        if guard.read_only && risk != Risk::Read {
            return Err(Error::ReadOnly);
        }
        let needs = always
            || commits
            || risk >= Risk::Destructive
            || (guard.critical && risk != Risk::Read);
        if !needs {
            return Ok(None);
        }
        let type_name = (guard.critical && risk >= Risk::Destructive).then(|| name.to_owned());
        // `take`: cada confirmación vale una sola vez y solo para este texto.
        let pending = self.pending.take();
        match confirmation {
            Some(c) if pending.is_some_and(|(t, s)| t == c.token && s == sql) => {
                if type_name.is_some_and(|name| name != c.typed) {
                    return Err(Error::WrongName);
                }
                Ok(None)
            }
            _ => {
                self.last_token += 1;
                self.pending = Some((self.last_token, sql.to_owned()));
                Ok(Some(Execution::NeedsConfirmation {
                    token: self.last_token,
                    risk,
                    type_name,
                    commits,
                    sql: sql.to_owned(),
                }))
            }
        }
    }
}

/// Una sola conexión por sesión: así `BEGIN`, `SET` y las tablas temporales
/// siguen vigentes entre una ejecución y la siguiente.
pub struct Session {
    pub(crate) conn: Conn,
    guard: Guard,
    gate: Gate,
    canceller: Arc<Canceller>,
    manual: bool,
    opened: Option<Instant>,
    state: TxState,
    /// Hay un respaldo correcto de toda esta base, hecho en esta conexión.
    pub(crate) backed_up: bool,
}

impl Session {
    pub async fn connect(target: &Target, password: &str, guard: Guard) -> Result<Self> {
        Self::open(&Link::with_tunnel(target, password, None), guard).await
    }

    pub async fn open(link: &Link, guard: Guard) -> Result<Self> {
        let mut conn = Conn::connect(link, guard.read_only).await?;
        let canceller = Arc::new(conn.canceller().await?);
        Ok(Self {
            conn,
            guard,
            gate: Gate::default(),
            canceller,
            // En un entorno crítico nada queda escrito hasta que alguien lo confirma.
            manual: guard.critical && !guard.read_only,
            opened: None,
            state: TxState::None,
            backed_up: false,
        })
    }

    pub fn guard(&self) -> Guard {
        self.guard
    }

    pub fn target(&self) -> &Target {
        &self.conn.link.target
    }

    pub fn canceller(&self) -> Arc<Canceller> {
        Arc::clone(&self.canceller)
    }

    /// Única puerta de entrada para el SQL del usuario.
    pub async fn execute(
        &mut self,
        sql: &str,
        confirmation: Option<&Confirmation>,
    ) -> Result<Execution> {
        let engine = self.target().engine();
        let risk = policy::classify(sql, engine);
        let commits = self.state != TxState::None && policy::commits_implicitly(sql, engine);
        if let Some(question) = self.gate(risk, commits, false, sql, confirmation)? {
            return Ok(question);
        }
        self.begin_if_manual(sql, risk).await?;
        let canceller = self.canceller();
        let running = canceller.start();
        let result = self.conn.run(sql).await;
        drop(running);
        // También tras un error: pudo abrir, cerrar o invalidar una transacción.
        let probed = self.probe().await;
        let result = result?;
        probed?;
        Ok(Execution::Done(result))
    }

    /// En modo manual, la primera escritura abre la transacción.
    pub(crate) async fn begin_if_manual(&mut self, sql: &str, risk: Risk) -> Result<()> {
        let engine = self.target().engine();
        if self.manual
            && self.state == TxState::None
            && risk != Risk::Read
            && !policy::controls_transaction(sql, engine)
        {
            self.conn.run(begin(engine)).await?;
        }
        Ok(())
    }

    /// Solo lectura y confirmaciones. `None`: se puede ejecutar.
    pub(crate) fn gate(
        &mut self,
        risk: Risk,
        commits: bool,
        always: bool,
        sql: &str,
        confirmation: Option<&Confirmation>,
    ) -> Result<Option<Execution>> {
        let name = self.target().database_name();
        let asked = Asked {
            risk,
            commits,
            always,
            sql,
        };
        self.gate.check(self.guard, asked, &name, confirmation)
    }

    pub fn transaction(&self) -> Transaction {
        Transaction {
            state: self.state,
            seconds: self.opened.map_or(0, |t| t.elapsed().as_secs()),
            manual: self.manual,
        }
    }

    pub fn set_manual(&mut self, manual: bool) -> Result<()> {
        if self.state != TxState::None {
            return Err(Error::Other(
                "Confirma o revierte la transacción abierta antes de cambiar de modo.".into(),
            ));
        }
        self.manual = manual;
        Ok(())
    }

    pub async fn commit(&mut self) -> Result<()> {
        self.finish("COMMIT").await
    }

    pub async fn rollback(&mut self) -> Result<()> {
        self.finish("ROLLBACK").await
    }

    async fn finish(&mut self, sql: &str) -> Result<()> {
        if self.state == TxState::None {
            return Ok(());
        }
        // PostgreSQL responde a COMMIT con un ROLLBACK silencioso si la transacción falló.
        if sql == "COMMIT" && self.state == TxState::Failed {
            return Err(Error::Other(
                "La transacción falló: solo se puede revertir.".into(),
            ));
        }
        let result = self.conn.run(sql).await;
        let probed = self.probe().await;
        result?;
        probed
    }

    /// Pregunta al motor, para acertar aunque `BEGIN` o `COMMIT` se escriban a mano.
    pub(crate) async fn probe(&mut self) -> Result<()> {
        self.state = match self.target().engine() {
            // Fuera de una transacción, la sentencia es la transacción y las horas coinciden.
            Engine::Postgres => {
                match self.conn.run("SELECT now() <> statement_timestamp()").await {
                    Ok(r) if r.rows[0][0].as_deref() == Some("t") => TxState::Open,
                    Ok(_) => TxState::None,
                    Err(e) if e.code().as_deref() == Some("25P02") => TxState::Failed,
                    Err(e) => return Err(e),
                }
            }
            // Con autocommit, el savepoint muere con su sentencia y volver a él falla.
            Engine::Mysql => {
                self.conn.run("SAVEPOINT balam_probe").await?;
                match self.conn.run("RELEASE SAVEPOINT balam_probe").await {
                    Ok(_) => TxState::Open,
                    Err(e) if e.code().as_deref() == Some("42000") => TxState::None,
                    Err(e) => return Err(e),
                }
            }
            Engine::Mssql => {
                let r = self.conn.run("SELECT XACT_STATE()").await?;
                match r.rows[0][0].as_deref() {
                    Some("1") => TxState::Open,
                    Some("-1") => TxState::Failed,
                    _ => TxState::None,
                }
            }
            // BEGIN diferido no toma bloqueos, y falla si ya hay una transacción.
            Engine::Sqlite => match self.conn.run("BEGIN").await {
                Ok(_) => {
                    self.conn.run("ROLLBACK").await?;
                    TxState::None
                }
                Err(Error::Database(sqlx::Error::Database(e)))
                    if e.message().contains("within a transaction") =>
                {
                    TxState::Open
                }
                Err(e) => return Err(e),
            },
        };
        self.opened = match self.state {
            TxState::None => None,
            _ => self.opened.or_else(|| Some(Instant::now())),
        };
        Ok(())
    }

    /// Cambia de base con el mismo perfil y las mismas protecciones.
    pub async fn use_database(&mut self, database: &str) -> Result<()> {
        if self.state != TxState::None {
            return Err(Error::Other(
                "Confirma o revierte la transacción abierta antes de cambiar de base.".into(),
            ));
        }
        if self.target().engine() == Engine::Sqlite {
            return Ok(());
        }
        let link = self.conn.link.with_database(database);
        let manual = self.manual;
        let fresh = Self::open(&link, self.guard).await?;
        let old = std::mem::replace(self, fresh);
        self.manual = manual;
        let _ = old.close().await;
        Ok(())
    }

    /// Conexión aparte y de solo lectura para el explorador.
    pub async fn catalog(&self) -> Result<crate::catalog::Catalog> {
        crate::catalog::Catalog::connect(&self.conn.link).await
    }

    /// Sale de solo lectura hasta desconectar. El perfil guardado no cambia.
    pub async fn allow_writes(&mut self, typed: &str) -> Result<()> {
        if self.guard.critical && typed != self.target().database_name() {
            return Err(Error::WrongName);
        }
        let guard = Guard {
            read_only: false,
            ..self.guard
        };
        // Conexión nueva: la actual se abrió en solo lectura también en el servidor.
        let fresh = Self::open(&self.conn.link, guard).await?;
        let old = std::mem::replace(self, fresh);
        self.backed_up = old.backed_up;
        let _ = old.close().await;
        Ok(())
    }

    /// `None` si no aplica (SQLite es un archivo local).
    pub async fn encrypted(&mut self) -> Result<Option<bool>> {
        Ok(match self.target().engine() {
            Engine::Sqlite => None,
            Engine::Postgres => {
                let r = self
                    .conn
                    .run("SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()")
                    .await?;
                Some(r.rows.first().and_then(|r| r[0].as_deref()) == Some("t"))
            }
            // Balam siempre cifra salvo que se pida lo contrario; leerlo exige permisos de más.
            Engine::Mssql => self
                .target()
                .server()
                .map(|s| s.tls.mode != crate::TlsMode::Disabled),
            Engine::Mysql => {
                let r = self
                    .conn
                    .run("SHOW SESSION STATUS LIKE 'Ssl_cipher'")
                    .await?;
                Some(
                    r.rows
                        .first()
                        .and_then(|r| r[1].as_deref())
                        .is_some_and(|c| !c.is_empty()),
                )
            }
        })
    }

    pub async fn close(self) -> Result<()> {
        self.conn.close().await
    }

    /// Salta la primera capa. Solo para comprobar que el servidor también rechaza escrituras.
    #[doc(hidden)]
    pub async fn execute_without_policy(&mut self, sql: &str) -> Result<QueryResult> {
        self.conn.run(sql).await
    }
}

pub(crate) fn begin(engine: Engine) -> &'static str {
    match engine {
        Engine::Mssql => "BEGIN TRANSACTION",
        _ => "BEGIN",
    }
}
