//! Project-local guardrails for playbook execution.
use super::*;
use crate::context::Context as ToolerContext;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Optional `.tooler/policy.yml` guardrails. An empty server list preserves the
/// existing behavior; a non-empty list is an exact allowlist of configured server names.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct PlayPolicy {
    pub(crate) allowed_servers: Vec<String>,
    pub(crate) require_approval: bool,
}

impl PlayPolicy {
    pub(crate) fn load(project_root: &Path) -> Result<Self> {
        let path = policy_path(project_root);
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("reading playbook policy {}", path.display()))?;
        let policy: Self = serde_yaml::from_str(&content)
            .with_context(|| format!("parsing playbook policy {}", path.display()))?;
        policy.validate(&path)?;
        Ok(policy)
    }

    fn validate(&self, path: &Path) -> Result<()> {
        let mut seen = HashSet::new();
        for server in &self.allowed_servers {
            if server.trim().is_empty() {
                bail!(
                    "playbook policy {} contains an empty server name",
                    path.display()
                );
            }
            if !seen.insert(server) {
                bail!(
                    "playbook policy {} contains duplicate server '{}'",
                    path.display(),
                    server
                );
            }
        }
        Ok(())
    }

    pub(crate) fn check_server(&self, server: &str) -> Result<()> {
        if !self.allowed_servers.is_empty() && !self.allowed_servers.iter().any(|s| s == server) {
            bail!(
                "playbook policy blocked server '{server}' — add it to .tooler/policy.yml \
                 allowed_servers after review"
            );
        }
        Ok(())
    }
}

pub(crate) fn policy_path(project_root: &Path) -> PathBuf {
    project_root.join(".tooler").join("policy.yml")
}

/// Collects every named server a concrete task may target. Fleet targets are expanded
/// from configured groups/all here so the allowlist is checked before any connection.
pub(crate) fn task_server_targets(
    task: &Task,
    vars: &HashMap<String, String>,
    ctx: &ToolerContext,
) -> Vec<String> {
    let mut targets = Vec::new();
    macro_rules! server {
        ($spec:expr) => {
            if let Some(spec) = &$spec {
                targets.push(render(&spec.server, vars));
            }
        };
    }
    server!(task.ssh);
    server!(task.fs_cat);
    server!(task.fs_write);
    server!(task.systemd_restart);
    server!(task.systemd_status);
    server!(task.logs_tail);
    server!(task.logs_grep);
    server!(task.ps_list);
    server!(task.ps_kill);
    server!(task.stat);
    server!(task.sync_db);
    server!(task.sync_files);
    server!(task.db_exec);
    server!(task.db_query);
    server!(task.db_load);
    server!(task.deploy);
    server!(task.upload);
    server!(task.cron);
    if let Some(spec) = &task.template
        && let Some(server) = &spec.server
    {
        targets.push(render(server, vars));
    }
    if let Some(spec) = &task.wait_for
        && let Some(ssh) = &spec.ssh
    {
        targets.push(render(&ssh.server, vars));
    }
    if let Some(spec) = &task.fleet {
        if let Some(names) = &spec.servers {
            targets.extend(names.split(',').map(|s| render(s.trim(), vars)));
        } else if let Some(group) = &spec.group {
            if let Some(configured) = ctx.config.group.get(group) {
                targets.extend(configured.members.iter().cloned());
            }
        } else if spec.all {
            targets.extend(ctx.config.server.keys().cloned());
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_allowlist_preserves_existing_server_access() {
        assert!(PlayPolicy::default().check_server("production").is_ok());
    }

    #[test]
    fn configured_server_allowlist_is_exact() {
        let policy: PlayPolicy =
            serde_yaml::from_str("allowed_servers: [staging]\nrequire_approval: true\n").unwrap();
        assert!(policy.check_server("staging").is_ok());
        assert!(policy.check_server("production").is_err());
        assert!(policy.require_approval);
    }

    #[test]
    fn policy_rejects_unknown_fields_and_duplicate_servers() {
        assert!(
            serde_yaml::from_str::<PlayPolicy>("allowed_servers: [staging]\nunknown: true")
                .is_err()
        );
        let duplicate: PlayPolicy =
            serde_yaml::from_str("allowed_servers: [staging, staging]").unwrap();
        assert!(duplicate.validate(Path::new(".tooler/policy.yml")).is_err());
    }
}
