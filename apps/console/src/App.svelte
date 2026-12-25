<script lang="ts">
  import { onMount } from "svelte";
  import { ConsoleApiResponseError, isTauriRuntime } from "./api";
  import AddDeviceModal from "./components/AddDeviceModal.svelte";
  import ConfirmActionModal from "./components/ConfirmActionModal.svelte";
  import IssuedKeyModal from "./components/IssuedKeyModal.svelte";
  import Sidebar from "./components/Sidebar.svelte";
  import Topbar from "./components/Topbar.svelte";
  import {
    createDevice,
    fetchWorkbenchReport,
    loadConsoleSnapshot,
    rotateDeviceKey,
    updateDeviceStatus,
    updateTransportConfig,
  } from "./lib/console-api";
  import { copy, readLang, readTheme, STORAGE_KEYS, writeStorage } from "./lib/i18n";
  import type {
    ConsoleApiCapabilities,
    ConsoleApiDevice,
    ConsoleApiGovernanceModel,
    ConsoleApiLlmGateway,
    ConsoleApiOllamaTransparentStatus,
    ConsoleApiOverview,
    ConsoleApiSession,
    ConsoleApiSkillList,
    ConsoleApiSkillSummary,
    ConsoleApiWorkbenchReport,
    Device,
    DeviceConfirmAction,
    Lang,
    PageId,
    Theme,
    Transport,
    TransportId,
  } from "./lib/types";
  import {
    accountRows,
    createOverviewCards,
    displaySystemInfo,
    fromApiDevice,
    localizedEvents,
    localizedKernelRows,
    localizedMemoryContextRows,
    mapDev,
    mapId,
    pagesWithCounts,
    systemInfoSpecRows,
    transportStatRows,
  } from "./lib/view-model";
  import AccountPage from "./pages/AccountPage.svelte";
  import DevicesPage from "./pages/DevicesPage.svelte";
  import LlmGatewayPage from "./pages/LlmGatewayPage.svelte";
  import ModelConfigPage from "./pages/ModelConfigPage.svelte";
  import OverviewPage from "./pages/OverviewPage.svelte";
  import SkillMemoryPage from "./pages/SkillMemoryPage.svelte";
  import TransportsPage from "./pages/TransportsPage.svelte";
  import WorkbenchPage from "./pages/WorkbenchPage.svelte";

  const isTauri = isTauriRuntime();
  const isMacOS   = isTauri && typeof navigator !== "undefined" && navigator.userAgent.includes("Mac OS X");
  const isWindows = isTauri && typeof navigator !== "undefined" && navigator.userAgent.includes("Windows");
  type DeviceBusyAction = DeviceConfirmAction | "enable";

  let activePage: PageId = $state("overview");
  let theme: Theme = $state(readTheme());
  let lang: Lang = $state(readLang());
  let backendConnected = $state(false);
  let consoleLoading = $state(false);
  let workbenchLoading = $state(false);
  let consoleLoadSeq = 0;

  let overviewData = $state<ConsoleApiOverview | null>(null);
  let consoleCapabilities = $state<ConsoleApiCapabilities | null>(null);
  let llmGateway = $state<ConsoleApiLlmGateway | null>(null);
  let governanceModel = $state<ConsoleApiGovernanceModel | null>(null);
  let workbenchReport = $state<ConsoleApiWorkbenchReport | null>(null);
  let ollamaTransparent = $state<ConsoleApiOllamaTransparentStatus | null>(null);
  let sessionData = $state<ConsoleApiSession | null>(null);
  let transports: Transport[] = $state([]);
  let devices: Device[] = $state([]);

  let skillReport = $state<ConsoleApiSkillList | null>(null);
  let skills: ConsoleApiSkillSummary[] = $state([]);

  let addDeviceOpen = $state(false);
  let addDeviceSaving = $state(false);
  let newDevice = $state({ label: "" });
  let formError = $state("");
  let issuedKeyDialog: { deviceId: string; label: string; appKey: string } | null = $state(null);
  let issuedKeyCopied = $state(false);
  let issuedKeyCopying = $state(false);
  let deviceConfirm: { action: DeviceConfirmAction; device: Device } | null = $state(null);
  let deviceActionError = $state("");
  let workbenchError = $state("");
  let transportActionError = $state("");
  let deviceBusy: { deviceId: string; action: DeviceBusyAction } | null = $state(null);
  let transportBusy: { id: TransportId; action: "toggle" | "save" } | null = $state(null);

  const t = $derived(copy[lang]);
  const systemInfo = $derived(displaySystemInfo(overviewData?.systemInfo, lang));
  const enabledTransportCount = $derived(transports.filter((transport) => transport.enabled).length);
  const activeDeviceCount = $derived(devices.filter((device) => device.desiredStatus === "allowed").length);
  const skillCount = $derived(skillReport ? skillReport.total : null);
  const pages = $derived(pagesWithCounts(t, skillCount, transports.length, devices.length));
  const currentPage = $derived(pages.find((page) => page.id === activePage) ?? pages[0]);
  const overviewCards = $derived(createOverviewCards(t, overviewData, systemInfo, lang));
  const transportStats = $derived(transportStatRows(t, enabledTransportCount, transports.length, activeDeviceCount, devices.length));
  const accountFields = $derived(accountRows(t, sessionData, lang));
  const recentEvents = $derived(localizedEvents(overviewData?.recentEvents, t.recentEvents, lang));
  const kernelRows = $derived(localizedKernelRows(overviewData?.kernel, t.kernel.rows, lang));
  const memoryContextRows = $derived(localizedMemoryContextRows(overviewData?.memoryContext, lang));
  const systemInfoSpecs = $derived(systemInfoSpecRows(systemInfo, lang));
  const appModalOpen = $derived(addDeviceOpen || issuedKeyDialog !== null || deviceConfirm !== null);

  $effect(() => writeStorage(STORAGE_KEYS.theme, theme));
  $effect(() => writeStorage(STORAGE_KEYS.lang, lang));
  $effect(() => {
    if (
      activePage === "workbench"
      && backendConnected
      && workbenchReport === null
      && !workbenchLoading
      && !workbenchError
    ) {
      void refreshWorkbenchReport();
    }
  });

  onMount(() => {
    void loadConsoleData();
  });

  function setActivePage(page: PageId) {
    activePage = page;
    transportActionError = "";
    deviceActionError = "";
    if (
      page === "workbench"
      && backendConnected
      && workbenchReport === null
      && !workbenchLoading
      && !workbenchError
    ) {
      void refreshWorkbenchReport();
    }
  }

  function setTheme(nextTheme: Theme) {
    theme = nextTheme;
  }

  function setLang(nextLang: Lang) {
    lang = nextLang;
  }

  async function loadConsoleData() {
    const loadId = ++consoleLoadSeq;
    consoleLoading = true;
    try {
      const snapshot = await loadConsoleSnapshot();
      if (consoleLoadSeq !== loadId) return;
      consoleCapabilities = snapshot.capabilities;
      overviewData = snapshot.overview;
      llmGateway = snapshot.llmGateway;
      governanceModel = snapshot.governanceModel;
      ollamaTransparent = snapshot.ollamaTransparent;
      skillReport = snapshot.skills;
      skills = snapshot.skills.skills;
      transports = snapshot.transports;
      devices = snapshot.devices;
      sessionData = snapshot.session;
      deviceActionError = "";
      transportActionError = "";
      workbenchError = "";
      backendConnected = true;
    } catch {
      if (consoleLoadSeq !== loadId) return;
      overviewData = null;
      consoleCapabilities = null;
      llmGateway = null;
      governanceModel = null;
      workbenchReport = null;
      ollamaTransparent = null;
      skillReport = null;
      skills = [];
      transports = [];
      devices = [];
      sessionData = null;
      backendConnected = false;
    } finally {
      if (consoleLoadSeq === loadId) {
        consoleLoading = false;
      }
    }
  }

  async function refreshWorkbenchReport() {
    if (!backendConnected || workbenchLoading) return;
    workbenchLoading = true;
    workbenchError = "";
    try {
      workbenchReport = await fetchWorkbenchReport();
    } catch (error) {
      workbenchError = error instanceof Error ? error.message : String(error);
      if (!(error instanceof ConsoleApiResponseError)) {
        workbenchReport = null;
        backendConnected = false;
      }
    } finally {
      workbenchLoading = false;
    }
  }

  function openAddDevice() {
    if (addDeviceSaving) return;
    newDevice = { label: "" };
    formError = "";
    addDeviceOpen = true;
  }

  function closeAddDeviceModal() {
    if (addDeviceSaving) return;
    addDeviceOpen = false;
  }

  function setNewDeviceLabel(label: string) {
    newDevice = { label };
  }

  function showIssuedKey(device: ConsoleApiDevice, appKey: string) {
    issuedKeyCopied = false;
    issuedKeyDialog = {
      deviceId: device.deviceId,
      label: device.label,
      appKey,
    };
  }

  function closeIssuedKeyDialog() {
    if (issuedKeyCopying) return;
    issuedKeyDialog = null;
    issuedKeyCopied = false;
  }

  function deviceName(device: Device): string {
    return device.label?.trim() || device.deviceId;
  }

  function openDeviceConfirm(action: DeviceConfirmAction, deviceId: string) {
    const device = devices.find((item) => item.deviceId === deviceId);
    if (!device) return;
    deviceActionError = "";
    deviceConfirm = { action, device };
  }

  function closeDeviceConfirm() {
    deviceConfirm = null;
  }

  async function copyIssuedKey() {
    if (!issuedKeyDialog || issuedKeyCopying || typeof navigator === "undefined" || !navigator.clipboard) return;
    issuedKeyCopying = true;
    try {
      await navigator.clipboard.writeText(issuedKeyDialog.appKey);
      issuedKeyCopied = true;
    } finally {
      issuedKeyCopying = false;
    }
  }

  async function saveDevice(e: SubmitEvent) {
    e.preventDefault();
    if (addDeviceSaving) return;
    if (!newDevice.label.trim()) {
      formError = t.addDevice.requiredError;
      return;
    }
    if (!backendConnected) {
      formError = t.labels.backendOffline;
      return;
    }
    addDeviceSaving = true;
    try {
      const response = await createDevice(newDevice.label.trim());
      devices = [...devices, fromApiDevice(response.device)];
      addDeviceOpen = false;
      showIssuedKey(response.device, response.appKeyOnce);
      void loadConsoleData();
    } catch (error) {
      formError = error instanceof Error ? error.message : String(error);
      if (!(error instanceof ConsoleApiResponseError)) backendConnected = false;
    } finally {
      addDeviceSaving = false;
    }
  }

  async function updateTransport(id: TransportId, update: Partial<Transport>): Promise<boolean> {
    if (!backendConnected || transportBusy !== null) return false;
    const action = Object.prototype.hasOwnProperty.call(update, "enabled") ? "toggle" : "save";
    transportActionError = "";
    transportBusy = { id, action };
    try {
      const transport = await updateTransportConfig(id, update);
      transports = mapId(transports, id, () => transport);
      void loadConsoleData();
      return true;
    } catch (error) {
      transportActionError = error instanceof Error ? error.message : String(error);
      if (!(error instanceof ConsoleApiResponseError)) backendConnected = false;
      return false;
    } finally {
      transportBusy = null;
    }
  }

  function toggleTransport(id: TransportId) {
    if (!backendConnected || transportBusy !== null) return;
    const current = transports.find((transport) => transport.id === id);
    if (!current || current.editable === false) return;
    void updateTransport(id, { enabled: !current.enabled });
  }

  function saveTransportEndpoint(id: TransportId, endpoint: string): Promise<boolean> {
    if (transportBusy !== null) return Promise.resolve(false);
    return updateTransport(id, { endpoint });
  }

  async function rotateAppKey(deviceId: string) {
    if (!backendConnected || deviceBusy !== null) return;
    deviceActionError = "";
    deviceBusy = { deviceId, action: "rotate_key" };
    try {
      const response = await rotateDeviceKey(deviceId);
      devices = mapDev(devices, deviceId, () => fromApiDevice(response.device));
      showIssuedKey(response.device, response.appKeyOnce);
      void loadConsoleData();
    } catch (error) {
      deviceActionError = error instanceof Error ? error.message : String(error);
      if (!(error instanceof ConsoleApiResponseError)) backendConnected = false;
    } finally {
      deviceBusy = null;
    }
  }

  async function disableDevice(deviceId: string) {
    if (!backendConnected || deviceBusy !== null) return;
    deviceActionError = "";
    deviceBusy = { deviceId, action: "disable" };
    try {
      const device = await updateDeviceStatus(deviceId, "disabled");
      devices = mapDev(devices, deviceId, () => device);
      void loadConsoleData();
    } catch (error) {
      deviceActionError = error instanceof Error ? error.message : String(error);
      if (!(error instanceof ConsoleApiResponseError)) backendConnected = false;
    } finally {
      deviceBusy = null;
    }
  }

  function runConfirmedDeviceAction(action: DeviceConfirmAction, deviceId: string) {
    if (deviceBusy !== null) return;
    if (!backendConnected) {
      deviceActionError = t.labels.backendOffline;
      return;
    }
    if (action === "rotate_key") {
      void rotateAppKey(deviceId);
    } else {
      void disableDevice(deviceId);
    }
  }

  function toggleDevice(deviceId: string) {
    if (!backendConnected || deviceBusy !== null) return;
    const current = devices.find((device) => device.deviceId === deviceId);
    if (!current) return;
    if (current.desiredStatus !== "disabled") {
      openDeviceConfirm("disable", deviceId);
      return;
    }
    deviceActionError = "";
    deviceBusy = { deviceId, action: "enable" };
    void updateDeviceStatus(deviceId, "allowed")
      .then((device) => {
        devices = mapDev(devices, deviceId, () => device);
        void loadConsoleData();
      })
      .catch((error) => {
        deviceActionError = error instanceof Error ? error.message : String(error);
        if (!(error instanceof ConsoleApiResponseError)) backendConnected = false;
      })
      .finally(() => {
        deviceBusy = null;
      });
  }
</script>

<svelte:head>
  <title>{t.headTitle}</title>
</svelte:head>

<main
  data-skin={theme}
  class:light={theme === "teenage" || theme === "archive"}
  class:tauri={isTauri}
  class:macos={isMacOS}
  class:windows={isWindows}
  class="shell"
>
  <Sidebar
    {t}
    pages={pages}
    activePage={activePage}
    {isTauri}
    brand={t.brand}
    {theme}
    loading={consoleLoading}
    {backendConnected}
    onSelectPage={setActivePage}
    onThemeChange={setTheme}
    onRefresh={() => void loadConsoleData()}
  />

  <section class="workspace">
    <Topbar
      {t}
      {lang}
      {theme}
      currentPage={currentPage}
      profile={overviewData?.runtimeShape?.profile ?? null}
      {backendConnected}
    />
    <div class="page-shell">
      {#if activePage === "overview"}
        <OverviewPage
          {t}
          {lang}
          {theme}
          {overviewCards}
          {overviewData}
          {systemInfoSpecs}
          {recentEvents}
          {transportStats}
          {kernelRows}
          {memoryContextRows}
          {skillCount}
          {enabledTransportCount}
          {activeDeviceCount}
          {backendConnected}
        />
      {:else if activePage === "workbench"}
        <WorkbenchPage
          {t}
          {lang}
          report={workbenchReport}
          {backendConnected}
          loading={workbenchLoading}
          error={workbenchError}
          onRefresh={refreshWorkbenchReport}
        />
      {:else if activePage === "skills"}
        <SkillMemoryPage
          {t}
          {skillReport}
          {skills}
          {backendConnected}
          onRefresh={loadConsoleData}
          onBackendDisconnected={() => (backendConnected = false)}
        />
      {:else if activePage === "llm-gateway"}
        <LlmGatewayPage
          {t}
          {llmGateway}
          {consoleCapabilities}
          {ollamaTransparent}
          {backendConnected}
          onRefresh={loadConsoleData}
          onBackendDisconnected={() => (backendConnected = false)}
        />
      {:else if activePage === "account"}
        <AccountPage {t} {lang} {theme} {accountFields} onLangChange={setLang} onThemeChange={setTheme} />
      {:else if activePage === "model-config"}
        <ModelConfigPage
          {t}
          {governanceModel}
          {backendConnected}
          onUpdated={(binding) => (governanceModel = binding)}
          onBackendDisconnected={() => (backendConnected = false)}
        />
      {:else if activePage === "transports"}
        <TransportsPage
          {t}
          {transports}
          {backendConnected}
          actionError={transportActionError}
          busyTransportId={transportBusy?.id ?? null}
          busyTransportAction={transportBusy?.action ?? null}
          onToggleTransport={toggleTransport}
          onSaveTransportEndpoint={saveTransportEndpoint}
        />
      {:else if activePage === "devices"}
        <DevicesPage
          {t}
          {devices}
          {backendConnected}
          actionError={deviceActionError}
          busyDeviceId={deviceBusy?.deviceId ?? null}
          busyDeviceAction={deviceBusy?.action ?? null}
          onOpenAddDevice={openAddDevice}
          onRotateAppKey={(deviceId) => openDeviceConfirm("rotate_key", deviceId)}
          onToggleDevice={toggleDevice}
        />
      {/if}
    </div>
  </section>
</main>

{#if appModalOpen}
  <div
    class="modal-root"
    data-skin={theme}
    class:light={theme === "teenage" || theme === "archive"}
    class:tauri={isTauri}
    class:macos={isMacOS}
    class:windows={isWindows}
  >
    {#if addDeviceOpen}
      <AddDeviceModal
        {t}
        label={newDevice.label}
        error={formError}
        loading={addDeviceSaving}
        onClose={closeAddDeviceModal}
        onSubmit={(event) => void saveDevice(event)}
        onLabelChange={setNewDeviceLabel}
      />
    {/if}

    {#if issuedKeyDialog}
      <IssuedKeyModal
        {t}
        dialog={issuedKeyDialog}
        copied={issuedKeyCopied}
        loading={issuedKeyCopying}
        onClose={closeIssuedKeyDialog}
        onCopy={() => void copyIssuedKey()}
      />
    {/if}

    {#if deviceConfirm}
      {@const confirmAction = deviceConfirm.action}
      {@const confirmDeviceId = deviceConfirm.device.deviceId}
      <ConfirmActionModal
        title={confirmAction === "rotate_key" ? t.deviceConfirm.rotateTitle : t.deviceConfirm.disableTitle}
        description={confirmAction === "rotate_key" ? t.deviceConfirm.rotateDesc : t.deviceConfirm.disableDesc}
        subjectLabel={t.deviceConfirm.deviceLabel}
        subject={deviceName(deviceConfirm.device)}
        meta={confirmDeviceId}
        confirmLabel={confirmAction === "rotate_key" ? t.deviceConfirm.rotateConfirm : t.deviceConfirm.disableConfirm}
        cancelLabel={t.actions.cancel}
        closeLabel={t.addDevice.closeLabel}
        onClose={closeDeviceConfirm}
        onConfirm={() => runConfirmedDeviceAction(confirmAction, confirmDeviceId)}
      />
    {/if}
  </div>
{/if}
