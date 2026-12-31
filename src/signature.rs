//! Detached Ed25519 signature shared by the release tool and the updater.
use anyhow::{Context, Result};
use iroh::{EndpointId, Signature};

pub fn message(version: &str, exe: &[u8]) -> Vec<u8> {
    [
        b"walkie-talkie/update/v1\0".as_slice(),
        version.as_bytes(),
        &[0],
        exe,
    ]
    .concat()
}

pub fn verify(public: &str, version: &str, exe: &[u8], bytes: &[u8]) -> Result<()> {
    let key = public
        .parse::<EndpointId>()
        .context("Invalid update public key")?;
    let signature = Signature::from_bytes(bytes.try_into().context("Invalid signature size")?);
    key.verify(&message(version, exe), &signature)
        .context("Update signature verification failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    #[test]
    fn binds_version_bytes_and_publisher() {
        let key = SecretKey::generate();
        let public = key.public().to_string();
        let sig = key.sign(&message("1.0.0", b"MZ good")).to_bytes();
        verify(&public, "1.0.0", b"MZ good", &sig).unwrap();
        assert!(verify(&public, "1.0.1", b"MZ good", &sig).is_err());
        assert!(verify(&public, "1.0.0", b"MZ bad", &sig).is_err());
        assert!(verify(&public, "1.0.0", b"MZ good", &sig[..63]).is_err());
        let other = SecretKey::generate().public().to_string();
        assert!(verify(&other, "1.0.0", b"MZ good", &sig).is_err());
        assert!(verify("", "1.0.0", b"MZ good", &sig).is_err());
    }
}
