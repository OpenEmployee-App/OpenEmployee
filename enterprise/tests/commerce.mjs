// Opt-in private rehearsal. The website fixture owns the ephemeral signer in
// memory. Only the public verifier enters this isolated Enterprise debug build.
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { createHash, randomUUID } from "node:crypto";
import { once } from "node:events";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { isAbsolute, join, relative, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const siteCommit = "e616baea4950a8cb9f0fb32a0ff737f441207041";
const repo = fileURLToPath(new URL("../../", import.meta.url));
const { values: args } = parseArgs({
  options: {
    website: { type: "string" },
    scratch: { type: "string" },
    postgres: { type: "string" },
    port: { type: "string" },
    "comparison-binary": { type: "string" },
    "comparison-sha256": { type: "string" },
  },
});
assert(
  args.website && args.scratch && args.postgres && args.port,
  "Pass --website CHECKOUT --scratch PRIVATE_DIRECTORY --postgres FIXTURE_CONTAINER --port LOOPBACK_PORT.",
);
assert(/^[a-zA-Z0-9_.-]+$/.test(args.postgres) && /^\d{1,5}$/.test(args.port));
assert(isAbsolute(args.scratch), "Use an absolute private scratch path.");
const website = realpathSync(args.website);
const scratch = realpathSync(args.scratch);
const comparison = args["comparison-binary"];
const comparisonDigest = args["comparison-sha256"];
if (comparison !== undefined || comparisonDigest !== undefined) {
  assert(
    comparison && isAbsolute(comparison) && /^[0-9a-f]{64}$/.test(comparisonDigest),
    "A comparison requires an absolute binary path and its independently verified SHA-256.",
  );
  assert.equal(hashFile(comparison), comparisonDigest, "Unexpected comparison executable");
}
for (const dir of [repo, website]) {
  assert(
    relative(dir, scratch).startsWith("../"),
    "Use private scratch space outside both repositories.",
  );
}
process.umask(0o077);
const work = mkdtempSync(join(scratch, "lifecycle-"));
const target = join(scratch, "target");
const binary = join(target, "debug", "openemployee");
const control = "enterprise/policy";
const license = "enterprise/license";
// The website fixture replaces global fetch and owns all provider calls.
// Reserve this original HTTP client for the loopback Rust service.
const http = globalThis.fetch;
function hash(bytes) {
  return createHash("sha256").update(bytes).digest("hex");
}
function hashFile(path) {
  return hash(readFileSync(path));
}
const command = (cmd, argv, opts = {}) =>
  execFileSync(cmd, argv, {
    cwd: work,
    encoding: "utf8",
    timeout: 60000,
    stdio: ["pipe", "pipe", "pipe"],
    ...opts,
  });
const docker = (...argv) => command("docker", argv).trim();
const log = console.log;

async function setup() {
  assert.equal(docker("port", args.postgres, "5432/tcp"), "127.0.0.1:" + args.port);
  const web = join(work, "site");
  mkdirSync(web);
  const archive = command(
    "git",
    [
      "-C",
      website,
      "archive",
      siteCommit,
      "tests",
      "scripts",
      "workers",
      "src/data",
      "package.json",
      "package-lock.json",
    ],
    { encoding: "buffer", maxBuffer: 32 * 1024 * 1024 },
  );
  command("tar", ["-xf", "-", "-C", web], { input: archive });
  const json = (path) => JSON.parse(readFileSync(join(web, path)));
  const version = json("package-lock.json").packages["node_modules/stripe"].version;
  symlinkSync(resolve(website, "node_modules"), join(web, "node_modules"));
  assert.equal(json("node_modules/stripe/package.json").version, version);
  log("Website", siteCommit, "Node", process.version, "Stripe SDK", version);
  log("Application", command("git", ["-C", repo, "rev-parse", "HEAD"]).trim());
  log("Compiler", command("rustc", ["--version"], { cwd: repo }).trim());
  log("Rehearsal SHA-256", hash(readFileSync(fileURLToPath(import.meta.url))));
  log("PostgreSQL fixture", docker("exec", args.postgres, "postgres", "--version"));
  command(
    process.execPath,
    [
      "--experimental-strip-types",
      "--test",
      "tests/commerce.test.mjs",
      "tests/signature.test.mjs",
      "tests/issuer-store.test.mjs",
    ],
    { cwd: web, stdio: "inherit" },
  );
  const { fixture } = await import(pathToFileURL(join(web, "tests/fixture.mjs")));
  const { purchase } = await import(pathToFileURL(join(web, "tests/agreed-order.mjs")));
  return { f: await fixture(), purchase };
}

async function build(f) {
  const verifier = Buffer.from(await crypto.subtle.exportKey("raw", f.publicKey));
  const allow = ["PATH", "HOME", "RUSTUP_HOME", "CARGO_HOME", "TMPDIR", "CARGO_BUILD_JOBS"];
  command("cargo", ["build", "--locked", "--offline", "--manifest-path", "enterprise/Cargo.toml"], {
    cwd: repo,
    stdio: "inherit",
    timeout: 1800000,
    env: {
      ...Object.fromEntries(allow.filter((k) => process.env[k]).map((k) => [k, process.env[k]])),
      CARGO_TARGET_DIR: target,
      CARGO_PROFILE_DEV_DEBUG: "0",
      CARGO_INCREMENTAL: "0",
      OPENEMPLOYEE_ENTITLEMENT_PUBLIC_KEY: verifier.toString("base64url"),
      OPENEMPLOYEE_ENTITLEMENT_KEY_ID: "preview-fixture",
    },
  });
  log("Test verifier SHA-256", hash(verifier));
  log("Enterprise debug executable SHA-256", hashFile(binary));
}

async function installation(name, use) {
  const id = "oe_pay_" + randomUUID().replaceAll("-", "");
  const env = {
    PATH: process.env.PATH,
    TMPDIR: work,
    DATABASE_URL: "postgres://openemployee:openemployee_fixture@127.0.0.1:" + args.port + "/" + id,
  };
  const db = (op) => docker("exec", args.postgres, op, "-U", "openemployee", id);
  const cli = (...argv) => command(binary, argv, { env }).trim();
  const status = () => JSON.parse(cli("license", "status"));
  const tokenFile = join(work, name + ".bootstrap");
  db("createdb");
  try {
    cli("bootstrap", "--company", name, "--administrator", "Local operator", "--token-file", tokenFile);
    const token = readFileSync(tokenFile, "utf8").trim();
    const company = status();
    assert.equal(company.state, "unlicensed");
    const serve = async (perform) => {
      const server = spawn(binary, ["serve", "--listen", "127.0.0.1:0"], {
        cwd: work,
        env,
        stdio: ["ignore", "pipe", "inherit"],
      });
      try {
        const [ready] = await once(server.stdout, "data", { signal: AbortSignal.timeout(30000) });
        const port = Number(ready.toString().match(/127\.0\.0\.1:(\d+)/)?.[1]);
        assert(port > 0);
        const api = async (path, body, expected = 200, actor = token) => {
          const reply = await http("http://127.0.0.1:" + port + "/api/v1/" + path, {
            method: body === undefined ? "GET" : "POST",
            redirect: "error",
            signal: AbortSignal.timeout(10000),
            headers: {
              authorization: "Bearer " + actor,
              "content-type": "application/json",
              "idempotency-key": randomUUID(),
            },
            body: JSON.stringify(body),
          });
          assert.equal(reply.status, expected, path + " returned " + reply.status);
          if (expected !== 200) {
            await reply.body?.cancel();
            return;
          }
          if (path === license) assert.match(reply.headers.get("cache-control"), /no-store/);
          return reply.json();
        };
        await perform(api);
      } finally {
        if (server.exitCode === null && server.signalCode === null) {
          const exit = once(server, "exit");
          server.kill("SIGINT");
          const timeout = setTimeout(() => server.kill("SIGKILL"), 20000);
          try {
            await exit;
          } finally {
            clearTimeout(timeout);
          }
        }
      }
    };
    const rejectPreview = (file) => {
      if (!comparison) return;
      assert.equal(hashFile(comparison), comparisonDigest, "Comparison executable changed");
      const identity = JSON.parse(command(comparison, ["license", "verifier"], { env: {} }));
      assert.match(identity.entitlement_key_id, /^oe-v1-[a-f0-9]{24}$/);
      assert.equal(identity.entitlement_key_id, "oe-v1-" + identity.entitlement_public_key_sha256.slice(0, 24));
      const probe = spawnSync(comparison, ["license", "import", file], {
        cwd: work, env, timeout: 60000, encoding: "utf8",
      });
      assert.equal(probe.status, 1);
      assert.equal(probe.stdout, "");
      assert.match(probe.stderr, /invalid entitlement/i);
      const saved = status();
      assert.equal(saved.state, "unlicensed");
      assert.equal(saved.pending, null);
      assert.equal(saved.effective, null);
      log("PASS: comparison build refused the same organization's preview term without installing it.",
        identity.entitlement_key_id, comparisonDigest);
    };
    await use({ cli, status, serve, rejectPreview, organization: company.organization_id });
  } finally {
    db("dropdb");
  }
}

async function order(f, purchase) {
  const request = purchase(5, "month");
  const db = f.env.DB;
  const numbers = () =>
    db
      .prepare("SELECT revision,paid_band FROM terms ORDER BY revision")
      .all()
      .results.map((row) => [row.revision, row.paid_band]);
  const event = async (id, options = {}) =>
    assert.equal((await f.event({ id, ...options })).status, 200);
  assert.equal((await f.api("checkout", request)).status, 200);
  assert.equal((await f.api("checkout", request)).status, 200);
  assert.equal(f.checkoutCount, 1);
  assert.equal(f.amount, 50000);
  await event("open", { kind: "checkout.session.completed", checkoutPaid: false, settled: false });
  assert.deepEqual(numbers(), []);
  await event("settled");
  await event("settled");
  await event("retry-again");
  assert.deepEqual(numbers(), [[1, 5]]);
  const id = f.id;
  const login = async (email) => {
    assert.equal((await f.api("login", { email })).status, 200);
    await f.drain();
    const token = f.mail.at(-1).text.match(/#token=([a-f0-9-]+)/)?.[1];
    assert(token);
    const session = await f.api("redeem", { token });
    assert.equal(session.status, 200);
    return session.headers.get("set-cookie").split(";")[0];
  };
  const buyer = await login(request.contact);
  const agreement = await f.api("agreement", { id }, buyer);
  assert.equal(agreement.status, 200);
  const record = await agreement.text();
  assert.ok(
    record.includes(request.customer) && record.includes(request.disclosure) && record.includes(id),
    "Accepted business order must be recoverable before installation",
  );
  const invite = async (email) => {
    assert.equal((await f.api("invite", { id, email }, buyer)).status, 200);
    await f.drain();
    return login(email);
  };
  const first = await invite("first@example.invalid");
  assert.equal((await f.api("billing", { id }, first)).status, 403);
  assert.equal((await f.api("agreement", { id }, first)).status, 403);
  assert.equal((await f.api("billing", { id }, buyer)).status, 200);
  log(
    "PASS: accepted five-seat monthly order, unpaid redirect, duplicate paid events and buyer-only agreement.",
  );
  return async (organization, other) => {
    const download = async (session, revision) => {
      const response = await f.api("download", { id, revision }, session);
      assert.equal(response.status, 200);
      assert.match(response.headers.get("cache-control"), /no-store/);
      return response.text();
    };
    assert.equal((await f.api("activate", { id, organization }, buyer)).status, 403);
    assert.equal((await f.api("activate", { id, organization }, first)).status, 200);
    await f.drain();
    const current = await download(first, 1);
    const tech = await invite("second@example.invalid");
    assert.equal((await f.api("download", { id }, first)).status, 404);
    assert.equal((await f.api("transfer", { id }, first)).status, 404);
    assert.equal((await f.api("activate", { id, organization: other }, tech)).status, 409);
    assert.equal((await f.api("transfer", { id }, tech)).status, 200);
    await f.drain();
    const [notice] = f.mail.filter((item) => item.subject.endsWith("Installation transfer review"));
    assert(
      notice.text.includes(organization) && notice.text.includes(id) && !notice.text.includes(current),
    );
    assert.ok(current === (await download(tech, 1)), "Transfer review changed signed bytes");
    log(
      "PASS: replaced IT contact; independent transfer review preserved original binding and download.",
    );

    f.setStatus("past_due");
    await event("failed", { number: 2, kind: "invoice.payment_failed" });
    assert.deepEqual(numbers(), [[1, 5]]);
    f.setStatus("active");
    f.setSeats(8);
    await event("increase", { number: 2, invoiceId: "proration", proration: true });
    assert.deepEqual(numbers(), [[1, 5]]);
    const band = () => db.prepare("SELECT band FROM orders WHERE id=?").bind(id).first().band;
    assert.equal(band(), 8);
    f.setSeats(6);
    await event("renewal", { number: 2 });
    await event("renewal-retry", { number: 2 });
    await event("older", { number: 1, paidSeats: 5 });
    assert.equal(band(), 6);
    assert.deepEqual(numbers(), [
      [1, 5],
      [2, 6],
    ]);
    const renewal = await download(tech, 2);
    assert.ok(renewal === (await download(tech)), "Unspecified download must return the latest file");
    const cutoff = db.prepare("SELECT end FROM terms WHERE revision=2").first().end;
    const status = () => db.prepare("SELECT status FROM orders WHERE id=?").bind(id).first().status;
    // The portal can schedule cancellation by timestamp after a seat change.
    f.setCancelAt(cutoff);
    await event("scheduled", { kind: "customer.subscription.updated" });
    await event("same-cutoff", { kind: "customer.subscription.updated" });
    assert.equal(status(), "canceling");
    assert.equal(band(), 6);
    const notices = f.mail.filter((m) => m.subject.includes("renewal canceled"));
    assert.equal(notices.length, 1);
    assert.ok(notices[0].text.includes(new Date(cutoff * 1000).toISOString().slice(0, 10) + " UTC"));
    f.setCancelAt(null);
    await event("resumed", { kind: "customer.subscription.updated" });
    assert.equal(status(), "active");
    assert.ok(renewal === (await download(tech, 2)), "Resumption rewrote a paid term");
    // The fixture's undated subscription defaults to the first invoice end.
    // Retain the second cutoff when the provider returns both cancellation fields.
    f.setCancelAt(cutoff);
    f.setStatus("canceling");
    await event("canceling", { kind: "customer.subscription.updated" });
    assert.equal(status(), "canceling");
    f.setStatus("canceled");
    await event("canceled", { kind: "customer.subscription.deleted" });
    assert.equal(status(), "canceled");
    await event("refund", { kind: "charge.refunded" });
    assert.equal(db.prepare("SELECT count(*) n FROM events WHERE id='refund'").first().n, 0);
    assert.equal(f.mail.filter((m) => m.subject.includes("renewal canceled")).length, 1);
    log("PASS: dated cancellation, retry, resumption and final cancellation at the same cutoff sent one notice.");
    assert.deepEqual(numbers(), [
      [1, 5],
      [2, 6],
    ]);
    assert.ok(
      renewal === (await download(tech, 2)) && current === (await download(tech, 1)),
      "Cancellation must not rewrite either paid term",
    );
    log(
      "PASS: delinquency and 5-to-8 proration created no term; renewal paid for 6. Cancellation preserved both. Refund callback unsupported.",
    );
    return { current, renewal };
  };
}

async function roster(api) {
  const employee = await api("employees", { label: "Human reviewer" });
  const human = (await api("employees/" + employee.id + "/session", {})).token;
  await api(license, undefined, 403, human);
  await api("enterprise/seat-coverage", undefined, 403, human);
  const team = await api("teams", { label: "Customer support" });
  const model = await api("models", {
    profile: {
      label: "Offline",
      model: "fixture",
      endpoint: "http://127.0.0.1:1/v1/chat/completions",
      max_call_micros: 0,
      data: { scope: "all_authorized" },
    },
  });
  const role = JSON.parse(readFileSync(join(repo, "fixtures/roles/customer-support.json")));
  const digest = (await api("roles", role)).digest;
  const create = (name, mode) =>
    api("seats", {
      name,
      mode,
      role: role.role,
      digest,
      primary: model.id,
      team_id: team.id,
      company_requests: false,
      bindings: [],
      start_paused: false,
    });
  await api(control, {
    expected_revision: 0,
    rules: { require_release_signoff: true, deny_capabilities: ["workspace.preview"] },
  });
  let last;
  for (let i = 0; i < 7; i++) {
    last = await create("Production " + i, "supervised");
    assert(last.paused && last.release_pending);
  }
  await create("Practice", "shadow");
  const stats = await api("enterprise/seat-coverage");
  assert.equal(stats.paused_production, 7);
  assert.equal(stats.configured_production, 7);
  assert.equal(stats.excluded_shadow, 1);
  log("PASS: seven paused workers with no runtime cap; shadow and human excluded.");
  const workspace = "workspaces/" + last.id;
  await api(workspace + "/archive", {}, 403, human);
  await api(workspace + "/archive", {}, 204);
  const archived = await api("enterprise/seat-coverage");
  assert.equal(archived.configured_production, 6);
  assert.equal(archived.excluded_retired, 1);
  const retired = await api(workspace + "/status");
  assert(retired.retired_until && retired.disabled && retired.paused && !retired.provider);
  await api(workspace + "/restore", {}, 403, human);
  await api(workspace + "/restore", {}, 204);
  const restored = await api(workspace + "/status");
  assert(!restored.disabled && restored.paused && restored.release_pending);
  assert(!restored.retired_until && !restored.provider);
  const returned = await api("enterprise/seat-coverage");
  assert.equal(returned.configured_production, 7);
  assert.equal(returned.paused_production, 7);
  assert.equal(returned.excluded_retired, 0);
  log("PASS: host-free retirement and paused restore changed coverage 7 to 6 to 7; signoff retained.");
  return last.id;
}

function previewIssuer(f, organization, series) {
  return async (revision, start, end) => {
    const response = await f.env.ISSUER.fetch("https://issuer.internal/issue", {
      method: "POST",
      headers: { "x-environment": "preview" },
      body: JSON.stringify({
        organization_id: organization,
        license_id: series,
        revision,
        start,
        end,
      }),
    });
    assert.equal(response.status, 200);
    return response.text();
  };
}

async function checkIntervals(f, installation) {
  // These are independent corrections to a test series, not invoices.
  const series = randomUUID();
  const issue = previewIssuer(f, installation.organization, series);
  const start = Math.floor(Date.now() / 1000) - 1;
  const day = 86400;
  let last;
  await installation.serve(async (api) => {
    let revision = 0;
    for (const interval of [14 * day, 31 * day, 365 * day, 1096 * day, 47 * day + 123]) {
      const end = start + interval;
      const key = await issue(++revision, start, end);
      const status = await api(license, { key });
      assert.equal(status.state, "active");
      assert.equal(status.pending, null);
      assert.equal(status.effective.license_id, series);
      assert.equal(status.effective.revision, revision);
      assert.equal(Date.parse(status.effective.valid_from), start * 1000);
      assert.equal(Date.parse(status.effective.valid_until), end * 1000);
      last = status.effective;
    }
  });
  assert.deepEqual(installation.status().effective, last);
  log("PASS: preview signer and offline import preserved trial, month, year, multi-year and custom intervals to the second.");
}

async function check(f, activate, first, other) {
  const { current, renewal } = await activate(first.organization, other.organization);
  assert.notEqual(first.organization, other.organization);
  const file = join(work, "renewal.jws");
  writeFileSync(file, renewal, { mode: 0o600 });
  first.rejectPreview(file);
  const pending = JSON.parse(first.cli("license", "import", file));
  assert.equal(pending.state, "pending");
  assert.equal(pending.effective, null);
  assert.equal(pending.pending.revision, 2);
  await other.serve(async (api) => {
    for (const key of [current, renewal]) await api(license, { key }, 422);
    assert.equal((await api(license)).state, "unlicensed");
  });
  let seat, adminId, series;
  await first.serve(async (api) => {
    await api("enterprise/supervision", undefined, 402);
    const active = await api(license, { key: current });
    assert.equal(active.state, "active");
    assert.equal(active.effective.revision, 1);
    assert.equal(active.effective.organization_id, first.organization);
    assert.equal(active.effective.valid_until, active.pending.valid_from);
    series = active.effective.license_id;
    assert.equal(series, active.pending.license_id);
    assert.deepEqual((await api(license, { key: renewal })).pending, active.pending);
    await api(license, { key: current + "x" }, 422);
    assert.deepEqual((await api(license)).effective, active.effective);
    log(
      "PASS: CLI pending first, API activation, retry, corrupted file and wrong-organization refusal on two PostgreSQL installations.",
    );
    adminId = (await api("session")).id;
    seat = await roster(api);
  });
  assert.equal(first.status().seat_coverage.configured_production, 7);
  // The fixture's invoice intervals last an hour. Exercise expiry using a
  // distinct, explicitly signed correction, never by changing a stored invoice.
  const issue = previewIssuer(f, first.organization, series);
  await first.serve(async (api) => {
    assert.equal((await api(license)).pending.revision, 2);
    const now = Math.floor(Date.now() / 1000);
    const corrected = await issue(3, now - 1, now + 5);
    const shortened = await api(license, { key: corrected });
    assert.equal(shortened.effective.revision, 3);
    assert.equal(shortened.pending, null);
    const deadline = Date.now() + 15000;
    while ((await api(license)).state !== "expired") {
      assert(Date.now() < deadline);
      await delay(200);
    }
    await api("enterprise/supervision", undefined, 402);
    await api(control, { expected_revision: 1, rules: {} }, 402);
    await api("seats/" + seat + "/pause", { paused: false }, 409);
    await api(license, { key: corrected }, 422);
    for (const key of [current, renewal]) assert.equal((await api(license, { key })).state, "expired");
    assert.equal((await api(license)).seat_coverage.configured_production, 7);
    const file = join(work, "recovered.admin");
    first.cli("recovery-session", "--administrator", adminId, "--token-file", file);
    const recovery = readFileSync(file, "utf8").trim();
    assert.equal((await api("session", undefined, 200, recovery)).id, adminId);
    const held = await api(control, undefined, 200, recovery);
    assert.equal(held.rules.require_release_signoff, true);
    const start = Math.floor(Date.now() / 1000);
    const replacement = await issue(4, start, start + 3600);
    const revived = await api(license, { key: replacement }, 200, recovery);
    assert.equal(revived.effective.revision, 4);
    assert.equal(revived.state, "active");
    await api("enterprise/supervision", undefined, 200, recovery);
    assert.deepEqual(await api(control, undefined, 200, recovery), held);
    await api("seats/" + seat + "/pause", { paused: false }, 409, recovery);
    log(
      "PASS: restart, signed shortening, real expiry, stale retries, retained release restriction, local recovery and fresh revision.",
    );
  });
  await checkIntervals(f, other);
}

let f;
try {
  const setupResult = await setup();
  f = setupResult.f;
  const activate = await order(f, setupResult.purchase);
  await build(f);
  await installation("First", (first) =>
    installation("Other", (other) => check(f, activate, first, other)),
  );
} finally {
  f?.done();
  rmSync(work, { recursive: true, force: true });
}
