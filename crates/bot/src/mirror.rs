//! Daily git mirror of every repo the GitHub App can see — the platform's
//! GitHub backup. Each repo is a bare mirror (all branches + tags, full
//! history) at `<data_dir>/mirrors/<org>/<repo>.git`; the data dir is in the
//! nightly restic backup (bootstrap step 60), so the mirrors go offsite with it.
//! Only the bot holds GitHub credentials, so the bot is what fetches.
//!
//! Repos that leave the installation stay on disk (archive, never delete).

use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use base64::Engine;
use secrecy::ExposeSecret;
use serde_json::Value;

use crate::AppState;

pub async fn mirror_all(state: &AppState) -> Result<()> {
    let (_, platform_tar) =
        crate::proxy::fetch_snapshot(state, &state.config.root_org, "platform", "main").await?;
    let platform = majnet_common::tarball::untar(&platform_tar)?;
    let projects = majnet_common::platform::ProjectsFile::parse(
        platform
            .get("projects.yaml")
            .context("platform repo has no projects.yaml")?,
    )?;
    let mut orgs = vec![state.config.root_org.clone()];
    orgs.extend(projects.projects.iter().map(|p| p.org.clone()));
    orgs.sort();
    orgs.dedup();

    let root = state.config.data_dir.join("mirrors");
    for org in &orgs {
        match mirror_org(state, &root, org).await {
            Ok(n) => tracing::info!(org, repos = n, "github mirror updated"),
            Err(e) => {
                tracing::error!(org, error = format!("{e:#}"), "github mirror failed");
                state
                    .store
                    .log_event("github-mirror", Some(org), &format!("FAILED: {e:#}"))?;
            }
        }
    }
    Ok(())
}

/// Mirror every repo of one org's installation. Errors on the first repo that
/// fails, after trying all of them.
async fn mirror_org(state: &AppState, root: &Path, org: &str) -> Result<usize> {
    let (client, token) = state.github.org_client_and_token(org).await?;
    let mut names = Vec::new();
    for page in 1.. {
        let r: Value = client
            .get(
                format!("/installation/repositories?per_page=100&page={page}"),
                None::<&()>,
            )
            .await
            .context("listing installation repositories")?;
        let repos = r["repositories"].as_array().cloned().unwrap_or_default();
        names.extend(
            repos
                .iter()
                .filter_map(|r| r["name"].as_str().map(String::from)),
        );
        if repos.len() < 100 {
            break;
        }
    }
    let mut failed = Vec::new();
    for name in &names {
        let url = format!("https://github.com/{org}/{name}.git");
        let dir = root.join(org).join(format!("{name}.git"));
        if let Err(e) = mirror_repo(&dir, &url, Some(token.expose_secret())).await {
            tracing::warn!(
                org,
                repo = name,
                error = format!("{e:#}"),
                "repo mirror failed"
            );
            failed.push(name.as_str());
        }
    }
    if !failed.is_empty() {
        bail!(
            "{} of {} repos failed: {}",
            failed.len(),
            names.len(),
            failed.join(", ")
        );
    }
    Ok(names.len())
}

/// Create (first time) and fetch one bare mirror. Branches and tags only —
/// GitHub's `refs/pull/*` would pull every PR's commits in too. The token
/// goes in through `GIT_CONFIG_*` env, so it is never in argv or on disk.
async fn mirror_repo(dir: &Path, url: &str, token: Option<&str>) -> Result<()> {
    if !dir.join("HEAD").exists() {
        tokio::fs::create_dir_all(dir).await?;
        git(dir, None, &["init", "-q", "--bare"]).await?;
        git(dir, None, &["config", "remote.origin.url", url]).await?;
        for spec in ["+refs/heads/*:refs/heads/*", "+refs/tags/*:refs/tags/*"] {
            git(dir, None, &["config", "--add", "remote.origin.fetch", spec]).await?;
        }
    }
    git(dir, token, &["fetch", "-q", "--prune", "origin"]).await
}

async fn git(dir: &Path, token: Option<&str>, args: &[&str]) -> Result<()> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(t) = token {
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{t}"));
        cmd.env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.extraHeader")
            .env(
                "GIT_CONFIG_VALUE_0",
                format!("Authorization: Basic {basic}"),
            );
    }
    let out = tokio::time::timeout(Duration::from_secs(600), cmd.output())
        .await
        .context("git timed out")??;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args[0],
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::mirror_repo;
    use std::process::Command;

    fn run(dir: &std::path::Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    #[tokio::test]
    async fn mirrors_then_follows_new_commits() {
        let tmp = std::env::temp_dir().join(format!("majnet-mirror-test-{}", std::process::id()));
        let src = tmp.join("src");
        std::fs::create_dir_all(&src).unwrap();
        run(&src, &["init", "-q", "-b", "main"]);
        let commit = |msg: &str| {
            run(
                &src,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    msg,
                ],
            )
        };
        commit("one");
        let url = format!("file://{}", src.display());
        let dst = tmp.join("m/org/src.git");

        mirror_repo(&dst, &url, None).await.unwrap();
        assert_eq!(
            run(&dst, &["rev-parse", "main"]),
            run(&src, &["rev-parse", "main"])
        );

        commit("two");
        run(&src, &["tag", "v1"]);
        mirror_repo(&dst, &url, None).await.unwrap();
        assert_eq!(
            run(&dst, &["rev-parse", "main"]),
            run(&src, &["rev-parse", "main"])
        );
        assert_eq!(run(&dst, &["tag"]), "v1");

        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
