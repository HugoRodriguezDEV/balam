//! Documentos BSON como texto y al revés, sin perder tipos, y la sintaxis de `mongosh` que entiende
//! la consola. Aquí no se ejecuta JavaScript: solo se leen valores y una llamada.

use std::fmt::Write;

use bson::{
    Binary, Bson, DateTime, Document, Regex, Timestamp, doc, oid::ObjectId, spec::BinarySubtype,
};

use crate::{Error, Result};

const MAX_DEPTH: usize = 100;

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

/// `null` y los objetos con estas llaves son tipos, como los escribe Compass. Ninguna es operador.
const WRAPPERS: &[&str] = &[
    "$oid",
    "$date",
    "$numberInt",
    "$numberLong",
    "$numberDouble",
    "$numberDecimal",
    "$binary",
    "$uuid",
    "$timestamp",
    "$regularExpression",
    "$minKey",
    "$maxKey",
];

struct Parser<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            at: 0,
            depth: 0,
        }
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn fail<T>(&self, what: &str) -> Result<T> {
        let line = self.text[..self.at].matches('\n').count() + 1;
        let near: String = self.rest().chars().take(20).collect();
        Err(other(match near.is_empty() {
            true => format!("{what} (línea {line}, al final)"),
            false => format!("{what} (línea {line}, cerca de «{near}»)"),
        }))
    }

    fn space(&mut self) -> Result<()> {
        loop {
            self.at += self.rest().len() - self.rest().trim_start().len();
            if self.rest().starts_with("//") {
                self.at += self.rest().find('\n').unwrap_or(self.rest().len());
            } else if self.rest().starts_with("/*") {
                let Some(end) = self.rest().find("*/") else {
                    return self.fail("Falta cerrar el comentario");
                };
                self.at += end + 2;
            } else {
                return Ok(());
            }
        }
    }

    fn peek(&mut self) -> Result<Option<char>> {
        self.space()?;
        Ok(self.rest().chars().next())
    }

    fn eat(&mut self, c: char) -> Result<bool> {
        let found = self.peek()? == Some(c);
        if found {
            self.at += c.len_utf8();
        }
        Ok(found)
    }

    fn expect(&mut self, c: char) -> Result<()> {
        match self.eat(c)? {
            true => Ok(()),
            false => self.fail(&format!("Se esperaba «{c}»")),
        }
    }

    fn word(&mut self) -> Result<&'a str> {
        self.space()?;
        let rest = self.rest();
        let end = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .unwrap_or(rest.len());
        self.at += end;
        Ok(&rest[..end])
    }

    fn string(&mut self) -> Result<String> {
        let Some(quote @ ('"' | '\'')) = self.peek()? else {
            return self.fail("Se esperaba un texto entre comillas");
        };
        self.at += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.rest().chars().next() else {
                return self.fail("Falta cerrar las comillas");
            };
            self.at += c.len_utf8();
            match c {
                c if c == quote => return Ok(out),
                '\n' => return self.fail("Falta cerrar las comillas"),
                '\\' => {
                    let Some(e) = self.rest().chars().next() else {
                        return self.fail("Falta cerrar las comillas");
                    };
                    self.at += e.len_utf8();
                    match e {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        'u' => {
                            let first = self.unit()?;
                            let mut units = vec![first];
                            if (0xd800..0xdc00).contains(&first) && self.rest().starts_with("\\u") {
                                self.at += 2;
                                units.push(self.unit()?);
                            }
                            match String::from_utf16(&units) {
                                Ok(s) => out.push_str(&s),
                                Err(_) => return self.fail("Ese carácter no es válido"),
                            }
                        }
                        '"' | '\'' | '\\' | '/' => out.push(e),
                        _ => return self.fail("Ese escape no es válido"),
                    }
                }
                c => out.push(c),
            }
        }
    }

    fn unit(&mut self) -> Result<u16> {
        let digits = self
            .rest()
            .get(..4)
            .filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()));
        let Some(n) = digits.and_then(|d| u16::from_str_radix(d, 16).ok()) else {
            return self.fail("Ese escape no es válido");
        };
        self.at += 4;
        Ok(n)
    }

    fn number(&mut self) -> Result<Bson> {
        self.space()?;
        let rest = self.rest();
        let sign = usize::from(rest.starts_with(['-', '+']));
        if rest[sign..].starts_with("Infinity") {
            self.at += sign + 8;
            return Ok(Bson::Double(if rest.starts_with('-') {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            }));
        }
        let mut end = sign;
        let bytes = rest.as_bytes();
        while let Some(b) = bytes.get(end) {
            let exponent = matches!(b, b'+' | b'-') && matches!(bytes[end - 1], b'e' | b'E');
            if !(b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E') || exponent) {
                break;
            }
            end += 1;
        }
        let digits = &rest[..end];
        let whole = !digits.contains(['.', 'e', 'E']);
        // `5` es entero y `5.0` es doble: así el texto conserva el tipo.
        let value = match whole {
            true => digits
                .parse::<i32>()
                .map(Bson::Int32)
                .or_else(|_| digits.parse::<i64>().map(Bson::Int64))
                .ok(),
            false => digits
                .parse()
                .ok()
                .filter(|n: &f64| n.is_finite())
                .map(Bson::Double),
        };
        let next = rest[end..].chars().next();
        match value {
            Some(v) if !next.is_some_and(|c| c.is_alphanumeric() || c == '_') => {
                self.at += end;
                Ok(v)
            }
            _ => self.fail("Ese número no es válido"),
        }
    }

    fn regex(&mut self) -> Result<Bson> {
        self.expect('/')?;
        let (mut pattern, mut in_class) = (String::new(), false);
        loop {
            let Some(c) = self.rest().chars().next().filter(|c| *c != '\n') else {
                return self.fail("Falta cerrar la expresión regular");
            };
            self.at += c.len_utf8();
            match c {
                '/' if !in_class => break,
                '\\' => {
                    let Some(e) = self.rest().chars().next() else {
                        return self.fail("Falta cerrar la expresión regular");
                    };
                    self.at += e.len_utf8();
                    if e != '/' {
                        pattern.push('\\');
                    }
                    pattern.push(e);
                    continue;
                }
                '[' => in_class = true,
                ']' => in_class = false,
                _ => {}
            }
            pattern.push(c);
        }
        let rest = self.rest();
        let end = rest
            .find(|c: char| !c.is_alphabetic())
            .unwrap_or(rest.len());
        self.at += end;
        regex(pattern, &rest[..end])
    }

    fn args(&mut self) -> Result<Vec<Bson>> {
        self.expect('(')?;
        self.list(')')
    }

    fn list(&mut self, close: char) -> Result<Vec<Bson>> {
        let mut out = Vec::new();
        loop {
            if self.eat(close)? {
                return Ok(out);
            }
            out.push(self.value()?);
            if !self.eat(',')? {
                self.expect(close)?;
                return Ok(out);
            }
        }
    }

    fn object(&mut self) -> Result<Bson> {
        self.expect('{')?;
        let mut out = Document::new();
        while !self.eat('}')? {
            let key = match self.peek()? {
                Some('"' | '\'') => self.string()?,
                _ => self.word()?.to_owned(),
            };
            if key.is_empty() && !self.text[..self.at].ends_with(['"', '\'']) {
                return self.fail("Se esperaba el nombre de un campo");
            }
            self.expect(':')?;
            if out.contains_key(&key) {
                return self.fail(&format!("El campo «{key}» está repetido"));
            }
            let value = self.value()?;
            out.insert(key, value);
            if !self.eat(',')? {
                self.expect('}')?;
                break;
            }
        }
        match out.keys().next() {
            Some(k) if WRAPPERS.contains(&k.as_str()) => extended(&out),
            _ => Ok(Bson::Document(out)),
        }
    }

    fn value(&mut self) -> Result<Bson> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.fail("Hay demasiados niveles anidados");
        }
        let value = match self.peek()? {
            Some('{') => self.object(),
            Some('[') => {
                self.at += 1;
                self.list(']').map(Bson::Array)
            }
            Some('"' | '\'') => self.string().map(Bson::String),
            Some('/') => self.regex(),
            Some('-' | '+' | '.' | '0'..='9') => self.number(),
            _ => self.named(),
        };
        self.depth -= 1;
        value
    }

    fn named(&mut self) -> Result<Bson> {
        let start = self.at;
        let mut name = self.word()?;
        if name == "new" {
            name = self.word()?;
        }
        let simple = match name {
            "true" => Some(Bson::Boolean(true)),
            "false" => Some(Bson::Boolean(false)),
            "null" => Some(Bson::Null),
            "undefined" => Some(Bson::Undefined),
            "NaN" => Some(Bson::Double(f64::NAN)),
            "Infinity" => Some(Bson::Double(f64::INFINITY)),
            "MinKey" | "MaxKey" => {
                if self.peek()? == Some('(') && !self.args()?.is_empty() {
                    return self.fail("No lleva argumentos");
                }
                Some(if name == "MinKey" {
                    Bson::MinKey
                } else {
                    Bson::MaxKey
                })
            }
            _ => None,
        };
        if let Some(value) = simple {
            return Ok(value);
        }
        if name.is_empty() || self.peek()? != Some('(') {
            self.at = start;
            return self.fail("No se entiende este valor");
        }
        let args = self.args()?;
        match construct(name, &args) {
            Some(value) => Ok(value),
            None => {
                self.at = start;
                self.fail(&format!(
                    "«{name}» no existe o sus argumentos no son válidos"
                ))
            }
        }
    }

    fn end(&mut self) -> Result<()> {
        while self.eat(';')? {}
        match self.peek()? {
            None => Ok(()),
            Some(_) => self.fail("Sobra texto: escribe una sola operación"),
        }
    }
}

fn regex(pattern: String, flags: &str) -> Result<Bson> {
    let mut flags: Vec<char> = flags.chars().collect();
    flags.sort_unstable();
    if flags.iter().any(|f| !"ilmsux".contains(*f)) {
        return Err(other(
            "Esas opciones de la expresión regular no son válidas.",
        ));
    }
    let options = flags.into_iter().collect::<String>();
    match (pattern.try_into(), options.try_into()) {
        (Ok(pattern), Ok(options)) => Ok(Bson::RegularExpression(Regex { pattern, options })),
        _ => Err(other("La expresión regular no es válida.")),
    }
}

fn extended(doc: &Document) -> Result<Bson> {
    let json = Bson::Document(doc.clone()).into_relaxed_extjson();
    match Bson::try_from(json) {
        Ok(Bson::Document(_)) | Err(_) => Err(other(format!(
            "«{}» no tiene un valor válido.",
            doc.keys().next().map_or("", String::as_str)
        ))),
        Ok(value) => Ok(value),
    }
}

fn whole(value: &Bson) -> Option<i64> {
    match value {
        Bson::Int32(n) => Some((*n).into()),
        Bson::Int64(n) => Some(*n),
        Bson::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn construct(name: &str, args: &[Bson]) -> Option<Bson> {
    let text = || args[0].as_str();
    Some(match (name, args.len()) {
        ("ObjectId" | "ObjectID", 0) => ObjectId::new().into(),
        ("ObjectId" | "ObjectID", 1) => ObjectId::parse_str(text()?).ok()?.into(),
        ("ISODate" | "Date", 0) => DateTime::now().into(),
        ("ISODate" | "Date", 1) => match &args[0] {
            Bson::String(s) => date(s)?.into(),
            n => DateTime::from_millis(whole(n)?).into(),
        },
        ("NumberInt" | "Int32", 1) => Bson::Int32(whole(&args[0])?.try_into().ok()?),
        ("NumberLong" | "Long", 1) => Bson::Int64(whole(&args[0])?),
        ("Double", 1) => Bson::Double(match &args[0] {
            Bson::Double(n) => *n,
            n => whole(n)? as f64,
        }),
        ("NumberDecimal" | "Decimal128", 1) => Bson::Decimal128(text()?.parse().ok()?),
        ("UUID", 1) => {
            let hex = text()?.replace('-', "");
            let bytes = (hex.len() == 32 && hex.is_ascii()).then(|| {
                (0..32)
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
                    .collect::<Option<Vec<_>>>()
            })??;
            Bson::Binary(Binary {
                subtype: BinarySubtype::Uuid,
                bytes,
            })
        }
        ("BinData", 2) => {
            let subtype = u8::try_from(whole(&args[0])?).ok()?;
            Bson::Binary(Binary::from_base64(args[1].as_str()?, BinarySubtype::from(subtype)).ok()?)
        }
        ("Timestamp", 2) => Bson::Timestamp(Timestamp {
            time: whole(&args[0])?.try_into().ok()?,
            increment: whole(&args[1])?.try_into().ok()?,
        }),
        ("RegExp", 1 | 2) => {
            let flags = args.get(1).map_or(Some(""), Bson::as_str)?;
            regex(text()?.to_owned(), flags).ok()?
        }
        ("EJSON", 1) => serde_json::from_str::<serde_json::Value>(text()?)
            .ok()?
            .try_into()
            .ok()?,
        _ => return None,
    })
}

fn date(text: &str) -> Option<DateTime> {
    if text.len() == 10 {
        return DateTime::parse_rfc3339_str(format!("{text}T00:00:00Z")).ok();
    }
    DateTime::parse_rfc3339_str(text).ok()
}

fn quote(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

fn plain(key: &str) -> bool {
    !key.is_empty()
        && !key.starts_with(|c: char| c.is_ascii_digit())
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// Un valor en una línea. Leerlo de nuevo da el mismo valor y el mismo tipo.
pub fn inline(value: &Bson) -> String {
    let mut out = String::new();
    write(value, None, &mut out);
    out
}

/// Un documento en varias líneas, para editarlo.
pub fn pretty(doc: &Document) -> String {
    let mut out = String::new();
    write_document(doc, Some(0), &mut out);
    out
}

fn block(open: char, close: char, indent: Option<usize>, items: Vec<String>, out: &mut String) {
    out.push(open);
    if !items.is_empty() {
        let (first, between, last) = match indent {
            Some(n) => (
                format!("\n{}", " ".repeat(n + 2)),
                format!(",\n{}", " ".repeat(n + 2)),
                format!("\n{}", " ".repeat(n)),
            ),
            None => (" ".into(), ", ".into(), " ".into()),
        };
        out.push_str(&first);
        out.push_str(&items.join(&between));
        out.push_str(&last);
    }
    out.push(close);
}

fn write_document(doc: &Document, indent: Option<usize>, out: &mut String) {
    let item = |(key, value): (&String, &Bson)| {
        let mut text = match plain(key) {
            true => format!("{key}: "),
            false => format!("{}: ", quote(key)),
        };
        write(value, indent.map(|n| n + 2), &mut text);
        text
    };
    block('{', '}', indent, doc.iter().map(item).collect(), out);
}

fn write(value: &Bson, indent: Option<usize>, out: &mut String) {
    let done = match value {
        Bson::Document(d) => {
            write_document(d, indent, out);
            Ok(())
        }
        Bson::Array(items) => {
            let item = |v| {
                let mut text = String::new();
                write(v, indent.map(|n| n + 2), &mut text);
                text
            };
            block('[', ']', indent, items.iter().map(item).collect(), out);
            Ok(())
        }
        Bson::Double(n) if n.is_nan() => write!(out, "NaN"),
        Bson::Double(n) if n.is_infinite() => {
            write!(out, "{}Infinity", if *n < 0.0 { "-" } else { "" })
        }
        Bson::Double(n) => write!(out, "{n:?}"),
        Bson::String(s) => write!(out, "{}", quote(s)),
        Bson::Boolean(b) => write!(out, "{b}"),
        Bson::Null => write!(out, "null"),
        Bson::Undefined => write!(out, "undefined"),
        Bson::Int32(n) => write!(out, "{n}"),
        Bson::Int64(n) => write!(out, "NumberLong(\"{n}\")"),
        Bson::Decimal128(n) => write!(out, "NumberDecimal(\"{n}\")"),
        Bson::ObjectId(id) => write!(out, "ObjectId(\"{id}\")"),
        Bson::DateTime(d) => match d.try_to_rfc3339_string() {
            Ok(text) if date(&text) == Some(*d) => write!(out, "ISODate(\"{text}\")"),
            _ => write!(out, "ISODate(NumberLong(\"{}\"))", d.timestamp_millis()),
        },
        Bson::Timestamp(t) => write!(out, "Timestamp({}, {})", t.time, t.increment),
        Bson::Binary(b) if b.subtype == BinarySubtype::Uuid && b.bytes.len() == 16 => {
            let hex: String = b.bytes.iter().map(|b| format!("{b:02x}")).collect();
            write!(
                out,
                "UUID(\"{}-{}-{}-{}-{}\")",
                &hex[..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20],
                &hex[20..]
            )
        }
        Bson::RegularExpression(r) => write!(
            out,
            "RegExp({}, {})",
            quote(r.pattern.as_str()),
            quote(r.options.as_str())
        ),
        Bson::MinKey => write!(out, "MinKey()"),
        Bson::MaxKey => write!(out, "MaxKey()"),
        // Binarios y tipos en desuso.
        v => {
            let json = v.clone().into_canonical_extjson().to_string();
            write!(out, "EJSON({})", quote(&json))
        }
    };
    // Escribir en un `String` no falla.
    debug_assert!(done.is_ok());
}

pub fn parse(text: &str) -> Result<Bson> {
    let mut p = Parser::new(text);
    let value = p.value()?;
    p.end()?;
    Ok(value)
}

pub fn parse_document(text: &str) -> Result<Document> {
    match parse(text)? {
        Bson::Document(d) => Ok(d),
        _ => Err(other("Se esperaba un documento entre llaves.")),
    }
}

/// Lo que la consola mandará al servidor.
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub db: String,
    pub command: Document,
}

/// Una operación de `mongosh`, o el comando como documento.
pub fn statement(text: &str, db: &str) -> Result<Statement> {
    let mut p = Parser::new(text);
    let here = |command| Statement {
        db: db.to_owned(),
        command,
    };
    if p.peek()? == Some('{') {
        let Bson::Document(command) = p.value()? else {
            return p.fail("Se esperaba un comando");
        };
        p.end()?;
        return Ok(here(command));
    }
    match p.word()? {
        "show" => {
            let what = p.word()?;
            p.end()?;
            return match what {
                "dbs" | "databases" => Ok(Statement {
                    db: "admin".into(),
                    command: doc! { "listDatabases": 1 },
                }),
                "collections" | "tables" => {
                    Ok(here(doc! { "listCollections": 1, "nameOnly": true }))
                }
                _ => Err(other("Se puede usar show dbs o show collections.")),
            };
        }
        "db" => {}
        "use" => return Err(other("Elige la base en la lista de la izquierda.")),
        _ => {
            return Err(other(
                "Escribe una operación como db.coleccion.find({ campo: 1 }), o un comando como { ping: 1 }.",
            ));
        }
    }
    let mut names = Vec::new();
    loop {
        if p.eat('[')? {
            names.push(p.string()?);
            p.expect(']')?;
            continue;
        }
        p.expect('.')?;
        let word = p.word()?;
        if word.is_empty() {
            return p.fail("Se esperaba un nombre");
        }
        if p.peek()? != Some('(') {
            names.push(word.to_owned());
            continue;
        }
        if names.is_empty() && word == "getCollection" {
            match p.args()?.as_slice() {
                [Bson::String(name)] => names.push(name.clone()),
                _ => return p.fail("getCollection lleva el nombre de la colección"),
            }
            continue;
        }
        let args = p.args()?;
        let mut chain = Vec::new();
        while p.eat('.')? {
            chain.push((p.word()?, p.args()?));
        }
        p.end()?;
        return match names.is_empty() {
            true if chain.is_empty() => on_database(word, args, db),
            true => Err(other(format!("db.{word} no admite más llamadas."))),
            false => on_collection(&names.join("."), word, args, chain, db),
        };
    }
}

/// Los argumentos de una llamada, en orden. Al final no debe sobrar ninguno.
struct Args {
    method: String,
    left: std::vec::IntoIter<Bson>,
}

impl Args {
    fn new(method: &str, args: Vec<Bson>) -> Self {
        Self {
            method: method.to_owned(),
            left: args.into_iter(),
        }
    }

    fn bad<T>(&self, what: &str) -> Result<T> {
        Err(other(format!("{}: {what}", self.method)))
    }

    fn doc(&mut self) -> Result<Document> {
        match self.left.next() {
            Some(Bson::Document(d)) => Ok(d),
            _ => self.bad("falta un documento entre llaves."),
        }
    }

    fn doc_or_empty(&mut self) -> Result<Document> {
        match self.left.next() {
            None | Some(Bson::Undefined | Bson::Null) => Ok(Document::new()),
            Some(Bson::Document(d)) => Ok(d),
            Some(_) => self.bad("se esperaba un documento entre llaves."),
        }
    }

    fn string(&mut self) -> Result<String> {
        match self.left.next() {
            Some(Bson::String(s)) => Ok(s),
            _ => self.bad("falta un texto entre comillas."),
        }
    }

    fn array(&mut self) -> Result<Vec<Bson>> {
        match self.left.next() {
            Some(Bson::Array(a)) => Ok(a),
            _ => self.bad("falta una lista entre corchetes."),
        }
    }

    /// Operadores como `$set`, o una lista de etapas. Un documento suelto reemplazaría todo.
    fn update(&mut self) -> Result<Bson> {
        match self.left.next() {
            Some(Bson::Array(a)) => Ok(Bson::Array(a)),
            Some(Bson::Document(d)) if !d.is_empty() && d.keys().all(|k| k.starts_with('$')) => {
                Ok(Bson::Document(d))
            }
            _ => self.bad("usa operadores como { $set: { … } }; para cambiar todo el documento usa replaceOne."),
        }
    }

    fn replacement(&mut self) -> Result<Document> {
        let doc = self.doc()?;
        match doc.keys().any(|k| k.starts_with('$')) {
            true => self.bad("el documento nuevo no lleva operadores."),
            false => Ok(doc),
        }
    }

    fn end(mut self) -> Result<()> {
        match self.left.next() {
            None => Ok(()),
            Some(_) => self.bad("sobran argumentos."),
        }
    }
}

/// Une opciones sin dejar que reemplacen lo que ya se decidió, como el filtro.
fn with(mut base: Document, options: Document) -> Result<Document> {
    for (key, value) in options {
        if base.contains_key(&key) {
            return Err(other(format!("La opción «{key}» no se puede usar aquí.")));
        }
        base.insert(key, value);
    }
    Ok(base)
}

fn on_database(method: &str, args: Vec<Bson>, db: &str) -> Result<Statement> {
    let mut args = Args::new(method, args);
    let mut target = db;
    let command = match method {
        "runCommand" => args.doc()?,
        "adminCommand" => {
            target = "admin";
            args.doc()?
        }
        "dropDatabase" => doc! { "dropDatabase": 1 },
        "createCollection" => with(doc! { "create": args.string()? }, args.doc_or_empty()?)?,
        "getCollectionNames" => doc! { "listCollections": 1, "nameOnly": true },
        "getCollectionInfos" => doc! { "listCollections": 1 },
        "stats" => doc! { "dbStats": 1 },
        "aggregate" => {
            let pipeline = args.array()?;
            with(
                doc! { "aggregate": 1, "pipeline": pipeline },
                args.doc_or_empty()?,
            )?
        }
        _ => {
            return Err(other(format!(
                "db.{method} no está disponible. Usa db.runCommand({{ … }})."
            )));
        }
    };
    args.end()?;
    Ok(Statement {
        db: target.to_owned(),
        command,
    })
}

fn on_collection(
    name: &str,
    method: &str,
    args: Vec<Bson>,
    chain: Vec<(&str, Vec<Bson>)>,
    db: &str,
) -> Result<Statement> {
    let mut args = Args::new(method, args);
    let mut target = db;
    let mut command = match method {
        "find" | "findOne" => {
            let mut c = doc! { "find": name, "filter": args.doc_or_empty()? };
            let projection = args.doc_or_empty()?;
            if !projection.is_empty() {
                c.insert("projection", projection);
            }
            let mut c = with(c, args.doc_or_empty()?)?;
            if method == "findOne" {
                c.insert("limit", 1);
            }
            c
        }
        "aggregate" => {
            let pipeline = args.array()?;
            with(
                doc! { "aggregate": name, "pipeline": pipeline },
                args.doc_or_empty()?,
            )?
        }
        "countDocuments" => {
            let pipeline = vec![
                doc! { "$match": args.doc_or_empty()? },
                doc! { "$group": { "_id": null, "n": { "$sum": 1 } } },
            ];
            with(
                doc! { "aggregate": name, "pipeline": pipeline },
                args.doc_or_empty()?,
            )?
        }
        "estimatedDocumentCount" => doc! { "count": name },
        "distinct" => {
            let key = args.string()?;
            with(
                doc! { "distinct": name, "key": key, "query": args.doc_or_empty()? },
                args.doc_or_empty()?,
            )?
        }
        "insertOne" => {
            let document = args.doc()?;
            with(
                doc! { "insert": name, "documents": [document] },
                args.doc_or_empty()?,
            )?
        }
        "insertMany" => {
            let documents = args.array()?;
            with(
                doc! { "insert": name, "documents": documents },
                args.doc_or_empty()?,
            )?
        }
        "updateOne" | "updateMany" | "replaceOne" => {
            let q = args.doc()?;
            let u = match method {
                "replaceOne" => Bson::Document(args.replacement()?),
                _ => args.update()?,
            };
            let one = with(
                doc! { "q": q, "u": u, "multi": method == "updateMany" },
                args.doc_or_empty()?,
            )?;
            doc! { "update": name, "updates": [one] }
        }
        "deleteOne" | "deleteMany" => {
            let q = args.doc()?;
            let limit = i32::from(method == "deleteOne");
            let one = with(doc! { "q": q, "limit": limit }, args.doc_or_empty()?)?;
            doc! { "delete": name, "deletes": [one] }
        }
        "findOneAndUpdate" | "findOneAndReplace" | "findOneAndDelete" => {
            let mut c = doc! { "findAndModify": name, "query": args.doc()? };
            match method {
                "findOneAndUpdate" => c.insert("update", args.update()?),
                "findOneAndReplace" => c.insert("update", args.replacement()?),
                _ => c.insert("remove", true),
            };
            let mut options = args.doc_or_empty()?;
            if let Some(when) = options.remove("returnDocument") {
                c.insert("new", when.as_str() == Some("after"));
            }
            if let Some(fields) = options.remove("projection") {
                c.insert("fields", fields);
            }
            with(c, options)?
        }
        "createIndex" => {
            let key = args.doc()?;
            let mut options = args.doc_or_empty()?;
            let parts = key.iter().map(|(k, v)| match v {
                Bson::String(s) => format!("{k}_{s}"),
                v => format!("{k}_{}", whole(v).unwrap_or(1)),
            });
            let default = parts.collect::<Vec<_>>().join("_");
            let index_name = options.remove("name").unwrap_or(Bson::String(default));
            let index = with(doc! { "key": key, "name": index_name }, options)?;
            doc! { "createIndexes": name, "indexes": [index] }
        }
        "dropIndex" => doc! { "dropIndexes": name, "index": args.string()? },
        "getIndexes" => doc! { "listIndexes": name },
        "drop" => doc! { "drop": name },
        "stats" => doc! { "collStats": name },
        "renameCollection" => {
            target = "admin";
            let to = args.string()?;
            let mut c =
                doc! { "renameCollection": format!("{db}.{name}"), "to": format!("{db}.{to}") };
            if let Some(drop) = args.left.next() {
                c.insert("dropTarget", drop);
            }
            c
        }
        _ => {
            return Err(other(format!(
                "{method} no está disponible. Usa db.runCommand({{ … }})."
            )));
        }
    };
    args.end()?;
    for (call, given) in chain {
        let allowed = match method {
            "find" => &[
                "sort",
                "limit",
                "skip",
                "projection",
                "project",
                "hint",
                "collation",
                "maxTimeMS",
            ][..],
            _ => &[],
        };
        let cursor = matches!(method, "find" | "aggregate" | "findOne");
        if cursor && given.is_empty() && matches!(call, "toArray" | "pretty") {
            continue;
        }
        let (true, [value]) = (allowed.contains(&call), given.as_slice()) else {
            return Err(other(format!(
                "No se puede usar .{call}(…) después de {method}."
            )));
        };
        let key = if call == "project" {
            "projection"
        } else {
            call
        };
        command.insert(key, value.clone());
    }
    Ok(Statement {
        db: target.to_owned(),
        command,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(a: &Bson, b: &Bson) -> bool {
        // `NaN` no es igual a sí mismo.
        format!("{a:?}") == format!("{b:?}")
    }

    #[test]
    fn types_survive_the_round_trip() {
        let doc = doc! {
            "_id": ObjectId::parse_str("65a000000000000000000001").unwrap(),
            "entero": 5, "largo": 5_i64, "doble": 5.0, "chico": -0.0, "grande": 1e100, "exacto": i64::MIN,
            "nan": f64::NAN, "inf": f64::NEG_INFINITY,
            "decimal": Bson::Decimal128("1.50".parse().unwrap()),
            "fecha": DateTime::from_millis(1_700_000_000_123), "vieja": DateTime::from_millis(-62_200_000_000_000),
            "lejana": DateTime::from_millis(i64::MAX), "marca": Timestamp { time: 7, increment: 2 },
            "uuid": Binary { subtype: BinarySubtype::Uuid, bytes: vec![7; 16] },
            "bytes": Binary { subtype: BinarySubtype::Generic, bytes: vec![0, 255] },
            "patron": regex("a/b\"\\d".into(), "im").unwrap(),
            "codigo": Bson::JavaScriptCode("function(){}".into()), "simbolo": Bson::Symbol("s".into()),
            "nada": null, "indefinido": Bson::Undefined, "min": Bson::MinKey, "max": Bson::MaxKey,
            "con espacio": "comillas \" y \\ y\nsalto", "": 1, "1a": 2, "$x": 3, "ñandú": "🐆\u{0}\u{2028}",
            "lista": [1, 2.5, [], {}, { "a": [true] }],
        };
        for text in [pretty(&doc), inline(&Bson::Document(doc.clone()))] {
            let back = parse(&text).unwrap_or_else(|e| panic!("{e}\n{text}"));
            assert!(
                same(&back, &Bson::Document(doc.clone())),
                "{text}\n{back:?}"
            );
        }
    }

    #[test]
    fn reads_what_people_paste() {
        let pasted = r#"{ // comentario
            'a': 1, b: /x\/[/]y/i, "c": {"$oid": "65a000000000000000000001"}, d: new Date("2026-01-02"),
            e: { "$numberLong": "9" }, f: [1, 2,], /* otro */ g: 3000000000, }"#;
        let d = parse_document(pasted).unwrap();
        assert_eq!(d.get("e"), Some(&Bson::Int64(9)));
        assert_eq!(d.get("g"), Some(&Bson::Int64(3_000_000_000)));
        assert!(d.get_object_id("c").is_ok() && d.get_datetime("d").is_ok());
        assert_eq!(d.get("b"), Some(&regex("x/[/]y".into(), "i").unwrap()));
        for bad in [
            "{a: 1, a: 2}",
            "{a: 1} x",
            "{a 1}",
            "{a: }",
            "{: 1}",
            "[1",
            "{a: 'x}",
            "{a: 1x}",
            "{a: 1e999}",
            "{a: otra()}",
            "{a: ObjectId('z')}",
            "{a: {$oid: 'z'}}",
            "{a: function() {}}",
            "{a: 1--2}",
            "1",
            "",
            "-",
        ] {
            assert!(parse_document(bad).is_err(), "{bad}");
        }
        assert!(parse(&"[".repeat(100_000)).is_err());
    }

    #[test]
    fn reads_shell_calls() {
        let command = |text: &str| {
            statement(text, "aves")
                .unwrap_or_else(|e| panic!("{text}: {e}"))
                .command
        };
        assert_eq!(
            command("db.a.b.find({x: 1}, {y: 1}).sort({x: -1}).limit(5).toArray();"),
            doc! { "find": "a.b", "filter": { "x": 1 }, "projection": { "y": 1 }, "sort": { "x": -1 }, "limit": 5 }
        );
        assert_eq!(command("db['a b'].drop()"), doc! { "drop": "a b" });
        assert_eq!(
            command("db.getCollection('a').deleteMany({})"),
            doc! { "delete": "a", "deletes": [{ "q": {}, "limit": 0 }] }
        );
        assert_eq!(
            command("db.a.updateMany({}, {$set: {x: 1}}, {upsert: true})"),
            doc! { "update": "a", "updates": [{ "q": {}, "u": { "$set": { "x": 1 } }, "multi": true, "upsert": true }] }
        );
        assert_eq!(command("{ ping: 1 }"), doc! { "ping": 1 });
        let rename = statement("db.a.renameCollection('b')", "aves").unwrap();
        assert_eq!(rename.db, "admin");
        assert_eq!(
            rename.command,
            doc! { "renameCollection": "aves.a", "to": "aves.b" }
        );
        for bad in [
            "db.a.updateOne({}, {x: 1})",
            "db.a.updateMany({}, {})",
            "db.a.replaceOne({}, {$set: {x: 1}})",
            "db.a.deleteOne({a: 1}, {limit: 0})",
            "db.a.updateOne({a: 1}, {$set: {a: 2}}, {multi: true})",
            "db.a.deleteMany()",
            "db.a.find({}).forEach(x)",
            "db.a.drop(); db.b.drop()",
            "db.a.deleteOne({a: 1}).limit(0)",
            "use otra",
            "db.a",
            "db",
            "rs.status()",
            "db.a.find({}, {}, {filter: {}})",
            "db.dropDatabase().x()",
        ] {
            assert!(statement(bad, "aves").is_err(), "{bad}");
        }
    }
}
