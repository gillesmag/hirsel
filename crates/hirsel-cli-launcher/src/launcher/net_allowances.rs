use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

pub(super) fn apply_child_network_settings(
    command: &mut Command,
    scratch: &Path,
    allowances: Option<&crate::operator::NetAllowances>,
) -> io::Result<()> {
    if let Some(net_allowances) = allowances
        && (net_allowances.tcp_kernel_bytes > 0
            || net_allowances.udp_kernel_bytes > 0
            || net_allowances.busy_poll_us > 0
            || net_allowances.hw_timestamps)
    {
        let settings_path = write_child_network_settings(
            scratch,
            std::env::var_os("HIRSEL_NETWORK_SETTINGS").as_deref(),
            net_allowances,
        )?;
        command.env("HIRSEL_NETWORK_SETTINGS", settings_path);
    }
    Ok(())
}

pub(crate) fn write_child_network_settings(
    scratch: &Path,
    inherited: Option<&OsStr>,
    allowances: &crate::operator::NetAllowances,
) -> io::Result<PathBuf> {
    use hirsel_config_schema::{Config, Limits, host_v1};

    let mut doc = match inherited {
        Some(path) => {
            let raw = std::fs::read(path)?;
            host_v1::Network::read(&raw, Limits::default())
                .map_err(|err| io::Error::other(format!("read HIRSEL_NETWORK_SETTINGS: {err}")))?
        }
        None => host_v1::Network {
            net: None,
            credentials: None,
            tls: None,
            udp: None,
            tcp: None,
        },
    };
    if allowances.tcp_kernel_bytes > 0 {
        let tcp = doc
            .tcp
            .get_or_insert(host_v1::TcpSettings { kernel_bytes: None });
        tcp.kernel_bytes = Some(allowances.tcp_kernel_bytes);
    }
    if allowances.udp_kernel_bytes > 0 {
        let udp = doc.udp.get_or_insert(host_v1::UdpSettings {
            kernel_bytes: None,
            backend: None,
            ingress_measure: None,
            group_measure: None,
        });
        udp.kernel_bytes = Some(allowances.udp_kernel_bytes);
    }
    if allowances.busy_poll_us > 0 || allowances.hw_timestamps {
        let net = doc.net.get_or_insert(host_v1::NetSettings {
            udp_batch: None,
            udp_bytes: None,
            completions: None,
            poll_order: None,
            busy_poll_us: None,
            hw_timestamps: None,
            udp_dscp: None,
            tx_stamp_queue: None,
            tx_stamp_batch: None,
        });
        if allowances.busy_poll_us > 0 {
            net.busy_poll_us = Some(allowances.busy_poll_us);
        }
        if allowances.hw_timestamps {
            net.hw_timestamps = Some(true);
        }
    }
    let rendered = format_network_settings(&doc);
    let path = scratch.join("network-settings.hcfg");
    std::fs::write(&path, rendered)?;
    Ok(path)
}

fn format_network_settings(doc: &hirsel_config_schema::host_v1::Network) -> String {
    use hirsel_config_schema::host_v1::{PollOrder, UdpBackend};
    let mut top = Vec::new();
    if let Some(net) = &doc.net {
        let mut fields = Vec::new();
        if let Some(v) = net.udp_batch {
            fields.push(format!("udp_batch: Some({v})"));
        }
        if let Some(v) = net.udp_bytes {
            fields.push(format!("udp_bytes: Some({v})"));
        }
        if let Some(v) = net.completions {
            fields.push(format!("completions: Some({v})"));
        }
        if let Some(v) = &net.poll_order {
            let name = match v {
                PollOrder::Rotating => "Rotating",
                PollOrder::RotatingGroupsFirst => "RotatingGroupsFirst",
            };
            fields.push(format!("poll_order: Some({name})"));
        }
        if let Some(v) = net.busy_poll_us {
            fields.push(format!("busy_poll_us: Some({v})"));
        }
        if let Some(v) = net.hw_timestamps {
            fields.push(format!("hw_timestamps: Some({v})"));
        }
        if let Some(v) = net.tx_stamp_queue {
            fields.push(format!("tx_stamp_queue: Some({v})"));
        }
        if let Some(v) = net.tx_stamp_batch {
            fields.push(format!("tx_stamp_batch: Some({v})"));
        }
        top.push(format!("net: Some(NetSettings({}))", fields.join(", ")));
    }
    if let Some(cred) = &doc.credentials {
        let mut fields = Vec::new();
        if let Some(v) = cred.imds_ttl_s {
            fields.push(format!("imds_ttl_s: Some({v})"));
        }
        top.push(format!(
            "credentials: Some(ImdsSettings({}))",
            fields.join(", ")
        ));
    }
    if let Some(tls) = &doc.tls {
        let mut fields = Vec::new();
        if let Some(v) = tls.alpn_count {
            fields.push(format!("alpn_count: Some({v})"));
        }
        if let Some(v) = tls.ticket_cache {
            fields.push(format!("ticket_cache: Some({v})"));
        }
        if let Some(v) = tls.committed_ciphertext {
            fields.push(format!("committed_ciphertext: Some({v})"));
        }
        top.push(format!("tls: Some(TlsSettings({}))", fields.join(", ")));
    }
    if let Some(udp) = &doc.udp {
        let mut fields = Vec::new();
        if let Some(v) = udp.kernel_bytes {
            fields.push(format!("kernel_bytes: Some({v})"));
        }
        if let Some(v) = &udp.backend {
            let name = match v {
                UdpBackend::Auto => "Auto",
                UdpBackend::Epoll => "Epoll",
                UdpBackend::IoUring => "IoUring",
                UdpBackend::Kqueue => "Kqueue",
            };
            fields.push(format!("backend: Some({name})"));
        }
        if let Some(v) = udp.ingress_measure {
            fields.push(format!("ingress_measure: Some({v})"));
        }
        if let Some(v) = udp.group_measure {
            fields.push(format!("group_measure: Some({v})"));
        }
        top.push(format!("udp: Some(UdpSettings({}))", fields.join(", ")));
    }
    if let Some(tcp) = &doc.tcp {
        let mut fields = Vec::new();
        if let Some(v) = tcp.kernel_bytes {
            fields.push(format!("kernel_bytes: Some({v})"));
        }
        top.push(format!("tcp: Some(TcpSettings({}))", fields.join(", ")));
    }
    format!("host_v1.Network({})", top.join(", "))
}
