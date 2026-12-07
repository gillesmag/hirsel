use super::plan::{NetworkSettings, SettingsRefusal};
use hirsel_config_schema::host_v1;
use hirsel_core_net::tls::{
    ALPN_NAME_MAX, CONTROL_HEADROOM, DEFAULT_ALPN_COUNT, MAX_WIRE, RECORD, TLS13_WIRE,
};

// Leave room for the other ClientHello fields in the two-record handshake slot.
const ALPN_COUNT_MAX: usize = RECORD / (1 + ALPN_NAME_MAX);

/// The TLS setting a host document refused, or its document as a whole.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TlsSettingFailure {
    Document,
    AlpnCount,
    TicketCache,
    CommittedCiphertext,
}

/// The host TLS settings could not be read or validated.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TlsSettingsError {
    setting: TlsSettingFailure,
    message: String,
}

impl TlsSettingsError {
    fn new(setting: TlsSettingFailure, message: String) -> Self {
        Self { setting, message }
    }

    pub fn setting(&self) -> TlsSettingFailure {
        self.setting
    }
}

impl std::fmt::Display for TlsSettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for TlsSettingsError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TlsSettings {
    pub alpn_count: usize,
    pub ticket_cache: usize,
    pub committed_ciphertext: usize,
}

impl Default for TlsSettings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl TlsSettings {
    pub const DEFAULT: Self = Self {
        alpn_count: DEFAULT_ALPN_COUNT,
        ticket_cache: 16 * 1024 * 1024,
        committed_ciphertext: 16 * TLS13_WIRE + CONTROL_HEADROOM,
    };

    fn bind<E>(
        input: host_v1::TlsSettings,
        check: impl Fn(&'static str, u32, u32, u32) -> Result<u32, E>,
    ) -> Result<Self, E> {
        let field = |name, value: Option<u32>, default: usize, min: usize, max: usize| {
            check(
                name,
                value.unwrap_or(default as u32),
                min as u32,
                max as u32,
            )
            .map(|value| value as usize)
        };
        Ok(Self {
            alpn_count: field(
                "host.tls.alpn_count",
                input.alpn_count,
                Self::DEFAULT.alpn_count,
                1,
                ALPN_COUNT_MAX,
            )?,
            ticket_cache: field(
                "host.tls.ticket_cache",
                input.ticket_cache,
                Self::DEFAULT.ticket_cache,
                0,
                64 * 1024 * 1024,
            )?,
            committed_ciphertext: field(
                "host.tls.committed_ciphertext",
                input.committed_ciphertext,
                Self::DEFAULT.committed_ciphertext,
                2 * MAX_WIRE,
                Self::DEFAULT.committed_ciphertext,
            )?,
        })
    }

    /// The native host profile, validated at the run's first TLS use.
    pub fn configured() -> Result<Self, TlsSettingsError> {
        tls_settings()
    }
}

fn tls_settings() -> Result<TlsSettings, TlsSettingsError> {
    let refuse = |error: SettingsRefusal| {
        let setting = match &error {
            SettingsRefusal::Range { field, .. } => match *field {
                "host.tls.alpn_count" => TlsSettingFailure::AlpnCount,
                "host.tls.ticket_cache" => TlsSettingFailure::TicketCache,
                "host.tls.committed_ciphertext" => TlsSettingFailure::CommittedCiphertext,
                _ => TlsSettingFailure::Document,
            },
            _ => TlsSettingFailure::Document,
        };
        TlsSettingsError::new(setting, error.to_string())
    };
    let settings = NetworkSettings::configured_typed().map_err(&refuse)?;
    let Some(input) = settings.tls else {
        return Ok(TlsSettings::DEFAULT);
    };
    TlsSettings::bind(input, |field, value, min, max| {
        if (min..=max).contains(&value) {
            Ok(value)
        } else {
            Err(SettingsRefusal::Range {
                field,
                value,
                min,
                max,
            })
        }
    })
    .map_err(refuse)
}
