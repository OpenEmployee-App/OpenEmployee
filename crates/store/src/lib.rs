use sqlx::{
    Connection, PgConnection, PgPool,
    postgres::{PgAdvisoryLock, PgAdvisoryLockKey, PgPoolOptions},
};
use std::time::Duration;

pub mod activity;
mod admin;
mod artifact_links;
mod artifacts;
pub mod assistant;
pub mod browser_handoff;
mod documents;
pub mod result_files;
mod vision;
pub use artifact_links::{ConfigureDelivery, CreateLink, Link, VerificationMail};
pub use artifacts::{ArtifactDelivery, ArtifactRevision, Draft, PublishAudience};
pub use documents::{DocumentAccess, DocumentRequest, DocumentReview};
pub use vision::{VisionBinding, VisionChoice, VisionOptions};
mod cards;
mod channels;
pub mod chat_routing;
pub mod cliq;
pub mod discord;
pub mod google_chat;
pub mod line_works;
pub mod matrix;
pub mod mattermost;
pub mod rocket_chat;
pub mod slack_setup;
pub mod webex;
pub mod zoom_chat;
pub use cards::requests::{EmployeeRequest, EmployeeRequestPage, EmployeeResponse};
pub use cards::{
    CardAction, CardEntry, CardEvent, CardInbox, CardIssue, CardRecipient, CardSettings, ChatActor,
    RoundCounts,
};
mod teams;
mod teams_delivery;
pub use admin::search::Plan as SearchPlan;
pub use admin::{
    AccountView, ConnectionView, Deploy, Keyring, ModelAccess, ModelView, NewConnection,
    OperationAccess, RegisterModel, Revocable, TeamView, checked_endpoint,
};
pub use channels::{
    ChatDeferral, IntakeReceipt, SlackAccess, SlackBinding, SlackConfig, SlackIntake, SlackRoute,
};
pub use teams::{TeamsAccess, TeamsBinding, TeamsConfig, TeamsIntake, TeamsRoute, TeamsSetup};
pub use teams_delivery::{TeamsDelivery, TeamsDestination, TeamsResultRoute};

mod collaboration;
mod commitment_board;
mod content;
mod diagnostics;
mod discovery;
pub mod peer_delegation;
pub mod tool_catalog;
pub use commitment_board::{
    CommitmentBoard, CommitmentBoardCounts, CommitmentBoardFilter, CommitmentBoardQuery,
    CommitmentTasks,
};
pub use content::{SourceRules, UpdateSources};
pub use diagnostics::{Capture, DiagnosticEvent, DiagnosticWindow};
pub use discovery::{DiscoveryConfig, DiscoveryStatus};
mod fixture_cycle;
pub mod gateway;
pub mod handbook;
pub mod hooks;
mod jobs;
pub(crate) mod knowledge;
pub use knowledge::brief::{
    ApplicabilityVerdict, BriefPurpose, BriefReview, Decision as FindingDecision, Derivation,
    DerivationOperator, FieldSupport, Finding, FindingIssue, QuantityPermit, QuantityRequest,
    ResearchGap, SupportReview,
};
pub use knowledge::calculation;
pub use knowledge::corrections;
pub use knowledge::file;
pub use knowledge::graph;
pub use knowledge::hybrid;
pub use knowledge::media;
pub use knowledge::notifications as knowledge_notifications;
pub use knowledge::ownership as collection_ownership;
pub use knowledge::precedence;
pub use knowledge::reader_oauth;
pub use knowledge::worker_sources;
pub use knowledge::{
    BindSource, CollectionGrant, CollectionView, Delegate, DelegatedRead, Delegation,
    Investigation, KnowledgeDocument, KnowledgeHit, KnowledgeQuery, KnowledgeRecord, KnowledgeScan,
    KnowledgeUse, NewSource, Publication, PublisherKey, PublisherView, ResearchPolicy,
    ResearchSettings, SearchFeedback, SearchLog, SearchRating, SelectSource, SourceAccess,
    SourceView, SyncStatus,
};
pub use knowledge::{CachedRead, ReadCheck};
mod live;
pub mod local_access;
mod mail;
pub mod mobile;
pub use mail::{
    InboxChoice, InboxConfig, InboxConnection, InboxFailure, InboxLease, InboxMessage, InboxPage,
    InboxStatus, SupportConfirmation,
};
pub mod mcp_access;
pub mod meetings;
mod memory;
mod metering;
mod model_probes;
pub mod onboarding;
mod processing;
pub use metering::{CallOrigin, CallStatus, ModelMeter, ModelRates, RateVersion, TokenUsage};
pub use processing::{ProcessingPermit, ProcessingPurpose, ProcessingRequest};
mod public_web;
pub mod pull_watch;
pub use memory::{Fact, RecordFact};
pub use model_probes::{ModelProbe, ProbeResults, ProbeStart, ProbeStatus};
pub use public_web::page_url;
mod modules;
pub mod passkeys;
mod qualification;
pub mod query_history;
mod releases;
mod replay;
pub mod rounds;
pub mod routing;
pub mod search_timing;
pub mod sessions;
mod skills;
pub mod swarm;
pub use modules::{
    LedgerPermit, ModuleRelease, RequireTransform, RequiredTransform, StagedModule, TransformCheck,
    TransformPermit, TransformRequirements,
};
pub use qualification::{
    DutyEvidence, MaterialKind, MaterialWork, Qualification, StartQualification,
};
pub use releases::RolePin;
pub use replay::{ModelRestart, ReplayProfile, TaskModelRecovery};
pub use skills::{
    DraftSkill, Learning, LearningAction, LearningResult, NewSkill, SkillHint, SkillPin,
    SkillReplay, SkillVersion,
};
pub use swarm::SwarmSettlement;
mod action_sources;
mod slack_delivery;
mod spend;
pub mod study;
mod task_board;
mod task_evidence;
pub use slack_delivery::{DeliveryRoute, SlackDelivery};
pub use task_board::{
    TaskBoard, TaskBoardCounts, TaskBoardFilter, TaskBoardQuery, TaskLane, TaskLanePage, TaskLanes,
    TaskLanesQuery,
};
mod issue_publication;
mod tracker;
pub use issue_publication::{IssuePublication, PendingIssue, PublishIssue};
mod tracker_notifications;
mod usage;
pub use collaboration::{Correction, Feedback, FeedbackScope, Handoff};
pub use jobs::requests::{FollowUp, RequestActions, RequestLink};
pub use jobs::standby::StandbyRequest;
pub use jobs::{CommitmentView, EventView};
pub use live::{LivePermit, Observation, Planning, Preparation, ProviderResult, ToolChoice};
pub use spend::{BudgetGuard, SeatBudget, SpendView};
pub use tracker::import as issue_import;
pub use tracker::{
    Track, TrackerBinding, TrackerCheck, TrackerChoice, TrackerFailure, TrackerHealth,
    TrackerUpdate,
};
pub use tracker_notifications::{NotificationAccess, NotificationConfig};
pub use usage::{TaskUsage, UsageQuery};

#[cfg(test)]
mod tests;
mod work;
mod workspace;
pub use work::decisions;
pub use work::{
    EmployeeHelp, Fixture, Human, Lease, OutcomeCheck, PendingReview, Permit, ResultCheck,
    ResultReceipt, SeatView, Step, TaskDetail, TaskMilestone, TaskView, TaskWait,
};
pub use workspace::delivery::{
    BindDelivery, DeliveryBinding, DeliveryPolicy, MergePolicy, RemoteAgent, development_operations,
};
pub use workspace::{
    ArchiveClaim, AssignProject, BrowserJob, BrowserVisit, CloseUnverified, ClosureReview,
    CodeCandidate, CodeJob, ExcelComparison, ExcelJob, PACKAGE_BYTES, Package, PackagePin,
    PackageRequest, PackageSource, PackageSourceConfig, PackageWorkspace, PendingClaim,
    PreviewAccess, PreviewLaunch, PreviewService, ProjectView, RetirementReview, VmAction,
    WindowsBinding, WorkspaceCodeGrant, WorkspaceController, WorkspaceLeaseView, WorkspaceProof,
    WorkspaceProvider, WorkspacePurpose, WorkspaceRequest, WorkspaceStatus, WorkspaceTransition,
    WorkspaceView,
};

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Db(sqlx::Error),
    #[error(transparent)]
    Migration(#[from] sqlx::migrate::MigrateError),
    #[error(transparent)]
    Domain(#[from] openemployee_domain::Error),
    #[error("access denied")]
    Denied,
    #[error("mobile sign-in ended")]
    MobileSessionEnded,
    #[error("not found")]
    NotFound,
    #[error("model unavailable")]
    ModelUnavailable,
    #[error("{0}")]
    Conflict(&'static str),
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("private finding rejected: {0:?}")]
    Finding(FindingIssue),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        if error.as_database_error().and_then(|db| db.constraint()) == Some("swarm_token_limit") {
            return Self::Conflict("swarm token allowance exhausted or unknown");
        }
        if error.as_database_error().and_then(|db| db.constraint()) == Some("browser_handoff_fence")
        {
            return Self::Conflict("Finish or revoke the private browser handoff first");
        }
        search_timing::database_failure(&error);
        Self::Db(error)
    }
}

#[derive(Clone)]
pub struct Store {
    pool: PgPool,
}

impl Store {
    pub const DEFAULT_CONNECTIONS: u32 = 16;

    /// For trusted, in-process extensions that own their own tables.
    pub fn postgres(&self) -> &PgPool {
        &self.pool
    }

    fn pool_options() -> PgPoolOptions {
        PgPoolOptions::new()
            .max_connections(Self::DEFAULT_CONNECTIONS)
            // Replace SQLx's checkout ping, which can otherwise spend the
            // entire acquisition budget waiting on one stale idle socket.
            .test_before_acquire(false)
            .before_acquire(|connection, _| {
                Box::pin(async move {
                    search_timing::idle_ping_started();
                    let ping =
                        tokio::time::timeout(Duration::from_secs(2), connection.ping()).await;
                    search_timing::idle_ping_finished(matches!(ping, Ok(Ok(()))));
                    ping.map_err(|_| sqlx::Error::Io(std::io::ErrorKind::TimedOut.into()))??;
                    Ok(true)
                })
            })
    }

    pub async fn open(url: &str) -> Result<Self, Error> {
        Self::open_with_connections(url, Self::DEFAULT_CONNECTIONS).await
    }

    /// Set a per-process ceiling. Search budget admission is independent of
    /// the connection pool and still uses the same database-wide slots.
    pub async fn open_with_connections(url: &str, limit: u32) -> Result<Self, Error> {
        if !(Self::DEFAULT_CONNECTIONS..=64).contains(&limit) {
            return Err(Error::Invalid("database connection limit must be 16 to 64"));
        }
        let pool = Self::pool_options()
            .max_connections(limit)
            .connect(url)
            .await?;
        Self::from_pool(pool).await
    }

    pub async fn from_pool(pool: PgPool) -> Result<Self, Error> {
        // A startup racing an empty restore target must not initialize it
        // between the emptiness check and the durable marker. Use the same
        // database-local lock as the restore controller, through migration.
        let mut db = pool.acquire().await?;
        let key = Self::check_restored(&mut db).await?;
        let mut guard = PgAdvisoryLock::with_key(PgAdvisoryLockKey::BigInt(key))
            .acquire(db)
            .await?;
        Self::check_restored(&mut guard).await?;
        // SQLx's direct connection path keeps the startup future Send while
        // preserving the advisory lock on this exact connection.
        MIGRATOR.run_direct(None, &mut *guard, false).await?;
        guard.release_now().await?;
        Ok(Self { pool })
    }

    /// Check the durable restore boundary in the caller's database snapshot.
    /// Return the lock key used when startup also needs to run migrations.
    pub async fn check_restored(db: &mut PgConnection) -> Result<i64, Error> {
        let (incomplete, key): (bool, i64) = sqlx::query_as(
            "SELECT pg_catalog.to_regnamespace('openemployee_restore_incomplete') IS NOT NULL,
                    pg_catalog.hashtextextended('openemployee:restore',0)",
        )
        .fetch_one(db)
        .await?;
        if incomplete {
            return Err(Error::Conflict(
                "incomplete restore; retry the original verified backup in a fresh database with new paths",
            ));
        }
        Ok(key)
    }

    pub async fn ready(&self) -> Result<(), Error> {
        sqlx::query("select 1").execute(&self.pool).await?;
        Ok(())
    }
}
