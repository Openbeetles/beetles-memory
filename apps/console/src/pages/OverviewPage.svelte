<script lang="ts">
  import { Activity, Cpu, Database, Globe2, Layers } from "lucide-svelte";
  import CortexNeuralMap from "../components/CortexNeuralMap.svelte";
  import KvStack from "../components/KvStack.svelte";
  import PanelHeader from "../components/PanelHeader.svelte";
  import StorageMeter from "../components/StorageMeter.svelte";
  import type { ConsoleCopy } from "../lib/i18n";
  import { profileLabel } from "../lib/view-model";
  import type { ConsoleApiOverview, KVRow, Lang, OverviewCard, Theme, TimelineEvent } from "../lib/types";

  let {
    t,
    lang = "zh-CN",
    theme = "liquid",
    overviewCards,
    overviewData,
    systemInfoSpecs,
    recentEvents,
    transportStats,
    kernelRows,
    memoryContextRows,
    skillCount = null,
    enabledTransportCount = 0,
    activeDeviceCount = 0,
    backendConnected = false,
  }: {
    t: ConsoleCopy;
    lang?: Lang;
    theme?: Theme;
    overviewCards: OverviewCard[];
    overviewData: ConsoleApiOverview | null;
    systemInfoSpecs: { cpu: string; memory: string; date: string; time: string };
    recentEvents: TimelineEvent[];
    transportStats: KVRow[];
    kernelRows: KVRow[];
    memoryContextRows: KVRow[];
    skillCount?: number | null;
    enabledTransportCount?: number;
    activeDeviceCount?: number;
    backendConnected?: boolean;
  } = $props();

  const hostCard = $derived(overviewCards[0]);
  const storageCard = $derived(overviewCards[1]);
  const metricCards = $derived(overviewCards.slice(2));
  const scopePrimary = $derived(
    memoryContextRows.length > 0 ? `${memoryContextRows[0].label}: ${memoryContextRows[0].value}` : "",
  );
</script>

<section class="panel cortex-sanctuary">
  <CortexNeuralMap
    skin={theme}
    {backendConnected}
    profileText={
      overviewData?.runtimeShape?.profile
        ? profileLabel(overviewData.runtimeShape.profile, lang)
        : t.labels.profile
    }
    {scopePrimary}
    cards={metricCards}
    {skillCount}
    {enabledTransportCount}
    {activeDeviceCount}
    onlineLabel={t.labels.backendOnline}
    offlineLabel={t.labels.backendOffline}
    skillLabel={t.skillsPanel.label}
    transportLabel={t.transportsPanel.title}
    deviceLabel={t.devicesPanel.title}
  />
</section>

<div class="strata-chamber">
  <div class="strata-main">
    <article class="panel memory-context-panel">
      <PanelHeader title={t.overview.memoryContextTitle} icon={Layers} />
      {#if memoryContextRows.length > 0}
        <KvStack items={memoryContextRows} />
      {:else}
        <div class="skill-empty">{t.overview.memoryContextEmpty}</div>
      {/if}
    </article>

    <article class="panel engram-stream-panel">
      <PanelHeader title={t.overview.timeline} icon={Activity} />
      <div class="engram-stream">
        {#each recentEvents as ev, idx}
          <div class="engram-row" style={`--depth:${Math.min(idx, 6)};`}>
            <span class={`engram-node ${ev.tone}`} aria-hidden="true"></span>
            <strong class="engram-text">{ev.text}</strong>
            <time class="engram-time">{ev.time}</time>
          </div>
        {:else}
          <div class="skill-empty">{t.labels.backendOffline}</div>
        {/each}
      </div>
    </article>
  </div>

  <div class="strata-side">
    {#if storageCard}
      <article class="panel overview-storage-panel">
        <PanelHeader title={storageCard.title} icon={Database} />
        <StorageMeter skin={theme} progress={storageCard.progress} ariaLabel={storageCard.title} />
        <strong class="overview-storage-value">{storageCard.value}</strong>
        <small class="overview-storage-desc">{storageCard.desc}</small>
      </article>
    {/if}

    <article class="panel substrate-panel">
      <PanelHeader title={t.overview.observation} icon={Globe2} />
      {#if hostCard}
        <div class="substrate-chips">
          <span class="hud-chip"><Cpu size={11} /><em>{hostCard.value}</em><code>{systemInfoSpecs.cpu}</code></span>
          <span class="hud-chip"><em>MEM</em><code>{systemInfoSpecs.memory}</code></span>
          <span class="hud-chip hud-chip-time"><em>{systemInfoSpecs.date}</em><code>{systemInfoSpecs.time}</code></span>
        </div>
      {/if}
      <KvStack items={transportStats} />
      {#if kernelRows.length > 0}
        <div class="overview-kernel-block">
          <KvStack items={kernelRows} />
        </div>
      {/if}
    </article>
  </div>
</div>
