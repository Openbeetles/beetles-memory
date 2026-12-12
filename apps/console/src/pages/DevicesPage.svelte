<script lang="ts">
  import { Fingerprint, KeyRound, Laptop, LoaderCircle, Plus, Shield } from "lucide-svelte";
  import StatusBadge from "../components/StatusBadge.svelte";
  import type { ConsoleCopy } from "../lib/i18n";
  import type { Device } from "../lib/types";
  import { deviceLabel } from "../lib/view-model";

  type DeviceBusyAction = "rotate_key" | "disable" | "enable";

  let {
    t,
    devices,
    backendConnected,
    actionError,
    busyDeviceId,
    busyDeviceAction,
    onOpenAddDevice,
    onRotateAppKey,
    onToggleDevice,
  }: {
    t: ConsoleCopy;
    devices: Device[];
    backendConnected: boolean;
    actionError: string;
    busyDeviceId: string | null;
    busyDeviceAction: DeviceBusyAction | null;
    onOpenAddDevice: () => void;
    onRotateAppKey: (deviceId: string) => void;
    onToggleDevice: (deviceId: string) => void;
  } = $props();

  const allowedCount = $derived(devices.filter((d) => d.desiredStatus === "allowed").length);
  const disabledCount = $derived(devices.length - allowedCount);
</script>

<div class="subpage-stack">
  <header class="panel module-banner">
    <div class="module-banner-head">
      <span class="module-squircle amber" aria-hidden="true"><Shield size={19} strokeWidth={2} /></span>
      <div class="module-banner-main">
        <h2>{t.devicesPanel.title}</h2>
        <span class="module-kicker">{t.devicesPanel.notice}</span>
      </div>
    </div>
    <div class="module-banner-metrics">
      <div class="mini-readout">
        <span>{t.devicesPanel.allow}</span>
        <strong>{allowedCount}</strong>
      </div>
      <div class="mini-readout">
        <span>{t.devicesPanel.disable}</span>
        <strong>{disabledCount}</strong>
      </div>
      <button class="primary-button" type="button" onclick={onOpenAddDevice} disabled={!backendConnected || busyDeviceId !== null}>
        <Plus size={14} /> {t.addDevice.btn}
      </button>
    </div>
  </header>

  {#if actionError}
    <p class="panel-action-error" role="alert">{actionError}</p>
  {/if}

  <section class="panel node-registry-panel">
    <div class="device-ledger">
      <div class="device-ledger-row header">
        {#each t.deviceHeaders as header}<span>{header}</span>{/each}
      </div>
      {#each devices as device}
        {@const rotateBusy = busyDeviceId === device.deviceId && busyDeviceAction === "rotate_key"}
        {@const toggleBusy = busyDeviceId === device.deviceId && (busyDeviceAction === "disable" || busyDeviceAction === "enable")}
        <div class="device-ledger-row">
          <div class="node-ident-cell">
            <span class={`node-slot-badge ${device.desiredStatus === "allowed" ? "ok" : "off"}`}>
              <Laptop size={15} strokeWidth={2} />
            </span>
            <div>
              <strong>{deviceLabel(t, device)}</strong>
              <small>{device.deviceId}</small>
            </div>
          </div>
          <div class="node-key-cell">
            <Fingerprint size={13} />
            <code class="mono">{device.appKey}</code>
          </div>
          <span><StatusBadge {t} status={device.status} label={device.desiredStatus === "allowed" ? t.devicesPanel.allow : t.devicesPanel.disable} /></span>
          <span class="row-actions">
            <button type="button" disabled={!backendConnected || busyDeviceId !== null} onclick={() => onRotateAppKey(device.deviceId)}>
              {#if rotateBusy}<LoaderCircle class="spin-icon" size={12} />{:else}<KeyRound size={11} />{/if}
              {t.actions.rotate}
            </button>
            <button type="button" disabled={!backendConnected || busyDeviceId !== null} onclick={() => onToggleDevice(device.deviceId)}>
              {#if toggleBusy}<LoaderCircle class="spin-icon" size={12} />{/if}
              {device.desiredStatus === "allowed" ? t.actions.disable : t.actions.enable}
            </button>
          </span>
        </div>
      {:else}
        <div class="blueprint-empty">
          <div class="blueprint-reticle" aria-hidden="true"><span></span><i></i></div>
          <strong>{backendConnected ? t.devicesPanel.empty : t.labels.backendOffline}</strong>
          <small>AppKey · Isolated Credential</small>
        </div>
      {/each}
    </div>
  </section>
</div>
