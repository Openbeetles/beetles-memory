<script lang="ts">
  import { Globe2, LoaderCircle, Radio } from "lucide-svelte";
  import StatusBadge from "../components/StatusBadge.svelte";
  import type { ConsoleCopy } from "../lib/i18n";
  import type { Transport, TransportId } from "../lib/types";

  type TransportBusyAction = "toggle" | "save";

  const PROTO_CODE: Record<string, string> = {
    http: "HTTP · REST",
    wss: "WSS · Stream",
    mcp: "MCP · Stdio",
    a2a: "A2A · Bridge",
    "llm-gateway": "Gateway · Proxy",
    cli: "CLI · Local",
  };

  let {
    t,
    transports,
    backendConnected,
    actionError = "",
    busyTransportId,
    busyTransportAction,
    onToggleTransport,
    onSaveTransportEndpoint,
  }: {
    t: ConsoleCopy;
    transports: Transport[];
    backendConnected: boolean;
    actionError?: string;
    busyTransportId: TransportId | null;
    busyTransportAction: TransportBusyAction | null;
    onToggleTransport: (id: TransportId) => void;
    onSaveTransportEndpoint: (id: TransportId, endpoint: string) => Promise<boolean>;
  } = $props();

  const activeCount = $derived(transports.filter((item) => item.enabled).length);

  async function handleEndpointChange(id: TransportId, fallbackEndpoint: string, input: HTMLInputElement) {
    const ok = await onSaveTransportEndpoint(id, input.value);
    if (!ok) {
      input.value = fallbackEndpoint;
    }
  }
</script>

<div class="subpage-stack">
  <header class="panel module-banner">
    <div class="module-banner-head">
      <span class="module-squircle" aria-hidden="true"><Radio size={19} strokeWidth={2} /></span>
      <div class="module-banner-main">
        <h2>{t.transportsPanel.title}</h2>
        <span class="module-kicker">{t.transportsPanel.notice}</span>
      </div>
    </div>
    <div class="module-banner-metrics">
      <div class="mini-readout">
        <span>{t.labels.status}</span>
        <strong>{activeCount}<i>/{transports.length}</i></strong>
      </div>
      <div class="bus-slot-strip" aria-hidden="true">
        {#each transports as item}
          <span class={`bus-slot ${item.enabled ? "on" : "off"}`} title={item.id.toUpperCase()}>{item.id.toUpperCase()}</span>
        {/each}
      </div>
    </div>
  </header>

  {#if actionError}
    <p class="panel-action-error" role="alert">{actionError}</p>
  {/if}

  <div class="transport-grid">
    {#each transports as transport}
      {@const transportCopy = t.transports[transport.id] ?? { name: transport.id, detail: transport.endpoint }}
      {@const toggleBusy = busyTransportId === transport.id && busyTransportAction === "toggle"}
      <article class:disabled={!transport.enabled} class="panel transport-bay">
        <div class="bay-top">
          <div class="bay-ident">
            <span class={`bay-squircle ${transport.enabled ? "on" : ""}`} aria-hidden="true"><Radio size={16} strokeWidth={2} /></span>
            <span class="bay-code">{PROTO_CODE[transport.id] ?? transport.id.toUpperCase()}</span>
          </div>
          <StatusBadge {t} status={transport.status} />
        </div>

        <div class="bay-title-row">
          <div class="bay-title-copy">
            <h4>{transportCopy.name}</h4>
            <p>{transportCopy.detail}</p>
          </div>
          <button
            aria-label={t.actions.toggleTransport(transportCopy.name)}
            class:enabled={transport.enabled}
            class:loading={toggleBusy}
            class="switch"
            type="button"
            disabled={!backendConnected || busyTransportId !== null || transport.editable === false}
            onclick={() => onToggleTransport(transport.id)}
          >
            {#if toggleBusy}<LoaderCircle class="spin-icon" size={12} />{:else}<span></span>{/if}
          </button>
        </div>

        <label class="bay-endpoint-box">
          <span><Globe2 size={11} /> {t.labels.addressMode}</span>
          <input
            aria-label={t.labels.addressMode}
            value={transport.endpoint}
            spellcheck="false"
            disabled={!backendConnected || busyTransportId !== null || !transport.enabled || transport.editable === false}
            onchange={(event) => void handleEndpointChange(transport.id, transport.endpoint, event.currentTarget as HTMLInputElement)}
          />
        </label>
      </article>
    {/each}
  </div>
</div>
