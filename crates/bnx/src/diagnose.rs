use crate::{
    error::{Error, Kind::*},
    net::{Net, Response},
    resolve::{Miss, Request},
};
use serde_json::Value;

fn classify(name: &str, api: &Value) -> Option<Error> {
    let package = api["crate"]["name"].as_str().unwrap_or(name);
    let default = api["crate"]["default_version"].as_str()?;
    let version = api["versions"]
        .as_array()?
        .iter()
        .find(|v| v["num"] == default)?;
    if version["has_lib"] == true && version["bin_names"].as_array().is_some_and(Vec::is_empty) {
        Some(NoPrebuilt.error(format!("{package} is a library, not a command")))
    } else {
        Some(NoPrebuilt.error(format!("{package} ships no verified prebuilt executable")))
    }
}

pub fn explain(miss: Miss, req: &Request, host: &str, net: &mut Net, custom: bool) -> Error {
    let name = &req.name;
    match miss {
        Miss::Platform(p, available) => NoPrebuilt.error(format!(
            "{p} has no build for {host} (available: {})",
            available.join(", ")
        )),
        Miss::Executable(p) => NoPrebuilt.error(format!(
            "{p} does not provide {}",
            req.executable.as_ref().unwrap_or(name)
        )),
        Miss::Version {
            package,
            newest,
            yanked,
        } => {
            let pin = req.pin.as_ref().unwrap();
            let reason = if yanked {
                "was yanked on crates.io"
            } else {
                "isn't listed"
            };
            VersionUnavailable.error(format!(
                "{package} {pin} {reason} (newest listed: {newest})"
            ))
        }
        Miss::Nothing if net.failed => {
            Unavailable.error(format!("could not reach the listing for {name}"))
        }
        Miss::Nothing => {
            if !net.offline && !custom {
                let base = "https://crates.io/api/v1/crates";
                #[cfg(feature = "test-endpoints")]
                let base = std::env::var("BNX_TEST_CRATES_IO_URL").unwrap_or_else(|_| base.into());
                match net.get(
                    &format!("{}/{name}", base.trim_end_matches('/')),
                    16 << 20,
                    5,
                    None,
                ) {
                    Ok(Response::Missing) => {
                        return NotFound.error(format!(
                            "nothing named {name} in the listing or on crates.io"
                        ));
                    }
                    Ok(Response::Body(bytes, _)) => {
                        if let Ok(api) = serde_json::from_slice(&bytes)
                            && let Some(e) = classify(name, &api)
                        {
                            return e;
                        }
                    }
                    _ => (),
                }
            }
            NotFound.error(format!("nothing named {name} in the listing"))
        }
    }
}
