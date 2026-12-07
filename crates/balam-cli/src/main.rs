//! `balam-cli`: usa las conexiones de la app de Balam abierta, sin volver a escribir
//! contraseñas. Pensado también para asistentes de IA: con `--json` la salida es estable.

use std::{
    io::{IsTerminal, Read, Write},
    process::ExitCode,
};

use balam_terminal::{CallError, Fail, Request, Response};
use serde_json::Value;

const HELP: &str = "\
balam-cli: usa las conexiones de la app de Balam abierta, sin volver a escribir contraseñas.

Uso:
  balam-cli list                          Conexiones guardadas
  balam-cli tables  <conexión>            Tablas y vistas
  balam-cli columns <conexión> <tabla>    Columnas (esquema.tabla, o solo tabla)
  balam-cli query   <conexión> <sql>      Ejecuta SQL; con «-» lo lee de la entrada estándar
  balam-cli close   <conexión>            Cierra la sesión de la terminal con esa conexión

Opciones:
  --json       Salida en JSON, para scripts y asistentes de IA
  -h, --help   Esta ayuda

<conexión> es el nombre (sin distinguir mayúsculas) o el id que muestra «list».
Balam tiene que estar abierto, con Configuración › Terminal activada.
Las escrituras que piden confirmación, y usar una conexión de producción, se aprueban
en la ventana de Balam. Una conexión en solo lectura rechaza cualquier escritura.

Salida: 0 bien · 1 error · 2 Balam cerrado o terminal apagada · 3 rechazado en Balam · 64 uso incorrecto
";

const USAGE: u8 = 64;

fn main() -> ExitCode {
    let mut json = false;
    let mut words = vec![];
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--json" => json = true,
            "-h" | "--help" | "help" => {
                print!("{HELP}");
                return ExitCode::SUCCESS;
            }
            _ => words.push(arg),
        }
    }
    let request = match parse(&words) {
        Ok(r) => r,
        Err(message) => {
            eprintln!("{message}\n\n{HELP}");
            return ExitCode::from(USAGE);
        }
    };
    let response = balam_terminal::call(&request, |notice| eprintln!("{notice}"));
    match response {
        Ok(Response::Ok { data }) => {
            let mut out = std::io::stdout().lock();
            let text = if json {
                format!("{data}\n")
            } else {
                render(&request, &data)
            };
            // Un `| head` que cierra antes no es un error.
            let _ = out.write_all(text.as_bytes());
            ExitCode::SUCCESS
        }
        Ok(Response::Error { kind, message }) => {
            if json {
                println!(
                    "{}",
                    serde_json::json!({ "error": kind, "message": message })
                );
            }
            eprintln!("{message}");
            ExitCode::from(match kind {
                Fail::Disabled => 2,
                Fail::Refused => 3,
                Fail::NotFound | Fail::Failed => 1,
            })
        }
        Ok(Response::Waiting { .. }) => unreachable!("call solo devuelve la respuesta final"),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(if matches!(e, CallError::NotRunning) {
                2
            } else {
                1
            })
        }
    }
}

fn parse(words: &[String]) -> Result<Request, String> {
    let w: Vec<&str> = words.iter().map(String::as_str).collect();
    let connection = |i: usize| -> Result<String, String> {
        w.get(i)
            .map(|s| s.to_string())
            .ok_or_else(|| "Falta el nombre de la conexión.".into())
    };
    let request = match w.first().copied() {
        None => return Err("Falta el comando.".into()),
        Some("list") => Request::List,
        Some("tables") => Request::Tables {
            connection: connection(1)?,
        },
        Some("columns") => Request::Columns {
            connection: connection(1)?,
            table: w.get(2).ok_or("Falta la tabla.")?.to_string(),
        },
        Some("query") => {
            let sql = match w.get(2..).filter(|rest| !rest.is_empty()) {
                Some(["-"]) => read_stdin()?,
                Some(rest) => rest.join(" "),
                None if !std::io::stdin().is_terminal() => read_stdin()?,
                None => return Err("Falta el SQL.".into()),
            };
            if sql.trim().is_empty() {
                return Err("El SQL está vacío.".into());
            }
            Request::Query {
                connection: connection(1)?,
                sql,
            }
        }
        Some("close") => Request::Close {
            connection: connection(1)?,
        },
        Some(other) => return Err(format!("No conozco el comando «{other}».")),
    };
    let expected = match &request {
        Request::List => 1,
        Request::Tables { .. } | Request::Close { .. } => 2,
        Request::Columns { .. } => 3,
        Request::Query { .. } => usize::MAX,
    };
    if w.len() > expected {
        return Err(format!("Sobra «{}».", w[expected]));
    }
    Ok(request)
}

fn read_stdin() -> Result<String, String> {
    let mut sql = String::new();
    std::io::stdin()
        .read_to_string(&mut sql)
        .map_err(|e| format!("No se pudo leer el SQL: {e}"))?;
    Ok(sql)
}

fn text(v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => if *b { "sí" } else { "no" }.into(),
        other => other.to_string(),
    }
}

fn render(request: &Request, data: &Value) -> String {
    let items = data.as_array().cloned().unwrap_or_default();
    let pick = |fields: &[&str]| -> Vec<Vec<String>> {
        items
            .iter()
            .map(|item| fields.iter().map(|f| text(&item[*f])).collect())
            .collect()
    };
    match request {
        Request::List => table(
            &["nombre", "entorno", "motor", "base", "acceso", "abierta"],
            items
                .iter()
                .map(|p| {
                    vec![
                        text(&p["name"]),
                        match p["environment"].as_str() {
                            Some("production") => "producción".into(),
                            Some("staging") => "pruebas".into(),
                            _ => text(&p["environment"]),
                        },
                        text(&p["engine"]),
                        text(&p["database"]),
                        if p["read_only"] == Value::Bool(true) {
                            "solo lectura"
                        } else {
                            "escritura"
                        }
                        .into(),
                        text(&p["open"]),
                    ]
                })
                .collect(),
        ),
        Request::Tables { .. } => table(
            &["esquema", "nombre", "tipo", "filas aprox."],
            items
                .iter()
                .map(|t| {
                    vec![
                        text(&t["schema"]),
                        text(&t["name"]),
                        if t["view"] == Value::Bool(true) {
                            "vista"
                        } else {
                            "tabla"
                        }
                        .into(),
                        if t["rows"].is_null() {
                            String::new()
                        } else {
                            text(&t["rows"])
                        },
                    ]
                })
                .collect(),
        ),
        Request::Columns { .. } => table(
            &["columna", "tipo", "nulos"],
            pick(&["name", "kind", "nullable"]),
        ),
        Request::Query { .. } => {
            let columns: Vec<String> = data["columns"]
                .as_array()
                .map(|c| c.iter().map(text).collect())
                .unwrap_or_default();
            let affected = data["rows_affected"].as_u64().unwrap_or(0);
            if columns.is_empty() {
                return format!(
                    "{affected} {}\n",
                    if affected == 1 {
                        "fila afectada"
                    } else {
                        "filas afectadas"
                    }
                );
            }
            let rows: Vec<Vec<String>> = data["rows"]
                .as_array()
                .map(|r| {
                    r.iter()
                        .map(|row| {
                            row.as_array()
                                .map(|c| c.iter().map(text).collect())
                                .unwrap_or_default()
                        })
                        .collect()
                })
                .unwrap_or_default();
            let n = rows.len();
            let headers: Vec<&str> = columns.iter().map(String::as_str).collect();
            let mut out = table(&headers, rows);
            out.push_str(&format!(
                "({n} {})\n",
                if n == 1 { "fila" } else { "filas" }
            ));
            if data["truncated"] == Value::Bool(true) {
                out.push_str(
                    "Se muestran solo las primeras filas; usa LIMIT o un WHERE para ver otras.\n",
                );
            }
            out
        }
        Request::Close { .. } => "Sesión cerrada.\n".into(),
    }
}

/// Columnas alineadas; una celda muy larga se recorta para no romper la tabla.
fn table(headers: &[&str], rows: Vec<Vec<String>>) -> String {
    const WIDEST: usize = 60;
    let cut = |s: &str| -> String {
        let s = s.replace(['\n', '\r', '\t'], " ");
        if s.chars().count() > WIDEST {
            s.chars().take(WIDEST - 1).chain(['…']).collect()
        } else {
            s
        }
    };
    let rows: Vec<Vec<String>> = rows
        .iter()
        .map(|r| r.iter().map(|c| cut(c)).collect())
        .collect();
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(cell.chars().count());
            }
        }
    }
    let line = |cells: Vec<&str>| -> String {
        let padded: Vec<String> = cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c}{}", " ".repeat(w - c.chars().count())))
            .collect();
        format!("{}\n", padded.join("  ").trim_end())
    };
    let mut out = line(headers.to_vec());
    out.push_str(&line(
        widths
            .iter()
            .map(|w| "─".repeat(*w))
            .collect::<Vec<_>>()
            .iter()
            .map(String::as_str)
            .collect(),
    ));
    for row in &rows {
        out.push_str(&line(row.iter().map(String::as_str).collect()));
    }
    if rows.is_empty() {
        out.push_str("(ninguna)\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn reads_commands() {
        assert_eq!(parse(&words("list")).unwrap(), Request::List);
        assert_eq!(
            parse(&words("columns Aves public.nidos")).unwrap(),
            Request::Columns {
                connection: "Aves".into(),
                table: "public.nidos".into()
            }
        );
        assert_eq!(
            parse(&words("query Aves select 1 , 2")).unwrap(),
            Request::Query {
                connection: "Aves".into(),
                sql: "select 1 , 2".into()
            }
        );
        assert!(parse(&words("tables")).is_err());
        assert!(parse(&words("list de más")).is_err());
        assert!(parse(&words("borrar Aves")).is_err());
    }

    #[test]
    fn draws_results() {
        let data = serde_json::json!({
            "columns": ["id", "nombre"], "kinds": [], "rows_affected": 0, "truncated": false,
            "rows": [["1", "Tucán"], ["2", null]]
        });
        let out = render(
            &Request::Query {
                connection: "a".into(),
                sql: "x".into(),
            },
            &data,
        );
        assert_eq!(
            out,
            "id  nombre\n──  ──────\n1   Tucán\n2   NULL\n(2 filas)\n"
        );
        let done = serde_json::json!({ "columns": [], "rows": [], "rows_affected": 1, "truncated": false });
        assert_eq!(
            render(
                &Request::Query {
                    connection: "a".into(),
                    sql: "x".into()
                },
                &done
            ),
            "1 fila afectada\n"
        );
    }
}
