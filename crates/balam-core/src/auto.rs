//! Respaldos automáticos: el plan, la corrida sin interfaz, la retención y el programador del
//! sistema. Cada plan vive en su archivo, sin contraseñas.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use chrono::DateTime;
use serde::{Deserialize, Serialize};

use crate::{
    Engine, Error, Guard, Link, Result, Session, Target,
    backup::Options,
    profiles::{Profile, Store, write_private},
    ssh::no_prompts,
};

const DAY: i64 = 86_400;

fn other(text: impl Into<String>) -> Error {
    Error::Other(text.into())
}

pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() as i64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "keep", content = "n", rename_all = "lowercase")]
pub enum Keep {
    Count(u32),
    Days(u32),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub profile: String,
    pub dir: PathBuf,
    pub hour: u8,
    pub minute: u8,
    pub keep: Keep,
    #[serde(default)]
    pub tools: Option<PathBuf>,
    /// Para notar que nunca corrió.
    #[serde(default)]
    pub since: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Last {
    pub at: i64,
    pub ok: bool,
    /// El archivo, o la causa del fallo.
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct Status {
    pub plan: Plan,
    pub last: Option<Last>,
    /// Lo que hay que avisar al abrir Balam.
    pub problem: Option<String>,
}

/// El identificador va en nombres de archivo y en órdenes del sistema.
fn safe(id: &str) -> Result<&str> {
    let valid = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    match !id.is_empty() && id.len() <= 64 && id.chars().all(valid) {
        true => Ok(id),
        false => Err(other(
            "El perfil no admite respaldos automáticos: vuelve a crearlo.",
        )),
    }
}

fn file(dir: &Path, id: &str, kind: &str) -> Result<PathBuf> {
    Ok(dir
        .join("backups")
        .join(format!("{}.{kind}.json", safe(id)?)))
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

impl Plan {
    fn check(&self) -> Result<()> {
        safe(&self.profile)?;
        let n = match self.keep {
            Keep::Count(n) | Keep::Days(n) => n,
        };
        if self.hour > 23 || self.minute > 59 || n == 0 || n > 3650 {
            return Err(other("Revisa la hora y cuántos respaldos guardar."));
        }
        if !self.dir.is_absolute() || !self.dir.is_dir() {
            return Err(other(format!(
                "No existe la carpeta {}.",
                self.dir.display()
            )));
        }
        Ok(())
    }
}

/// `config`: la carpeta de configuración de Balam.
pub fn plan(config: &Path, id: &str) -> Result<Option<Plan>> {
    read(&file(config, id, "plan")?)
}

pub fn save(config: &Path, plan: &Plan) -> Result<()> {
    plan.check()?;
    let plan = Plan {
        since: now(),
        ..plan.clone()
    };
    write_private(
        &file(config, &plan.profile, "plan")?,
        &serde_json::to_vec_pretty(&plan)?,
    )
}

/// Olvida el plan. Los respaldos hechos se quedan.
pub fn forget(config: &Path, id: &str) -> Result<()> {
    for kind in ["plan", "last"] {
        match fs::remove_file(file(config, id, kind)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

pub fn statuses(config: &Path, at: i64) -> Result<Vec<Status>> {
    let entries = match fs::read_dir(config.join("backups")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let mut out = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".plan.json")) else {
            continue;
        };
        let Some(plan) = plan(config, id)? else {
            continue;
        };
        let last: Option<Last> = read(&file(config, id, "last")?)?;
        // Con margen: la computadora pudo estar apagada a esa hora.
        let seen = last.as_ref().map_or(plan.since, |l| l.at.max(plan.since));
        let problem = match &last {
            Some(l) if !l.ok => Some(l.message.clone()),
            _ if at - seen > 2 * DAY => Some("Lleva más de dos días sin correr.".into()),
            _ => None,
        };
        out.push(Status {
            plan,
            last,
            problem,
        });
    }
    Ok(out)
}

fn stamp(at: i64) -> String {
    let time = DateTime::from_timestamp(at, 0).unwrap_or_default();
    time.format("%Y%m%d-%H%M%S").to_string()
}

/// Distingue la base y el perfil: la retención solo toca lo suyo.
fn prefix(profile: &Profile, target: &Target) -> String {
    let base = target.database_name();
    let base = Path::new(&base).file_stem().map(|s| s.to_string_lossy());
    let clean: String = base
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .take(60)
        .collect();
    format!("{clean}-{}-", profile.id)
}

fn extension(e: Engine) -> &'static str {
    match e {
        Engine::Postgres => "dump",
        Engine::Sqlite => "db",
        _ => "sql",
    }
}

/// Borra los que sobran. El más nuevo se queda siempre; `at` es la hora del último.
fn prune(dir: &Path, prefix: &str, extension: &str, keep: Keep, at: i64) -> Result<usize> {
    let ending = format!(".{extension}");
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let middle = name
            .to_str()
            .and_then(|n| n.strip_prefix(prefix)?.strip_suffix(&ending));
        let Some(middle) = middle else { continue };
        // Exactamente `AAAAMMDD-HHMMSS`: nada que no haya escrito Balam.
        let shape = middle.len() == 15
            && middle.bytes().enumerate().all(|(i, b)| {
                if i == 8 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            });
        if shape && entry.file_type()?.is_file() {
            found.push((middle.to_owned(), entry.path()));
        }
    }
    found.sort();
    found.pop();
    let extra: Vec<PathBuf> = match keep {
        Keep::Count(n) => {
            let drop = (found.len() + 1)
                .saturating_sub(n as usize)
                .min(found.len());
            found.drain(..drop).map(|(_, p)| p).collect()
        }
        Keep::Days(n) => {
            let oldest = stamp(at - i64::from(n) * DAY);
            let old = found.into_iter().filter(|(s, _)| *s < oldest);
            old.map(|(_, p)| p).collect()
        }
    };
    for path in &extra {
        fs::remove_file(path)?;
    }
    Ok(extra.len())
}

async fn make(store: &Store, profile: &Profile, plan: &Plan) -> Result<String> {
    let target = profile.target.sql()?;
    let engine = target.engine();
    if engine == Engine::Mssql {
        return Err(other(
            "SQL Server guarda sus copias en el servidor: prográmalas con SQL Server Agent.",
        ));
    }
    plan.check()?;
    let password = match target.server() {
        None => String::new(),
        Some(_) => store
            .password(profile)?
            .ok_or_else(|| other("No hay contraseña guardada en el llavero para este perfil."))?,
    };
    let ssh = store.ssh_secret(profile)?;
    // Sin nadie delante, un servidor SSH desconocido se rechaza.
    let link = Link::open(target, &password, ssh.as_deref(), &no_prompts()).await?;
    let guard = Guard {
        read_only: engine != Engine::Sqlite,
        critical: true,
    };
    let mut session = Session::open(&link, guard).await?;
    let (prefix, ext, at) = (prefix(profile, target), extension(engine), now());
    let path = plan.dir.join(format!("{prefix}{}.{ext}", stamp(at)));
    let options = Options {
        tools: plan.tools.clone(),
        ..Options::default()
    };
    let made = session.backup(&options, &path).await;
    let _ = session.close().await;
    made?;
    let mut message = path.display().to_string();
    if let Err(e) = prune(&plan.dir, &prefix, ext, plan.keep, at) {
        message += &format!(" (no se pudieron borrar los anteriores: {e})");
    }
    Ok(message)
}

/// Corre el plan de un perfil, por nombre o identificador, y anota el resultado.
pub async fn run(config: &Path, store: &Store, wanted: &str) -> Result<String> {
    let mut matches = store
        .profiles()
        .iter()
        .filter(|p| p.name == wanted || p.id == wanted);
    let profile = match (matches.next(), matches.next()) {
        (Some(p), None) => p,
        (None, _) => return Err(other(format!("No hay un perfil llamado «{wanted}»."))),
        _ => {
            return Err(other(
                "Hay varios perfiles con ese nombre: usa su identificador.",
            ));
        }
    };
    let result = match plan(config, &profile.id)? {
        Some(plan) => make(store, profile, &plan).await,
        None => return Err(other("Este perfil no tiene un respaldo automático.")),
    };
    let last = Last {
        at: now(),
        ok: result.is_ok(),
        message: match &result {
            Ok(path) => path.clone(),
            Err(e) => e.to_string(),
        },
    };
    write_private(
        &file(config, &profile.id, "last")?,
        &serde_json::to_vec(&last)?,
    )?;
    result
}

/// Un archivo del programador, o una orden que hay que correr.
#[derive(Debug, PartialEq)]
pub enum Step {
    Write(PathBuf, String),
    Remove(PathBuf),
    Run(Vec<String>),
    /// Puede fallar: por ejemplo, quitar algo que no estaba.
    Try(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Mac,
    Windows,
}

impl Os {
    pub fn here() -> Self {
        match std::env::consts::OS {
            "macos" => Self::Mac,
            "windows" => Self::Windows,
            _ => Self::Linux,
        }
    }
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

/// Comillas de systemd, con `%` y `$` literales.
fn unit(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", text.replace('%', "%%").replace('$', "$$"))
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn label(id: &str) -> String {
    format!("io.github.hugorodriguezdev.balam.backup.{id}")
}

/// Cómo registrar el plan. `home`: la carpeta del usuario; `uid`: solo en macOS.
pub fn install(os: Os, home: &Path, uid: &str, exe: &str, plan: &Plan) -> Result<Vec<Step>> {
    let id = safe(&plan.profile)?;
    if exe.contains(['\n', '\r', '"']) {
        return Err(other(
            "La ruta de Balam tiene caracteres que el programador no admite.",
        ));
    }
    let (h, m) = (plan.hour, plan.minute);
    Ok(match os {
        Os::Linux => {
            let dir = home.join(".config/systemd/user");
            let name = format!("balam-backup-{id}");
            let service = format!(
                "[Unit]\nDescription=Respaldo de Balam\n\n[Service]\nType=oneshot\nExecStart={} backup --profile {id}\n",
                unit(exe)
            );
            let timer = format!(
                "[Unit]\nDescription=Respaldo diario de Balam\n\n[Timer]\nOnCalendar=*-*-* {h:02}:{m:02}:00\nPersistent=true\n\n[Install]\nWantedBy=timers.target\n"
            );
            vec![
                Step::Write(dir.join(format!("{name}.service")), service),
                Step::Write(dir.join(format!("{name}.timer")), timer),
                Step::Run(words(&["systemctl", "--user", "daemon-reload"])),
                Step::Run(words(&[
                    "systemctl",
                    "--user",
                    "enable",
                    &format!("{name}.timer"),
                ])),
                // Reinicia, para que una hora nueva se tome en cuenta.
                Step::Run(words(&[
                    "systemctl",
                    "--user",
                    "restart",
                    &format!("{name}.timer"),
                ])),
            ]
        }
        Os::Mac => {
            let name = label(id);
            let path = home
                .join("Library/LaunchAgents")
                .join(format!("{name}.plist"));
            let text = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
                 <plist version=\"1.0\"><dict>\n<key>Label</key><string>{name}</string>\n<key>ProgramArguments</key><array><string>{}</string><string>backup</string><string>--profile</string><string>{id}</string></array>\n\
                 <key>StartCalendarInterval</key><dict><key>Hour</key><integer>{h}</integer><key>Minute</key><integer>{m}</integer></dict>\n</dict></plist>\n",
                xml(exe)
            );
            vec![
                Step::Try(words(&[
                    "launchctl",
                    "bootout",
                    &format!("gui/{uid}/{name}"),
                ])),
                Step::Write(path.clone(), text),
                Step::Run(words(&[
                    "launchctl",
                    "bootstrap",
                    &format!("gui/{uid}"),
                    &path.to_string_lossy(),
                ])),
            ]
        }
        Os::Windows => vec![Step::Run(words(&[
            "schtasks",
            "/Create",
            "/F",
            "/SC",
            "DAILY",
            "/ST",
            &format!("{h:02}:{m:02}"),
            "/TN",
            &format!("Balam\\respaldo-{id}"),
            "/TR",
            &format!("\"{exe}\" backup --profile {id}"),
        ]))],
    })
}

pub fn uninstall(os: Os, home: &Path, uid: &str, id: &str) -> Result<Vec<Step>> {
    let id = safe(id)?;
    Ok(match os {
        Os::Linux => {
            let dir = home.join(".config/systemd/user");
            let name = format!("balam-backup-{id}");
            vec![
                Step::Try(words(&[
                    "systemctl",
                    "--user",
                    "disable",
                    "--now",
                    &format!("{name}.timer"),
                ])),
                Step::Remove(dir.join(format!("{name}.timer"))),
                Step::Remove(dir.join(format!("{name}.service"))),
                Step::Try(words(&["systemctl", "--user", "daemon-reload"])),
            ]
        }
        Os::Mac => {
            let name = label(id);
            vec![
                Step::Try(words(&[
                    "launchctl",
                    "bootout",
                    &format!("gui/{uid}/{name}"),
                ])),
                Step::Remove(
                    home.join("Library/LaunchAgents")
                        .join(format!("{name}.plist")),
                ),
            ]
        }
        Os::Windows => vec![Step::Try(words(&[
            "schtasks",
            "/Delete",
            "/F",
            "/TN",
            &format!("Balam\\respaldo-{id}"),
        ]))],
    })
}

fn command(words: &[String]) -> Result<()> {
    let out = Command::new(&words[0])
        .args(&words[1..])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| other(format!("No se pudo usar {}: {e}", words[0])))?;
    match out.status.success() {
        true => Ok(()),
        false => Err(other(format!(
            "{} falló: {}",
            words[0],
            String::from_utf8_lossy(&out.stderr).trim()
        ))),
    }
}

pub fn apply(steps: &[Step]) -> Result<()> {
    for step in steps {
        match step {
            Step::Write(path, text) => write_private(path, text.as_bytes())?,
            Step::Remove(path) => match fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            },
            Step::Run(words) => command(words)?,
            Step::Try(words) => drop(command(words)),
        }
    }
    Ok(())
}

/// Avisa en el escritorio, si se puede. El texto va como argumento, nunca dentro de un script.
pub fn notify(text: &str) {
    let title = "Balam: falló un respaldo";
    let _ = match Os::here() {
        Os::Linux => command(&words(&[
            "notify-send",
            "--urgency=critical",
            "--",
            title,
            text,
        ])),
        Os::Mac => command(&words(&[
            "osascript",
            "-e",
            "on run a",
            "-e",
            "display notification (item 2 of a) with title (item 1 of a)",
            "-e",
            "end run",
            title,
            text,
        ])),
        // Windows lo muestra al abrir Balam.
        Os::Windows => Ok(()),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_760_000_000;

    fn names(dir: &Path) -> Vec<String> {
        let all = fs::read_dir(dir).unwrap();
        let mut all: Vec<_> = all
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    }

    #[test]
    fn keeps_the_last_good_one() {
        let dir = tempfile::tempdir().unwrap();
        let touch = |name: &str| fs::write(dir.path().join(name), "x").unwrap();
        for days in [40, 20, 10] {
            touch(&format!("a-1-{}.dump", stamp(NOW - days * DAY)));
        }
        let strangers = [
            "a-1-mio.dump",
            "b-1-20200101-000000.dump",
            "a-1-20200101-000000.sql",
        ];
        strangers.iter().for_each(|n| touch(n));
        assert_eq!(
            prune(dir.path(), "a-1-", "dump", Keep::Days(15), NOW).unwrap(),
            2
        );
        // Aunque todos sean viejos, queda uno.
        assert_eq!(
            prune(dir.path(), "a-1-", "dump", Keep::Days(1), NOW).unwrap(),
            0
        );
        touch(&format!("a-1-{}.dump", stamp(NOW)));
        assert_eq!(
            prune(dir.path(), "a-1-", "dump", Keep::Count(1), NOW).unwrap(),
            1
        );
        let left = names(dir.path());
        assert!(left.contains(&format!("a-1-{}.dump", stamp(NOW))));
        assert!(strangers.iter().all(|s| left.contains(&(*s).to_owned())));
        assert_eq!(left.len(), 4);
    }

    #[test]
    fn registers_without_injection() {
        let plan = Plan {
            profile: "ab-1".into(),
            dir: "/tmp".into(),
            hour: 3,
            minute: 5,
            keep: Keep::Count(7),
            tools: None,
            since: 0,
        };
        let home = Path::new("/h");
        let steps = install(Os::Linux, home, "", "/o pt/100%/$a/balam", &plan).unwrap();
        let Step::Write(path, text) = &steps[0] else {
            panic!()
        };
        assert!(path.ends_with(".config/systemd/user/balam-backup-ab-1.service"));
        assert!(text.contains("ExecStart=\"/o pt/100%%/$$a/balam\" backup --profile ab-1\n"));
        let mac = install(Os::Mac, home, "501", "/A&B/balam", &plan).unwrap();
        assert!(
            matches!(&mac[1], Step::Write(_, t) if t.contains("/A&amp;B/balam") && t.contains("<integer>5</integer>"))
        );
        let bad = Plan {
            profile: "a\nb; rm".into(),
            ..plan.clone()
        };
        assert!(install(Os::Linux, home, "", "/x", &bad).is_err());
        assert!(install(Os::Windows, home, "", "a\"b", &plan).is_err());
    }

    #[test]
    fn notices_failures_and_silence() {
        let dir = tempfile::tempdir().unwrap();
        let plan = Plan {
            profile: "p".into(),
            dir: dir.path().into(),
            hour: 3,
            minute: 0,
            keep: Keep::Days(7),
            tools: None,
            since: 0,
        };
        save(dir.path(), &plan).unwrap();
        let problem = |at| statuses(dir.path(), at).unwrap().remove(0).problem;
        assert_eq!(problem(now()), None);
        assert!(problem(now() + 3 * DAY).is_some());
        let last = Last {
            at: now(),
            ok: false,
            message: "sin red".into(),
        };
        write_private(
            &file(dir.path(), "p", "last").unwrap(),
            &serde_json::to_vec(&last).unwrap(),
        )
        .unwrap();
        assert_eq!(problem(now()).as_deref(), Some("sin red"));
        forget(dir.path(), "p").unwrap();
        assert!(statuses(dir.path(), now()).unwrap().is_empty());
    }
}
