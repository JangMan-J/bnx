use crate::{
    error::{Error, Kind, Result},
    resolve::Request,
};
use bnx::listing::valid_name;
use semver::Version;
use std::{env, ffi::OsString};

pub const HELP: &str = "bnx [--offline] [--source FILE-OR-HTTPS-URL] NAME[@VERSION] [ARGS...]
       bnx [OPTIONS] -p, --package PACKAGE[@VERSION] EXECUTABLE [ARGS...]
       bnx --update | --list | --clean [NAME...] | --help | --version

Run verified prebuilt Rust executables. Options stop at NAME or EXECUTABLE.
Use an exact version or @latest. --offline and --source also accept BNX_OFFLINE=1
and BNX_SOURCE. Set BNX_CACHE_DIR to change the cache location.";

pub enum Action {
    Help,
    Version,
    List,
    Clean(Vec<String>),
    Update,
    Run(Request, Vec<OsString>),
}
pub struct Options {
    pub offline: bool,
    pub source: Option<String>,
    pub action: Action,
}
fn usage() -> Error {
    Kind::Usage.error(HELP)
}
fn text(arg: OsString) -> Result<String> {
    arg.into_string().map_err(|_| usage())
}
fn name(s: String) -> Result<String> {
    if valid_name(&s) {
        Ok(s)
    } else {
        Err(Kind::Usage.error(format!("invalid name {s:?}")))
    }
}
fn spec(s: String) -> Result<(String, Option<Version>)> {
    let Some((n, pin)) = s.split_once('@') else {
        return Ok((name(s)?, None));
    };
    let pin = if pin == "latest" {
        None
    } else {
        Some(
            Version::parse(pin.strip_prefix('=').unwrap_or(pin))
                .map_err(|_| Kind::Usage.error(format!("invalid version {pin:?}")))?,
        )
    };
    Ok((name(n.into())?, pin))
}
pub fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Options> {
    let mut offline = env::var("BNX_OFFLINE").as_deref() == Ok("1");
    let mut source = env::var("BNX_SOURCE").ok();
    let mut package = None;
    let mut custom = false;
    let action = loop {
        let s = text(args.next().ok_or_else(usage)?)?;
        let management = package.is_none() && !custom;
        match s.as_str() {
            "--offline" => offline = true,
            "--source" if !custom => {
                custom = true;
                source = Some(text(args.next().ok_or_else(usage)?)?);
            }
            "-p" | "--package" if package.is_none() => {
                package = Some(spec(text(args.next().ok_or_else(usage)?)?)?);
            }
            "--clean" if management => {
                break Action::Clean(
                    args.by_ref()
                        .map(|a| text(a).and_then(name))
                        .collect::<Result<_>>()?,
                );
            }
            "--update" if management => break Action::Update,
            "--list" if management => break Action::List,
            "--help" | "-h" if management => break Action::Help,
            "--version" | "-V" if management => break Action::Version,
            _ if s.starts_with('-') => return Err(usage()),
            _ => {
                let ((name, pin), executable) = match package {
                    Some(p) => (p, Some(name(s)?)),
                    None => (spec(s)?, None),
                };
                break Action::Run(
                    Request {
                        name,
                        pin,
                        executable,
                    },
                    args.by_ref().collect(),
                );
            }
        }
    };
    if args.next().is_some() {
        return Err(usage());
    }
    Ok(Options {
        offline,
        source,
        action,
    })
}
