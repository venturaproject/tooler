//! Scope-bound, low-impact web security posture assessment.
use crate::{context::Context, output::OutputFormat};
use anyhow::{Context as _, Result, bail};
use clap::{Args, Subcommand};
use reqwest::{StatusCode, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    net::{TcpStream, ToSocketAddrs},
    path::PathBuf,
    time::Duration,
};

const MAX_TARGETS: usize = 32;

#[derive(Args)]
pub struct SecurityArgs {
    #[command(subcommand)]
    pub command: SecurityCommand,
}

#[derive(Subcommand)]
pub enum SecurityCommand {
    /// Run low-impact HTTP security-header checks against URLs declared in a scope file
    Assess {
        /// Explicit authorization scope YAML (no wildcard targets)
        #[arg(long)]
        scope: PathBuf,
        /// Per-request timeout in seconds
        #[arg(long, default_value_t = 10)]
        timeout: u64,
        /// TCP connect timeout for explicitly listed scope ports (1–10 seconds)
        #[arg(long, default_value_t = 1)]
        port_timeout: u64,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    name: String,
    targets: Vec<String>,
    #[serde(default)]
    ports: Vec<u16>,
}

#[derive(Debug, Serialize)]
struct Assessment {
    scope: String,
    target_count: usize,
    targets: Vec<TargetAssessment>,
    success: bool,
}

#[derive(Debug, Serialize)]
struct TargetAssessment {
    url: String,
    status_code: Option<u16>,
    checks: Vec<Check>,
    exposed_ports: Vec<u16>,
    ports: Vec<PortAssessment>,
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct PortAssessment {
    port: u16,
    status: &'static str,
    detail: String,
}

#[derive(Debug, Serialize)]
struct Check {
    id: &'static str,
    status: &'static str,
    detail: String,
}

pub fn run(args: SecurityArgs, ctx: &Context) -> Result<()> {
    match args.command {
        SecurityCommand::Assess {
            scope,
            timeout,
            port_timeout,
        } => assess(&scope, timeout, port_timeout, ctx),
    }
}

fn assess(path: &PathBuf, timeout: u64, port_timeout: u64, ctx: &Context) -> Result<()> {
    if timeout == 0 {
        bail!("--timeout must be greater than zero");
    }
    if !(1..=10).contains(&port_timeout) {
        bail!("--port-timeout must be between 1 and 10 seconds");
    }
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading security scope {}", path.display()))?;
    let scope: Scope =
        serde_yaml::from_str(&text).with_context(|| format!("parsing scope {}", path.display()))?;
    validate_scope(&scope)?;

    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(timeout))
        // Never follow a redirect: it could leave the explicitly authorized scope.
        .redirect(Policy::none())
        .build()?;
    let targets = scope
        .targets
        .iter()
        .map(|raw| assess_target(&client, raw, &scope.ports, port_timeout))
        .collect::<Vec<_>>();
    let success = targets.iter().all(|target| target.error.is_none());
    let report = Assessment {
        scope: scope.name,
        target_count: targets.len(),
        targets,
        success,
    };

    if ctx.output == OutputFormat::Json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_plain(&report);
    }
    if !success {
        bail!("one or more scoped targets could not be assessed");
    }
    Ok(())
}

fn validate_scope(scope: &Scope) -> Result<()> {
    if scope.name.trim().is_empty() {
        bail!("scope name must not be empty");
    }
    if scope.targets.is_empty() || scope.targets.len() > MAX_TARGETS {
        bail!("scope must contain between 1 and {MAX_TARGETS} targets");
    }
    if scope.ports.len() > 16 {
        bail!("scope may list at most 16 TCP ports (no port ranges)");
    }
    let mut seen = HashSet::new();
    for raw in &scope.targets {
        let url = validate_target(raw)?;
        if !seen.insert(url.as_str().to_string()) {
            bail!("scope contains duplicate target '{raw}'");
        }
    }
    let mut seen_ports = HashSet::new();
    for port in &scope.ports {
        if *port == 0 || !seen_ports.insert(port) {
            bail!("scope ports must be unique valid TCP ports (1–65535)");
        }
    }
    Ok(())
}

fn validate_target(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).with_context(|| format!("invalid scoped URL '{raw}'"))?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!(
            "scope target '{raw}' must be an HTTP(S) URL without credentials, query, or fragment"
        );
    }
    Ok(url)
}

fn assess_target(
    client: &reqwest::blocking::Client,
    raw: &str,
    ports: &[u16],
    port_timeout: u64,
) -> TargetAssessment {
    let response = client.head(raw).send();
    match response {
        Ok(response) => {
            let status_code = response.status().as_u16();
            let checks = inspect_headers(response.status(), response.headers());
            let port_results = scan_explicit_ports(raw, ports, port_timeout);
            let exposed_ports = exposed_ports(&port_results);
            TargetAssessment {
                url: raw.to_string(),
                status_code: Some(status_code),
                checks,
                exposed_ports,
                ports: port_results,
                error: None,
            }
        }
        Err(error) => {
            let port_results = scan_explicit_ports(raw, ports, port_timeout);
            let exposed_ports = exposed_ports(&port_results);
            TargetAssessment {
                url: raw.to_string(),
                status_code: None,
                checks: vec![Check {
                    id: "http_head",
                    status: "error",
                    detail:
                        "Could not complete the scoped HEAD request; TLS validation is also unverified."
                            .to_string(),
                }],
                exposed_ports,
                ports: port_results,
                error: Some(error.to_string()),
            }
        }
    }
}

fn exposed_ports(ports: &[PortAssessment]) -> Vec<u16> {
    ports
        .iter()
        .filter(|port| port.status == "open")
        .map(|port| port.port)
        .collect()
}

fn scan_explicit_ports(raw: &str, ports: &[u16], timeout_secs: u64) -> Vec<PortAssessment> {
    let Ok(url) = validate_target(raw) else {
        return Vec::new();
    };
    let Some(host) = url.host_str() else {
        return Vec::new();
    };
    ports
        .iter()
        .map(|port| {
            let address = if host.contains(':') {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            };
            let open = address.to_socket_addrs().ok().is_some_and(|addresses| {
                addresses.into_iter().any(|address| {
                    TcpStream::connect_timeout(&address, Duration::from_secs(timeout_secs)).is_ok()
                })
            });
            PortAssessment {
                port: *port,
                status: if open { "open" } else { "closed_or_filtered" },
                detail: if open {
                    "TCP connection succeeded.".to_string()
                } else {
                    "TCP connection did not succeed; the port may be closed or filtered."
                        .to_string()
                },
            }
        })
        .collect()
}

fn inspect_headers(status: StatusCode, headers: &reqwest::header::HeaderMap) -> Vec<Check> {
    let mut checks = vec![Check {
        id: "http_head",
        status: if status.is_success() || status.is_redirection() {
            "pass"
        } else {
            "warn"
        },
        detail: format!("Scoped HEAD request returned HTTP {}", status.as_u16()),
    }];

    let https = headers.get("strict-transport-security").is_some();
    checks.push(Check {
        id: "strict_transport_security",
        status: if https { "pass" } else { "warn" },
        detail: if https {
            "Strict-Transport-Security is present.".to_string()
        } else {
            "Strict-Transport-Security is missing; confirm HTTPS is intended and configured."
                .to_string()
        },
    });

    push_header_check(
        &mut checks,
        headers,
        "content_security_policy",
        "content-security-policy",
        "Content-Security-Policy",
    );
    push_header_check(
        &mut checks,
        headers,
        "x_content_type_options",
        "x-content-type-options",
        "X-Content-Type-Options",
    );
    push_header_check(
        &mut checks,
        headers,
        "referrer_policy",
        "referrer-policy",
        "Referrer-Policy",
    );
    let frame_protection = headers.contains_key("x-frame-options")
        || headers
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().contains("frame-ancestors"));
    checks.push(Check {
        id: "clickjacking_protection",
        status: if frame_protection { "pass" } else { "warn" },
        detail: if frame_protection {
            "X-Frame-Options or CSP frame-ancestors is present.".to_string()
        } else {
            "Neither X-Frame-Options nor CSP frame-ancestors was detected.".to_string()
        },
    });
    checks
}

fn push_header_check(
    checks: &mut Vec<Check>,
    headers: &reqwest::header::HeaderMap,
    id: &'static str,
    header: &'static str,
    label: &'static str,
) {
    let present = headers.contains_key(header);
    checks.push(Check {
        id,
        status: if present { "pass" } else { "warn" },
        detail: if present {
            format!("{label} is present.")
        } else {
            format!("{label} is missing.")
        },
    });
}

fn print_plain(report: &Assessment) {
    println!("Security assessment: {}", report.scope);
    for target in &report.targets {
        println!(
            "\n{} (HTTP {})",
            target.url,
            target
                .status_code
                .map_or_else(|| "—".into(), |s| s.to_string())
        );
        if !target.ports.is_empty() {
            let summary = target
                .exposed_ports
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            println!(
                "  Exposed TCP ports: {}",
                if summary.is_empty() {
                    "none detected"
                } else {
                    &summary
                }
            );
        }
        for check in &target.checks {
            println!("  [{:>5}] {} — {}", check.status, check.id, check.detail);
        }
        for port in &target.ports {
            println!(
                "  [ {:>17}] TCP/{} — {}",
                port.status, port.port, port.detail
            );
        }
        if let Some(error) = &target.error {
            println!("  error: {error}");
        }
    }
    println!(
        "\n{} target(s); {}",
        report.target_count,
        if report.success {
            "assessment completed"
        } else {
            "assessment incomplete"
        }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_targets_must_be_explicit_http_urls_without_credentials_or_parameters() {
        assert!(validate_target("https://example.com/").is_ok());
        assert!(validate_target("http://example.com/health").is_ok());
        assert!(validate_target("https://user:pass@example.com/").is_err());
        assert!(validate_target("https://example.com/?token=secret").is_err());
        assert!(validate_target("https://example.com/#fragment").is_err());
        assert!(validate_target("ftp://example.com/").is_err());
    }

    #[test]
    fn scope_rejects_empty_duplicate_and_oversized_target_lists() {
        let scope = Scope {
            name: "test".into(),
            targets: vec!["https://example.com".into(), "https://example.com/".into()],
            ports: vec![],
        };
        assert!(validate_scope(&scope).is_err());
        let scope = Scope {
            name: "test".into(),
            targets: vec![],
            ports: vec![],
        };
        assert!(validate_scope(&scope).is_err());
    }

    #[test]
    fn scope_rejects_duplicate_or_excessive_port_lists() {
        let scope = Scope {
            name: "test".into(),
            targets: vec!["https://example.com".into()],
            ports: vec![22, 22],
        };
        assert!(validate_scope(&scope).is_err());
        let scope = Scope {
            name: "test".into(),
            targets: vec!["https://example.com".into()],
            ports: (1..=17).collect(),
        };
        assert!(validate_scope(&scope).is_err());
    }

    #[test]
    fn header_checks_report_presence_without_dumping_header_values() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            "content-security-policy",
            "default-src 'self'".parse().unwrap(),
        );
        headers.insert("x-frame-options", "DENY".parse().unwrap());
        let checks = inspect_headers(StatusCode::OK, &headers);
        assert_eq!(
            checks
                .iter()
                .find(|c| c.id == "content_security_policy")
                .unwrap()
                .status,
            "pass"
        );
        assert_eq!(
            checks
                .iter()
                .find(|c| c.id == "clickjacking_protection")
                .unwrap()
                .status,
            "pass"
        );
        assert!(!checks.iter().any(|c| c.detail.contains("default-src")));
    }

    #[test]
    fn exposed_port_summary_only_contains_successful_tcp_connections() {
        let ports = vec![
            PortAssessment {
                port: 22,
                status: "closed_or_filtered",
                detail: String::new(),
            },
            PortAssessment {
                port: 443,
                status: "open",
                detail: String::new(),
            },
        ];
        assert_eq!(exposed_ports(&ports), vec![443]);
    }
}
