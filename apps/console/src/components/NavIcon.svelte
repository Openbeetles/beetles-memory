<script lang="ts">
  import {
    Antenna,
    Blocks,
    BookOpen,
    Brain,
    BrainCircuit,
    Cable,
    Cog,
    Compass,
    Cpu,
    Disc3,
    Feather,
    Fingerprint,
    Gauge,
    HardDrive,
    KeyRound,
    Laptop,
    Network,
    Orbit,
    Radar,
    Radio,
    RadioTower,
    Satellite,
    ScanEye,
    ScrollText,
    ShieldAlert,
    SlidersHorizontal,
    SlidersVertical,
    Sparkle,
    Sparkles,
    Stamp,
    Terminal,
    Waypoints,
  } from "lucide-svelte";
  import type { IconComponent, PageId, Theme } from "../lib/types";

  let { pageId, skin = "liquid" }: { pageId: PageId; skin?: Theme } = $props();

  const SKIN_ICONS: Record<Theme, Record<PageId, IconComponent>> = {
    liquid: {
      overview: Brain,
      workbench: Sparkles,
      skills: BookOpen,
      "llm-gateway": Blocks,
      transports: Radio,
      devices: Laptop,
      "model-config": BrainCircuit,
      account: SlidersHorizontal,
    },
    teenage: {
      overview: Cpu,
      workbench: Gauge,
      skills: Disc3,
      "llm-gateway": Cable,
      transports: Antenna,
      devices: HardDrive,
      "model-config": SlidersVertical,
      account: Cog,
    },
    cyber: {
      overview: Radar,
      workbench: ScanEye,
      skills: Terminal,
      "llm-gateway": Network,
      transports: Satellite,
      devices: ShieldAlert,
      "model-config": Orbit,
      account: Fingerprint,
    },
    archive: {
      overview: Compass,
      workbench: Feather,
      skills: ScrollText,
      "llm-gateway": Waypoints,
      transports: RadioTower,
      devices: KeyRound,
      "model-config": Sparkle,
      account: Stamp,
    },
  };

  const Icon = $derived(SKIN_ICONS[skin]?.[pageId] ?? SKIN_ICONS.liquid[pageId]);
  const stroke = $derived(skin === "cyber" ? 1.7 : skin === "teenage" ? 2.15 : skin === "archive" ? 1.65 : 1.95);
</script>

<span class="nav-glyph" data-page={pageId} aria-hidden="true">
  <Icon size={15} strokeWidth={stroke} />
</span>
