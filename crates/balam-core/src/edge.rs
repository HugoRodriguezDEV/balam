//! Llama a una Edge Function de Supabase con horario: `pg_cron` la programa, `pg_net` hace
//! la petición y Vault guarda la llave.

use serde::{Deserialize, Serialize};

use crate::{
    Confirmation, Engine, Error, Result, Risk, Session, TxState,
    catalog::{Catalog, literal},
    grid::{Stmt, execute},
    jobs::{JobDone, When, cell, other},
};

/// Lo que se escribe para aceptar que la llave quede legible.
pub const PLAIN: &str = "LLAVE VISIBLE";
const HIDDEN: &str = "•••";

#[derive(Debug, Default, Serialize)]
pub struct EdgeStatus {
    /// Qué falta y cómo activarlo.
    pub missing: Option<String>,
    pub vault: bool,
    /// Solo los nombres.
    pub secrets: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Response {
    pub id: String,
    pub created: String,
    pub status: Option<String>,
    pub error: Option<String>,
    pub content: String,
}

#[derive(Clone, Deserialize)]
pub struct EdgeCall {
    pub name: String,
    pub when: When,
    pub url: String,
    /// JSON.
    pub body: String,
    pub secret: String,
    /// Vacía: usa un secreto que ya existe en Vault.
    #[serde(default)]
    pub key: String,
    /// `PLAIN`, si no hay Vault.
    #[serde(default)]
    pub accepted: String,
}

impl Catalog {
    pub async fn edge_status(&mut self) -> Result<EdgeStatus> {
        if self.engine() != Engine::Postgres {
            return Err(other("Las Edge Functions se llaman desde PostgreSQL."));
        }
        let mut out = EdgeStatus {
            missing: self.jobs().await?.missing,
            ..EdgeStatus::default()
        };
        let r = self
            .rows(
                "SELECT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'pg_net'), \
                 EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'supabase_vault'), \
                 EXISTS (SELECT 1 FROM pg_available_extensions WHERE name = 'pg_net')",
            )
            .await?;
        let yes = |i: usize| r[0][i].as_deref() == Some("t");
        if out.missing.is_none() && !yes(0) {
            out.missing = Some(match yes(2) {
                true => "Falta activar pg_net en esta base: CREATE EXTENSION pg_net; con un usuario administrador. En Supabase: Database › Extensions.".into(),
                false => "Este servidor no tiene pg_net, que hace la llamada HTTP. Supabase lo incluye.".into(),
            });
        }
        if yes(1) {
            let sql = "SELECT name FROM vault.secrets WHERE name IS NOT NULL ORDER BY name";
            if let Ok(rows) = self.rows(sql).await {
                out.vault = true;
                out.secrets = rows.iter().map(|r| cell(r, 0)).collect();
            }
        }
        Ok(out)
    }

    /// Lo último que respondió cada llamada. `pg_net` lo borra a las pocas horas.
    pub async fn edge_responses(&mut self) -> Result<Vec<Response>> {
        let sql = "SELECT id::text, created::timestamptz(0)::text, status_code::text, \
            CASE WHEN timed_out THEN 'No respondió a tiempo. ' ELSE '' END || COALESCE(error_msg, ''), LEFT(content, 500) \
            FROM net._http_response ORDER BY created DESC LIMIT 20";
        let one = |r: Vec<Option<String>>| Response {
            id: cell(&r, 0),
            created: cell(&r, 1),
            status: r[2].clone(),
            error: r[3].clone().filter(|e| !e.is_empty()),
            content: cell(&r, 4),
        };
        Ok(self.rows(sql).await?.into_iter().map(one).collect())
    }
}

impl EdgeCall {
    fn check(&self) -> Result<()> {
        self.when.check()?;
        if self.name.trim().is_empty() {
            return Err(other("La tarea necesita un nombre."));
        }
        let local = [
            "http://127.0.0.1",
            "http://localhost",
            "http://host.docker.internal",
        ];
        let local = local.iter().any(|l| {
            let rest = self.url.strip_prefix(l);
            rest.is_some_and(|r| r.is_empty() || r.starts_with([':', '/']))
        });
        if !self.url.starts_with("https://") && !local {
            return Err(other(
                "La dirección debe empezar con https://: la llave viaja en la petición.",
            ));
        }
        if self
            .url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(other("La dirección no puede llevar espacios."));
        }
        serde_json::from_str::<serde_json::Value>(&self.body)
            .map_err(|e| other(format!("El cuerpo no es JSON válido: {e}")))?;
        // Un salto de línea agregaría otra cabecera.
        if self
            .key
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(other(
                "La llave no puede llevar espacios ni saltos de línea.",
            ));
        }
        Ok(())
    }

    /// `token` es la expresión SQL que da la llave.
    fn schedule(&self, token: &str) -> String {
        let lit = |s: &str| literal(s, Engine::Postgres);
        let command = format!(
            "SELECT net.http_post(url := {}, headers := jsonb_build_object('Content-Type', 'application/json', \
             'Authorization', 'Bearer ' || {token}), body := {}::jsonb, timeout_milliseconds := 10000)",
            lit(&self.url),
            lit(&self.body),
        );
        format!(
            "SELECT cron.schedule({}, {}, {})",
            lit(self.name.trim()),
            lit(&self.when.cron()),
            lit(&command)
        )
    }
}

impl Session {
    /// Programa la llamada. La vista previa nunca lleva la llave.
    pub async fn schedule_call(
        &mut self,
        call: &EdgeCall,
        confirmation: Option<&Confirmation>,
    ) -> Result<JobDone> {
        if self.transaction().state != TxState::None {
            return Err(other(
                "Termina la transacción abierta antes de crear la tarea.",
            ));
        }
        let e = self.target().engine();
        let mut catalog = self.catalog().await?;
        let status = catalog.edge_status().await;
        let jobs = catalog.jobs().await;
        let _ = catalog.close().await;
        let status = status?;
        if let Some(missing) = status.missing {
            return Err(other(missing));
        }
        call.check()?;
        if jobs?.jobs.iter().any(|j| j.name == call.name.trim()) {
            return Err(other(format!(
                "Ya hay una tarea llamada {}.",
                call.name.trim()
            )));
        }
        let secret = call.secret.trim();
        let (real, preview) = if status.vault {
            let known = status.secrets.iter().any(|s| s == secret);
            if secret.is_empty() {
                return Err(other("El secreto necesita un nombre."));
            }
            if known && !call.key.is_empty() {
                return Err(other(format!(
                    "Vault ya tiene un secreto llamado {secret}: usa otro nombre o deja la llave vacía para usar ese."
                )));
            }
            if !known && call.key.is_empty() {
                return Err(other("Escribe la llave de la función."));
            }
            let token = format!(
                "(SELECT decrypted_secret FROM vault.decrypted_secrets WHERE name = {} LIMIT 1)",
                literal(secret, e)
            );
            let sql = call.schedule(&token);
            let mut preview = format!("{sql};");
            if !known {
                preview = format!(
                    "SELECT vault.create_secret('{HIDDEN}', {});\n{preview}",
                    literal(secret, e)
                );
            }
            (sql, preview)
        } else {
            if call.key.is_empty() {
                return Err(other("Escribe la llave de la función."));
            }
            if call.accepted != PLAIN {
                return Err(other(format!(
                    "Sin Vault, la llave queda legible para quien pueda ver las tareas. Para aceptarlo escribe {PLAIN}."
                )));
            }
            let sql = call.schedule(&literal(&call.key, e));
            (sql, format!("{};", call.schedule(&format!("'{HIDDEN}'"))))
        };
        if let Some(q) = self.gate(Risk::Write, false, true, &preview, confirmation)? {
            return Ok(JobDone::Question(q));
        }
        self.conn.run("BEGIN").await?;
        let work = async {
            if status.vault && !call.key.is_empty() {
                // Como parámetro: así no queda en el texto de la sentencia.
                let sql = "SELECT vault.create_secret($1::text, $2::text)";
                execute(&mut self.conn, &Stmt::bound(sql, &[&call.key, secret], e)).await?;
            }
            self.conn.run(&real).await?;
            self.conn.run("COMMIT").await?;
            Ok::<_, Error>(())
        }
        .await;
        if work.is_err() {
            let _ = self.conn.run("ROLLBACK").await;
        }
        self.probe().await?;
        match work {
            Ok(()) => Ok(JobDone::Done),
            Err(error) if !call.key.is_empty() && error.to_string().contains(&call.key) => {
                Err(other(error.to_string().replace(&call.key, HIDDEN)))
            }
            Err(error) => Err(error),
        }
    }
}
