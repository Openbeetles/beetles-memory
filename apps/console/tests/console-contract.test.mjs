import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";

import * as esbuild from "../node_modules/esbuild/lib/main.js";
import { compile as compileSvelte } from "../node_modules/svelte/src/compiler/index.js";
import { render as renderSvelte } from "../node_modules/svelte/src/server/index.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const CONSOLE_ROOT = path.resolve(__dirname, "..");
const FIXTURE_PATH = path.join(__dirname, "fixtures", "console-contract-snapshots.json");
const SNAPSHOTS = JSON.parse(fs.readFileSync(FIXTURE_PATH, "utf8"));

function createSvelteSsrPlugin() {
  return {
    name: "svelte-ssr-test",
    setup(build) {
      build.onResolve({ filter: /^@tauri-apps\/api\/core$/ }, () => ({
        path: "tauri-core-stub",
        namespace: "tauri-stub",
      }));
      build.onLoad({ filter: /.*/, namespace: "tauri-stub" }, () => ({
        contents: `
          export async function invoke(cmd, args) {
            return await globalThis.__BM_TEST_TAURI_INVOKE__(cmd, args);
          }
        `,
        loader: "js",
      }));
      build.onLoad({ filter: /\.svelte$/ }, async (args) => {
        const source = fs.readFileSync(args.path, "utf8");
        const compiled = compileSvelte(source, {
          filename: args.path,
          generate: "server",
        });
        return {
          contents: compiled.js.code,
          loader: "js",
          resolveDir: path.dirname(args.path),
        };
      });
    },
  };
}

async function importBundled(relEntry) {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "bm-console-test-"));
  const outFile = path.join(tmpDir, "bundle.mjs");
  try {
    await esbuild.build({
      entryPoints: [path.join(CONSOLE_ROOT, relEntry)],
      bundle: true,
      format: "esm",
      platform: "node",
      outfile: outFile,
      plugins: [createSvelteSsrPlugin()],
      conditions: ["svelte", "node", "import", "default"],
      mainFields: ["svelte", "module", "main"],
      logLevel: "silent",
    });
    const mod = await import(`${pathToFileURL(outFile).href}?t=${Date.now()}-${Math.random()}`);
    return mod;
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

test("WorkbenchPage SSR renders populated and null-counts Rust snapshots without TypeError", async () => {
  const [{ copy }, { default: WorkbenchPage }] = await Promise.all([
    importBundled("src/lib/i18n.ts"),
    importBundled("src/pages/WorkbenchPage.svelte"),
  ]);

  const readyOut = renderSvelte(WorkbenchPage, {
    props: {
      t: copy["zh-CN"],
      lang: "zh-CN",
      report: SNAPSHOTS.workbenchReady,
      backendConnected: true,
      loading: false,
      error: "",
      onRefresh: () => {},
    },
  });
  assert.match(readyOut.body, /macOS 桌面独立记忆/);
  assert.doesNotMatch(readyOut.body, /target-desktop-macos\+role-standalone-memory/);

  const nullOut = renderSvelte(WorkbenchPage, {
    props: {
      t: copy["en"],
      lang: "en",
      report: SNAPSHOTS.workbenchNullCounts,
      backendConnected: true,
      loading: false,
      error: "502 probe failed",
      onRefresh: () => {},
    },
  });
  assert.match(nullOut.body, /N\/A/);
  assert.match(nullOut.body, /502 probe failed/);
  assert.match(nullOut.body, /ESP standalone memory/);
  assert.match(nullOut.body, /not materialized/);

  const connectedErrOut = renderSvelte(WorkbenchPage, {
    props: {
      t: copy["en"],
      lang: "en",
      report: null,
      backendConnected: true,
      loading: false,
      error: "502 probe failed",
      onRefresh: () => {},
    },
  });
  assert.match(connectedErrOut.body, /502 probe failed/);
  assert.doesNotMatch(connectedErrOut.body, /Backend offline/);
});

test("SkillMemoryPage SSR surfaces readAvailability and N/A counts instead of fake zero", async () => {
  const [{ copy }, { default: SkillMemoryPage }] = await Promise.all([
    importBundled("src/lib/i18n.ts"),
    importBundled("src/pages/SkillMemoryPage.svelte"),
  ]);

  const out = renderSvelte(SkillMemoryPage, {
    props: {
      t: copy["en"],
      skillReport: SNAPSHOTS.skillListUnavailable,
      skills: SNAPSHOTS.skillListUnavailable.skills,
      backendConnected: true,
      onRefresh: async () => {},
      onBackendDisconnected: () => {},
    },
  });
  assert.match(out.body, /Not materialized/);
  assert.match(out.body, /<strong>N\/A<\/strong>/);
  assert.doesNotMatch(out.body, /<strong>0<\/strong>/);
});

test("SkillEditorModal SSR has zero editable citations input and TransportsPage renders actionError", async () => {
  const [{ copy }, { default: SkillEditorModal }, { default: TransportsPage }] = await Promise.all([
    importBundled("src/lib/i18n.ts"),
    importBundled("src/components/SkillEditorModal.svelte"),
    importBundled("src/pages/TransportsPage.svelte"),
  ]);

  const modalOut = renderSvelte(SkillEditorModal, {
    props: {
      t: copy["en"],
      mode: "edit",
      form: { title: "Deploy", topic: "release", summary: "sum", procedure: "step 1" },
      error: "",
      loading: false,
      onClose: () => {},
      onSubmit: () => {},
      onFieldChange: () => {},
    },
  });
  assert.doesNotMatch(modalOut.body, /Citations, one per line/i);
  assert.equal((modalOut.body.match(/<textarea/g) ?? []).length, 2);

  const transportsOut = renderSvelte(TransportsPage, {
    props: {
      t: copy["en"],
      transports: [
        { id: "http", enabled: true, status: "draft", endpoint: "127.0.0.1:8718", editable: true },
      ],
      backendConnected: true,
      actionError: "400 invalid console transport endpoint",
      busyTransportId: null,
      busyTransportAction: null,
      onToggleTransport: () => {},
      onSaveTransportEndpoint: async () => false,
    },
  });
  assert.match(transportsOut.body, /400 invalid console transport endpoint/);
});

test("all 12 canonical ProfileId strings localize cleanly in zh-CN and en", async () => {
  const viewModel = await importBundled("src/lib/view-model.ts");
  assert.equal(SNAPSHOTS.profiles.length, 12);
  for (const profile of SNAPSHOTS.profiles) {
    const zh = viewModel.profileLabel(profile, "zh-CN");
    const en = viewModel.profileLabel(profile, "en");
    assert.notEqual(zh, profile, `missing zh-CN profileLabel for ${profile}`);
    assert.notEqual(en, profile, `missing en profileLabel for ${profile}`);
    assert.doesNotMatch(zh, /^target-/);
    assert.doesNotMatch(en, /^target-/);
  }
});

test("RuntimeSkillOwnerLocator uses flat 3-field wire contract", () => {
  const locator = SNAPSHOTS.runtimeSkillOwnerLocator;
  assert.deepEqual(Object.keys(locator).sort(), ["owner_id", "owner_revision", "owning_scope"]);
  assert.equal("owner_revision_ref" in locator, false);
});

test("api.ts produces identical ConsoleApiResponseError across HTTP and Tauri shells", async () => {
  const api = await importBundled("src/api.ts");
  const origFetch = globalThis.fetch;
  const origWindow = globalThis.window;

  const cases = [
    {
      status: 502,
      statusText: "Bad Gateway",
      body: JSON.stringify({
        status: "rejected",
        error_key: "GovernanceModelProbeFailed",
        reason: "governance model probe failed (governance_model_http)",
      }),
    },
    {
      status: 400,
      statusText: "Bad Request",
      body: JSON.stringify({
        status: "rejected",
        error_key: "invalid_json",
        reason: "invalid JSON request body",
      }),
    },
    {
      status: 422,
      statusText: "Unprocessable Entity",
      body: JSON.stringify({
        status: "rejected",
        error_key: "UnsupportedOperation",
        capability: "visual_perception",
        reason: "forbidden_by_profile",
      }),
    },
  ];

  try {
    for (const tc of cases) {
      delete globalThis.window;
      globalThis.fetch = async () =>
        new Response(tc.body, {
          status: tc.status,
          statusText: tc.statusText,
          headers: { "content-type": "application/json" },
        });
      let httpErr;
      try {
        await api.apiJson("/console/test", { method: "POST", body: "{}" });
      } catch (err) {
        httpErr = err;
      }

      globalThis.window = { __TAURI_INTERNALS__: {} };
      globalThis.__BM_TEST_TAURI_INVOKE__ = async () => ({
        statusCode: tc.status,
        body: tc.body,
      });
      let tauriErr;
      try {
        await api.apiJson("/console/test", { method: "POST", body: "{}" });
      } catch (err) {
        tauriErr = err;
      }

      assert.ok(httpErr instanceof api.ConsoleApiResponseError);
      assert.ok(tauriErr instanceof api.ConsoleApiResponseError);
      assert.equal(httpErr.statusCode, tc.status);
      assert.equal(tauriErr.statusCode, tc.status);
      assert.equal(httpErr.errorKey, tauriErr.errorKey);
      assert.equal(httpErr.reason, tauriErr.reason);
      assert.equal(httpErr.capability, tauriErr.capability);
      assert.equal(httpErr.message, tauriErr.message);
    }
  } finally {
    globalThis.fetch = origFetch;
    if (origWindow === undefined) delete globalThis.window;
    else globalThis.window = origWindow;
    delete globalThis.__BM_TEST_TAURI_INVOKE__;
  }
});

test("snapshot enum string literals match TypeScript narrow union contracts", () => {
  const statusKinds = new Set([
    "ready",
    "allowed",
    "limited",
    "draft",
    "locked",
    "blocked",
    "disabled",
    "active",
    "stale",
    "low_value",
    "superseded",
    "retired",
  ]);
  const readAvailabilities = new Set([
    "ready",
    "reconciling",
    "blocked",
    "subject_unavailable",
    "profile_unavailable",
    "not_materialized",
  ]);
  const deferredJobStatuses = new Set(["pending", "retrying", "failed", "terminal"]);
  const protocols = new Set([
    "open_ai_compatible",
    "open_ai_responses",
    "ollama_native",
    "anthropic_messages",
  ]);
  const ollamaStates = new Set([
    "Disabled",
    "PreflightFailed",
    "Enabling",
    "Active",
    "Degraded",
    "Disabling",
    "RollingBack",
  ]);
  const portOwners = new Set([
    "NoListener",
    "OfficialOllama",
    "BeetleMemoryTransparentFront",
    "ManagedOllamaRunner",
    "Unknown",
  ]);
  const transitionOutcomes = new Set(["Completed", "Rejected", "Failed", "RolledBack"]);

  for (const job of SNAPSHOTS.overview.deferredGovernance.recentJobs) {
    assert.ok(deferredJobStatuses.has(job.status), `unexpected deferred job status: ${job.status}`);
  }
  for (const cap of SNAPSHOTS.overview.capabilities) {
    assert.ok(statusKinds.has(cap.status), `unexpected capability status: ${cap.status}`);
  }
  for (const wb of [SNAPSHOTS.workbenchReady, SNAPSHOTS.workbenchNullCounts]) {
    for (const section of [
      wb.benchmarkWall,
      wb.recallInspector,
      wb.facetInspector,
      wb.projectionInspector,
      wb.proceduralEvolution,
      wb.archiveRestore,
      wb.soulHealth,
    ]) {
      assert.ok(statusKinds.has(section.status.status), `unexpected workbench status: ${section.status.status}`);
    }
    assert.ok(
      readAvailabilities.has(wb.soulHealth.agentToolReadAvailability),
      `unexpected agentToolReadAvailability: ${wb.soulHealth.agentToolReadAvailability}`,
    );
    assert.ok(["subject", "shared_program"].includes(wb.archiveRestore.scope.kind));
    assert.ok(["exclude_private", "include_private"].includes(wb.archiveRestore.privateMaterialPolicy));
    for (const skill of wb.proceduralEvolution.topSkills) {
      assert.ok(statusKinds.has(skill.status));
      assert.ok(["subject", "shared_program"].includes(skill.locator.owning_scope.kind));
    }
  }
  for (const list of [SNAPSHOTS.skillListReady, SNAPSHOTS.skillListUnavailable]) {
    assert.ok(readAvailabilities.has(list.readAvailability));
    for (const skill of list.skills) {
      assert.ok(statusKinds.has(skill.status));
      assert.ok(["subject", "shared_program"].includes(skill.locator.owning_scope.kind));
    }
  }
  assert.ok(statusKinds.has(SNAPSHOTS.skillDetail.summary.status));
  assert.ok(["subject", "shared_program"].includes(SNAPSHOTS.skillDetail.summary.locator.owning_scope.kind));
  assert.ok(["subject", "shared_program"].includes(SNAPSHOTS.skillMutation.previousLocator.owning_scope.kind));
  assert.ok(["subject", "shared_program"].includes(SNAPSHOTS.skillMutation.currentLocator.owning_scope.kind));
  assert.ok(["durable", "ephemeral"].includes(SNAPSHOTS.governanceModel.persistence));
  assert.ok(protocols.has(SNAPSHOTS.governanceModel.protocol));
  assert.ok(["credential_env", "local_unauthenticated"].includes(SNAPSHOTS.governanceModel.authMode.kind));
  assert.ok(protocols.has(SNAPSHOTS.governanceModelConnection.protocol));
  assert.ok(ollamaStates.has(SNAPSHOTS.ollamaTransparentStatus.state));
  assert.ok(portOwners.has(SNAPSHOTS.ollamaTransparentStatus.publicPort.owner));
  assert.ok(portOwners.has(SNAPSHOTS.ollamaTransparentStatus.upstreamPort.owner));
  assert.ok(portOwners.has(SNAPSHOTS.ollamaTransparentStatus.gatewayFront.expectedOwner));
  assert.ok(ollamaStates.has(SNAPSHOTS.ollamaTransparentStatus.lastTransition.fromState));
  assert.ok(ollamaStates.has(SNAPSHOTS.ollamaTransparentStatus.lastTransition.toState));
  assert.ok(transitionOutcomes.has(SNAPSHOTS.ollamaTransparentStatus.lastTransition.outcome));
  assert.ok(ollamaStates.has(SNAPSHOTS.ollamaTransparentPreflight.resultingState));
  assert.ok(portOwners.has(SNAPSHOTS.ollamaTransparentPreflight.publicPort.owner));
  assert.ok(portOwners.has(SNAPSHOTS.ollamaTransparentPreflight.upstreamPort.owner));
});

test("deletion manifest: StatusBar.svelte and dead citation helpers are physically removed", async () => {
  assert.equal(fs.existsSync(path.join(CONSOLE_ROOT, "src/components/StatusBar.svelte")), false);
  const viewModel = await importBundled("src/lib/view-model.ts");
  assert.equal("parseCitations" in viewModel, false);
  assert.equal("citationsText" in viewModel, false);
});

test("OverviewPage SSR localizes profile label in zh-CN and en instead of raw profile id", async () => {
  const [{ copy }, { default: OverviewPage }] = await Promise.all([
    importBundled("src/lib/i18n.ts"),
    importBundled("src/pages/OverviewPage.svelte"),
  ]);

  const baseProps = {
    theme: "liquid",
    overviewCards: [],
    overviewData: {
      runtimeShape: {
        profile: "target-desktop-macos+role-standalone-memory",
        deploymentMode: "standalone",
        storeKind: "sqlite",
      },
    },
    systemInfoSpecs: { cpu: "8C", memory: "16G", date: "2026-01-01", time: "12:00:00" },
    recentEvents: [],
    transportStats: [],
    kernelRows: [],
    memoryContextRows: [],
    skillCount: 1,
    enabledTransportCount: 1,
    activeDeviceCount: 1,
    backendConnected: true,
  };

  const zhOut = renderSvelte(OverviewPage, {
    props: { ...baseProps, t: copy["zh-CN"], lang: "zh-CN" },
  });
  assert.match(zhOut.body, /macOS 桌面独立记忆/);
  assert.doesNotMatch(zhOut.body, /target-desktop-macos\+role-standalone-memory/);

  const enOut = renderSvelte(OverviewPage, {
    props: { ...baseProps, t: copy["en"], lang: "en" },
  });
  assert.match(enOut.body, /macOS desktop standalone memory/);
  assert.doesNotMatch(enOut.body, /target-desktop-macos\+role-standalone-memory/);
});
