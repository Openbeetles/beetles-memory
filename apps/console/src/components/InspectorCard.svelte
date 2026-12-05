<script lang="ts">
  import type { IconComponent, KVRow, StatusKind } from "../lib/types";
  import type { ConsoleCopy } from "../lib/i18n";
  import KvStack from "./KvStack.svelte";
  import StatusBadge from "./StatusBadge.svelte";

  let {
    t,
    title,
    icon,
    status,
    statusLabelText,
    metrics = [],
    rows = [],
    children,
  }: {
    t: ConsoleCopy;
    title: string;
    icon: IconComponent;
    status?: StatusKind;
    statusLabelText?: string;
    metrics?: { label: string; value: string }[];
    rows?: KVRow[];
    children?: import("svelte").Snippet;
  } = $props();
</script>

<article class="panel inspector-card">
  <div class="panel-title">
    <h3>{title}</h3>
    <div class="panel-title-actions">
      {#if status}
        <StatusBadge {t} {status} label={statusLabelText} />
      {/if}
      {#if icon}
        {@const Icon = icon}
        <Icon size={14} />
      {/if}
    </div>
  </div>
  {#if metrics.length > 0}
    <div class="workbench-metric-grid">
      {#each metrics as metric}
        <div class="optical-cell"><span>{metric.label}</span><strong>{metric.value}</strong></div>
      {/each}
    </div>
  {/if}
  {#if rows.length > 0}
    <KvStack items={rows} />
  {/if}
  {#if children}
    {@render children()}
  {/if}
</article>
