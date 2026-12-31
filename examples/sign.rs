//! Helpers for the maintainer. Never print the signing secret.
#[path = "../src/signature.rs"]
mod signature;
use anyhow::{Context, Result, ensure};
use iroh::SecretKey;
use std::{env, fs, io::Write, path::Path};

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if let [command, path] = args.as_slice()
        && command == "keygen"
    {
        let key = SecretKey::generate();
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut output = options.write(true).create_new(true).open(path)?;
        for byte in key.to_bytes() {
            write!(output, "{byte:02x}")?;
        }
        println!("UPDATE_PUBLIC_KEY={}", key.public());
        return Ok(());
    }
    ensure!(
        args.len() == 1,
        "Pass an executable or keygen <private file>"
    );
    let path = Path::new(&args[0]);
    let exe = fs::read(path)?;
    let key = env::var("UPDATE_SIGNING_KEY")?
        .trim()
        .parse::<SecretKey>()
        .ok()
        .context("Invalid signing key")?;
    let version = env!("CARGO_PKG_VERSION");
    let sig = key.sign(&signature::message(version, &exe)).to_bytes();
    let public =
        option_env!("UPDATE_PUBLIC_KEY").context("Missing UPDATE_PUBLIC_KEY at build time")?;
    signature::verify(public, version, &exe, &sig)?;
    fs::write(path.with_extension("exe.sig"), sig)?;
    Ok(())
}
