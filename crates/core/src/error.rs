use std::io;

/// Everything that can go wrong talking to a monitor or handling local state.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot reach {host}: {source}")]
    Unreachable { host: String, source: io::Error },

    #[error("{host} did not answer in time")]
    Timeout { host: String },

    #[error("TLS error with {host}: {message}")]
    Tls { host: String, message: String },

    #[error("{host} presented an unexpected certificate (pinned {expected}, got {actual}); re-pair if this is really your monitor")]
    CertMismatch { host: String, expected: String, actual: String },

    #[error("malformed HTTP response: {0}")]
    Http(String),

    #[error("malformed JSON-RPC response: {0}")]
    Protocol(String),

    #[error("the monitor rejected the access token; pair it again")]
    Unauthorized,

    #[error("this monitor has no paired token yet; run `tizenctl pair`")]
    NotPaired,

    #[error("{host} is being paired; press Allow on the monitor, then try again")]
    Busy { host: String },

    #[error("`{method}` is not available on this monitor in its current mode (code {code})")]
    NotSupported { method: String, code: i64 },

    #[error("the monitor refused `{method}` (code {code}: {message}){hint}")]
    Refused { method: String, code: i64, message: String, hint: &'static str },

    #[error("invalid parameters for `{method}`")]
    InvalidParams { method: String },

    #[error("JSON-RPC error {code}: {message}")]
    Rpc { code: i64, message: String },

    #[error("config: {0}")]
    Config(String),

    /// A DDC/CI read or write failed: the monitor didn't answer, or answered garbage.
    #[error("{display} did not answer over DDC/CI ({message})")]
    Ddc { display: String, message: String },

    /// A DDC/CI monitor took a change, but still has what it had. It doesn't say why.
    #[error("the monitor kept {kept}. Its own sRGB or HDR setting may lock it")]
    Kept { kept: String },

    /// Windows couldn't read or set a laptop screen's brightness.
    #[error("Windows couldn't {0}")]
    Panel(String),

    #[error("{0}")]
    Unsupported(String),

    #[error("{0}")]
    Other(String),
}

impl Error {
    /// Transient network trouble worth one retry.
    pub fn is_transient(&self) -> bool {
        matches!(self, Error::Unreachable { .. } | Error::Timeout { .. } | Error::Http(_))
    }

    /// The monitor is off, not on the network, or not answering DDC/CI (or, for a
    /// laptop screen, Windows).
    pub fn is_offline(&self) -> bool {
        matches!(self, Error::Unreachable { .. } | Error::Timeout { .. } | Error::Ddc { .. } | Error::Panel(_))
    }

    pub fn needs_pairing(&self) -> bool {
        matches!(self, Error::Unauthorized | Error::NotPaired)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
