//! The code that friends send each other to meet.
use anyhow::{Context, Result, ensure};
use iroh::SecretKey;
use std::{fmt, str::FromStr};

/// Opens a room. Whoever knows it is let in.
#[derive(Clone, Debug)]
pub struct RoomCode(pub(super) SecretKey);

impl RoomCode {
    pub fn new() -> Self {
        Self(SecretKey::generate())
    }
}

impl fmt::Display for RoomCode {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0
            .to_bytes()
            .iter()
            .try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl FromStr for RoomCode {
    type Err = anyhow::Error;
    fn from_str(code: &str) -> Result<Self> {
        let code = code.trim().to_ascii_lowercase();
        ensure!(
            code.len() == 64 && code.bytes().all(|b| b.is_ascii_hexdigit()),
            "this is not a full room code: it has 64 characters, only 0-9 and a-f"
        );
        Ok(Self(code.parse().context("this is not a room code")?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_code_round_trips_and_rejects_damage() {
        let code = RoomCode::new();
        let text = code.to_string();
        assert_eq!(text.len(), 64);
        let parsed: RoomCode = format!(" {}\r\n", text.to_uppercase()).parse().unwrap();
        assert_eq!(parsed.to_string(), text);
        assert!(text[1..].parse::<RoomCode>().is_err());
        assert!(text.replace(&text[..1], "x").parse::<RoomCode>().is_err());
        assert!("".parse::<RoomCode>().is_err());
        assert!(!format!("{code:?}").contains(&text[..8]));
    }
}
