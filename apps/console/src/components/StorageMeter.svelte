<script lang="ts">
  import type { Theme } from "../lib/types";

  let {
    skin = "liquid",
    progress = null,
    ariaLabel,
  }: {
    skin?: Theme;
    progress?: number | null;
    ariaLabel: string;
  } = $props();

  const pct = $derived(
    progress === null || !Number.isFinite(progress)
      ? null
      : Math.max(0, Math.min(100, progress)),
  );

  const ARC = Math.PI * 40;
  const offset = $derived(pct === null ? ARC : ARC * (1 - pct / 100));
  const label = $derived(
    pct === null ? "—" : `${pct < 1 && pct > 0 ? pct.toFixed(2) : pct.toFixed(pct < 10 ? 1 : 0)}%`,
  );
  const scaleTicks = Array.from({ length: 19 }, (_, idx) => -90 + idx * 10);
  const caption = $derived(
    skin === "teenage" ? "TAPE VOL" : skin === "cyber" ? "CAPACITY" : skin === "archive" ? "卷藏充盈" : "STORAGE",
  );
  const litBars = $derived(pct === null ? 0 : Math.max(pct > 0 ? 1 : 0, Math.round((pct / 100) * 14)));
</script>

<div class="storage-meter" role="img" aria-label={`${ariaLabel}: ${label}`}>
  {#if skin === "teenage"}
    <svg class="storage-meter-svg" viewBox="0 0 140 68" aria-hidden="true">
      <rect x="6" y="14" width="128" height="24" rx="5" class="te-meter-housing" />
      {#each Array.from({ length: 14 }, (_, i) => i) as idx}
        <rect
          x={12 + idx * 8.4}
          y="19"
          width="5.6"
          height="14"
          rx="1.2"
          class="te-meter-cell"
          class:lit={idx < litBars}
          class:hot={idx >= 11}
        />
      {/each}
    </svg>
  {:else}
    <svg class="storage-meter-svg" viewBox="0 0 120 68" aria-hidden="true">
      <g transform="translate(60 56)" class="storage-scale-ticks">
        {#each scaleTicks as deg, idx}
          <line
            x1="0"
            y1={idx % 3 === 0 ? -47 : -48.5}
            x2="0"
            y2="-51"
            transform={`rotate(${deg})`}
            class:major={idx % 3 === 0}
          />
        {/each}
      </g>
      <path
        class="storage-meter-track"
        d="M 20 56 A 40 40 0 0 1 100 56"
        fill="none"
        stroke-width={skin === "cyber" ? "3.5" : skin === "archive" ? "3" : "5.5"}
        stroke-linecap={skin === "cyber" ? "butt" : "round"}
      />
      <path
        class="storage-meter-fill"
        class:empty={pct === null || pct <= 0}
        d="M 20 56 A 40 40 0 0 1 100 56"
        fill="none"
        stroke-width={skin === "cyber" ? "4.5" : skin === "archive" ? "4" : "5.5"}
        stroke-linecap={skin === "cyber" ? "butt" : "round"}
        stroke-dasharray={ARC}
        stroke-dashoffset={offset}
      />
    </svg>
  {/if}
  <div class="storage-meter-readout">
    <strong class="storage-meter-pct">{label}</strong>
    <span>{caption}</span>
  </div>
</div>
