//! Qué puede hacer un comando de MongoDB. Lista permitida: lo que no se conoce no es lectura.

use bson::{Bson, Document};

use crate::{Error, Result, Risk};

const READS: &[&str] = &[
    "aggregate",
    "buildInfo",
    "collStats",
    "connectionStatus",
    "count",
    "dbStats",
    "distinct",
    "explain",
    "find",
    "hello",
    "listCollections",
    "listCommands",
    "listDatabases",
    "listIndexes",
    "ping",
    "serverStatus",
];
const WRITES: &[&str] = &[
    "create",
    "createIndexes",
    "delete",
    "findAndModify",
    "findandmodify",
    "insert",
    "renameCollection",
    "update",
];
const DESTRUCTIVE: &[&str] = &[
    "collMod",
    "compact",
    "convertToCapped",
    "createRole",
    "createUser",
    "drop",
    "dropAllRolesFromDatabase",
    "dropAllUsersFromDatabase",
    "dropDatabase",
    "dropIndexes",
    "dropRole",
    "dropUser",
    "fsync",
    "grantPrivilegesToRole",
    "grantRolesToRole",
    "grantRolesToUser",
    "killOp",
    "replSetReconfig",
    "replSetStepDown",
    "revokePrivilegesFromRole",
    "revokeRolesFromRole",
    "revokeRolesFromUser",
    "setFeatureCompatibilityVersion",
    "setParameter",
    "shutdown",
    "updateRole",
    "updateUser",
];
/// Cambian la identidad o la transacción de una conexión que se comparte, o su cursor lo lleva Balam.
const REFUSED: &[&str] = &[
    "abortTransaction",
    "authenticate",
    "commitTransaction",
    "endSessions",
    "getMore",
    "killCursors",
    "logout",
    "saslContinue",
    "saslStart",
    "startSession",
];
/// Campos que el driver pone, o que esconderían un error de escritura.
const RESERVED: &[&str] = &[
    "apiVersion",
    "autocommit",
    "lsid",
    "startTransaction",
    "txnNumber",
    "writeConcern",
];
const STAGES: &[&str] = &[
    "$addFields",
    "$bucket",
    "$bucketAuto",
    "$collStats",
    "$count",
    "$densify",
    "$documents",
    "$facet",
    "$fill",
    "$geoNear",
    "$graphLookup",
    "$group",
    "$indexStats",
    "$limit",
    "$lookup",
    "$match",
    "$planCacheStats",
    "$project",
    "$redact",
    "$replaceRoot",
    "$replaceWith",
    "$sample",
    "$search",
    "$searchMeta",
    "$set",
    "$setWindowFields",
    "$skip",
    "$sort",
    "$sortByCount",
    "$unionWith",
    "$unset",
    "$unwind",
    "$vectorSearch",
];
/// Corren JavaScript en el servidor: no se puede saber qué hacen.
const SCRIPTS: &[&str] = &["$accumulator", "$function", "$where"];

fn refuse<T>(text: String) -> Result<T> {
    Err(Error::Other(text))
}

pub fn classify(command: &Document) -> Result<Risk> {
    let Some(name) = command.keys().next().map(String::as_str) else {
        return refuse("El comando está vacío.".into());
    };
    if REFUSED.contains(&name) {
        return refuse(format!(
            "«{name}» no se puede usar aquí: afecta la conexión que Balam administra."
        ));
    }
    if let Some(key) = command
        .keys()
        .find(|k| k.starts_with('$') || RESERVED.contains(&k.as_str()))
    {
        return refuse(format!("El campo «{key}» lo administra Balam."));
    }
    if ["tailable", "awaitData"]
        .iter()
        .any(|k| command.contains_key(k))
    {
        return refuse("Las consultas que esperan datos nuevos no están disponibles.".into());
    }
    let script = if command.values().any(has_script) {
        Risk::Write
    } else {
        Risk::Read
    };
    let risk = match name {
        "aggregate" => match command.get("pipeline") {
            Some(p) => pipeline(p),
            None => Risk::Unknown,
        },
        "explain" => match command.get("explain") {
            Some(Bson::Document(inner)) => classify(inner)?,
            _ => Risk::Unknown,
        },
        "update" => each(command.get("updates"), |u| {
            let many = !matches!(u.get("multi"), None | Some(Bson::Boolean(false)));
            many && matches_all(u.get("q"))
        }),
        "delete" => each(command.get("deletes"), |d| {
            let one = matches!(d.get("limit"), Some(Bson::Int32(1) | Bson::Int64(1)))
                || d.get("limit") == Some(&Bson::Double(1.0));
            !one && matches_all(d.get("q"))
        }),
        "renameCollection"
            if !matches!(command.get("dropTarget"), None | Some(Bson::Boolean(false))) =>
        {
            Risk::Destructive
        }
        n if READS.contains(&n) => Risk::Read,
        n if WRITES.contains(&n) => Risk::Write,
        n if DESTRUCTIVE.contains(&n) => Risk::Destructive,
        _ => Risk::Unknown,
    };
    Ok(risk.max(script))
}

fn each(items: Option<&Bson>, everything: impl Fn(&Document) -> bool) -> Risk {
    let Some(Bson::Array(items)) = items else {
        return Risk::Unknown;
    };
    let risk = |item: &Bson| match item {
        Bson::Document(d) if everything(d) => Risk::Destructive,
        Bson::Document(_) => Risk::Write,
        _ => Risk::Unknown,
    };
    items.iter().map(risk).max().unwrap_or(Risk::Write)
}

/// Un filtro vacío, o uno que no filtra aunque tenga algo escrito.
fn matches_all(filter: Option<&Bson>) -> bool {
    let Some(Bson::Document(filter)) = filter else {
        return true;
    };
    filter
        .iter()
        .all(|(key, value)| match (key.as_str(), value) {
            ("$comment", _) => true,
            ("$and", Bson::Array(all)) => all.iter().all(|f| matches_all(Some(f))),
            ("$or", Bson::Array(any)) => any.iter().any(|f| matches_all(Some(f))),
            ("$expr", Bson::Boolean(b)) => *b,
            ("$expr", Bson::Int32(n)) => *n != 0,
            ("_id", Bson::Document(d)) => {
                let exists = d.get("$exists") == Some(&Bson::Boolean(true));
                let not_null = d.get("$ne") == Some(&Bson::Null);
                d.len() == 1 && (exists || not_null)
            }
            _ => false,
        })
}

fn has_script(value: &Bson) -> bool {
    match value {
        Bson::Document(d) => d
            .iter()
            .any(|(k, v)| SCRIPTS.contains(&k.as_str()) || has_script(v)),
        Bson::Array(items) => items.iter().any(has_script),
        _ => false,
    }
}

fn pipeline(stages: &Bson) -> Risk {
    let Bson::Array(stages) = stages else {
        return Risk::Unknown;
    };
    stages.iter().map(stage).max().unwrap_or(Risk::Read)
}

fn stage(stage: &Bson) -> Risk {
    let Bson::Document(stage) = stage else {
        return Risk::Unknown;
    };
    let mut fields = stage.iter();
    let (Some((name, body)), None) = (fields.next(), fields.next()) else {
        return Risk::Unknown;
    };
    let inner = |body: &Bson| match body {
        Bson::Document(d) => d.get("pipeline").map_or(Risk::Read, pipeline),
        _ => Risk::Read,
    };
    match name.as_str() {
        // `$out` reemplaza la colección completa.
        "$out" => Risk::Destructive,
        "$merge" => Risk::Write,
        "$lookup" | "$unionWith" => inner(body),
        "$facet" => match body {
            Bson::Document(d) => d.values().map(pipeline).max().unwrap_or(Risk::Read),
            _ => Risk::Unknown,
        },
        n if STAGES.contains(&n) => Risk::Read,
        _ => Risk::Unknown,
    }
}

/// Lo que no se guarda en el historial.
pub fn sets_secret(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["pwd", "passw", "secret", "contraseña"]
        .iter()
        .any(|w| lower.contains(w))
        && !crate::mongo_text::statement(text, "x")
            .and_then(|s| classify(&s.command))
            .is_ok_and(|risk| risk == Risk::Read)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mongo_text::statement;

    fn risk(text: &str) -> Result<Risk> {
        classify(
            &statement(text, "aves")
                .unwrap_or_else(|e| panic!("{text}: {e}"))
                .command,
        )
    }

    #[test]
    fn only_known_reads_are_reads() {
        for (expected, lines) in [
            (
                Risk::Read,
                &[
                    "db.a.find({})",
                    "db.a.aggregate([{$match: {}}, {$lookup: {from: 'b', pipeline: [{$sort: {a: 1}}], as: 'x'}}])",
                    "db.a.countDocuments()",
                    "db.a.getIndexes()",
                    "{explain: {find: 'a'}}",
                    "show dbs",
                ][..],
            ),
            (
                Risk::Write,
                &[
                    "db.a.insertOne({})",
                    "db.a.aggregate([{$merge: 'b'}])",
                    "db.a.find({$where: 'true'})",
                    "db.a.aggregate([{$project: {x: {$function: {body: 'f', args: [], lang: 'js'}}}}])",
                    "db.a.updateMany({a: 1}, {$set: {b: 1}})",
                    "db.a.updateOne({}, {$set: {b: 1}})",
                    "db.a.deleteOne({})",
                    "db.a.deleteMany({a: 1})",
                    "db.a.findOneAndDelete({})",
                    "{explain: {delete: 'a', deletes: [{q: {a: 1}, limit: 0}]}}",
                ],
            ),
            (
                Risk::Destructive,
                &[
                    "db.a.deleteMany({})",
                    "db.a.updateMany({}, {$set: {b: 1}})",
                    "db.a.deleteMany({$and: [{}, {$comment: 'x'}]})",
                    "db.a.deleteMany({$or: [{a: 1}, {}]})",
                    "db.a.deleteMany({_id: {$exists: true}})",
                    "db.a.deleteMany({$expr: true})",
                    "{delete: 'a', deletes: [{q: {a: 1}, limit: 0}, {q: {}, limit: 0}]}",
                    "{update: 'a', updates: [{q: {}, u: {$set: {b: 1}}, multi: 1}]}",
                    "db.a.aggregate([{$out: 'b'}])",
                    "db.a.aggregate([{$unionWith: {coll: 'b', pipeline: [{$out: 'c'}]}}])",
                    "db.a.drop()",
                    "db.dropDatabase()",
                    "db.a.dropIndex('x')",
                    "db.a.renameCollection('b', true)",
                    "{createUser: 'x'}",
                    "db.adminCommand({shutdown: 1})",
                ],
            ),
            (
                Risk::Unknown,
                &[
                    "{inventado: 1}",
                    "{FIND: 'a'}",
                    "{bulkWrite: 1}",
                    "{mapReduce: 'a'}",
                    "{aggregate: 'a'}",
                    "{aggregate: 'a', pipeline: {}}",
                    "db.a.aggregate([{$changeStream: {}}])",
                    "db.a.aggregate([{$match: {}, $out: 'b'}])",
                    "{delete: 'a', deletes: {}}",
                    "{explain: 1}",
                ],
            ),
        ] {
            for line in lines {
                assert_eq!(risk(line).unwrap(), expected, "{line}");
            }
        }
        for line in [
            "{getMore: 1}",
            "{logout: 1}",
            "{}",
            "{find: 'a', $db: 'otra'}",
            "{insert: 'a', documents: [], writeConcern: {w: 0}}",
            "{find: 'a', tailable: true}",
            "{explain: {logout: 1}}",
        ] {
            assert!(risk(line).is_err(), "{line}");
        }
    }

    #[test]
    fn secrets_stay_out_of_history() {
        assert!(sets_secret("db.runCommand({createUser: 'x', pwd: 'y'})"));
        assert!(sets_secret(
            "db.a.updateOne({a: 1}, {$set: {password: 'y'}})"
        ));
        assert!(sets_secret("{createUser: 'x', pwd: "));
        assert!(!sets_secret("db.a.find({password: {$exists: true}})"));
    }
}
