<script lang="ts">
  import { Cpu, Crosshair, Droplets, Feather, LoaderCircle, RefreshCw } from "lucide-svelte";
  import type { ConsoleCopy } from "../lib/i18n";
  import { SKIN_IDS, type IconComponent, type Page, type PageId, type Theme } from "../lib/types";
  import { navGroupsWithPages } from "../lib/view-model";
  import { windowDragRegion } from "../lib/window-drag";
  import NavIcon from "./NavIcon.svelte";

  const SKIN_SWATCH_ICON: Record<Theme, IconComponent> = {
    liquid: Droplets,
    teenage: Cpu,
    cyber: Crosshair,
    archive: Feather,
  };

  const BRAND_SUB: Record<Theme, string> = {
    liquid: "Memory OS",
    teenage: "FIELD LAB · 01",
    cyber: "PRTS // VISOR",
    archive: "浮生记忆志",
  };

  let {
    t,
    pages,
    activePage,
    isTauri,
    brand,
    theme = "liquid",
    loading = false,
    backendConnected = false,
    onSelectPage,
    onThemeChange,
    onRefresh,
  }: {
    t: ConsoleCopy;
    pages: Page[];
    activePage: PageId;
    isTauri: boolean;
    brand: ConsoleCopy["brand"];
    theme?: Theme;
    loading?: boolean;
    backendConnected?: boolean;
    onSelectPage: (pageId: PageId) => void;
    onThemeChange?: (theme: Theme) => void;
    onRefresh?: () => void | Promise<void>;
  } = $props();

  const groups = $derived(navGroupsWithPages(t, pages));
</script>

<aside class="sidebar">
  <div class="sidebar-rail">
    {#if isTauri}
      <div class="titlebar-spacer" data-tauri-drag-region use:windowDragRegion aria-hidden="true"></div>
    {/if}

    <div class="sidebar-brand" data-tauri-drag-region use:windowDragRegion>
      <div class="sidebar-emblem" data-tauri-drag-region>
        {#if theme === "archive"}
          <span class="archive-seal-stamp" data-tauri-drag-region aria-hidden="true">记</span>
        {:else}
          <img src="/logo.svg" alt="" class="sidebar-logo" width="22" height="22" />
        {/if}
      </div>
      <div class="sidebar-brand-copy" data-tauri-drag-region>
        <strong data-tauri-drag-region>Beetle Memory</strong>
        <em class="sidebar-kicker" data-tauri-drag-region>{BRAND_SUB[theme]}</em>
      </div>
    </div>

    <nav class="nav" aria-label={brand.name}>
      {#each groups as group, gIdx}
        <div class="nav-group">
          <div class="nav-group-label">
            {#if theme === "cyber"}<i class="skin-tag-prefix">0{gIdx + 1}//</i>{:else if theme === "archive"}<i class="skin-tag-prefix">卷{["一", "二", "三"][gIdx] ?? "一"} ·</i>{/if}
            <span>{group.label}</span>
          </div>
          {#each group.pages as page}
            <button
              class:active={activePage === page.id}
              class="nav-item"
              type="button"
              onclick={() => onSelectPage(page.id)}
            >
              <NavIcon pageId={page.id} skin={theme} />
              <span class="nav-label">{page.label}</span>
              {#if page.count}<span class="nav-count">{page.count}</span>{/if}
              {#if activePage === page.id && theme === "cyber"}<i class="cyber-caret" aria-hidden="true">▸</i>{/if}
            </button>
          {/each}
        </div>
      {/each}
    </nav>

    <div class="sidebar-dock">
      <div class="dock-pulse-row">
        <span class="dock-status">
          <em class={`dot ${backendConnected ? "" : "blocked"}`}></em>
          <span>{backendConnected ? t.labels.connected : t.labels.disconnected}</span>
        </span>
        {#if onRefresh}
          <button class="dock-sync-btn" type="button" onclick={onRefresh} disabled={loading} title={t.actions.apply} aria-label={t.actions.apply}>
            {#if loading}<LoaderCircle class="spin-icon" size={12} />{:else}<RefreshCw size={12} />{/if}
          </button>
        {/if}
      </div>
      {#if onThemeChange}
        <div class="sb-skin-grid" role="radiogroup" aria-label={t.systemSettings.skinLabel}>
          {#each SKIN_IDS as skinId}
            {@const SwatchIcon = SKIN_SWATCH_ICON[skinId]}
            {@const meta = t.systemSettings.skins[skinId]}
            <button
              type="button"
              role="radio"
              aria-checked={theme === skinId}
              class:active={theme === skinId}
              class={`skin-chip chip-${skinId}`}
              title={`${meta.name} — ${meta.tag}`}
              onclick={() => onThemeChange(skinId)}
            >
              <SwatchIcon size={12} strokeWidth={2} />
              <span>{meta.short}</span>
            </button>
          {/each}
        </div>
      {/if}
    </div>
  </div>
</aside>
