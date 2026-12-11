<script lang="ts">
  import { BrainCircuit, CircleCheck, LoaderCircle, PlugZap } from "lucide-svelte";
  import { ConsoleApiResponseError } from "../api";
  import PanelHeader from "../components/PanelHeader.svelte";
  import StatusBadge from "../components/StatusBadge.svelte";
  import { saveGovernanceModelConfig, testGovernanceModelConnection } from "../lib/console-api";
  import type { ConsoleCopy } from "../lib/i18n";
  import type {
    ConsoleApiGovernanceModel,
    GovernanceModelConfigInput,
    GovernanceModelProtocol,
    StatusKind,
  } from "../lib/types";

  let {
    t,
    governanceModel,
    backendConnected,
    onUpdated,
    onBackendDisconnected,
  }: {
    t: ConsoleCopy;
    governanceModel: ConsoleApiGovernanceModel | null;
    backendConnected: boolean;
    onUpdated: (binding: ConsoleApiGovernanceModel) => void;
    onBackendDisconnected: () => void;
  } = $props();

  let enabled = $state(true);
  let protocol: GovernanceModelProtocol = $state("open_ai_compatible");
  let endpoint = $state("http://127.0.0.1:11434/v1");
  let model = $state("");
  let credentialEnv = $state("");
  let requestTimeoutMs = $state(30_000);
  let maxInputTokens = $state(8_192);
  let maxOutputTokens = $state(1_024);
  let saving = $state(false);
  let testing = $state(false);
  let message = $state("");
  let messageTone: "ready" | "blocked" | "limited" = $state("limited");
  let loadedRevision: number | null | undefined = undefined;

  $effect(() => {
    const revision = governanceModel?.configRevision ?? null;
    if (loadedRevision === revision || saving) return;
    loadedRevision = revision;
    if (!governanceModel?.configured) return;
    enabled = governanceModel.enabled;
    protocol = governanceModel.protocol ?? "open_ai_compatible";
    endpoint = governanceModel.endpoint ?? defaultEndpoint(protocol);
    model = governanceModel.model ?? "";
    credentialEnv = governanceModel.credentialEnv ?? "";
    requestTimeoutMs = governanceModel.requestTimeoutMs ?? 30_000;
    maxInputTokens = governanceModel.maxInputTokens ?? 8_192;
    maxOutputTokens = governanceModel.maxOutputTokens ?? 1_024;
  });

  function defaultEndpoint(next: GovernanceModelProtocol): string {
    switch (next) {
      case "ollama_native":
        return "http://127.0.0.1:11434/api";
      case "open_ai_responses":
        return "https://api.openai.com/v1";
      case "anthropic_messages":
        return "https://api.anthropic.com/v1";
      case "open_ai_compatible":
        return "http://127.0.0.1:11434/v1";
    }
  }

  function protocolLabel(next: GovernanceModelProtocol): string {
    switch (next) {
      case "ollama_native":
        return "Ollama Native";
      case "open_ai_responses":
        return "OpenAI Responses";
      case "anthropic_messages":
        return "Anthropic Messages";
      case "open_ai_compatible":
        return "OpenAI v1";
    }
  }

  function credentialPlaceholder(next: GovernanceModelProtocol): string {
    if (next === "ollama_native") return "";
    if (next === "anthropic_messages") return "ANTHROPIC_API_KEY";
    return "OPENAI_API_KEY";
  }

  const readinessStatus: StatusKind = $derived.by(() => {
    const readiness = governanceModel?.readiness;
    if (readiness === "ready") return "ready";
    if (readiness === "disabled") return "disabled";
    if (readiness === "missing_credential_env") return "limited";
    if (readiness === "blocked_config_read") return "blocked";
    if (readiness === "not_configured") return "draft";
    return governanceModel?.configured ? (enabled ? "ready" : "disabled") : "draft";
  });

  const readinessLabel: string | undefined = $derived.by(() => {
    const readiness = governanceModel?.readiness;
    if (readiness === "missing_credential_env") {
      return t.governanceModel.readinessMissingCredentialEnv;
    }
    if (readiness === "blocked_config_read") {
      return t.governanceModel.readinessBlockedConfigRead;
    }
    if (readiness === "not_configured") {
      return t.governanceModel.unconfigured;
    }
    return undefined;
  });

  function selectProtocol(next: GovernanceModelProtocol) {
    const previousDefault = defaultEndpoint(protocol);
    protocol = next;
    if (!endpoint.trim() || endpoint === previousDefault) endpoint = defaultEndpoint(next);
    if (next === "ollama_native" && !governanceModel?.credentialEnv) credentialEnv = "";
    message = "";
  }

  function input(): GovernanceModelConfigInput {
    return {
      enabled,
      protocol,
      endpoint: endpoint.trim(),
      model: model.trim(),
      authMode: credentialEnv.trim()
        ? { kind: "credential_env", credentialEnv: credentialEnv.trim() }
        : { kind: "local_unauthenticated" },
      requestTimeoutMs,
      maxInputTokens,
      maxOutputTokens,
    };
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!backendConnected || saving || testing) return;
    saving = true;
    message = "";
    try {
      const saved = await saveGovernanceModelConfig(input());
      onUpdated(saved);
      loadedRevision = saved.configRevision;
      message = t.governanceModel.saved;
      messageTone = "ready";
    } catch (error) {
      message = error instanceof Error ? error.message : String(error);
      messageTone = "blocked";
      if (!(error instanceof ConsoleApiResponseError)) onBackendDisconnected();
    } finally {
      saving = false;
    }
  }

  async function testConnection() {
    if (!backendConnected || !governanceModel?.configured || saving || testing) return;
    testing = true;
    message = "";
    try {
      const result = await testGovernanceModelConnection();
      message = t.governanceModel.testReady(result.durationMs);
      messageTone = "ready";
    } catch (error) {
      message = error instanceof Error ? error.message : String(error);
      messageTone = "blocked";
      if (!(error instanceof ConsoleApiResponseError)) onBackendDisconnected();
    } finally {
      testing = false;
    }
  }
</script>

<div class="split-console-grid">
  <aside class={`panel reactor-telemetry-panel ${backendConnected && governanceModel?.readiness === "ready" ? "awake" : "dormant"}`}>
    <div class="reactor-head">
      <div class="module-banner-head">
        <span class="module-squircle violet" aria-hidden="true"><BrainCircuit size={18} strokeWidth={2} /></span>
        <div class="module-banner-main">
          <h2>{t.governanceModel.title}</h2>
          <span class="module-kicker">Turn → Distill → Engram</span>
        </div>
      </div>
      <StatusBadge t={t} status={readinessStatus} label={readinessLabel} />
    </div>

    <div class="reactor-stage">
      <svg class="reactor-svg" viewBox="0 0 320 156" aria-hidden="true">
        <defs>
          <linearGradient id="pipeGrad" x1="0%" y1="0%" x2="100%" y2="0%">
            <stop offset="0%" stop-color="var(--sig)" stop-opacity="0.2" />
            <stop offset="50%" stop-color="var(--sig)" stop-opacity="0.85" />
            <stop offset="100%" stop-color="var(--pu)" stop-opacity="0.75" />
          </linearGradient>
        </defs>
        <path d="M 48 78 L 160 78 L 272 78" class="reactor-pipe" />
        <path d="M 48 78 Q 104 34 160 78 T 272 78" class="reactor-wave-path" />
        {#if backendConnected && governanceModel?.readiness === "ready"}
          <circle r="2.8" class="atlas-impulse">
            <animateMotion dur="2.8s" repeatCount="indefinite" path="M 48 78 L 272 78" />
          </circle>
          <circle r="2.4" class="atlas-impulse violet">
            <animateMotion dur="3.6s" repeatCount="indefinite" path="M 48 78 Q 104 34 160 78 T 272 78" />
          </circle>
        {/if}

        <g transform="translate(48 78)" class="reactor-node">
          <circle r="18" class="r-outer" /><circle r="5" class="r-core" />
          <text y="33" text-anchor="middle">Turn</text>
        </g>
        <g transform="translate(160 78)" class="reactor-node center">
          <circle r="28" class="r-halo" />
          <circle r="20" class="r-outer" /><circle r="7" class="r-core" />
          <text y="36" text-anchor="middle">Distill</text>
        </g>
        <g transform="translate(272 78)" class="reactor-node target">
          <circle r="18" class="r-outer" /><circle r="5" class="r-core" />
          <text y="33" text-anchor="middle">Engram</text>
        </g>
      </svg>
    </div>

    <div class="reactor-readouts">
      <div>
        <span>Revision</span>
        <strong>v{governanceModel?.configRevision ?? 0}</strong>
      </div>
      <div>
        <span>{t.governanceModel.timeout}</span>
        <strong>{Math.round((requestTimeoutMs || 0) / 1000)}s</strong>
      </div>
      <div>
        <span>Tokens</span>
        <strong>{maxInputTokens}<i>/{maxOutputTokens}</i></strong>
      </div>
    </div>

    <div class="envelope-bar" aria-hidden="true">
      <span style={`width:${Math.min(88, Math.max(18, Math.round((maxInputTokens / Math.max(1, maxInputTokens + maxOutputTokens)) * 100)))}%`}></span>
    </div>
  </aside>

  <section class="panel model-config-panel">
    <PanelHeader title={t.governanceModel.title} icon={BrainCircuit} />

    <form class="model-config-form" onsubmit={save}>
      <div class="model-config-switch-row">
        <button
          aria-label={t.governanceModel.enabled}
          aria-pressed={enabled}
          class:enabled
          class="switch"
          type="button"
          disabled={!backendConnected || saving || testing}
          onclick={() => (enabled = !enabled)}
        ><span></span></button>
        <strong>{t.governanceModel.enabled}</strong>
        <code class="mono">{protocolLabel(protocol)}</code>
      </div>

      <fieldset class="model-protocol-picker">
        <legend>{t.governanceModel.protocol}</legend>
        <button
          type="button"
          class:active={protocol === "open_ai_compatible"}
          aria-pressed={protocol === "open_ai_compatible"}
          onclick={() => selectProtocol("open_ai_compatible")}
        >{t.governanceModel.protocolOpenAi}</button>
        <button
          type="button"
          class:active={protocol === "open_ai_responses"}
          aria-pressed={protocol === "open_ai_responses"}
          onclick={() => selectProtocol("open_ai_responses")}
        >{t.governanceModel.protocolOpenAiResponses}</button>
        <button
          type="button"
          class:active={protocol === "ollama_native"}
          aria-pressed={protocol === "ollama_native"}
          onclick={() => selectProtocol("ollama_native")}
        >{t.governanceModel.protocolOllama}</button>
        <button
          type="button"
          class:active={protocol === "anthropic_messages"}
          aria-pressed={protocol === "anthropic_messages"}
          onclick={() => selectProtocol("anthropic_messages")}
        >{t.governanceModel.protocolAnthropic}</button>
      </fieldset>

      <div class="model-config-fields">
        <label class="wide">
          <span>{t.governanceModel.endpoint}</span>
          <input bind:value={endpoint} required autocomplete="url" spellcheck="false" />
        </label>
        <label>
          <span>{t.governanceModel.model}</span>
          <input bind:value={model} required autocomplete="off" spellcheck="false" />
        </label>
        <label>
          <span>{t.governanceModel.credentialEnv}</span>
          <input bind:value={credentialEnv} autocomplete="off" spellcheck="false" placeholder={credentialPlaceholder(protocol)} />
        </label>
        <label>
          <span>{t.governanceModel.timeout}</span>
          <input bind:value={requestTimeoutMs} type="number" min="1000" max="600000" step="1000" />
        </label>
        <label>
          <span>{t.governanceModel.maxInput}</span>
          <input bind:value={maxInputTokens} type="number" min="1" />
        </label>
        <label>
          <span>{t.governanceModel.maxOutput}</span>
          <input bind:value={maxOutputTokens} type="number" min="1" />
        </label>
      </div>

      {#if !backendConnected}
        <p class="model-config-feedback blocked" role="alert">{t.governanceModel.offline}</p>
      {:else if message}
        <p class="model-config-feedback {messageTone}" role="status">
          {#if messageTone === "ready"}<CircleCheck size={14} />{/if}{message}
        </p>
      {/if}

      <div class="model-config-actions">
        <button class="ghost-button" type="button" disabled={!backendConnected || !governanceModel?.configured || saving || testing} onclick={testConnection}>
          {#if testing}<LoaderCircle class="spin-icon" size={14} />{:else}<PlugZap size={14} />{/if}
          {testing ? t.governanceModel.testing : t.governanceModel.test}
        </button>
        <button class="primary-button" type="submit" disabled={!backendConnected || saving || testing || !model.trim() || !endpoint.trim()}>
          {#if saving}<LoaderCircle class="spin-icon" size={14} />{/if}
          {saving ? t.governanceModel.saving : t.governanceModel.save}
        </button>
      </div>
    </form>
  </section>
</div>
