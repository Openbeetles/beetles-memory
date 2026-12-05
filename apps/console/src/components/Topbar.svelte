<script lang="ts">
  import { Radio, ShieldCheck, Sparkle } from "lucide-svelte";
  import type { ConsoleCopy } from "../lib/i18n";
  import type { NavGroupId } from "../lib/view-model";
  import { profileLabel } from "../lib/view-model";
  import type { Lang, Page, PageId, Theme } from "../lib/types";
  import { windowDragRegion } from "../lib/window-drag";

  const PAGE_GROUP: Record<PageId, NavGroupId> = {
    overview: "memoryCore",
    workbench: "memoryCore",
    skills: "memoryCore",
    "llm-gateway": "ingress",
    transports: "ingress",
    devices: "ingress",
    "model-config": "system",
    account: "system",
  };

  let {
    t,
    lang = "zh-CN",
    theme = "liquid",
    currentPage,
    profile = null,
    backendConnected = false,
  }: {
    t: ConsoleCopy;
    lang?: Lang;
    theme?: Theme;
    currentPage: Page;
    profile?: string | null;
    backendConnected?: boolean;
  } = $props();

  const groupLabel = $derived(t.navGroups[PAGE_GROUP[currentPage.id]]);
</script>

<header class="topbar" data-tauri-drag-region use:windowDragRegion>
  <div class="topbar-left" data-tauri-drag-region>
    <div class="breadcrumb" data-tauri-drag-region>
      <h1 class="bc-title" data-tauri-drag-region>{currentPage.title || currentPage.label}</h1>
      <span class="bc-group" data-tauri-drag-region>{groupLabel}</span>
    </div>
  </div>
  <div class="top-actions" data-tauri-drag-region>
    <div class="os-capsule" data-tauri-drag-region>
      {#if theme === "teenage"}
        <span class={`te-rec-led ${backendConnected ? "ok" : ""}`} aria-hidden="true"></span>
        <span class="capsule-seal ok" data-tauri-drag-region>LOCAL · {backendConnected ? "SYNC" : "HOLD"}</span>
      {:else if theme === "cyber"}
        <span class={`capsule-seal ${backendConnected ? "ok" : ""}`} data-tauri-drag-region>
          <Radio size={12} />
          <span data-tauri-drag-region>{lang === "zh-CN" ? "SEC-0 // 私域装甲" : "SEC-0 // SHIELD"}</span>
        </span>
        <span class="cyber-bars" aria-hidden="true"><i></i><i></i><i></i></span>
      {:else if theme === "archive"}
        <span class="archive-mini-seal" aria-hidden="true">私</span>
        <span class={`capsule-seal ${backendConnected ? "ok" : ""}`} data-tauri-drag-region>
          <Sparkle size={12} />
          <span data-tauri-drag-region>{lang === "zh-CN" ? "内府藏卷 · 隔绝外窥" : "Sealed Codex"}</span>
        </span>
      {:else}
        <span class={`capsule-seal ${backendConnected ? "ok" : ""}`} data-tauri-drag-region>
          <ShieldCheck size={13} />
          <span data-tauri-drag-region>{lang === "zh-CN" ? "私域隔离已开启" : "Sanctum Shield"}</span>
        </span>
      {/if}
      {#if profile}
        <span class="capsule-divider" data-tauri-drag-region></span>
        <span class="capsule-profile" data-tauri-drag-region title={profile}>
          {profileLabel(profile, lang)}
        </span>
      {/if}
    </div>
  </div>
</header>
