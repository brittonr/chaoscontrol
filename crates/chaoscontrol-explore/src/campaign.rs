//! Multi-seed campaign runner for ChaosControl.
//!
//! Launches N independent explorations with different seeds in parallel,
//! then aggregates bugs, coverage, and assertion verdicts into a unified
//! report. Each seed runs in its own OS thread with its own KVM VMs —
//! no shared mutable state between seeds.

use crate::checkpoint::{BugSetIdentityError, SerializableBug};
use crate::corpus::BugReport;
use crate::explorer::{
    AssertionDetail, AssertionStats, ExplorationReport, ExplorationStop, Explorer, ExplorerConfig,
    FrontierPolicy, EXHAUSTIVE_SEARCH_NON_CLAIM,
};
use crate::report::format_campaign_report;
use crate::validated_config::{ConfigValidationError, GateMode, PositiveUsize, ValidatedSeedSet};
use log::info;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

const BYTES_PER_MIB: usize = 1024 * 1024;
const MIB_PER_GIB: f64 = 1024.0;
pub use crate::validated_config::MAX_CAMPAIGN_SEEDS;
const MAX_CAMPAIGN_PROGRESS_BYTES: u64 = 1024 * 1024;
const MAX_CAMPAIGN_PATH_BYTES: usize = 4096;
const MAX_CAMPAIGN_ERROR_BYTES: usize = 4096;

/// Configuration for a multi-seed campaign.
#[derive(Clone)]
pub struct CampaignConfig {
    /// Seeds to explore. Each gets its own Explorer instance.
    pub seeds: Vec<u64>,
    /// Base config — cloned per seed with seed/output_dir overridden.
    pub base_explorer_config: ExplorerConfig,
    /// Top-level output directory. Per-seed output goes to `{output_dir}/seed_{N}/`.
    pub output_dir: String,
}

impl CampaignConfig {
    /// Construct a [`CampaignConfig`] from a pre-validated [`ValidatedSeedSet`].
    #[must_use]
    pub fn from_validated_seeds(
        seeds: ValidatedSeedSet,
        base_explorer_config: ExplorerConfig,
        output_dir: impl Into<String>,
    ) -> Self {
        Self {
            seeds: seeds.into_vec(),
            base_explorer_config,
            output_dir: output_dir.into(),
        }
    }

    /// Validate and return this campaign's seeds as a [`ValidatedSeedSet`].
    pub fn validated_seeds(&self) -> Result<ValidatedSeedSet, ConfigValidationError> {
        ValidatedSeedSet::from_slice(&self.seeds)
    }
}

/// Per-seed summary in the campaign report.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedSummary {
    pub seed: u64,
    pub rounds: u64,
    pub total_branches: u64,
    pub total_edges: usize,
    pub bugs_found: usize,
    pub wall_clock_seconds: f64,
    /// Materialized phase summary for this seed (if a scenario was used).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario_summary: Option<chaoscontrol_fault::scenario::PhaseSummary>,
    /// Frontier policy of this seed's run. Omitted for the default Campaign
    /// policy, so progress files written before the field load as Campaign.
    #[serde(default, skip_serializing_if = "FrontierPolicy::is_campaign")]
    pub frontier_policy: FrontierPolicy,
    /// False when this seed's outputs are legacy-diagnostic rollback output.
    #[serde(
        default = "release_eligible_by_default",
        skip_serializing_if = "is_release_eligible"
    )]
    pub release_eligible: bool,
    /// First product stop of this seed's run, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<ExplorationStop>,
}

impl SeedSummary {
    /// Summarize one seed's exploration report.
    #[must_use]
    pub fn from_report(seed: u64, report: &ExplorationReport, wall_clock_seconds: f64) -> Self {
        Self {
            seed,
            rounds: report.rounds,
            total_branches: report.total_branches,
            total_edges: report.total_edges,
            bugs_found: report.bugs.len(),
            wall_clock_seconds,
            scenario_summary: report.scenario_summary.clone(),
            frontier_policy: report.frontier_policy,
            release_eligible: report.release_eligible,
            stop: report.stop,
        }
    }
}

/// A bug deduplicated across seeds.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignBug {
    /// The underlying bug report (from whichever seed found it first).
    pub bug: SerializableBug,
    /// Seeds that triggered this bug.
    pub found_by_seeds: Vec<u64>,
    /// First seed to find it.
    pub first_seed: u64,
    /// Dedup key: hash(assertion fingerprint, sorted fault type names).
    pub dedup_key: u64,
}

/// Aggregated report across all seeds in a campaign.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignReport {
    /// All seeds that were run.
    pub seeds_run: Vec<u64>,
    /// Seeds that found at least one bug.
    pub seeds_with_bugs: Vec<u64>,
    /// Sum of rounds across all seeds.
    pub total_rounds: u64,
    /// Sum of branches across all seeds.
    pub total_branches: u64,
    /// Deduplicated bugs across seeds.
    pub bugs: Vec<CampaignBug>,
    /// Per-seed summaries.
    pub per_seed: Vec<SeedSummary>,
    /// Merged assertion details with checked counts and kind-derived verdicts.
    pub assertion_details: Vec<AssertionDetail>,
    /// Merged assertion stats.
    pub assertion_stats: AssertionStats,
    /// Fatal identity conflicts found during report aggregation.
    #[serde(default)]
    pub assertion_identity_conflicts: Vec<String>,
    /// Catalog authority derived from all source reports and merged details.
    #[serde(default = "pending_catalog_status")]
    pub assertion_catalog_status: chaoscontrol_protocol::admission::CatalogValidationStatus,
    /// True only when every source and merged detail is accepted and strict.
    #[serde(default)]
    pub collision_safe_assertion_evidence: bool,
    /// Wall-clock time for the entire campaign.
    pub wall_clock_seconds: f64,
    /// Seeds that panicked or returned errors.
    #[serde(default)]
    pub failed_seeds: Vec<(u64, String)>,
    /// Helical scenario config used across all seeds (if any).
    #[serde(default)]
    pub scenario_config: Option<chaoscontrol_fault::scenario::ScenarioConfig>,
    /// Frontier policy of the campaign (the first seed's; `per_seed` records each).
    #[serde(default)]
    pub frontier_policy: FrontierPolicy,
    /// False when any seed's outputs are legacy-diagnostic rollback output.
    #[serde(
        default = "release_eligible_by_default",
        skip_serializing_if = "is_release_eligible"
    )]
    pub release_eligible: bool,
    /// Report non-claim: no stop means every behavior was explored.
    #[serde(default = "exhaustive_search_non_claim")]
    pub exhaustive_search_non_claim: String,
}

const fn release_eligible_by_default() -> bool {
    true
}

/// `skip_serializing_if` predicate (serde passes a reference).
const fn is_release_eligible(release_eligible: &bool) -> bool {
    *release_eligible
}

/// `skip_serializing_if` predicate for optional non-zero `usize` config fields.
const fn is_zero_usize(value: &usize) -> bool {
    *value == 0
}

fn pending_catalog_status() -> chaoscontrol_protocol::admission::CatalogValidationStatus {
    chaoscontrol_protocol::admission::CatalogValidationStatus::Pending
}

fn exhaustive_search_non_claim() -> String {
    EXHAUSTIVE_SEARCH_NON_CLAIM.to_string()
}

pub fn campaign_bugs_for_minimization(
    report: &CampaignReport,
) -> Result<Vec<BugReport>, BugSetIdentityError> {
    validate_campaign_bug_carriers(&report.bugs)?;
    let Some(first_bug) = report.bugs.first() else {
        return Ok(Vec::new());
    };
    let summary =
        crate::assertion_summary::AssertionSummaryV2::from_campaign(report).map_err(|_| {
            BugSetIdentityError {
                bug_id: first_bug.bug.bug_id,
                source: crate::bug::identity::BugIdentityError::ReportMismatch,
            }
        })?;
    for campaign_bug in &report.bugs {
        let identity = campaign_bug
            .bug
            .require_replay_identity()
            .map_err(|source| BugSetIdentityError {
                bug_id: campaign_bug.bug.bug_id,
                source,
            })?;
        let exact_matches = summary
            .assertions()
            .iter()
            .filter(|detail| crate::bug::identity::detail_matches_identity(detail, identity))
            .count();
        if exact_matches != 1 {
            return Err(BugSetIdentityError {
                bug_id: campaign_bug.bug.bug_id,
                source: crate::bug::identity::BugIdentityError::ReportMismatch,
            });
        }
    }
    report
        .bugs
        .iter()
        .map(|campaign_bug| {
            let mut bug =
                BugReport::try_from(&campaign_bug.bug).map_err(|source| BugSetIdentityError {
                    bug_id: campaign_bug.bug.bug_id,
                    source,
                })?;
            bug.dedup_key = campaign_bug.dedup_key;
            Ok(bug)
        })
        .collect()
}

fn validate_campaign_bug_carriers(bugs: &[CampaignBug]) -> Result<(), BugSetIdentityError> {
    for campaign_bug in bugs {
        BugReport::try_from(&campaign_bug.bug).map_err(|source| BugSetIdentityError {
            bug_id: campaign_bug.bug.bug_id,
            source,
        })?;
    }
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════
//  Campaign checkpoint / resume
// ═══════════════════════════════════════════════════════════════════════

/// Serializable subset of ExplorerConfig for campaign checkpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SerializableCampaignConfig {
    pub kernel_path: String,
    pub initrd_path: Option<String>,
    pub num_vms: usize,
    pub vm_config: chaoscontrol_vmm::vm::VmConfig,
    pub scheduling_strategy: chaoscontrol_vmm::scheduler::SchedulingStrategy,
    pub mutation: crate::mutator::MutationConfig,
    pub branch_factor: usize,
    pub ticks_per_branch: u64,
    pub max_rounds: u64,
    pub quantum: u64,
    pub exploration_mode: String,
    pub seed: u64,
    pub disk_image_path: Option<String>,
    pub bootstrap_budget: u64,
    pub stale_round_limit: u64,
    pub num_vcpus: usize,
    /// Helical scenario config (if the campaign used one).
    #[serde(default)]
    pub scenario: Option<chaoscontrol_fault::scenario::ScenarioConfig>,
    /// Explicit frontier policy retained for campaign resume.
    pub frontier_policy: FrontierPolicy,
    /// Whether every seed injects seed-derived random faults, retained explicitly.
    pub random_faults: bool,
    /// Minimum exercised assertions required per guest/category group.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub min_assertion_exercise: usize,
}

impl SerializableCampaignConfig {
    pub fn from_explorer_config(cfg: &ExplorerConfig) -> Self {
        Self {
            kernel_path: cfg.kernel_path.clone(),
            initrd_path: cfg.initrd_path.clone(),
            num_vms: cfg.num_vms,
            vm_config: {
                let mut vm_config = cfg.vm_config.clone();
                vm_config.scheduling_strategy = cfg.scheduling_strategy;
                vm_config
            },
            scheduling_strategy: cfg.scheduling_strategy,
            mutation: cfg.mutation.clone(),
            branch_factor: cfg.branch_factor,
            ticks_per_branch: cfg.ticks_per_branch,
            max_rounds: cfg.max_rounds,
            quantum: cfg.quantum,
            exploration_mode: match cfg.exploration_mode {
                crate::explorer::ExplorationMode::FaultSchedule => "fault-schedule".to_string(),
                crate::explorer::ExplorationMode::InputTree => "input-tree".to_string(),
                crate::explorer::ExplorationMode::Hybrid => "hybrid".to_string(),
            },
            seed: cfg.seed,
            disk_image_path: cfg.disk_image_path.clone(),
            bootstrap_budget: cfg.bootstrap_budget,
            stale_round_limit: cfg.stale_round_limit,
            num_vcpus: cfg.vm_config.num_vcpus,
            scenario: cfg.scenario.clone(),
            frontier_policy: cfg.frontier_policy,
            random_faults: cfg.random_faults,
            min_assertion_exercise: 0,
        }
    }
}

/// Incremental campaign checkpoint — updated after each seed completes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignProgress {
    /// All seeds in the campaign.
    pub seeds: Vec<u64>,
    /// Serializable base config.
    pub config: SerializableCampaignConfig,
    /// Output directory.
    pub output_dir: String,
    /// Completed seeds and their summaries.
    pub completed: BTreeMap<u64, SeedSummary>,
    /// Seeds that failed (panicked or returned error) with error messages.
    #[serde(default)]
    pub failed: BTreeMap<u64, String>,
}

fn validate_campaign_progress(progress: &CampaignProgress, output_dir: &str) -> Result<(), String> {
    let validated_seeds =
        ValidatedSeedSet::from_slice(&progress.seeds).map_err(|error| error.to_string())?;
    if progress.output_dir != output_dir
        || progress.output_dir.is_empty()
        || progress
            .output_dir
            .len()
            .saturating_add("/campaign_progress.json".len())
            > MAX_CAMPAIGN_PATH_BYTES
    {
        return Err("campaign progress output or seed bounds are invalid".to_string());
    }
    let config = &progress.config;
    if config.kernel_path.is_empty()
        || config.kernel_path.len() > MAX_CAMPAIGN_PATH_BYTES
        || config.num_vms == 0
        || config.branch_factor == 0
        || config.ticks_per_branch == 0
        || config.max_rounds == 0
        || config.quantum == 0
        || config.num_vcpus == 0
        || config.num_vcpus != config.vm_config.num_vcpus
        || config.scheduling_strategy != config.vm_config.scheduling_strategy
        || !config
            .mutation
            .base_progress_budget
            .same_unit(config.vm_config.smp_progress_budget)
        || GateMode::parse(&config.exploration_mode).is_err()
    {
        return Err("campaign progress configuration is invalid".to_string());
    }
    for optional_path in [&config.initrd_path, &config.disk_image_path] {
        if optional_path
            .as_ref()
            .is_some_and(|path| path.is_empty() || path.len() > MAX_CAMPAIGN_PATH_BYTES)
        {
            return Err("campaign progress path is invalid".to_string());
        }
    }
    if config.scenario.as_ref().is_some_and(|scenario| {
        scenario.num_vms != config.num_vms || scenario.phase_ticks == 0 || scenario.turns == 0
    }) {
        return Err("campaign progress scenario is invalid".to_string());
    }
    let seeds = validated_seeds.iter().copied().collect::<BTreeSet<_>>();
    for (seed, summary) in &progress.completed {
        if !seeds.contains(seed) || summary.seed != *seed || progress.failed.contains_key(seed) {
            return Err("campaign progress completed seed is invalid".to_string());
        }
    }
    for (seed, error) in &progress.failed {
        if !seeds.contains(seed) || error.is_empty() || error.len() > MAX_CAMPAIGN_ERROR_BYTES {
            return Err("campaign progress failed seed is invalid".to_string());
        }
    }
    Ok(())
}

/// Save campaign progress to `{output_dir}/campaign_progress.json`.
pub fn save_campaign_progress(
    progress: &CampaignProgress,
    output_dir: &str,
) -> Result<(), std::io::Error> {
    validate_campaign_progress(progress, output_dir).map_err(std::io::Error::other)?;
    let bytes = serde_json::to_vec_pretty(progress).map_err(std::io::Error::other)?;
    if bytes.len() as u64 > MAX_CAMPAIGN_PROGRESS_BYTES {
        return Err(std::io::Error::other(
            "campaign progress exceeds the byte limit",
        ));
    }
    let output_dir = Path::new(output_dir);
    let path = output_dir.join("campaign_progress.json");
    let mut temporary = tempfile::NamedTempFile::new_in(output_dir)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(&path).map_err(|error| error.error)?;
    std::fs::File::open(output_dir)?.sync_all()?;
    info!("Saved campaign progress: {}", path.display());
    Ok(())
}

fn write_campaign_report(path: &str, bytes: &[u8]) -> std::io::Result<()> {
    let path = Path::new(path);
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let directory = std::fs::File::open(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    directory.sync_all()
}

/// Load campaign progress from `{dir}/campaign_progress.json`.
pub fn load_campaign_progress(dir: &str) -> Result<CampaignProgress, std::io::Error> {
    if dir.is_empty()
        || dir.len().saturating_add("/campaign_progress.json".len()) > MAX_CAMPAIGN_PATH_BYTES
    {
        return Err(std::io::Error::other(
            "campaign progress path exceeds the path bound",
        ));
    }
    let path = Path::new(dir).join("campaign_progress.json");
    let json = crate::bounded_json::read_bounded_json(&path, MAX_CAMPAIGN_PROGRESS_BYTES)?;
    let progress: CampaignProgress = serde_json::from_str(&json).map_err(std::io::Error::other)?;
    validate_campaign_progress(&progress, dir).map_err(std::io::Error::other)?;
    Ok(progress)
}

// ═══════════════════════════════════════════════════════════════════════
//  Campaign runner
// ═══════════════════════════════════════════════════════════════════════

/// Orchestrates multi-seed exploration.
pub struct CampaignRunner {
    config: CampaignConfig,
    min_assertion_exercise: usize,
}

/// Prior completed campaign state carried forward during `campaign-resume`.
struct PriorCampaignRun<'a> {
    progress: &'a CampaignProgress,
    reports: Vec<(u64, ExplorationReport, f64)>,
}

/// Result from a single seed's exploration thread.
enum SeedResult {
    Ok {
        seed: u64,
        report: Box<ExplorationReport>,
        wall_clock_seconds: f64,
    },
    Failed {
        seed: u64,
        error: String,
    },
}

fn seed_output_directory(output_dir: &str, seed: u64) -> PathBuf {
    Path::new(output_dir).join(format!("seed_{seed}"))
}

fn checked_campaign_memory_mb(
    num_seeds: usize,
    num_vms: usize,
    vm_memory_mb: usize,
) -> Option<usize> {
    num_seeds
        .checked_mul(num_vms)
        .and_then(|value| value.checked_mul(vm_memory_mb))
}

/// Compute the auto worker count per seed from host parallelism, campaign
/// concurrency (`num_seeds × num_vms`), and per-round `branch_factor`.
///
/// Always returns at least `1` and never exceeds `branch_factor.max(1)` so a
/// small-branch campaign does not boot idle KVM worker pools.
#[must_use]
pub fn resolve_auto_workers_per_seed(
    cores: usize,
    num_seeds: usize,
    num_vms: usize,
    branch_factor: usize,
) -> usize {
    let denom = num_seeds.saturating_mul(num_vms).max(1);
    (cores / denom).max(1).min(branch_factor.max(1))
}

/// Resolve the effective worker count per seed (`0` selects auto-detection).
#[must_use]
pub fn resolve_workers_per_seed(
    workers_per_seed: usize,
    cores: usize,
    num_seeds: usize,
    num_vms: usize,
    branch_factor: usize,
) -> usize {
    if workers_per_seed == 0 {
        resolve_auto_workers_per_seed(cores, num_seeds, num_vms, branch_factor)
    } else {
        workers_per_seed
    }
}

impl CampaignRunner {
    pub fn new(config: CampaignConfig) -> Self {
        Self {
            config,
            min_assertion_exercise: 0,
        }
    }

    /// Construct a [`CampaignRunner`] after validating the campaign seed set up front.
    pub fn try_new(config: CampaignConfig) -> Result<Self, crate::explorer::ExploreError> {
        let _ = config
            .validated_seeds()
            .map_err(|error| crate::explorer::ExploreError::Config {
                message: error.to_string(),
            })?;
        Ok(Self {
            config,
            min_assertion_exercise: 0,
        })
    }

    /// Construct a [`CampaignRunner`] from a pre-validated [`ValidatedSeedSet`].
    #[must_use]
    pub fn from_validated_seeds(
        seeds: ValidatedSeedSet,
        base_explorer_config: ExplorerConfig,
        output_dir: impl Into<String>,
    ) -> Self {
        Self {
            config: CampaignConfig::from_validated_seeds(seeds, base_explorer_config, output_dir),
            min_assertion_exercise: 0,
        }
    }

    /// Persist the campaign assertion exercise floor into `campaign_progress.json`
    /// so `campaign-resume` preserves it.
    #[must_use]
    pub fn with_min_assertion_exercise(mut self, min_assertion_exercise: usize) -> Self {
        self.min_assertion_exercise = min_assertion_exercise;
        self
    }

    /// Explorer configuration for one seed: the base configuration (including
    /// its frontier policy) with only the seed and per-seed output overridden.
    fn seed_explorer_config(&self, seed: u64) -> ExplorerConfig {
        let mut explorer_config = self.config.base_explorer_config.clone();
        explorer_config.seed = seed;
        // Resolve auto worker count (0) against total campaign seeds and branch
        // factor so programmatic callers get the same bounded parallelism as CLI.
        if explorer_config.num_workers == 0 {
            let cores = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1);
            explorer_config.num_workers = resolve_auto_workers_per_seed(
                cores,
                self.config.seeds.len(),
                explorer_config.num_vms,
                explorer_config.branch_factor,
            );
        }
        explorer_config.output_dir = Some(
            seed_output_directory(&self.config.output_dir, seed)
                .to_string_lossy()
                .into_owned(),
        );
        explorer_config
    }

    /// Run all seeds in parallel, return the aggregated report.
    pub fn run(&self) -> Result<CampaignReport, crate::explorer::ExploreError> {
        self.run_internal(None)
    }

    /// Resume a campaign by running only the seeds configured in `self.config`
    /// while preserving `prior_progress` (all campaign seeds and previously
    /// completed seed summaries) and aggregating `prior_reports` with the
    /// newly completed seeds.
    pub fn run_resumed(
        &self,
        prior_progress: &CampaignProgress,
        prior_reports: Vec<(u64, ExplorationReport, f64)>,
    ) -> Result<CampaignReport, crate::explorer::ExploreError> {
        self.run_internal(Some(PriorCampaignRun {
            progress: prior_progress,
            reports: prior_reports,
        }))
    }

    fn run_internal(
        &self,
        prior: Option<PriorCampaignRun<'_>>,
    ) -> Result<CampaignReport, crate::explorer::ExploreError> {
        if self.config.output_dir.is_empty()
            || self.config.output_dir.len() > MAX_CAMPAIGN_PATH_BYTES
        {
            return Err(crate::explorer::ExploreError::Config {
                message: "campaign output directory is empty or exceeds the path bound".to_string(),
            });
        }
        let validated_seeds =
            self.config
                .validated_seeds()
                .map_err(|error| crate::explorer::ExploreError::Config {
                    message: error.to_string(),
                })?;
        if let Some(prior_run) = prior.as_ref() {
            let planned_seeds: std::collections::BTreeSet<u64> =
                prior_run.progress.seeds.iter().copied().collect();
            let mut prior_report_seeds = std::collections::BTreeSet::new();
            for (seed, _, _) in &prior_run.reports {
                if !planned_seeds.contains(seed) {
                    return Err(crate::explorer::ExploreError::Config {
                        message: format!(
                            "resumed campaign prior report seed {seed} is not in prior progress seed set"
                        ),
                    });
                }
                if !prior_report_seeds.insert(*seed) {
                    return Err(crate::explorer::ExploreError::Config {
                        message: format!(
                            "resumed campaign contains duplicate prior report for seed {seed}"
                        ),
                    });
                }
            }
            for &seed in validated_seeds.as_slice() {
                if !planned_seeds.contains(&seed) {
                    return Err(crate::explorer::ExploreError::Config {
                        message: format!(
                            "resumed campaign seed {seed} is not in prior progress seed set"
                        ),
                    });
                }
                if prior_run.progress.completed.contains_key(&seed)
                    || prior_report_seeds.contains(&seed)
                {
                    return Err(crate::explorer::ExploreError::Config {
                        message: format!(
                            "resumed campaign seed {seed} is already present in completed prior progress"
                        ),
                    });
                }
            }
        }
        if validated_seeds.iter().any(|seed| {
            let seed_dir = seed_output_directory(&self.config.output_dir, *seed)
                .to_string_lossy()
                .into_owned();
            seed_dir.len() > MAX_CAMPAIGN_PATH_BYTES
                || seed_dir.len() + "/checkpoint.json".len() > MAX_CAMPAIGN_PATH_BYTES
        }) {
            return Err(crate::explorer::ExploreError::Config {
                message: "campaign seed output path exceeds the path bound".to_string(),
            });
        }
        if self.config.output_dir.len() + "/campaign_progress.json".len() > MAX_CAMPAIGN_PATH_BYTES
        {
            return Err(crate::explorer::ExploreError::Config {
                message: "campaign metadata path exceeds the path bound".to_string(),
            });
        }
        let num_seeds = validated_seeds.len();
        let num_vms = self.config.base_explorer_config.num_vms;
        let vm_memory_mb = self.config.base_explorer_config.vm_config.memory_size / BYTES_PER_MIB;
        let estimated_mb = checked_campaign_memory_mb(num_seeds, num_vms, vm_memory_mb)
            .ok_or_else(|| crate::explorer::ExploreError::Config {
                message: "campaign memory estimate overflow".to_string(),
            })?;
        info!(
            "Campaign: {} seeds × {} VMs × {} MB = ~{:.1} GB estimated memory",
            num_seeds,
            num_vms,
            vm_memory_mb,
            estimated_mb as f64 / MIB_PER_GIB,
        );
        info!(
            "Launching {} seed{} in parallel...",
            num_seeds,
            if num_seeds == 1 { "" } else { "s" }
        );

        let campaign_start = Instant::now();

        // Reserve the output path before any seed can mutate a guest.
        std::fs::create_dir_all(&self.config.output_dir).map_err(|error| {
            crate::explorer::ExploreError::Config {
                message: format!("cannot create campaign output directory: {error}"),
            }
        })?;

        // Run seeds in parallel via scoped threads.
        // Each thread catches panics so one bad seed doesn't kill the campaign.
        let seed_results: Vec<SeedResult> = std::thread::scope(|s| {
            let handles: Vec<_> = validated_seeds
                .iter()
                .map(|&seed| {
                    let explorer_config = self.seed_explorer_config(seed);

                    s.spawn(move || -> SeedResult {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let thread_start = Instant::now();
                            let mut explorer = Explorer::new(explorer_config);
                            let report = explorer.run()?;
                            let elapsed = thread_start.elapsed().as_secs_f64();
                            Ok::<_, crate::explorer::ExploreError>((report, elapsed))
                        }));

                        match result {
                            Ok(Ok((report, elapsed))) => SeedResult::Ok {
                                seed,
                                report: Box::new(report),
                                wall_clock_seconds: elapsed,
                            },
                            Ok(Err(e)) => {
                                log::error!("Seed {} failed: {}", seed, e);
                                SeedResult::Failed {
                                    seed,
                                    error: format!("{}", e),
                                }
                            }
                            Err(panic_payload) => {
                                let msg = panic_message(&panic_payload);
                                log::error!("Seed {} panicked: {}", seed, msg);
                                SeedResult::Failed {
                                    seed,
                                    error: format!("panic: {}", msg),
                                }
                            }
                        }
                    })
                })
                .collect();

            handles
                .into_iter()
                .map(|h| h.join().expect("seed thread poisoned"))
                .collect()
        });

        // Collect results, printing per-seed summaries as we go.
        // Update campaign_progress.json after each seed completes.
        let mut serializable_config =
            SerializableCampaignConfig::from_explorer_config(&self.config.base_explorer_config);
        serializable_config.min_assertion_exercise = self.min_assertion_exercise;

        let is_resumed = prior.is_some();
        let (mut progress, mut reports) = match prior {
            Some(PriorCampaignRun {
                progress: prior_progress,
                reports: prior_reports,
            }) => (
                CampaignProgress {
                    seeds: prior_progress.seeds.clone(),
                    config: serializable_config,
                    output_dir: self.config.output_dir.clone(),
                    completed: prior_progress.completed.clone(),
                    failed: prior_progress.failed.clone(),
                },
                prior_reports,
            ),
            None => (
                CampaignProgress {
                    seeds: validated_seeds.into_vec(),
                    config: serializable_config,
                    output_dir: self.config.output_dir.clone(),
                    completed: BTreeMap::new(),
                    failed: BTreeMap::new(),
                },
                Vec::with_capacity(num_seeds),
            ),
        };
        let mut failed_seeds: Vec<(u64, String)> = Vec::new();

        for sr in seed_results {
            match sr {
                SeedResult::Ok {
                    seed,
                    report: boxed_report,
                    wall_clock_seconds,
                } => {
                    let report = *boxed_report;
                    eprintln!(
                        "[seed {}] done: {} rounds, {} branches, {} edges, {} bug{} ({:.1}s)",
                        seed,
                        report.rounds,
                        report.total_branches,
                        report.total_edges,
                        report.bugs.len(),
                        if report.bugs.len() == 1 { "" } else { "s" },
                        wall_clock_seconds,
                    );

                    progress.failed.remove(&seed);
                    progress.completed.insert(
                        seed,
                        SeedSummary::from_report(seed, &report, wall_clock_seconds),
                    );
                    reports.push((seed, report, wall_clock_seconds));
                }
                SeedResult::Failed { seed, error } => {
                    eprintln!("[seed {}] FAILED: {}", seed, error);
                    progress.failed.insert(seed, error.clone());
                    failed_seeds.push((seed, error));
                }
            }

            if let Err(e) = save_campaign_progress(&progress, &self.config.output_dir) {
                log::warn!("Failed to save campaign progress: {}", e);
            }
        }

        if is_resumed {
            let seed_order: BTreeMap<u64, usize> = progress
                .seeds
                .iter()
                .enumerate()
                .map(|(index, &seed)| (seed, index))
                .collect();
            reports.sort_by_key(|(seed, _, _)| seed_order.get(seed).copied().unwrap_or(usize::MAX));
            failed_seeds = progress
                .failed
                .iter()
                .map(|(&seed, error)| (seed, error.clone()))
                .collect();
        }

        let wall_clock = campaign_start.elapsed().as_secs_f64();
        let interrupted = crate::signal::shutdown_requested();
        let mut campaign_report = aggregate_reports(reports, wall_clock);
        campaign_report.failed_seeds = failed_seeds;

        let status_word = if interrupted {
            "interrupted"
        } else {
            "complete"
        };
        eprintln!(
            "Campaign {}: {} seeds, {} unique bug{}, {:.1}s wall-clock",
            status_word,
            campaign_report.seeds_run.len(),
            campaign_report.bugs.len(),
            if campaign_report.bugs.len() == 1 {
                ""
            } else {
                "s"
            },
            wall_clock,
        );

        // Save campaign report to disk.
        let json_path = format!("{}/campaign_report.json", self.config.output_dir);
        let txt_path = format!("{}/campaign_report.txt", self.config.output_dir);

        match serde_json::to_string_pretty(&campaign_report) {
            Ok(json) => {
                if let Err(e) = write_campaign_report(&json_path, json.as_bytes()) {
                    log::warn!("Failed to write {}: {}", json_path, e);
                } else {
                    info!("Saved {}", json_path);
                }
            }
            Err(e) => log::warn!("Failed to serialize campaign report: {}", e),
        }

        let txt = format_campaign_report(&campaign_report);
        if let Err(e) = write_campaign_report(&txt_path, txt.as_bytes()) {
            log::warn!("Failed to write {}: {}", txt_path, e);
        } else {
            info!("Saved {}", txt_path);
        }

        Ok(campaign_report)
    }
}

/// Generate a bounded unique [`ValidatedSeedSet`] from either an explicit seed
/// slice or `(base_seed, count)`.
pub fn generate_validated_seeds(
    base_seed: u64,
    count: PositiveUsize,
    explicit: Option<&[u64]>,
) -> Result<ValidatedSeedSet, ConfigValidationError> {
    if let Some(seeds) = explicit {
        ValidatedSeedSet::from_slice(seeds)
    } else {
        ValidatedSeedSet::from_base_and_count(base_seed, count)
    }
}

/// Generate a bounded unique seed list.
pub fn generate_seeds(
    base_seed: u64,
    count: usize,
    explicit: Option<&[u64]>,
) -> Result<Vec<u64>, &'static str> {
    let validated = if let Some(seeds) = explicit {
        ValidatedSeedSet::from_slice(seeds)
    } else {
        let positive = PositiveUsize::try_new(count)
            .map_err(|_| "campaign seed count is outside the supported range")?;
        ValidatedSeedSet::from_base_and_count(base_seed, positive)
    };
    validated
        .map(ValidatedSeedSet::into_vec)
        .map_err(|error| match error {
            ConfigValidationError::EmptySeedSet
            | ConfigValidationError::TooManyCampaignSeeds { .. } => {
                "campaign seed count is outside the supported range"
            }
            ConfigValidationError::DuplicateCampaignSeed(_) => "campaign seeds must be unique",
            ConfigValidationError::CampaignSeedOverflow { .. } => {
                "campaign seed sequence overflow"
            }
            ConfigValidationError::ZeroValue(_)
            | ConfigValidationError::InvalidInteger { .. }
            | ConfigValidationError::MemoryMbByteOverflow(_)
            | ConfigValidationError::EmptyWorkload
            | ConfigValidationError::WorkloadTooLong { .. }
            | ConfigValidationError::WorkloadDotSegment(_)
            | ConfigValidationError::WorkloadInvalidCharacters(_)
            | ConfigValidationError::InvalidGateMode(_)
            | ConfigValidationError::EmptyOutputPath(_)
            | ConfigValidationError::ParentTraversal { .. }
            | ConfigValidationError::AliasedOutputDirs
            | ConfigValidationError::InvalidBlake3Hex { .. }
            | ConfigValidationError::InvalidBlake3Digest(_)
            | ConfigValidationError::InvalidBlake3PrefixedDigest(_)
            | ConfigValidationError::InvalidSha256Digest(_)
            | ConfigValidationError::InvalidRunSummarySchema(_)
            | ConfigValidationError::InvalidCampaignSummarySchema(_)
            | ConfigValidationError::InvalidInitrdPackSchema(_)
            | ConfigValidationError::InvalidProbeReceiptSchema(_)
            | ConfigValidationError::InvalidRepeatabilityGateSchema(_)
            | ConfigValidationError::InvalidCandidateValidationSchema(_)
            | ConfigValidationError::InvalidCandidateReviewSchema(_)
            | ConfigValidationError::EmptyDiskImagePath
            | ConfigValidationError::DiskImagePathEdgeWhitespace(_)
            | ConfigValidationError::DiskImagePathContainsNul
            | ConfigValidationError::EmptyFilePath
            | ConfigValidationError::FilePathEdgeWhitespace(_)
            | ConfigValidationError::FilePathControlChar
            | ConfigValidationError::ExtraCmdlineControlChar
            | ConfigValidationError::EmptyNonClaims
            | ConfigValidationError::InvalidNonClaimEntry(_)
            | ConfigValidationError::InvalidScenarioFamily(_) => {
                "campaign seed configuration is invalid"
            }
        })
}

/// Merge per-seed `ExplorationReport`s into a `CampaignReport`.
pub fn aggregate_reports(
    seed_reports: Vec<(u64, ExplorationReport, f64)>,
    wall_clock_seconds: f64,
) -> CampaignReport {
    let mut seeds_run = Vec::new();
    let mut seeds_with_bugs = Vec::new();
    let mut total_rounds = 0u64;
    let mut total_branches = 0u64;
    let mut per_seed = Vec::new();

    // Bug dedup: dedup_key → CampaignBug
    let mut bug_map: BTreeMap<u64, CampaignBug> = BTreeMap::new();

    // Assertion merge: structured fingerprint or explicit legacy quarantine key.
    let mut assertion_map: BTreeMap<String, AssertionDetail> = BTreeMap::new();
    let mut assertion_identity_conflicts = Vec::new();
    let mut rejected_assertion_keys = std::collections::BTreeSet::new();
    let mut all_sources_accepted = !seed_reports.is_empty();
    let mut source_fatal = false;
    let mut seen_seeds = std::collections::BTreeSet::new();

    for (seed, report, elapsed) in &seed_reports {
        if !seen_seeds.insert(*seed) {
            source_fatal = true;
            all_sources_accepted = false;
            assertion_identity_conflicts.push(format!("duplicate campaign seed: {seed}"));
            continue;
        }
        seeds_run.push(*seed);
        match total_rounds.checked_add(report.rounds) {
            Some(value) => total_rounds = value,
            None => {
                source_fatal = true;
                assertion_identity_conflicts.push("campaign round count overflow".to_string());
            }
        }
        match total_branches.checked_add(report.total_branches) {
            Some(value) => total_branches = value,
            None => {
                source_fatal = true;
                assertion_identity_conflicts.push("campaign branch count overflow".to_string());
            }
        }
        let source_assertion_status =
            crate::assertion_summary::validate_assertion_details(&report.assertion_details);
        let source_assertions_valid = source_assertion_status.is_ok();
        if let Err(error) = &source_assertion_status {
            source_fatal = true;
            assertion_identity_conflicts.push(format!("seed {seed}: {error}"));
        }
        source_fatal |= report.assertion_catalog_status
            == chaoscontrol_protocol::admission::CatalogValidationStatus::FatalConflict;
        all_sources_accepted &= source_assertion_status
            == Ok(chaoscontrol_protocol::admission::CatalogValidationStatus::Accepted)
            && report.assertion_catalog_status
                == chaoscontrol_protocol::admission::CatalogValidationStatus::Accepted
            && report.collision_safe_assertion_evidence;
        assertion_identity_conflicts.extend(
            report
                .assertion_identity_conflicts
                .iter()
                .map(|error| format!("seed {seed}: {error}")),
        );

        if !report.bugs.is_empty() {
            seeds_with_bugs.push(*seed);
        }

        per_seed.push(SeedSummary::from_report(*seed, report, *elapsed));

        // Merge bugs by dedup_key.
        for bug in &report.bugs {
            let key = bug.dedup_key;
            if let Some(existing) = bug_map.get_mut(&key) {
                if !existing.found_by_seeds.contains(seed) {
                    existing.found_by_seeds.push(*seed);
                }
            } else {
                bug_map.insert(
                    key,
                    CampaignBug {
                        bug: bug.into(),
                        found_by_seeds: vec![*seed],
                        first_seed: *seed,
                        dedup_key: key,
                    },
                );
            }
        }

        if !source_assertions_valid {
            continue;
        }
        for detail in &report.assertion_details {
            let key = assertion_detail_key(detail);
            if rejected_assertion_keys.contains(&key) {
                continue;
            }
            if let Some(existing) = assertion_map.get_mut(&key) {
                if let Err(error) = merge_assertion_detail(existing, detail) {
                    assertion_map.remove(&key);
                    rejected_assertion_keys.insert(key.clone());
                    assertion_identity_conflicts.push(format!("{key}: {error}"));
                }
            } else {
                assertion_map.insert(key, detail.clone());
            }
        }
    }

    // Build final assertion stats from merged details.
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut unexercised = 0usize;
    let mut assertion_details: Vec<AssertionDetail> = assertion_map.into_values().collect();

    // Sort: failed first, then unexercised, then passed.
    assertion_details.sort_by(|a, b| {
        verdict_rank(&a.verdict)
            .cmp(&verdict_rank(&b.verdict))
            .then(a.id.cmp(&b.id))
    });

    for d in &assertion_details {
        match d.verdict.as_str() {
            "failed" => failed += 1,
            "unexercised" => unexercised += 1,
            _ => passed += 1,
        }
    }

    let assertion_stats = AssertionStats {
        catalog_size: assertion_details.len(),
        passed,
        failed,
        unexercised,
    };

    let bugs: Vec<CampaignBug> = bug_map.into_values().collect();

    // Take scenario config from first report (shared across all seeds).
    let scenario_config = seed_reports
        .first()
        .and_then(|(_, r, _)| r.scenario_config.clone());
    // Every seed of one campaign run shares the base config's policy.
    let frontier_policy = seed_reports
        .first()
        .map_or_else(FrontierPolicy::default, |(_, r, _)| r.frontier_policy);
    let release_eligible = frontier_policy.release_eligible()
        && seed_reports
            .iter()
            .all(|(_, report, _)| report.release_eligible);

    let recomputed_status =
        crate::assertion_summary::validate_assertion_details(&assertion_details)
            .unwrap_or(chaoscontrol_protocol::admission::CatalogValidationStatus::FatalConflict);
    let assertion_catalog_status = if source_fatal
        || !assertion_identity_conflicts.is_empty()
        || recomputed_status
            == chaoscontrol_protocol::admission::CatalogValidationStatus::FatalConflict
    {
        chaoscontrol_protocol::admission::CatalogValidationStatus::FatalConflict
    } else if recomputed_status
        == chaoscontrol_protocol::admission::CatalogValidationStatus::Accepted
    {
        if all_sources_accepted {
            chaoscontrol_protocol::admission::CatalogValidationStatus::Accepted
        } else {
            chaoscontrol_protocol::admission::CatalogValidationStatus::FatalConflict
        }
    } else {
        chaoscontrol_protocol::admission::CatalogValidationStatus::LegacyAmbiguous
    };
    let collision_safe_assertion_evidence = assertion_catalog_status
        == chaoscontrol_protocol::admission::CatalogValidationStatus::Accepted;

    CampaignReport {
        seeds_run,
        seeds_with_bugs,
        total_rounds,
        total_branches,
        bugs,
        per_seed,
        assertion_details,
        assertion_stats,
        assertion_identity_conflicts,
        assertion_catalog_status,
        collision_safe_assertion_evidence,
        wall_clock_seconds,
        failed_seeds: Vec::new(),
        scenario_config,
        frontier_policy,
        release_eligible,
        exhaustive_search_non_claim: exhaustive_search_non_claim(),
    }
}

fn assertion_detail_key(detail: &AssertionDetail) -> String {
    detail.identity.as_ref().map_or_else(
        || format!("legacy-ambiguous:{:08x}", detail.id),
        |identity| identity.fingerprint.to_hex(),
    )
}

fn merge_assertion_detail(
    existing: &mut AssertionDetail,
    candidate: &AssertionDetail,
) -> Result<(), &'static str> {
    let existing_verdict = crate::assertion_summary::derive_detail_verdict(existing)
        .map_err(|_| "invalid existing assertion counters")?;
    let candidate_verdict = crate::assertion_summary::derive_detail_verdict(candidate)
        .map_err(|_| "invalid candidate assertion counters")?;
    if existing.verdict != existing_verdict || candidate.verdict != candidate_verdict {
        return Err("assertion verdict conflicts with counters");
    }
    if existing.identity != candidate.identity
        || existing.id != candidate.id
        || existing.message != candidate.message
        || existing.kind != candidate.kind
        // r[impl chaoscontrol.assertion_reports.must_hit_conflict]
        || existing.must_hit != candidate.must_hit
        || existing.guest != candidate.guest
        || existing.category != candidate.category
    {
        return Err("descriptor metadata conflict");
    }
    let hit_count = existing
        .hit_count
        .checked_add(candidate.hit_count)
        .ok_or("hit count overflow")?;
    let true_count = existing
        .true_count
        .checked_add(candidate.true_count)
        .ok_or("true count overflow")?;
    let false_count = existing
        .false_count
        .checked_add(candidate.false_count)
        .ok_or("false count overflow")?;
    let mut merged = existing.clone();
    merged
        .process_instances
        .extend(candidate.process_instances.iter().cloned());
    chaoscontrol_replay_evidence_core::validate::validate_process_instances(
        &merged.process_instances,
    )
    .map_err(|_| "invalid merged process owner scope")?;
    merged.hit_count = hit_count;
    merged.true_count = true_count;
    merged.false_count = false_count;
    merged.verdict = crate::assertion_summary::derive_detail_verdict(&merged)
        .map_err(|_| "invalid merged assertion counters")?
        .to_string();
    if candidate.last_failure_details.is_some() {
        merged.last_failure_details = candidate.last_failure_details.clone();
    }
    *existing = merged;
    Ok(())
}

/// Extract a human-readable message from a panic payload.
fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

/// Display rank used only to sort failed and unexercised assertions first.
fn verdict_rank(verdict: &str) -> u8 {
    match verdict {
        "failed" => 0,
        "unexercised" => 1,
        _ => 2, // "passed"
    }
}

/// Format the memory estimate string.
pub fn format_memory_estimate(
    num_seeds: usize,
    num_vms: usize,
    vm_memory_mb: usize,
) -> Result<String, &'static str> {
    let total_mb = checked_campaign_memory_mb(num_seeds, num_vms, vm_memory_mb)
        .ok_or("campaign memory estimate overflow")?;
    Ok(format!(
        "Estimated memory: {:.1} GB ({} seeds × {} VMs × {} MB)",
        total_mb as f64 / MIB_PER_GIB,
        num_seeds,
        num_vms,
        vm_memory_mb,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoint::SerializableSchedule;
    use crate::corpus::BugReport;
    use crate::coverage::CoverageStats;
    use crate::explorer::AssertionIdentityDetail;
    use chaoscontrol_fault::schedule::FaultSchedule;
    use chaoscontrol_protocol::admission::{token_for_descriptors, CatalogValidationStatus};
    use chaoscontrol_protocol::identity::{
        AssertionDescriptor, AssertionKind, AssertionLogicalKey, ASSERTION_IDENTITY_VERSION,
    };

    const FIRST_TEST_SEED: u64 = 1;
    const SECOND_TEST_SEED: u64 = 2;
    const TEST_COMPATIBILITY_ID: u32 = 100;
    const SINGLE_REPORT_SECONDS: f64 = 1.0;
    const TWO_REPORT_SECONDS: f64 = 2.0;

    #[test]
    fn campaign_report_writer_leaves_no_temp_on_failure() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let target = temporary.path().join("report");
        std::fs::create_dir(&target).unwrap();
        let before = std::fs::read_dir(temporary.path()).unwrap().count();

        assert!(write_campaign_report(target.to_str().unwrap(), b"report").is_err());
        let after = std::fs::read_dir(temporary.path()).unwrap().count();
        assert_eq!(before, after);
    }

    #[test]
    fn campaign_report_writer_replaces_symlink_without_following() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let target = temporary.path().join("target.txt");
        std::fs::write(&target, b"original").unwrap();
        let link = temporary.path().join("report.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        write_campaign_report(link.to_str().unwrap(), b"report").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        assert_eq!(std::fs::read(&link).unwrap(), b"report");
    }

    // ── 6.1: seed generation ────────────────────────────────────────

    #[test]
    fn seed_generation_default_sequence() {
        let seeds = generate_seeds(42, 5, None).expect("seed sequence");
        assert_eq!(seeds, vec![42, 43, 44, 45, 46]);
    }

    #[test]
    fn seed_generation_explicit_list() {
        let explicit = vec![10, 99, 200];
        let seeds = generate_seeds(42, 5, Some(&explicit)).expect("explicit seeds");
        assert_eq!(seeds, vec![10, 99, 200]);
    }

    #[test]
    fn seed_generation_single() {
        let seeds = generate_seeds(0, 1, None).expect("single seed");
        assert_eq!(seeds, vec![0]);
        assert!(generate_seeds(0, 1, Some(&[1, 1])).is_err());
        assert!(generate_seeds(u64::MAX, MAX_CAMPAIGN_SEEDS, None).is_err());
    }

    #[test]
    fn seed_generation_enforces_the_count_boundary() {
        let seeds = generate_seeds(0, MAX_CAMPAIGN_SEEDS, None).expect("maximum seeds");
        assert_eq!(seeds.len(), MAX_CAMPAIGN_SEEDS);
        assert!(generate_seeds(0, MAX_CAMPAIGN_SEEDS + 1, None).is_err());
    }

    #[test]
    fn validated_seed_constructors_and_runner_try_new_enforce_invariants() {
        let count = PositiveUsize::try_new(3).expect("positive");
        let generated = generate_validated_seeds(100, count, None).expect("validated seeds");
        assert_eq!(generated.as_slice(), &[100, 101, 102]);

        let explicit =
            generate_validated_seeds(100, count, Some(&[9, 4, 1])).expect("explicit validated");
        assert_eq!(explicit.as_slice(), &[9, 4, 1]);
        assert!(generate_validated_seeds(100, count, Some(&[])).is_err());
        assert!(generate_validated_seeds(100, count, Some(&[5, 5])).is_err());
        assert!(generate_validated_seeds(u64::MAX, count, None).is_err());

        let config =
            CampaignConfig::from_validated_seeds(generated, ExplorerConfig::default(), "out");
        assert_eq!(config.validated_seeds().expect("valid").as_slice(), &[100, 101, 102]);
        assert!(CampaignRunner::try_new(config).is_ok());

        let invalid_empty = CampaignConfig {
            seeds: Vec::new(),
            base_explorer_config: ExplorerConfig::default(),
            output_dir: "out".to_string(),
        };
        assert!(CampaignRunner::try_new(invalid_empty).is_err());

        let invalid_dup = CampaignConfig {
            seeds: vec![7, 7],
            base_explorer_config: ExplorerConfig::default(),
            output_dir: "out".to_string(),
        };
        assert!(CampaignRunner::try_new(invalid_dup).is_err());
    }

    // ── 6.2: bug dedup across seeds ─────────────────────────────────

    fn make_bug(id: u64, assertion_id: u64, location: &str, dedup_key: u64) -> BugReport {
        BugReport {
            bug_id: id,
            assertion_id,
            assertion_identity: crate::test_support::assertion_identity(assertion_id),
            fallback_scope: None,
            process_instances: Default::default(),
            marker_context: None,
            assertion_location: location.to_string(),
            schedule: FaultSchedule::new(),
            snapshot: None,
            tick: 1000,
            replay_parent_depth: 0,
            replay_parent_snapshot_ref: None,
            dedup_key,
            schedule_variant: None,
            scenario_config: None,
            scenario_summary: None,
            random_faults: false,
        }
    }

    fn make_report(bugs: Vec<BugReport>, details: Vec<AssertionDetail>) -> ExplorationReport {
        let collision_safe =
            !details.is_empty() && details.iter().all(|detail| detail.identity.is_some());
        let status = if collision_safe {
            chaoscontrol_protocol::admission::CatalogValidationStatus::Accepted
        } else {
            chaoscontrol_protocol::admission::CatalogValidationStatus::LegacyAmbiguous
        };
        ExplorationReport {
            rounds: 10,
            total_branches: 80,
            failed_branches: 0,
            total_edges: 100,
            bugs,
            corpus_size: 5,
            coverage_stats: CoverageStats {
                total_edges: 100,
                total_runs: 80,
                edges_per_run_avg: 1.25,
            },
            network_stats: Default::default(),
            assertion_stats: Default::default(),
            assertion_details: details,
            guidance: Vec::new(),
            assertion_catalog_status: status,
            collision_safe_assertion_evidence: collision_safe,
            assertion_identity_conflicts: Vec::new(),
            campaign_liveness_gaps: Vec::new(),
            distinct_failing_assertions: 0,
            round_history: Vec::new(),
            wall_clock_seconds: 0.0,
            branches_per_second: 0.0,
            edges_per_second: 0.0,
            scenario_config: None,
            scenario_summary: None,
            frontier_policy: crate::explorer::FrontierPolicy::default(),
            release_eligible: true,
            stop: None,
        }
    }

    #[test]
    fn bug_dedup_same_key_merged() {
        let bug_a = make_bug(0, 100, "safety.rs:10", 0xAAAA);
        let bug_b = make_bug(1, 100, "safety.rs:10", 0xAAAA);

        let reports = vec![
            (42, make_report(vec![bug_a], Vec::new()), 1.0),
            (43, make_report(vec![bug_b], Vec::new()), 1.0),
        ];

        let campaign = aggregate_reports(reports, 2.0);
        assert_eq!(campaign.bugs.len(), 1);
        assert_eq!(campaign.bugs[0].found_by_seeds, vec![42, 43]);
        assert_eq!(campaign.bugs[0].first_seed, 42);
    }

    #[test]
    fn bug_dedup_different_keys_kept() {
        let bug_a = make_bug(0, 100, "safety.rs:10", 0xAAAA);
        let bug_b = make_bug(1, 200, "liveness.rs:20", 0xBBBB);

        let reports = vec![
            (42, make_report(vec![bug_a], Vec::new()), 1.0),
            (43, make_report(vec![bug_b], Vec::new()), 1.0),
        ];

        let campaign = aggregate_reports(reports, 2.0);
        assert_eq!(campaign.bugs.len(), 2);
    }

    fn bug_for_detail(bug_id: u64, detail: &AssertionDetail) -> BugReport {
        let detail_identity = detail.identity.as_ref().expect("strict detail identity");
        BugReport {
            bug_id,
            assertion_id: u64::from(detail.id),
            assertion_identity: chaoscontrol_protocol::admission::AssertionEvidenceIdentity {
                descriptor: detail_identity.descriptor.clone(),
                fingerprint: detail_identity.fingerprint,
                canonical_descriptor: detail_identity
                    .descriptor
                    .canonical_bytes()
                    .expect("canonical descriptor"),
                catalog_token: detail_identity.catalog_tokens[0],
            },
            fallback_scope: None,
            process_instances: Default::default(),
            marker_context: None,
            assertion_location: "src/main.rs:10".to_string(),
            schedule: FaultSchedule::new(),
            snapshot: None,
            tick: 1,
            replay_parent_depth: 0,
            replay_parent_snapshot_ref: None,
            dedup_key: 1,
            schedule_variant: None,
            scenario_config: None,
            scenario_summary: None,
            random_faults: false,
        }
    }

    #[test]
    fn minimization_accepts_bug_joined_to_campaign_catalog() {
        let detail = make_strict_detail(AssertionKind::Always, "failed", 1, 0, 1);
        let bug = bug_for_detail(0, &detail);
        let report = aggregate_reports(
            vec![(
                FIRST_TEST_SEED,
                make_report(vec![bug], vec![detail]),
                SINGLE_REPORT_SECONDS,
            )],
            SINGLE_REPORT_SECONDS,
        );

        let bugs = campaign_bugs_for_minimization(&report).expect("catalog-bound bug is valid");
        assert_eq!(bugs.len(), 1);
    }

    #[test]
    fn minimization_rejects_catalog_token_substitution() {
        let detail = make_strict_detail(AssertionKind::Always, "failed", 1, 0, 1);
        let bug = bug_for_detail(0, &detail);
        let mut report = aggregate_reports(
            vec![(
                FIRST_TEST_SEED,
                make_report(vec![bug], vec![detail]),
                SINGLE_REPORT_SECONDS,
            )],
            SINGLE_REPORT_SECONDS,
        );
        report.bugs[0]
            .bug
            .assertion_identity
            .as_mut()
            .expect("identity")
            .catalog_token = chaoscontrol_protocol::identity::AssertionFingerprint::ZERO;

        let error = campaign_bugs_for_minimization(&report)
            .expect_err("catalog token substitution is rejected");
        assert_eq!(
            error.source,
            crate::bug::identity::BugIdentityError::ReportMismatch
        );
    }

    #[test]
    fn minimization_rejects_mixed_valid_and_legacy_bug_set() {
        let valid = make_bug(0, 100, "safety.rs:10", 0xAAAA);
        let legacy = make_bug(1, 200, "safety.rs:20", 0xBBBB);
        let mut report = aggregate_reports(
            vec![
                (
                    FIRST_TEST_SEED,
                    make_report(vec![valid], Vec::new()),
                    SINGLE_REPORT_SECONDS,
                ),
                (
                    SECOND_TEST_SEED,
                    make_report(vec![legacy], Vec::new()),
                    SINGLE_REPORT_SECONDS,
                ),
            ],
            TWO_REPORT_SECONDS,
        );
        report.bugs[1].bug.assertion_identity = None;

        let error = campaign_bugs_for_minimization(&report)
            .expect_err("one legacy bug rejects the complete carrier");
        assert_eq!(error.bug_id, 1);
    }

    // ── 6.3: assertion merging ──────────────────────────────────────

    fn make_detail(id: u32, verdict: &str, hits: u64, t: u64, f: u64) -> AssertionDetail {
        AssertionDetail {
            process_instances: Default::default(),
            id,
            identity: None,
            message: format!("assertion_{}", id),
            kind: "always".to_string(),
            must_hit: None,
            guest: "uncategorized".to_string(),
            category: "uncategorized".to_string(),
            verdict: verdict.to_string(),
            hit_count: hits,
            true_count: t,
            false_count: f,
            last_failure_details: None,
        }
    }

    fn make_strict_detail(
        kind: AssertionKind,
        verdict: &str,
        hits: u64,
        true_count: u64,
        false_count: u64,
    ) -> AssertionDetail {
        const SOURCE_LINE: u32 = 10;
        const SOURCE_COLUMN: u32 = 4;
        let descriptor = AssertionDescriptor {
            identity_version: ASSERTION_IDENTITY_VERSION,
            namespace: "org.example.campaign".to_string(),
            logical_key: AssertionLogicalKey::Stable {
                key: format!("{kind:?}").to_lowercase(),
            },
            compatibility_id: Some(TEST_COMPATIBILITY_ID),
            kind,
            message: "campaign assertion".to_string(),
            source_file: "src/main.rs".to_string(),
            source_line: SOURCE_LINE,
            source_column: SOURCE_COLUMN,
            guest: "guest".to_string(),
            category: "invariant".to_string(),
        };
        let fingerprint = descriptor.fingerprint().expect("fingerprint");
        let canonical = descriptor.canonical_bytes().expect("canonical descriptor");
        let token = token_for_descriptors(std::slice::from_ref(&descriptor)).expect("token");
        AssertionDetail {
            process_instances: Default::default(),
            id: TEST_COMPATIBILITY_ID,
            identity: Some(AssertionIdentityDetail {
                descriptor,
                fingerprint,
                canonical_descriptor: encode_test_hex(&canonical),
                catalog_tokens: vec![token],
            }),
            message: "campaign assertion".to_string(),
            kind: format!("{kind:?}").to_lowercase(),
            must_hit: None,
            guest: "guest".to_string(),
            category: "invariant".to_string(),
            verdict: verdict.to_string(),
            hit_count: hits,
            true_count,
            false_count,
            last_failure_details: None,
        }
    }

    fn encode_test_hex(bytes: &[u8]) -> String {
        chaoscontrol_protocol::identity::encode_lower_hex(bytes)
    }

    #[test]
    fn assertion_merge_sums_counts() {
        let d1 = make_detail(100, "passed", 50, 50, 0);
        let d2 = make_detail(100, "passed", 30, 30, 0);

        let reports = vec![
            (42, make_report(Vec::new(), vec![d1]), 1.0),
            (43, make_report(Vec::new(), vec![d2]), 1.0),
        ];

        let campaign = aggregate_reports(reports, 2.0);
        let merged = campaign
            .assertion_details
            .iter()
            .find(|d| d.id == 100)
            .unwrap();
        assert_eq!(merged.hit_count, 80);
        assert_eq!(merged.true_count, 80);
    }

    #[test]
    fn always_merge_derives_failure_from_aggregate_counts() {
        let d1 = make_detail(100, "passed", 50, 50, 0);
        let d2 = make_detail(100, "failed", 30, 20, 10);

        let reports = vec![
            (42, make_report(Vec::new(), vec![d1]), 1.0),
            (43, make_report(Vec::new(), vec![d2]), 1.0),
        ];

        let campaign = aggregate_reports(reports, 2.0);
        let merged = campaign
            .assertion_details
            .iter()
            .find(|d| d.id == 100)
            .unwrap();
        assert_eq!(merged.verdict, "failed");
        assert_eq!(merged.hit_count, 80);
        assert_eq!(merged.false_count, 10);
    }

    #[test]
    fn campaign_authority_rejects_empty_legacy_and_conflicted_sources() {
        let empty = aggregate_reports(
            vec![(
                FIRST_TEST_SEED,
                make_report(Vec::new(), Vec::new()),
                SINGLE_REPORT_SECONDS,
            )],
            SINGLE_REPORT_SECONDS,
        );
        assert!(!empty.collision_safe_assertion_evidence);
        assert_eq!(
            empty.assertion_catalog_status,
            CatalogValidationStatus::LegacyAmbiguous
        );

        let legacy = aggregate_reports(
            vec![(
                1,
                make_report(Vec::new(), vec![make_detail(100, "passed", 1, 1, 0)]),
                SINGLE_REPORT_SECONDS,
            )],
            SINGLE_REPORT_SECONDS,
        );
        assert_eq!(
            legacy.assertion_catalog_status,
            CatalogValidationStatus::LegacyAmbiguous
        );

        let mut conflicted = make_report(
            Vec::new(),
            vec![make_strict_detail(AssertionKind::Always, "passed", 1, 1, 0)],
        );
        conflicted.assertion_catalog_status = CatalogValidationStatus::FatalConflict;
        conflicted.collision_safe_assertion_evidence = false;
        conflicted
            .assertion_identity_conflicts
            .push("forged source".to_string());
        let campaign = aggregate_reports(
            vec![(FIRST_TEST_SEED, conflicted, SINGLE_REPORT_SECONDS)],
            SINGLE_REPORT_SECONDS,
        );
        assert_eq!(
            campaign.assertion_catalog_status,
            CatalogValidationStatus::FatalConflict
        );
        assert!(!campaign.collision_safe_assertion_evidence);

        let strict = make_report(
            Vec::new(),
            vec![make_strict_detail(AssertionKind::Always, "passed", 1, 1, 0)],
        );
        let empty_source = make_report(Vec::new(), Vec::new());
        let mixed_sources = aggregate_reports(
            vec![
                (FIRST_TEST_SEED, strict, SINGLE_REPORT_SECONDS),
                (SECOND_TEST_SEED, empty_source, SINGLE_REPORT_SECONDS),
            ],
            TWO_REPORT_SECONDS,
        );
        assert_eq!(
            mixed_sources.assertion_catalog_status,
            CatalogValidationStatus::FatalConflict
        );
    }

    #[test]
    fn duplicate_seed_and_counter_overflow_are_fatal() {
        let detail = make_strict_detail(AssertionKind::Always, "passed", 1, 1, 0);
        let duplicate = aggregate_reports(
            vec![
                (
                    FIRST_TEST_SEED,
                    make_report(Vec::new(), vec![detail.clone()]),
                    SINGLE_REPORT_SECONDS,
                ),
                (
                    FIRST_TEST_SEED,
                    make_report(Vec::new(), vec![detail.clone()]),
                    SINGLE_REPORT_SECONDS,
                ),
            ],
            TWO_REPORT_SECONDS,
        );
        assert_eq!(
            duplicate.assertion_catalog_status,
            CatalogValidationStatus::FatalConflict
        );
        assert_eq!(duplicate.seeds_run, vec![FIRST_TEST_SEED]);

        let mut first = make_report(Vec::new(), vec![detail.clone()]);
        first.rounds = u64::MAX;
        let second = make_report(Vec::new(), vec![detail]);
        let overflow = aggregate_reports(
            vec![
                (FIRST_TEST_SEED, first, SINGLE_REPORT_SECONDS),
                (SECOND_TEST_SEED, second, SINGLE_REPORT_SECONDS),
            ],
            TWO_REPORT_SECONDS,
        );
        assert_eq!(
            overflow.assertion_catalog_status,
            CatalogValidationStatus::FatalConflict
        );
        assert!(!overflow.collision_safe_assertion_evidence);
    }

    #[test]
    fn aggregate_verdicts_use_exact_kind_semantics_across_seeds() {
        for (kind, first, second) in [
            (
                AssertionKind::Sometimes,
                make_strict_detail(AssertionKind::Sometimes, "failed", 1, 0, 1),
                make_strict_detail(AssertionKind::Sometimes, "passed", 1, 1, 0),
            ),
            (
                AssertionKind::Reachable,
                make_strict_detail(AssertionKind::Reachable, "unexercised", 0, 0, 0),
                make_strict_detail(AssertionKind::Reachable, "passed", 1, 1, 0),
            ),
        ] {
            let reports = vec![
                (
                    FIRST_TEST_SEED,
                    make_report(Vec::new(), vec![first]),
                    SINGLE_REPORT_SECONDS,
                ),
                (
                    SECOND_TEST_SEED,
                    make_report(Vec::new(), vec![second]),
                    SINGLE_REPORT_SECONDS,
                ),
            ];
            let campaign = aggregate_reports(reports, TWO_REPORT_SECONDS);
            assert_eq!(
                campaign.assertion_details[0].kind,
                format!("{kind:?}").to_lowercase()
            );
            assert_eq!(campaign.assertion_details[0].verdict, "passed");
            assert_eq!(
                campaign.assertion_catalog_status,
                CatalogValidationStatus::Accepted
            );
        }
    }

    // r[verify chaoscontrol.assertion_reports.must_hit_conflict]
    #[test]
    fn aggregate_rejects_conflicting_must_hit_metadata() {
        for (left, right) in [
            (None, Some(true)),
            (None, Some(false)),
            (Some(true), Some(false)),
        ] {
            let mut first = make_strict_detail(AssertionKind::Always, "passed", 1, 1, 0);
            first.must_hit = left;
            let mut second = first.clone();
            second.must_hit = right;
            let campaign = aggregate_reports(
                vec![
                    (
                        FIRST_TEST_SEED,
                        make_report(Vec::new(), vec![first]),
                        SINGLE_REPORT_SECONDS,
                    ),
                    (
                        SECOND_TEST_SEED,
                        make_report(Vec::new(), vec![second]),
                        SINGLE_REPORT_SECONDS,
                    ),
                ],
                TWO_REPORT_SECONDS,
            );
            assert_eq!(
                campaign.assertion_catalog_status,
                CatalogValidationStatus::FatalConflict
            );
            assert!(!campaign.collision_safe_assertion_evidence);
            assert!(campaign.assertion_details.is_empty());
        }
    }

    // r[verify chaoscontrol.assertion_reports.must_hit_verdict]
    #[test]
    fn aggregate_preserves_must_hit_and_recomputes_after_observation() {
        for kind in [
            AssertionKind::Always,
            AssertionKind::Sometimes,
            AssertionKind::Reachable,
        ] {
            for must_hit in [true, false] {
                let mut first =
                    make_strict_detail(kind, if must_hit { "failed" } else { "passed" }, 0, 0, 0);
                first.must_hit = Some(must_hit);
                let unhit = aggregate_reports(
                    vec![
                        (
                            FIRST_TEST_SEED,
                            make_report(Vec::new(), vec![first.clone()]),
                            SINGLE_REPORT_SECONDS,
                        ),
                        (
                            SECOND_TEST_SEED,
                            make_report(Vec::new(), vec![first.clone()]),
                            SINGLE_REPORT_SECONDS,
                        ),
                    ],
                    TWO_REPORT_SECONDS,
                );
                assert_eq!(
                    unhit.assertion_catalog_status,
                    CatalogValidationStatus::Accepted
                );
                assert_eq!(unhit.assertion_details[0].verdict, first.verdict);
                assert_eq!(unhit.assertion_details[0].must_hit, Some(must_hit));
                let mut second = make_strict_detail(kind, "passed", 1, 1, 0);
                second.must_hit = Some(must_hit);
                let observed = aggregate_reports(
                    vec![
                        (
                            FIRST_TEST_SEED,
                            make_report(Vec::new(), vec![first]),
                            SINGLE_REPORT_SECONDS,
                        ),
                        (
                            SECOND_TEST_SEED,
                            make_report(Vec::new(), vec![second]),
                            SINGLE_REPORT_SECONDS,
                        ),
                    ],
                    TWO_REPORT_SECONDS,
                );
                assert_eq!(
                    observed.assertion_catalog_status,
                    CatalogValidationStatus::Accepted
                );
                assert_eq!(observed.assertion_details[0].verdict, "passed");
                assert_eq!(observed.assertion_details[0].must_hit, Some(must_hit));
                assert_eq!(observed.assertion_details[0].hit_count, 1);
            }
        }
    }

    #[test]
    fn legacy_u32_identity_cannot_enter_an_accepted_campaign() {
        let mut detail = make_strict_detail(AssertionKind::Always, "passed", 1, 1, 0);
        let identity = detail.identity.as_mut().expect("strict identity");
        identity.descriptor.namespace = "legacy:campaign".to_string();
        identity.descriptor.logical_key = AssertionLogicalKey::LegacyU32 {
            id: TEST_COMPATIBILITY_ID,
        };
        identity.fingerprint = identity
            .descriptor
            .fingerprint()
            .expect("legacy fingerprint");
        identity.canonical_descriptor = chaoscontrol_protocol::identity::encode_lower_hex(
            &identity
                .descriptor
                .canonical_bytes()
                .expect("legacy canonical"),
        );
        identity.catalog_tokens = vec![identity.fingerprint];
        let report = make_report(Vec::new(), vec![detail]);

        let campaign = aggregate_reports(
            vec![(FIRST_TEST_SEED, report, SINGLE_REPORT_SECONDS)],
            SINGLE_REPORT_SECONDS,
        );
        assert_eq!(
            campaign.assertion_catalog_status,
            CatalogValidationStatus::FatalConflict
        );
        assert!(!campaign.collision_safe_assertion_evidence);
    }

    #[test]
    fn caller_verdict_spoofs_are_fatal_for_first_and_later_sources() {
        let spoof = make_strict_detail(AssertionKind::Always, "failed", 1, 1, 0);
        let first = aggregate_reports(
            vec![(
                FIRST_TEST_SEED,
                make_report(Vec::new(), vec![spoof.clone()]),
                SINGLE_REPORT_SECONDS,
            )],
            SINGLE_REPORT_SECONDS,
        );
        assert_eq!(
            first.assertion_catalog_status,
            CatalogValidationStatus::FatalConflict
        );

        let valid = make_strict_detail(AssertionKind::Always, "passed", 1, 1, 0);
        let later = aggregate_reports(
            vec![
                (
                    FIRST_TEST_SEED,
                    make_report(Vec::new(), vec![valid]),
                    SINGLE_REPORT_SECONDS,
                ),
                (
                    SECOND_TEST_SEED,
                    make_report(Vec::new(), vec![spoof]),
                    SINGLE_REPORT_SECONDS,
                ),
            ],
            TWO_REPORT_SECONDS,
        );
        assert_eq!(
            later.assertion_catalog_status,
            CatalogValidationStatus::FatalConflict
        );
        assert!(!later.collision_safe_assertion_evidence);
    }

    // ── 6.4: serde roundtrip ────────────────────────────────────────

    #[test]
    fn campaign_report_serde_roundtrip() {
        let report = CampaignReport {
            seeds_run: vec![42, 43],
            seeds_with_bugs: vec![42],
            total_rounds: 20,
            total_branches: 160,
            bugs: vec![CampaignBug {
                bug: SerializableBug {
                    bug_id: 0,
                    assertion_id: 100,
                    assertion_identity: Some(crate::test_support::assertion_identity(100)),
                    fallback_scope: None,
                    process_instances: Default::default(),
                    marker_context: None,
                    assertion_location: "test.rs:1".into(),
                    schedule: SerializableSchedule { faults: Vec::new() },
                    tick: 500,
                    replay_parent_depth: 0,
                    replay_parent_snapshot_ref: None,
                    dedup_key: Some(0xAAAA),
                    schedule_variant: None,
                    scenario_config: None,
                    scenario_summary: None,
                    random_faults: false,
                },
                found_by_seeds: vec![42],
                first_seed: 42,
                dedup_key: 0xAAAA,
            }],
            per_seed: vec![
                SeedSummary {
                    seed: 42,
                    rounds: 10,
                    total_branches: 80,
                    total_edges: 100,
                    bugs_found: 1,
                    wall_clock_seconds: 23.4,
                    scenario_summary: None,
                    frontier_policy: FrontierPolicy::Campaign,
                    release_eligible: true,
                    stop: None,
                },
                SeedSummary {
                    seed: 43,
                    rounds: 10,
                    total_branches: 80,
                    total_edges: 80,
                    bugs_found: 0,
                    wall_clock_seconds: 21.1,
                    scenario_summary: None,
                    frontier_policy: FrontierPolicy::Campaign,
                    release_eligible: true,
                    stop: None,
                },
            ],
            assertion_details: Vec::new(),
            assertion_stats: AssertionStats::default(),
            assertion_identity_conflicts: Vec::new(),
            assertion_catalog_status:
                chaoscontrol_protocol::admission::CatalogValidationStatus::LegacyAmbiguous,
            collision_safe_assertion_evidence: false,
            wall_clock_seconds: 25.0,
            failed_seeds: Vec::new(),
            scenario_config: None,
            frontier_policy: FrontierPolicy::Campaign,
            release_eligible: true,
            exhaustive_search_non_claim: exhaustive_search_non_claim(),
        };

        let json = serde_json::to_string_pretty(&report).unwrap();
        let roundtrip: CampaignReport = serde_json::from_str(&json).unwrap();

        assert_eq!(roundtrip.seeds_run, vec![42, 43]);
        assert_eq!(roundtrip.bugs.len(), 1);
        assert_eq!(roundtrip.per_seed.len(), 2);
        assert_eq!(roundtrip.total_rounds, 20);
    }

    // ── 6.6: memory estimate ────────────────────────────────────────

    #[test]
    fn memory_estimate_format() {
        let s = format_memory_estimate(5, 3, 256).expect("memory estimate");
        assert!(s.contains("3.8 GB"));
        assert!(s.contains("5 seeds"));
        assert!(s.contains("3 VMs"));
        assert!(s.contains("256 MB"));
    }

    #[test]
    fn memory_estimate_small() {
        let s = format_memory_estimate(1, 1, 256).expect("memory estimate");
        assert!(s.contains("0.3 GB") || s.contains("0.2 GB"));
        assert!(s.contains("1 seeds"));
        assert!(format_memory_estimate(usize::MAX, usize::MAX, 1).is_err());
    }

    // ── report persistence ──────────────────────────────────────────

    #[test]
    fn campaign_report_files_written() {
        let dir = std::env::temp_dir().join(format!("cc-test-report-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let reports = vec![
            (
                42,
                make_report(vec![make_bug(0, 100, "a.rs:1", 0xAA)], Vec::new()),
                1.0,
            ),
            (43, make_report(Vec::new(), Vec::new()), 2.0),
        ];
        let campaign_report = aggregate_reports(reports, 3.0);

        // Write JSON
        let json_path = dir.join("campaign_report.json");
        let json = serde_json::to_string_pretty(&campaign_report).unwrap();
        std::fs::write(&json_path, &json).unwrap();

        // Write TXT
        let txt_path = dir.join("campaign_report.txt");
        let txt = crate::report::format_campaign_report(&campaign_report);
        std::fs::write(&txt_path, &txt).unwrap();

        // Verify JSON roundtrip
        let loaded: CampaignReport =
            serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
        assert_eq!(loaded.seeds_run, vec![42, 43]);
        assert_eq!(loaded.bugs.len(), 1);

        // Verify TXT contains key sections
        let txt_content = std::fs::read_to_string(&txt_path).unwrap();
        assert!(txt_content.contains("Campaign"));
        assert!(txt_content.contains("42"));

        std::fs::remove_dir_all(&dir).ok();
    }

    // ── campaign progress checkpoint ────────────────────────────────

    #[test]
    fn campaign_progress_load_rejects_oversized_output_dir() {
        let dir = "d".repeat(MAX_CAMPAIGN_PATH_BYTES);
        let error = load_campaign_progress(&dir).expect_err("oversized path");
        assert!(error.to_string().contains("path bound"));
    }

    #[test]
    fn campaign_progress_path_bound_includes_metadata_file() {
        let max_dir =
            "d".repeat(MAX_CAMPAIGN_PATH_BYTES.saturating_sub("/campaign_progress.json".len()));
        let progress = policy_progress(FrontierPolicy::LegacyDiagnostic, &max_dir);
        assert!(validate_campaign_progress(&progress, &max_dir).is_ok());

        let over_dir = format!("{max_dir}d");
        let progress = policy_progress(FrontierPolicy::LegacyDiagnostic, &over_dir);
        assert!(validate_campaign_progress(&progress, &over_dir).is_err());
    }

    #[test]
    fn campaign_config_retains_boundary_execution_contract_and_rejects_missing_config() {
        use chaoscontrol_vmm::scheduler::core::{BoundaryProfileId, ProgressBudget, ProgressMode};
        const BOUNDARY_COUNT: u64 = 64;
        let budget = ProgressBudget::KvmBoundaries {
            profile_id: BoundaryProfileId::KvmDebugExitBoundaryV1,
            count: BOUNDARY_COUNT,
        };
        let mut config = ExplorerConfig::default();
        config.vm_config.num_vcpus = 2;
        config.vm_config.smp_progress_mode = ProgressMode::KvmDebugBoundary;
        config.vm_config.smp_progress_budget = budget;
        config.mutation.base_progress_budget = budget;
        config.scheduling_strategy = chaoscontrol_vmm::scheduler::SchedulingStrategy::Randomized {
            min_budget: budget.with_count(BOUNDARY_COUNT / 2),
            max_budget: budget.with_count(BOUNDARY_COUNT * 2),
        };
        let persisted = SerializableCampaignConfig::from_explorer_config(&config);
        let mut json = serde_json::to_value(&persisted).unwrap();
        let restored: SerializableCampaignConfig = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(
            restored.vm_config.smp_progress_mode,
            ProgressMode::KvmDebugBoundary
        );
        assert_eq!(restored.vm_config.smp_progress_budget, budget);
        assert_eq!(restored.mutation.base_progress_budget, budget);
        assert_eq!(restored.scheduling_strategy, config.scheduling_strategy);
        json.as_object_mut().unwrap().remove("vm_config");
        assert!(serde_json::from_value::<SerializableCampaignConfig>(json).is_err());
    }

    #[test]
    fn campaign_progress_serde_roundtrip() {
        let progress = CampaignProgress {
            seeds: vec![42, 43, 44],
            config: SerializableCampaignConfig {
                kernel_path: "vmlinux".into(),
                initrd_path: Some("initrd.gz".into()),
                num_vms: 3,
                vm_config: Default::default(),
                scheduling_strategy: chaoscontrol_vmm::scheduler::SchedulingStrategy::RoundRobin,
                mutation: Default::default(),
                branch_factor: 8,
                ticks_per_branch: 1000,
                max_rounds: 100,
                quantum: 100,
                exploration_mode: "hybrid".into(),
                seed: 42,
                disk_image_path: None,
                bootstrap_budget: 10000,
                stale_round_limit: 10,
                num_vcpus: 1,
                scenario: None,
                frontier_policy: FrontierPolicy::Campaign,
                random_faults: false,
                min_assertion_exercise: 0,
            },
            output_dir: "results/".into(),
            completed: BTreeMap::from([(
                42,
                SeedSummary {
                    seed: 42,
                    rounds: 10,
                    total_branches: 80,
                    total_edges: 256,
                    bugs_found: 1,
                    wall_clock_seconds: 23.0,
                    scenario_summary: None,
                    frontier_policy: FrontierPolicy::Campaign,
                    release_eligible: true,
                    stop: None,
                },
            )]),
            failed: BTreeMap::new(),
        };

        let json = serde_json::to_string_pretty(&progress).unwrap();
        let loaded: CampaignProgress = serde_json::from_str(&json).unwrap();
        let mut unknown = serde_json::to_value(&progress).expect("campaign progress JSON");
        unknown["unreviewed_authority"] = serde_json::Value::Bool(true);

        assert!(serde_json::from_value::<CampaignProgress>(unknown).is_err());
        assert_eq!(loaded.seeds, vec![42, 43, 44]);
        assert_eq!(loaded.completed.len(), 1);
        assert!(loaded.completed.contains_key(&42));
        assert_eq!(loaded.config.num_vms, 3);
        assert_eq!(loaded.config.exploration_mode, "hybrid");
    }

    // r[verify chaoscontrol.system_runs.fault_injection.scenario.recorded]
    #[test]
    fn campaign_progress_records_random_faults_explicitly() {
        const RANDOM_FAULTS_KEY: &str = "random_faults";
        for random_faults in [true, false] {
            let config = SerializableCampaignConfig::from_explorer_config(&ExplorerConfig {
                kernel_path: "vmlinux".into(),
                random_faults,
                ..ExplorerConfig::default()
            });
            let value = serde_json::to_value(&config).expect("progress config JSON");
            assert_eq!(value[RANDOM_FAULTS_KEY], serde_json::json!(random_faults));
            let loaded: SerializableCampaignConfig =
                serde_json::from_value(value).expect("recorded progress config");
            assert_eq!(loaded.random_faults, random_faults);
        }
    }

    #[test]
    fn campaign_progress_save_load() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let dir = temporary.path();

        let progress = CampaignProgress {
            seeds: vec![10, 20],
            config: SerializableCampaignConfig {
                kernel_path: "k".into(),
                initrd_path: None,
                num_vms: 1,
                vm_config: Default::default(),
                scheduling_strategy: chaoscontrol_vmm::scheduler::SchedulingStrategy::RoundRobin,
                mutation: Default::default(),
                branch_factor: 4,
                ticks_per_branch: 500,
                max_rounds: 50,
                quantum: 100,
                exploration_mode: "fault-schedule".into(),
                seed: 10,
                disk_image_path: None,
                bootstrap_budget: 5000,
                stale_round_limit: 5,
                num_vcpus: 1,
                scenario: None,
                frontier_policy: FrontierPolicy::Campaign,
                random_faults: false,
                min_assertion_exercise: 0,
            },
            output_dir: dir.to_string_lossy().into_owned(),
            completed: BTreeMap::new(),
            failed: BTreeMap::new(),
        };

        let dir_text = dir.to_string_lossy();
        save_campaign_progress(&progress, &dir_text).unwrap();
        let loaded = load_campaign_progress(&dir_text).unwrap();
        let path = dir.join("campaign_progress.json");
        let before = std::fs::read(&path).expect("campaign progress bytes");
        let mut duplicate = progress.clone();
        duplicate.seeds = vec![10, 10];

        assert!(save_campaign_progress(&duplicate, &dir_text).is_err());
        assert_eq!(std::fs::read(&path).expect("retained progress"), before);
        assert_eq!(loaded.seeds, vec![10, 20]);
        assert!(loaded.completed.is_empty());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let target = dir.join("retained-progress.json");
            std::fs::rename(&path, &target).expect("move progress fixture");
            symlink(&target, &path).expect("progress symlink");
            assert!(load_campaign_progress(&dir_text).is_err());
        }
    }

    // ── frontier policy ─────────────────────────────────────────────

    const FRONTIER_POLICY_KEY: &str = "frontier_policy";

    fn runner_with_policy(frontier_policy: FrontierPolicy) -> CampaignRunner {
        CampaignRunner::new(CampaignConfig {
            seeds: vec![FIRST_TEST_SEED, SECOND_TEST_SEED],
            base_explorer_config: ExplorerConfig {
                frontier_policy,
                ..ExplorerConfig::default()
            },
            output_dir: "campaign-out".to_string(),
        })
    }

    #[test]
    fn seed_output_directories_have_one_canonical_shape() {
        assert_eq!(seed_output_directory("out", 7), PathBuf::from("out/seed_7"));
        assert_eq!(
            seed_output_directory("./out/", 0),
            PathBuf::from("./out/seed_0")
        );
    }

    #[test]
    fn campaign_rejects_seed_metadata_paths_that_exceed_the_path_bound() {
        let mut runner = runner_with_policy(FrontierPolicy::Campaign);
        runner.config.output_dir = "x".repeat(MAX_CAMPAIGN_PATH_BYTES - 22);

        let error = runner
            .run()
            .expect_err("seed metadata path overflow must fail");
        assert!(format!("{error}").contains("seed output path"));
    }

    #[test]
    fn campaign_rejects_seed_directories_that_exceed_the_path_bound() {
        let mut runner = runner_with_policy(FrontierPolicy::Campaign);
        runner.config.output_dir = "x".repeat(MAX_CAMPAIGN_PATH_BYTES - 1);

        let error = runner.run().expect_err("seed path overflow must fail");
        assert!(format!("{error}").contains("seed output path"));
    }

    #[test]
    fn campaign_rejects_an_oversized_output_path() {
        let mut runner = runner_with_policy(FrontierPolicy::Campaign);
        runner.config.output_dir = "x".repeat(MAX_CAMPAIGN_PATH_BYTES + 1);

        let error = runner.run().expect_err("oversized output path must fail");
        assert!(format!("{error}").contains("output directory"));
    }

    #[test]
    fn campaign_rejects_excessive_seed_counts() {
        let mut runner = runner_with_policy(FrontierPolicy::Campaign);
        runner.config.seeds = (0..=MAX_CAMPAIGN_SEEDS as u64).collect();

        let error = runner.run().expect_err("excessive seed set must fail");
        assert!(format!("{error}").contains("seed count"));
    }

    #[test]
    fn campaign_rejects_empty_seeds() {
        let mut runner = runner_with_policy(FrontierPolicy::Campaign);
        runner.config.seeds.clear();

        let error = runner.run().expect_err("empty seed set must fail");
        assert!(format!("{error}").contains("at least one seed"));
    }

    #[test]
    fn campaign_rejects_an_empty_output_directory() {
        let mut runner = runner_with_policy(FrontierPolicy::Campaign);
        runner.config.output_dir.clear();

        let error = runner.run().expect_err("empty output directory must fail");
        assert!(format!("{error}").contains("output directory"));
    }

    #[test]
    fn seed_configs_inherit_the_base_frontier_policy() {
        for policy in FrontierPolicy::ALL {
            let runner = runner_with_policy(policy);
            let config = runner.seed_explorer_config(SECOND_TEST_SEED);
            assert_eq!(config.frontier_policy, policy);
            assert_eq!(config.seed, SECOND_TEST_SEED);
            assert_eq!(
                config.output_dir.as_deref(),
                Some(format!("campaign-out/seed_{SECOND_TEST_SEED}").as_str())
            );
        }
    }

    fn policy_progress(frontier_policy: FrontierPolicy, output_dir: &str) -> CampaignProgress {
        let runner = runner_with_policy(frontier_policy);
        let mut config =
            SerializableCampaignConfig::from_explorer_config(&runner.config.base_explorer_config);
        config.kernel_path = "k".to_string();
        let mut report = make_report(Vec::new(), Vec::new());
        report.frontier_policy = frontier_policy;
        report.release_eligible = frontier_policy.release_eligible();
        report.stop = Some(ExplorationStop::CoveragePlateau);
        CampaignProgress {
            seeds: vec![FIRST_TEST_SEED, SECOND_TEST_SEED],
            config,
            output_dir: output_dir.to_string(),
            completed: BTreeMap::from([(
                FIRST_TEST_SEED,
                SeedSummary::from_report(FIRST_TEST_SEED, &report, SINGLE_REPORT_SECONDS),
            )]),
            failed: BTreeMap::new(),
        }
    }

    const RELEASE_ELIGIBLE_KEY: &str = "release_eligible";

    // r[verify chaoscontrol.campaign_policy.progress.valid]
    // r[verify chaoscontrol.campaign_policy.cutover.valid]
    #[test]
    fn diagnostic_campaign_progress_round_trips_policy_and_eligibility() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let dir_text = temporary.path().to_string_lossy().into_owned();

        let diagnostic = policy_progress(FrontierPolicy::LegacyDiagnostic, &dir_text);
        save_campaign_progress(&diagnostic, &dir_text).expect("save diagnostic progress");
        let loaded = load_campaign_progress(&dir_text).expect("load diagnostic progress");
        assert_eq!(
            loaded.config.frontier_policy,
            FrontierPolicy::LegacyDiagnostic
        );
        let summary = &loaded.completed[&FIRST_TEST_SEED];
        assert_eq!(summary.frontier_policy, FrontierPolicy::LegacyDiagnostic);
        assert!(!summary.release_eligible);
        assert_eq!(summary.stop, Some(ExplorationStop::CoveragePlateau));
    }

    #[test]
    fn campaign_progress_rejects_missing_execution_choices() {
        let progress = policy_progress(FrontierPolicy::Campaign, "campaign-out");
        for field in [FRONTIER_POLICY_KEY, "random_faults"] {
            let mut value = serde_json::to_value(&progress).expect("progress JSON");
            value["config"].as_object_mut().unwrap().remove(field);
            let error = serde_json::from_value::<CampaignProgress>(value).unwrap_err();
            assert!(error.to_string().contains(field), "{field}: {error}");
        }
    }

    // r[verify chaoscontrol.campaign_policy.rollback.invalid]
    #[test]
    fn campaign_progress_rejects_unknown_and_retired_frontier_policies() {
        let progress = policy_progress(FrontierPolicy::Campaign, "campaign-out");
        for name in ["bogus", "legacy", "campaign-candidate"] {
            let mut config_policy = serde_json::to_value(&progress).expect("progress JSON");
            config_policy["config"][FRONTIER_POLICY_KEY] = serde_json::json!(name);
            assert!(serde_json::from_value::<CampaignProgress>(config_policy).is_err());

            let mut seed_policy = serde_json::to_value(&progress).expect("progress JSON");
            seed_policy["completed"][FIRST_TEST_SEED.to_string()][FRONTIER_POLICY_KEY] =
                serde_json::json!(name);
            assert!(serde_json::from_value::<CampaignProgress>(seed_policy).is_err());
        }
    }

    // r[verify chaoscontrol.campaign_policy.stop.invalid]
    #[test]
    fn aggregated_reports_carry_policy_stops_and_the_non_claim() {
        let mut first = make_report(Vec::new(), Vec::new());
        first.stop = Some(ExplorationStop::FrontierExhausted);
        let mut second = make_report(Vec::new(), Vec::new());
        second.stop = Some(ExplorationStop::Completed);
        let campaign = aggregate_reports(
            vec![
                (FIRST_TEST_SEED, first, SINGLE_REPORT_SECONDS),
                (SECOND_TEST_SEED, second, SINGLE_REPORT_SECONDS),
            ],
            TWO_REPORT_SECONDS,
        );

        assert_eq!(campaign.frontier_policy, FrontierPolicy::Campaign);
        assert!(campaign.release_eligible);
        assert_eq!(
            campaign.exhaustive_search_non_claim,
            EXHAUSTIVE_SEARCH_NON_CLAIM
        );
        let stops: Vec<_> = campaign.per_seed.iter().map(|seed| seed.stop).collect();
        assert_eq!(
            stops,
            vec![
                Some(ExplorationStop::FrontierExhausted),
                Some(ExplorationStop::Completed)
            ]
        );

        let json = serde_json::to_value(&campaign).expect("campaign JSON");
        assert_eq!(
            json[FRONTIER_POLICY_KEY],
            serde_json::json!(crate::explorer::CAMPAIGN_POLICY_NAME)
        );
        assert!(json.get(RELEASE_ELIGIBLE_KEY).is_none());
        assert_eq!(
            json["exhaustive_search_non_claim"],
            serde_json::json!(EXHAUSTIVE_SEARCH_NON_CLAIM)
        );
    }

    // r[verify chaoscontrol.campaign_policy.rollback.valid]
    #[test]
    fn one_release_ineligible_seed_makes_the_campaign_release_ineligible() {
        let eligible = make_report(Vec::new(), Vec::new());
        let mut resumed = make_report(Vec::new(), Vec::new());
        resumed.release_eligible = false;
        let campaign = aggregate_reports(
            vec![
                (FIRST_TEST_SEED, eligible, SINGLE_REPORT_SECONDS),
                (SECOND_TEST_SEED, resumed, SINGLE_REPORT_SECONDS),
            ],
            TWO_REPORT_SECONDS,
        );
        assert!(!campaign.release_eligible);
        let json = serde_json::to_value(&campaign).expect("campaign JSON");
        assert_eq!(json[RELEASE_ELIGIBLE_KEY], serde_json::json!(false));
        assert_eq!(
            json["per_seed"][1][RELEASE_ELIGIBLE_KEY],
            serde_json::json!(false)
        );
        let loaded: CampaignReport = serde_json::from_value(json).expect("reload");
        assert!(!loaded.release_eligible);
    }

    #[test]
    fn campaign_report_without_policy_fields_loads_as_campaign_and_rejects_unknown_policy() {
        let campaign = aggregate_reports(
            vec![(
                FIRST_TEST_SEED,
                make_report(Vec::new(), Vec::new()),
                SINGLE_REPORT_SECONDS,
            )],
            SINGLE_REPORT_SECONDS,
        );
        let mut old = serde_json::to_value(&campaign).expect("campaign JSON");
        let object = old.as_object_mut().expect("campaign object");
        object.remove(FRONTIER_POLICY_KEY);
        object.remove("exhaustive_search_non_claim");
        let loaded: CampaignReport = serde_json::from_value(old).expect("pre-policy report");
        assert_eq!(loaded.frontier_policy, FrontierPolicy::Campaign);
        assert!(loaded.release_eligible);
        assert_eq!(
            loaded.exhaustive_search_non_claim,
            EXHAUSTIVE_SEARCH_NON_CLAIM
        );

        let mut unknown = serde_json::to_value(&campaign).expect("campaign JSON");
        unknown[FRONTIER_POLICY_KEY] = serde_json::json!("exhaustive");
        assert!(serde_json::from_value::<CampaignReport>(unknown).is_err());
    }

    #[test]
    fn auto_workers_per_seed_caps_at_branch_factor() {
        // 32-core host with 2 seeds × 1 VM would compute 16 workers/seed without
        // a branch cap; a 2-branch campaign must cap cleanly at 2 workers/seed.
        assert_eq!(resolve_auto_workers_per_seed(32, 2, 1, 2), 2);
        // Single-branch campaign never needs more than 1 worker per seed.
        assert_eq!(resolve_auto_workers_per_seed(32, 2, 1, 1), 1);
        // Defensive floor: zero branch_factor still produces 1 worker (never 0).
        assert_eq!(resolve_auto_workers_per_seed(32, 2, 1, 0), 1);
        // When cores/(seeds*vms) is smaller than branches, core budget governs.
        assert_eq!(resolve_auto_workers_per_seed(32, 2, 2, 16), 8);
        // Undersubscribed host floors at 1 worker per seed.
        assert_eq!(resolve_auto_workers_per_seed(4, 4, 2, 8), 1);
        // Overflowing seed*vm product still floors cleanly at 1.
        assert_eq!(resolve_auto_workers_per_seed(32, usize::MAX, 2, 4), 1);
    }

    #[test]
    fn resolve_workers_per_seed_honors_explicit_and_caps_auto() {
        assert_eq!(resolve_workers_per_seed(0, 32, 2, 1, 2), 2);
        assert_eq!(resolve_workers_per_seed(0, 32, 2, 1, 1), 1);
        assert_eq!(resolve_workers_per_seed(3, 32, 2, 1, 2), 3);
        assert_eq!(resolve_workers_per_seed(1, 32, 2, 1, 8), 1);
    }

    #[test]
    fn seed_explorer_config_caps_auto_workers_by_branch_factor() {
        let base = ExplorerConfig {
            num_vms: 1,
            branch_factor: 2,
            num_workers: 0,
            ..ExplorerConfig::default()
        };

        let runner = CampaignRunner::new(CampaignConfig {
            seeds: vec![FIRST_TEST_SEED, SECOND_TEST_SEED],
            base_explorer_config: base,
            output_dir: "campaign-out".to_string(),
        });

        let seed_cfg = runner.seed_explorer_config(FIRST_TEST_SEED);
        assert!(
            (1..=2).contains(&seed_cfg.num_workers),
            "expected auto workers-per-seed in 1..=2, got {}",
            seed_cfg.num_workers
        );

        let explicit_base = ExplorerConfig {
            num_vms: 1,
            branch_factor: 2,
            num_workers: 4,
            ..ExplorerConfig::default()
        };

        let explicit_runner = CampaignRunner::new(CampaignConfig {
            seeds: vec![FIRST_TEST_SEED, SECOND_TEST_SEED],
            base_explorer_config: explicit_base,
            output_dir: "campaign-out".to_string(),
        });
        assert_eq!(
            explicit_runner.seed_explorer_config(FIRST_TEST_SEED).num_workers,
            4
        );
    }

    #[test]
    fn campaign_progress_persists_scenario_and_min_assertion_exercise() {
        use chaoscontrol_fault::scenario::{ScenarioConfig, ScenarioFamily};

        let mut config = SerializableCampaignConfig::from_explorer_config(&ExplorerConfig {
            kernel_path: "vmlinux".into(),
            num_vms: 2,
            scenario: Some(ScenarioConfig::new(
                ScenarioFamily::VolatileWriteRing,
                2,
                250,
                4,
            )),
            random_faults: false,
            ..ExplorerConfig::default()
        });
        let zero_json = serde_json::to_value(&config).expect("serialize default floor");
        assert!(
            zero_json.get("min_assertion_exercise").is_none(),
            "zero floor is omitted for wire compatibility"
        );
        let decoded_zero: SerializableCampaignConfig =
            serde_json::from_value(zero_json).expect("legacy progress without floor loads");
        assert_eq!(decoded_zero.min_assertion_exercise, 0);
        assert_eq!(
            decoded_zero.scenario.as_ref().map(|s| s.family),
            Some(ScenarioFamily::VolatileWriteRing)
        );

        config.min_assertion_exercise = 5;
        let nonzero_json = serde_json::to_value(&config).expect("serialize non-zero floor");
        assert_eq!(nonzero_json["min_assertion_exercise"], serde_json::json!(5));
        let decoded: SerializableCampaignConfig =
            serde_json::from_value(nonzero_json).expect("non-zero floor round-trips");
        assert_eq!(decoded.min_assertion_exercise, 5);
        assert_eq!(
            decoded.scenario.as_ref().map(|s| s.family),
            Some(ScenarioFamily::VolatileWriteRing)
        );
        assert!(!decoded.random_faults);
    }
}
