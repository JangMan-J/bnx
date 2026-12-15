use crate::{
    error::{Kind, Result},
    resolve::{Match, Request},
};
use std::io::{self, IsTerminal};

pub fn choose(req: &Request, mut choices: Vec<Match>) -> Result<Match> {
    if choices.len() == 1 {
        return Ok(choices.remove(0));
    }
    let pin = req
        .pin
        .as_ref()
        .map(|v| format!("@{v}"))
        .unwrap_or_default();
    let mut list = format!("{} matches for {}{pin}:", choices.len(), req.name);
    for (i, m) in choices.iter().enumerate() {
        let (p, v, exe) = (&m.entry.package, &m.entry.version, &m.exe);
        list.push_str(&format!(
            "\n   {}) {p} {v} → {exe}   (bnx -p {p}{pin} {exe})",
            i + 1
        ));
    }
    let stdin = io::stdin();
    if !stdin.is_terminal() || !io::stderr().is_terminal() {
        return Err(Kind::ChoiceRequired.error(list));
    }
    eprintln!(":: {list}");
    loop {
        eprint!("Enter a number (default=1): ");
        let mut line = String::new();
        if stdin.read_line(&mut line)? == 0 {
            eprintln!();
            return Err(Kind::ChoiceRequired.error("cancelled"));
        }
        let line = line.trim();
        let n = if line.is_empty() {
            1
        } else {
            line.parse().unwrap_or(0)
        };
        if (1..=choices.len()).contains(&n) {
            return Ok(choices.remove(n - 1));
        }
    }
}
