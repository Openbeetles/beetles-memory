<script lang="ts">
  import { Cpu, Crosshair, Droplets, Feather, Globe, KeyRound, LockKeyhole, Palette, ShieldCheck, SlidersHorizontal } from "lucide-svelte";
  import PanelHeader from "../components/PanelHeader.svelte";
  import type { ConsoleCopy } from "../lib/i18n";
  import { SKIN_IDS, type IconComponent, type KVRow, type Lang, type Theme } from "../lib/types";

  const SKIN_ICON: Record<Theme, IconComponent> = {
    liquid: Droplets,
    teenage: Cpu,
    cyber: Crosshair,
    archive: Feather,
  };

  let {
    t,
    lang,
    theme = "liquid",
    accountFields,
    onLangChange,
    onThemeChange,
  }: {
    t: ConsoleCopy;
    lang: Lang;
    theme?: Theme;
    accountFields: KVRow[];
    onLangChange: (lang: Lang) => void;
    onThemeChange?: (theme: Theme) => void;
  } = $props();
</script>

<div class="split-console-grid">
  <section class="panel sovereign-vault-panel">
    <div class="sovereign-emblem-row">
      <div class="sovereign-hex" aria-hidden="true">
        <svg viewBox="0 0 88 88">
          <polygon points="44,6 78,25 78,63 44,82 10,63 10,25" class="hex-outer" />
          <polygon points="44,16 69,30 69,58 44,72 19,58 19,30" class="hex-inner" />
          <circle cx="44" cy="44" r="7" class="hex-core" />
        </svg>
      </div>
      <div>
        <h3 class="sovereign-title">{t.account.title}</h3>
        <span class="module-kicker"><ShieldCheck size={12} /> {lang === "zh-CN" ? "本地主权内存边界" : "Local Sovereign Boundary"}</span>
      </div>
    </div>

    <div class="runtime-summary">
      {#each accountFields as row}
        <div><span>{row.label}</span><strong>{row.value}</strong></div>
      {/each}
    </div>

    <div class="notice">
      <LockKeyhole size={16} />
      <span>{t.account.notice}</span>
    </div>
  </section>

  <section class="panel locale-matrix-panel">
    <PanelHeader title={t.systemSettings.title} icon={SlidersHorizontal} />

    {#if onThemeChange}
      <div class="locale-kicker-row">
        <Palette size={13} />
        <span>{t.systemSettings.skinLabel}</span>
      </div>
      <div class="skin-gallery-grid" role="radiogroup" aria-label={t.systemSettings.skinLabel}>
        {#each SKIN_IDS as skinId}
          {@const SkinIcon = SKIN_ICON[skinId]}
          {@const meta = t.systemSettings.skins[skinId]}
          <button
            type="button"
            role="radio"
            aria-checked={theme === skinId}
            class:active={theme === skinId}
            class={`skin-gallery-card preview-${skinId}`}
            onclick={() => onThemeChange(skinId)}
          >
            <div class="skin-card-head">
              <span class="skin-card-badge"><SkinIcon size={14} strokeWidth={2} /></span>
              <span class="skin-swatches" aria-hidden="true"><i></i><i></i><i></i></span>
            </div>
            <strong>{meta.name}</strong>
            <small>{meta.tag}</small>
          </button>
        {/each}
      </div>
    {/if}

    <div class="locale-kicker-row">
      <Globe size={13} />
      <span>{t.systemSettings.langLabel}</span>
    </div>

    <div class="locale-cards" role="radiogroup" aria-label={t.systemSettings.langLabel}>
      <button
        type="button"
        role="radio"
        aria-checked={lang === "zh-CN"}
        class:active={lang === "zh-CN"}
        class="locale-card"
        onclick={() => onLangChange("zh-CN")}
      >
        <strong>{t.systemSettings.langOptions.zh}</strong>
        <span class="locale-code">简体</span>
      </button>
      <button
        type="button"
        role="radio"
        aria-checked={lang === "en"}
        class:active={lang === "en"}
        class="locale-card"
        onclick={() => onLangChange("en")}
      >
        <strong>{t.systemSettings.langOptions.en}</strong>
        <span class="locale-code">EN</span>
      </button>
    </div>

    <div class="sovereign-spec-strip">
      <div><span>{lang === "zh-CN" ? "私密原文外发" : "Private Raw"}</span><strong>0</strong></div>
      <div><span>{lang === "zh-CN" ? "内核权限" : "Authority"}</span><strong>In-Process</strong></div>
      <div><span>{lang === "zh-CN" ? "本地密钥链" : "Keyring"}</span><KeyRound size={14} /></div>
    </div>
  </section>
</div>
