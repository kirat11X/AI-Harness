//! CLI utility for auditing and integrating skill, design, plugin, and repository URLs
//! into the real AI Harness Vault and SQLite pipeline database.
//!
//! Usage:
//!   cargo run --example ingest_urls -- --scan-only <url1> [<url2> ...]
//!   cargo run --example ingest_urls -- --integrate [--force-approve] [--global] [--project <path>] <url1> [<url2> ...]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{bail, Context, Result};

use ai_harness_lib::config::SettingsStore;
use ai_harness_lib::core::github_ingest::{
    CacheStatus, ClassificationReport, IngestTarget, IntegrationOutcome,
};
use ai_harness_lib::core::profile::ProfileManager;
use ai_harness_lib::core::router::LocalRouter;
use ai_harness_lib::core::runner::NoopBrowserHost;
use ai_harness_lib::core::skill_scanner::{
    ScanFinding, ScanSeverity, ScanVerdict, SecurityScanReport,
};
use ai_harness_lib::core::vault::SkillVault;
use ai_harness_lib::core::NoopEventSink;
use ai_harness_lib::orchestrator::{Orchestrator, StagedIngestReport, StagedIntegrationChoice};

#[derive(Debug, Clone, PartialEq, Eq)]
enum CliCommand {
    Help,
    ScanOnly {
        urls: Vec<String>,
    },
    Integrate {
        urls: Vec<String>,
        force_approve: bool,
        integrate_global: bool,
        project_repo_dir: Option<PathBuf>,
    },
}

fn usage_text() -> &'static str {
    "Usage:
  ingest_urls --scan-only <url1> [<url2> ...]
  ingest_urls --integrate [--force-approve] [--global] [--project <path>] <url1> [<url2> ...]
  ingest_urls --help

Modes:
  --scan-only            Stage, classify, and security-scan each URL, then discard staging dirs.
  --integrate            Stage, classify, scan, and integrate discovered artifacts into the Vault.

Integrate options:
  --force-approve        Override a Blocked verdict from critical static scan findings.
  --global               Create global tool symlinks / ~/.gemini/config/skills.json entries.
  --project <path>       Link integrated artifacts into <path> and include instruction files."
}

fn parse_args<I>(args: I) -> Result<CliCommand>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let _program = iter.next();

    let mut scan_only = false;
    let mut integrate = false;
    let mut force_approve = false;
    let mut integrate_global = false;
    let mut project_repo_dir: Option<PathBuf> = None;
    let mut urls: Vec<String> = Vec::new();
    let mut stop_flags = false;

    while let Some(arg) = iter.next() {
        if !stop_flags {
            match arg.as_str() {
                "-h" | "--help" => return Ok(CliCommand::Help),
                "--" => {
                    stop_flags = true;
                    continue;
                }
                "--scan-only" => {
                    scan_only = true;
                    continue;
                }
                "--integrate" => {
                    integrate = true;
                    continue;
                }
                "--force-approve" => {
                    force_approve = true;
                    continue;
                }
                "--global" => {
                    integrate_global = true;
                    continue;
                }
                "--project" => {
                    let path_val = iter
                        .next()
                        .context("Missing <path> value after '--project'")?;
                    if path_val.trim().is_empty() {
                        bail!("'--project' path cannot be empty");
                    }
                    if project_repo_dir.is_some() {
                        bail!("Duplicate '--project' flag");
                    }
                    project_repo_dir = Some(PathBuf::from(path_val));
                    continue;
                }
                _ if arg.starts_with("--project=") => {
                    let path_val = arg.trim_start_matches("--project=");
                    if path_val.trim().is_empty() {
                        bail!("'--project=' path cannot be empty");
                    }
                    if project_repo_dir.is_some() {
                        bail!("Duplicate '--project' flag");
                    }
                    project_repo_dir = Some(PathBuf::from(path_val));
                    continue;
                }
                _ if arg.starts_with('-') => {
                    bail!("Unknown option '{arg}'");
                }
                _ => {}
            }
        }
        urls.push(arg);
    }

    if scan_only && integrate {
        bail!("'--scan-only' and '--integrate' are mutually exclusive");
    }
    if !scan_only && !integrate {
        bail!("Must specify either '--scan-only' or '--integrate'");
    }
    if urls.is_empty() {
        bail!("At least one <url> argument is required");
    }

    if scan_only {
        if force_approve || integrate_global || project_repo_dir.is_some() {
            bail!(
                "'--force-approve', '--global', and '--project' can only be used with '--integrate'"
            );
        }
        return Ok(CliCommand::ScanOnly { urls });
    }

    Ok(CliCommand::Integrate {
        urls,
        force_approve,
        integrate_global,
        project_repo_dir,
    })
}

fn format_target_kind(target: &IngestTarget) -> &'static str {
    match target {
        IngestTarget::GitHubRepo { .. } => "github_repo",
        IngestTarget::GitHubTreeSubpath { .. } => "github_tree_subpath",
        IngestTarget::GitHubBlobFile { .. } => "github_blob_file",
        IngestTarget::GitHubReleaseArchive { .. } => "github_release_archive",
        IngestTarget::GitHubGist { .. } => "github_gist",
        IngestTarget::GitHubRawFile { .. } => "github_raw_file",
        IngestTarget::WebMarkdownDoc { .. } => "web_markdown_doc",
    }
}

fn format_cache_status(status: CacheStatus) -> &'static str {
    match status {
        CacheStatus::Fresh => "fresh",
        CacheStatus::Cached304 => "cached_304",
        CacheStatus::GitCloned => "git_cloned",
    }
}

fn format_severity(severity: ScanSeverity) -> &'static str {
    match severity {
        ScanSeverity::Critical => "CRITICAL",
        ScanSeverity::High => "HIGH",
        ScanSeverity::Medium => "MEDIUM",
        ScanSeverity::Low => "LOW",
        ScanSeverity::Info => "INFO",
    }
}

fn sanitize_inline(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

fn print_classification_summary(classification: &ClassificationReport) {
    println!(
        "  classification.primary_kind: {:?}",
        classification.primary_kind
    );

    let skill_slugs: Vec<&str> = classification
        .discovered_skills
        .iter()
        .map(|s| s.slug.as_str())
        .collect();
    println!(
        "  discovered_skills ({}): [{}]",
        skill_slugs.len(),
        skill_slugs.join(", ")
    );

    let design_slugs: Vec<&str> = classification
        .discovered_designs
        .iter()
        .map(|d| d.slug.as_str())
        .collect();
    println!(
        "  discovered_designs ({}): [{}]",
        design_slugs.len(),
        design_slugs.join(", ")
    );

    let plugin_labels: Vec<String> = classification
        .discovered_plugins
        .iter()
        .map(|p| match &p.name {
            Some(name) => format!("{name} ({})", p.manifest_path),
            None => p.manifest_path.clone(),
        })
        .collect();
    println!(
        "  discovered_plugins ({}): [{}]",
        plugin_labels.len(),
        plugin_labels.join(", ")
    );

    let instruction_labels: Vec<String> = classification
        .instruction_files
        .iter()
        .map(|i| format!("{} ({})", i.rel_path, i.kind))
        .collect();
    println!(
        "  instruction_files ({}): [{}]",
        instruction_labels.len(),
        instruction_labels.join(", ")
    );

    match &classification.codebase_info {
        Some(info) => println!(
            "  codebase_info: language={}, workspace={}, manifests=[{}]",
            info.primary_language,
            info.suggested_workspace_name,
            info.manifest_files.join(", ")
        ),
        None => println!("  codebase_info: none"),
    }
}

fn print_finding(finding: &ScanFinding) {
    let line_str = finding
        .line
        .map_or_else(|| "-".to_string(), |n| n.to_string());
    let snippet_str = finding
        .snippet
        .as_deref()
        .map_or_else(|| "<none>".to_string(), sanitize_inline);
    let decoded_str = finding
        .decoded_hidden_text
        .as_deref()
        .map_or_else(|| "<none>".to_string(), sanitize_inline);

    println!(
        "    [{}] {} | {}:{} | {} | snippet={} | decoded_hidden_text={}",
        format_severity(finding.severity),
        finding.id,
        finding.file_path,
        line_str,
        sanitize_inline(&finding.description),
        snippet_str,
        decoded_str
    );
}

fn print_scan_report(scan_report: &SecurityScanReport) {
    println!(
        "  scan_report.verdict: {:?} (critical={}, high={}, medium={}, low={}, info={}, has_bundled_mcp={})",
        scan_report.verdict,
        scan_report.critical_count,
        scan_report.high_count,
        scan_report.medium_count,
        scan_report.low_count,
        scan_report.info_count,
        scan_report.has_bundled_mcp
    );
    if scan_report.findings.is_empty() {
        println!("  findings (0): none");
    } else {
        println!("  findings ({}):", scan_report.findings.len());
        for finding in &scan_report.findings {
            print_finding(finding);
        }
    }
}

fn print_staged_report(url: &str, report: &StagedIngestReport) {
    println!("URL: {url}");
    println!("  staged_run_id: {}", report.staged_run_id);
    println!(
        "  pipeline_run_id: {}",
        report.pipeline_run_id.as_deref().unwrap_or("-")
    );
    println!("  target: {}", format_target_kind(&report.staged.target));
    println!(
        "  cache_status: {}",
        format_cache_status(report.staged.cache_status)
    );
    println!("  files_staged: {}", report.staged.files_staged);
    println!("  total_bytes: {}", report.staged.total_bytes);
    print_classification_summary(&report.classification);
    print_scan_report(&report.scan_report);
}

fn print_integration_outcome(pipeline_run_id: Option<&str>, outcome: &IntegrationOutcome) {
    println!(
        "  integrated (pipeline_run_id={}): integrated_skills={}, integrated_designs={}, integrated_instructions={}, global_links={}, project_links={}, gemini_skills_config_updated={}, git_exclude_updated={}",
        pipeline_run_id.unwrap_or("-"),
        outcome.integrated_skills.len(),
        outcome.integrated_designs.len(),
        outcome.integrated_instructions.len(),
        outcome.global_links.len(),
        outcome.project_links.len(),
        outcome.gemini_skills_config_updated,
        outcome.git_exclude_updated
    );
}

fn build_orchestrator() -> Result<Orchestrator> {
    let settings_store = SettingsStore::default_location()?;
    let settings = settings_store.load()?;
    let profiles = ProfileManager::default_location()?;
    let router = Arc::new(LocalRouter::new(
        settings.models.ollama_url.clone(),
        settings.models.router_model.clone(),
    ));
    let vault = Arc::new(SkillVault::default_location()?);
    let browser_host = Arc::new(NoopBrowserHost);
    let event_sink = Arc::new(NoopEventSink);

    Orchestrator::new(
        settings_store,
        profiles,
        router,
        vault,
        browser_host,
        event_sink,
    )
}

async fn run_scan_only(orch: &Orchestrator, urls: &[String]) -> Result<()> {
    for url in urls {
        let report = orch
            .stage_and_scan_url(url)
            .await
            .with_context(|| format!("Failed to stage and scan '{url}'"))?;
        print_staged_report(url, &report);
        orch.discard_staged_run(&report.staged_run_id)
            .with_context(|| {
                format!(
                    "Failed to discard staged run '{}' for '{url}'",
                    report.staged_run_id
                )
            })?;
    }
    Ok(())
}

async fn run_integrate(
    orch: &Orchestrator,
    urls: &[String],
    force_approve: bool,
    integrate_global: bool,
    project_repo_dir: Option<&PathBuf>,
) -> Result<bool> {
    let mut had_blocked = false;

    for url in urls {
        let report = orch
            .stage_and_scan_url(url)
            .await
            .with_context(|| format!("Failed to stage and scan '{url}'"))?;
        print_staged_report(url, &report);

        if report.scan_report.verdict == ScanVerdict::Blocked && !force_approve {
            eprintln!(
                "ERROR: Skipping integration of '{url}' (staged_run_id={}): verdict is Blocked ({} critical finding(s)). Review the findings above and re-run with '--force-approve' to override.",
                report.staged_run_id, report.scan_report.critical_count
            );
            orch.discard_staged_run(&report.staged_run_id)
                .with_context(|| {
                    format!(
                        "Failed to discard blocked staged run '{}' for '{url}'",
                        report.staged_run_id
                    )
                })?;
            had_blocked = true;
            continue;
        }

        let selected_skill_slugs: Vec<String> = report
            .classification
            .discovered_skills
            .iter()
            .map(|s| s.slug.clone())
            .collect();
        let selected_design_slugs: Vec<String> = report
            .classification
            .discovered_designs
            .iter()
            .map(|d| d.slug.clone())
            .collect();
        let selected_instruction_paths: Vec<String> = if project_repo_dir.is_some() {
            report
                .classification
                .instruction_files
                .iter()
                .map(|i| i.rel_path.clone())
                .collect()
        } else {
            Vec::new()
        };

        let choice = StagedIntegrationChoice {
            selected_skill_slugs,
            selected_design_slugs,
            selected_instruction_paths,
            project_repo_dir: project_repo_dir.cloned(),
            integrate_global,
            inject_harness_context: project_repo_dir.is_some(),
            force_approve,
        };

        match orch.integrate_staged_run(&report.staged_run_id, choice) {
            Ok(outcome) => {
                print_integration_outcome(report.pipeline_run_id.as_deref(), &outcome);
            }
            Err(err) => {
                let _ = orch.discard_staged_run(&report.staged_run_id);
                return Err(err).with_context(|| format!("Failed to integrate '{url}'"));
            }
        }
    }

    Ok(had_blocked)
}

#[tokio::main]
async fn main() -> ExitCode {
    let cmd = match parse_args(env::args()) {
        Ok(CliCommand::Help) => {
            println!("{}", usage_text());
            return ExitCode::SUCCESS;
        }
        Ok(cmd) => cmd,
        Err(err) => {
            eprintln!("Error: {err:#}\n\n{}", usage_text());
            return ExitCode::FAILURE;
        }
    };

    let orch = match build_orchestrator() {
        Ok(orch) => orch,
        Err(err) => {
            eprintln!("Error initializing AI Harness Orchestrator: {err:#}");
            return ExitCode::FAILURE;
        }
    };

    match cmd {
        CliCommand::Help => ExitCode::SUCCESS,
        CliCommand::ScanOnly { urls } => match run_scan_only(&orch, &urls).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Error: {err:#}");
                ExitCode::FAILURE
            }
        },
        CliCommand::Integrate {
            urls,
            force_approve,
            integrate_global,
            project_repo_dir,
        } => match run_integrate(
            &orch,
            &urls,
            force_approve,
            integrate_global,
            project_repo_dir.as_ref(),
        )
        .await
        {
            Ok(true) => ExitCode::FAILURE,
            Ok(false) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Error: {err:#}");
                ExitCode::FAILURE
            }
        },
    }
}
