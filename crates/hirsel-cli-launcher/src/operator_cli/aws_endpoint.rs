#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum EndpointClass {
    Aws,
    Other,
    Refused,
}

pub(crate) fn endpoint_class(endpoint: &str, aws_region: &str) -> EndpointClass {
    let Some((scheme, authority)) = endpoint.split_once("://") else {
        return EndpointClass::Refused;
    };
    let authority = authority.split('/').next().unwrap_or_default();
    // An empty port (`host:`) is the default port (RFC 3986 §6.2.3), not an explicit one.
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, "")) => (host, None),
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if !under_aws_suffix(host) {
        return EndpointClass::Other;
    }
    if scheme == "https" && port.is_none() && aws_service_host(host, aws_region) {
        EndpointClass::Aws
    } else {
        EndpointClass::Refused
    }
}

pub(crate) struct Partition {
    regions: &'static str,
    pub(crate) dns_suffix: &'static str,
    dual_stack_dns_suffix: &'static str,
    regional: &'static [&'static str],
    global: &'static [&'static str],
    global_region: &'static str,
    accelerate: &'static [&'static str],
}

const FULL: &[&str] = &[
    "s3.",
    "s3-",
    "s3.dualstack.",
    "s3-fips.",
    "s3-fips.dualstack.",
];
const ISO: &[&str] = &["s3.", "s3-fips.", "s3-fips.dualstack."];

const PARTITIONS: &[Partition] = &[
    Partition {
        regions: "",
        dns_suffix: "amazonaws.com",
        dual_stack_dns_suffix: "api.aws",
        regional: FULL,
        global: &["s3", "s3-external-1"],
        global_region: "us-east-1",
        accelerate: &["s3-accelerate", "s3-accelerate.dualstack"],
    },
    Partition {
        regions: "cn-",
        dns_suffix: "amazonaws.com.cn",
        dual_stack_dns_suffix: "api.amazonwebservices.com.cn",
        regional: &["s3.", "s3-", "s3.dualstack."],
        global: &[],
        global_region: "cn-northwest-1",
        accelerate: &[],
    },
    Partition {
        regions: "eusc-de-",
        dns_suffix: "amazonaws.eu",
        dual_stack_dns_suffix: "api.amazonwebservices.eu",
        regional: &["s3."],
        global: &[],
        global_region: "eusc-de-east-1",
        accelerate: &[],
    },
    Partition {
        regions: "us-iso-",
        dns_suffix: "c2s.ic.gov",
        dual_stack_dns_suffix: "api.aws.ic.gov",
        regional: ISO,
        global: &[],
        global_region: "us-iso-east-1",
        accelerate: &[],
    },
    Partition {
        regions: "us-isob-",
        dns_suffix: "sc2s.sgov.gov",
        dual_stack_dns_suffix: "api.aws.scloud",
        regional: ISO,
        global: &[],
        global_region: "us-isob-east-1",
        accelerate: &[],
    },
    Partition {
        regions: "eu-isoe-",
        dns_suffix: "cloud.adc-e.uk",
        dual_stack_dns_suffix: "api.cloud-aws.adc-e.uk",
        regional: &["s3."],
        global: &[],
        global_region: "eu-isoe-west-1",
        accelerate: &[],
    },
    Partition {
        regions: "us-isof-",
        dns_suffix: "csp.hci.ic.gov",
        dual_stack_dns_suffix: "api.aws.hci.ic.gov",
        regional: &["s3."],
        global: &[],
        global_region: "us-isof-south-1",
        accelerate: &[],
    },
    Partition {
        regions: "us-gov-",
        dns_suffix: "amazonaws.com",
        dual_stack_dns_suffix: "api.aws",
        regional: FULL,
        global: &[],
        global_region: "us-gov-west-1",
        accelerate: &["s3-accelerate", "s3-accelerate.dualstack"],
    },
];

pub(crate) fn partition_of(region: &str) -> &'static Partition {
    PARTITIONS
        .iter()
        .find(|p| !p.regions.is_empty() && region.starts_with(p.regions))
        .unwrap_or(&PARTITIONS[0])
}

fn ends_in_label(host: &[u8], suffix: &[u8]) -> bool {
    host.len() >= suffix.len()
        && host[host.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        && (host.len() == suffix.len() || host[host.len() - suffix.len() - 1] == b'.')
}

fn under_aws_suffix(host: &str) -> bool {
    let host = host.trim_end_matches('.').as_bytes();
    PARTITIONS.iter().any(|p| {
        ends_in_label(host, p.dns_suffix.as_bytes())
            || ends_in_label(host, p.dual_stack_dns_suffix.as_bytes())
    })
}

fn aws_region_name(region: &str) -> bool {
    (1..=32).contains(&region.len())
        && !region.starts_with('-')
        && !region.ends_with('-')
        && region
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn aws_service_host(host: &str, region: &str) -> bool {
    if !aws_region_name(region) {
        return false;
    }
    let p = partition_of(region);
    let Some(label) = host
        .strip_suffix(p.dns_suffix)
        .and_then(|h| h.strip_suffix('.'))
    else {
        return false;
    };
    if p.global.contains(&label) {
        return region == p.global_region;
    }
    // Acceleration is virtual-hosted only, so path style refuses it.
    if p.accelerate.contains(&label) {
        return false;
    }
    p.regional
        .iter()
        .any(|form| label.strip_prefix(form) == Some(region))
}

#[cfg(test)]
mod tests {
    use super::{EndpointClass, endpoint_class};

    #[test]
    fn endpoint_rule_matches_the_s3_table() {
        use EndpointClass::{Aws, Other, Refused};
        for (endpoint, region, expected) in [
            ("https://s3.us-east-1.amazonaws.com", "us-east-1", Aws),
            ("https://s3-us-west-2.amazonaws.com", "us-west-2", Aws),
            ("https://s3.amazonaws.com", "us-east-1", Aws),
            (
                "https://s3.dualstack.us-east-2.amazonaws.com",
                "us-east-2",
                Aws,
            ),
            (
                "https://s3-fips.us-gov-west-1.amazonaws.com",
                "us-gov-west-1",
                Aws,
            ),
            (
                "https://s3-fips.dualstack.ca-central-1.amazonaws.com",
                "ca-central-1",
                Aws,
            ),
            ("https://s3.cn-north-1.amazonaws.com.cn", "cn-north-1", Aws),
            (
                "https://s3-cn-northwest-1.amazonaws.com.cn",
                "cn-northwest-1",
                Aws,
            ),
            ("https://s3.amazonaws.com", "eu-west-1", Refused),
            ("https://s3.us-west-2.amazonaws.com", "us-east-1", Refused),
            (
                "https://s3.us-east-1.amazonaws.com:8443",
                "us-east-1",
                Refused,
            ),
            ("https://S3.US-EAST-1.AMAZONAWS.COM", "us-east-1", Refused),
            ("https://s3.us-east-1.amazonaws.com.", "us-east-1", Refused),
            (
                "https://s3.us-east-1.amazonaws.com:443",
                "us-east-1",
                Refused,
            ),
            ("https://s3.us-east-1.amazonaws.com:", "us-east-1", Aws),
            ("https://com", "us-east-1", Other),
            ("http://s3.us-east-1.amazonaws.com", "us-east-1", Refused),
            ("https://s3-accelerate.amazonaws.com", "us-west-2", Refused),
            (
                "https://s3-accelerate.dualstack.amazonaws.com",
                "eu-central-1",
                Refused,
            ),
            ("https://s3-accelerate.amazonaws.com", "accelerate", Refused),
            ("https://s3.cn-north-1.amazonaws.com", "cn-north-1", Refused),
            (
                "https://s3.us-east-1.amazonaws.com.cn",
                "us-east-1",
                Refused,
            ),
            (
                "https://s3-fips.cn-north-1.amazonaws.com.cn",
                "cn-north-1",
                Refused,
            ),
            (
                "https://s3.dualstack.cn-north-1.amazonaws.com.cn",
                "cn-north-1",
                Aws,
            ),
            ("https://s3-external-1.amazonaws.com", "us-east-1", Aws),
            ("https://s3-external-1.amazonaws.com", "eu-west-1", Refused),
            (
                "https://s3.dualstack.cn-north-1.amazonaws.com",
                "cn-north-1",
                Refused,
            ),
            ("https://s3.amazonaws.com.cn", "cn-north-1", Refused),
            (
                "https://s3-accesspoint.us-east-1.amazonaws.com",
                "us-east-1",
                Refused,
            ),
            (
                "https://other.s3.us-east-1.amazonaws.com",
                "us-east-1",
                Refused,
            ),
            ("https://amazonaws.com", "us-east-1", Refused),
            (
                "https://s3.us-gov-east-1.amazonaws.com",
                "us-gov-east-1",
                Aws,
            ),
            (
                "https://s3.eusc-de-east-1.amazonaws.eu",
                "eusc-de-east-1",
                Aws,
            ),
            (
                "https://s3-fips.us-iso-west-1.c2s.ic.gov",
                "us-iso-west-1",
                Aws,
            ),
            (
                "https://s3.us-isob-east-1.sc2s.sgov.gov",
                "us-isob-east-1",
                Aws,
            ),
            (
                "https://s3.eu-isoe-west-1.cloud.adc-e.uk",
                "eu-isoe-west-1",
                Aws,
            ),
            (
                "https://s3.us-isof-south-1.csp.hci.ic.gov",
                "us-isof-south-1",
                Aws,
            ),
            ("https://s3.us-east-1.amazonaws.eu", "us-east-1", Refused),
            (
                "https://s3.us-iso-east-1.amazonaws.com",
                "us-iso-east-1",
                Refused,
            ),
            (
                "https://s3.eusc-de-east-1.amazonaws.com",
                "eusc-de-east-1",
                Refused,
            ),
            (
                "https://s3-fips.eusc-de-east-1.amazonaws.eu",
                "eusc-de-east-1",
                Refused,
            ),
            (
                "https://s3.dualstack.us-iso-east-1.c2s.ic.gov",
                "us-iso-east-1",
                Refused,
            ),
            (
                "https://s3.dualstack.us-east-1.api.aws",
                "us-east-1",
                Refused,
            ),
            (
                "https://s3.cn-north-1.api.amazonwebservices.com.cn",
                "cn-north-1",
                Refused,
            ),
            (
                "https://s3.eusc-de-east-1.api.amazonwebservices.eu",
                "eusc-de-east-1",
                Refused,
            ),
            (
                "https://s3.us-iso-east-1.api.aws.ic.gov",
                "us-iso-east-1",
                Refused,
            ),
            (
                "https://s3.us-isob-east-1.api.aws.scloud",
                "us-isob-east-1",
                Refused,
            ),
            (
                "https://s3.eu-isoe-west-1.api.cloud-aws.adc-e.uk",
                "eu-isoe-west-1",
                Refused,
            ),
            (
                "https://s3.us-isof-south-1.api.aws.hci.ic.gov",
                "us-isof-south-1",
                Refused,
            ),
            (
                "https://s3.eusc-de-east-1.amazonaws.eu.example.com",
                "eusc-de-east-1",
                Other,
            ),
            (
                "https://s3.us-iso-east-1.notc2s.ic.gov",
                "us-iso-east-1",
                Other,
            ),
            ("https://s3.nl-ams.scw.cloud", "nl-ams", Other),
            ("https://s3.fr-par.scw.cloud", "fr-par", Other),
            ("https://fly.storage.tigris.dev", "auto", Other),
            (
                "https://s3.us-east-1.amazonaws.com.example.test",
                "us-east-1",
                Other,
            ),
            ("https://s3.notamazonaws.com", "us-east-1", Other),
        ] {
            assert_eq!(
                endpoint_class(endpoint, region),
                expected,
                "{endpoint} {region}"
            );
        }
    }
}
