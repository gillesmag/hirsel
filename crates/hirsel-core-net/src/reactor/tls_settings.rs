use super::plan::{NetworkSettings, SettingsRefusal};

pub(crate) fn tls_settings() -> Result<crate::tls::Settings, crate::tls::ConfiguredError> {
    let refuse = |error: SettingsRefusal| {
        let setting = match &error {
            SettingsRefusal::Range { field, .. } => match *field {
                "host.tls.alpn_count" => crate::tls::SettingFailure::AlpnCount,
                "host.tls.ticket_cache" => crate::tls::SettingFailure::TicketCache,
                "host.tls.committed_ciphertext" => crate::tls::SettingFailure::CommittedCiphertext,
                _ => crate::tls::SettingFailure::Document,
            },
            _ => crate::tls::SettingFailure::Document,
        };
        crate::tls::ConfiguredError::new(setting, error.to_string())
    };
    let settings = NetworkSettings::configured_typed().map_err(&refuse)?;
    let Some(input) = settings.tls else {
        return Ok(crate::tls::Settings::DEFAULT);
    };
    crate::tls::Settings::bind(input, |field, value, min, max| {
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
