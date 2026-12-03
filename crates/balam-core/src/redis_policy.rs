//! Qué tan peligroso es un comando de Redis. Es una lista de permitidos: lo que no está se trata
//! como desconocido, porque Redis no tiene un modo de solo lectura por sesión que lo respalde.

use crate::{Error, Result, Risk};

/// Solo leen, con cualquier argumento.
const READS: &[&str] = &[
    "BITCOUNT",
    "BITFIELD_RO",
    "BITPOS",
    "DBSIZE",
    "DUMP",
    "ECHO",
    "EXISTS",
    "EXPIRETIME",
    "GEODIST",
    "GEOHASH",
    "GEOPOS",
    "GEORADIUSBYMEMBER_RO",
    "GEORADIUS_RO",
    "GEOSEARCH",
    "GET",
    "GETBIT",
    "GETRANGE",
    "HEXISTS",
    "HEXPIRETIME",
    "HGET",
    "HGETALL",
    "HKEYS",
    "HLEN",
    "HMGET",
    "HPEXPIRETIME",
    "HPTTL",
    "HRANDFIELD",
    "HSCAN",
    "HSTRLEN",
    "HTTL",
    "HVALS",
    "INFO",
    "LASTSAVE",
    "LCS",
    "LINDEX",
    "LLEN",
    "LOLWUT",
    "LPOS",
    "LRANGE",
    "MGET",
    "PEXPIRETIME",
    "PING",
    "PTTL",
    "RANDOMKEY",
    "ROLE",
    "SCAN",
    "SCARD",
    "SDIFF",
    "SINTER",
    "SINTERCARD",
    "SISMEMBER",
    "SMEMBERS",
    "SMISMEMBER",
    "SORT_RO",
    "SRANDMEMBER",
    "SSCAN",
    "STRLEN",
    "SUBSTR",
    "SUNION",
    "TIME",
    "TTL",
    "TYPE",
    "XLEN",
    "XPENDING",
    "XRANGE",
    "XREAD",
    "XREVRANGE",
    "ZCARD",
    "ZCOUNT",
    "ZDIFF",
    "ZINTER",
    "ZINTERCARD",
    "ZLEXCOUNT",
    "ZMSCORE",
    "ZRANDMEMBER",
    "ZRANGE",
    "ZRANGEBYLEX",
    "ZRANGEBYSCORE",
    "ZRANK",
    "ZREVRANGE",
    "ZREVRANGEBYLEX",
    "ZREVRANGEBYSCORE",
    "ZREVRANK",
    "ZSCAN",
    "ZSCORE",
    "ZUNION",
];

/// Leen solo con estos subcomandos. `CONFIG GET` no está: muestra contraseñas.
const READ_SUBCOMMANDS: &[(&str, &[&str])] = &[
    ("ACL", &["WHOAMI", "CAT"]),
    ("CLIENT", &["ID", "INFO", "LIST", "GETNAME"]),
    ("COMMAND", &["COUNT", "DOCS", "INFO", "LIST"]),
    ("LATENCY", &["DOCTOR", "HISTORY", "LATEST"]),
    ("MEMORY", &["DOCTOR", "STATS", "USAGE"]),
    ("OBJECT", &["ENCODING", "FREQ", "IDLETIME", "REFCOUNT"]),
    ("PUBSUB", &["CHANNELS", "NUMPAT", "NUMSUB"]),
    ("SLOWLOG", &["GET", "LEN"]),
    ("XINFO", &["CONSUMERS", "GROUPS", "STREAM"]),
];

/// Escriben en las llaves que se nombran. `EVAL` puede escribir cualquier cosa.
const WRITES: &[&str] = &[
    "APPEND",
    "BITFIELD",
    "BITOP",
    "COPY",
    "DECR",
    "DECRBY",
    "DEL",
    "EVAL",
    "EVALSHA",
    "EVALSHA_RO",
    "EVAL_RO",
    "EXPIRE",
    "EXPIREAT",
    "FCALL",
    "FCALL_RO",
    "GEOADD",
    "GEORADIUS",
    "GEORADIUSBYMEMBER",
    "GEOSEARCHSTORE",
    "GETDEL",
    "GETEX",
    "GETSET",
    "HDEL",
    "HEXPIRE",
    "HEXPIREAT",
    "HINCRBY",
    "HINCRBYFLOAT",
    "HMSET",
    "HPERSIST",
    "HPEXPIRE",
    "HPEXPIREAT",
    "HSET",
    "HSETNX",
    "INCR",
    "INCRBY",
    "INCRBYFLOAT",
    "LINSERT",
    "LMOVE",
    "LMPOP",
    "LPOP",
    "LPUSH",
    "LPUSHX",
    "LREM",
    "LSET",
    "LTRIM",
    "MOVE",
    "MSET",
    "MSETNX",
    "PERSIST",
    "PEXPIRE",
    "PEXPIREAT",
    "PFADD",
    "PFCOUNT",
    "PFMERGE",
    "PSETEX",
    "PUBLISH",
    "RENAME",
    "RENAMENX",
    "RESTORE",
    "RPOP",
    "RPOPLPUSH",
    "RPUSH",
    "RPUSHX",
    "SADD",
    "SDIFFSTORE",
    "SET",
    "SETBIT",
    "SETEX",
    "SETNX",
    "SETRANGE",
    "SINTERSTORE",
    "SMOVE",
    "SORT",
    "SPOP",
    "SREM",
    "SUNIONSTORE",
    "TOUCH",
    "UNLINK",
    "XACK",
    "XADD",
    "XAUTOCLAIM",
    "XCLAIM",
    "XDEL",
    "XGROUP",
    "XREADGROUP",
    "XSETID",
    "XTRIM",
    "ZADD",
    "ZDIFFSTORE",
    "ZINCRBY",
    "ZINTERSTORE",
    "ZMPOP",
    "ZPOPMAX",
    "ZPOPMIN",
    "ZRANGESTORE",
    "ZREM",
    "ZREMRANGEBYLEX",
    "ZREMRANGEBYRANK",
    "ZREMRANGEBYSCORE",
    "ZUNIONSTORE",
];

/// Afectan a toda la base o al servidor: siempre se confirman.
const DESTRUCTIVE: &[&str] = &[
    "ACL",
    "BGREWRITEAOF",
    "BGSAVE",
    "CLUSTER",
    "CONFIG",
    "DEBUG",
    "FAILOVER",
    "FLUSHALL",
    "FLUSHDB",
    "FUNCTION",
    "MIGRATE",
    "MODULE",
    "REPLICAOF",
    "SAVE",
    "SCRIPT",
    "SHUTDOWN",
    "SLAVEOF",
    "SWAPDB",
];

/// Cambian el estado de la conexión o la dejan esperando: romperían la sesión de Balam.
const REFUSED: &[&str] = &[
    "AUTH",
    "BLMOVE",
    "BLMPOP",
    "BLPOP",
    "BRPOP",
    "BRPOPLPUSH",
    "BZMPOP",
    "BZPOPMAX",
    "BZPOPMIN",
    "DISCARD",
    "EXEC",
    "HELLO",
    "KEYS",
    "MONITOR",
    "MULTI",
    "PSUBSCRIBE",
    "PSYNC",
    "QUIT",
    "RESET",
    "SELECT",
    "SSUBSCRIBE",
    "SUBSCRIBE",
    "SYNC",
    "UNWATCH",
    "WAIT",
    "WAITAOF",
    "WATCH",
];

pub fn classify(words: &[Vec<u8>]) -> Result<Risk> {
    let upper = |i: usize| {
        let word = words.get(i).map(|w| String::from_utf8_lossy(w));
        word.unwrap_or_default().to_uppercase()
    };
    let name = upper(0);
    if name.is_empty() {
        return Err(Error::Other("Escribe un comando.".into()));
    }
    let has = |list: &[&str]| list.contains(&name.as_str());
    if has(REFUSED) {
        return Err(Error::Other(match name.as_str() {
            "KEYS" => {
                "KEYS detiene el servidor mientras recorre todas las llaves. Usa SCAN.".into()
            }
            "SELECT" => "Cambia de base con el selector, para que Balam sepa en cuál estás.".into(),
            _ => format!("{name} cambia o bloquea la conexión, y Balam no lo admite."),
        }));
    }
    // `XREAD BLOCK` dejaría la conexión esperando.
    if name == "XREAD" || name == "XREADGROUP" {
        let streams = (1..words.len()).position(|i| upper(i) == "STREAMS");
        let options = streams.map_or(words.len(), |i| i + 1);
        if (1..options).any(|i| upper(i) == "BLOCK") {
            return Err(Error::Other(
                "BLOCK deja la conexión esperando, y Balam no lo admite.".into(),
            ));
        }
    }
    if has(READS) {
        return Ok(Risk::Read);
    }
    let subcommand = upper(1);
    let reads = READ_SUBCOMMANDS
        .iter()
        .any(|(n, subs)| *n == name && subs.contains(&subcommand.as_str()));
    Ok(if reads {
        Risk::Read
    } else if has(DESTRUCTIVE) {
        Risk::Destructive
    } else if has(WRITES) {
        Risk::Write
    } else {
        Risk::Unknown
    })
}

/// Puede llevar una contraseña: no debe quedar en el historial.
pub fn sets_secret(line: &str) -> bool {
    let Ok(words) = split(line) else {
        return true;
    };
    let name = words.first().map(|w| w.to_ascii_uppercase());
    let secret: [&[u8]; 5] = [b"ACL", b"AUTH", b"CONFIG", b"HELLO", b"MIGRATE"];
    name.is_some_and(|n| secret.contains(&n.as_slice()))
}

/// Separa como `redis-cli`: comillas dobles con escapes, simples casi literales.
pub fn split(line: &str) -> Result<Vec<Vec<u8>>> {
    let bad = || Error::Other("Las comillas no están bien cerradas.".into());
    let bytes = line.trim().as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let mut word = Vec::new();
        let quote = Some(bytes[i]).filter(|b| matches!(b, b'"' | b'\''));
        let Some(q) = quote else {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                // Una comilla a media palabra casi siempre es un error.
                if matches!(bytes[i], b'"' | b'\'') {
                    return Err(bad());
                }
                word.push(bytes[i]);
                i += 1;
            }
            out.push(word);
            continue;
        };
        i += 1;
        loop {
            match *bytes.get(i).ok_or_else(bad)? {
                b if b == q => break,
                b'\\' if q == b'"' => {
                    i += 1;
                    let b = *bytes.get(i).ok_or_else(bad)?;
                    if b == b'x' {
                        let hex = bytes
                            .get(i + 1..i + 3)
                            .and_then(|h| std::str::from_utf8(h).ok());
                        let value = hex
                            .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
                            .and_then(|h| u8::from_str_radix(h, 16).ok());
                        word.push(value.ok_or_else(bad)?);
                        i += 2;
                    } else {
                        word.push(match b {
                            b'n' => b'\n',
                            b'r' => b'\r',
                            b't' => b'\t',
                            b'a' => 7,
                            b'b' => 8,
                            other => other,
                        });
                    }
                }
                b'\\' if bytes.get(i + 1) == Some(&b'\'') => {
                    word.push(b'\'');
                    i += 1;
                }
                b => word.push(b),
            }
            i += 1;
        }
        i += 1;
        if bytes.get(i).is_some_and(|b| !b.is_ascii_whitespace()) {
            return Err(bad());
        }
        out.push(word);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn risk(line: &str) -> Result<Risk> {
        classify(&split(line).unwrap())
    }

    #[test]
    fn only_known_reads_are_reads() {
        for line in [
            "get a",
            "HGETALL x",
            "scan 0 match a*",
            "memory usage a",
            "XREAD STREAMS block 0",
        ] {
            assert_eq!(risk(line).unwrap(), Risk::Read, "{line}");
        }
        // `GETEX` cambia el TTL, `SORT` y `GEORADIUS` tienen `STORE`, y `PFCOUNT` puede escribir.
        for line in [
            "set a 1",
            "GETEX a EX 1",
            "SORT a STORE b",
            "eval \"return 1\" 0",
            "eval_ro x 0",
            "PFCOUNT a",
            "touch a",
        ] {
            assert_eq!(risk(line).unwrap(), Risk::Write, "{line}");
        }
        for line in [
            "flushall",
            "FLUSHDB async",
            "config set a b",
            "CONFIG GET requirepass",
            "shutdown",
            "acl setuser x",
            "SCRIPT FLUSH",
            "debug sleep 1",
        ] {
            assert_eq!(risk(line).unwrap(), Risk::Destructive, "{line}");
        }
        for line in [
            "CLIENT KILL x",
            "modulo.raro a",
            "OBJECT",
            "MEMORY PURGE",
            "SLOWLOG RESET",
            "LATENCY RESET",
        ] {
            assert_eq!(risk(line).unwrap(), Risk::Unknown, "{line}");
        }
        for line in [
            "keys *",
            "SELECT 1",
            "multi",
            "BLPOP a 0",
            "xread block 0 streams a 0",
            "subscribe c",
            "hello 3",
        ] {
            assert!(risk(line).is_err(), "{line}");
        }
    }

    #[test]
    fn secrets_stay_out_of_history() {
        assert!(sets_secret("config set requirepass x") && sets_secret("ACL SETUSER a >b"));
        assert!(!sets_secret("GET a"));
    }

    #[test]
    fn lists_do_not_overlap() {
        let mut all: Vec<_> = [READS, WRITES, DESTRUCTIVE, REFUSED].concat();
        let total = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), total);
    }

    #[test]
    fn splits_like_redis_cli() {
        let words = split(r#" set "a b\x41\n" 'c\'d\n' "" "#).unwrap();
        let expected: [&[u8]; 4] = [b"set", b"a bA\n", b"c'd\\n", b""];
        assert_eq!(words, expected);
        for bad in [
            "get \"a",
            "get 'a",
            "get \"a\"b",
            "get a\"b\"",
            r#"get "\x+1""#,
        ] {
            assert!(split(bad).is_err(), "{bad}");
        }
    }
}
