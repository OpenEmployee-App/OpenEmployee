use axum::{
    Router,
    http::{HeaderMap, HeaderValue, header},
    response::{Html, IntoResponse},
    routing::get,
};
use leptos::prelude::*;
use openemployee_store::Store;

pub fn routes() -> Router<Store> {
    Router::new()
        .route("/", get(desk))
        .route("/about", get(about))
        .route("/assets/desk.css", get(styles))
        .route("/assets/desk.js", get(client))
        .route("/assets/mobile-pairing.js", get(mobile_pairing))
        .route("/assets/review-proof.js", get(review_proof))
        .route("/assets/workspace.js", get(workspace))
        .route("/assets/kanban.js", get(kanban))
        .route("/assets/commitments.js", get(commitment_desk))
        .route("/assets/decisions.js", get(decisions))
        .route("/assets/task-activity.js", get(task_activity))
        .route("/assets/task-usage.js", get(task_usage))
        .route("/assets/issue-publication.js", get(issue_publication))
        .route("/assets/issue-import.js", get(issue_import))
        .route("/assets/task-meeting.js", get(task_meeting))
        .route("/assets/model-recovery.js", get(model_recovery))
        .route("/assets/request-actions.js", get(request_actions))
        .route("/assets/learning.js", get(learning))
        .route("/assets/queue-relationship.js", get(queue_relationship))
        .route("/assets/employee-labels.js", get(employee_labels))
        .route("/assets/employee-tools.js", get(employee_tools))
        .route("/assets/computer.js", get(computer))
        .route("/assets/private-previews.js", get(private_previews))
        .route("/assets/employee-setup.js", get(employee_setup))
        .route("/assets/dm-sans.woff2", get(font))
        .route(
            "/assets/dm-sans-license.txt",
            get(async || include_str!("../assets/fonts/OFL.txt")),
        )
        .route("/assets/hills.svg", get(landscape))
        .route("/assets/mark.svg", get(product_mark))
        .route("/assets/app-icon.png", get(product_icon))
        .route("/assets/brief-math.js", get(brief_math))
        .route("/assets/engineering.js", get(engineering))
        .route("/assets/pull-reviews.js", get(pull_reviews))
        .route("/assets/files.js", get(files))
        .route("/assets/file-sharing.js", get(file_sharing))
        .route("/assets/models.js", get(models))
        .route("/assets/mcp-setup.js", get(mcp_setup))
        .route("/assets/search-providers.js", get(search_providers))
        .route(
            "/assets/mcp-example.json",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    include_str!("../../../fixtures/mcp/invoice-connection.json"),
                )
            }),
        )
        .route(
            "/assets/mcp-lookup.json",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "application/json")],
                    include_str!("../../../fixtures/mcp/order-lookup.json"),
                )
            }),
        )
        .route("/assets/usage.js", get(usage))
        .route("/assets/usage-export.js", get(usage_export))
        .route("/assets/usage-statement.js", get(usage_statement))
        .route("/assets/usage-apps.js", get(usage_apps))
        .route("/assets/sessions.js", get(sign_ins))
        .route("/assets/passkeys.js", get(passkeys))
        .route(
            "/assets/passkey-notices.txt",
            get(async || include_str!("../assets/passkey-notices.txt")),
        )
        .route("/assets/local-admin.js", get(local_admin))
        .route("/assets/linear-assignments.js", get(linear_assignments))
        .route("/assets/linear-assignees.js", get(linear_assignees))
        .route("/assets/chat-apps.js", get(chat_apps))
        .route("/assets/webex-setup.js", get(webex_setup))
        .route("/assets/mattermost-setup.js", get(mattermost_setup))
        .route("/assets/zoom-setup.js", get(zoom_setup))
        .route("/assets/discord-setup.js", get(discord_setup))
        .route("/assets/matrix-setup.js", get(matrix_setup))
        .route("/assets/rocket-chat.js", get(rocket_chat))
        .route("/assets/cliq-setup.js", get(cliq_setup))
        .route("/assets/line-works.js", get(line_works))
        .route("/assets/gateway.js", get(gateway))
        .route("/assets/hooks.js", get(hooks))
        .route("/assets/knowledge.js", get(knowledge))
        .route("/assets/collection-access.js", get(collection_access))
        .route("/assets/corrections.js", get(corrections))
        .route("/assets/calculations.js", get(calculations))
        .route("/assets/precedence.js", get(precedence))
        .route("/assets/media.js", get(media))
        .route("/assets/assistant.js", get(assistant))
        .route("/assets/organization.js", get(organization))
        .route("/assets/sources.js", get(sources))
        .route("/assets/source-signin.js", get(source_signin))
        .route("/assets/imports.js", get(imports))
        .route("/assets/mail.js", get(mail))
        .route("/assets/support-review.js", get(support_review))
        .route("/assets/packages.js", get(packages))
        .route("/assets/teaching.js", get(teaching))
        .route("/assets/role-library.js", get(role_library))
        .route("/assets/onboarding.js", get(onboarding))
        .route("/assets/duty-examples.js", get(duty_examples))
        .route("/assets/team-exercise.js", get(team_exercise))
        .route("/assets/onboarding-handoff.js", get(onboarding_handoff))
        .route("/assets/handbooks.js", get(handbooks))
        .route("/assets/qualification.js", get(qualification))
        .route("/assets/rounds.js", get(rounds))
        .route("/assets/peer-desk.js", get(peer_desk))
        .route("/assets/peer-offer.js", get(peer_offer))
        .route("/assets/round-schedules.js", get(round_schedules))
        .route("/assets/round-plan.js", get(round_plan))
        .route("/assets/swarms.js", get(swarms))
}

async fn desk() -> impl IntoResponse {
    let page = view! {
        <html lang="en">
        <head>
            <meta charset="utf-8"/>
            <meta name="viewport" content="width=device-width, initial-scale=1"/>
            <title>"Work desk | OpenEmployee™"</title>
            <link rel="icon" type="image/svg+xml" href="/assets/mark.svg"/>
            <link rel="apple-touch-icon" href="/assets/app-icon.png"/>
            <link rel="stylesheet" href="/assets/desk.css"/>
            <script type="module" src="/assets/desk.js"></script>
        </head>
        <body class="signed-out">
            <aside id="rail" aria-label="Workspace">
                <header class="masthead">
                    <a class="brand" href="/" aria-label="OpenEmployee™ home">
                        <img class="brand-mark" src="/assets/mark.svg" width="32" height="32" alt=""/>
                        <span>"OpenEmployee™"</span>
                    </a>
                    <a class="about-link" href="/about">"About"</a>
                </header>
                <div class="rail-tools" hidden>
                    <button id="finder" type="button" class="secondary" aria-label="Quick search"><span>"Search"</span><kbd>"Ctrl K"</kbd></button>
                    <button id="collapse-rail" type="button" class="icon-button" aria-label="Collapse sidebar" title="Collapse sidebar" aria-expanded="true" aria-controls="desk-views"></button>
                </div>
                <nav id="desk-views" aria-label="Main navigation" hidden></nav>
                <div class="account-bar" hidden>
                    <button id="account" type="button" title="My sign-ins">
                        <span id="initials" class="avatar"></span>
                        <span><strong id="account-name"></strong><small id="account-kind"></small></span>
                    </button>
                    <button id="leave" type="button" title="Disconnect this browser" aria-label="Disconnect this browser"></button>
                </div>
            </aside>
            <button type="button" id="rail-shade" aria-label="Close navigation" hidden></button>
            <main id="main">
                <div class="signin-layout">
                    <section class="opening">
                        <h1>"Sign in"</h1>
                        <p class="introduced"></p>
                        <div id="company-options" hidden>
                            <a id="company-sign-in" href="/api/v1/enterprise/oidc/login" hidden>"Sign in with your company"</a>
                            <a id="company-saml" href="/api/v1/enterprise/saml/login" hidden>"Sign in with your company"</a>
                        </div>
                        <div id="passkey-actions" hidden>
                            <button id="passkey-login" type="button">"Sign in with a passkey"</button>
                            <button id="passkey-recover" class="quiet" type="button">"Invitation or recovery code"</button>
                        </div>
                        <form id="connect" class="connection">
                            <label for="token">"Sign-in token"</label>
                            <div class="login-key">
                                <input required id="token" type="password" autocomplete="off" spellcheck="false" autocapitalize="none" aria-describedby="token-help" placeholder="Paste your token"/>
                                <button type="button" id="reveal" aria-label="Show token" aria-pressed="false"></button>
                            </div>
                            <button type="submit" id="enter" disabled><span id="enter-label">"Loading..."</span></button>
                            <noscript>"Turn on JavaScript to sign in."</noscript>
                            <output id="status" aria-live="polite" class="visually-hidden"></output>
                        </form>
                        <p id="signin-error" role="alert"></p>
                        <p id="token-help">"Need a token? Ask your workspace administrator."</p>
                    </section>
                    <div class="landscape" aria-hidden="true"></div>
                </div>
                <header class="topline" hidden>
                    <button type="button" class="icon-button" aria-controls="rail" aria-expanded="false" id="menu" aria-label="Open navigation"></button>
                    <div class="crumb"><span id="section-name">"Workspace"</span><span id="page-name">"Tasks"</span></div>
                    <button type="button" id="mobile-search" class="icon-button" aria-label="Quick search"></button>
                    <button type="button" id="new-task">"New task"</button>
                </header>
                <p id="notice" class="notice" role="status"></p>
                <section id="sign-ins" aria-label="My sign-ins" hidden></section>
                <section id="knowledge" aria-label="Company knowledge" hidden></section>
                <section id="usage" aria-label="Model usage and spend" hidden></section>
                <section id="pull-reviews" aria-label="Pull request reviews" hidden></section>
                <section id="local-admin" aria-label="Local administration" hidden></section>
                <div class="work-grid" hidden>
                    <section class="work-view swarms-desk" data-space="swarms" aria-labelledby="swarms-heading" hidden>
                        <div id="swarms"></div>
                    </section>
                    <section class="work-view handoffs" data-space="handoffs" aria-labelledby="handoff-heading" hidden>
                        <div class="view-heading">
                            <h1 tabindex="-1" id="handoff-heading">"Handoffs"</h1>
                            <button type="button" class="secondary" id="refresh-handoffs">"Refresh"</button>
                        </div>
                        <div id="handoff-page"></div>
                    </section>
                    <dialog id="handoff-compose" aria-labelledby="handoff-compose-title">
                        <div class="drawer-top"><h2 id="handoff-compose-title">"Request a handoff"</h2>
                        <button type="button" class="icon-button" data-dismiss="handoff-compose" aria-label="Close handoff request"></button></div>
                        <div id="handoff-editor"></div>
                    </dialog>
                    <div class="work-view" data-space="rounds" hidden>
                        <div class="view-heading">
                            <div>
                                <h1 id="round-heading" tabindex="-1">"Team rounds"</h1>
                                <p id="round-status" role="status"></p>
                            </div>
                            <div class="round-actions">
                                <button id="view-schedules" type="button" class="secondary">"View schedules"</button>
                                <button id="refresh-rounds" type="button" class="secondary">"Refresh rounds"</button>
                            </div>
                        </div>
                        <section class="panel round-desk" id="round-plan" hidden aria-label="Plan a team round"></section>
                        <section class="panel round-desk" id="team-rounds" hidden aria-labelledby="round-heading">
                            <div id="round-overview"></div>
                            <div id="round-focus"></div>
                        </section>
                        <section class="panel round-desk" id="round-schedules" hidden aria-label="Round schedules"></section>
                    </div>
                    <section class="work-view directory" data-space="people" aria-labelledby="directory-heading" hidden>
                        <div class="view-heading">
                            <div><h1 id="directory-heading">"AI employees"</h1>
                                <p id="employee-count" role="status"></p>
                            </div>
                            <div class="directory-actions">
                                <button class="secondary" type="button" id="refresh-people" aria-label="Refresh directory">"Refresh"</button>
                                <button type="button" id="add-worker" hidden>"Add AI employee"</button>
                            </div>
                        </div>
                        <div class="people-filters">
                            <div class="filter-text"><input type="search" id="employee-search" aria-label="Find an AI employee" placeholder="Name, role or duty"/></div>
                            <select id="employee-filter" aria-label="Filter AI employees">
                                <option value="all">"All employees"</option>
                                <option value="assignable">"Can receive my tasks"</option>
                                <option value="active">"Active"</option>
                                <option value="paused">"Paused"</option>
                                <option value="pending">"Awaiting approval"</option>
                                <option value="retired" id="retired-employees" hidden>"Retired"</option>
                                <option value="disabled">"Disabled"</option>
                            </select>
                        </div>
                        <div class="people-list">
                            <div class="directory-headings" aria-hidden="true"><span>"Employee & role"</span><span>"Work mode"</span></div>
                            <ul id="seats"></ul>
                        </div>
                        <nav id="employee-pages" aria-label="Employee pages" hidden>
                            <button id="previous-employees" type="button" class="secondary">"Previous"</button>
                            <span id="employee-page-range" role="status"></span>
                            <button id="next-employees" type="button" class="secondary">"Next"</button>
                        </nav>
                        <dialog id="employee-control" aria-labelledby="employee-action"></dialog>
                    </section>
                    <section class="work-view decisions" aria-labelledby="decisions-heading" data-space="review" hidden>
                        <div class="view-heading">
                            <h1 id="decisions-heading" tabindex="-1">"Review inbox"</h1>
                            <button id="refresh-decisions" type="button" class="icon-button" aria-label="Refresh inbox" title="Refresh inbox"></button>
                        </div>
                        <div class="decision-controls">
                            <select id="decision-kind" aria-label="Filter by decision">
                                <option value="">"All decisions"</option>
                                <option value="approve">"Review action"</option>
                                <option value="reconcile">"Check result"</option>
                                <option value="computer">"Review run"</option>
                                <option value="verify">"Verify outcome"</option>
                            </select>
                            <select id="decision-seat" aria-label="Filter decisions by employee"></select>
                            <button id="team-review" type="button" class="quiet">"View tasks needing review"</button>
                        </div>
                        <p id="decision-status" role="status" class="visually-hidden"></p>
                        <ul id="decisions"></ul>
                        <button id="more-decisions" class="secondary" type="button" hidden>"Next page"</button>
                    </section>
                    <section class="work-view inbox" aria-labelledby="inbox-heading" data-space="desk">
                        <div class="view-heading task-heading">
                            <h1 id="inbox-heading">"Tasks"</h1>
                            <div class="task-actions">
                                <div id="task-layout" role="group" aria-label="Task layout">
                                    <button type="button" data-layout="list" aria-pressed="true">"List"</button>
                                    <button type="button" data-layout="board" aria-pressed="false">"Board"</button>
                                </div>
                                <button id="refresh" type="button" class="icon-button" aria-label="Refresh tasks" title="Refresh tasks" disabled></button>
                            </div>
                        </div>
                        <button id="view-commitments" type="button" hidden></button>
                        <section class="task-table" aria-labelledby="inbox-heading">
                            <div class="task-toolbar">
                                <div id="task-tabs" aria-label="Task status" role="group"></div>
                                <div class="task-filters" id="task-filters">
                                    <div class="filter-text"><input type="search" id="task-search" placeholder="Search tasks" aria-label="Search tasks"/></div>
                                    <select id="filter-owner" aria-label="Filter by employee"></select>
                                </div>
                            </div>
                            <div id="list-view">
                                <div class="task-columns"><span>"Task"</span><span>"AI employee"</span><span>"Status"</span><span>"Updated"</span></div>
                                <ul id="tasks" class="task-list"></ul>
                                <button class="secondary" id="more-tasks" type="button" hidden>"Load more tasks"</button>
                            </div>
                            <div id="board-view" hidden></div>
                        </section>
                    </section>
                    <dialog id="task-dialog" class="drawer detail" aria-labelledby="detail-heading">
                        <div class="drawer-top">
                            <h2 id="detail-heading">"Task details"</h2>
                            <button id="refresh-detail" class="quiet" type="button" aria-label="Refresh task">"Refresh"</button>
                            <button class="icon-button" type="button" data-dismiss="task-dialog" aria-label="Close task details"></button>
                        </div>
                        <div id="detail"><p>"Select a task to inspect its current state."</p></div>
                    </dialog>
                    <dialog id="assignment-dialog" class="assignment" aria-labelledby="assignment-heading">
                        <div class="drawer-top"><h2 id="assignment-heading">"New task"</h2><button class="icon-button" type="button" data-dismiss="assignment-dialog" aria-label="Close new task"></button></div>
                        <form id="assign">
                            <label for="title">"Task title"</label>
                            <textarea id="title" rows="1" required placeholder="What needs to be done?" aria-describedby="title-error" autofocus></textarea>
                            <small id="title-error" role="status"></small>
                            <label for="seat">"Assign to"</label>
                            <select id="seat" required disabled><option value="">"Choose an AI employee"</option></select>
                            <small id="seat-hint" hidden></small>
                            <div id="queue-details" hidden>
                                <label for="queue-reference">"Keep related work together"</label>
                                <select id="queue-reference" disabled>
                                    <option value="">"No preference"</option>
                                    <option value="customer">"Same customer"</option>
                                    <option value="project">"Same project"</option>
                                </select>
                                <label for="queue-code" id="queue-code-label" hidden>"Customer code"</label>
                                <input id="queue-code" hidden disabled maxlength="96" required aria-describedby="queue-advice"/>
                                <small id="queue-advice"></small>
                            </div>
                            <label for="assignment-kind">"Type of work"</label>
                            <select id="assignment-kind">
                                <option value="standard">"Standard task"</option>
                                <option value="research">"Read-only research"</option>
                                <option value="issue" id="issue-work-option" hidden disabled>"Assigned tracker issue"</option>
                            </select>
                            <div id="issue-picker" hidden>
                                <label for="issue-address" id="issue-address-label">"Tracker issue"</label>
                                <select id="issue-address" disabled required aria-describedby="issue-hint"></select>
                                <small id="issue-hint" role="status"></small>
                            </div>
                            <div id="brief-source" hidden></div>
                            <div id="brief-editor" hidden>
                                <p>"The worker will prepare a private, cited draft for review. It cannot send messages or change records."</p>
                                <div id="brief-packet-option">
                                    <label><input type="checkbox" id="brief-packet" aria-describedby="packet-hint"/>"Read a small case file first"</label>
                                    <small id="packet-hint">"Use one search to include related records from a single published collection of up to eight passages. Other collections use normal search."</small>
                                </div>
                                <label for="brief-question">"Question to investigate"</label>
                                <textarea id="brief-question" rows="4" disabled required></textarea>
                                <label for="brief-purpose">"Research goal"</label>
                                <select id="brief-purpose" disabled aria-describedby="brief-purpose-hint">
                                    <option value="draft">"Prepare a draft"</option>
                                    <option value="reconcile">"Reconcile a completed event"</option>
                                    <option id="brief-assess" value="assess">"Assess a small case file"</option>
                                </select>
                                <small id="brief-purpose-hint" role="status">"Use a draft for facts, estimates and plans."</small>
                                <label for="brief-fields">"Fields to report"</label>
                                <input id="brief-fields" placeholder="Owner, due date" aria-describedby="brief-hint" disabled required/>
                                <small id="brief-hint">"Separate up to 24 field names with commas."</small>
                                <details id="brief-formats" hidden>
                                    <summary>"Field types and instructions"</summary>
                                    <p>"Choose a format to add instructions or an evidence check. Record IDs always need a cited match."</p>
                                    <div id="brief-specs"></div>
                                    <div id="brief-math">
                                        <h4>"Calculate from checked fields"</h4>
                                        <small id="brief-math-hint"></small>
                                        <div id="brief-formulas"></div>
                                        <button type="button" id="brief-add-formula" class="secondary" disabled aria-describedby="brief-math-hint">"Add calculation"</button>
                                    </div>
                                </details>
                                <div id="brief-outcome" hidden>
                                    <label for="brief-outcome-field">"Evidence of completion"</label>
                                    <select id="brief-outcome-field" required disabled aria-describedby="brief-outcome-hint"></select>
                                    <small id="brief-outcome-hint" role="status"></small>
                                    <label id="brief-status-option" hidden>
                                        <input id="brief-status-check" type="checkbox" disabled aria-controls="brief-status-rule"/>
                                        "Require a status on the same record"
                                    </label>
                                    <div id="brief-status-rule" hidden>
                                        <label for="brief-status-label">"Status label"</label>
                                        <textarea id="brief-status-label" rows="1" placeholder="Status" autocomplete="off" autocapitalize="off" spellcheck="false" aria-describedby="brief-status-help" required disabled></textarea>
                                        <label for="brief-status-value">"Required value"</label>
                                        <textarea id="brief-status-value" rows="1" placeholder="Received" autocomplete="off" autocapitalize="off" spellcheck="false" aria-describedby="brief-status-help" required disabled></textarea>
                                        <small id="brief-status-help">"Match the record exactly, including capital letters. A different or missing status needs review."</small>
                                    </div>
                                </div>
                            </div>
                            <div id="standard-fields">
                                <label for="task-instructions">"Instructions (optional)"</label>
                                <textarea id="task-instructions" rows="4" maxlength="8000" placeholder="Add context, deadlines or what a good result looks like."></textarea>
                                <details id="structured-input">
                                    <summary>"Advanced input"</summary>
                                    <label id="input-label" for="input">"Additional fields (JSON)"</label>
                                    <textarea id="input" rows="5" placeholder="{}" spellcheck="false"></textarea>
                                </details>
                            </div>
                            <p role="status" id="assignment-status" class="notice"></p>
                            <p role="alert" id="assignment-error"></p>
                            <button id="send" type="submit" disabled>"Assign task"</button>
                        </form>
                        <div id="issue-review" hidden></div>
                    </dialog>
                    <section class="work-view commitments" data-space="commitments" aria-labelledby="commitments-heading" hidden>
                        <div class="view-heading">
                            <h1 id="commitments-heading" tabindex="-1">"Commitments"</h1>
                            <button type="button" id="refresh-commitments" class="secondary">"Refresh"</button>
                        </div>
                        <div class="commitment-filters">
                            <div class="filter-text"><input id="commitment-query" type="search" placeholder="Search commitments" aria-label="Search commitments"/></div>
                            <select id="commitment-owner" aria-label="Filter commitments by employee"></select>
                            <select id="commitment-filter" aria-label="Filter commitments">
                                <option value="open">"Open"</option>
                                <option value="late">"Overdue"</option>
                                <option value="ended">"Ended"</option>
                                <option value="all">"All commitments"</option>
                            </select>
                        </div>
                        <p id="commitment-count" role="status"></p>
                        <div class="commitment-list">
                            <div class="commitment-columns" aria-hidden="true"><span>"Commitment"</span><span>"Owner"</span><span>"Due"</span><span>"Status"</span></div>
                            <ul id="promises" class="promise-list"></ul>
                            <button id="more-commitments" type="button" class="secondary" hidden>"Load more"</button>
                        </div>
                    </section>
                    <section class="work-view studio" data-space="studio" aria-labelledby="studio-heading" hidden>
                        <div class="view-heading">
                            <h1 id="studio-heading">"Role studio"</h1>
                            <button id="role-browse" type="button" class="secondary" aria-haspopup="dialog" hidden>
                                <svg class="ico" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"
                                    stroke-linejoin="round" aria-hidden="true"><path d="M3 4h7v7H3zM14 4h7v7h-7zM3 15h7v5H3zm11 0h7v5h-7z"/></svg>
                                "Browse roles"
                            </button>
                            <button id="interview-start" type="button" hidden>
                                <svg class="ico" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
                                    stroke-linecap="round" aria-hidden="true"><path d="M12 5v14M5 12h14"/></svg>
                                "New interview"
                            </button>
                        </div>
                        <dialog id="role-library" aria-labelledby="library-heading"></dialog>
                        <section id="onboarding" aria-label="Role interviews" hidden>
                            <div id="interview"></div>
                            <p id="interview-status" class="notice" role="status"></p>
                        </section>
                        <div class="studio-actions">
                        <details id="handbooks" hidden>
                            <summary>
                                <svg viewBox="0 0 24 24" fill="none" aria-hidden="true">
                                    <path d="M12 6Q7 3 2 5v14q5-2 10 1 5-3 10-1V5q-5-2-10 1v14"/>
                                </svg>
                                <span class="studio-copy"><strong>"Handbooks and study"</strong>
                                    <span>"Update guidance and study time."</span>
                                </span>
                            </summary>
                            <div id="book-panel"></div>
                            <p id="book-status" class="notice" role="status"></p>
                        </details>
                        <details id="qualification" hidden>
                            <summary>
                                <svg viewBox="0 0 24 24" fill="none" aria-hidden="true">
                                    <path d="M8 4H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2h-3M8 13l3 3 5-6"/>
                                    <rect x="8" y="2" width="8" height="5" rx="1.5"/>
                                </svg>
                                <span class="studio-copy"><strong>"Assess job coverage"</strong>
                                    <span>"Review outcomes and time spent helping."</span>
                                </span>
                            </summary>
                            <div id="qualification-panel"></div>
                            <p id="qualification-status" class="notice" role="status"></p>
                        </details>
                        <details id="role-editor">
                        <summary>
                            <svg viewBox="0 0 24 24" fill="none" aria-hidden="true">
                                <path d="M5 14v5a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-5M12 16V3m-5 5 5-5 5 5"/>
                            </svg>
                            <span class="studio-copy"><strong>"Import or edit a role pack"</strong>
                                <span>"Review duties and tools before publishing."</span>
                            </span>
                        </summary>
                        <div class="role-import">
                            <label for="role-file">"Role pack"</label>
                            <input id="role-file" type="file" accept=".json,application/json"/>
                        </div>
                        <p id="role-import-status" class="notice" role="status"></p>
                        <section id="role-summary" aria-label="Role overview" hidden></section>
                        <p id="role-permission" role="status" hidden></p>
                        <details id="teach-browser" hidden>
                            <summary>"Teach a portal form"</summary>
                            <p>"Choose a sample page with one text field, dropdown, radio group, date or whole number. Dates and counts need limits. The page stays in this browser."</p>
                            <form id="walkthrough">
                                <label for="guide-duty">"Duty"</label>
                                <select id="guide-duty" required></select>
                                <label for="guide-capability">"Action"</label>
                                <select id="guide-capability" required></select>
                                <label for="guide-file">"Example page (HTML, up to 32 KiB)"</label>
                                <input id="guide-file" type="file" accept=".html,.htm,text/html" required/>
                                <div id="guide-controls"></div>
                                <output id="guide-notice" aria-live="polite"></output>
                                <button id="record-guide" type="submit" disabled>"Add to draft"</button>
                            </form>
                        </details>
                        <form id="role">
                            <details id="role-definition">
                                <summary>"Edit JSON"</summary>
                                <label for="manifest">"Role definition (JSON)"</label>
                                <textarea id="manifest" rows="8" spellcheck="false" required></textarea>
                            </details>
                            <button id="publish" type="submit" disabled>"Publish version"</button>
                        </form>
                        <div id="published-role" role="status" hidden></div>
                        </details>
                        </div>
                    </section>
                    <div class="work-view tools-desk" data-space="tools" hidden>
                        <div class="view-heading"><h1>"Tools & models"</h1></div>
                        <div class="tool-choices" role="tablist" aria-label="Tool settings">
                            <button id="models-tab" type="button" role="tab" aria-controls="models" aria-label="Models and budget" hidden>
                                <svg class="ico" viewBox="0 0 24 24" aria-hidden="true"><path d="m12 3 10 5-10 5L2 8zM2 12l10 5 10-5M2 16l10 5 10-5"/></svg>
                                "Models"<span>" and budget"</span>
                            </button>
                            <button id="mail-tab" type="button" role="tab" aria-controls="mail" hidden>
                                <svg class="ico" viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="5" width="18" height="14" rx="2"/><path d="m4 7 8 6 8-6"/></svg>
                                "Mailboxes"
                            </button>
                            <button id="mcp-tab" type="button" role="tab" aria-controls="mcp" aria-label="MCP servers" hidden>
                                <svg class="ico" viewBox="0 0 24 24" aria-hidden="true"><path d="M9 2v5m6-5v5M5 7h14v4a7 7 0 0 1-14 0zM12 18v4"/></svg>
                                "MCP"<span>" servers"</span>
                            </button>
                            <button id="packages-tab" type="button" role="tab" aria-controls="packages" hidden>
                                <svg class="ico" viewBox="0 0 24 24" aria-hidden="true"><path d="m3 7 9-5 9 5v10l-9 5-9-5zM3 7l9 5 9-5m-9 5v10M7.5 4.5l9 5"/></svg>
                                "Packages"
                            </button>
                            <button id="web-search-tab" type="button" role="tab" aria-controls="web-search" aria-label="Web search" hidden>
                                <svg class="ico" viewBox="0 0 24 24" aria-hidden="true"><circle cx="10" cy="10" r="7"/><path d="m15 15 6 6M3 10h14M10 3c-4 3-4 11 0 14 4-3 4-11 0-14"/></svg>
                                "Web"<span>" search"</span>
                            </button>
                        </div>
                        <div hidden>
                            <section id="models" role="tabpanel" hidden aria-labelledby="models-tab">
                                <p id="model-notice" class="notice" role="status"></p>
                                <div class="model-layout">
                                    <section class="panel model-budget" aria-labelledby="budget-heading">
                                        <div class="tool-heading">
                                            <h2 id="budget-heading">"Daily budget"</h2>
                                            <button type="button" class="quiet" id="refresh-models">"Refresh"</button>
                                            <button type="button" id="model-limit" class="secondary">"Set daily limit"</button>
                                        </div>
                                        <div id="model-balance"></div>
                                    </section>
                                    <section class="model-catalog" aria-labelledby="model-heading">
                                        <div class="tool-heading">
                                            <h2 id="model-heading">"AI models"</h2>
                                            <input type="search" id="model-search" placeholder="Find a model" aria-label="Find a model" hidden/>
                                            <button type="button" id="model-add">"Add model"</button>
                                        </div>
                                        <div id="model-list"></div>
                                    </section>
                                </div>
                                <dialog id="model-editor" aria-labelledby="model-editor-title"></dialog>
                            </section>
                        </div>
                        <div hidden>
                            <section id="mail" class="models" role="tabpanel" hidden aria-labelledby="mail-tab">
                                <div class="tool-heading">
                                    <h2 id="mail-heading">"Mailbox intake"</h2>
                                    <button type="button" class="secondary" id="refresh-mail">"Refresh inboxes"</button>
                                </div>
                                <p id="mail-notice" class="notice" role="status"></p>
                                <div id="mail-picker"></div>
                                <div id="mail-detail"></div>
                            </section>
                        </div>
                        <div hidden>
                            <section id="mcp" role="tabpanel" hidden aria-labelledby="mcp-tab"></section>
                        </div>
                        <div hidden>
                            <section id="web-search" role="tabpanel" hidden aria-labelledby="web-search-tab"></section>
                        </div>
                        <div hidden>
                            <section id="packages" class="packages" role="tabpanel" hidden aria-labelledby="packages-tab">
                                <div class="tool-heading">
                                    <h2 id="package-heading">"Package review"</h2>
                                    <button id="refresh-packages" type="button" class="secondary">"Refresh packages"</button>
                                </div>
                                <label class="package-destination" for="package-seat">"AI employee"
                                    <select id="package-seat"></select>
                                </label>
                                <p id="package-notice" class="notice" role="status"></p>
                                <div id="package-list"></div>
                                <div id="package-controls"></div>
                            </section>
                        </div>
                    </div>
                </div>
                <dialog id="worker-setup" aria-labelledby="setup-title">
                    <div class="drawer-top">
                        <h2 id="setup-title">"Add AI employee"</h2>
                        <button class="icon-button" type="button" data-dismiss="worker-setup" aria-label="Close employee setup"></button>
                    </div>
                    <div id="setup-content"></div>
                </dialog>
                <dialog id="search-dialog" aria-label="Quick search">
                    <div class="command-search"><input type="search" id="query" aria-label="Search tasks, employees and pages" placeholder="Search tasks, employees and pages" autocomplete="off"/>
                        <button type="button" class="icon-button" data-dismiss="search-dialog" aria-label="Close search"></button></div>
                    <div id="quick-results"></div>
                </dialog>
            </main>
        </body>
        </html>
    }.to_html();
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; img-src 'self' data:; font-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    (headers, Html(format!("<!doctype html>{page}")))
}

async fn about() -> impl IntoResponse {
    let page = format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>About OpenEmployee™</title>
  <link rel="icon" type="image/svg+xml" href="/assets/mark.svg">
  <link rel="apple-touch-icon" href="/assets/app-icon.png">
  <link rel="stylesheet" href="/assets/desk.css">
  <style>
    .about-page {{ min-height: 100vh; display: grid; grid-template-columns: minmax(0, 1fr); place-items: center; padding: clamp(1rem, 4vw, 2rem); background: #f7f8f5; color: #18322c; }}
    .about-page > main.about-card:not(#main) {{ width: 100%; max-width: 42rem; padding: clamp(1.25rem, 6vw, 4rem); border: 1px solid #d8e1db; border-radius: 1.25rem; background: #fff; box-shadow: 0 1.5rem 4rem rgb(22 52 44 / 10%); }}
    .about-card h1 {{ margin: 0 0 .75rem; font-size: clamp(2rem, 5vw, 3.5rem); letter-spacing: -.04em; }}
    .about-card p {{ max-width: 34rem; line-height: 1.65; color: #48645a; }}
    .about-card .eyebrow {{ display: flex; align-items: center; margin: 0 0 1.25rem; gap: .65rem; color: #18322c; font-size: 1.25rem; font-weight: 700; letter-spacing: -.04em; }}
    .about-links {{ display: flex; flex-wrap: wrap; gap: .75rem; margin-top: 1.75rem; }}
    .about-links a {{ display: inline-flex; padding: .7rem 1rem; border-radius: .65rem; background: #18322c; color: #fff; text-decoration: none; }}
    .about-links a.secondary {{ background: #edf3ef; color: #18322c; }}
    .about-meta {{ margin-top: 2rem; padding-top: 1rem; border-top: 1px solid #e3ebe5; font-size: .9rem; }}
  </style>
</head>
<body class="about-page">
  <main class="about-card">
    <p class="eyebrow"><img src="/assets/mark.svg" width="32" height="32" alt=""> OpenEmployee™</p>
    <h1>A digital job, with an accountable owner.</h1>
    <p>OpenEmployee helps a company give an AI employee the knowledge, tools and authority needed to do a complete digital job while keeping decisions reviewable and outcomes verifiable.</p>
    <p class="about-meta"><strong>OpenEmployee™ is a trademark of MCP Capital, LLC.</strong><br>Version {}</p>
    <nav class="about-links" aria-label="OpenEmployee links">
      <a href="/">Return to Work Desk</a>
      <a class="secondary" href="https://openemployee.app">Product website</a>
      <a class="secondary" href="https://github.com/OpenEmployee-App/OpenEmployee">Source repository</a>
    </nav>
  </main>
</body>
</html>"#,
        env!("CARGO_PKG_VERSION")
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'self' 'unsafe-inline'; img-src 'self'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    (headers, Html(page))
}

async fn styles() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        concat!(
            include_str!("../assets/desk.css"),
            "\n",
            include_str!("../assets/engineering.css"),
            "\n",
            include_str!("../assets/pull-reviews.css"),
            "\n",
            include_str!("../assets/usage.css"),
            "\n",
            include_str!("../assets/local-admin.css"),
            "\n",
            include_str!("../assets/knowledge.css"),
            "\n",
            include_str!("../assets/calculations.css"),
            "\n",
            include_str!("../assets/onboarding.css"),
            "\n",
            include_str!("../assets/rounds.css"),
            "\n",
            include_str!("../assets/workspace.css"),
            "\n",
            include_str!("../assets/computer.css"),
            "\n",
            include_str!("../assets/private-previews.css"),
            "\n",
            include_str!("../assets/employee-setup.css"),
            "\n",
            include_str!("../assets/peer-desk.css"),
            "\n",
            include_str!("../assets/models.css"),
            "\n",
            include_str!("../assets/mcp-setup.css"),
            include_str!("../assets/search-providers.css"),
            "\n",
            include_str!("../assets/file-sharing.css"),
            "\n",
            include_str!("../assets/kanban.css"),
            "\n",
            include_str!("../assets/task-activity.css"),
            "\n",
            include_str!("../assets/task-meeting.css"),
            "\n",
            include_str!("../assets/learning.css"),
            "\n",
            include_str!("../assets/swarms.css")
        ),
    )
}

async fn private_previews() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/private-previews.js"),
    )
}

async fn computer() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/computer.js"),
    )
}

async fn kanban() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/kanban.js"),
    )
}

async fn commitment_desk() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/commitments.js"),
    )
}

async fn decisions() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/decisions.js"),
    )
}

async fn employee_labels() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/employee-labels.js"),
    )
}

async fn queue_relationship() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/queue-relationship.js"),
    )
}

async fn learning() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/learning.js"),
    )
}

async fn request_actions() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/request-actions.js"),
    )
}

async fn task_usage() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/task-usage.js"),
    )
}

async fn issue_publication() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/issue-publication.js"),
    )
}

async fn issue_import() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/issue-import.js"),
    )
}

async fn task_meeting() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/task-meeting.js"),
    )
}

async fn swarms() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/swarms.js"),
    )
}

async fn model_recovery() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/model-recovery.js"),
    )
}

async fn task_activity() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/task-activity.js"),
    )
}

async fn employee_tools() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/employee-tools.js"),
    )
}

async fn workspace() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/workspace.js"),
    )
}

async fn employee_setup() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/employee-setup.js"),
    )
}

async fn font() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "font/woff2")],
        include_bytes!("../assets/fonts/dm-sans.woff2").as_slice(),
    )
}

async fn product_mark() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/svg+xml")],
        include_str!("../assets/mark.svg"),
    )
}

async fn product_icon() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/png")],
        include_bytes!("../assets/app-icon.png").as_slice(),
    )
}

async fn landscape() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/svg+xml")],
        include_str!("../assets/hills.svg"),
    )
}

async fn client() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/desk.js"),
    )
}

async fn mobile_pairing() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/mobile-pairing.js"),
    )
}

/// Supplied at router assembly, never selected by request headers or a user setting.
#[derive(Clone, Copy)]
pub struct ReviewProofScript(pub &'static str);

async fn review_proof(script: Option<axum::Extension<ReviewProofScript>>) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        script.map_or(
            include_str!("../assets/review-proof.js"),
            |axum::Extension(ReviewProofScript(source))| source,
        ),
    )
}

async fn brief_math() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/brief-math.js"),
    )
}

async fn pull_reviews() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/pull-reviews.js"),
    )
}

async fn engineering() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/engineering.js"),
    )
}

async fn onboarding() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/onboarding.js"),
    )
}

async fn duty_examples() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/duty-examples.js"),
    )
}

async fn team_exercise() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/team-exercise.js"),
    )
}

async fn onboarding_handoff() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/onboarding-handoff.js"),
    )
}

async fn handbooks() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/handbooks.js"),
    )
}

async fn qualification() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/qualification.js"),
    )
}

async fn rounds() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/rounds.js"),
    )
}

async fn peer_desk() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/peer-desk.js"),
    )
}

async fn peer_offer() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/peer-offer.js"),
    )
}

async fn round_schedules() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/round-schedules.js"),
    )
}

async fn round_plan() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/round-plan.js"),
    )
}

async fn support_review() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/support-review.js"),
    )
}

async fn mail() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/mail.js"),
    )
}

async fn imports() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/imports.js"),
    )
}

async fn source_signin() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/source-signin.js"),
    )
}

async fn sources() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/sources.js"),
    )
}

async fn collection_access() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/collection-access.js"),
    )
}

async fn knowledge() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/knowledge.js"),
    )
}

async fn corrections() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/corrections.js"),
    )
}

async fn calculations() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/calculations.js"),
    )
}

async fn precedence() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/precedence.js"),
    )
}

async fn media() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/media.js"),
    )
}

async fn assistant() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/assistant.js"),
    )
}

async fn organization() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/organization.js"),
    )
}

async fn usage() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/usage.js"),
    )
}

async fn usage_export() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/usage-export.js"),
    )
}

async fn usage_statement() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/usage-statement.js"),
    )
}

async fn usage_apps() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/usage-apps.js"),
    )
}

async fn sign_ins() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/sessions.js"),
    )
}

async fn passkeys() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/passkeys.js"),
    )
}

async fn local_admin() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/local-admin.js"),
    )
}

async fn linear_assignments() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/linear-assignments.js"),
    )
}

async fn linear_assignees() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/linear-assignees.js"),
    )
}

async fn chat_apps() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/chat-apps.js"),
    )
}

async fn webex_setup() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/webex-setup.js"),
    )
}

async fn mattermost_setup() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/mattermost-setup.js"),
    )
}

async fn zoom_setup() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/zoom-setup.js"),
    )
}

async fn discord_setup() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/discord-setup.js"),
    )
}

async fn matrix_setup() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/matrix-setup.js"),
    )
}

async fn rocket_chat() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/rocket-chat.js"),
    )
}

async fn cliq_setup() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/cliq-setup.js"),
    )
}

async fn line_works() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/line-works.js"),
    )
}

async fn gateway() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/gateway.js"),
    )
}

async fn hooks() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/hooks.js"),
    )
}

async fn mcp_setup() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/mcp-setup.js"),
    )
}

async fn search_providers() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/search-providers.js"),
    )
}

async fn models() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/models.js"),
    )
}

async fn file_sharing() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/file-sharing.js"),
    )
}

async fn files() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/files.js"),
    )
}

async fn packages() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/packages.js"),
    )
}

async fn role_library() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("../assets/role-library.js"),
    )
}

async fn teaching() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        concat!(
            include_str!("../../guest/src/forms.js"),
            "\n",
            include_str!("../assets/teaching.js")
        ),
    )
}
