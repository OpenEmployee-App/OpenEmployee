# Personal assistant

An employee can hold a private conversation, ask for a draft, or research a
question in a collection they can already read. Each message starts one
bounded run on the worker model client. A conversation has no worker
principal, app credentials, background schedule or permission to act.
It does not occupy a worker seat.

## Before the first conversation

The operator configures the credential key, a company daily model budget
and a model profile with a per-call ceiling. The model's source policy must
permit `assistant.private`. For research, also allow `knowledge.search` and
`knowledge.collection.<UUID>` for the selected collection. Company controls
must permit those sources and `model.assistant`. The profile must be available
company-wide or to the employee's selected team. A seat-only entitlement
does not grant an employee model access.

1. Connect to the Work Desk as yourself and open **Knowledge > Personal
   assistant**. An operator-issued session alone cannot open conversations.
   Verify your identity with the private Slack or Teams challenge under
   **My identity**, or use an independently verified company sign-in.
2. Leave **No company sources** selected for drafting, or choose one active
   published or synchronized collection. Select the model, review what it
   will receive and confirm consent. **Start private conversation** creates
   an empty thread without sending a model request.
3. Enter a message and choose **Send message**. For example, ask which
   travel expenses require approval. Use **Check source** to inspect a quoted
   passage. Ask a follow-up in the same thread, such as who can approve an
   exception. If the evidence is missing, ask the responsible person.
4. To involve another team, open **Assign work or request a review**.
   Choose a worker and handling option. Write a separate task title and,
   if needed, the outcome you want and a deadline in the displayed time
   zone. Directory visibility alone does not give you permission to
   assign a task.
5. When the latest reply is a **Draft** in a conversation with **No company
   sources**, select **Choose draft text**. Highlight part of one line
   and select **Use selected text**. Correct it in **Draft excerpt**
   or choose **Remove excerpt**. Changing the AI employee clears the
   selection. Other replies and conversations with company sources require
   a separately written request. The task may outlive your source access.
6. Choose **Review request**. Check the worker, handling, excerpt and exact
   terms, then check the sharing box and choose **Send request**.
   **Edit request** clears consent. Only the final displayed excerpt goes
   into the task. The private draft keeps its original wording.

**Hold for a human reviewer** is the default. It creates a waiting task
with no automatic wake; a permitted reviewer decides whether to release it.
**Queue for the worker** assigns ordinary work subject to the worker's own
authority. Only the reviewed request (including the optional excerpt) and
requester identity go to the destination. The task receives no other
messages, evidence, source access, approval, credential or standing
delegation. A suggestion
to escalate from the model has no effect by itself. The outcome and date
are requested instructions. They do not create an external promise,
reserve capacity, approve a write or automatically mark work complete.

If you send a follow-up in another tab, wait for the reply and reopen
the conversation before assigning new work. The request must reference
the latest completed turn. If the conversation expires or source access
lapses while an assignment is waiting, the assignment cannot commit.

If the connection drops, check the saved reply or shared tasks first.
These checks do not repeat a paid message or submit a task. If the
assignment is still uncertain, **Retry same request** reuses the exact
destination, handling, title, excerpt, outcome and deadline. Editing a request
requires fresh consent.
After leaving this screen, check shared tasks before making a new request.

## Privacy and recovery

The selected model receives the current message, earlier exchanges and
applicable evidence with each send. Use a model approved for that data.
The assistant can retain up to 24 exchanges and 24 distinct supporting
passages per thread. Search considers up to five matches for each new
message while space remains. Company answers require exact quoted
passages. The model can also draft, ask for clarification, acknowledge
insufficient evidence or propose escalation. It cannot issue tool calls.

Conversation text is encrypted with the installation's credential key.
Only a currently verified session of the owner can retrieve it through
the API. Reopening, following up, sharing and completing a run check current
access to **every** source used, including material never explicitly cited.
A source revision, changed collection binding, missing upstream permission
or unavailable model can prevent reuse. Start a fresh thread under current
permissions. A verified owner can still forget inaccessible threads.

**Forget conversation** deletes the encrypted exchanges and private task
links. If a request is still waiting for its destination, forgetting the
conversation prevents it from creating a task. Previously shared tasks
remain available to their recipients. Threads expire 30 days
after creation. Follow-ups do not extend this date. A message still waiting
for budget when the thread expires cannot reserve a new charge. An answer
already in progress cannot restore the conversation.

The live executor and the conversation list each remove up to 64 expired
threads per pass, skipping busy rows for a later pass. If neither runs,
expired data remains stored but unavailable until cleanup resumes.
Model usage and search metadata follow their own retention rules.
No assistant message is saved as a query phrase. A model processor and
existing backup copies can have separate retention rules.

Keep the credential key with the private backup under operator control.
Restoring a snapshot removes expired threads, discards unpublished turns
and revokes existing sessions. It preserves the original expiry of current
threads and requires fresh identity verification and current access before reuse.
The company usage view accounts for **Personal assistant** calls. Capacity
is reserved before dispatch, including failed or interrupted calls.

## HTTP interface

Use a verified employee Bearer session and JSON. Paths are relative to
`/api/v1/assistant`. Responses are private and not cacheable.

- `GET` lists the owner's thread IDs, revisions and dates, newest first.
  Pass the last ID as `before` for the next 50. `configured` reports whether
  the installation has its credential key.
- `POST` takes a new UUID `id`, a model profile UUID `profile`, optional
  `team` and `collection` UUIDs and `consent: true`.
- `GET /{id}` opens the conversation. `DELETE /{id}` forgets it.
- `POST /{id}/messages` takes `message` (up to 4096 bytes), a new
  `request_id` UUID and `expected_revision`. An incomplete request can
  hold the turn slot for two minutes. Reopen after an interrupted call;
  a reused reservation cannot dispatch twice. A new request can incur a
  new charge.
- `POST /{id}/handoffs` takes a separate `request_id` UUID,
  `expected_revision`, `seat`, `title` (up to 200 bytes),
  `destination` (`human_review` or `worker`) and `share: true`.
  Optionally include `outcome` (one line, 1-1000 UTF-8 bytes) and
  `deadline` (a future RFC 3339 timestamp with a UTC offset). Each may
  be omitted independently. The worker receives the date in UTC. A new
  request must still meet its deadline when the task is saved. A retry
  of an already saved request can recover it after the deadline.
  Changing the terms under a used request ID returns 409.
  Optional `draft` takes `excerpt` (a contiguous part of the last draft)
  and an optional `correction` that replaces it in the shared text. Both
  are trimmed single lines of 1–1,000 UTF-8 bytes. The API checks the
  encrypted draft, conversation revision, source-free thread, requester
  grant and exact task recipient. A correction cannot make a cited
  answer eligible. For example, the task receives only "Visit Tuesday."
  for `"draft":{"excerpt":"Visit Monday.","correction":"Visit Tuesday."}`.
  While the reviewed revision is still current, retry with the same ID
  and body to recover the task without creating a second one. If the
  conversation has advanced, check `GET /{id}/handoffs` before starting
  a new request. It lists up to 50 recent shared tasks and their status.
