//! `roomy update`: the newest release in place of the single file roomy runs from.

use crate::image::{fail, watch};
use crate::usage_error;
use roomy_core::env::{self, Env};
use roomy_core::images::Curl;
use roomy_core::update::{self, VERSION};
use roomy_core::{Result, err};
use std::process::ExitCode;
use std::time::Duration;

pub fn run(args: &[String]) -> ExitCode {
    if !args.is_empty() {
        return usage_error("usage: roomy update");
    }
    match update() {
        Ok(Some(version)) => {
            println!("Roomy is now {version}. Virtual machines that are running carry on as they are.");
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!("Roomy {VERSION} is the newest version.");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// The version roomy was updated to, or `None` when it is the newest already.
fn update() -> Result<Option<String>> {
    let file = env::single_file_release()
        .ok_or_else(|| err!("this Roomy was installed as a package; update it the way you installed it"))?;
    let env = Env::system();
    let curl = Curl::new(&env)?;
    let release = update::newest(&curl, Duration::ZERO)?;
    if !release.is_newer() {
        return Ok(None);
    }
    println!("Updating Roomy {VERSION} to {}", release.version);
    let update = update::start(&env, &curl, &release, &file)?;
    let downloaded = watch(&update.download).map_err(|why| err!("{why}"))?;
    update.install(&downloaded)?;
    Ok(Some(release.version))
}
