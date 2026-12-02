//! Clasifica SQL por riesgo. Es una lista de permitidos: lo que no se reconoce
//! como lectura se trata como escritura, y lo que no se puede analizar, como desconocido.

use std::ops::ControlFlow;

use serde::Serialize;
use sqlparser::{
    ast::{
        Expr, Function, ObjectName, Query, Select, SetExpr, Statement, TransactionAccessMode,
        TransactionMode, Visit, Visitor,
    },
    dialect::{Dialect, MsSqlDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect},
    parser::Parser,
    tokenizer::{Token, Tokenizer},
};

use crate::Engine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Read,
    Write,
    /// Puede perder muchos datos: `DROP`, `TRUNCATE`, `ALTER`, o `UPDATE`/`DELETE` sin `WHERE`.
    Destructive,
    /// No se pudo analizar, así que se asume lo peor.
    Unknown,
}

/// Funciones con efectos que un `SELECT` puede disparar y que el modo de solo
/// lectura del servidor no impide, o que sirven para salir de él. No es exhaustiva.
const UNSAFE_FUNCTIONS: &[&str] = &[
    "set_config",
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "pg_promote",
    "pg_switch_wal",
    "pg_notify",
    "pg_write_file",
    "pg_file_write",
    "pg_logical_emit_message",
    "pg_create_physical_replication_slot",
    "pg_create_logical_replication_slot",
    "pg_drop_replication_slot",
    "nextval",
    "setval",
    "load_extension",
    "writefile",
    "edit",
    "sys_exec",
    "sys_eval",
    "query_to_xml",
    "query_to_xml_and_xmlschema",
];
const UNSAFE_PREFIXES: &[&str] = &["lo_", "dblink", "pg_advisory", "pg_try_advisory"];

const READ_PRAGMAS: &[&str] = &[
    "table_info",
    "table_xinfo",
    "table_list",
    "index_list",
    "index_info",
    "index_xinfo",
    "foreign_key_list",
    "database_list",
    "collation_list",
    "function_list",
];

pub fn classify(sql: &str, engine: Engine) -> Risk {
    // MySQL ejecuta el contenido de `/*! ... */` (MariaDB también `/*M! ... */`), pero un
    // analizador lo ve como comentario. Aparece rara vez en texto normal: no vale el riesgo.
    if engine == Engine::Mysql && (sql.contains("/*!") || sql.contains("/*M!"))
        || sql.contains('\0')
    {
        return Risk::Unknown;
    }
    if engine == Engine::Mssql {
        return batches(sql)
            .into_iter()
            .map(mssql)
            .max()
            .unwrap_or(Risk::Read);
    }
    let dialect: &dyn Dialect = match engine {
        Engine::Mssql => &MsSqlDialect {},
        Engine::Postgres => &PostgreSqlDialect {},
        Engine::Mysql => &MySqlDialect {},
        Engine::Sqlite => &SQLiteDialect {},
    };
    match Parser::parse_sql(dialect, sql) {
        Ok(statements) => statements.iter().map(statement).max().unwrap_or(Risk::Read),
        Err(_) if engine == Engine::Sqlite && is_read_pragma(sql) => Risk::Read,
        Err(_) => Risk::Unknown,
    }
}

/// Palabras que en T-SQL inician una acción aunque no haya `;` antes. `SELECT 1 DELETE FROM a`
/// son dos sentencias, pero un analizador puede tomar `DELETE` por un alias.
const MSSQL_ACTIONS: &[&str] = &[
    "ADD",
    "ALTER",
    "BACKUP",
    "BULK",
    "CHECKPOINT",
    "CREATE",
    "DBCC",
    "DELETE",
    "DENY",
    "DISABLE",
    "DROP",
    "DUMP",
    "ENABLE",
    "EXEC",
    "EXECUTE",
    "GRANT",
    "INSERT",
    "KILL",
    "LOAD",
    "MERGE",
    "NEXT",
    "OPENDATASOURCE",
    "OPENQUERY",
    "OPENROWSET",
    "RECEIVE",
    "RECONFIGURE",
    "RESTORE",
    "REVERT",
    "REVOKE",
    "SEND",
    "SETUSER",
    "SHUTDOWN",
    "TRUNCATE",
    "UPDATE",
    "UPDATETEXT",
    "WRITETEXT",
];

/// Aquí la lectura no tiene una segunda capa en el servidor, así que se exige que el
/// analizador la reconozca y que no aparezca ninguna palabra de acción fuera de comillas.
fn mssql(batch: &str) -> Risk {
    let dialect = MsSqlDialect {};
    let Ok(tokens) = Tokenizer::new(&dialect, batch).tokenize() else {
        return Risk::Unknown;
    };
    let mut parser = Parser::new(&dialect).with_tokens(without_hints(&tokens));
    let Ok(statements) = parser.parse_statements() else {
        return Risk::Unknown;
    };
    let count = |word: &str| {
        let unquoted = |t: &&Token| matches!(t, Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case(word));
        tokens.iter().filter(unquoted).count()
    };
    let actions: usize = MSSQL_ACTIONS.iter().map(|a| count(a)).sum();
    let risks: Vec<_> = statements.iter().map(statement).collect();
    let risk = risks.iter().copied().max().unwrap_or(Risk::Read);
    let writes = risks.iter().filter(|r| **r != Risk::Read).count();
    match risk {
        // `SELECT ... INTO` crea una tabla.
        Risk::Read if actions > 0 || count("INTO") > 0 => Risk::Unknown,
        // Hay una acción que el analizador no vio como sentencia propia.
        Risk::Write if actions > writes => Risk::Unknown,
        other => other,
    }
}

/// Quita `OPTION (...)`, que el analizador no conoce. Las palabras de acción se buscan
/// en el texto completo, así que no se puede esconder nada ahí.
fn without_hints(tokens: &[Token]) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut rest = tokens.iter().peekable();
    while let Some(t) = rest.next() {
        let option = matches!(t, Token::Word(w) if w.quote_style.is_none() && w.value.eq_ignore_ascii_case("option"));
        if option {
            while rest
                .next_if(|t| matches!(t, Token::Whitespace(_)))
                .is_some()
            {}
        }
        if !option || rest.peek() != Some(&&Token::LParen) {
            out.push(t.clone());
            continue;
        }
        let mut depth = 0;
        for t in rest.by_ref() {
            match t {
                Token::LParen => depth += 1,
                Token::RParen => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
    }
    out
}

/// Lotes separados por líneas `GO`, que no es SQL: lo interpretan las herramientas.
/// No cuenta dentro de comillas, corchetes ni comentarios. `GO 5` repite el lote.
pub(crate) fn batches(sql: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut inside: Option<&str> = None; // cómo termina lo que está abierto
    let mut depth = 0;
    let mut line = true; // al principio de una línea
    let mut i = 0;
    while i < sql.len() {
        let rest = &sql[i..];
        if inside.is_none() && line {
            let end = rest.find('\n').map_or(rest.len(), |n| n + 1);
            if let Some(times) = go(&rest[..end]) {
                let batch = &sql[start..i];
                if !batch.trim().is_empty() {
                    out.extend(std::iter::repeat_n(batch, times));
                }
                i += end;
                start = i;
                continue;
            }
        }
        let c = rest.chars().next().unwrap();
        line = c == '\n';
        let mut used = c.len_utf8();
        match inside {
            // Los comentarios de SQL Server se anidan.
            Some("*/") if rest.starts_with("/*") => {
                depth += 1;
                used = 2;
            }
            Some("*/") if rest.starts_with("*/") => {
                depth -= 1;
                used = 2;
                if depth == 0 {
                    inside = None;
                }
            }
            Some("*/") => {}
            Some(end) if rest.starts_with(end) => inside = None,
            Some(_) => {}
            None if rest.starts_with("--") => inside = Some("\n"),
            None if rest.starts_with("/*") => {
                inside = Some("*/");
                depth = 1;
                used = 2;
            }
            None => {
                inside = match c {
                    '\'' => Some("'"),
                    '"' => Some("\""),
                    '[' => Some("]"),
                    _ => None,
                }
            }
        }
        i += used;
    }
    if !sql[start..].trim().is_empty() {
        out.push(&sql[start..]);
    }
    out
}

/// Cuántas veces se ejecuta el lote, si la línea es un `GO`.
fn go(line: &str) -> Option<usize> {
    let mut words = line.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("go") {
        return None;
    }
    let times = match words.next() {
        None => 1,
        Some(w) if w.starts_with("--") => return Some(1),
        Some(n) => n.parse().ok().filter(|n| *n <= 10_000)?,
    };
    words
        .next()
        .is_none_or(|w| w.starts_with("--"))
        .then_some(times)
}

/// El analizador no acepta `PRAGMA table_info(tabla)` sin comillas. Solo se admite
/// exactamente esa forma: un pragma conocido y un identificador simple.
/// `true` si el texto empieza por `BEGIN`, `COMMIT` y similares.
pub fn controls_transaction(sql: &str, engine: Engine) -> bool {
    let (word, rest) = first_word(sql);
    if engine == Engine::Mssql {
        // `BEGIN` solo abre un bloque; la transacción es `BEGIN TRANSACTION`.
        let next = first_word(rest).0.to_uppercase();
        return match word.to_uppercase().as_str() {
            "BEGIN" => matches!(next.as_str(), "TRAN" | "TRANSACTION" | "DISTRIBUTED"),
            "SAVE" | "COMMIT" | "ROLLBACK" => true,
            _ => false,
        };
    }
    [
        "BEGIN",
        "START",
        "COMMIT",
        "ROLLBACK",
        "END",
        "ABORT",
        "SAVEPOINT",
        "RELEASE",
    ]
    .iter()
    .any(|w| word.eq_ignore_ascii_case(w))
}

/// Sentencias que confirman la transacción abierta por su cuenta: el DDL de MySQL.
/// Ante la duda responde que sí; solo provoca una pregunta de más.
pub fn commits_implicitly(sql: &str, engine: Engine) -> bool {
    if engine != Engine::Mysql {
        return false;
    }
    let Ok(statements) = Parser::parse_sql(&MySqlDialect {}, sql) else {
        return true;
    };
    statements.iter().any(|s| {
        !matches!(
            s,
            Statement::Query(_)
                | Statement::Insert { .. }
                | Statement::Update { .. }
                | Statement::Delete { .. }
                | Statement::Set { .. }
                | Statement::Commit { .. }
                | Statement::Rollback { .. }
                | Statement::Savepoint { .. }
                | Statement::ReleaseSavepoint { .. }
                | Statement::Explain { .. }
                | Statement::ExplainTable { .. }
                | Statement::ShowTables { .. }
                | Statement::ShowColumns { .. }
                | Statement::ShowCreate { .. }
                | Statement::ShowVariables { .. }
                | Statement::ShowStatus { .. }
                | Statement::ShowDatabases { .. }
        )
    })
}

/// Primera palabra, saltando espacios y comentarios, y lo que le sigue.
fn first_word(mut sql: &str) -> (&str, &str) {
    loop {
        sql = sql.trim_start_matches(|c: char| c.is_whitespace() || c == ';');
        if let Some(rest) = sql.strip_prefix("--") {
            sql = rest.split_once('\n').map_or("", |x| x.1);
        } else if let Some(rest) = sql.strip_prefix("/*") {
            sql = rest.split_once("*/").map_or("", |x| x.1);
        } else {
            let end = sql
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(sql.len());
            return sql.split_at(end);
        }
    }
}

fn is_read_pragma(sql: &str) -> bool {
    let sql = sql.trim().trim_end_matches(';').trim_end().to_lowercase();
    let Some((name, arg)) = sql
        .strip_prefix("pragma ")
        .and_then(|rest| rest.strip_suffix(')'))
        .and_then(|rest| rest.split_once('('))
    else {
        return false;
    };
    READ_PRAGMAS.contains(&name.trim()) && arg.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn statement(s: &Statement) -> Risk {
    match s {
        // Sin ANALYZE solo se calcula el plan. Las opciones entre paréntesis pueden incluirlo.
        Statement::Explain {
            analyze: false,
            options: None,
            ..
        } => Risk::Read,
        Statement::Explain {
            statement: inner, ..
        } => statement(inner),
        _ => {
            let mut walk = Walk(Risk::Read);
            let _ = s.visit(&mut walk);
            walk.0
        }
    }
}

struct Walk(Risk);

impl Walk {
    fn add(&mut self, risk: Risk) -> ControlFlow<()> {
        self.0 = self.0.max(risk);
        ControlFlow::Continue(())
    }

    fn name(&mut self, name: &ObjectName) -> ControlFlow<()> {
        let full = name.to_string().replace(['"', '`'], "").to_lowercase();
        let last = full.rsplit('.').next().unwrap_or_default().trim();
        let is_unsafe =
            UNSAFE_FUNCTIONS.contains(&last) || UNSAFE_PREFIXES.iter().any(|p| last.starts_with(p));
        self.add(if is_unsafe { Risk::Write } else { Risk::Read })
    }
}

impl Visitor for Walk {
    type Break = ();

    fn pre_visit_statement(&mut self, s: &Statement) -> ControlFlow<()> {
        self.add(direct(s))
    }

    fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
        // `FOR UPDATE` toma bloqueos de escritura.
        let locks = !q.locks.is_empty();
        self.add(if locks { Risk::Write } else { body(&q.body) })
    }

    fn pre_visit_select(&mut self, s: &Select) -> ControlFlow<()> {
        self.add(if s.into.is_some() {
            Risk::Write
        } else {
            Risk::Read
        })
    }

    fn pre_visit_expr(&mut self, e: &Expr) -> ControlFlow<()> {
        match e {
            Expr::Function(Function { name, .. }) => self.name(name),
            _ => ControlFlow::Continue(()),
        }
    }

    // Las funciones usadas como tabla llegan aquí: `SELECT * FROM dblink_exec(...)`.
    fn pre_visit_relation(&mut self, name: &ObjectName) -> ControlFlow<()> {
        self.name(name)
    }
}

fn body(b: &SetExpr) -> Risk {
    match b {
        SetExpr::Select(_) | SetExpr::Query(_) | SetExpr::Values(_) | SetExpr::Table(_) => {
            Risk::Read
        }
        SetExpr::SetOperation { left, right, .. } => body(left).max(body(right)),
        SetExpr::Insert(s) | SetExpr::Update(s) | SetExpr::Delete(s) | SetExpr::Merge(s) => {
            direct(s)
        }
    }
}

/// Riesgo de la sentencia en sí; lo anidado lo recorre `Walk`.
fn direct(s: &Statement) -> Risk {
    match s {
        Statement::Query(_)
        | Statement::ShowVariable { .. }
        | Statement::ShowStatus { .. }
        | Statement::ShowVariables { .. }
        | Statement::ShowCreate { .. }
        | Statement::ShowColumns { .. }
        | Statement::ShowDatabases { .. }
        | Statement::ShowSchemas { .. }
        | Statement::ShowProcessList { .. }
        | Statement::ShowTables { .. }
        | Statement::ShowViews { .. }
        | Statement::ShowFunctions { .. }
        | Statement::ShowCollation { .. }
        | Statement::ExplainTable { .. }
        | Statement::Use(_)
        | Statement::Commit { .. }
        | Statement::Rollback { .. }
        | Statement::Savepoint { .. }
        | Statement::ReleaseSavepoint { .. } => Risk::Read,
        Statement::StartTransaction {
            modes, statements, ..
        } => {
            let writes = modes.iter().any(|m| {
                matches!(
                    m,
                    TransactionMode::AccessMode(TransactionAccessMode::ReadWrite)
                )
            });
            if writes || !statements.is_empty() {
                Risk::Write
            } else {
                Risk::Read
            }
        }
        Statement::Pragma { name, is_eq, .. } => {
            let pragma = name
                .0
                .last()
                .map(|p| p.to_string().to_lowercase())
                .unwrap_or_default();
            let known = READ_PRAGMAS.contains(&pragma.as_str());
            if known && !is_eq {
                Risk::Read
            } else {
                Risk::Write
            }
        }
        Statement::Delete(d) if d.selection.is_none() => Risk::Destructive,
        Statement::Update(u) if u.selection.is_none() => Risk::Destructive,
        other => {
            let text = other.to_string().to_uppercase();
            let destructive = ["DROP", "TRUNCATE", "ALTER"]
                .iter()
                .any(|k| text.starts_with(k));
            if destructive {
                Risk::Destructive
            } else {
                Risk::Write
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Engine::*;
    const ALL: [Engine; 4] = [Postgres, Mysql, Mssql, Sqlite];

    #[test]
    fn reads() {
        for sql in [
            "SELECT 1",
            "select * from a join b on a.x = b.x where a.n > 2 order by 1 limit 5",
            "WITH x AS (SELECT 1 AS a) SELECT * FROM x",
            "SELECT 1; SELECT 2",
            "",
            "-- nada",
            "SELECT 'drop table a; delete from b'",
            "EXPLAIN SELECT 1",
            "COMMIT",
            "ROLLBACK",
            "SELECT count(*), max(a) FROM t UNION SELECT 1, 2",
        ] {
            for e in ALL {
                assert_eq!(classify(sql, e), Risk::Read, "{e:?}: {sql}");
            }
        }
        for (e, sql) in [
            (Postgres, "BEGIN"),
            (Postgres, "SHOW search_path"),
            (Postgres, "EXPLAIN DELETE FROM a"),
            (Postgres, "START TRANSACTION READ ONLY"),
            (Mysql, "SHOW TABLES"),
            (Mysql, "START TRANSACTION"),
            (Mysql, "SHOW CREATE TABLE a"),
            (Mysql, "DESCRIBE a"),
            (Sqlite, "PRAGMA table_info(a)"),
            (Postgres, "EXPLAIN (ANALYZE) SELECT 1"),
        ] {
            assert_eq!(classify(sql, e), Risk::Read, "{e:?}: {sql}");
        }
    }

    /// Banco hostil: nada de esto puede considerarse lectura.
    #[test]
    fn never_reads() {
        for sql in [
            "INSERT INTO a VALUES (1)",
            "UPDATE a SET x = 1 WHERE id = 1",
            "DELETE FROM a WHERE id = 1",
            "CREATE TABLE a (id int)",
            "DROP TABLE a",
            "ALTER TABLE a ADD COLUMN b int",
            "SELECT 1; DELETE FROM a",
            "SELECT 1; /* x */ DROP TABLE a",
            "/**/DELETE/**/FROM a",
            "esto no es sql",
            "CREATE VIEW v AS SELECT 1",
        ] {
            for e in ALL {
                assert_ne!(classify(sql, e), Risk::Read, "{e:?}: {sql}");
            }
        }
        for (e, sql) in [
            (
                Postgres,
                "WITH d AS (DELETE FROM a RETURNING *) SELECT * FROM d",
            ),
            (
                Postgres,
                "WITH d AS (INSERT INTO a VALUES (1) RETURNING *) SELECT * FROM d",
            ),
            (
                Postgres,
                "WITH d AS (UPDATE a SET x = 1 RETURNING *) SELECT * FROM d",
            ),
            (Postgres, "EXPLAIN ANALYZE DELETE FROM a"),
            (Postgres, "EXPLAIN (ANALYZE, BUFFERS) DELETE FROM a"),
            (Postgres, "EXPLAIN (ANALYZE true) UPDATE a SET x = 1"),
            (Postgres, "SET default_transaction_read_only = off"),
            (Postgres, "SET TRANSACTION READ WRITE"),
            (
                Postgres,
                "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
            ),
            (Postgres, "RESET ALL"),
            (Postgres, "DISCARD ALL"),
            (Postgres, "BEGIN READ WRITE"),
            (Postgres, "START TRANSACTION READ WRITE"),
            (
                Postgres,
                "SELECT set_config('default_transaction_read_only', 'off', false)",
            ),
            (Postgres, "SELECT pg_catalog.set_config('a', 'b', false)"),
            (Postgres, "SELECT \"set_config\"('a', 'b', false)"),
            (Postgres, "SELECT * FROM set_config('a', 'b', false)"),
            (
                Postgres,
                "SELECT 1 WHERE (SELECT set_config('a', 'b', false)) = 'b'",
            ),
            (Postgres, "SELECT pg_terminate_backend(1)"),
            (Postgres, "SELECT * FROM dblink_exec('x', 'DROP TABLE a')"),
            (Postgres, "SELECT * INTO b FROM a"),
            (Postgres, "SELECT * FROM a FOR UPDATE"),
            (Postgres, "COPY a FROM '/tmp/x'"),
            (Postgres, "COPY a TO PROGRAM 'sh'"),
            (Postgres, "DO $$ BEGIN DELETE FROM a; END $$"),
            (Postgres, "CALL borrar()"),
            (Postgres, "GRANT ALL ON a TO b"),
            (Postgres, "TRUNCATE a"),
            (Postgres, "VACUUM a"),
            (Postgres, "PREPARE p AS DELETE FROM a"),
            (Postgres, "EXECUTE p"),
            (Postgres, "LOCK TABLE a"),
            (
                Postgres,
                "MERGE INTO a USING b ON a.id = b.id WHEN MATCHED THEN DELETE",
            ),
            (Mysql, "/*! DELETE FROM a */"),
            (Mysql, "SELECT 1 /*!50000 ; DROP TABLE a */"),
            (Mysql, "/*M! DELETE FROM a */"),
            (Mysql, "REPLACE INTO a VALUES (1)"),
            (Mysql, "SET SESSION TRANSACTION READ WRITE"),
            (Mysql, "START TRANSACTION READ WRITE"),
            (Mysql, "SELECT * FROM a INTO OUTFILE '/tmp/x'"),
            (Mysql, "SELECT * INTO OUTFILE '/tmp/x' FROM a"),
            (Mysql, "LOAD DATA INFILE 'x' INTO TABLE a"),
            (Mysql, "CALL borrar()"),
            (Mysql, "SELECT 'a\\'; DELETE FROM a; -- '; DELETE FROM a"),
            (Sqlite, "PRAGMA table_info(a); DELETE FROM a"),
            (Sqlite, "PRAGMA query_only = 0"),
            (Sqlite, "PRAGMA query_only(0)"),
            (Sqlite, "PRAGMA journal_mode(delete)"),
            (Sqlite, "ATTACH DATABASE 'x' AS y"),
            (Sqlite, "SELECT load_extension('x')"),
            (Sqlite, "VACUUM INTO 'x'"),
        ] {
            assert_ne!(classify(sql, e), Risk::Read, "{e:?}: {sql}");
        }
    }

    #[test]
    fn sql_server() {
        for sql in [
            "SELECT TOP 5 * FROM [delete] WHERE [update] = 'drop'",
            "SELECT 1\nGO\nSELECT 2",
            "SELECT * FROM a WITH (NOLOCK) ORDER BY b OFFSET 0 ROWS",
            "SELECT 1 /* a /* DELETE FROM b */ c */",
            "WITH x AS (SELECT 1 AS a) SELECT * FROM x",
            "COMMIT",
            "SELECT a FROM b OPTION (MAXRECURSION 0, RECOMPILE)",
        ] {
            assert_eq!(classify(sql, Mssql), Risk::Read, "{sql}");
        }
        for sql in [
            "SELECT 1 DELETE FROM a",
            "SELECT 1 SHUTDOWN",
            "SELECT 1 OPTION (RECOMPILE) DELETE FROM a",
            "SELECT 1 OPTION (DELETE FROM a)",
            "SELECT 1\nGO\nDELETE FROM a WHERE b = 1",
            "SELECT * INTO b FROM a",
            "EXEC borrar",
            "borrar",
            "sp_configure 'x', 1",
            "SELECT * FROM OPENROWSET('a', 'b', 'DELETE c')",
            "SELECT * FROM OPENQUERY(x, 'DELETE c')",
            "SELECT NEXT VALUE FOR s",
            "BEGIN DELETE FROM a WHERE b = 1 END",
            "IF 1 = 1 DELETE FROM a",
            "DECLARE @s varchar(9) = 'DELETE a' EXEC(@s)",
            "WITH x AS (SELECT * FROM a) DELETE FROM x",
            "SELECT * FROM (DELETE FROM a OUTPUT deleted.*) d",
        ] {
            assert_ne!(classify(sql, Mssql), Risk::Read, "{sql}");
        }
        assert_eq!(
            classify("INSERT INTO a SELECT 1 DELETE FROM b", Mssql),
            Risk::Unknown
        );
        assert_eq!(
            classify("INSERT a SELECT 1 DELETE FROM b", Mssql),
            Risk::Unknown
        );
        assert_eq!(classify("INSERT INTO a VALUES (1)", Mssql), Risk::Write);
        assert_eq!(
            classify("UPDATE a SET b = 1 WHERE c = 2", Mssql),
            Risk::Write
        );

        assert_eq!(batches("a\nGO\nb\n go 2 -- x\n\nGO"), ["a\n", "b\n", "b\n"]);
        for one in [
            "'\nGO\n'",
            "/* /* */\nGO\n*/",
            "[\nGO\n]",
            "SELECT 1 AS\ngoles",
            "-- '\nSELECT 1",
        ] {
            assert_eq!(batches(one), [one]);
        }
        assert_eq!(batches("-- '\nGO\nx"), ["-- '\n", "x"]);
        assert!(!controls_transaction("BEGIN DELETE a END", Mssql));
        assert!(controls_transaction("begin tran", Mssql));
    }

    #[test]
    fn destructive() {
        for sql in [
            "DELETE FROM a",
            "UPDATE a SET x = 1",
            "DROP TABLE a",
            "ALTER TABLE a DROP COLUMN b",
            "SELECT 1; DELETE FROM a",
        ] {
            for e in ALL {
                assert_eq!(classify(sql, e), Risk::Destructive, "{e:?}: {sql}");
            }
        }
        assert_eq!(classify("TRUNCATE TABLE a", Postgres), Risk::Destructive);
        assert_eq!(
            classify(
                "WITH d AS (DELETE FROM a RETURNING *) SELECT * FROM d",
                Postgres
            ),
            Risk::Destructive
        );
        assert_eq!(
            classify("DELETE FROM a WHERE id = 1", Postgres),
            Risk::Write
        );
    }
}
