//! Replaces the app with the latest release from GitHub. The new version works after a restart.
use crate::signature;
use anyhow::{Context, Result, ensure};
use iroh::tls::{CaTlsConfig, default_provider};
use reqwest::blocking::Client;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};

const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");
/// The name of the file that is attached to every release.
const FILE: &str = "walkie-talkie.exe";
const EVERY: Duration = Duration::from_hours(6);

type Version = [u32; 3];

/// Looks for updates in the background until it is dropped.
pub struct Updater {
    /// The version that was installed, or why it could not be.
    pub news: Receiver<Result<String>>,
    _stop: Sender<()>,
}

impl Updater {
    pub fn start(exe: PathBuf) -> Self {
        let (tx, news) = mpsc::channel();
        let (_stop, stop) = mpsc::channel();
        thread::spawn(move || {
            // Left by the previous update.
            let _ = fs::remove_file(old(&exe));
            loop {
                // Without the internet or on GitHub's bad day, the next check may work.
                let Some(public) = option_env!("UPDATE_PUBLIC_KEY") else {
                    return;
                };
                if let Ok(Some((version, file))) = download(RELEASES, current(), public) {
                    let result = replace(&exe, &file).map(|()| version);
                    let done = result.is_ok();
                    if tx.send(result).is_err() || done {
                        return;
                    }
                }
                if stop.recv_timeout(EVERY) != Err(RecvTimeoutError::Timeout) {
                    return;
                }
            }
        });
        Self { news, _stop }
    }
}

fn current() -> Version {
    parse(env!("CARGO_PKG_VERSION")).expect("Cargo.toml has a version like 1.2.3")
}

fn parse(version: &str) -> Option<Version> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

/// The latest release and its file, if it is newer than `current`.
fn download(releases: &str, current: Version, public: &str) -> Result<Option<(String, Vec<u8>)>> {
    let client = Client::builder()
        .tls_backend_preconfigured(CaTlsConfig::default().client_config(default_provider())?)
        .user_agent("walkie-talkie")
        .https_only(releases.starts_with("https:"))
        .timeout(Duration::from_mins(10))
        .build()?;
    // GitHub redirects this address to `releases/tag/v1.2.3`.
    let latest = client.head(format!("{releases}/latest")).send()?;
    let tag = latest.error_for_status()?.url().path().to_owned();
    let version = tag.rsplit('/').next().and_then(|tag| tag.strip_prefix('v'));
    let Some(version) = version.filter(|v| parse(v).is_some_and(|v| v > current)) else {
        return Ok(None);
    };
    let mut sig = Vec::new();
    client
        .get(format!("{releases}/download/v{version}/{FILE}.sig"))
        .send()?
        .error_for_status()?
        .take(65)
        .read_to_end(&mut sig)?;
    ensure!(sig.len() == 64, "Missing or invalid release signature");
    let file = client
        .get(format!("{releases}/download/v{version}/{FILE}"))
        .send()?
        .error_for_status()?
        .bytes()?;
    ensure!(file.starts_with(b"MZ"), "this is not a program");
    signature::verify(public, version, &file, &sig)?;
    Ok(Some((version.to_owned(), file.into())))
}

fn old(exe: &Path) -> PathBuf {
    exe.with_extension("old")
}

/// Windows does not let a running program be overwritten, but it lets it be renamed.
fn replace(exe: &Path, file: &[u8]) -> Result<()> {
    let failed = || {
        format!(
            "Could not update the app. Check that it may write to its folder: {}",
            exe.display()
        )
    };
    let new = exe.with_extension("new");
    fs::write(&new, file).with_context(failed)?;
    fs::rename(exe, old(exe)).with_context(failed)?;
    if let Err(e) = fs::rename(&new, exe) {
        fs::rename(old(exe), exe).with_context(failed)?;
        return Err(e).with_context(failed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    /// Answers like GitHub whose latest release is `tag` with the file `body`.
    fn github(tag: &'static str, body: &'static str, key: Option<&iroh::SecretKey>) -> String {
        let sig = key.map(|k| {
            k.sign(&signature::message(
                tag.trim_start_matches('v'),
                body.as_bytes(),
            ))
            .to_bytes()
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
                let request = lines.next().unwrap();
                lines.find(String::is_empty);
                let file = format!("GET /releases/download/{tag}/{FILE} ");
                if request.starts_with(&format!("GET /releases/download/{tag}/{FILE}.sig "))
                    && let Some(sig) = sig
                {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 64\r\n\r\n"
                    )
                    .unwrap();
                    stream.write_all(&sig).unwrap();
                    continue;
                }
                let answer = if request.starts_with("HEAD /releases/latest ") {
                    format!(
                        "302 Found\r\nLocation: /releases/tag/{tag}\r\nContent-Length: 0\r\n\r\n"
                    )
                } else if request.starts_with(&format!("HEAD /releases/tag/{tag} ")) {
                    "200 OK\r\nContent-Length: 0\r\n\r\n".into()
                } else if request.starts_with(&file) {
                    format!("200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len())
                } else {
                    "404 Not Found\r\nContent-Length: 0\r\n\r\n".into()
                };
                write!(
                    stream,
                    "HTTP/1.1 {}",
                    answer.replacen("\r\n", "\r\nConnection: close\r\n", 1)
                )
                .unwrap();
            }
        });
        format!("http://{address}/releases")
    }

    #[test]
    fn takes_only_a_newer_version() {
        let key = iroh::SecretKey::generate();
        let public = key.public().to_string();
        let releases = github("v0.10.0", "MZ new", Some(&key));
        let unsigned = github("v0.10.0", "MZ new", None);
        assert!(download(&unsigned, [0, 9, 3], &public).is_err());
        let newer = Some(("0.10.0".to_owned(), b"MZ new".to_vec()));
        assert_eq!(download(&releases, [0, 9, 3], &public).unwrap(), newer);
        assert_eq!(download(&releases, [0, 10, 0], &public).unwrap(), None);
        assert_eq!(download(&releases, [1, 0, 0], &public).unwrap(), None);
        assert_eq!(
            download(&github("nightly", "MZ", None), [0, 0, 0], &public).unwrap(),
            None
        );
    }

    #[test]
    fn rejects_what_is_not_a_program() {
        let key = iroh::SecretKey::generate();
        let public = key.public().to_string();
        assert!(download(&github("v2.0.0", "<html>", Some(&key)), [1, 0, 0], &public).is_err());
    }

    #[test]
    fn replaces_the_file_and_keeps_the_old_one() {
        let folder = std::env::temp_dir().join(format!("walkie-talkie-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let exe = folder.join(FILE);
        fs::write(&exe, "one").unwrap();
        for (version, previous) in [("two", "one"), ("three", "two")] {
            replace(&exe, version.as_bytes()).unwrap();
            assert_eq!(fs::read_to_string(&exe).unwrap(), version);
            assert_eq!(fs::read_to_string(old(&exe)).unwrap(), previous);
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
