<script lang="ts">
  import type { IconComponent } from "../lib/types";

  let {
    title,
    icon: Icon = undefined,
  }: {
    title: string;
    icon?: IconComponent;
  } = $props();
</script>

<div class="panel-title">
  <span class="panel-ornament" aria-hidden="true"></span>
  <h3>{title}</h3>
  {#if Icon}
    <span class="panel-title-icon" aria-hidden="true">
      <Icon size={14} strokeWidth={2} />
    </span>
  {/if}
</div>
