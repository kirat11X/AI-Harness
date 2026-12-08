use std::collections::HashSet;
use std::fs;
use std::process::Command;
use std::sync::Arc;

use tempfile::TempDir;

use ai_harness_lib::config::SettingsStore;
use ai_harness_lib::core::github_ingest::{IngestTarget, PrimaryArtifactKind};
use ai_harness_lib::core::pipeline::StageId;
use ai_harness_lib::core::profile::ProfileManager;
use ai_harness_lib::core::router::LocalRouter;
use ai_harness_lib::core::runner::NoopBrowserHost;
use ai_harness_lib::core::secrets::{MemorySecretStore, SecretStore};
use ai_harness_lib::core::skill_scanner::ScanVerdict;
use ai_harness_lib::core::vault::SkillVault;
use ai_harness_lib::core::NoopEventSink;
use ai_harness_lib::orchestrator::{Orchestrator, StagedIntegrationChoice};

#[tokio::test]
async fn live_4_urls_end_to_end_stage_scan_integrate_and_pipeline() {
    if std::env::var("AI_HARNESS_LIVE_URL_TESTS").as_deref() != Ok("1") {
        eprintln!(
            "Skipping live URL acceptance test (set AI_HARNESS_LIVE_URL_TESTS=1 to run)"
        );
        return;
    }

    let tmp = TempDir::new().unwrap();
    let temp_home = tmp.path().join("home");
    let temp_vault = tmp.path().join("vault");
    let temp_profiles = tmp.path().join("profiles");
    let temp_repo = tmp.path().join("repo");
    fs::create_dir_all(&temp_home).unwrap();
    fs::create_dir_all(&temp_vault).unwrap();
    fs::create_dir_all(&temp_profiles).unwrap();
    fs::create_dir_all(&temp_repo).unwrap();

    // Initialize temp_repo with `git init` + initial commit
    let git_init = Command::new("git")
        .args(["init"])
        .current_dir(&temp_repo)
        .output()
        .unwrap();
    assert!(git_init.status.success(), "git init failed");

    let settings_store = SettingsStore::new(tmp.path().to_path_buf()).unwrap();
    let profiles = ProfileManager::new(temp_profiles).unwrap();
    let router = Arc::new(LocalRouter::new("http://127.0.0.1:11434", "qwen2.5:3b"));
    let vault = Arc::new(SkillVault::new(temp_vault.clone()).unwrap());
    let secret_store: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());

    let orch = Orchestrator::new_with_secrets(
        settings_store,
        profiles,
        router,
        vault,
        Arc::new(NoopBrowserHost),
        Arc::new(NoopEventSink),
        secret_store,
    )
    .unwrap();

    assert!(tmp.path().join("ai_harness.db").is_file());

    let mut summary_lines: Vec<String> = Vec::new();
    let mut created_symlinks: Vec<String> = Vec::new();

    // =========================================================================
    // URL 1: https://github.com/mattpocock/skills/tree/main/skills/engineering
    // =========================================================================
    let url1 = "https://github.com/mattpocock/skills/tree/main/skills/engineering";
    let report1 = orch.stage_and_scan_url(url1).await.unwrap();
    assert!(
        matches!(report1.staged.target, IngestTarget::GitHubTreeSubpath { .. }),
        "expected GitHubTreeSubpath, got {:?}",
        report1.staged.target
    );
    assert_eq!(
        report1.classification.primary_kind,
        PrimaryArtifactKind::MultiSkillCollection
    );
    assert!(
        report1.classification.discovered_skills.len() >= 10,
        "expected >= 10 discovered skills, got {}",
        report1.classification.discovered_skills.len()
    );
    assert!(
        report1
            .classification
            .discovered_skills
            .iter()
            .any(|s| s.slug == "tdd" || s.slug == "code-review"),
        "expected 'tdd' or 'code-review' in discovered skills: {:?}",
        report1
            .classification
            .discovered_skills
            .iter()
            .map(|s| s.slug.as_str())
            .collect::<Vec<_>>()
    );
    assert_ne!(report1.scan_report.verdict, ScanVerdict::Blocked);

    let selected_skills_1: Vec<String> = report1
        .classification
        .discovered_skills
        .iter()
        .take(2)
        .map(|s| s.slug.clone())
        .collect();
    assert_eq!(selected_skills_1.len(), 2);

    let outcome1 = orch
        .integrate_staged_run_with_home(
            &report1.staged_run_id,
            StagedIntegrationChoice {
                selected_skill_slugs: selected_skills_1.clone(),
                selected_design_slugs: Vec::new(),
                selected_instruction_paths: Vec::new(),
                project_repo_dir: Some(temp_repo.clone()),
                integrate_global: true,
                inject_harness_context: true,
                force_approve: false,
            },
            temp_home.clone(),
        )
        .unwrap();
    assert_eq!(outcome1.integrated_skills.len(), 2);

    for slug in &selected_skills_1 {
        let agents_skill = temp_repo.join(".agents/skills").join(slug).join("SKILL.md");
        let claude_dir = temp_repo.join(".claude/skills").join(slug);
        let claude_skill = claude_dir.join("SKILL.md");
        let harness_ctx = temp_repo
            .join(".harness-context")
            .join(format!("{slug}-SKILL.md"));
        assert!(
            agents_skill.is_file(),
            "missing {}",
            agents_skill.display()
        );
        assert!(
            claude_skill.is_file(),
            "missing {}",
            claude_skill.display()
        );
        assert!(
            harness_ctx.is_file(),
            "missing {}",
            harness_ctx.display()
        );

        #[cfg(unix)]
        {
            let meta = fs::symlink_metadata(&claude_dir).unwrap();
            assert!(
                meta.file_type().is_symlink(),
                "expected symlink at {}",
                claude_dir.display()
            );
            let target = fs::read_link(&claude_dir).unwrap();
            created_symlinks.push(format!("{} -> {}", claude_dir.display(), target.display()));
        }
    }

    let git_exclude = fs::read_to_string(temp_repo.join(".git/info/exclude")).unwrap();
    assert!(
        git_exclude.contains(".harness-context/"),
        ".git/info/exclude missing .harness-context/: {git_exclude}"
    );

    let gemini_skills_raw =
        fs::read_to_string(temp_home.join(".gemini/config/skills.json")).unwrap();
    assert!(
        !gemini_skills_raw.contains('~'),
        "skills.json must contain only absolute paths, zero '~': {gemini_skills_raw}"
    );
    for slug in &selected_skills_1 {
        assert!(
            gemini_skills_raw.contains(slug),
            "skills.json missing {slug}: {gemini_skills_raw}"
        );
    }

    let run1_id = report1.pipeline_run_id.as_ref().unwrap();
    let detail1 = orch.get_pipeline_run_detail(run1_id).unwrap();
    assert_eq!(detail1.stages.len(), 7);
    summary_lines.push(format!(
        "[URL 1] {url1}\n  skills={}, verdict={:?}, integrated={:?}, stages={}",
        report1.classification.discovered_skills.len(),
        report1.scan_report.verdict,
        selected_skills_1,
        detail1.stages.len()
    ));

    // =========================================================================
    // URL 2: https://getdesign.md/design-md-pro
    // =========================================================================
    let url2 = "https://getdesign.md/design-md-pro";
    let report2 = orch.stage_and_scan_url(url2).await.unwrap();
    assert!(
        matches!(report2.staged.target, IngestTarget::WebMarkdownDoc { .. }),
        "expected WebMarkdownDoc, got {:?}",
        report2.staged.target
    );
    assert_eq!(
        report2.classification.primary_kind,
        PrimaryArtifactKind::DesignDoc
    );
    assert!(
        report2
            .classification
            .discovered_designs
            .iter()
            .any(|d| d.slug == "design-md-pro"),
        "expected design-md-pro in discovered_designs: {:?}",
        report2.classification.discovered_designs
    );
    assert_ne!(report2.scan_report.verdict, ScanVerdict::Blocked);

    let outcome2 = orch
        .integrate_staged_run_with_home(
            &report2.staged_run_id,
            StagedIntegrationChoice {
                selected_skill_slugs: Vec::new(),
                selected_design_slugs: vec!["design-md-pro".to_string()],
                selected_instruction_paths: Vec::new(),
                project_repo_dir: Some(temp_repo.clone()),
                integrate_global: false,
                inject_harness_context: true,
                force_approve: false,
            },
            temp_home.clone(),
        )
        .unwrap();
    assert_eq!(outcome2.integrated_designs.len(), 1);
    assert!(temp_vault
        .join("designs/design-md-pro/DESIGN.md")
        .is_file());
    assert!(temp_repo
        .join(".harness-context/design-md-pro-DESIGN.md")
        .is_file());

    let run2_id = report2.pipeline_run_id.as_ref().unwrap();
    let detail2 = orch.get_pipeline_run_detail(run2_id).unwrap();
    assert_eq!(detail2.stages.len(), 7);
    summary_lines.push(format!(
        "[URL 2] {url2}\n  designs={}, verdict={:?}, stages={}",
        report2.classification.discovered_designs.len(),
        report2.scan_report.verdict,
        detail2.stages.len()
    ));

    // =========================================================================
    // URL 3: https://github.com/VoltAgent/awesome-design-md
    // =========================================================================
    let url3 = "https://github.com/VoltAgent/awesome-design-md";
    let report3 = orch.stage_and_scan_url(url3).await.unwrap();
    assert!(
        matches!(report3.staged.target, IngestTarget::GitHubRepo { .. }),
        "expected GitHubRepo, got {:?}",
        report3.staged.target
    );
    assert_eq!(
        report3.classification.primary_kind,
        PrimaryArtifactKind::DesignCollection
    );
    assert!(
        report3.classification.discovered_designs.len() >= 50,
        "expected >= 50 designs, got {}",
        report3.classification.discovered_designs.len()
    );

    let design_slugs: Vec<String> = report3
        .classification
        .discovered_designs
        .iter()
        .map(|d| d.slug.clone())
        .collect();
    let unique_design_slugs: HashSet<&String> = design_slugs.iter().collect();
    assert_eq!(
        unique_design_slugs.len(),
        design_slugs.len(),
        "duplicate design slugs detected!"
    );
    assert!(
        unique_design_slugs.contains(&"anthropic".to_string())
            || unique_design_slugs.contains(&"airbnb".to_string()),
        "expected well-known brand design slug (anthropic/airbnb)"
    );

    let picked_designs: Vec<String> = report3
        .classification
        .discovered_designs
        .iter()
        .take(2)
        .map(|d| d.slug.clone())
        .collect();
    let force3 = report3.scan_report.verdict == ScanVerdict::Blocked;
    let outcome3 = orch
        .integrate_staged_run_with_home(
            &report3.staged_run_id,
            StagedIntegrationChoice {
                selected_skill_slugs: Vec::new(),
                selected_design_slugs: picked_designs.clone(),
                selected_instruction_paths: Vec::new(),
                project_repo_dir: Some(temp_repo.clone()),
                integrate_global: false,
                inject_harness_context: true,
                force_approve: force3,
            },
            temp_home.clone(),
        )
        .unwrap();
    assert_eq!(outcome3.integrated_designs.len(), 2);
    for slug in &picked_designs {
        assert!(temp_vault
            .join("designs")
            .join(slug)
            .join("DESIGN.md")
            .is_file());
        assert!(temp_repo
            .join(".harness-context")
            .join(format!("{slug}-DESIGN.md"))
            .is_file());
    }

    let run3_id = report3.pipeline_run_id.as_ref().unwrap();
    let detail3 = orch.get_pipeline_run_detail(run3_id).unwrap();
    assert_eq!(detail3.stages.len(), 7);
    summary_lines.push(format!(
        "[URL 3] {url3}\n  designs={}, verdict={:?}, integrated={:?}, stages={}",
        report3.classification.discovered_designs.len(),
        report3.scan_report.verdict,
        picked_designs,
        detail3.stages.len()
    ));

    // =========================================================================
    // URL 4: https://github.com/udaysharmadev/Gravitas
    // =========================================================================
    let url4 = "https://github.com/udaysharmadev/Gravitas";
    let report4 = orch.stage_and_scan_url(url4).await.unwrap();
    assert!(
        matches!(report4.staged.target, IngestTarget::GitHubRepo { .. }),
        "expected GitHubRepo, got {:?}",
        report4.staged.target
    );
    assert!(
        !report4.classification.discovered_skills.is_empty(),
        "expected >= 1 skill in Gravitas"
    );
    assert!(
        !report4.classification.discovered_plugins.is_empty(),
        "expected >= 1 plugin in Gravitas"
    );
    assert!(
        report4
            .classification
            .instruction_files
            .iter()
            .any(|i| i.rel_path.ends_with("AGENTS.md") || i.rel_path.ends_with("CLAUDE.md")),
        "expected AGENTS.md or CLAUDE.md in Gravitas instruction_files: {:?}",
        report4.classification.instruction_files
    );
    let codebase = report4
        .classification
        .codebase_info
        .as_ref()
        .expect("expected codebase_info.is_some() for Gravitas");
    assert!(
        codebase
            .manifest_files
            .iter()
            .any(|m| m.ends_with("pyproject.toml"))
            || codebase.primary_language.to_ascii_lowercase().contains("python"),
        "expected Python/pyproject.toml codebase info, got {:?}",
        codebase
    );

    let workspaces_parent = tmp.path().join("workspaces");
    let opened_ws = orch
        .open_ingested_workspace(&report4.staged_run_id, Some(workspaces_parent))
        .unwrap();
    assert!(
        opened_ws.join("pyproject.toml").is_file(),
        "expected pyproject.toml in opened workspace {}",
        opened_ws.display()
    );

    let gravitas_skills: Vec<String> = report4
        .classification
        .discovered_skills
        .iter()
        .take(1)
        .map(|s| s.slug.clone())
        .collect();
    let gravitas_insts: Vec<String> = report4
        .classification
        .instruction_files
        .iter()
        .take(1)
        .map(|i| i.rel_path.clone())
        .collect();
    let force4 = report4.scan_report.verdict == ScanVerdict::Blocked;
    let outcome4 = orch
        .integrate_staged_run_with_home(
            &report4.staged_run_id,
            StagedIntegrationChoice {
                selected_skill_slugs: gravitas_skills.clone(),
                selected_design_slugs: Vec::new(),
                selected_instruction_paths: gravitas_insts.clone(),
                project_repo_dir: Some(temp_repo.clone()),
                integrate_global: false,
                inject_harness_context: true,
                force_approve: force4,
            },
            temp_home.clone(),
        )
        .unwrap();
    assert_eq!(outcome4.integrated_skills.len(), gravitas_skills.len());

    let run4_id = report4.pipeline_run_id.as_ref().unwrap();
    let detail4 = orch.get_pipeline_run_detail(run4_id).unwrap();
    assert_eq!(detail4.stages.len(), 7);
    for stage_id in StageId::ALL {
        assert!(detail4.stages.iter().any(|s| s.stage_id == stage_id));
    }

    summary_lines.push(format!(
        "[URL 4] {url4}\n  skills={}, plugins={}, instructions={}, language={}, workspace={}, verdict={:?}, stages={}",
        report4.classification.discovered_skills.len(),
        report4.classification.discovered_plugins.len(),
        report4.classification.instruction_files.len(),
        codebase.primary_language,
        opened_ws.display(),
        report4.scan_report.verdict,
        detail4.stages.len()
    ));

    println!("\n=== LIVE 4-URL ACCEPTANCE SUMMARY ===");
    for line in &summary_lines {
        println!("{line}");
    }
    println!("Created Unix symlinks:");
    for sym in &created_symlinks {
        println!("  {sym}");
    }
    println!("Pipeline stages (URL 4):");
    for st in &detail4.stages {
        println!(
            "  [{:?}] {:?} ({})",
            st.stage_id,
            st.status,
            st.summary_pill.as_deref().unwrap_or("-")
        );
    }
    println!("=====================================\n");
}
