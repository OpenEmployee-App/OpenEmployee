#!/usr/bin/env python3
"""Check the pinned connector inventory and generate its operator matrix.

The default check is offline and uses only the standard library. This source
audit complements Rust protocol fixtures. It does not execute a provider call.
"""
import argparse
from collections import Counter, defaultdict
import csv
from functools import lru_cache
from hashlib import sha256
import json
from pathlib import Path
import re
import sys

SDK = Path(__file__).resolve().parent
ROOT = SDK.parents[1]
APP = ROOT / "crates/app"
SRC = SDK / "src"
PIN = "0895c97bbd34bc9cff0e647aa1b5d8216237d2ad"
ID_HASH = "35a3c019a323be772b14f9d51d7949e9887aae36ec8c8e09514bd809dadafaad"
METHODS = {"D": "discover", "S": "scan", "R": "read", "Q": "search"}
PUBLIC = {"wikipedia", "web", "google.sites"}
SDK_VERSION = 1
OUTCOMES = {"ok", "empty", "unsupported", "invalid_input", "denied", "missing", "cursor_expired",
            "throttled", "unavailable", "malformed", "response_too_large"}
SPECIAL = {
    "file": ("publish", ("upload(", "/publish", ".search_knowledge(", "403")),
}
NATIVE_TRANSPORTS = {
    "smb": ("handles", ("Scratch::new(", "share.fixture", "revoke_at.store(", "Error::Denied")),
    "web": ("HTTPS", ("tls_fixture::Server::start(", "server.accept(", "GET {path}", "changed.revision")),
    "google.sites": ("HTTPS", ("tls_fixture::Server::start(", "server.accept(", "GET {path}", "changed.revision")),
    "imap": ("IMAP/TLS", ("tls_fixture::Server::start(", "BODY.PEEK[]", "UIDVALIDITY", "serve(tls,")),
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


@lru_cache(maxsize=None)
def text(path):
    return path.read_text(encoding="utf-8")


def contracts():
    with (SDK / "coverage.tsv").open(encoding="utf-8", newline="") as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    require(all(None not in r and all(r.values()) for r in rows), "incomplete variant row")
    names = {r["provider"] for r in rows}
    require(len(rows) == len(names), "duplicate provider variant")
    ids = Counter(r["registry_id"] for r in rows if r["registry_id"] != "-")
    digest = sha256("\n".join(sorted(ids)).encode()).hexdigest()
    require(len(ids) == 60 and digest == ID_HASH, "pinned 60-source inventory changed")
    require({k for k, v in ids.items() if v > 1} == {"JIRA"} and ids["JIRA"] == 2,
            "only Jira Cloud and Data Center share a registry ID")
    require({r["provider"] for r in rows if r["registry_id"] == "-"} == {"onyx"},
            "Onyx must stay separate from native source counts")
    # Core exports intentionally omit private planning documents.
    plan = ROOT / "docs/knowledge-plan.md"
    if plan.exists():
        design = text(plan)
        groups = re.findall(r"^\|[^|]+\| (\d+) \| ([A-Z0-9_, ]+) \|$", design, re.M)
        entries = [i for _, group in groups for i in group.split(", ")]
        require(PIN in design and len(entries) == 60 and set(entries) == ids.keys()
                and all(int(n) == len(group.split(", ")) for n, group in groups),
                "approved source inventory and connector contract disagree")
    return rows


def catalog():
    raw = text(SRC / "catalog.rs")
    entries = {}
    # The manifests are data-only macro rows. Reject unrecognized shapes;
    # do not silently skip a new provider or default its access policy.
    for provider, block in re.findall(r'^    "([^"]+)" => \{\n(.*?)^    \},?', raw, re.M | re.S):
        require(provider not in entries, f"duplicate SDK manifest: {provider}")
        values = dict(re.findall(r'^\s*(\w+): "([^"\n]+)",$', block, re.M))
        registry = re.search(r'registry_id: (?:Some\("(\w+)"\)|None),', block)
        access = re.search(r'access: Access::(\w+),', block)
        ops = re.search(r'operations: &(\[[^]]+\]),', block)
        limits = dict(re.findall(r'(max_items|max_round_trips): (\d+)', block))
        require(registry and access and ops and len(limits) == 2
                and {"variant", "authorization", "collection", "synchronization"} <= values.keys(),
                f"incomplete manifest: {provider}")
        values.update({k: int(n) for k, n in limits.items()})
        require(all(int(n) > 0 for n in limits.values()), f"unbounded manifest: {provider}")
        values.update(sdk_version=SDK_VERSION, registry_id=registry[1] or "-", access=access[1],
                      operations=json.loads(ops[1]))
        entries[provider] = values
    require(len(entries) == len(re.findall(r'(?m)^\s*registry_id:\s*(?:Some|None)', raw)),
            "unparsed SDK manifest")
    return entries


def dispatch():
    lib = text(SRC / "lib.rs")
    require(f"pub const SDK_VERSION: u16 = {SDK_VERSION};" in lib, "review the new SDK contract")
    client, http = lib.split("impl HttpClient {", 1)
    routes = defaultdict(dict)
    for letter, operation in METHODS.items():
        signature = f"pub async fn {operation}("
        body = http.split(signature, 1)[1].split("\n    }", 1)[0]
        require("Error::Unsupported" in body, f"{operation}: expected deny-by-default dispatch")
        for names, module, function, args in re.findall(
            r'((?:"[a-z_.0-9]+"\s*\|?\s*)+)=>\s*\{?\s*(?:return )?(\w+)::(\w+)\(((?:[^()\n]|\(query\))*)\)\s*\.await\b',
            body,
        ):
            if function == "list":
                require(letter in "SQ" and ("Some(query)" if letter == "Q" else "None") in args,
                        f"{operation}: unexpected list mode in {module}")
            else:
                require(operation == function, f"{operation}: unexpected call to {module}::{function}")
            source = text(SRC / f"{module}.rs")
            require(f"mod {module};" in lib and f"async fn {function}(" in source,
                    f"missing implementation: {module}::{function}")
            for provider in re.findall(r'"([^"]+)"', names):
                require(letter not in routes[provider], f"duplicate dispatch: {provider}/{letter}")
                routes[provider][letter] = module
    for provider, backend in [("imap", "Imap"), ("smb", "Smb")]:
        require(f'"{provider}" => Backend::{backend}(' in client, f"unbound backend: {provider}")
        for letter in "DSR":
            operation = METHODS[letter]
            require(f"Backend::{backend}(c) => c.{operation}(" in client
                    and f"async fn {operation}(" in text(SRC / f"{provider}.rs"),
                    f"missing {provider} backend operation: {operation}")
            routes[provider][letter] = provider
    return routes


def reader_profiles():
    """Compare the application reader contract with the permissions shown at sign-in."""
    store = text(ROOT / "crates/store/src/knowledge/sources.rs")
    registration = text(APP / "src/knowledge/sources.rs")
    public_names = {json.dumps(name) for name in PUBLIC}
    for source, field, count in ((store, "provider", 1), (registration, "m.provider", 2)):
        groups = re.findall(rf"matches!\({re.escape(field)}, ([^)]*)\)", source)
        require(len(groups) == count and all({part.strip() for part in group.split("|")} == public_names
                                              for group in groups), "anonymous source policy changed")
    picker = text(APP / "assets/sources.js")
    hidden = re.search(r'credential\.hidden = [^;]+?(\[[^\]]+\])\.includes\(m\.provider\);', picker)
    require(hidden and set(json.loads(hidden[1])) == PUBLIC, "anonymous source picker policy changed")

    backend = text(APP / "src/knowledge/oauth_provider.rs")
    constants = dict(re.findall(r'^const (\w+): &str = "([^"]+)";$', backend, re.M))

    def literal(value):
        return json.loads(value) if value.startswith('"') else constants[value]

    rules = backend.split("fn required(", 1)[1].split("\n    }", 1)[0]
    scopes = {profile: [literal(s.strip()) for s in values.split(",")]
              for profile, values in re.findall(r'Self::(\w+) => &\[([^\]]+)\]', rules)}
    routes = re.findall(r'"([^"]+)" => \(Provider::(\w+), ([^)]+)\)', backend)
    profiles = {name: {"endpoint": literal(endpoint), "scopes": scopes[profile]}
                for name, profile, endpoint in routes}
    desk = text(APP / "assets/source-signin.js").split("const providers = new Map([", 1)[1].split("\n]);", 1)[0]
    shown = re.findall(r'\["([\w.]+)", \{[^}]+?scopes:(\[[^\]]+\])', desk)
    fixture = APP / "src/knowledge/oauth_provider/tests.rs"
    members = re.search(r'const ALL: \[&str; \d+\] = (\[[^\]]+\]);', text(fixture))
    endpoints = dict(re.findall(r'"([\w.]+)" => "(https://[^"]+)",', text(fixture)))
    require(members and len(routes) == len(profiles) == len(shown) == len(scopes) > 0
            and set(json.loads(members[1])) == profiles.keys()
            and endpoints == {name: info["endpoint"] for name, info in profiles.items()}
            and {name: json.loads(values) for name, values in shown}
            == {name: info["scopes"] for name, info in profiles.items()},
            "personal OAuth profiles, sign-in scopes and fixture endpoints differ")
    for name in ("request_pins_origin_callback_proof_and_minimal_scope",
                 "exchange_and_refresh_check_the_same_account_on_every_grant",
                 "refused_or_ambiguous_grants_never_issue_credentials_or_retry"):
        require("for name in ALL" in case(fixture, name), f"missing personal OAuth fixture: {name}")
    return profiles


def case(path, name):
    pattern = rf"^([ \t]*)(?:async )?fn {re.escape(name)}\s*\(.*?^\1\}}"
    source = text(path)
    match = re.search(pattern, source, re.S | re.M)
    require(match, f"missing fixture {path}:{name}")
    decorators = source[:match.start()].rstrip().rsplit("\n\n", 1)[-1]
    require(re.search(r"#\[(?:(?:tokio|sqlx)::)?test(?:\(|\])", decorators)
            and "assert" in match[0], f"not an asserted test: {path}:{name}")
    return match[0]


def fixture(row):
    provider = row["provider"]
    location, names = row["fixture"].split(":")
    positive = set()
    for name in names.split(","):
        body = case(SDK / location, name)
        if provider in SPECIAL:
            label, checks = SPECIAL[provider]
            require(row["exercises"] == label and all(k in body for k in checks),
                    f"{provider}: missing {label} evidence")
            continue
        construction = rf'\blet\s+(?:mut\s+)?\w+\s*=\s*Client::new\(\s*"{re.escape(provider)}"\s*,'
        shared = "Client::new(provider," in body and f'("{provider}",' in body
        markers = NATIVE_TRANSPORTS.get(provider, ("loopback", ("fixture(",)))[1]
        require((re.search(construction, body) or shared) and all(k in body for k in markers),
                f"{provider}: fixture does not exercise its own client")
        # Only claim successful calls. An expected denial or Unsupported
        # assertion is useful, but cannot stand in for positive retrieval.
        for letter, method in METHODS.items():
            if re.search(rf"\.{method}\s*\([^;]*?\)\s*\.await\s*\.(?:unwrap|expect|is_ok)\(", body):
                positive.add(letter)
    if provider not in SPECIAL:
        require(positive == set(row["exercises"]) == set(row["modes"])
                and positive.intersection("SRQ"), f"{provider}: fixture operation drift: {sorted(positive)}")
    return location, names.split(",")


def audit():
    rows, manifest, routes = contracts(), catalog(), dispatch()
    require(set(manifest) == set(routes) == {r["provider"] for r in rows if r["provider"] != "file"},
            "manifest, dispatch table and pinned variants differ")
    for row in rows:
        name = row["provider"]
        if name == "file":
            source = text(APP / "src/knowledge/files.rs")
            require(row["registry_id"] == "FILE" and row["modes"] == "publish"
                    and all(k in source for k in ("begin_file_review(", "publish_file_review(",
                                                    "discard_file_review(", "review_required")),
                    "FILE needs reviewed application ingestion")
            row.update(variant="Reviewed local upload", access="Local", operations=["publish"],
                       authorization="Authorized publisher; separate collection readers",
                       collection="Local collection ID", synchronization="Manual version publication")
        else:
            m = manifest[name]
            require(m["registry_id"] == row["registry_id"], f"{name}: wrong registry ID")
            transient = name in {"slack", "onyx"}
            require(m["access"] == ("Transient" if transient else "Revalidate"),
                    f"{name}: changed disclosure mode")
            required = row["modes"]
            require(sorted(m["operations"]) == sorted(METHODS[c] for c in required)
                    and set(routes[name]) == set(required)
                    and set(routes[name].values()) == {row["module"]}, f"{name}: changed operations or routing")
            require(("Q" in required and "S" not in required) if transient else "DSR" in required,
                    f"{name}: not a supported retrieval path")
            row.update(m)
        row["fixture_file"], row["fixture_cases"] = fixture(row)
    return rows


# A worker tool and a knowledge source have separate connection IDs, grants
# and credentials even when their upstream product is the same.
# (role, fixture, upstream access, evidence, exceptional admin operation)
JOBS = {
    "mediawiki": ("it-architect", "mediawiki_amends_one_reviewed_text_passage_and_proves_the_child_revision",
                  "Separate named OAuth editor on a verified conditional-update site",
                  "One reviewed plain-text substitution; current parent, author, body digest and edit marker", None),
    "testrail": ("quality-assurance", "testrail_records_an_independent_retest_of_the_approved_failed_build",
                 "Read-only Cloud account and API key on one project",
                 "Two closed runs, matching test definitions, exact defect, builds, latest results and distinct testers", None),
    "airtable": ("project-coordination", "airtable_records_a_reviewed_project_risk_with_one_verified_marker",
                 "One base; schema read and record read/write",
                 "Named risk and empty receipt cells, current actor, later edit and read marker", None),
    "notion": ("it-architect", "notion_reviews_one_existing_status_after_checking_bot_schema_and_page",
               "Internal bot; shared page and data source, read/update content",
               "Exact status transition, schema, source, bot and later page edit", None),
    "confluence": ("it-architect", "confluence_restores_only_its_own_confirmed_marker_after_owner_review",
                   "OAuth page read/write; current page and space access",
                   "One property, exact page digest and property version; owner-approved correction of acknowledged reviews only", None),
    "clickup": ("project-coordination", "clickup_checks_task_membership_and_reviewed_effort_before_each_write",
                "OAuth task read/edit and explicit members", "Workspace, List, sole owner, effort and later version",
                "Add a reviewed direct task member as owner"),
    "freshdesk": ("customer-support", "freshdesk_assigns_and_marks_pending_only_after_independent_reviews",
                  "API key, ticket view/edit and agent view", "Exact group, ticket, responder, status and later version",
                  "Reviewed assignment of an unassigned ticket"),
    "salesforce": ("sales-operations", "salesforce_verifies_owner_forecast_and_signed_order_handoff",
                   "Opportunity read/edit and approved owner transfer", "Exact ID, later version and approved field",
                   "Assign a named territory owner"),
    "hubspot": ("sales-operations", "hubspot_verifies_owner_forecast_and_signed_order_handoff",
                "crm.objects.deals.read + crm.objects.deals.write", "Exact deal, later version and approved field",
                "Assign a named territory owner"),
    "zendesk": ("customer-support", "zendesk_classification_checks_the_exact_version_and_minimizes_receipts",
                "Agent tickets:read; tickets:write for classification or reviewed reply, users:read for reply",
                "Status: repeated organization, ticket and version. Priority: later version. Reply: assigned agent, requester, latest public comment and attempt audit", None),
    "asana": ("project-coordination", "asana_assigns_only_an_approved_owner",
              "tasks:read + tasks:write", "Open ordinary task, exact assignee, later timestamp", None),
    "gitlab": ("software-developer", "gitlab_handoff_is_bound_to_project_issue_and_person",
               "Project api and assign rights; assignee_ids support", "Project, IID, global ID and sole owner", None),
    "quickbooks": ("billing", "invoice_annotation_is_sparse_and_versioned",
                   "Company accounting OAuth", "Invoice ID, later SyncToken, private reference", None),
    "stripe": ("billing", "payment_link_reconciles_by_id_amount_and_currency_without_repeating_a_write",
               "PaymentIntents read/write", "ID, received amount, currency, mode and metadata", None),
    "personio": ("operations", "onboarding_distinguishes_employment_from_person_and_limits_profile_change",
                 "persons read/write", "Active person, later timestamp, preferred name", "Preferred name only"),
    "kubernetes": ("site-reliability", "links_incident_with_conditional_metadata_patch_only",
                   "Scoped Deployment get/patch", "Namespace, name, UID, changed version and link",
                   "One incident annotation only"),
}

LIVE = {
    "web": "example.com: public page, poller, lookup and current revision",
    "wikipedia": "English Wikipedia: anonymous discovery, query and revision read",
}

# Named SQLx paths only. These are representative checks for a preset, not
# a claim that every capability or platform version has the same coverage.
JOB_CHECKS = {
    "mediawiki": {
        "denial": "mediawiki_edit_conflict_cannot_be_rescued_by_a_matching_page",
        "revocation": "mediawiki_revocation_during_preflight_stops_the_edit",
        "stale": "mediawiki_holds_a_changed_revision_before_dispatch",
        "partial": "mediawiki_partial_preflight_stops_the_edit",
        "throttle": "mediawiki_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "recovery": "mediawiki_reconciles_only_the_matching_editor_revision_and_marker",
        "interruption": "mediawiki_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "mediawiki_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
    "quickbooks": {
        "denial": "invoice_rejection_stops_before_an_unrelated_matching_note",
        "revocation": "invoice_revocation_after_dispatch_stops_before_readback",
        "stale": "invoice_annotation_preserves_existing_private_notes",
        "partial": "partial_invoice_preflight_cannot_authorize_an_annotation",
        "throttle": "invoice_rate_limit_never_triggers_an_automatic_resubmission",
        "recovery": "invoice_recovery_requires_complete_current_evidence_without_resubmission",
        "interruption": "quickbooks_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "quickbooks_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
    "personio": {
        "denial": "personio_refusal_cannot_be_overridden_by_matching_profile_data",
        "revocation": "personio_revocation_during_preflight_fences_dispatch",
        "stale": "personio_intervening_profile_edit_invalidates_review",
        "partial": "personio_hidden_preferred_name_cannot_authorize_overwrite",
        "throttle": "personio_lost_reply_waits_for_complete_evidence_once",
        "recovery": "personio_lost_reply_waits_for_complete_evidence_once",
        "interruption": "personio_reconciles_an_interrupted_profile_edit_only_once",
        "late_readback": "personio_lost_reply_waits_for_complete_evidence_once",
    },
    "gitlab": {
        "denial": "gitlab_denied_write_is_not_credited_or_repeated",
        "revocation": "gitlab_revocation_during_preflight_fences_dispatch",
        "stale": "gitlab_rejects_an_issue_replaced_after_review",
        "partial": "gitlab_lost_reply_waits_for_complete_evidence_once",
        "throttle": "gitlab_lost_reply_waits_for_complete_evidence_once",
        "recovery": "gitlab_lost_reply_waits_for_complete_evidence_once",
        "interruption": "gitlab_reconciles_an_interrupted_handoff_only_for_the_original_issue",
        "late_readback": "gitlab_lost_reply_waits_for_complete_evidence_once",
    },
    "asana": {
        "denial": "unapproved_asana_recipient_is_denied_before_dispatch",
        "revocation": "asana_revocation_during_preflight_fences_dispatch",
        "stale": "asana_does_not_take_over_a_new_assignment_after_review",
        "partial": "asana_lost_reply_waits_for_complete_evidence_once",
        "throttle": "asana_lost_reply_waits_for_complete_evidence_once",
        "recovery": "asana_lost_reply_waits_for_complete_evidence_once",
        "interruption": "asana_reconciles_an_interrupted_assignment_without_replacing_an_owner",
        "late_readback": "asana_lost_reply_waits_for_complete_evidence_once",
    },
    "kubernetes": {
        "denial": "deployment_annotation_denied_by_provider_stays_unverified",
        "revocation": "kubernetes_revocation_during_preflight_fences_dispatch",
        "stale": "concurrent_annotation_cannot_be_claimed_on_a_conflict",
        "partial": "kubernetes_lost_reply_waits_for_complete_evidence_once",
        "throttle": "deployment_annotation_is_not_repeated_after_rate_limiting",
        "recovery": "kubernetes_lost_reply_waits_for_complete_evidence_once",
        "interruption": "replacement_deployment_does_not_inherit_interrupted_annotation",
        "late_readback": "kubernetes_lost_reply_waits_for_complete_evidence_once",
    },
    "stripe": {
        "denial": "stripe_denied_write_is_not_credited_or_repeated",
        "revocation": "payment_reconciliation_stops_after_revocation",
        "stale": "payment_link_requires_the_exact_received_amount",
        "partial": "stripe_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "throttle": "stripe_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "recovery": "payment_link_reconciles_by_id_amount_and_currency_without_repeating_a_write",
        "interruption": "stripe_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "stripe_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
    "airtable": {
        "denial": "airtable_denial_cannot_be_replaced_by_a_coincidental_state",
        "revocation": "airtable_revocation_during_the_scoped_list_stops_the_patch",
        "stale": "airtable_intervening_record_edit_cancels_the_write",
        "partial": "airtable_ranged_record_cannot_authorize_patch",
        "throttle": "airtable_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "recovery": "airtable_reconciles_only_the_exact_marked_edit_without_repeating_the_patch",
        "interruption": "airtable_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "airtable_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
    "notion": {
        "denial": "notion_refusal_cannot_be_rescued_by_a_coincidental_page_state",
        "revocation": "notion_no_patch_after_connection_revocation_during_preflight",
        "stale": "notion_holds_a_changed_page_before_dispatch_even_with_the_same_status",
        "partial": "notion_ranged_schema_cannot_authorize_patch",
        "throttle": "notion_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "recovery": "notion_reconciles_only_a_later_exact_bot_edit_without_resubmission",
        "interruption": "notion_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "notion_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
    "confluence": {
        "denial": "confluence_correction_cannot_be_forged_or_triggered_by_cancellation",
        "revocation": "confluence_correction_stops_on_permission_loss_at_readback",
        "stale": "confluence_holds_changed_storage_even_if_page_number_is_reused",
        "partial": "confluence_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "throttle": "confluence_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "recovery": "confluence_correction_recovers_by_unique_marker_without_repeating_the_write",
        "interruption": "confluence_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "confluence_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
    "clickup": {
        "denial": "clickup_refuses_an_effort_level_outside_this_binding",
        "revocation": "clickup_membership_revocation_stops_reopening_the_task",
        "stale": "clickup_move_between_preflight_and_dispatch_requires_review",
        "partial": "clickup_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "throttle": "clickup_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "recovery": "clickup_reconciles_an_uncertain_estimate_without_resubmitting_it",
        "interruption": "clickup_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "clickup_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
    "freshdesk": {
        "denial": "freshdesk_refuses_to_contact_an_unapproved_responder",
        "revocation": "freshdesk_revocation_during_agent_lookup_stops_the_next_ticket_read",
        "stale": "freshdesk_no_pending_update_after_an_intervening_reassignment",
        "partial": "freshdesk_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "throttle": "freshdesk_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "recovery": "freshdesk_lost_response_reconciles_exact_ticket_once_without_a_repeat",
        "interruption": "freshdesk_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "freshdesk_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
    "salesforce": {
        "denial": "salesforce_denied_write_is_not_credited_or_repeated",
        "revocation": "revoked_during_preflight_cannot_reuse_prior_authority",
        "stale": "stale_salesforce_version_stops_before_dispatch",
        "partial": "salesforce_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "throttle": "salesforce_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "recovery": "salesforce_lost_reply_waits_for_complete_evidence_once",
        "interruption": "salesforce_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "salesforce_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
    "hubspot": {
        "denial": "hubspot_owner_outside_the_binding_never_reaches_the_provider",
        "revocation": "hubspot_revocation_during_preflight_fences_dispatch",
        "stale": "approval_expiring_during_preflight_stops_the_patch",
        "partial": "hubspot_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "throttle": "hubspot_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "recovery": "a_lost_hubspot_response_needs_exact_readback_and_never_a_second_patch",
        "interruption": "hubspot_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "hubspot_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
    "testrail": {
        "denial": "testrail_holds_on_refusal_reopening_or_revocation_mid_read",
        "revocation": "testrail_holds_on_refusal_reopening_or_revocation_mid_read",
        "stale": "testrail_rejects_old_attempts_unapproved_testers_and_mismatched_defects",
        "partial": "testrail_holds_on_partial_missing_or_changed_tests",
        "throttle": "testrail_holds_on_refusal_reopening_or_revocation_mid_read",
    },
    "zendesk": {
        "denial": "refusal::denied_write_cannot_be_claimed_from_another_actors_matching_state",
        "revocation": "zendesk_status::zendesk_stops_a_second_read_when_access_ends",
        "stale": "zendesk_never_overwrites_an_intervening_edit",
        "partial": "zendesk_status::zendesk_refuses_a_partial_record",
        "throttle": "zendesk_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "recovery": "zendesk_lost_reply_waits_for_complete_evidence_once",
        "interruption": "zendesk_interrupted_dispatch_rejects_late_and_partial_readbacks",
        "late_readback": "zendesk_interrupted_dispatch_rejects_late_and_partial_readbacks",
    },
}
JOB_KINDS = ("workflow", "denial", "revocation", "stale", "partial", "throttle", "recovery", "interruption",
             "late_readback")

# Check interruption separately for later stages. A verified assignment
# doesn't prove recovery of a later forecast, handoff or other effect.
FOLLOWUP_INTERRUPTION = {
    "zendesk": {"support.case.reply": "zendesk_reply::zendesk_interrupted_reply_never_reposts"},
    "clickup": {"project.task.estimate": "clickup_interrupted_estimate_requires_the_reviewed_assignee"},
    "confluence": {"knowledge.page.review.restore": "confluence_interrupted_restore_requires_its_own_marker"},
    "freshdesk": {"support.case.pending": "freshdesk_interrupted_pending_requires_the_reviewed_responder"},
    "hubspot": {
        "crm.forecast.update": "hubspot_interrupted_forecast_requires_a_new_version",
        "crm.order.handoff": "hubspot_interrupted_handoff_requires_a_new_version",
    },
    "salesforce": {
        "crm.forecast.update": "salesforce_interrupted_forecast_requires_a_new_version",
        "crm.order.handoff": "salesforce_interrupted_handoff_requires_a_new_version",
    },
}

# Explicitly reviewed first observations in the workflow fixtures. Do not
# infer a successful read from a write's preflight or its later readback.
WORKFLOW_READS = {
    "mediawiki": "knowledge.wiki.read",
    "airtable": "project.task.read",
    "asana": "project.task.read",
    "clickup": "project.task.read",
    "confluence": "knowledge.page.read",
    "freshdesk": "support.case.read",
    "gitlab": "development.issue.read",
    "hubspot": "crm.opportunity.read",
    "kubernetes": "reliability.deployment.read",
    "notion": "knowledge.page.read",
    "quickbooks": "accounting.invoice.read",
    "salesforce": "crm.opportunity.read",
    "stripe": "payment.intent.read",
    "testrail": "qa.retest.record",
    "zendesk": "support.case.read",
}
READ_RECOVERY = ("denial", "throttle", "partial", "mixed_error", "target", "ambiguous", "retry")
READ_KINDS = ("observation", *READ_RECOVERY, "stale", "revocation", "interruption")


def personio_checks(record, scenario):
    module = "personio_reads::"
    return {
        **dict.fromkeys(("observation", *READ_RECOVERY), module + scenario),
        "stale": f"{module}{record}_stale_worker_read",
        "revocation": f"{module}{record}_read_withholds_a_reply_after_revocation",
        "interruption": f"{module}interrupted_{record}_read_never_invents_a_receipt",
    }


READ_CASES = {
    ("personio", "hr.profile.read"): personio_checks(
        "profile", "profile_read_retries_only_after_review_and_requires_one_person"),
    ("personio", "hr.employment.read"): personio_checks(
        "employment", "employment_read_retries_only_after_review_and_requires_both_ids"),
    ("quickbooks", "accounting.invoice.read"): {
        "revocation": "invoice_permission_lost_during_read_prevents_a_receipt",
    },
    ("testrail", "qa.retest.record"): {
        "target": "testrail_holds_on_wrong_identity_status_scope_or_open_runs",
        "stale": "testrail_rejects_old_attempts_unapproved_testers_and_mismatched_defects",
        "partial": "testrail_ranged_states_cannot_verify_a_retest",
        "retry": "testrail_holds_on_partial_missing_or_changed_tests",
        **dict.fromkeys(("denial", "throttle", "revocation"),
                        "testrail_holds_on_refusal_reopening_or_revocation_mid_read"),
    },
    ("zendesk", "support.case.status"): {
        **dict.fromkeys(READ_RECOVERY, "zendesk_status::zendesk_status_recovers_worker_read_after_review"),
        "observation": "zendesk_status::zendesk_observes_solved_then_closed_without_customer_confirmation",
        "interruption": "zendesk_status::zendesk_status_interrupted_worker_read",
        "target": "zendesk_status::zendesk_refuses_a_different_organization",
        "stale": "zendesk_status::zendesk_rejects_version_drift_even_with_the_same_status",
        "partial": "zendesk_status::zendesk_refuses_a_partial_record",
        "ambiguous": "zendesk_status::zendesk_refuses_duplicate_status_keys",
        "revocation": "zendesk_status::zendesk_withholds_an_inflight_read_when_access_ends",
    },
}

PUBLIC_METHODS = {
    # Reading the local index after an example.com scan was not web.search.
    "web": {"discover", "scan", "read"},
    "wikipedia": {"discover", "search", "read"},
}


def reader_authentication():
    """Describe the app binding, which can be narrower than SDK input."""
    transport = text(SRC / "transport.rs").split("pub(super) fn endpoint(", 1)[0]
    methods = {
        "No upstream credential": PUBLIC,
        "S3 Signature V4": {"s3", "oci.storage", "r2"},
        "HTTP Basic": {"zulip", "gong", "testrail", "guru", "highspot", "freshdesk"},
        "Token": {"bookstack"},
        "Bot": {"discord"},
        "Raw authorization header": {"slab"},
        "API username and key headers": {"discourse"},
        "api_token header": {"document360"},
        "rest-api-key header": {"axero"},
        "xf-api-key header": {"xenforo"},
    }
    labels = {name: label for label, providers in methods.items() for name in providers}
    # Require review when a provider stops using the default bearer path.
    names = set(re.findall(r'provider == "([a-z0-9_.]+)"', transport))
    branches = re.findall(r'matches!\(provider, ([^)]+)\)', transport)
    branches.extend(re.findall(r'^\s*((?:"[\w.]+"\s*\|?\s*)+) =>', transport, re.M))
    names.update(name for branch in branches for name in re.findall(r'"([\w.]+)"', branch))
    require(names == labels.keys() and 'format!("Bearer {credential}")' in transport,
            "review changed reader authentication routes")
    labels.update(file="Local collection grant", imap="IMAP LOGIN over TLS",
                  smb="Operator binding key for a read-only SMB mount")
    return labels


def prerequisites(row, authentication):
    name = row["provider"]
    if name == "file":
        return {
            "authentication": authentication[name], "permission_source": "Local collection grants",
            "region": "Local extraction host", "provider_quota": "not_applicable",
            "volume_cost": "Check /api/v1/knowledge/files for formats and the per-file limit",
            "scope_preview": "Review the staged extraction before publication",
            "storage": "Published extraction only; no original retained by import",
            "provider_eligibility": "not_applicable", "qualified_vendor_versions": [],
            "deployment": "Isolated document reader; the acceptance test needs Linux namespaces and Bubblewrap",
        }
    if name in PUBLIC:
        authority = "Local grant and fresh anonymous read at the approved origin"
    elif name == "smb":
        authority = "Local grant and current access of the dedicated share account"
    elif name == "discord":
        authority = "Local grant and bound bot's channel access, not employee membership"
    elif row["live_only"]:
        authority = "Local grant and current request under the bound reader"
    else:
        authority = "Local grant and matching current item under the bound reader, not the index account"
    region = {
        "s3": "Confirm bucket endpoint and signing region",
        "oci.storage": "Confirm regional compatibility endpoint and signing region",
        "r2": "Signing region auto; verify storage location separately",
        "smb": "Confirm the operator's share location and Linux mount",
        "lumapps": "Confirm the customer's API cell and locale",
        "imap": "Confirm the mailbox host and TLS trust on port 993",
    }.get(name, "Confirm the approved origin and data location; no region qualified")
    if row["live_only"]:
        storage = "Request only; never index or persist returned content"
        volume = "No index; confirm per-query cost and limits with the provider"
    else:
        storage = "Index selected scope only if permitted; recheck before disclosure"
        volume = "No full volume or cost estimate; sample the authorized scope before indexing"
    preview = ("Inspect one discovery page; not an object count or ACL snapshot"
               if "discover" in row["operations"] else "Select an existing document set; no SDK discovery")
    return {
        "authentication": authentication.get(name, "Bearer"),
        "permission_source": authority, "region": region,
        "provider_quota": "unverified", "volume_cost": volume,
        "scope_preview": preview, "storage": storage,
        "provider_eligibility": "unverified", "qualified_vendor_versions": [],
        "deployment": row["endpoint"],
    }


def business_actions():
    src = ROOT / "crates/domain/src"
    definitions = text(src / "presets/jobs.rs")
    presets = text(src / "presets.rs")
    declared = set(re.findall(r"pub\(super\) fn (\w+)\(\) -> Vec<Operation>", definitions))
    require(declared == JOBS.keys() == JOB_CHECKS.keys(), "review changed business system inventory")
    result = {}
    for name, (role, evidence, credential, proof, admin) in JOBS.items():
        body = definitions.split(f"fn {name}()", 1)[1].split("\n}", 1)[0]
        if name == "zendesk":
            definition = text(src / "presets/jobs/zendesk_reply.rs")
            require('pub const REPLY: &str = "support.case.reply";' in definition, "review reply contract")
            body = body.replace("zendesk_reply::REPLY", '"support.case.reply"')
        reads = re.findall(r'\bread\(\s*"([^"]+)"', body)
        writes = re.findall(r'\bchange\(\s*&\w+,\s*"([^"]+)"', body)
        crm = name in {"salesforce", "hubspot"}
        if crm:
            contract = (reads == ["crm.opportunity.read"] and
                        writes == ["crm.opportunity.assign", "crm.forecast.update", "crm.order.handoff"])
        elif name == "testrail":
            contract = reads == ["qa.retest.record"] and not writes
        elif name == "clickup":
            contract = (reads == ["project.task.read"] and
                        writes == ["project.task.assign", "project.task.estimate"])
        elif name == "freshdesk":
            contract = (reads == ["support.case.read"] and
                        writes == ["support.case.assign", "support.case.pending"])
        elif name == "zendesk":
            contract = (reads == ["support.case.read", "support.case.status"] and
                        writes == ["support.case.classify", "support.case.reply"])
        elif name == "confluence":
            contract = (reads == ["knowledge.page.read"] and
                        writes == ["knowledge.page.review", "knowledge.page.review.restore"])
        else:
            contract = reads and len(writes) == 1
        require(contract and f"=> jobs::{name}()" in presets,
                f"{name}: incomplete read/write contract")
        module = "crm" if crm else name
        file = "execute/jobs/tests.rs" if name == "zendesk" else f"execute/jobs/tests/{module}.rs"
        path = APP / "src" / file
        pack = json.loads(text(ROOT / f"fixtures/roles/{role}.json"))
        for op in reads + writes:
            require(op in pack["capabilities"] and f'"{op}"' in text(path),
                    f"{name}: missing {op} in reference role or broker scenario")
        result[name] = dict(preset=name, role=role, reads=reads, writes=writes,
                            credential=credential, proof=proof, admin=admin,
                            fixture_file=file, fixture_cases=[evidence])
        cases = {"workflow": evidence, **JOB_CHECKS[name]}
        require(cases.keys() <= set(JOB_KINDS), f"{name}: unknown job check")
        result[name]["broker_checks"] = {
            kind: broker_case(file, ref) for kind, ref in cases.items()
        }
        extra = FOLLOWUP_INTERRUPTION.get(name, {})
        require(set(writes[1:]) == extra.keys(), f"{name}: review secondary interruption cases")
        result[name]["write_interruptions"] = {
            action: broker_case(file, extra[action] if i else cases["interruption"])
            for i, action in enumerate(writes)
        }
        require(len(set(result[name]["write_interruptions"].values())) == len(writes),
                f"{name}: a write needs its own interrupted-dispatch case")
        if name == "zendesk":
            faults = write_faults(name, file, writes[:1])
            faults.update(write_faults(name, "execute/jobs/tests/zendesk_reply.rs", writes[1:]))
            result[name]["write_faults"] = faults
        else:
            result[name]["write_faults"] = write_faults(name, file, writes)
        worker_reads = {}
        for action in reads:
            refs = dict(READ_CASES.get((name, action), {}))
            if WORKFLOW_READS.get(name) == action:
                for kind in READ_RECOVERY:
                    refs.setdefault(kind, f"{name}_recovers_worker_read_after_review")
                refs["observation"] = evidence
                refs["interruption"] = f"{name}_interrupted_worker_read"
                refs.setdefault("stale", f"{name}_stale_worker_read")
                refs.setdefault("revocation", f"{name}_withdrawal_during_worker_read")
            require(refs.keys() == set(READ_KINDS),
                    f"{name}: review worker read {action}")
            worker_reads[action] = {kind: broker_case(file, ref) for kind, ref in refs.items()}
        for kind in READ_KINDS:
            require(len({refs[kind] for refs in worker_reads.values()}) == len(reads),
                    f"{name}: each read needs a distinct {kind} case")
        if writes:
            # Employment and retest reads have
            # no paired write to the same resource in their preset.
            paired = "hr.profile.read" if name == "personio" else WORKFLOW_READS.get(name)
            require(paired in worker_reads, f"{name}: review read after an edit")
            worker_reads[paired]["after_edit"] = broker_case(file, f"{name}_rejects_old_replica_after_write")
            if name == "zendesk":
                worker_reads["support.case.status"]["after_edit"] = broker_case(
                    file, "zendesk_reply::zendesk_status_rejects_old_replica_after_reply")
        result[name]["worker_reads"] = worker_reads
    require(all(job in result and read in result[job]["reads"]
                for job, read in (*WORKFLOW_READS.items(), *READ_CASES)),
            "review removed worker read cases")
    return result


def write_faults(provider, file, writes):
    """Match an exact typed capability, including later edits on the same route."""
    fixtures = re.findall(r'^write_faults!\(\s*(\w+),\s*"([^"]+)",\s*\|pool\|',
                          text(APP / "src" / file), re.M)
    module = Path(file).stem
    prefix = "execute::jobs::tests::" + ("" if module == "tests" else module + "::")
    if module == "crm":
        fixtures = [(case, op) for case, op in fixtures if case.startswith(f"write_{provider}_")]
    require(len(fixtures) == len(writes) and {op for _, op in fixtures} == set(writes),
            f"{provider}: each write needs its own fault fixture")
    return {op: {"preflight": prefix + case + "::refused_preflight",
                 "denial": prefix + case + "::denied_write",
                 "throttle": prefix + case + "::throttled_write",
                 "revocation": prefix + case + "::withdrawn_after_write",
                 "confirmation": prefix + case + "::refused_confirmation"}
            for case, op in fixtures}


def broker_case(file, reference):
    module, _, function = reference.rpartition("::")
    if module:
        file = f"execute/jobs/tests/{module}.rs"
    elif file != "execute/jobs/tests.rs":
        module = Path(file).stem
    path = APP / "src" / file
    require(re.search(r'#\[sqlx::test\([^\n]+\)\]\n(?:#\[ignore[^\n]+\]\n)?'
                      rf'async fn {re.escape(function)}\(', text(path)),
            f"expected SQLx job fixture: {file}:{function}")
    parts = ["execute", "jobs", "tests"]
    if module:
        parts.append(module)
    return "::".join([*parts, function])


def operational_paths():
    work = business_actions()
    work["zendesk"].update(
        caveat="Classification and stale edit",
        review="A reviewer may pair the latest verified status with a separate dedicated Inbox reply. "
               "A separate public reply requires customer and posting scope. No automatic closure.",
        additional_fixtures={
            "execute/jobs/tests/zendesk_status.rs": ("Status", [
                "zendesk_observes_solved_then_closed_without_customer_confirmation",
            ]),
            "execute/jobs/tests/zendesk_reply.rs": ("Public reply", [
                "zendesk_replies_once_with_trusted_public_receipt",
                "zendesk_reply_checks_the_audit_author_customer_and_original_body",
            ]),
        },
    )
    work["zendesk"]["fixture_cases"].append("zendesk_never_overwrites_an_intervening_edit")
    workplace = "identical_role_versions_run_on_both_workplace_stacks_and_four_trackers"
    stack = "execute/workplace.rs"
    for name in ("jira.cloud", "jira.data_center", "linear", "github.issues"):
        github = name == "github.issues"
        event = "poll linked issues" if name == "jira.data_center" else "signed refresh + poll linked issues"
        work[name] = dict(
            preset=name.replace(".", "_"), reads=["tracker.issue.read"], writes=["tracker.issue.rename"],
            events=event, credential="Issue read + edit scope",
            proof=("GraphQL success, target and title" if name == "linear" else
                   "Repository, issue number and title read-back" if github else "Title read-back"),
            fixture_file=stack, fixture_cases=[workplace],
            caveat="Scripted rename and reconciliation" if github else "Scripted rename",
        )
    work["github.issues"].update(
        writes=["tracker.issue.rename", "tracker.issue.comment", "tracker.issue.create"],
        credential="Issues read/write; repository metadata and posting user identity for publication",
        proof="Exact issue read-back; reviewed creation and comment also check author and delivery reference",
        additional_fixtures={
            "execute/jobs/tests/issue_publication.rs": ("Comment", [
                "publishes_only_the_reviewed_comment_and_minimizes_the_receipt",
                "replacing_the_connection_does_not_restore_a_published_comment_slot",
            ]),
            "execute/jobs/tests/issue_creation.rs": ("Creation", [
                "publishes_once_with_exact_review_and_no_assignment_transfer",
                "large_repo_recovery_uses_only_a_complete_creator_window_and_an_exact_read",
                "a_decline_racing_approval_applies_only_to_the_unposted_issue",
            ]),
        },
    )
    work["github.delivery"] = dict(
        preset="github_delivery", reads=["development.change.read"],
        credential="One repository: PR, contents, rules, Actions, checks and statuses",
        proof="Pinned head, workflow, trusted checks, reviews and reachable merge",
        fixture_file="execute/jobs/tests/github_delivery.rs",
        fixture_cases=["github_delivery_requires_current_reviews_ci_and_a_reachable_merge",
                       "github_delivery_denies_partial_pages_changed_pulls_and_revocation"],
        caveat="Read only; human merge",
    )
    work["gitlab.delivery"] = dict(
        preset="gitlab_delivery", reads=["development.change.read"],
        credential="One project: MR, repository, approvals, discussions, pipelines, CI lint and jobs",
        proof="Source tree, pinned CI file, runner and status IDs, current approvals and merge base",
        fixture_file="execute/jobs/tests/gitlab_delivery.rs",
        fixture_cases=["gitlab_delivery_checks_each_job_approval_discussion_and_target_revision",
                       "gitlab_delivery_holds_on_untrusted_configuration_partial_or_changed_evidence"],
        caveat="Read only; human merge",
    )
    for name in ("google.gmail", "microsoft.graph"):
        work[name] = dict(preset=name.replace(".", "_"), reads=["mail.message.read"],
                          intake="Dedicated Inbox", events="Gmail history" if name == "google.gmail" else "Graph delta",
                          credential="Delegated mailbox read", proof="Deduplicated cursor + item ID",
                          fixture_file="execute/mail/tests.rs",
                          fixture_cases=["mailbox_readers_resume_on_both_stacks_and_fence_revocation"])
    for name, preset in (("google.calendar", "google_calendar"), ("graph.calendar", "microsoft_graph")):
        work[name] = dict(preset=preset, reads=["calendar.event.read", "calendar.event.responses", "calendar.event.cancellation_status"], writes=["calendar.event.rename"],
                          credential="Delegated event read/write", proof="Event title read-back",
                          fixture_file=stack, fixture_cases=[workplace])
    work["google.calendar"].update(
        writes=["calendar.event.rename", "calendar.event.create", "calendar.event.reschedule"],
        credential="Primary calendar and owned event read; scheduling also needs event write and guest free/busy",
        proof="Private organizer RSVP and cancellation status; title, guests, times, zone, marker and conditional version for moves",
        fixture_file="execute/jobs/tests/calendar.rs",
        fixture_cases=["calendar_creates_one_reviewed_invitation_and_verifies_the_provider",
                       "calendar_lost_reply_and_mismatched_proof_never_resend",
                       "calendar_does_not_invite_over_a_conflict",
                       "calendar_refuses_an_unlisted_extra_guest",
                       "calendar_moves_a_verified_event_once_and_supersedes_the_previous_promise",
                       "calendar_shared_account_does_not_make_another_seat_the_organizer",
                       "calendar_unversioned_creation_is_still_proof_but_cannot_be_moved",
                       "calendar_moves_require_the_exact_persisted_proof_before_review",
                       "calendar_refuses_changed_guest_or_version_busy_slot_and_revoked_connection",
                       "calendar_condition_failure_does_not_replace_the_promise",
                       "calendar_lost_move_recovers_by_exact_readback_without_resending",
                       "calendar_reads_mixed_replies_without_inviting_or_sharing_guest_comments",
                       "calendar_replies_require_current_unmodified_invitation_and_complete_organizer_copy",
                       "calendar_responses_and_report_require_a_reviewer_and_current_scoped_access",
                       "calendar_guest_reply_cannot_be_used_to_move_a_meeting_or_inherit_a_prior_invitation",
                       "calendar_status_verifies_the_organizer_copy_without_changing_the_promise",
                       "calendar_status_never_infers_cancellation_from_absence_or_a_sparse_record",
                       "calendar_status_requires_the_original_seat_receipt_and_linked_commitment"],
        caveat="No cancellation writes or inference from absence; title rename in workplace matrix",
    )
    work["graph.calendar"].update(
        writes=["calendar.event.rename", "calendar.event.create", "calendar.event.reschedule"],
        credential="Delegated work account, Calendars.Read for RSVP and status; scheduling needs Calendars.ReadWrite and User.Read",
        proof="Private organizer RSVP and cancellation status; guests, times, immutable ID, transaction ID, marker and change key for moves",
        fixture_file="execute/jobs/tests/calendar/graph.rs",
        fixture_cases=["graph_invitation_checks_primary_calendar_and_reads_the_exact_immutable_event",
                       "graph_lost_response_reconciles_exactly_one_approved_event_without_reposting",
                       "graph_conflict_stops_the_invitation", "graph_wrong_owner_cannot_create_an_event",
                       "graph_rejects_ambiguous_wall_clock_before_review",
                       "graph_reschedules_the_immutable_event_with_a_new_attempt",
                       "graph_moves_refuse_stale_contact_version_conflict_or_revocation",
                       "graph_reconciles_a_lost_move_only_with_two_fresh_versions_and_the_exact_marker",
                       "graph_reads_only_the_current_invitation_and_normalizes_organizer_replies",
                       "graph_withholds_unverifiable_hidden_or_revoked_guest_responses",
                       "graph_status_checks_only_the_current_invitation_and_never_authorizes_a_move",
                       "graph_status_requires_visible_complete_evidence_and_two_consistent_versions"],
        caveat="No cancellation writes; moves require tenant verification of conditional updates; title rename in workplace matrix",
    )
    for name, preset in (("google.drive", "google_drive"), ("onedrive", "microsoft_graph")):
        work[name] = dict(preset=preset, reads=["file.metadata.read"],
                          credential="Delegated file metadata read", proof="Provider metadata",
                          fixture_file=stack, fixture_cases=[workplace])
    work["web"] = dict(preset="public_web", reads=["web.read"],
                       credential="No credential; exact approved public hostname",
                       proof="Inert page projection after egress review",
                       fixture_file="execute/web.rs",
                       fixture_cases=["public_reader_requires_scoped_approval_after_egress_filter",
                                      "public_read_projects_inert_bounded_evidence"])
    work["slack"] = dict(preset="slack", reads=["chat.channel.read"], intake="Mapped signed mentions",
                         events="Verified employee callbacks", delivery="Private reviewed result and approved cards",
                         credential="App signatures, metadata and DM scopes", proof="Rechecked audience + message ID",
                         fixture_file="slack.rs", fixture_cases=["signed_slack_approval_is_private_current_and_exact",
                                                              "reviewed_result_goes_only_to_verified_requester_dm"])
    work["teams"] = dict(preset="teams", reads=["chat.channel.read"], intake="Mapped signed activities",
                         events="Verified employee callbacks", delivery="Bound private reviewed result and cards",
                         credential="Bot tenant + separate Graph route", proof="Rechecked chat members + message ID",
                         fixture_file="teams_delivery.rs",
                         fixture_cases=["reviewed_teams_result_checks_current_private_audience_and_does_not_repeat"])
    presets = text(ROOT / "crates/domain/src/presets.rs") + text(ROOT / "crates/domain/src/presets/calendar.rs")
    for module in ("issue_comment", "issue_create"):
        require(f"{module}::operation()" in presets, f"missing GitHub operation: {module}")
        presets += text(ROOT / f"crates/domain/src/presets/{module}.rs")
    for name, item in work.items():
        for test in item["fixture_cases"]:
            case(APP / "src" / item["fixture_file"], test)
        for source, (_, cases) in item.get("additional_fixtures", {}).items():
            for test in cases:
                case(APP / "src" / source, test)
        if name in JOBS:
            continue
        for capability in item.get("reads", []) + item.get("writes", []):
            require(f'"{capability}"' in presets, f"{name}: missing workplace operation {capability}")
    # This test delegates its assertions to the shared tracker cycle.
    require(re.search(r"async fn github_tracker_uses_issue_number_and_exact_assignee\([^)]*\)\s*\{\s*"
                      r"tracker_cycle\(pool, openemployee_domain::presets::Preset::GithubIssues\)\.await;",
                      text(APP / "src/execute/tests.rs")), "missing GitHub tracker scenario")
    case(APP / "src/teams.rs", "signed_teams_event_needs_the_configured_bot_tenant_and_requester")
    return work


INTRO = """
# Connector setup and evidence

Generated by `python3 -B crates/connectors/coverage.py --write`. See the
[reviewed expectations](coverage.tsv) and [setup details](README.md).

The [pinned registry](https://github.com/onyx-dot-app/onyx/blob/{pin}/backend/onyx/connectors/registry.py)
contains **{inv[pinned_ids]} native IDs**. The setup matrix has **{inv[source_rows]} rows**.
On Linux the SDK covers {inv[native_sdk_ids]} native IDs through
{inv[native_sdk_variants]} variants: Jira Cloud and Data Center share one ID.
FILE uses reviewed local publication. Optional Onyx adds no native coverage.
The SDK supports scans for **{scan}**,
and provider-side search for **{query}**. These are narrow object types,
not general vendor certification. Named SDK fixtures contain success
assertions for every declared method on **{complete} of {inv[native_sdk_variants]} native SDK variants**.
The gate requires **{inv[named_sdk_cases]} named SDK cases** across native and optional
variants. Cases can cover several providers, or one provider can need several
cases. Native contracts require {inv[native_method_pairs][supported]} nonempty
provider/method results and {inv[native_method_pairs][unsupported]} explicit refusals.
Run the [transcript check](README.md) to verify execution separately.
Use `python3 -B crates/connectors/coverage.py --provider jira.cloud` to
inspect one exact variant, including its separate work grants. Add
`--sdk-log PATH` to see observed outcomes for each method. Use
`--method scan` to compare a single operation across the SDK. An unsupported
method, an unverified live operation and a local fixture success are distinct.

## Configure a source

A company admin registers the provider and approved base at
`POST /api/v1/knowledge/sources`. Bases below are HTTPS unless noted.
Use an independent index credential only when synchronization is supported.
For authenticated reads the verified employee binds their own unexpired
identity at `/sources/{{connection}}/bind` under the same API prefix.
An admin can bind a worker identity; that does not imply personal consent.

The source owner uses `/sources/{{connection}}/fetch` to discover candidate
collections where supported. Select the exact collection at
`/sources/{{connection}}/select`, assign readers and opt into synchronization
only where needed. The knowledge poller reconciles selected scans. The index
supplies candidate IDs; current reads still require the reader's effective
identity, grant and matching revision. Discovery is not a complete inventory
or an ACL snapshot. FILE instead uses `/collections/{{id}}/files` and a
separate publication decision. Never use an index token as a reader identity.

## Read access and limits
"""

SYNC = """
## Reader setup and synchronization

The [SDK v{version} manifests](src/catalog.rs) declare item and round-trip
budgets. These are adapter limits, not measured traffic, provider quotas,
collection size or a cost estimate. A specific operation may return fewer
items (e.g. IMAP scans at most four messages). Check regional availability,
API versions and distribution rights with the provider before deployment.
The `--provider` report includes the binding mechanism, permission source,
location and volume checks for each row. JSON keeps these in `prerequisites`.
A selected collection is not a volume or cost forecast. For an unverified
installation, record the deployed edition, region, effective account,
allowed retention, provider limits and an authorized sample measurement
before estimating import size. No fixture marks these prerequisites met.

**Public** means no upstream credential; local grants still apply.
**Credential** means a manually bound reader identity. A synchronized
private source also needs a separate index credential. The index never
grants read access. Only the following profiles offer renewable personal
sign-in when configured. The [reader fixtures](../app/src/knowledge/oauth_provider/tests.rs)
cover account and scope checks separately from SDK retrieval.
"""

EVIDENCE = """
## Retrieval, intake and effects

D = discover, S = scan, R = individual read, Q = provider-side search.
The fixture column links to success assertions in the named Rust cases.
The static audit cannot distinguish an empty page or a call on a different
client. The executed check requires a nonempty result for each declared
method on the matching provider, and an explicit Unsupported result for
each omitted method. Neither proves complete synchronization or an upstream
permission audit. Exact test names are in
[coverage.tsv](coverage.tsv). A dash means no built-in path or no recorded
evidence in that column. No authenticated live tenant has been qualified.

- **Recheck:** synchronized candidates require a fresh, matching read.
- **Live only:** request-scoped results; never index or persist them.
- **Review:** staged extraction must be approved before publication.
- **HTTPS:** real loopback TLS exchange with an ephemeral certificate. DNS
  resolution and live vendor routing are outside this fixture.
- **handles:** SDK calls use real Linux file handles, operator bindings and
  mount IDs with synthetic CIFS flags and mountinfo, not a remote share.
- **IMAP/TLS:** loopback TLS with a per-test certificate, scripted mailbox and UID reset.
- **publish:** separate feature-gated FILE acceptance. Local upload, review and search were exercised; no external account.

Public checks recorded on 2026-12-12 used only anonymous English Wikipedia
and example.com. See [the smoke programs](examples/). They do not qualify
private sites, OAuth, other languages, media or complete jobs.
"""

WORK = """
## Separate work connections

The following operations use [workplace bindings](../../deploy/connectors.md)
or [scoped job actions](../../deploy/job-actions.md). Bind each read and
write separately. An administrator approves the connection and grants;
that setup is not permission to administer the vendor. Each effect remains
subject to current role, grant, mode and review. Linked-issue notifications
and polling refresh existing tasks only. Intake creates new work only
through separately enabled mailbox or verified chat paths.

The table includes [GitHub and GitLab delivery verification](../../deploy/github-delivery.md),
calendar paths and four additional job systems outside
the native denominator. Fixture links identify representative scenarios,
not a claim that every operation in the row ran. All writes here have
local evidence only. Generic OpenAPI and MCP operations, custom publishers,
coding-agent delivery bridges and search engines do not count as native
vendor integrations.

For the typed business presets, `python3 -B crates/connectors/coverage.py --job all`
lists named broker checks and gaps. Supply `--job-log PATH` for each
application SQLx run. The [setup guide](README.md) distinguishes a missing
scenario from an unexecuted check and a verified local result.
"""

GAPS = """
## Release gaps

- The SDK is read-only. Most sources still lack typed work intake, events,
  outbound actions and upstream administrative operations. No listed preset
  provisions vendor accounts, grants document access or manages vendor groups.
  Calendar invitation creation is limited to reviewed Google and Graph events;
  event renames do not create invitations. A reviewer can [match a separate
  Inbox reply](../../deploy/job-actions.md#check-a-customers-reply) to verified
  Zendesk status. This does not send a reply or close a ticket. No payment
  settlement, automatic issue intake or native merge operation here.
- Personal re-read and scope checks do not constitute tenant-wide ACL or
  nested-group synchronization. Validate actual account identity, revoked
  memberships, link-only access, confidential records, field visibility and
  external sharing separately for each provider and variant.
- Scans usually reconcile bounded pages, not durable provider change feeds.
  Qualify cursor expiration, edits, moves, deletes, throttling, token renewal,
  volume and cost previews, and restart on each supported server version.
  Never infer deletion from an incomplete scan.
- Notion provides block and table-cell locators. TestRail identifies case
  fields, numbered actions and expected results. Unstructured adapters
  still project a single Body locator. Per-field,
  page and timestamp citation fidelity, attachments, extraction depth and
  worker access to each source require independent evidence. An HTTP fixture
  does not prove the full broker, index, worker, current-reader or job path.
- Verify vendor terms and distribution eligibility independently. Real CIFS
  mounts, IMAP TLS, restricted OAuth tenants and provider-side writes require
  authorized deployments. No licensed vendor functionality is bundled here.

**Missing positive SDK method assertions by variant.** These lists compare
the SDK surface to the named offline cases only. All declared SDK methods
require a successful invocation in the corresponding provider fixture. A
helper-only test, a denied call or a live smoke check cannot fill a fixture
gap. FILE and optional Onyx are outside this native comparison.
"""


def report():
    rows = audit()
    work = operational_paths()
    names = {r["provider"] for r in rows}
    profiles = reader_profiles()
    authentication = reader_authentication()
    require(authentication.keys() <= names, "unknown authentication variant")
    require(PUBLIC_METHODS.keys() == LIVE.keys() <= PUBLIC, "review public check scope")
    require(profiles.keys() <= names - PUBLIC - SPECIAL.keys(), "unknown OAuth reader provider")
    for r in rows:
        name = r["provider"]
        r["native"] = r["registry_id"] != "-"
        r["scan"] = "scan" in r["operations"]
        r["live_only"] = r["access"] == "Transient"
        r["personal_oauth"] = profiles.get(name)
        r["reader"] = ("Local collection grant" if name == "file" else "Public" if name in PUBLIC
                       else "Credential or personal OAuth" if name in profiles else "Credential")
        r["index"] = ("Manual publication" if name == "file" else "Unavailable" if r["live_only"]
                      else "Public" if name in PUBLIC else "Separate credential")
        r["live_evidence"] = LIVE.get(name)
        r["fixture_kind"] = r["exercises"] if name in SPECIAL else "loopback"
        if name in NATIVE_TRANSPORTS:
            r["fixture_kind"] = NATIVE_TRANSPORTS[name][0]
        r["unsupported_methods"] = [] if name == "file" else [
            m for m in METHODS.values() if m not in r["operations"]
        ]
        r["positive_methods"] = [m for k, m in METHODS.items() if k in r["exercises"]]
        r["missing_positive_methods"] = [m for m in r["operations"]
                                        if m not in r["positive_methods"] and m != "publish"]
        r["work"] = work.get(name)
        r["prerequisites"] = prerequisites(r, authentication)
        if name == "wikipedia":
            r["authorization"] = "Anonymous application connection; optional OAuth in SDK only"
        if name in LIVE:
            require(PUBLIC_METHODS[name] <= set(r["operations"]), f"{name}: unsupported public check")
            r["anonymous_smoke"] = {"date": "2026-12-12", "methods": sorted(PUBLIC_METHODS[name]),
                                    "scope": LIVE[name]}
            example = "public_page" if name == "web" else "wikipedia"
            require((SDK / f"examples/{example}.rs").is_file(), f"{name}: missing smoke example")
    return {"registry_commit": PIN, "sources": rows, "inventory": inventory(rows),
            "additional_systems": {k: v for k, v in work.items() if k not in names}}


def inventory(rows):
    sdk = [r for r in rows if r["provider"] not in SPECIAL]
    native = [r for r in sdk if r["native"]]
    cases = {fixture_key(r["fixture_file"], name) for r in sdk for name in r["fixture_cases"]}
    supported = sum(len(r["operations"]) for r in native)
    methods = {}
    for method in METHODS.values():
        declared = [r for r in native if method in r["operations"]]
        methods[method] = {"registry_ids": len({r["registry_id"] for r in declared}),
                           "variants": len(declared)}
    return {
        "pinned_ids": len({r["registry_id"] for r in rows if r["native"]}),
        "source_rows": len(rows),
        "native_sdk_ids": len({r["registry_id"] for r in native}),
        "native_sdk_variants": len(native),
        "application_sources": [r["provider"] for r in rows if r["provider"] in SPECIAL],
        "optional_sdk_variants": [r["provider"] for r in sdk if not r["native"]],
        "named_sdk_cases": len(cases),
        "sdk_targets": ["src/lib.rs", *sorted(p.relative_to(SDK).as_posix()
                                             for p in (SDK / "tests").glob("*.rs"))],
        "native_methods": methods,
        "native_method_pairs": {"supported": supported, "unsupported": len(native) * len(METHODS) - supported},
    }


def transcript(log, *, allow_filtered=False):
    """Bind each libtest output block to its exact binary and passed, fully qualified test."""
    require("FAILED" not in log and not re.search(r"^error:", log, re.M),
            "unusable or failing SDK test log")
    sections = re.split(r"(?m)^[ \t]*Running (?:unittests )?(src/lib\.rs|tests/[\w-]+\.rs) \([^\n]+\)$", log)
    require(len(sections) > 1, "missing Cargo test targets; capture both stdout and stderr")
    seen = set()
    passed = set()
    calls = defaultdict(Counter)
    labels = sum(line.startswith("OE_SDK_") for line in log.splitlines())
    for target, output in zip(sections[1::2], sections[2::2]):
        require(target not in seen, f"duplicate SDK target: {target}")
        seen.add(target)
        output = output.split("Doc-tests ", 1)[0]
        filtered = r"\d+" if allow_filtered else "0"
        totals = re.findall(r"^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; "
                            rf"(\d+) measured; {filtered} filtered out;", output, re.M)
        runs = re.findall(r"^running (\d+) tests?$", output, re.M)
        names = re.findall(r"^test ([\w:]+) \.\.\. ok$", output, re.M)
        require(len(totals) == 1 and totals[0][0] == str(len(names))
                and runs == [str(sum(map(int, totals[0])))] and len(names) == len(set(names)),
                f"incomplete SDK results for {target}")
        passed.update((target, name) for name in names)
        case = None
        captured = set()
        for line in output.splitlines():
            title = re.fullmatch(r"---- ([\w:]+) stdout ----", line)
            if title:
                case = title[1]
                require(case in names and case not in captured, f"unexpected SDK output in {target}")
                captured.add(case)
            elif line.startswith(("successes:", "test result:")):
                case = None
            elif line.startswith("OE_SDK_"):
                match = re.fullmatch(r"OE_SDK_V1 ([a-z0-9_.]+) (discover|scan|read|search) ([a-z_]+)", line)
                require(case and match, f"malformed or unattributed SDK call in {target}")
                provider, method, outcome = match.groups()
                require(outcome in OUTCOMES, f"unknown SDK outcome: {provider}/{method}/{outcome}")
                calls[(target, case, provider, method)][outcome] += 1
                labels -= 1
    require(not labels, "unattributed SDK evidence outside a Cargo test target")
    require(calls, "no SDK method evidence; use --features fixture-evidence and --show-output")
    return passed, calls


UNSUPPORTED_CASE = ("tests/unsupported.rs", "undeclared_operations_refuse_without_a_provider")


def fixture_key(path, name):
    if path.startswith("src/"):
        module = Path(path).parts[1].removesuffix(".rs")
        return "src/lib.rs", f"{module}::tests::{name}"
    return path, name


def test_results(report, log):
    # A failed recheck must not leave a previous or half-verified run in the report.
    report.pop("sdk_run", None)
    report.pop("verified_sdk_cases", None)
    for row in report["sources"]:
        row.pop("sdk_evidence", None)
    passed, calls = transcript(log)
    passed_targets = {target for target, _ in passed}
    expected_targets = report.get("inventory", {}).get("sdk_targets")
    if expected_targets is not None:
        different = sorted(passed_targets.symmetric_difference(expected_targets))
        require(not different, "SDK test targets differ from checkout: " + ", ".join(different))
    sdk = {r["provider"]: r for r in report["sources"] if r["provider"] != "file"}
    expected = {fixture_key(r["fixture_file"], name) for r in sdk.values() for name in r["fixture_cases"]}
    missing = (expected | {UNSUPPORTED_CASE}) - passed
    require(not missing, "unverified SDK fixtures: " + ", ".join(f"{p}:{n}" for p, n in sorted(missing)))
    observed = defaultdict(dict)
    for (target, name, provider, method), counts in calls.items():
        require(provider in sdk, f"unknown SDK fixture provider: {provider}")
        if counts["ok"] or counts["empty"]:
            require(method in sdk[provider]["operations"], f"{provider}: undeclared {method} succeeded")
        observed[provider, method][(target, name)] = dict(sorted(counts.items()))
    totals = Counter()
    groups = {"native": Counter(), "optional": Counter()}
    verified = {}
    for provider, row in sdk.items():
        cases = [fixture_key(row["fixture_file"], name) for name in row["fixture_cases"]]
        verified[provider] = {}
        for method in METHODS.values():
            declared = method in row["operations"]
            targets = cases if declared or provider in NATIVE_TRANSPORTS else [UNSUPPORTED_CASE]
            observations, other = {}, {}
            for key, outcomes in observed[provider, method].items():
                evidence = observations if key in targets else other
                evidence[":".join(key)] = outcomes
            counts = Counter()
            for outcomes in observations.values():
                counts.update(outcomes)
            if declared:
                require(counts["ok"], f"{provider}: no nonempty {method} result in named fixtures")
                status = "returned_items"
            else:
                require(counts["unsupported"], f"{provider}: missing Unsupported result for {method}")
                status = "unsupported"
            verified[provider][method] = {"status": status, "cases": observations, "other_cases": other}
            totals[status] += 1
            groups["optional" if provider == "onyx" else "native"][status] += 1
    for provider, methods in verified.items():
        sdk[provider]["sdk_evidence"] = methods
    report["verified_sdk_cases"] = len(expected)
    report["sdk_run"] = {"transcript_sha256": sha256(log.encode()).hexdigest(),
                         "passed_tests": len(passed), "targets": len(passed_targets),
                         "scope": "local_fixtures",
                         "method_counts": dict(sorted(totals.items())), "method_counts_by_group": groups}
    return len(expected)


def cell(value):
    return str(value or "-").replace("|", r"\|").replace("\n", " ")


def table(headers, rows):
    def line(values):
        return "| " + " | ".join(cell(v) for v in values) + " |"
    yield line(headers)
    yield line(["---"] * len(headers))
    for row in rows:
        require(len(row) == len(headers), "matrix row width")
        yield line(row)


def matrix(data):
    rows = data["sources"]
    native = [r for r in rows if r["native"] and r["provider"] != "file"]
    work = {r["provider"]: r["work"] for r in rows if r["work"]}
    work.update(data["additional_systems"])
    sets = {key: [r for r in native if key in r["operations"]] for key in METHODS.values()}
    def count(op):
        variants = sets[op]
        return f'{len({r["registry_id"] for r in variants})} IDs / {len(variants)} variants'
    def gaps(op):
        return [r["provider"] for r in sets[op] if op not in r["positive_methods"]]
    complete = sum(not r["missing_positive_methods"] for r in native)
    output = [INTRO.format(pin=PIN, inv=data["inventory"], scan=count("scan"),
                           query=count("search"), complete=complete).strip(), ""]
    setup = []
    oauth = []
    sync = []
    evidence = []
    for row in rows:
        name = row["provider"]
        key = row["registry_id"] if row["native"] else "Optional"
        setup.append((key, name, row["endpoint"], row["authorization"], row["collection"], row["boundary"]))
        if profile := row["personal_oauth"]:
            oauth.append((name, profile["endpoint"], ", ".join(profile["scopes"])))
        sync.append((name, row["variant"], row["reader"], row["index"], row.get("max_items"),
                     row.get("max_round_trips"), row["synchronization"]))
        scope = "Live only" if row["live_only"] else "Recheck" if row["scan"] else "Review"
        example = row["exercises"]
        if name in NATIVE_TRANSPORTS:
            example += " " + row["fixture_kind"]
        link = f'[{example}]({row["fixture_file"]})'
        actions = row["work"] or {}
        evidence.append((name, row["modes"], scope, link, row["live_evidence"],
                         actions.get("intake"), actions.get("events"), ", ".join(actions.get("writes", []))
                         or actions.get("delivery"), actions.get("admin")))
    output.extend(table(["Registry ID", "Provider", "Base or route", "Read identity / scope",
                         "Collection", "Coverage boundary"], setup))
    output += ["", SYNC.format(version=SDK_VERSION).strip(), ""]
    output.extend(table(["Provider", "Personal OAuth base", "Requested reader scopes"], oauth))
    output += [""]
    output.extend(table(["Provider", "Adapter", "Reader", "Index", "Max items", "Max round trips",
                         "Change and reconciliation rules"], sync))
    output += ["", EVIDENCE.strip(), ""]
    output.extend(table(["Provider", "Modes", "Persistence", "Fixture", "Public live evidence",
                         "Task intake", "Event source", "Work writes / delivery", "Upstream admin"], evidence))
    output += ["", WORK.strip(), ""]
    jobs = []
    for name, item in sorted(work.items()):
        label = item.get("caveat", "Fixture")
        fixtures = [f'[{label}](../app/src/{item["fixture_file"]})']
        fixtures.extend(f"[{title}](../app/src/{source})"
                        for source, (title, _) in item.get("additional_fixtures", {}).items())
        jobs.append((name, item["preset"], ", ".join(item["reads"]),
                     ", ".join(item.get("writes", [])) or item.get("delivery"), item.get("admin"),
                     item["credential"], item["proof"], "; ".join(fixtures)))
    output.extend(table(["Scope", "Work preset", "Reads", "Write / delivery", "Admin effect",
                         "Work credential", "Proof", "Offline evidence"], jobs))
    output += ["", GAPS.strip(), ""]
    for method in METHODS.values():
        missing = gaps(method)
        output.append(f"- **{method}** ({len(missing)} variants): {', '.join(missing) or 'none'}.")
    return "\n".join(output) + "\n"


def job_transcript(log):
    """A filtered app run can prove individual SQLx cases, never a whole preset."""
    require("FAILED" not in log and not re.search(r"^error:", log, re.M),
            "unusable or failing broker test log")
    targets = re.findall(r"^\s*Running (.+)$", log, re.M)
    require(len(targets) == 1 and re.fullmatch(
        r"unittests src/lib\.rs \((?:[^()\n]*/)?openemployee-[0-9a-f]+\)", targets[0]),
        "use one openemployee --lib test transcript per --job-log")
    names = re.findall(r"^test ([\w:]+) \.\.\. ok$", log, re.M)
    totals = re.findall(r"^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; "
                        r"0 measured; \d+ filtered out;", log, re.M)
    require(len(totals) == 1 and len(set(names)) == len(names) == int(totals[0][0])
            and re.findall(r"^running (\d+) tests?$", log, re.M) == [str(sum(map(int, totals[0])))],
            "incomplete broker test results")
    return set(names)


def job_report(data, name, logs):
    work = {r["provider"]: r["work"] for r in data["sources"] if r["work"]}
    work.update(data["additional_systems"])
    references = {ref for job in JOBS for group in ("broker_checks", "write_interruptions")
                  for ref in work[job][group].values()}
    references.update(ref for job in JOBS for group in ("worker_reads", "write_faults")
                      for row in work[job][group].values() for ref in row.values())
    observed = defaultdict(set)
    for log in logs:
        cases = job_transcript(log) & references
        require(cases, "no named broker fixture passed in the supplied application log")
        digest = sha256(log.encode()).hexdigest()
        for ref in cases:
            observed[ref].add(digest)

    def result(case, missing="no_named_case"):
        transcripts = sorted(observed.get(case, ()))
        status = missing
        if case:
            status = "fixture_passed" if transcripts else "not_in_log" if logs else "not_checked"
        return {"case": case, "status": status, "transcripts": transcripts}

    jobs = {}
    for preset in sorted(JOBS) if name == "all" else [name]:
        item = work[preset]
        checks = {}
        for kind in JOB_KINDS:
            read_only = not item["writes"] and kind in {"recovery", "interruption", "late_readback"}
            checks[kind] = result(item["broker_checks"].get(kind), "read_only" if read_only else "no_named_case")
        writes = {action: result(ref) for action, ref in item["write_interruptions"].items()}
        faults = {action: {kind: result(ref) for kind, ref in refs.items()}
                  for action, refs in item["write_faults"].items()}
        reads = {action: {kind: result(ref) for kind, ref in refs.items()}
                 for action, refs in item["worker_reads"].items()}
        jobs[preset] = {"reads": item["reads"], "writes": item["writes"], "checks": checks,
                        "write_interruptions": writes, "write_faults": faults, "worker_reads": reads}
    return {"scope": "Selected broker fixtures only; no live tenant or full operation qualification.",
            "jobs": jobs}


def job_summary(report):
    lines = [report["scope"], " | ".join(("Preset", *JOB_KINDS))]
    for name, item in report["jobs"].items():
        lines.append(" | ".join([name, *(v["status"] for v in item["checks"].values())]))
    lines.extend(["", "Preset | Write | Interruption | Preflight | Denial | Throttle | Withdrawal | Confirmation refused"])
    for name, item in report["jobs"].items():
        for action, value in item["write_interruptions"].items():
            faults = item["write_faults"][action]
            labels = [faults[kind]["status"] for kind in ("preflight", "denial", "throttle", "revocation", "confirmation")]
            lines.append(" | ".join([name, action, value["status"], *labels]))
    columns = (*READ_KINDS, "after_edit")
    lines.extend(["", " | ".join(("Preset", "Worker read", *columns))])
    for name, item in report["jobs"].items():
        for action, row in item["worker_reads"].items():
            labels = [row[kind]["status"] if kind in row else "not_applicable" for kind in columns]
            lines.append(" | ".join([name, action, *labels]))
    return "\n".join(lines)


def provider_report(data, name):
    row = next((row for row in data["sources"] if row["provider"] == name), None)
    require(row is not None, f"unknown source variant: {name}; use the exact Provider from COVERAGE.md")
    digest = data["sdk_run"]["transcript_sha256"] if row.get("sdk_evidence") else None
    return {"registry_commit": data["registry_commit"], "source": row,
            "sdk_transcript_sha256": digest}


def method_report(data, name, method):
    rows = [provider_report(data, name)["source"]] if name is not None else data["sources"]
    require(name not in SPECIAL, "FILE uses reviewed publication outside the SDK method gate")
    entries = []
    for row in rows:
        if row["provider"] in SPECIAL:
            continue
        declared = method in row["operations"]
        proof = row.get("sdk_evidence", {}).get(method)
        smoke = row.get("anonymous_smoke")
        observed = smoke if smoke and method in smoke["methods"] else None
        entries.append({
            "provider": row["provider"],
            "registry_id": row["registry_id"] if row["native"] else None,
            "contract": "supported" if declared else "unsupported",
            "offline": proof["status"] if proof else "not_checked",
            "evidence_cases": proof["cases"] if proof else {},
            "fixture_kind": row["fixture_kind"] if declared else "explicit_refusal",
            "live": "not_applicable" if not declared else "anonymous_smoke" if observed else "unverified",
            "public_check": observed,
        })
    return {"registry_commit": data["registry_commit"], "method": method, "variants": entries,
            "sdk_transcript_sha256": data.get("sdk_run", {}).get("transcript_sha256")}


def method_summary(selected):
    lines = [f'{selected["method"]}: provider | contract | offline fixture | recorded live scope']
    lines.extend(" | ".join(r[k] for k in ("provider", "contract", "offline", "live"))
                 for r in selected["variants"])
    if selected["sdk_transcript_sha256"]:
        lines.append("Fixture transcript SHA-256: " + selected["sdk_transcript_sha256"])
    else:
        lines.append("Source audit only. Supply --sdk-log to verify SDK execution.")
    lines.append("FILE has separate review and publication. Anonymous checks do not qualify a tenant.")
    return "\n".join(lines)


def provider_summary(selected):
    row = selected["source"]
    identity = row["registry_id"] if row["native"] else "optional, outside the registry"
    lines = [
        f'{row["provider"]} ({identity}): {row["variant"]}',
        f'Base: {row["endpoint"]}',
        f'Reader: {row["reader"]} - {row["authorization"]}',
        f'Collection: {row["collection"]}',
        f'Index: {row["index"]}. {row["synchronization"]}',
        f'Boundary: {row["boundary"]}',
    ]
    setup = row["prerequisites"]
    lines.extend([
        f'Authentication: {setup["authentication"]}',
        f'Access check: {setup["permission_source"]}',
        f'Location: {setup["region"]}',
        f'Preview: {setup["scope_preview"]}. {setup["volume_cost"]}.',
        f'Storage: {setup["storage"]}.',
    ])
    if profile := row["personal_oauth"]:
        lines.append(f'Personal OAuth when configured: {profile["endpoint"]} - {", ".join(profile["scopes"])}')
    if row["provider"] == "file":
        lines.append(setup["deployment"] + ".")
        lines.append("Reviewed publication only. The SDK transcript does not exercise FILE.")
    else:
        lines += [
            f'SDK v{row["sdk_version"]} manifest limits: items {row["max_items"]}, '
            f'round trips {row["max_round_trips"]}. No tenant quota or volume estimate.',
            f'Declared: {", ".join(row["operations"])}. Unsupported: {", ".join(row["unsupported_methods"]) or "none"}.',
        ]
        if digest := selected["sdk_transcript_sha256"]:
            lines.append(f"SDK fixture calls (transcript SHA-256 {digest}):")
            for method, evidence in row["sdk_evidence"].items():
                for key, label in (("cases", "named"), ("other_cases", "other")):
                    if evidence[key]:
                        counts = Counter()
                        for outcomes in evidence[key].values():
                            counts.update(outcomes)
                        values = ", ".join(f"{n} {kind}" for kind, n in sorted(counts.items()))
                        lines.append(f"  {method} ({label}): {values}")
        else:
            lines.append("Source audit only. Supply --sdk-log to verify SDK execution.")
    lines.append(f'Fixture: {row["fixture"]}')
    if work := row["work"]:
        lines.append(f'Separate work preset: {work["preset"]} - {work["credential"]}')
        for key, label in (("reads", "Reads"), ("writes", "Writes"), ("delivery", "Delivery"),
                           ("intake", "Intake"), ("events", "Events"), ("admin", "Admin"),
                           ("proof", "Proof"), ("review", "Review")):
            if value := work.get(key):
                lines.append(f'  {label}: {", ".join(value) if isinstance(value, list) else value}')
        paths = [work["fixture_file"], *work.get("additional_fixtures", {})]
        lines.append(f'  Work fixtures under crates/app/src: {", ".join(paths)}')
        lines.append("Work requires separate grants. The SDK log does not verify these actions.")
    else:
        lines.append("No separate work preset recorded for this variant.")
    if row["live_evidence"]:
        lines.append(f'Anonymous check (2026-12-12): {row["live_evidence"]}')
    if row["provider"] != "file":
        lines.append("Confirm the deployed version, quota, terms and customer eligibility separately.")
        lines.append("No authenticated tenant or distribution eligibility verified.")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--write", action="store_true", help="regenerate COVERAGE.md")
    mode.add_argument("--json", action="store_true", help="print the complete machine-readable audit")
    parser.add_argument("--provider", help="show one exact source variant, e.g. jira.cloud")
    parser.add_argument("--method", choices=METHODS.values(),
                        help="compare an SDK method across variants or with --provider")
    parser.add_argument("--sdk-log", type=Path, help="verify a fixture-evidence Cargo transcript with --show-output")
    parser.add_argument("--job", choices=["all", *sorted(JOBS)],
                        help="show representative application broker scenarios for a typed job preset")
    parser.add_argument("--job-log", type=Path, action="append",
                        help="openemployee --lib SQLx transcript for --job (repeatable)")
    args = parser.parse_args()
    if args.job_log and not args.job:
        parser.error("--job-log requires --job PRESET or --job all")
    if args.job and (args.provider is not None or args.method or args.sdk_log or args.write):
        parser.error("--job is separate from the SDK method and provider report")
    if (args.provider is not None or args.method) and args.write:
        parser.error("--provider and --method cannot be combined with --write")
    data = report()
    out = SDK / "COVERAGE.md"
    rendered = matrix(data)
    if args.sdk_log:
        test_results(data, args.sdk_log.read_bytes().decode("utf-8"))
    if args.write:
        out.write_text(rendered, encoding="utf-8")
    else:
        require(out.is_file() and text(out) == rendered,
                "stale COVERAGE.md: run python3 -B crates/connectors/coverage.py --write")
    if args.job:
        selected = job_report(data, args.job, [p.read_bytes().decode("utf-8") for p in args.job_log or []])
        print(json.dumps(selected, indent=2) if args.json else job_summary(selected))
    elif args.method:
        selected = method_report(data, args.provider, args.method)
        print(json.dumps(selected, indent=2) if args.json else method_summary(selected))
    elif args.provider is not None:
        selected = provider_report(data, args.provider)
        print(json.dumps(selected, indent=2) if args.json else provider_summary(selected))
    elif args.json:
        print(json.dumps(data, indent=2))
    else:
        inv = data["inventory"]
        print(f'Checked {inv["source_rows"]} source rows: {inv["pinned_ids"]} pinned IDs, '
              f'{inv["native_sdk_variants"]} native SDK variants for {inv["native_sdk_ids"]} IDs, '
              'reviewed FILE and optional Onyx.')
        if args.sdk_log:
            run = data["sdk_run"]
            print(f'Offline: {run["passed_tests"]} SDK tests across {run["targets"]} targets; '
                  f'{data["verified_sdk_cases"]} named SDK cases verified. FILE not run.')
            for group, counts in data["sdk_run"]["method_counts_by_group"].items():
                print("Native SDK:" if group == "native" else "Optional Onyx:",
                      counts["returned_items"], "nonempty and", counts["unsupported"],
                      "unsupported provider/method pairs.")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, IndexError) as exc:
        sys.exit(f"Connector coverage: {exc}")
