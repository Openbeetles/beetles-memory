<script lang="ts">
  import type { OverviewCard } from "../lib/types";

  let {
    skin = "liquid",
    backendConnected = false,
    profileText = "—",
    scopePrimary = "",
    cards = [],
    skillCount = null,
    enabledTransportCount = 0,
    activeDeviceCount = 0,
    onlineLabel = "",
    offlineLabel = "",
    skillLabel = "Skills",
    transportLabel = "Channels",
    deviceLabel = "Devices",
  }: {
    skin?: import("../lib/types").Theme;
    backendConnected?: boolean;
    profileText?: string;
    scopePrimary?: string;
    cards?: OverviewCard[];
    skillCount?: number | null;
    enabledTransportCount?: number;
    activeDeviceCount?: number;
    onlineLabel?: string;
    offlineLabel?: string;
    skillLabel?: string;
    transportLabel?: string;
    deviceLabel?: string;
  } = $props();

  const nodePositions = [
    { x: 64, y: 60, cx: 112, cy: 94, tone: "cyan" },
    { x: 256, y: 60, cx: 208, cy: 94, tone: "violet" },
    { x: 64, y: 188, cx: 112, cy: 154, tone: "amber" },
    { x: 256, y: 188, cx: 208, cy: 154, tone: "emerald" },
  ] as const;
</script>

<div class={`neural-atlas ${backendConnected ? "awake" : "dormant"}`}>
  <div class="atlas-stage">
    {#if skin === "teenage"}
      <!-- OP-1 / Braun Dual-Reel Magnetic Memory Tape Deck -->
      <svg class="atlas-svg" viewBox="0 0 320 248" aria-hidden="true">
        <rect x="18" y="24" width="284" height="196" rx="14" class="te-deck-plate" />
        <!-- 4 CNC micro-screws -->
        {#each [[32, 38], [288, 38], [32, 206], [288, 206]] as [sx, sy]}
          <g transform={`translate(${sx} ${sy})`} class="te-screw">
            <circle r="4.5" /><line x1="-2.5" y1="0" x2="2.5" y2="0" /><line x1="0" y1="-2.5" x2="0" y2="2.5" />
          </g>
        {/each}
        <!-- Magnetic tape path across capstans -->
        <path d="M 98 66 L 222 66 M 62 148 L 128 192 L 192 192 L 258 148" class="te-tape-ribbon" />
        <circle cx="128" cy="192" r="5" class="te-roller" />
        <circle cx="160" cy="196" r="7" class="te-playhead" />
        <circle cx="192" cy="192" r="5" class="te-roller" />
        <!-- Left & Right Precision Spool Reels -->
        {#each [98, 222] as rx, rIdx}
          <g transform={`translate(${rx} 118)`}>
            <circle r="52" class="te-reel-well" />
            <g class={backendConnected ? (rIdx === 0 ? "te-spin" : "te-spin-slow") : ""}>
              <circle r="46" class="te-reel-disc" />
              <circle r="28" class="te-tape-pack" />
              {#each [0, 120, 240] as deg}
                <line x1="0" y1="-13" x2="0" y2="-40" transform={`rotate(${deg})`} class="te-reel-slot" />
              {/each}
              <circle r="11" class={rIdx === 1 ? "te-hub accent" : "te-hub"} />
              <circle r="3.5" class="te-spindle" />
            </g>
          </g>
        {/each}
        <!-- Top VU Meter LED segments -->
        <g transform="translate(96 40)" class="te-vu-bar">
          {#each Array.from({ length: 16 }, (_, i) => i) as seg}
            <rect x={seg * 8} y="0" width="5" height="7" rx="1" class:hot={seg >= 12} class:lit={backendConnected ? seg < 13 : seg < 3} />
          {/each}
        </g>
      </svg>
    {:else if skin === "cyber"}
      <!-- Octagonal PRTS Tactical Phase Radar & Live EEG -->
      <svg class="atlas-svg" viewBox="0 0 320 248" aria-hidden="true">
        <defs>
          <linearGradient id="cyberSweep" x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stop-color="var(--sig)" stop-opacity="0.42" />
            <stop offset="100%" stop-color="var(--sig)" stop-opacity="0" />
          </linearGradient>
        </defs>
        <!-- Corner L-reticles -->
        <path d="M 26 42 L 26 24 L 44 24 M 276 24 L 294 24 L 294 42 M 26 196 L 26 214 L 44 214 M 276 214 L 294 214 L 294 196" class="cyber-reticle" />
        <!-- Concentric octagons & crosshair -->
        <polygon points="160,24 228,52 256,120 228,188 160,216 92,188 64,120 92,52" class="cyber-oct outer" />
        <polygon points="160,54 207,73 226,120 207,167 160,186 113,167 94,120 113,73" class="cyber-oct mid" />
        <line x1="54" y1="120" x2="266" y2="120" class="cyber-axis" />
        <line x1="160" y1="18" x2="160" y2="222" class="cyber-axis" />
        {#if backendConnected}
          <g class="holo-rotor cw" style="transform-origin:160px 120px">
            <path d="M 160 120 L 160 26 A 94 94 0 0 1 242 74 Z" fill="url(#cyberSweep)" />
            <line x1="160" y1="120" x2="160" y2="26" class="cyber-beam" />
          </g>
        {/if}
        {#each nodePositions as pos}
          <g transform={`translate(${pos.x} ${pos.y - 4})`} class="cyber-target">
            <rect x="-6" y="-6" width="12" height="12" transform="rotate(45)" class="cyber-diamond" />
            <circle r="2.2" class="cyber-pip" />
          </g>
        {/each}
        <polygon points="160,98 182,120 160,142 138,120" class="cyber-core" />
        <!-- Bottom EEG Waveform -->
        <polyline points="42,232 96,232 108,224 118,238 128,216 138,240 148,228 162,232 204,232 214,222 222,237 232,232 278,232" class="cyber-eeg" />
      </svg>
    {:else if skin === "archive"}
      <!-- Heptapod Ink Logogram & Celestial Astrolabe -->
      <svg class="atlas-svg" viewBox="0 0 320 248" aria-hidden="true">
        <circle cx="160" cy="124" r="102" class="ink-compass-outer" />
        <circle cx="160" cy="124" r="92" class="ink-compass-inner" />
        <g class="holo-rotor cw">
          {#each Array.from({ length: 24 }, (_, i) => i * 15) as deg, idx}
            <line x1="160" y1="22" x2="160" y2={idx % 2 === 0 ? 31 : 27} transform={`rotate(${deg} 160 124)`} class="ink-tick" />
          {/each}
        </g>
        <!-- Organic Calligraphy Ink Logogram Ring -->
        <g class="holo-rotor ccw">
          <circle cx="160" cy="124" r="66" class="ink-brush-ring primary" />
          <ellipse cx="160" cy="124" rx="70" ry="61" transform="rotate(37 160 124)" class="ink-brush-ring secondary" />
          <circle cx="212" cy="82" r="5.5" class="ink-splatter" />
          <circle cx="106" cy="164" r="4" class="ink-splatter" />
          <circle cx="218" cy="154" r="3" class="ink-splatter" />
        </g>
        <line x1="68" y1="124" x2="252" y2="124" class="ink-hairline" />
        <line x1="160" y1="32" x2="160" y2="216" class="ink-hairline" />
        <!-- Central Vermilion Seal Stamp -->
        <rect x="142" y="106" width="36" height="36" rx="5" class="ink-vermilion-seal" />
        <rect x="145.5" y="109.5" width="29" height="29" rx="3" class="ink-vermilion-inner" />
        <circle cx="160" cy="124" r="5" fill="#fffaf2" />
      </svg>
    {:else}
      <!-- Default Liquid Consciousness Orb -->
      <svg class="atlas-svg" viewBox="0 0 320 248" aria-hidden="true">
        <defs>
          <radialGradient id="holoCoreGlow" cx="50%" cy="50%" r="50%">
            <stop offset="0%" stop-color="var(--sig)" stop-opacity="0.58" />
            <stop offset="48%" stop-color="var(--p)" stop-opacity="0.24" />
            <stop offset="100%" stop-color="var(--pu)" stop-opacity="0" />
          </radialGradient>
          <radialGradient id="orbBodyFill" cx="38%" cy="30%" r="68%">
            <stop offset="0%" stop-color="#ffffff" stop-opacity="0.20" />
            <stop offset="45%" stop-color="var(--sig)" stop-opacity="0.08" />
            <stop offset="100%" stop-color="var(--pu)" stop-opacity="0.12" />
          </radialGradient>
          <radialGradient id="orbCoreFill" cx="36%" cy="32%" r="66%">
            <stop offset="0%" stop-color="#ffffff" stop-opacity="0.45" />
            <stop offset="55%" stop-color="var(--sig)" stop-opacity="0.32" />
            <stop offset="100%" stop-color="var(--p)" stop-opacity="0.28" />
          </radialGradient>
          <linearGradient id="holoOrbitGrad" x1="0%" y1="0%" x2="100%" y2="100%">
            <stop offset="0%" stop-color="var(--sig)" stop-opacity="0.85" />
            <stop offset="50%" stop-color="var(--p)" stop-opacity="0.45" />
            <stop offset="100%" stop-color="var(--pu)" stop-opacity="0.75" />
          </linearGradient>
        </defs>
        <circle cx="160" cy="124" r="98" fill="url(#holoCoreGlow)" class="nucleus-aura" />
        <g class="holo-rotor cw">
          <circle cx="160" cy="124" r="102" class="atlas-ring outer" />
          <circle cx="160" cy="124" r="102" stroke="url(#holoOrbitGrad)" class="atlas-arc-accent" />
        </g>
        <g class="holo-rotor ccw">
          <ellipse cx="160" cy="124" rx="88" ry="44" transform="rotate(28 160 124)" class="atlas-gyrus g1" />
          <ellipse cx="160" cy="124" rx="88" ry="44" transform="rotate(-32 160 124)" class="atlas-gyrus g2" />
        </g>
        <ellipse cx="160" cy="124" rx="46" ry="88" transform="rotate(14 160 124)" class="atlas-gyrus g3" />
        <circle cx="160" cy="124" r="72" class="orb-glass-shell" />
        <path d="M 112 78 A 66 66 0 0 1 198 70" class="orb-specular-arc" />
        {#each nodePositions as pos, idx}
          <path d={`M ${pos.x} ${pos.y} Q ${pos.cx} ${pos.cy} 160 124`} class={`atlas-synapse ${pos.tone}`} />
          {#if backendConnected}
            <circle r="2.8" class={`atlas-impulse ${pos.tone}`}>
              <animateMotion dur={`${3.4 + idx * 0.55}s`} repeatCount="indefinite" path={`M ${pos.x} ${pos.y} Q ${pos.cx} ${pos.cy} 160 124`} />
            </circle>
          {/if}
        {/each}
        {#each nodePositions as pos}
          <g transform={`translate(${pos.x} ${pos.y})`} class={`atlas-node ${pos.tone}`}>
            <circle r="10" class="node-halo" />
            <circle r="4" class="node-core" />
          </g>
        {/each}
        {#if backendConnected}
          <circle cx="160" cy="124" r="24" class="nucleus-wave" />
        {/if}
        <g class="holo-rotor ccw-fast">
          <circle cx="160" cy="124" r="35" class="nucleus-sanctum-ring" />
        </g>
        <circle cx="160" cy="124" r="21" class="nucleus-core" />
        <circle cx="160" cy="124" r="6" class="nucleus-seed" />
      </svg>
    {/if}

    <div class="atlas-caption">
      <span class={`atlas-pulse-tag ${backendConnected ? "ok" : "bad"}`}>
        <em class={`dot ${backendConnected ? "" : "blocked"}`}></em>
        {backendConnected ? onlineLabel : offlineLabel}
      </span>
      <span class="atlas-profile-code" title={profileText}>{profileText}</span>
      {#if scopePrimary}
        <span class="atlas-scope-seal">{scopePrimary}</span>
      {/if}
    </div>
  </div>

  <!-- Borderless Flat Tonal Cortex Widgets -->
  <div class="lobe-slices">
    {#each cards as card, idx}
      {@const Icon = card.icon}
      <article class={`lobe-slice tone-${idx}`}>
        <div class="lobe-slice-head">
          <span class="lobe-title">{card.title}</span>
          <span class="lobe-icon"><Icon size={15} strokeWidth={2} /></span>
        </div>
        <div class="lobe-value-row">
          <strong class="lobe-value">{card.value}</strong>
        </div>
        <p class="lobe-desc">{card.desc}</p>
      </article>
    {/each}
    <div class="lobe-peripheral-bar">
      <div class="lobe-pill-stat"><span>{skillLabel}</span><strong>{skillCount === null ? "N/A" : skillCount}</strong></div>
      <div class="lobe-pill-stat"><span>{transportLabel}</span><strong>{enabledTransportCount}</strong></div>
      <div class="lobe-pill-stat"><span>{deviceLabel}</span><strong>{activeDeviceCount}</strong></div>
    </div>
  </div>
</div>
