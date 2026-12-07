use crate::{
    commands::{
        play::{self, LintSeverity},
        ssh::expand_tilde,
    },
    config,
    context::Context,
    output::OutputFormat,
    project, secrets,
};
use anyhow::{Context as _, Result};
use clap::Args;
use colored::Colorize;
use serde::Serialize;
use std::path::Path;

#[derive(Args)]
pub struct DoctorArgs {
    /// Also statically inspect playbooks in the current project
    #[arg(long)]
    pub project: bool,
}

#[derive(Serialize)]
struct DoctorCheck {
    name: &'static str,
    status: Status,
    message: String,
}

#[derive(Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Status {
    Ok,
    Warn,
    Fail,
}

pub fn run(args: DoctorArgs, ctx: &Context) -> Result<()> {
    let mut checks = Vec::new();
    checks.extend(check_git());
    checks.push(check_keychain());
    checks.extend(check_ssh(ctx));
    checks.push(check_current_exe());
    checks.push(check_config_summary(ctx));
    if args.project {
        checks.extend(check_project(ctx)?);
    }

    let has_fail = checks.iter().any(|c| c.status == Status::Fail);

    if ctx.output == OutputFormat::Json {
        println!(
            "{}",
            serde_json::json!({"checks": checks, "healthy": !has_fail})
        );
        if has_fail {
            std::process::exit(1);
        }
        return Ok(());
    }

    for c in &checks {
        let icon = match c.status {
            Status::Ok => "✓".green().bold(),
            Status::Warn => "⚠".yellow().bold(),
            Status::Fail => "✗".red().bold(),
        };
        println!("{icon} {} — {}", c.name.bold(), c.message);
    }
    if has_fail {
        anyhow::bail!("doctor: one or more checks failed");
    }
    Ok(())
}

fn check_project(ctx: &Context) -> Result<Vec<DoctorCheck>> {
    const MAX_PLAYBOOK_BYTES: u64 = 1024 * 1024;
    let (_, root) = project::load().context("loading current project")?;
    let playbooks_dir = root.join("playbooks");
    let entries = match std::fs::read_dir(&playbooks_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(vec![DoctorCheck {
                name: "project_playbooks",
                status: Status::Warn,
                message: format!("{} does not exist", playbooks_dir.display()),
            }]);
        }
        Err(error) => {
            return Err(error).with_context(|| format!("reading {}", playbooks_dir.display()));
        }
    };

    let canonical_dir = playbooks_dir.canonicalize()?;
    let mut files = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("yml" | "yaml")
            ) {
                return None;
            }
            let canonical = path.canonicalize().ok()?;
            if canonical.parent() != Some(canonical_dir.as_path()) {
                return None;
            }
            let metadata = std::fs::metadata(&canonical).ok()?;
            (metadata.is_file() && metadata.len() <= MAX_PLAYBOOK_BYTES).then_some(canonical)
        })
        .collect::<Vec<_>>();
    files.sort();

    if files.is_empty() {
        return Ok(vec![DoctorCheck {
            name: "project_playbooks",
            status: Status::Warn,
            message: format!("no YAML playbooks found in {}", playbooks_dir.display()),
        }]);
    }

    let mut checks = vec![DoctorCheck {
        name: "project_playbooks",
        status: Status::Ok,
        message: format!("{} playbook(s) found", files.len()),
    }];
    for path in files {
        let label = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("playbook");
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) => {
                checks.push(DoctorCheck {
                    name: "playbook_yaml",
                    status: Status::Fail,
                    message: format!("{label}: could not read YAML ({error})"),
                });
                continue;
            }
        };
        let playbook = match serde_yaml::from_str::<play::Playbook>(&content) {
            Ok(playbook) => playbook,
            Err(error) => {
                checks.push(DoctorCheck {
                    name: "playbook_yaml",
                    status: Status::Fail,
                    message: format!("{label}: {error}"),
                });
                continue;
            }
        };
        let findings = play::lint_playbook(
            &playbook,
            path.parent().unwrap_or(Path::new(".")),
            &root,
            ctx,
        );
        if findings.is_empty() {
            checks.push(DoctorCheck {
                name: "playbook_lint",
                status: Status::Ok,
                message: format!("{label}: no static findings"),
            });
        } else {
            for finding in findings {
                checks.push(DoctorCheck {
                    name: "playbook_lint",
                    status: match finding.severity {
                        LintSeverity::Error => Status::Fail,
                        LintSeverity::Warning | LintSeverity::Recommendation => Status::Warn,
                    },
                    message: format!("{label} / {}: {}", finding.task, finding.message),
                });
            }
        }
    }
    Ok(checks)
}

fn check_git() -> Vec<DoctorCheck> {
    let installed = std::process::Command::new("git").arg("--version").output();
    let mut out = vec![match installed {
        Ok(o) if o.status.success() => DoctorCheck {
            name: "git",
            status: Status::Ok,
            message: String::from_utf8_lossy(&o.stdout).trim().to_string(),
        },
        _ => DoctorCheck {
            name: "git",
            status: Status::Fail,
            message: "git not found on PATH".into(),
        },
    }];

    let name_set = std::process::Command::new("git")
        .args(["config", "--get", "user.name"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let email_set = std::process::Command::new("git")
        .args(["config", "--get", "user.email"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    out.push(if name_set && email_set {
        DoctorCheck {
            name: "git_identity",
            status: Status::Ok,
            message: "user.name and user.email configured".into(),
        }
    } else {
        DoctorCheck {
            name: "git_identity",
            status: Status::Warn,
            message: "git user.name/user.email not set".into(),
        }
    });
    out
}

fn check_keychain() -> DoctorCheck {
    const PROBE: &str = "__tooler_doctor_probe__";
    let result = secrets::set_token(PROBE, "probe").and_then(|_| {
        let value = secrets::get_token(PROBE)?;
        secrets::delete_token(PROBE)?;
        Ok(value)
    });
    match result {
        Ok(Some(v)) if v == "probe" => DoctorCheck {
            name: "keychain",
            status: Status::Ok,
            message: "OS keychain read/write round-trip succeeded".into(),
        },
        Ok(_) => DoctorCheck {
            name: "keychain",
            status: Status::Fail,
            message: "keychain round-trip returned an unexpected value".into(),
        },
        Err(e) => DoctorCheck {
            name: "keychain",
            status: Status::Fail,
            message: e.to_string(),
        },
    }
}

fn check_ssh(ctx: &Context) -> Vec<DoctorCheck> {
    let mut out = vec![if std::env::var_os("SSH_AUTH_SOCK").is_some() {
        DoctorCheck {
            name: "ssh_agent",
            status: Status::Ok,
            message: "SSH_AUTH_SOCK is set".into(),
        }
    } else {
        DoctorCheck {
            name: "ssh_agent",
            status: Status::Warn,
            message: "SSH_AUTH_SOCK not set (key-based auth without an agent may still work)"
                .into(),
        }
    }];

    let mut names: Vec<&String> = ctx.config.server.keys().collect();
    names.sort();
    for name in names {
        let Some(key) = ctx.config.server[name].key.as_deref() else {
            continue;
        };
        let path = expand_tilde(key);
        out.push(if path.is_file() {
            DoctorCheck {
                name: "ssh_key",
                status: Status::Ok,
                message: format!("{name}: {} readable", path.display()),
            }
        } else {
            DoctorCheck {
                name: "ssh_key",
                status: Status::Fail,
                message: format!("{name}: {} not found", path.display()),
            }
        });
    }
    out
}

fn check_current_exe() -> DoctorCheck {
    match std::env::current_exe() {
        Ok(p) => DoctorCheck {
            name: "self_exe",
            status: Status::Ok,
            message: p.display().to_string(),
        },
        Err(e) => DoctorCheck {
            name: "self_exe",
            status: Status::Fail,
            message: format!("cannot resolve tooler binary (breaks MCP tool execution): {e}"),
        },
    }
}

fn check_config_summary(ctx: &Context) -> DoctorCheck {
    DoctorCheck {
        name: "config",
        status: Status::Ok,
        message: format!(
            "{} — {} profile(s), {} server(s)",
            config::config_path().display(),
            ctx.config.profile.len(),
            ctx.config.server.len(),
        ),
    }
}
