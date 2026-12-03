//! Tareas programadas en el servidor: `pg_cron`, MySQL Events y SQL Server Agent.
//! Corren aunque Balam esté cerrado.

use std::collections::HashMap;

use chrono::{Datelike, Days, Months, NaiveDate, NaiveDateTime, TimeDelta};
use serde::{Deserialize, Serialize};

use crate::{
    Confirmation, Engine, Error, Execution, Result, Risk, Session, TxState,
    catalog::{Catalog, literal, quote},
    conn::QueryResult,
};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub name: String,
    /// El horario, en palabras del motor.
    pub schedule: String,
    pub command: String,
    pub database: String,
    pub owner: String,
    pub active: bool,
    pub last: Option<String>,
    /// En la zona de `Jobs::zone`. Vacío si está en pausa o Balam no sabe calcularlas.
    pub next: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Jobs {
    pub zone: String,
    pub jobs: Vec<Job>,
    pub notes: Vec<String>,
    /// Por qué no se pueden usar aquí, y qué activar.
    pub missing: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Run {
    pub start: String,
    pub end: Option<String>,
    pub ok: bool,
    pub status: String,
    pub message: String,
}

/// Lo que los tres motores saben repetir. Los días del mes llegan a 28 para que no falte ninguno.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "every", rename_all = "lowercase")]
pub enum When {
    Minutes {
        n: u32,
    },
    Hours {
        n: u32,
        minute: u32,
    },
    Day {
        hour: u32,
        minute: u32,
    },
    /// 0 es domingo.
    Week {
        days: Vec<u32>,
        hour: u32,
        minute: u32,
    },
    Month {
        day: u32,
        hour: u32,
        minute: u32,
    },
    /// Solo `pg_cron`.
    Cron {
        expression: String,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum JobChange {
    Create {
        name: String,
        when: When,
        command: String,
    },
    Pause {
        job: Job,
    },
    Resume {
        job: Job,
    },
    Delete {
        job: Job,
    },
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum JobDone {
    Done,
    #[serde(untagged)]
    Question(Execution),
}

pub(crate) fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

pub(crate) fn cell(row: &[Option<String>], i: usize) -> String {
    row.get(i).cloned().flatten().unwrap_or_default()
}

fn named(r: QueryResult) -> Vec<HashMap<String, String>> {
    let names = r.columns;
    let row = |cells: Vec<Option<String>>| {
        let cells = cells.into_iter().map(Option::unwrap_or_default);
        names.iter().cloned().zip(cells).collect()
    };
    r.rows.into_iter().map(row).collect()
}

/// Acepta fracciones y zona: solo importa la hora local que trae.
fn instant(text: &str) -> Option<NaiveDateTime> {
    let text = text.get(..19)?.replace('T', " ");
    NaiveDateTime::parse_from_str(&text, "%Y-%m-%d %H:%M:%S").ok()
}

fn show(t: NaiveDateTime) -> String {
    t.format("%Y-%m-%d %H:%M:%S").to_string()
}

// --- Horarios -----------------------------------------------------------------------------

impl When {
    pub fn check(&self) -> Result<()> {
        let clock = |h: u32, m: u32| h < 24 && m < 60;
        let ok = match self {
            // Un divisor, para que el intervalo sea parejo también al cambiar de hora o de día.
            Self::Minutes { n } => *n > 0 && 60 % n == 0,
            Self::Hours { n, minute } => *n > 0 && 24 % n == 0 && *minute < 60,
            Self::Day { hour, minute } => clock(*hour, *minute),
            Self::Week { days, hour, minute } => {
                clock(*hour, *minute) && !days.is_empty() && days.iter().all(|d| *d < 7)
            }
            Self::Month { day, hour, minute } => clock(*hour, *minute) && (1..=28).contains(day),
            Self::Cron { expression } => {
                cron(expression).is_some() || seconds(expression).is_some()
            }
        };
        if ok {
            Ok(())
        } else {
            Err(other("El horario no es válido."))
        }
    }

    pub(crate) fn cron(&self) -> String {
        match self {
            Self::Minutes { n: 60 } => "0 * * * *".into(),
            Self::Minutes { n } => format!("*/{n} * * * *"),
            Self::Hours { n, minute } => format!("{minute} */{n} * * *"),
            Self::Day { hour, minute } => format!("{minute} {hour} * * *"),
            Self::Week { days, hour, minute } => {
                let mut days = days.clone();
                days.sort();
                days.dedup();
                let days: Vec<_> = days.iter().map(u32::to_string).collect();
                format!("{minute} {hour} * * {}", days.join(","))
            }
            Self::Month { day, hour, minute } => format!("{minute} {hour} {day} * *"),
            Self::Cron { expression } => expression.trim().to_owned(),
        }
    }

    /// El inicio puede quedar en el pasado: MySQL cuenta desde ahí.
    fn event(&self, now: NaiveDateTime) -> Result<String> {
        let at = |date: NaiveDate, h: u32, m: u32| {
            let t = date.and_hms_opt(h, m, 0).unwrap_or_default();
            format!("STARTS '{}'", show(t))
        };
        let today = now.date();
        Ok(match self {
            Self::Minutes { n } => format!("EVERY {n} MINUTE {}", at(today, 0, 0)),
            Self::Hours { n, minute } => format!("EVERY {n} HOUR {}", at(today, 0, *minute)),
            Self::Day { hour, minute } => format!("EVERY 1 DAY {}", at(today, *hour, *minute)),
            Self::Week { days, hour, minute } => {
                let [day] = days.as_slice() else {
                    return Err(other(
                        "Un evento de MySQL repite un solo día de la semana: crea uno por día.",
                    ));
                };
                let back = (7 + today.weekday().num_days_from_sunday() - day) % 7;
                let date = today - Days::new(back.into());
                format!("EVERY 1 WEEK {}", at(date, *hour, *minute))
            }
            Self::Month { day, hour, minute } => {
                let date = today.with_day(*day).unwrap_or(today);
                format!("EVERY 1 MONTH {}", at(date, *hour, *minute))
            }
            Self::Cron { .. } => return Err(other("MySQL no usa expresiones de cron.")),
        })
    }

    fn agent(&self, now: NaiveDateTime) -> Result<String> {
        let at = |h: u32, m: u32| h * 10000 + m * 100;
        let (kind, interval, sub, sub_n, start) = match self {
            Self::Minutes { n } => (4, 1, 4, *n, 0),
            Self::Hours { n, minute } => (4, 1, 8, *n, at(0, *minute)),
            Self::Day { hour, minute } => (4, 1, 1, 0, at(*hour, *minute)),
            Self::Week { days, hour, minute } => {
                let mask = days.iter().fold(0, |m, d| m | 1 << d);
                (8, mask, 1, 0, at(*hour, *minute))
            }
            Self::Month { day, hour, minute } => (16, *day, 1, 0, at(*hour, *minute)),
            Self::Cron { .. } => return Err(other("SQL Server no usa expresiones de cron.")),
        };
        Ok(format!(
            "@freq_type = {kind}, @freq_interval = {interval}, @freq_subday_type = {sub}, @freq_subday_interval = {sub_n}, \
             @freq_recurrence_factor = 1, @active_start_date = {}, @active_start_time = {start}",
            now.format("%Y%m%d")
        ))
    }
}

/// Los minutos, horas, días del mes, meses y días de la semana que admite.
struct Cron {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    days: Vec<u32>,
    /// `$`: el último del mes.
    last: bool,
    months: Vec<u32>,
    week: Vec<u32>,
    /// Con los dos días escritos basta con que coincida uno.
    either: bool,
}

fn seconds(text: &str) -> Option<u32> {
    let (n, unit) = text.trim().split_once(' ')?;
    let n = n.parse().ok().filter(|n| (1..=59).contains(n))?;
    matches!(unit.trim(), "second" | "seconds").then_some(n)
}

fn cron(text: &str) -> Option<Cron> {
    let text = match text.trim().to_lowercase().as_str() {
        "@yearly" | "@annually" => "0 0 1 1 *".into(),
        "@monthly" => "0 0 1 * *".into(),
        "@weekly" => "0 0 * * 0".into(),
        "@daily" | "@midnight" => "0 0 * * *".into(),
        "@hourly" => "0 * * * *".into(),
        other => other.to_owned(),
    };
    let parts: Vec<&str> = text.split_whitespace().collect();
    let [minute, hour, day, month, week] = parts.as_slice() else {
        return None;
    };
    let field = |text: &str, from: u32, to: u32, names: &[&str]| -> Option<Vec<u32>> {
        let number = |t: &str| -> Option<u32> {
            let named = names.iter().position(|n| *n == t);
            let n = match named {
                Some(i) => i as u32 + from,
                None => t.parse().ok()?,
            };
            (from..=to).contains(&n).then_some(n)
        };
        let mut out = Vec::new();
        for part in text.split(',') {
            let (range, step) = match part.split_once('/') {
                Some((r, s)) => (r, s.parse().ok().filter(|s| *s > 0)?),
                None => (part, 1usize),
            };
            let (a, b) = match range.split_once('-') {
                _ if range == "*" => (from, to),
                Some((a, b)) => (number(a)?, number(b)?),
                None => (number(range)?, number(range)?),
            };
            if a > b {
                return None;
            }
            out.extend((a..=b).step_by(step));
        }
        out.sort();
        out.dedup();
        Some(out)
    };
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let last = *day == "$";
    Some(Cron {
        minutes: field(minute, 0, 59, &[])?,
        hours: field(hour, 0, 23, &[])?,
        days: if last {
            vec![]
        } else {
            field(day, 1, 31, &[])?
        },
        last,
        months: field(month, 1, 12, &MONTHS)?,
        // 7 también es domingo.
        week: field(week, 0, 7, &DAYS)?.iter().map(|d| d % 7).collect(),
        either: !day.starts_with('*') && !week.starts_with('*'),
    })
}

impl Cron {
    fn on(&self, d: NaiveDate) -> bool {
        let is_last = (d + Days::new(1)).month() != d.month();
        let day = self.days.contains(&d.day()) || self.last && is_last;
        let week = self.week.contains(&d.weekday().num_days_from_sunday());
        let both = if self.either {
            day || week
        } else {
            day && week
        };
        self.months.contains(&d.month()) && both
    }
}

/// Las siguientes, buscando día por día. `times` va en segundos desde medianoche, en orden.
fn upcoming(
    now: NaiveDateTime,
    on: impl Fn(NaiveDate) -> bool,
    times: &[u32],
) -> Vec<NaiveDateTime> {
    let mut out = Vec::new();
    let mut day = now.date();
    // Un 29 de febrero puede tardar hasta ocho años.
    for _ in 0..366 * 8 + 1 {
        if on(day) {
            for t in times {
                let at = day.and_time(Default::default()) + TimeDelta::seconds((*t).into());
                if at > now {
                    out.push(at);
                    if out.len() == 5 {
                        return out;
                    }
                }
            }
        }
        day = day + Days::new(1);
    }
    out
}

fn next_cron(text: &str, now: NaiveDateTime) -> Vec<NaiveDateTime> {
    if seconds(text).is_some() {
        // Cuenta desde que terminó la anterior: no hay una hora fija.
        return vec![];
    }
    let Some(c) = cron(text) else { return vec![] };
    let minutes = |h: &u32| {
        c.minutes.iter().map(move |m| *m * 60).map({
            let h = *h;
            move |m| h * 3600 + m
        })
    };
    let times: Vec<u32> = c.hours.iter().flat_map(minutes).collect();
    upcoming(now, |d| c.on(d), &times)
}

fn next_event(
    start: NaiveDateTime,
    end: Option<NaiveDateTime>,
    n: u32,
    unit: &str,
    now: NaiveDateTime,
) -> Vec<NaiveDateTime> {
    let step = match unit {
        "SECOND" => 1,
        "MINUTE" => 60,
        "HOUR" => 3600,
        "DAY" => 86400,
        "WEEK" => 604800,
        _ => 0,
    } * i64::from(n);
    let months = match unit {
        "MONTH" => 1,
        "QUARTER" => 3,
        "YEAR" => 12,
        _ => 0,
    } * n;
    let mut out = Vec::new();
    let mut k = match step {
        0 if months == 0 => return out,
        0 => 0,
        s => ((now - start).num_seconds() / s).max(0),
    };
    while out.len() < 5 && k < 1 << 40 {
        let at = match step {
            0 => start.checked_add_months(Months::new(months.saturating_mul(k as u32))),
            s => start.checked_add_signed(TimeDelta::seconds(s * k)),
        };
        let Some(at) = at.filter(|at| end.is_none_or(|e| *at <= e)) else {
            break;
        };
        if at > now {
            out.push(at);
        }
        k += 1;
    }
    out
}

/// Un horario del Agente, con las columnas de `sysschedules`.
fn next_agent(s: &HashMap<String, String>, now: NaiveDateTime) -> Vec<NaiveDateTime> {
    let n = |k: &str| s.get(k).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    let clock = |t: u32| t / 10000 * 3600 + t / 100 % 100 * 60 + t % 100;
    let date = |t: u32| NaiveDate::from_ymd_opt((t / 10000) as i32, t / 100 % 100, t % 100);
    let Some(start) = date(n("active_start_date")) else {
        return vec![];
    };
    let end = date(n("active_end_date")).unwrap_or(NaiveDate::MAX);
    let (from, to) = (clock(n("active_start_time")), clock(n("active_end_time")));
    let step = n("freq_subday_interval")
        * match n("freq_subday_type") {
            2 => 1,
            4 => 60,
            8 => 3600,
            _ => 0,
        };
    let times: Vec<u32> = match step {
        0 => vec![from],
        // Pasa de medianoche: Balam no lo calcula.
        _ if from > to => return vec![],
        s => (from..=to).step_by(s as usize).collect(),
    };
    let (every, factor) = (n("freq_interval"), n("freq_recurrence_factor").max(1));
    let kind = n("freq_type");
    let on = |d: NaiveDate| {
        if d < start || d > end {
            return false;
        }
        let sunday = |d: NaiveDate| d - Days::new(d.weekday().num_days_from_sunday().into());
        let months = (d.year() - start.year()) * 12 + d.month() as i32 - start.month() as i32;
        match kind {
            1 => d == start,
            4 => (d - start).num_days() % i64::from(every.max(1)) == 0,
            8 => {
                every >> d.weekday().num_days_from_sunday() & 1 == 1
                    && (sunday(d) - sunday(start)).num_weeks() % i64::from(factor) == 0
            }
            16 => d.day() == every && months % factor as i32 == 0,
            _ => false,
        }
    };
    upcoming(now, on, &times)
}

// --- Consultas ----------------------------------------------------------------------------

const AGENT_ROLE: &str = "Tu usuario necesita existir en la base msdb con el rol SQLAgentUserRole para ver o crear tareas.";

impl Catalog {
    async fn one(&mut self, sql: &str) -> Result<Vec<Option<String>>> {
        let rows = self.rows(sql).await?;
        rows.into_iter()
            .next()
            .ok_or_else(|| other("El servidor no respondió lo esperado."))
    }

    pub async fn jobs(&mut self) -> Result<Jobs> {
        match self.engine() {
            Engine::Postgres => self.pg_jobs().await,
            Engine::Mysql => self.events().await,
            Engine::Mssql => self.agent_jobs().await,
            Engine::Sqlite => Err(other("SQLite no tiene servidor: no puede correr tareas.")),
        }
    }

    async fn pg_jobs(&mut self) -> Result<Jobs> {
        let mut out = Jobs::default();
        let r = self
            .one(
                "SELECT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'pg_cron'), \
                 EXISTS (SELECT 1 FROM pg_available_extensions WHERE name = 'pg_cron'), \
                 COALESCE(current_setting('cron.database_name', true), ''), current_database(), \
                 COALESCE(NULLIF(current_setting('cron.timezone', true), ''), 'GMT')",
            )
            .await?;
        let yes = |i: usize| r[i].as_deref() == Some("t");
        out.zone = cell(&r, 4);
        if !yes(0) {
            let base = cell(&r, 2);
            out.missing = Some(match yes(1) {
                false => "Este servidor no tiene pg_cron. Quien lo administra debe instalarlo, agregarlo a shared_preload_libraries y reiniciar.".into(),
                true if base.is_empty() => "pg_cron está instalado pero no cargado. Quien administra el servidor debe agregarlo a shared_preload_libraries y reiniciar.".into(),
                true if base != cell(&r, 3) => format!("pg_cron guarda sus tareas en la base {base}: conéctate a ella."),
                true => "Falta activar pg_cron en esta base: CREATE EXTENSION pg_cron; con un usuario administrador. En Supabase: Integrations › Cron.".into(),
            });
            return Ok(out);
        }
        let now = self
            .one("SELECT (now() AT TIME ZONE COALESCE(NULLIF(current_setting('cron.timezone', true), ''), 'GMT'))::timestamp(0)::text")
            .await?;
        let now = instant(&cell(&now, 0));
        // El historial puede estar apagado o vedado: lo demás sigue sirviendo.
        let last: HashMap<String, String> = self
            .rows("SELECT jobid::text, MAX(start_time)::timestamptz(0)::text FROM cron.job_run_details GROUP BY jobid")
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|r| (cell(&r, 0), cell(&r, 1)))
            .collect();
        let sql = "SELECT jobid::text, COALESCE(jobname, ''), schedule, command, database, username, active FROM cron.job ORDER BY jobid";
        for r in self.rows(sql).await? {
            let active = r[6].as_deref() == Some("t");
            let next = match now {
                Some(now) if active => next_cron(&cell(&r, 2), now),
                _ => vec![],
            };
            out.jobs.push(Job {
                id: cell(&r, 0),
                name: cell(&r, 1),
                schedule: cell(&r, 2),
                command: cell(&r, 3),
                database: cell(&r, 4),
                owner: cell(&r, 5),
                active,
                last: last.get(&cell(&r, 0)).cloned(),
                next: next.into_iter().map(show).collect(),
            });
        }
        out.notes
            .push("pg_cron solo muestra tus tareas, salvo que seas administrador.".into());
        Ok(out)
    }

    async fn events(&mut self) -> Result<Jobs> {
        let mut out = Jobs::default();
        let r = self
            .one("SELECT @@event_scheduler, @@session.time_zone, NOW(), @@system_time_zone")
            .await?;
        out.zone = cell(&r, 1);
        let now = instant(&cell(&r, 2));
        if !["ON", "1"].contains(&cell(&r, 0).to_uppercase().as_str()) {
            out.notes.push("El programador de eventos está apagado: se pueden crear, pero no corren hasta que un administrador ejecute SET GLOBAL event_scheduler = ON y lo deje en la configuración.".into());
        }
        let sql = "SELECT event_name, event_type, execute_at, interval_value, interval_field, starts, ends, status, \
            last_executed, time_zone, definer, event_definition, event_schema FROM information_schema.events \
            WHERE event_schema = DATABASE() ORDER BY event_name";
        let mut zones = false;
        for r in self.rows(sql).await? {
            let active = cell(&r, 7) == "ENABLED";
            let zone = cell(&r, 9);
            let every = cell(&r, 3).parse().ok();
            let starts = instant(&cell(&r, 5));
            let mut schedule = match every {
                Some(_) => format!(
                    "EVERY {} {} STARTS {}",
                    cell(&r, 3),
                    cell(&r, 4),
                    cell(&r, 5)
                ),
                None if r[2].is_some() => format!("AT {}", cell(&r, 2)),
                None => format!("EVERY '{}' {}", cell(&r, 3), cell(&r, 4)),
            };
            if r[6].is_some() {
                schedule.push_str(&format!(" ENDS {}", cell(&r, 6)));
            }
            let next = match (now, every, starts) {
                // Cada evento guarda su zona; aquí solo se conoce la hora de la propia.
                _ if !active || zone != out.zone => vec![],
                (Some(now), Some(n), Some(s)) => {
                    next_event(s, instant(&cell(&r, 6)), n, &cell(&r, 4), now)
                }
                (Some(now), None, _) => {
                    let at = instant(&cell(&r, 2));
                    at.into_iter().filter(|t| *t > now).collect()
                }
                _ => vec![],
            };
            if zone != out.zone {
                zones = true;
                schedule.push_str(&format!(" ({zone})"));
            }
            out.jobs.push(Job {
                id: cell(&r, 0),
                name: cell(&r, 0),
                schedule,
                command: self.event_body(&cell(&r, 0), cell(&r, 11)).await,
                database: cell(&r, 12),
                owner: cell(&r, 10),
                active,
                last: r[8].clone(),
                next: next.into_iter().map(show).collect(),
            });
        }
        if zones {
            out.notes.push(format!(
                "Algunos eventos usan otra zona horaria: de esos no se calculan las próximas ejecuciones. El servidor está en {}.",
                cell(&r, 3)
            ));
        }
        out.notes.push("Solo aparecen los eventos de esta base. MySQL guarda cuándo corrió cada uno, no si terminó bien: eso queda en el registro del servidor.".into());
        Ok(out)
    }

    /// MySQL 8 publica el cuerpo sin los escapes de sus textos. La sentencia original los conserva.
    async fn event_body(&mut self, name: &str, plain: String) -> String {
        let bare = |s: &str| s.replace(['\'', '\\'], "");
        let sql = format!("SHOW CREATE EVENT {}", quote(name, Engine::Mysql));
        let Ok(r) = self.one(&sql).await else {
            return plain;
        };
        let full = cell(&r, 3);
        let mut tails = full.match_indices(" DO ").map(|(i, _)| &full[i + 4..]);
        match tails.find(|t| bare(t) == bare(&plain)) {
            Some(exact) => exact.to_owned(),
            None => plain,
        }
    }

    async fn agent_jobs(&mut self) -> Result<Jobs> {
        let mut out = Jobs::default();
        let r = self
            .one(
                "SELECT CAST(SERVERPROPERTY('EngineEdition') AS int), HAS_DBACCESS('msdb'), \
                 CONVERT(varchar(19), GETDATE(), 120), DATENAME(tz, SYSDATETIMEOFFSET()), DB_NAME()",
            )
            .await?;
        out.zone = cell(&r, 3);
        let now = instant(&cell(&r, 2));
        out.missing = match cell(&r, 0).as_str() {
            "4" => Some("SQL Server Express no incluye el Agente. Hace falta otra edición, o programar la tarea en el sistema del servidor.".into()),
            "5" => Some("Azure SQL Database no tiene Agente: usa Elastic Jobs.".into()),
            _ if cell(&r, 1) != "1" => Some(AGENT_ROLE.into()),
            _ => None,
        };
        if out.missing.is_some() {
            return Ok(out);
        }
        let agent = "SELECT status_desc FROM sys.dm_server_services WHERE servicename LIKE N'SQL Server Agent%'";
        match self.rows(agent).await {
            Ok(rows) => match rows.first() {
                Some(r) if cell(r, 0) == "Running" => {}
                Some(_) => out.notes.push("El servicio SQL Server Agent está detenido: se pueden crear tareas, pero no corren hasta que un administrador lo inicie.".into()),
                None => out.notes.push("El servidor no informa si el servicio SQL Server Agent está corriendo.".into()),
            },
            Err(_) => out.notes.push("Para saber si el Agente está corriendo tu usuario necesita VIEW SERVER STATE.".into()),
        }
        let Ok(jobs) = self.table("EXEC msdb.dbo.sp_help_job").await else {
            out.missing = Some(AGENT_ROLE.into());
            return Ok(out);
        };
        for j in named(jobs) {
            let get = |k: &str| j.get(k).cloned().unwrap_or_default();
            let id = guid(&get("job_id"))?;
            let sql = format!("EXEC msdb.dbo.sp_help_jobstep @job_id = '{id}'");
            let steps = named(self.table(&sql).await?);
            let sql = format!("EXEC msdb.dbo.sp_help_jobschedule @job_id = '{id}'");
            let schedules = named(self.table(&sql).await?);
            let active = get("enabled") == "1";
            let mut next = Vec::new();
            for s in schedules
                .iter()
                .filter(|s| active && s.get("enabled").is_some_and(|e| e == "1"))
            {
                next.extend(now.iter().flat_map(|now| next_agent(s, *now)));
            }
            next.sort();
            next.dedup();
            next.truncate(5);
            let field = |k: &str| -> Vec<String> {
                let all = steps.iter().filter_map(|s| s.get(k).cloned());
                all.collect()
            };
            let last = agent_time(&get("last_run_date"), &get("last_run_time"));
            out.jobs.push(Job {
                id,
                name: get("name"),
                schedule: schedules
                    .iter()
                    .map(agent_words)
                    .collect::<Vec<_>>()
                    .join("; "),
                command: field("command").join("\n-- siguiente paso\n"),
                database: {
                    let mut all = field("database_name");
                    all.dedup();
                    all.join(", ")
                },
                owner: get("owner"),
                active,
                last,
                next: next.into_iter().map(show).collect(),
            });
        }
        out.notes
            .push("Sin ser administrador, SQL Server solo muestra tus tareas.".into());
        Ok(out)
    }

    /// Las últimas ejecuciones que guarda el motor, de la más nueva a la más vieja.
    pub async fn job_runs(&mut self, job: &Job) -> Result<Vec<Run>> {
        match self.engine() {
            Engine::Postgres => {
                let id = number(&job.id)?;
                let sql = format!(
                    "SELECT start_time::timestamptz(0)::text, end_time::timestamptz(0)::text, status, COALESCE(return_message, '') \
                     FROM cron.job_run_details WHERE jobid = {id} ORDER BY runid DESC LIMIT 20"
                );
                let run = |r: Vec<Option<String>>| Run {
                    start: cell(&r, 0),
                    end: r[1].clone(),
                    ok: cell(&r, 2) != "failed",
                    status: cell(&r, 2),
                    message: cell(&r, 3),
                };
                Ok(self.rows(&sql).await?.into_iter().map(run).collect())
            }
            Engine::Mssql => {
                let id = guid(&job.id)?;
                let sql =
                    format!("EXEC msdb.dbo.sp_help_jobhistory @job_id = '{id}', @mode = N'FULL'");
                let rows = named(self.table(&sql).await?);
                // El paso 0 resume la ejecución; los demás traen el detalle del fallo.
                let mut out: Vec<Run> = Vec::new();
                let mut detail = String::new();
                for r in rows {
                    let get = |k: &str| r.get(k).cloned().unwrap_or_default();
                    if get("step_id") != "0" {
                        if get("run_status") == "0" {
                            match out.last_mut() {
                                Some(run) if !run.ok => {
                                    run.message.push_str(&format!("\n{}", get("message")));
                                }
                                _ => detail = get("message"),
                            }
                        }
                        continue;
                    }
                    if out.len() == 20 {
                        break;
                    }
                    let status = match get("run_status").as_str() {
                        "0" => "falló",
                        "1" => "terminó",
                        "2" => "reintenta",
                        "3" => "cancelada",
                        _ => "en curso",
                    };
                    let message = [get("message"), std::mem::take(&mut detail)].join("\n");
                    out.push(Run {
                        start: agent_time(&get("run_date"), &get("run_time")).unwrap_or_default(),
                        end: None,
                        ok: get("run_status") != "0",
                        status: status.into(),
                        message: message.trim().to_owned(),
                    });
                }
                Ok(out)
            }
            _ => Ok(vec![]),
        }
    }
}

fn number(id: &str) -> Result<u64> {
    id.parse().map_err(|_| other("Identificador inválido."))
}

fn guid(id: &str) -> Result<String> {
    let ok = id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    if ok {
        Ok(id.to_uppercase())
    } else {
        Err(other("Identificador inválido."))
    }
}

fn agent_time(date: &str, time: &str) -> Option<String> {
    let (d, t): (u32, u32) = (date.parse().ok()?, time.parse().ok()?);
    (d > 0).then(|| {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            d / 10000,
            d / 100 % 100,
            d % 100,
            t / 10000,
            t / 100 % 100,
            t % 100
        )
    })
}

fn agent_words(s: &HashMap<String, String>) -> String {
    let n = |k: &str| s.get(k).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    let clock = |t: u32| format!("{:02}:{:02}", t / 10000, t / 100 % 100);
    let every = n("freq_interval");
    let day = match n("freq_type") {
        1 => "una vez".into(),
        4 if every == 1 => "cada día".into(),
        4 => format!("cada {every} días"),
        8 => {
            let names = ["dom", "lun", "mar", "mié", "jue", "vie", "sáb"];
            let days = names
                .iter()
                .enumerate()
                .filter(|(i, _)| every >> i & 1 == 1);
            days.map(|(_, n)| *n).collect::<Vec<_>>().join(", ")
        }
        16 => format!("el día {every} de cada mes"),
        64 => return "al iniciar el Agente".into(),
        128 => return "cuando el servidor está libre".into(),
        _ => return s.get("schedule_name").cloned().unwrap_or_default(),
    };
    let sub = n("freq_subday_interval");
    let (from, to) = (clock(n("active_start_time")), clock(n("active_end_time")));
    match n("freq_subday_type") {
        2 => format!("{day}, cada {sub} s de {from} a {to}"),
        4 => format!("{day}, cada {sub} min de {from} a {to}"),
        8 => format!("{day}, cada {sub} h de {from} a {to}"),
        _ => format!("{day} a las {from}"),
    }
}

// --- Cambios ------------------------------------------------------------------------------

/// Una sola sentencia para `EXEC` o el cuerpo del evento.
fn body(command: &str) -> Result<&str> {
    let command = command.trim();
    if command.is_empty() {
        return Err(other("Escribe el SQL que debe correr."));
    }
    Ok(command)
}

fn change_sql(e: Engine, change: &JobChange, database: &str, now: NaiveDateTime) -> Result<String> {
    let lit = |s: &str| literal(s, e);
    Ok(match (e, change) {
        (
            _,
            JobChange::Create {
                name,
                when,
                command,
            },
        ) => {
            when.check()?;
            let name = name.trim();
            if name.is_empty() {
                return Err(other("La tarea necesita un nombre."));
            }
            let command = body(command)?;
            match e {
                Engine::Postgres => format!(
                    "SELECT cron.schedule({}, {}, {})",
                    lit(name),
                    lit(&when.cron()),
                    lit(command)
                ),
                Engine::Mysql => format!(
                    "CREATE EVENT {} ON SCHEDULE {} ON COMPLETION PRESERVE DO {}",
                    quote(name, e),
                    when.event(now)?,
                    command.trim_end_matches(';')
                ),
                _ => format!(
                    "SET XACT_ABORT ON;\nBEGIN TRANSACTION;\nDECLARE @id uniqueidentifier;\n\
                     EXEC msdb.dbo.sp_add_job @job_name = {name}, @job_id = @id OUTPUT;\n\
                     EXEC msdb.dbo.sp_add_jobstep @job_id = @id, @step_name = {name}, @subsystem = N'TSQL', @database_name = {}, @command = {};\n\
                     EXEC msdb.dbo.sp_add_jobschedule @job_id = @id, @name = {name}, {};\n\
                     EXEC msdb.dbo.sp_add_jobserver @job_id = @id;\nCOMMIT;",
                    lit(database),
                    lit(command),
                    when.agent(now)?,
                    name = lit(name),
                ),
            }
        }
        (Engine::Postgres, JobChange::Pause { job } | JobChange::Resume { job }) => format!(
            "SELECT cron.alter_job({}, active := {})",
            number(&job.id)?,
            matches!(change, JobChange::Resume { .. })
        ),
        (Engine::Postgres, JobChange::Delete { job }) => {
            format!("SELECT cron.unschedule({}::bigint)", number(&job.id)?)
        }
        (Engine::Mysql, JobChange::Delete { job }) => format!("DROP EVENT {}", quote(&job.id, e)),
        (Engine::Mysql, JobChange::Pause { job }) => {
            format!("ALTER EVENT {} DISABLE", quote(&job.id, e))
        }
        (Engine::Mysql, JobChange::Resume { job }) => {
            format!("ALTER EVENT {} ENABLE", quote(&job.id, e))
        }
        (_, JobChange::Delete { job }) => {
            format!("EXEC msdb.dbo.sp_delete_job @job_id = '{}'", guid(&job.id)?)
        }
        (_, JobChange::Pause { job } | JobChange::Resume { job }) => format!(
            "EXEC msdb.dbo.sp_update_job @job_id = '{}', @enabled = {}",
            guid(&job.id)?,
            u8::from(matches!(change, JobChange::Resume { .. }))
        ),
    })
}

impl Session {
    /// Crea, pausa, reanuda o elimina una tarea. Siempre pregunta, con el SQL exacto.
    pub async fn change_job(
        &mut self,
        change: &JobChange,
        confirmation: Option<&Confirmation>,
    ) -> Result<JobDone> {
        let e = self.target().engine();
        if self.transaction().state != TxState::None {
            return Err(other(
                "Termina la transacción abierta antes de cambiar una tarea.",
            ));
        }
        let mut catalog = self.catalog().await?;
        let found = catalog.jobs().await;
        let _ = catalog.close().await;
        let found = found?;
        if let Some(missing) = found.missing {
            return Err(other(missing));
        }
        match change {
            // `cron.schedule` sustituiría a la otra sin avisar.
            JobChange::Create { name, .. } => {
                if found.jobs.iter().any(|j| j.name == name.trim()) {
                    return Err(other(format!("Ya hay una tarea llamada {}.", name.trim())));
                }
            }
            JobChange::Pause { job } | JobChange::Resume { job } | JobChange::Delete { job } => {
                let same =
                    |j: &Job| j.id == job.id && j.name == job.name && j.command == job.command;
                if !found.jobs.iter().any(same) {
                    return Err(other("La tarea cambió o ya no existe. Actualiza la lista."));
                }
            }
        }
        let now = match e {
            Engine::Mysql => "SELECT NOW()",
            Engine::Mssql => "SELECT CONVERT(varchar(19), GETDATE(), 120)",
            _ => "SELECT '2000-01-01 00:00:00'",
        };
        let now = self.conn.run(now).await?.rows;
        let now = instant(&cell(&now[0], 0)).ok_or_else(|| other("El servidor no dio su hora."))?;
        let sql = change_sql(e, change, &self.target().database_name(), now)?;
        let risk = match change {
            JobChange::Delete { .. } => Risk::Destructive,
            _ => Risk::Write,
        };
        if let Some(q) = self.gate(risk, false, true, &sql, confirmation)? {
            return Ok(JobDone::Question(q));
        }
        self.conn.run(&sql).await?;
        self.probe().await?;
        Ok(JobDone::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> NaiveDateTime {
        instant(text).unwrap()
    }

    fn next(text: &str, now: &str) -> Vec<String> {
        next_cron(text, at(now)).into_iter().map(show).collect()
    }

    #[test]
    fn cron_times() {
        // 2026-02-27 es viernes.
        let now = "2026-02-27 22:59:30";
        assert_eq!(
            next("*/30 23 * * *", now)[..2],
            ["2026-02-27 23:00:00", "2026-02-27 23:30:00"]
        );
        assert_eq!(
            next("0 8 * * mon,WED", now)[..2],
            ["2026-03-02 08:00:00", "2026-03-04 08:00:00"]
        );
        assert_eq!(next("5 0 29 2 *", now)[0], "2028-02-29 00:05:00");
        assert_eq!(next("0 0 $ * *", now)[0], "2026-02-28 00:00:00");
        // Con los dos días escritos basta uno.
        assert_eq!(
            next("0 0 1 * 7", now)[..2],
            ["2026-03-01 00:00:00", "2026-03-08 00:00:00"]
        );
        assert_eq!(next("@hourly", now).len(), 5);
        for bad in [
            "",
            "* * * *",
            "60 * * * *",
            "* * 0 * *",
            "5-1 * * * *",
            "*/0 * * * *",
            "0 0 30 2 x",
        ] {
            assert!(cron(bad).is_none(), "{bad}");
        }
        assert!(next("0 0 31 2 *", now).is_empty());
        assert_eq!(seconds("30 seconds"), Some(30));
    }

    #[test]
    fn event_and_agent_times() {
        let now = at("2026-02-27 22:59:30");
        let start = at("2026-01-31 10:00:00");
        // MySQL suma meses desde el inicio: el 28 y luego otra vez el 31.
        let months = next_event(start, None, 1, "MONTH", now);
        assert_eq!(show(months[0]), "2026-02-28 10:00:00");
        assert_eq!(show(months[1]), "2026-03-31 10:00:00");
        let end = Some(at("2026-03-01 00:00:00"));
        assert_eq!(next_event(start, end, 1, "DAY", now).len(), 1);
        assert!(next_event(start, None, 1, "DAY_HOUR", now).is_empty());

        let s = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            let all = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string()));
            all.collect()
        };
        let weekly = s(&[
            ("freq_type", "8"),
            ("freq_interval", "66"),
            ("freq_subday_type", "1"),
            ("freq_recurrence_factor", "1"),
            ("active_start_date", "20260101"),
            ("active_end_date", "99991231"),
            ("active_start_time", "63000"),
            ("active_end_time", "235959"),
        ]);
        let next: Vec<_> = next_agent(&weekly, now).into_iter().map(show).collect();
        assert_eq!(next[..2], ["2026-02-28 06:30:00", "2026-03-02 06:30:00"]);
        assert_eq!(agent_words(&weekly), "lun, sáb a las 06:30");
    }

    #[test]
    fn writes_schedules() {
        let now = at("2026-02-27 22:59:30");
        let week = |days| When::Week {
            days,
            hour: 6,
            minute: 5,
        };
        assert_eq!(week(vec![5, 1]).cron(), "5 6 * * 1,5");
        assert_eq!(
            week(vec![1]).event(now).unwrap(),
            "EVERY 1 WEEK STARTS '2026-02-23 06:05:00'"
        );
        assert!(week(vec![1, 2]).event(now).is_err());
        assert!(When::Minutes { n: 7 }.check().is_err());
        assert!(
            When::Cron {
                expression: "'; DROP".into()
            }
            .check()
            .is_err()
        );
    }
}
