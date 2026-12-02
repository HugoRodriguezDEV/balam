//! Planes de ejecución de los cuatro motores, en una misma forma de árbol.

use serde::Serialize;
use sqlparser::{ast::Statement, dialect::MsSqlDialect, parser::Parser};

use crate::{
    Confirmation, Engine, Error, Execution, Result, Session,
    conn::{Raw, watched},
    ddl::dialect,
    mssql::Item,
    policy::{batches, classify},
};

#[derive(Debug, Clone, Default, Serialize)]
pub struct Node {
    pub label: String,
    pub details: Vec<String>,
    /// Costo estimado, en la unidad de cada motor. Incluye a los hijos.
    pub cost: Option<f64>,
    /// Tiempo real. Incluye a los hijos.
    pub time_ms: Option<f64>,
    /// Filas por cada vez que se ejecuta el paso.
    pub rows: Option<f64>,
    pub actual_rows: Option<f64>,
    pub full_scan: bool,
    /// La estimación difiere al menos diez veces de lo real.
    pub misestimated: bool,
    /// Parte del total que gasta este paso sin sus hijos, de 0 a 1.
    pub share: Option<f64>,
    pub costliest: bool,
    pub children: Vec<Node>,
}

#[derive(Debug, Serialize)]
pub struct Plan {
    pub root: Node,
    /// Tal como lo entregó el motor.
    pub text: String,
    pub actual: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum Explained {
    Done(Plan),
    #[serde(untagged)]
    Question(Execution),
}

/// Exactamente una consulta explicable. `EXPLAIN` antepuesto a varias ejecutaría las demás.
fn single(sql: &str, e: Engine) -> Result<()> {
    let no = || {
        Error::Other(
            "Elige una sola consulta SELECT, INSERT, UPDATE, DELETE o MERGE para ver su plan."
                .into(),
        )
    };
    // MySQL ejecuta estos comentarios y el analizador no los ve.
    if sql.contains('\0') || e == Engine::Mysql && (sql.contains("/*!") || sql.contains("/*M!")) {
        return Err(no());
    }
    if e == Engine::Mssql {
        // Con `SHOWPLAN_XML` nada se ejecuta mientras sea un solo lote.
        let [batch] = batches(sql)[..] else {
            return Err(no());
        };
        return match Parser::parse_sql(&MsSqlDialect {}, batch) {
            Ok(s) if s.len() != 1 => Err(no()),
            _ => Ok(()),
        };
    }
    match Parser::parse_sql(dialect(e), sql).as_deref() {
        Ok(
            [
                Statement::Query(_)
                | Statement::Insert(_)
                | Statement::Update(_)
                | Statement::Delete(_)
                | Statement::Merge(_),
            ],
        ) => Ok(()),
        _ => Err(no()),
    }
}

impl Session {
    /// `actual` **ejecuta** la consulta, así que siempre pregunta antes.
    pub async fn explain(
        &mut self,
        sql: &str,
        actual: bool,
        confirmation: Option<&Confirmation>,
    ) -> Result<Explained> {
        let e = self.target().engine();
        single(sql, e)?;
        if actual {
            if e == Engine::Sqlite {
                return Err(Error::Other("SQLite solo ofrece el plan estimado.".into()));
            }
            let risk = classify(sql, e);
            // El prefijo evita que esta confirmación sirva para otra cosa.
            let asked = format!("-- Plan real: se ejecuta la consulta\n{sql}");
            if let Some(q) = self.gate(risk, false, true, &asked, confirmation)? {
                return Ok(Explained::Question(q));
            }
            self.begin_if_manual(sql, risk).await?;
        }
        let canceller = self.canceller();
        let running = canceller.start();
        let result = self.plan(sql, actual, e).await;
        drop(running);
        let probed = self.probe().await;
        let (mut root, text) = result?;
        probed?;
        finish(&mut root);
        Ok(Explained::Done(Plan { root, text, actual }))
    }

    async fn plan(&mut self, sql: &str, actual: bool, e: Engine) -> Result<(Node, String)> {
        match e {
            Engine::Postgres => {
                let options = if actual { "ANALYZE, BUFFERS" } else { "COSTS" };
                let text = self.text(&format!("EXPLAIN ({options}) {sql}")).await?;
                Ok((tree(&text), text))
            }
            Engine::Mysql => {
                let version = self.text("SELECT VERSION()").await?;
                if !version.contains("MariaDB") {
                    let verb = if actual {
                        "EXPLAIN ANALYZE"
                    } else {
                        "EXPLAIN FORMAT=TREE"
                    };
                    let text = self.text(&format!("{verb} {sql}")).await;
                    match text {
                        Ok(text) if !text.contains("<not executable") => {
                            return Ok((tree(&text), text));
                        }
                        Err(e) if actual => return Err(e),
                        Ok(_) if actual => {
                            return Err(Error::Other(
                                "MySQL no ofrece el plan real de esta consulta. No se ejecutó."
                                    .into(),
                            ));
                        }
                        // MySQL 5.7, o una escritura sencilla: solo hay plan en JSON.
                        _ => {}
                    }
                }
                let verb = if actual { "ANALYZE" } else { "EXPLAIN" };
                let text = self.text(&format!("{verb} FORMAT=JSON {sql}")).await?;
                let json = serde_json::from_str(&text)
                    .map_err(|_| Error::Other("El servidor devolvió un plan ilegible.".into()))?;
                let mut root = Node {
                    label: "Consulta".into(),
                    ..Node::default()
                };
                json_node(&json, &mut root);
                Ok((root, text))
            }
            Engine::Sqlite => {
                let rows = self
                    .conn
                    .run(&format!("EXPLAIN QUERY PLAN {sql}"))
                    .await?
                    .rows;
                Ok(sqlite(&rows))
            }
            Engine::Mssql => {
                let option = if actual {
                    "STATISTICS XML"
                } else {
                    "SHOWPLAN_XML"
                };
                let mut plans: Vec<String> = Vec::new();
                let mut is_plan = false;
                let collect = |item| {
                    match item {
                        // Las filas de la consulta también llegan, y no interesan.
                        Item::Columns { names, .. } => {
                            is_plan = names.len() == 1 && names[0].contains("XML Showplan");
                        }
                        Item::Row(mut row) if is_plan => plans.extend(row[0].take()),
                        Item::Row(_) => {}
                    }
                    Ok(())
                };
                watched!(&mut self.conn, raw => {
                    let Raw::Mssql(c) = raw else { unreachable!() };
                    c.execute_batch(&format!("SET {option} ON")).await?;
                    let result = c.each(sql, &[], collect).await;
                    // Una sesión que se queda así no ejecuta nada, o lo mezcla con planes.
                    let off = c.execute_batch(&format!("SET {option} OFF")).await;
                    off.map_err(|_| Error::Lost)?;
                    result
                })?;
                let text = plans
                    .pop()
                    .ok_or_else(|| Error::Other("El servidor no devolvió un plan.".into()))?;
                Ok((showplan(&text)?, text))
            }
        }
    }

    /// Una columna de texto, en una o varias filas.
    async fn text(&mut self, sql: &str) -> Result<String> {
        let rows = self.conn.fetch(sql, usize::MAX).await?.rows;
        let lines: Vec<_> = rows.into_iter().filter_map(|mut r| r[0].take()).collect();
        Ok(lines.join("\n"))
    }
}

fn number(text: &str) -> Option<f64> {
    text.trim().parse().ok()
}

/// El valor que sigue a `key` hasta un espacio o paréntesis. De `a..b` interesa `b`.
fn after(text: &str, key: &str) -> Option<f64> {
    let rest = &text[text.find(key)? + key.len()..];
    let value = rest.split([' ', ')']).next()?;
    number(value.rsplit("..").next()?)
}

/// PostgreSQL y MySQL 8 escriben el árbol con sangría y `->`.
fn tree(text: &str) -> Node {
    let mut stack: Vec<(usize, Node)> = Vec::new();
    let mut closing = false;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let indent = line.len() - line.trim_start().len();
        let body = line.trim_start();
        let arrow = body.strip_prefix("->");
        if arrow.is_none() && !stack.is_empty() {
            // Los totales finales empiezan sin sangría: son de la raíz, con lo que les siga.
            closing |= indent == 0;
            let owner = if closing {
                stack.first_mut()
            } else {
                stack.last_mut()
            };
            owner.unwrap().1.details.push(body.to_owned());
            continue;
        }
        let body = arrow.unwrap_or(body).trim();
        while stack.len() > 1 && stack.last().unwrap().0 >= indent {
            fold(&mut stack);
        }
        let end = ["  (cost=", "  (actual ", "  (never", " (cost=", " (actual "]
            .iter()
            .filter_map(|k| body.rfind(k))
            .min()
            .unwrap_or(body.len());
        let (label, numbers) = body.split_at(end);
        let (estimated, real) = match numbers.find("(actual ") {
            Some(i) => numbers.split_at(i),
            None => (numbers, ""),
        };
        let loops = after(real, "loops=").unwrap_or(1.0);
        let scan = [
            "Seq Scan",
            "Parallel Seq Scan",
            "Table scan",
            "Index scan on",
        ];
        stack.push((
            indent,
            Node {
                label: label.trim().to_owned(),
                cost: after(estimated, "cost="),
                rows: after(estimated, "rows="),
                actual_rows: after(real, "rows="),
                time_ms: after(real, "time=").map(|t| t * loops),
                full_scan: scan.iter().any(|s| label.starts_with(s))
                    && !label.contains("<temporary>"),
                details: if loops > 1.0 {
                    vec![format!("Se repite {loops} veces")]
                } else {
                    Vec::new()
                },
                ..Node::default()
            },
        ));
    }
    while stack.len() > 1 {
        fold(&mut stack);
    }
    stack.pop().map(|(_, n)| n).unwrap_or_default()
}

fn fold(stack: &mut Vec<(usize, Node)>) {
    let (_, node) = stack.pop().unwrap();
    stack.last_mut().unwrap().1.children.push(node);
}

/// MariaDB y las versiones de MySQL sin árbol: cada objeto anidado es un paso.
fn json_node(value: &serde_json::Value, node: &mut Node) {
    use serde_json::Value;
    let Value::Object(map) = value else { return };
    let get = |keys: &[&str]| {
        keys.iter().find_map(|k| match map.get(*k)? {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => number(s),
            _ => None,
        })
    };
    node.rows = get(&["rows", "rows_examined_per_scan"]);
    node.actual_rows = get(&["r_rows"]);
    node.cost = get(&["cost"]);
    node.time_ms = get(&["r_total_time_ms"]).or_else(|| {
        let table = get(&["r_table_time_ms"])?;
        Some(table + get(&["r_other_time_ms"]).unwrap_or(0.0))
    });
    if let Some(Value::String(t)) = map.get("table_name") {
        let access = map.get("access_type").and_then(Value::as_str);
        let key = map.get("key").and_then(Value::as_str);
        node.full_scan = matches!(access, Some("ALL" | "index"));
        node.label = format!("{t}: {}", access.unwrap_or("acceso"));
        if let Some(k) = key {
            node.label.push_str(&format!(" con {k}"));
        }
    }
    for (key, value) in map {
        let items: Vec<&Value> = match value {
            Value::Object(_) if key != "cost_info" => vec![value],
            Value::Array(list) if list.iter().any(Value::is_object) => list.iter().collect(),
            Value::String(s) => {
                node.details.push(format!("{key}: {s}"));
                continue;
            }
            _ => continue,
        };
        for item in items {
            // `nested_loop` es una lista de envoltorios con una sola tabla.
            let inner = item.as_object().filter(|m| m.len() == 1);
            let (name, item) = match inner.and_then(|m| m.iter().next()) {
                Some((k, v)) if value.is_array() && v.is_object() => (k, v),
                _ => (key, item),
            };
            let mut child = Node {
                label: name.replace('_', " "),
                ..Node::default()
            };
            json_node(item, &mut child);
            node.children.push(child);
        }
    }
}

fn sqlite(rows: &[Vec<Option<String>>]) -> (Node, String) {
    fn build(
        rows: &[Vec<Option<String>>],
        parent: &str,
        depth: usize,
        text: &mut String,
    ) -> Vec<Node> {
        let mut out = Vec::new();
        for r in rows.iter().filter(|r| r[1].as_deref() == Some(parent)) {
            let label = r[3].clone().unwrap_or_default();
            text.push_str(&format!("{}{label}\n", "  ".repeat(depth)));
            let id = r[0].as_deref().unwrap_or_default();
            out.push(Node {
                full_scan: label.starts_with("SCAN ") && !label.starts_with("SCAN CONSTANT"),
                // Un paso que fuera su propio padre no terminaría nunca.
                children: if id == parent {
                    Vec::new()
                } else {
                    build(rows, id, depth + 1, text)
                },
                label,
                ..Node::default()
            });
        }
        out
    }
    let mut text = String::new();
    let children = build(rows, "0", 0, &mut text);
    let root = Node {
        label: "Consulta".into(),
        children,
        ..Node::default()
    };
    (root, text.trim_end().to_owned())
}

fn showplan(xml: &str) -> Result<Node> {
    let bad = |e: roxmltree::Error| Error::Other(format!("El plan no se pudo leer: {e}"));
    let doc = roxmltree::Document::parse(xml).map_err(bad)?;
    let mut root = Node {
        label: "Consulta".into(),
        ..Node::default()
    };
    if let Some(s) = doc
        .descendants()
        .find(|n| n.has_tag_name_local("StmtSimple"))
    {
        root.label = s.attribute("StatementType").unwrap_or("Consulta").into();
        root.cost = s.attribute("StatementSubTreeCost").and_then(number);
    }
    for m in doc
        .descendants()
        .filter(|n| n.has_tag_name_local("MissingIndex"))
    {
        let table = m.attribute("Table").unwrap_or_default();
        root.details
            .push(format!("SQL Server echa en falta un índice en {table}"));
    }
    operators(doc.root(), &mut root.children);
    Ok(root)
}

trait Local {
    fn has_tag_name_local(&self, name: &str) -> bool;
}

impl Local for roxmltree::Node<'_, '_> {
    /// El espacio de nombres es siempre el mismo y no distingue nada.
    fn has_tag_name_local(&self, name: &str) -> bool {
        self.is_element() && self.tag_name().name() == name
    }
}

/// Los `RelOp` más cercanos: entre uno y otro hay elementos propios de cada operador.
fn operators(from: roxmltree::Node, out: &mut Vec<Node>) {
    for n in from.children().filter(roxmltree::Node::is_element) {
        if !n.has_tag_name_local("RelOp") {
            operators(n, out);
            continue;
        }
        let attr = |k| n.attribute(k);
        let physical = attr("PhysicalOp").unwrap_or("Paso");
        let mut node = Node {
            label: physical.into(),
            cost: attr("EstimatedTotalSubtreeCost").and_then(number),
            rows: attr("EstimateRows").and_then(number),
            full_scan: matches!(
                physical,
                "Table Scan" | "Index Scan" | "Clustered Index Scan"
            ),
            ..Node::default()
        };
        if let Some(logical) = attr("LogicalOp").filter(|l| *l != physical) {
            node.details.push(logical.into());
        }
        let mut own = n.children().flat_map(|c| c.children().chain([c]));
        if let Some(x) = own.find(|x| x.has_tag_name_local("Object")) {
            let name = |k| x.attribute(k).unwrap_or_default().replace(['[', ']'], "");
            node.label.push_str(&format!(" en {}", name("Table")));
            if x.attribute("Index").is_some() {
                node.label.push_str(&format!(" ({})", name("Index")));
            }
        }
        let threads = n
            .children()
            .filter(|c| c.has_tag_name_local("RunTimeInformation"))
            .flat_map(|c| c.children().filter(roxmltree::Node::is_element));
        let (mut rows, mut runs, mut ms, mut any) = (0.0, 0.0, None, false);
        for t in threads {
            let get = |k| t.attribute(k).and_then(number);
            any = true;
            rows += get("ActualRows").unwrap_or(0.0);
            runs += get("ActualExecutions").unwrap_or(0.0);
            // Los hilos corren a la vez: cuenta el más lento.
            if let Some(x) = get("ActualElapsedms") {
                ms = Some(f64::max(ms.unwrap_or(0.0), x));
            }
        }
        if any {
            node.actual_rows = Some(rows / f64::max(runs, 1.0));
            node.time_ms = ms;
        }
        operators(n, &mut node.children);
        out.push(node);
    }
}

/// Marca lo que conviene mirar.
fn finish(root: &mut Node) {
    fn any(n: &Node, f: fn(&Node) -> Option<f64>) -> bool {
        f(n).is_some_and(|v| v > 0.0) || n.children.iter().any(|c| any(c, f))
    }
    let measure: fn(&Node) -> Option<f64> = if any(root, |n| n.time_ms) {
        |n| n.time_ms
    } else {
        |n| n.cost
    };
    /// Lo que cuesta el paso con sus hijos. Donde falta el dato, la suma de ellos.
    fn total(n: &Node, f: fn(&Node) -> Option<f64>) -> f64 {
        f(n).unwrap_or_else(|| n.children.iter().map(|c| total(c, f)).sum())
    }
    fn walk(n: &mut Node, f: fn(&Node) -> Option<f64>, best: &mut f64) {
        let children: f64 = n.children.iter().map(|c| total(c, f)).sum();
        n.share = f(n).map(|v| f64::max(v - children, 0.0));
        *best = f64::max(*best, n.share.unwrap_or(0.0));
        if let (Some(a), Some(b)) = (n.rows, n.actual_rows) {
            let (low, high) = (f64::max(a.min(b), 1.0), a.max(b));
            n.misestimated = high >= 100.0 && high / low >= 10.0;
        }
        for c in &mut n.children {
            walk(c, f, best);
        }
    }
    fn sum(n: &Node) -> f64 {
        n.share.unwrap_or(0.0) + n.children.iter().map(sum).sum::<f64>()
    }
    fn scale(n: &mut Node, total: f64, best: &mut f64) {
        if n.share.is_some_and(|s| s > 0.0 && s >= *best) {
            n.costliest = true;
            *best = f64::INFINITY;
        }
        n.share = n.share.filter(|_| total > 0.0).map(|s| s / total);
        for c in &mut n.children {
            scale(c, total, best);
        }
    }
    let mut best = 0.0;
    walk(root, measure, &mut best);
    let total = sum(root);
    scale(root, total, &mut best);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_statement() {
        for e in [
            Engine::Postgres,
            Engine::Mysql,
            Engine::Sqlite,
            Engine::Mssql,
        ] {
            assert!(single("SELECT 1", e).is_ok());
            assert!(single("DELETE FROM a WHERE b = ';'", e).is_ok());
            for bad in ["SELECT 1; DELETE FROM a", "", "SELECT 1\0"] {
                assert!(single(bad, e).is_err(), "{e:?} {bad}");
            }
        }
        for e in [Engine::Postgres, Engine::Mysql, Engine::Sqlite] {
            for bad in ["DROP TABLE a", "ANALYZE DELETE FROM a", "EXPLAIN SELECT 1"] {
                assert!(single(bad, e).is_err(), "{e:?} {bad}");
            }
        }
        assert!(single("SELECT 1 /*! ; DELETE FROM a */", Engine::Mysql).is_err());
        assert!(single("SET SHOWPLAN_XML OFF\nGO\nDELETE FROM a", Engine::Mssql).is_err());
    }

    #[test]
    fn reads_trees() {
        let text = "Sort  (cost=10.00..12.00 rows=5 width=4) (actual time=1.0..9.0 rows=5000 loops=1)\n  Sort Key: a\n  ->  Nested Loop  (cost=1.00..9.00 rows=5 width=4) (actual time=0.1..8.0 rows=5000 loops=1)\n        ->  Seq Scan on x  (cost=0.00..1.00 rows=5 width=4) (actual time=0.1..0.5 rows=5 loops=1)\n              Filter: (a > 1)\n        ->  Index Scan using i on y  (cost=0.00..1.50 rows=1 width=4) (actual time=0.1..1.0 rows=1 loops=5)\nPlanning:\n  Buffers: shared hit=4";
        let mut root = tree(text);
        finish(&mut root);
        assert_eq!(root.label, "Sort");
        assert_eq!(
            root.details,
            ["Sort Key: a", "Planning:", "Buffers: shared hit=4"]
        );
        assert!(root.misestimated);
        let join = &root.children[0];
        assert_eq!(join.children.len(), 2);
        assert!(join.children[0].full_scan && !join.children[1].full_scan);
        assert_eq!(join.children[1].time_ms, Some(5.0));
        assert!(join.children[1].costliest);

        let text = "-> Sort: q.a\n    -> Inner hash join (q.b = p.b)  (cost=1.1 rows=2)\n        -> Table scan on q  (cost=0.175 rows=2)\n        -> Hash\n            -> Table scan on p  (cost=0.45 rows=2)\n";
        let mut root = tree(text);
        finish(&mut root);
        let join = &root.children[0];
        assert_eq!(join.label, "Inner hash join (q.b = p.b)");
        assert!(join.costliest && join.children[1].children[0].full_scan);
    }
}
