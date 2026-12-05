<script lang="ts">
  import { LoaderCircle, RefreshCw } from "lucide-svelte";
  import type { ConsoleCopy } from "../lib/i18n";
  import { SKIN_IDS, type Lang, type Theme } from "../lib/types";
  import { profileLabel } from "../lib/view-model";
  import { windowDragRegion } from "../lib/window-drag";

  let {
    t,
    lang = "zh-CN",
    theme,
    skillCount,
    enabledTransportCount,
    transportCount,
    activeDeviceCount,
    deviceCount,
    backendConnected = false,
    profile = null,
    loading = false,
    onThemeChange,
    onRefresh,
  }: {
    t: ConsoleCopy;
    lang?: Lang;
    theme: Theme;
    skillCount: number;
    enabledTransportCount: number;
    transportCount: number;
    activeDeviceCount: number;
    deviceCount: number;
    backendConnected?: boolean;
    profile?: string | null;
    loading?: boolean;
    onThemeChange: (theme: Theme) => void;
    onRefresh: () => void | Promise<void>;
  } = $props();
</script>

<div class="statusbar" data-tauri-drag-region use:windowDragRegion>
  <div class="sb-telemetry" data-tauri-drag-region>
    <span class={`sb-status-pill ${backendConnected ? "ok" : "bad"}`} data-tauri-drag-region>
      <em class={`dot ${backendConnected ? "" : "blocked"}`}></em>
      {backendConnected ? t.labels.backendOnline : t.labels.backendOffline}
    </span>
    {#if profile}
      <span class="sb-sep" data-tauri-drag-region>·</span>
      <span class="sb-item" data-tauri-drag-region title={profile}>
        {profileLabel(profile, lang)}
      </span>
    {/if}
  </div>
  <div class="sb-right" data-tauri-drag-region>
    <span class="sb-item" data-tauri-drag-region>{t.statusbar.skills} <strong>{skillCount}</strong></span>
    <span class="sb-sep" data-tauri-drag-region>·</span>
    <span class="sb-item" data-tauri-drag-region>{t.statusbar.transports} <strong>{enabledTransportCount}/{transportCount}</strong></span>
    <span class="sb-sep" data-tauri-drag-region>·</span>
    <span class="sb-item" data-tauri-drag-region>{t.statusbar.devices} <strong>{activeDeviceCount}/{deviceCount}</strong></span>
    <div class="sb-skin-grid" role="radiogroup" aria-label={t.systemSettings.skinLabel}>
      {#each SKIN_IDS as skinId}
        <button class:active={theme === skinId} type="button" role="radio" aria-checked={theme === skinId} onclick={() => onThemeChange(skinId)}>
          {t.systemSettings.skins[skinId].short}
        </button>
      {/each}
    </div>
    <button class="sb-restart" type="button" onclick={onRefresh} disabled={loading}>
      {#if loading}<LoaderCircle class="spin-icon" size={11} />{:else}<RefreshCw size={11} />{/if}
      {t.actions.apply}
    </button>
  </div>
</div>
