mod cache;
mod cli;
mod diagnose;
mod error;
mod exec;
mod fetch;
mod host;
mod net;
mod prompt;
mod resolve;
mod source;

use cli::Action;
use error::Result;
use std::process::ExitCode;

fn run() -> Result<()> {
    let options = cli::parse(std::env::args_os().skip(1))?;
    match options.action {
        Action::Help => println!("{}", cli::HELP),
        Action::Version => println!("bnx {}", env!("CARGO_PKG_VERSION")),
        Action::List => cache::list(&cache::root()?)?,
        Action::Clean(names) => cache::clean(&cache::root()?, &names)?,
        Action::Update => {
            source::update(
                &cache::root()?.join(".listing"),
                &mut net::Net::new(options.offline),
                false,
            )?;
        }
        Action::Run(q, args) => {
            let root = cache::root()?;
            let mut net = net::Net::new(options.offline);
            let custom = options.source.is_some();
            let data = source::load(
                &root.join(".listing"),
                &mut net,
                &q,
                options.source.as_deref(),
            )?;
            let hosts = host::candidates();
            let view = if !custom && (q.pin.is_some() || (net.offline && data.records.is_empty())) {
                cache::view(&root)?
            } else {
                resolve::Cache::new()
            };
            let choices = resolve::resolve(&q, &data, &view, &hosts)
                .map_err(|miss| diagnose::explain(miss, &q, &hosts[0], &mut net, custom))?;
            let m = prompt::choose(&q, choices)?;
            let dir = fetch::ensure(&root, &mut net, &m)?;
            exec::run(&dir, &m, args)?;
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(e.0 as u8)
        }
    }
}
