//! Conexiones, bloqueos y memoria del servidor. Usa la conexión del explorador, así que
//! sirve aunque la consulta de uno esté esperando a otra.

use serde::{Deserialize, Serialize};

use crate::{Engine, Error, Guard, Result, catalog::Catalog};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub id: u64,
    /// Cambia con cada consulta: evita detener otra por error.
    pub mark: String,
    pub user: String,
    pub origin: String,
    pub database: String,
    pub state: String,
    /// De la consulta en curso o, si no hay, de lo que lleva inactiva.
    pub seconds: f64,
    pub query: String,
    /// Qué espera, en palabras del motor.
    pub wait: Option<String>,
    pub blocked_by: Vec<u64>,
    /// Objeto y tipo del bloqueo que espera.
    pub lock: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Snapshot {
    pub sessions: Vec<Activity>,
    /// Lo que no se puede ver y el permiso que falta.
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Metric {
    /// Nombre exacto en el motor.
    pub name: String,
    pub value: String,
    pub bytes: Option<u64>,
}

#[derive(Debug, Default, Serialize)]
pub struct Memory {
    pub metrics: Vec<Metric>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stop {
    Query,
    Connection,
}

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

const PG: &str = "SELECT a.pid, COALESCE(a.query_start, a.backend_start)::text || a.backend_start::text, a.usename, \
    CONCAT_WS(' · ', COALESCE(a.client_addr::text, 'local'), NULLIF(a.application_name, '')), a.datname, a.state, \
    EXTRACT(EPOCH FROM clock_timestamp() - CASE WHEN a.state = 'active' THEN a.query_start ELSE a.state_change END)::float8, \
    LEFT(a.query, 4000), a.wait_event_type || ': ' || a.wait_event, \
    ARRAY_TO_STRING(pg_blocking_pids(a.pid), ','), \
    (SELECT CONCAT_WS(' ', COALESCE(c.relname, CASE l.locktype WHEN 'transactionid' THEN 'una fila' ELSE l.locktype END), l.mode) \
       FROM pg_locks l LEFT JOIN pg_class c ON c.oid = l.relation AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
       WHERE l.pid = a.pid AND NOT l.granted LIMIT 1) \
    FROM pg_stat_activity a WHERE a.backend_type = 'client backend' AND a.pid <> pg_backend_pid()";

const MYSQL: &str = "SELECT p.id, CONCAT_WS('/', p.id, COALESCE(p.info, '')), p.user, p.host, p.db, \
    CONCAT_WS(' ', p.command, NULLIF(p.state, '')), p.time, LEFT(p.info, 4000), \
    IF(p.state LIKE 'Waiting%', p.state, NULL), '', NULL \
    FROM information_schema.processlist p WHERE p.id <> CONNECTION_ID() AND p.command NOT IN ('Daemon', 'Binlog Dump')";

const MARIADB_WAITS: &str = "SELECT r.trx_mysql_thread_id, b.trx_mysql_thread_id, CONCAT(l.lock_table, ' ', l.lock_mode) \
    FROM information_schema.innodb_lock_waits w \
    JOIN information_schema.innodb_trx r ON r.trx_id = w.requesting_trx_id \
    JOIN information_schema.innodb_trx b ON b.trx_id = w.blocking_trx_id \
    JOIN information_schema.innodb_locks l ON l.lock_id = w.requested_lock_id";

const MYSQL8_WAITS: &str = "SELECT r.trx_mysql_thread_id, b.trx_mysql_thread_id, CONCAT(l.object_schema, '.', l.object_name, ' ', l.lock_mode) \
    FROM performance_schema.data_lock_waits w \
    JOIN information_schema.innodb_trx r ON r.trx_id = w.requesting_engine_transaction_id \
    JOIN information_schema.innodb_trx b ON b.trx_id = w.blocking_engine_transaction_id \
    JOIN performance_schema.data_locks l ON l.engine_lock_id = w.requesting_engine_lock_id";

/// Un `ALTER TABLE` que espera a una transacción abierta no aparece en InnoDB.
const MYSQL8_METADATA: &str = "SELECT w.processlist_id, h.processlist_id, CONCAT(p.object_schema, '.', p.object_name, ' ', p.lock_type) \
    FROM performance_schema.metadata_locks p \
    JOIN performance_schema.metadata_locks g ON g.object_schema = p.object_schema AND g.object_name = p.object_name \
      AND g.object_type = p.object_type AND g.lock_status = 'GRANTED' AND g.owner_thread_id <> p.owner_thread_id \
    JOIN performance_schema.threads w ON w.thread_id = p.owner_thread_id \
    JOIN performance_schema.threads h ON h.thread_id = g.owner_thread_id \
    WHERE p.lock_status = 'PENDING' AND p.object_type = 'TABLE'";

const MSSQL: &str = "SELECT s.session_id, CONCAT(CONVERT(varchar(30), s.login_time, 121), '/', CONVERT(varchar(30), s.last_request_start_time, 121)), \
    s.login_name, CONCAT_WS(N' · ', s.host_name, s.program_name), DB_NAME(s.database_id), COALESCE(r.status, s.status), \
    CAST(DATEDIFF_BIG(ms, IIF(r.session_id IS NULL, s.last_request_end_time, r.start_time), GETDATE()) / 1000.0 AS float), \
    LEFT(t.text, 4000), r.wait_type, IIF(r.blocking_session_id > 0, CAST(r.blocking_session_id AS varchar(10)), ''), \
    (SELECT TOP 1 CONCAT(CASE l.resource_type WHEN 'OBJECT' THEN OBJECT_NAME(l.resource_associated_entity_id, l.resource_database_id) \
        ELSE (SELECT OBJECT_NAME(p.object_id) FROM sys.partitions p WHERE p.hobt_id = l.resource_associated_entity_id AND l.resource_database_id = DB_ID()) END, \
        ' ', l.resource_type, ' ', l.request_mode) FROM sys.dm_tran_locks l WHERE l.request_session_id = s.session_id AND l.request_status = 'WAIT') \
    FROM sys.dm_exec_sessions s LEFT JOIN sys.dm_exec_requests r ON r.session_id = s.session_id \
    OUTER APPLY (SELECT TOP 1 c.most_recent_sql_handle h FROM sys.dm_exec_connections c WHERE c.session_id = s.session_id) c \
    OUTER APPLY sys.dm_exec_sql_text(COALESCE(r.sql_handle, c.h)) t \
    WHERE s.is_user_process = 1 AND s.session_id <> @@SPID";

/// Lo que cada motor responde sobre los permisos para ver a los demás.
const PG_SEES: &str = "SELECT pg_has_role('pg_read_all_stats', 'USAGE')";
const MSSQL_SEES: &str = "SELECT HAS_PERMS_BY_NAME(NULL, NULL, 'VIEW SERVER STATE')";

impl Catalog {
    async fn is_mariadb(&mut self) -> Result<bool> {
        let version = self.rows("SELECT VERSION()").await?;
        Ok(version[0][0]
            .as_deref()
            .is_some_and(|v| v.contains("MariaDB")))
    }

    pub async fn activity(&mut self) -> Result<Snapshot> {
        let e = self.engine();
        let sql = match e {
            Engine::Postgres => PG,
            Engine::Mysql => MYSQL,
            Engine::Mssql => MSSQL,
            Engine::Sqlite => {
                return Err(other(
                    "SQLite no tiene servidor: no hay otras conexiones que mostrar.",
                ));
            }
        };
        let mut out = Snapshot::default();
        let sees = match e {
            Engine::Postgres => Some((PG_SEES, "el rol pg_read_all_stats o pg_monitor")),
            Engine::Mssql => Some((MSSQL_SEES, "VIEW SERVER STATE")),
            _ => None,
        };
        if let Some((question, missing)) = sees {
            let answer = self.rows(question).await?;
            if !matches!(answer[0][0].as_deref(), Some("t" | "1")) {
                out.notes.push(format!(
                    "Solo se ve completo lo de tu usuario. Para ver lo de los demás falta {missing}."
                ));
            }
        }
        for r in self.rows(sql).await? {
            let s = |i: usize| r[i].clone().unwrap_or_default();
            out.sessions.push(Activity {
                id: s(0).parse().unwrap_or_default(),
                mark: s(1),
                user: s(2),
                origin: s(3),
                database: s(4),
                state: s(5),
                seconds: s(6).parse().unwrap_or_default(),
                query: s(7),
                wait: r[8].clone(),
                blocked_by: s(9).split(',').filter_map(|p| p.parse().ok()).collect(),
                lock: r[10].clone().filter(|l| !l.trim().is_empty()),
            });
        }
        if e == Engine::Mysql {
            self.mysql_waits(&mut out).await?;
        }
        out.sessions
            .sort_by(|a, b| b.seconds.total_cmp(&a.seconds).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn mysql_waits(&mut self, out: &mut Snapshot) -> Result<()> {
        let mariadb = self.is_mariadb().await?;
        let sources: &[&str] = match mariadb {
            true => &[MARIADB_WAITS],
            false => &[MYSQL8_WAITS, MYSQL8_METADATA],
        };
        for sql in sources {
            let rows = match self.rows(sql).await {
                Ok(rows) => rows,
                Err(Error::Database(sqlx::Error::Database(e))) => {
                    let missing = match mariadb {
                        true => "PROCESS",
                        false => "PROCESS y SELECT sobre performance_schema",
                    };
                    out.notes.push(format!(
                        "No se puede ver quién bloquea a quién. Falta el permiso {missing}. El servidor dijo: {}",
                        e.message()
                    ));
                    break;
                }
                Err(e) => return Err(e),
            };
            for r in rows {
                let n = |i: usize| r[i].as_deref().and_then(|v| v.parse::<u64>().ok());
                let (Some(waiting), Some(blocker)) = (n(0), n(1)) else {
                    continue;
                };
                if let Some(s) = out.sessions.iter_mut().find(|s| s.id == waiting) {
                    if !s.blocked_by.contains(&blocker) {
                        s.blocked_by.push(blocker);
                    }
                    s.lock = r[2].clone();
                }
            }
        }
        if mariadb {
            out.notes.push(
                "MariaDB no dice qué conexión retiene una tabla completa; ese caso solo se ve como espera."
                    .into(),
            );
        }
        // Sin PROCESS, MySQL solo muestra lo propio y no avisa.
        let grants = self.rows("SHOW GRANTS").await.unwrap_or_default();
        let all = grants.iter().filter_map(|r| r[0].as_deref()).any(|g| {
            g.contains("ON *.*") && (g.contains("PROCESS") || g.contains("ALL PRIVILEGES"))
        });
        if !all {
            out.notes.push(
                "Solo se ven las conexiones de tu usuario, salvo que un rol te dé PROCESS.".into(),
            );
        }
        Ok(())
    }

    /// Cancela la consulta o cierra la conexión de otra sesión, si sigue siendo la misma.
    /// `typed`: el nombre de la base, obligatorio en entornos críticos.
    pub async fn stop(
        &mut self,
        seen: &Activity,
        how: Stop,
        guard: Guard,
        typed: &str,
        database: &str,
    ) -> Result<()> {
        if guard.read_only {
            return Err(Error::ReadOnly);
        }
        if guard.critical && typed != database {
            return Err(Error::WrongName);
        }
        let now = self.activity().await?.sessions;
        if !now.iter().any(|s| s.id == seen.id && s.mark == seen.mark) {
            return Err(other(
                "Esa conexión ya terminó o está ejecutando otra consulta. No se detuvo nada.",
            ));
        }
        let id = seen.id;
        let sql = match (self.engine(), how) {
            (Engine::Postgres, Stop::Query) => format!("SELECT pg_cancel_backend({id})"),
            (Engine::Postgres, Stop::Connection) => format!("SELECT pg_terminate_backend({id})"),
            (Engine::Mysql, Stop::Query) => format!("KILL QUERY {id}"),
            (Engine::Mysql, Stop::Connection) => format!("KILL CONNECTION {id}"),
            (Engine::Mssql, Stop::Connection) => format!("KILL {id}"),
            (Engine::Mssql, Stop::Query) => {
                return Err(other(
                    "SQL Server no cancela la consulta de otra sesión: solo puede cerrar su conexión.",
                ));
            }
            (Engine::Sqlite, _) => return Err(other("SQLite no tiene otras conexiones.")),
        };
        let answer = self.rows(&sql).await?;
        if answer.first().is_some_and(|r| r[0].as_deref() == Some("f")) {
            return Err(other("Esa conexión ya había terminado."));
        }
        Ok(())
    }

    /// Solo lo que el motor informa, con su nombre. Nada se estima.
    pub async fn memory(&mut self) -> Result<Memory> {
        let e = self.engine();
        let mut out = Memory::default();
        // Cada consulta trae nombre, valor y, si es memoria, bytes.
        let sources: Vec<(&str, &str)> = match e {
            Engine::Postgres => {
                out.notes.push("PostgreSQL no informa la memoria total que usa el servidor. Esto es lo configurado y la memoria compartida que sí reporta.".into());
                vec![
                    (
                        "SELECT name, current_setting(name), CASE WHEN unit IN ('kB', '8kB', 'B', 'MB') THEN pg_size_bytes(current_setting(name)) END \
                         FROM pg_settings WHERE name IN ('shared_buffers', 'work_mem', 'maintenance_work_mem', 'temp_buffers', 'wal_buffers', \
                         'effective_cache_size', 'max_connections') AND setting !~ '^-' ORDER BY name",
                        "",
                    ),
                    (
                        "SELECT 'pg_shmem_allocations', pg_size_pretty(SUM(allocated_size)), SUM(allocated_size)::bigint FROM pg_shmem_allocations",
                        "Para ver la memoria compartida asignada falta el rol pg_read_all_stats, o PostgreSQL 13.",
                    ),
                ]
            }
            Engine::Mysql if self.is_mariadb().await? => vec![
                (
                    "SELECT variable_name, variable_value, IF(variable_name = 'MAX_CONNECTIONS', NULL, variable_value) FROM information_schema.global_variables \
                     WHERE variable_name IN ('INNODB_BUFFER_POOL_SIZE', 'KEY_BUFFER_SIZE', 'TMP_TABLE_SIZE', 'SORT_BUFFER_SIZE', 'MAX_CONNECTIONS')",
                    "",
                ),
                (
                    "SELECT variable_name, variable_value, variable_value FROM information_schema.global_status \
                     WHERE variable_name IN ('MEMORY_USED', 'INNODB_BUFFER_POOL_BYTES_DATA', 'INNODB_BUFFER_POOL_BYTES_DIRTY')",
                    "",
                ),
            ],
            Engine::Mysql => vec![
                (
                    "SELECT 'innodb_buffer_pool_size', @@innodb_buffer_pool_size, @@innodb_buffer_pool_size UNION ALL \
                     SELECT 'key_buffer_size', @@key_buffer_size, @@key_buffer_size UNION ALL \
                     SELECT 'tmp_table_size', @@tmp_table_size, @@tmp_table_size UNION ALL \
                     SELECT 'max_connections', @@max_connections, NULL",
                    "",
                ),
                (
                    "SELECT 'memory_summary_global_by_event_name', SUM(current_number_of_bytes_used), SUM(current_number_of_bytes_used) \
                     FROM performance_schema.memory_summary_global_by_event_name",
                    "Para ver la memoria en uso falta SELECT sobre performance_schema.",
                ),
            ],
            Engine::Mssql => vec![(
                "SELECT 'physical_memory_in_use_kb', CAST(physical_memory_in_use_kb AS varchar(20)), CAST(physical_memory_in_use_kb * 1024 AS varchar(20)) FROM sys.dm_os_process_memory UNION ALL \
                     SELECT 'total_physical_memory_kb', CAST(total_physical_memory_kb AS varchar(20)), CAST(total_physical_memory_kb * 1024 AS varchar(20)) FROM sys.dm_os_sys_memory UNION ALL \
                     SELECT 'available_physical_memory_kb', CAST(available_physical_memory_kb AS varchar(20)), CAST(available_physical_memory_kb * 1024 AS varchar(20)) FROM sys.dm_os_sys_memory UNION ALL \
                     SELECT RTRIM(counter_name), CAST(cntr_value AS varchar(20)), CAST(cntr_value * 1024 AS varchar(20)) FROM sys.dm_os_performance_counters \
                     WHERE counter_name IN ('Total Server Memory (KB)', 'Target Server Memory (KB)')",
                "Para ver la memoria falta el permiso VIEW SERVER STATE.",
            )],
            Engine::Sqlite => {
                out.notes.push(
                    "SQLite usa la memoria de Balam; solo se puede ver su configuración.".into(),
                );
                vec![(
                    "SELECT 'cache_size', cache_size, CASE WHEN cache_size < 0 THEN -cache_size * 1024 ELSE cache_size * (SELECT page_size FROM pragma_page_size) END FROM pragma_cache_size",
                    "",
                )]
            }
        };
        for (sql, missing) in sources {
            match self.rows(sql).await {
                Ok(rows) => out.metrics.extend(rows.into_iter().map(|mut r| Metric {
                    name: r[0].take().unwrap_or_default(),
                    bytes: r[2].take().and_then(|b| b.parse().ok()),
                    value: r[1].take().unwrap_or_default(),
                })),
                Err(
                    Error::Database(sqlx::Error::Database(_))
                    | Error::Other(_)
                    | Error::Deadlock(_),
                ) if !missing.is_empty() => {
                    out.notes.push(missing.to_owned());
                }
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
}
