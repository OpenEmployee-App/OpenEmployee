use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::integrations::{ArgType, Argument, Method, Operation, Segment, Verification};

pub mod calendar;
pub mod github;
pub mod gitlab_delivery;
pub mod issue_comment;
pub mod issue_create;
pub mod jira_comment;
pub mod jira_create;
pub mod jobs;
pub mod linear_comment;
pub mod linear_create;

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    MicrosoftGraph,
    GoogleGmail,
    GoogleCalendar,
    GoogleDrive,
    Slack,
    Teams,
    Linear,
    LinearIssuePublisher,
    LinearIssueCommenter,
    JiraCloud,
    JiraCloudIssueCommenter,
    JiraCloudIssuePublisher,
    JiraDataCenter,
    JiraDataCenterIssueCommenter,
    JiraDataCenterIssuePublisher,
    GithubIssues,
    GithubDelivery,
    GitlabDelivery,
    Zendesk,
    Freshdesk,
    Stripe,
    Quickbooks,
    Personio,
    Asana,
    Clickup,
    Confluence,
    Mediawiki,
    Notion,
    Airtable,
    Testrail,
    Gitlab,
    Kubernetes,
    Salesforce,
    Hubspot,
    Searxng,
    BraveSearch,
    PublicWeb,
}

impl Preset {
    pub const fn provider(self) -> &'static str {
        match self {
            Self::MicrosoftGraph => "microsoft.graph",
            Self::GoogleGmail => "google.gmail",
            Self::GoogleCalendar => "google.calendar",
            Self::GoogleDrive => "google.drive",
            Self::Slack => "slack",
            Self::Teams => "teams",
            Self::Linear | Self::LinearIssuePublisher | Self::LinearIssueCommenter => "linear",
            Self::JiraCloud | Self::JiraCloudIssuePublisher | Self::JiraCloudIssueCommenter => {
                "jira.cloud"
            }
            Self::JiraDataCenter
            | Self::JiraDataCenterIssuePublisher
            | Self::JiraDataCenterIssueCommenter => "jira.data_center",
            Self::GithubIssues => "github.issues",
            Self::GithubDelivery => github::PROVIDER,
            Self::GitlabDelivery => gitlab_delivery::PROVIDER,
            Self::Zendesk => jobs::ZENDESK,
            Self::Freshdesk => jobs::FRESHDESK,
            Self::Stripe => jobs::STRIPE,
            Self::Quickbooks => jobs::QUICKBOOKS,
            Self::Personio => jobs::PERSONIO,
            Self::Asana => jobs::ASANA,
            Self::Clickup => jobs::CLICKUP,
            Self::Confluence => jobs::CONFLUENCE,
            Self::Mediawiki => jobs::MEDIAWIKI,
            Self::Notion => jobs::NOTION,
            Self::Airtable => jobs::AIRTABLE,
            Self::Testrail => jobs::TESTRAIL,
            Self::Gitlab => jobs::GITLAB,
            Self::Kubernetes => jobs::KUBERNETES,
            Self::Salesforce => jobs::SALESFORCE,
            Self::Hubspot => jobs::HUBSPOT,
            Self::Searxng => "searxng",
            Self::BraveSearch => "brave.search",
            Self::PublicWeb => "public.web",
        }
    }

    pub const fn default_endpoint(self) -> Option<&'static str> {
        match self {
            Self::MicrosoftGraph | Self::Teams => Some("https://graph.microsoft.com/v1.0"),
            Self::GoogleGmail => Some("https://gmail.googleapis.com/gmail/v1"),
            Self::GoogleCalendar => Some("https://www.googleapis.com/calendar/v3"),
            Self::GoogleDrive => Some("https://www.googleapis.com/drive/v3"),
            Self::Slack => Some("https://slack.com/api"),
            Self::Linear | Self::LinearIssuePublisher | Self::LinearIssueCommenter => {
                Some("https://api.linear.app")
            }
            Self::Stripe => Some("https://api.stripe.com/v1"),
            Self::Personio => Some("https://api.personio.de/v2"),
            Self::Asana => Some("https://app.asana.com/api/1.0"),
            Self::Clickup => Some("https://api.clickup.com/api/v2"),
            Self::Gitlab => Some("https://gitlab.com/api/v4"),
            Self::Hubspot => Some("https://api.hubapi.com/crm/v3"),
            Self::BraveSearch => Some("https://api.search.brave.com"),
            // The public reader uses an approved URL argument, never an app endpoint.
            Self::PublicWeb => Some("https://public.invalid/"),
            Self::JiraCloud
            | Self::JiraCloudIssueCommenter
            | Self::JiraCloudIssuePublisher
            | Self::JiraDataCenter
            | Self::JiraDataCenterIssueCommenter
            | Self::JiraDataCenterIssuePublisher
            | Self::GithubIssues
            | Self::GithubDelivery
            | Self::GitlabDelivery
            | Self::Searxng
            | Self::Quickbooks
            | Self::Kubernetes
            | Self::Salesforce
            | Self::Testrail
            | Self::Zendesk
            | Self::Freshdesk => None,
            Self::Confluence | Self::Mediawiki => None,
            Self::Notion => Some("https://api.notion.com/v1"),
            Self::Airtable => Some("https://api.airtable.com/v0"),
        }
    }

    pub fn operations(self) -> Vec<Operation> {
        match self {
            Self::PublicWeb => {
                let mut op = read("web.read", &["page"], 1);
                op.arguments.insert(
                    "url".into(),
                    Argument {
                        kind: ArgType::Text,
                        required: true,
                        allowed: vec![],
                    },
                );
                vec![op]
            }
            Self::Searxng | Self::BraveSearch => {
                let managed = matches!(self, Self::BraveSearch);
                let mut op = if managed {
                    read("web.search", &["res", "v1", "web", "search"], 1)
                } else {
                    read("web.search", &["search"], 1)
                };
                op.arguments = BTreeMap::from([(
                    "query".into(),
                    Argument {
                        kind: ArgType::Text,
                        required: true,
                        allowed: vec![],
                    },
                )]);
                op.query = BTreeMap::from([("q".into(), "query".into())]);
                op.fixed_query = if managed {
                    BTreeMap::from([
                        ("count".into(), "8".into()),
                        ("text_decorations".into(), "false".into()),
                        ("safesearch".into(), "moderate".into()),
                    ])
                } else {
                    BTreeMap::from([
                        ("format".into(), "json".into()),
                        ("pageno".into(), "1".into()),
                    ])
                };
                vec![op]
            }
            Self::MicrosoftGraph => vec![
                calendar::graph_create(),
                calendar::graph_reschedule(),
                calendar::graph_responses(),
                calendar::graph_cancellation_status(),
                read("mail.message.read", &["me", "messages", ":resource"], 1),
                read("calendar.event.read", &["me", "events", ":resource"], 1),
                rename(
                    "calendar.event.rename",
                    Method::Patch,
                    &["me", "events", ":resource"],
                    json!({"subject":{"$arg":"title"}}),
                    "/subject",
                ),
                read(
                    "file.metadata.read",
                    &["me", "drive", "items", ":resource"],
                    1,
                ),
            ],
            Self::GoogleGmail => vec![read(
                "mail.message.read",
                &["users", "me", "messages", ":resource"],
                1,
            )],
            Self::GoogleCalendar => vec![
                calendar::google_create(),
                calendar::google_reschedule(),
                calendar::google_responses(),
                calendar::google_cancellation_status(),
                read(
                    "calendar.event.read",
                    &["calendars", "primary", "events", ":resource"],
                    1,
                ),
                rename(
                    "calendar.event.rename",
                    Method::Patch,
                    &["calendars", "primary", "events", ":resource"],
                    json!({"summary":{"$arg":"title"}}),
                    "/summary",
                ),
            ],
            Self::GoogleDrive => vec![read("file.metadata.read", &["files", ":resource"], 1)],
            Self::Slack => {
                let mut info = read("chat.channel.read", &["conversations.info"], 1);
                info.query = BTreeMap::from([("channel".into(), "$resource".into())]);
                vec![info]
            }
            // Resource is {team-id}/{channel-id}. The owning team is
            // part of the capability target instead of a model-supplied URL.
            Self::Teams => {
                let mut channel = read("chat.channel.read", &["teams"], 2);
                channel.path.extend([
                    Segment::ResourcePart { index: 0 },
                    Segment::Literal {
                        text: "channels".into(),
                    },
                    Segment::ResourcePart { index: 1 },
                ]);
                vec![channel]
            }
            Self::LinearIssuePublisher => vec![linear_issue_read(), linear_create::operation()],
            Self::LinearIssueCommenter => vec![linear_issue_read(), linear_comment::operation()],
            Self::Linear => {
                let mut op = rename(
                    "tracker.issue.rename",
                    Method::Post,
                    &["graphql"],
                    json!({
                        "query":"mutation OpenEmployeeRename($id: String!, $title: String!) { issueUpdate(id: $id, input: { title: $title }) { success issue { id identifier title } } }",
                        "variables":{"id":{"$resource":true},"title":{"$arg":"title"}}
                    }),
                    "/data/issueUpdate/issue/title",
                );
                op.verification = Verification::ResponseMatch {
                    receipt: "/data/issueUpdate/issue/id".into(),
                    pointer: "/data/issueUpdate/issue/title".into(),
                    argument: "title".into(),
                };
                vec![linear_issue_read(), op]
            }
            Self::JiraCloud => jira("3"),
            Self::JiraCloudIssueCommenter => vec![jira_read("3"), jira_comment::operation()],
            Self::JiraCloudIssuePublisher => vec![jira_create::operation()],
            Self::JiraDataCenter => jira("2"),
            Self::JiraDataCenterIssueCommenter => {
                vec![jira_read("2"), jira_comment::data_center_operation()]
            }
            Self::JiraDataCenterIssuePublisher => vec![
                jira_create::contracted(jira_create::DC_CAPABILITY)
                    .expect("built-in Data Center operation"),
            ],
            Self::Zendesk => jobs::zendesk(),
            Self::Freshdesk => jobs::freshdesk(),
            Self::Stripe => jobs::stripe(),
            Self::Quickbooks => jobs::quickbooks(),
            Self::Personio => jobs::personio(),
            Self::Asana => jobs::asana(),
            Self::Clickup => jobs::clickup(),
            Self::Confluence => jobs::confluence(),
            Self::Mediawiki => jobs::mediawiki(),
            Self::Notion => jobs::notion(),
            Self::Airtable => jobs::airtable(),
            Self::Testrail => jobs::testrail(),
            Self::Gitlab => jobs::gitlab(),
            Self::Kubernetes => jobs::kubernetes(),
            Self::Salesforce => jobs::salesforce(),
            Self::Hubspot => jobs::hubspot(),
            Self::GitlabDelivery => vec![read(
                "development.change.read",
                &["merge_requests", ":resource"],
                1,
            )],
            // Endpoint must point to the approved repository's REST prefix.
            Self::GithubDelivery => {
                vec![read("development.change.read", &["pulls", ":resource"], 1)]
            }
            Self::GithubIssues => vec![
                read("tracker.issue.read", &["issues", ":resource"], 1),
                rename(
                    "tracker.issue.rename",
                    Method::Patch,
                    &["issues", ":resource"],
                    json!({"title":{"$arg":"title"}}),
                    "/title",
                ),
                issue_comment::operation(),
                issue_create::operation(),
            ],
        }
    }
}

fn path(parts: &[&str]) -> Vec<Segment> {
    parts
        .iter()
        .map(|x| match *x {
            ":resource" => Segment::Resource,
            other => Segment::Literal { text: other.into() },
        })
        .collect()
}

fn read(capability: &str, parts: &[&str], resource_depth: usize) -> Operation {
    Operation {
        capability: capability.into(),
        method: Method::Get,
        path: path(parts),
        resource_depth: Some(resource_depth),
        arguments: BTreeMap::new(),
        body: BTreeMap::new(),
        query: BTreeMap::new(),
        fixed_query: BTreeMap::new(),
        mcp: None,
        idempotency_header: None,
        independent_patch: false,
        etag_argument: None,
        verification: Verification::Read,
    }
}

fn rename(
    capability: &str,
    method: Method,
    parts: &[&str],
    body: Value,
    pointer: &str,
) -> Operation {
    let mut op = read(capability, parts, 1);
    op.method = method;
    op.arguments = BTreeMap::from([(
        "title".into(),
        Argument {
            kind: ArgType::Text,
            required: true,
            allowed: vec![],
        },
    )]);
    op.body = body
        .as_object()
        .expect("static request body")
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    op.verification = Verification::Readback {
        path: path(parts),
        pointer: pointer.into(),
        argument: "title".into(),
    };
    op
}

pub fn linear_issue_read() -> Operation {
    let mut op = read("tracker.issue.read", &["graphql"], 1);
    op.method = Method::Post;
    op.body = BTreeMap::from([
        (
            "query".into(),
            json!(
                "query OpenEmployeeIssue($id: String!) { issue(id: $id) { id identifier title assignee { id } } }"
            ),
        ),
        ("variables".into(), json!({"id":{"$resource":true}})),
    ]);
    op
}

fn jira_read(version: &str) -> Operation {
    read(
        "tracker.issue.read",
        &["rest", "api", version, "issue", ":resource"],
        1,
    )
}

fn jira(version: &str) -> Vec<Operation> {
    let parts = ["rest", "api", version, "issue", ":resource"];
    vec![
        jira_read(version),
        rename(
            "tracker.issue.rename",
            Method::Put,
            &parts,
            json!({"fields":{"summary":{"$arg":"title"}}}),
            "/fields/summary",
        ),
    ]
}
