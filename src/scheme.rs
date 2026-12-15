use serde::{Deserialize, Serialize};

/// Whether the person's terminal is showing a light or a dark theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    Dark,
    Light,
}

impl Scheme {
    #[cfg(feature = "terminal")]
    pub(crate) fn palette(self) -> (&'static str, &'static str) {
        match self {
            Self::Dark => ("rgb:eeee/eeee/eeee", "rgb:1e1e/1e1e/1e1e"),
            Self::Light => ("rgb:4c4c/4f4f/6969", "rgb:efef/f1f1/f5f5"),
        }
    }

    #[cfg(feature = "terminal")]
    pub(crate) fn report(self) -> &'static [u8] {
        match self {
            Self::Dark => b"\x1b[?997;1n",
            Self::Light => b"\x1b[?997;2n",
        }
    }

    pub fn colorfgbg(self) -> &'static str {
        match self {
            Self::Dark => "15;0",
            Self::Light => "0;15",
        }
    }
}
