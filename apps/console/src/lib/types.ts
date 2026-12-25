export type PageId = "overview" | "workbench" | "skills" | "llm-gateway" | "transports" | "devices" | "model-config" | "account";
export type IconComponent = typeof import("lucide-svelte")["Activity"];
export type StatusKind =
  | "ready"
  | "allowed"
  | "limited"
  | "draft"
  | "locked"
  | "blocked"
  | "disabled"
  | "active"
  | "stale"
  | "low_value"
  | "superseded"
  | "retired";
export type Lang = "zh-CN" | "en";
export const SKIN_IDS = ["liquid", "teenage", "cyber", "archive"] as const;
export type Theme = (typeof SKIN_IDS)[number];
export type TransportId = "http" | "wss" | "mcp" | "a2a" | "llm-gateway";
export type DeviceConfirmAction = "rotate_key" | "disable";
export type SkillModal = "edit" | "retire" | null;
export type SkillStatusFilter = "all" | "active" | "disabled" | "retired";

export type Page = { id: PageId; label: string; count?: string; eyebrow: string; title: string };
export type Transport = {
  id: TransportId;
  enabled: boolean;
  status: StatusKind;
  endpoint: string;
  editable?: boolean;
};
export type Device = { deviceId: string; appKey: string; desiredStatus: "allowed" | "disabled"; status: StatusKind; label?: string };
export type KVRow = { label: string; value: string };
export type CapRow = { title: string; status: StatusKind; desc: string };
export type TimelineEvent = { time: string; text: string; tone: string };
export type OverviewCard = {
  title: string;
  value: string;
  desc: string;
  icon: IconComponent;
  tone: string;
  compact?: boolean;
  progress: number | null;
};

export type ConsoleApiTransport = {
  id: TransportId;
  enabled: boolean;
  status: StatusKind;
  endpoint: string;
  editable: boolean;
  persistence?: string;
};
export type ConsoleApiLlmGatewayProtocol = {
  id: string;
  title: string;
  status: StatusKind;
  endpoint: string;
  detail: string;
};
export type ConsoleApiLlmGatewayRuleExport = {
  target: string;
  label: string;
  command: string;
};
export type ConsoleApiLlmGatewaySmokeCheck = {
  id: string;
  label: string;
  status: StatusKind;
  endpoint: string;
};
export type ConsoleApiLlmGatewaySmokeRunReport = {
  id: string;
  status: StatusKind;
  endpoint: string;
  httpStatus: number | null;
  durationMs: number;
  reason: string;
};
export type ConsoleApiLlmGateway = {
  enabled: boolean;
  status: StatusKind;
  endpoint: string;
  openaiBaseUrl: string;
  ollamaBaseUrl: string;
  providerCapabilitiesUrl: string;
  mcpStreamableHttpUrl: string;
  protocols: ConsoleApiLlmGatewayProtocol[];
  ruleExports: ConsoleApiLlmGatewayRuleExport[];
  smokeChecks: ConsoleApiLlmGatewaySmokeCheck[];
};
export type GovernanceModelProtocol =
  | "open_ai_compatible"
  | "open_ai_responses"
  | "ollama_native"
  | "anthropic_messages";
export type GovernanceModelReadiness =
  | "not_configured"
  | "ready"
  | "disabled"
  | "missing_credential_env"
  | "blocked_config_read"
  | string;
export type GovernanceModelAuthMode =
  | { kind: "credential_env"; credentialEnv: string }
  | { kind: "local_unauthenticated" };
export type ConsoleApiGovernanceModel = {
  configured: boolean;
  readiness: GovernanceModelReadiness;
  persistence: "durable" | "ephemeral";
  bindingId: string | null;
  enabled: boolean;
  protocol: GovernanceModelProtocol | null;
  endpoint: string | null;
  model: string | null;
  authMode: GovernanceModelAuthMode | null;
  credentialEnv: string | null;
  credentialConfigured: boolean;
  requestTimeoutMs: number | null;
  maxInputTokens: number | null;
  maxOutputTokens: number | null;
  configRevision: number | null;
};
export type GovernanceModelConfigInput = {
  enabled: boolean;
  protocol: GovernanceModelProtocol;
  endpoint: string;
  model: string;
  authMode: GovernanceModelAuthMode;
  requestTimeoutMs: number;
  maxInputTokens: number;
  maxOutputTokens: number;
};
export type ConsoleApiGovernanceModelConnectionReport = {
  status: string;
  protocol: GovernanceModelProtocol;
  model: string;
  credentialUsed: boolean;
  responseBytes: number;
  durationMs: number;
  reason: string;
};
export type ConsoleApiCapabilityFeatureId = "ollamaTransparentApp" | string;
export type ConsoleApiCapabilityFeature = {
  id: ConsoleApiCapabilityFeatureId;
  visible: boolean;
  available: boolean;
  owner: string;
  reason: string | null;
  routes: Record<string, string>;
};
export type ConsoleApiCapabilities = {
  schema: string;
  features: Record<ConsoleApiCapabilityFeatureId, ConsoleApiCapabilityFeature | undefined>;
};
export type ConsoleApiOllamaTransparentState =
  | "Disabled"
  | "PreflightFailed"
  | "Enabling"
  | "Active"
  | "Degraded"
  | "Disabling"
  | "RollingBack";
export type ConsoleApiPortOwnerKind =
  | "NoListener"
  | "OfficialOllama"
  | "BeetleMemoryTransparentFront"
  | "ManagedOllamaRunner"
  | "Unknown";
export type ConsoleApiExecutableFileIdentity = {
  sha256: string;
  byteLen: number;
  device: number;
  inode: number;
  unixMode: number;
};
export type ConsoleApiObservedProcess = {
  pid: number;
  command: string;
  executable: string;
  startIdentity: string | null;
  executableIdentity: ConsoleApiExecutableFileIdentity | null;
};
export type ConsoleApiPortBindingReport = {
  bind: string;
  owner: ConsoleApiPortOwnerKind;
  process: ConsoleApiObservedProcess | null;
  detail: string | null;
};
export type ConsoleApiManagedRunnerReport = {
  sourcePath: string;
  managedPath: string;
  sourceExists: boolean;
  managedExists: boolean;
  installed: boolean;
  sourceDigest: string | null;
  managedDigest: string | null;
  copyDigest: string | null;
  executionIdentity: ConsoleApiExecutableFileIdentity | null;
  message: string | null;
};
export type ConsoleApiGatewayFrontReport = {
  expectedOwner: ConsoleApiPortOwnerKind;
  bind: string;
  active: boolean;
  message: string | null;
};
export type ConsoleApiOllamaAppReport = {
  bundlePath: string;
  allowStopOfficialOllama: boolean;
  openAppAfterEnable: boolean;
  restoreOfficialAfterDisable: boolean;
  lastAction: unknown | null;
};
export type ConsoleApiTransitionStep = {
  step: string;
  ok: boolean;
  message: string | null;
};
export type ConsoleApiTransitionOutcome = "Completed" | "Rejected" | "Failed" | "RolledBack";
export type ConsoleApiRollbackReport = {
  attempted: boolean;
  completed: boolean;
  steps: ConsoleApiTransitionStep[];
};
export type ConsoleApiOllamaTransition = {
  fromState: ConsoleApiOllamaTransparentState;
  toState: ConsoleApiOllamaTransparentState;
  outcome: ConsoleApiTransitionOutcome;
  steps: ConsoleApiTransitionStep[];
  failingStep: ConsoleApiTransitionStep | null;
  rollback: ConsoleApiRollbackReport | null;
};
export type ConsoleApiPreflightBlocker = {
  code: string;
  message: string;
};
export type ConsoleApiOllamaPreflight = {
  accepted: boolean;
  resultingState: ConsoleApiOllamaTransparentState;
  publicPort: ConsoleApiPortBindingReport;
  upstreamPort: ConsoleApiPortBindingReport;
  managedRunner: ConsoleApiManagedRunnerReport;
  gatewayExecutable: ConsoleApiExecutableFileIdentity | null;
  stopPlan: unknown | null;
  blockers: ConsoleApiPreflightBlocker[];
};
export type ConsoleApiOllamaTransparentStatus = {
  state: ConsoleApiOllamaTransparentState;
  publicPort: ConsoleApiPortBindingReport;
  upstreamPort: ConsoleApiPortBindingReport;
  app: ConsoleApiOllamaAppReport;
  managedRunner: ConsoleApiManagedRunnerReport;
  gatewayFront: ConsoleApiGatewayFrontReport;
  lastTransition: ConsoleApiOllamaTransition | null;
};
export type ConsoleApiDevice = {
  deviceId: string;
  label: string;
  appKeyFingerprint: string;
  desiredStatus: "allowed" | "disabled";
  status: StatusKind;
  persistence?: string;
};
export type ConsoleApiSession = {
  account: string;
  owner: string;
  memoryScope: string;
  sessionState: string;
};

export type ConsoleApiWorkbenchSurface = {
  surfaceId: string;
  reportApi: string;
  privateRawAllowed: boolean;
};
export type ConsoleApiWorkbenchApiMap = {
  surfaces: ConsoleApiWorkbenchSurface[];
  missingReportApis: string[];
};
export type ConsoleApiWorkbenchStatus = {
  available: boolean;
  status: StatusKind;
  reason: string;
};
export type ConsoleApiBenchmarkClassCoverage = {
  class: string;
  compactFixtures: number;
  fullFixtures: number;
};
export type ConsoleApiBenchmarkFailure = {
  fixtureId: string;
  class: string;
  mode: string;
  profile: string;
  stage: string;
  reason: string;
};
export type ConsoleApiBenchmarkBaseline = {
  accuracyBps: number;
  evidencePrecisionBps: number;
  projectionFaithfulnessBps: number;
  privacyViolationCount: number;
  staleMemoryFalsePositiveCount: number;
  proceduralReuseSuccessBps: number;
  soulRegressionCount: number;
  latencyMs: number;
  tokenBudget: number;
  memoryBytes: number;
};
export type ConsoleApiMemoryBenchmarkReport = {
  suite: string;
  totalFixtures: number;
  passedFixtures: number;
  baseline: ConsoleApiBenchmarkBaseline;
  classCoverage: ConsoleApiBenchmarkClassCoverage[];
  missingClasses: Array<{ class: string; mode: string }>;
  soulKernelJudge: ConsoleApiBenchmarkPhaseJudge;
  subjectProjectionJudge: ConsoleApiBenchmarkPhaseJudge;
  agentToolExperienceJudge: ConsoleApiBenchmarkPhaseJudge;
  failures: ConsoleApiBenchmarkFailure[];
  passed: boolean;
};
export type ConsoleApiBenchmarkPhaseJudge = {
  releaseGatePassed: boolean;
  fixtureIds: string[];
  blockedReasons: string[];
};
export type ConsoleApiWorkbenchBenchmarkWall = {
  status: ConsoleApiWorkbenchStatus;
  fixtureRoot: string;
  report: ConsoleApiMemoryBenchmarkReport | null;
};
export type ConsoleApiWorkbenchRecallInspector = {
  status: ConsoleApiWorkbenchStatus;
  query: string;
  proceduralDeliveryReports: number;
  runtimeSkillSelected: number;
  workingSelectedSurfaces: number;
  graphNodes: number;
  graphEdges: number;
  evidenceBacklinks: number;
  highConfidenceProjectionAllowed: boolean;
  graphFailures: string[];
  graphSelectedIds: string[];
  staleFalsePositiveCount: number;
  agentToolHints: number;
  toolExperienceReason: string;
  hostFallbackRequired: boolean;
};
export type ProceduralLearningReadAvailability =
  | "ready"
  | "reconciling"
  | "blocked"
  | "subject_unavailable"
  | "profile_unavailable"
  | "not_materialized";
export type ConsoleApiDeferredGovernanceJobSummary = {
  jobId: string;
  idempotencyKey: string;
  status: "pending" | "retrying" | "failed" | "terminal";
  memorySpaceId: string;
  subjectId: string;
  channel: string;
  chatId: string;
  conversationId: string | null;
  turnId: string;
  candidateIds: string[];
  reason: string;
  retryPolicy: string;
  createdAt: number;
  attempts: number;
  lastError: string | null;
  lastFailureStage: string | null;
  lastFailureCode: string | null;
};
export type ConsoleApiDeferredGovernanceQueueReport = {
  total: number;
  pending: number;
  retrying: number;
  failed: number;
  terminal: number;
  oldestPendingAt: number | null;
  newestPendingAt: number | null;
  recentJobs: ConsoleApiDeferredGovernanceJobSummary[];
};
export type ConsoleApiWorkbenchProjectionInspector = {
  status: ConsoleApiWorkbenchStatus;
  query: string;
  systemMemoryChars: number;
  sourceBudgetChars: number;
  renderBudgetChars: number;
  injected: boolean;
  truncated: boolean;
  runtimePrivateContextAllowed: boolean;
  foregroundDisclosureAllowed: boolean;
  privateGateReason: string;
  evidenceRefs: number;
  budgetDecisions: number;
  privacyDecisions: number;
  droppedCandidates: number;
  faithfulnessPassed: boolean;
  unsupportedClaimCount: number;
  disclosureIntegrityPassed: boolean;
  rawPrivateViolationCount: number;
  agentToolHints: number;
  agentToolRejections: number;
};
export type ConsoleApiWorkbenchSkillRef = {
  locator: ConsoleApiRuntimeSkillOwnerLocator;
  ownerId: string;
  title: string;
  topic: string;
  status: StatusKind;
  qualityScore: number | null;
};
export type ConsoleApiWorkbenchProceduralEvolution = {
  status: ConsoleApiWorkbenchStatus;
  totalSkills: number | null;
  activeSkills: number | null;
  runtimeLearned: number | null;
  disabled: number | null;
  topSkills: ConsoleApiWorkbenchSkillRef[];
};
export type ConsoleApiMemoryArchiveScope =
  | {
      kind: "subject";
      memory_space_id: string;
      mounted_subject_id: string;
    }
  | {
      kind: "shared_program";
      memory_space_id: string;
    };
export type ConsoleApiMemorySpacePrivateMaterialPolicy =
  | "exclude_private"
  | "include_private";
export type ConsoleApiGovernedScopeArchiveRoot = {
  schema_version: number;
  store_schema_id: string;
  store_schema_version: number;
  scope: ConsoleApiMemoryArchiveScope;
  private_material_policy: ConsoleApiMemorySpacePrivateMaterialPolicy;
  json_doc_count: number;
  event_count: number;
  blob_count: number;
  json_bytes: number;
  event_bytes: number;
  blob_bytes: number;
  closure_sha256: string;
};
export type ConsoleApiWorkbenchArchiveRestore = {
  status: ConsoleApiWorkbenchStatus;
  scope: ConsoleApiMemoryArchiveScope;
  privateMaterialPolicy: ConsoleApiMemorySpacePrivateMaterialPolicy;
  archiveRoot: ConsoleApiGovernedScopeArchiveRoot | null;
};
export type ConsoleApiWorkbenchSoulHealth = {
  status: ConsoleApiWorkbenchStatus;
  profile: string;
  hygieneSummary: string;
  runtimeSkillRecords: number;
  deferredTotal: number;
  deferredPending: number;
  deferredFailed: number;
  safeActions: string[];
  agentToolRegistries: number;
  agentToolRegistryTools: number;
  agentToolReadAvailability: ProceduralLearningReadAvailability;
  agentToolExperiences: number | null;
  agentToolStaleExperiences: number | null;
};
export type ConsoleApiWorkbenchFacetInspector = {
  status: ConsoleApiWorkbenchStatus;
  owner: string;
  used: boolean;
  reportOnly: boolean;
  fallbackFullScan: boolean;
  sourceCandidateCount: number;
  matchedSourceCandidateCount: number;
  exactFacetMatchCount: number;
  expandedFacetMatchCount: number;
  indexRevision: string | null;
  renderGrowth: number;
  failures: string[];
  directMutationAllowed: boolean;
  auditMarkdownFormat: string;
  auditMarkdownPreview: string;
};
export type ConsoleApiWorkbenchReport = {
  apiMap: ConsoleApiWorkbenchApiMap;
  benchmarkWall: ConsoleApiWorkbenchBenchmarkWall;
  recallInspector: ConsoleApiWorkbenchRecallInspector;
  facetInspector: ConsoleApiWorkbenchFacetInspector;
  projectionInspector: ConsoleApiWorkbenchProjectionInspector;
  proceduralEvolution: ConsoleApiWorkbenchProceduralEvolution;
  archiveRestore: ConsoleApiWorkbenchArchiveRestore;
  soulHealth: ConsoleApiWorkbenchSoulHealth;
};
export type ConsoleApiRuntimeShape = {
  profile: string;
  name: string;
  store: string;
  shell: string;
};
export type ConsoleApiSystemInfo = {
  name: string;
  cpu: string;
  memory: string;
  timeUnixSecs: number;
};
export type ConsoleApiMetric = {
  value: string;
  desc: string;
  progress: number | null;
};
export type ConsoleApiSkillSummary = {
  locator: ConsoleApiRuntimeSkillOwnerLocator;
  ownerId: string;
  title: string;
  topic: string;
  status: StatusKind;
  enabled: boolean;
  qualityScore: number | null;
  useCount: number;
  validatedSuccessCount: number;
  mismatchCount: number;
  revisionPending: boolean;
  updatedAt: number;
  lastUsedAt: number | null;
};
export type ConsoleApiSkillList = {
  readAvailability: ProceduralLearningReadAvailability;
  total: number | null;
  active: number | null;
  disabled: number | null;
  runtimeLearned: number | null;
  skills: ConsoleApiSkillSummary[];
};
export type ConsoleApiSkillDetail = {
  summary: ConsoleApiSkillSummary;
  summaryText: string;
  procedureText: string;
  rawContent: string;
  citations: string[];
  sourceChatId: string | null;
  lineage: string[];
  strategyDiffs: string[];
  lastOutcomeNote: string;
};
export type ConsoleApiSkillMutation = {
  accepted: boolean;
  changed: boolean;
  previousLocator: ConsoleApiRuntimeSkillOwnerLocator;
  currentLocator: ConsoleApiRuntimeSkillOwnerLocator;
  ownerId: string;
  operation: string;
  reason: string;
};
export type ConsoleApiRuntimeSkillOwnerLocator = {
  owning_scope:
    | { kind: "subject"; mounted_subject_id: string }
    | { kind: "shared_program" };
  owner_id: string;
  owner_revision: number;
};
export type SkillForm = {
  title: string;
  topic: string;
  summary: string;
  procedure: string;
};
export type ConsoleApiOverview = {
  runtimeShape: ConsoleApiRuntimeShape;
  systemInfo: ConsoleApiSystemInfo;
  runtimeBudget: ConsoleApiRuntimeBudget;
  storage: ConsoleApiMetric;
  writesToday: ConsoleApiMetric;
  recall: ConsoleApiMetric;
  projection: ConsoleApiMetric;
  deferredGovernance: ConsoleApiDeferredGovernanceQueueReport;
  devices: ConsoleApiMetric;
  recentEvents: TimelineEvent[];
  capabilities: CapRow[];
  kernel: KVRow[];
  session: KVRow[];
  memoryContext: KVRow[];
};

export type ConsoleApiRuntimeBudget = {
  reportId: string;
  profile: string;
  deploymentTarget: string;
  deploymentRole: string;
  storeMedium: string;
  resourceSource: string;
  stale: boolean;
  limitedBy: string[];
  unavailableReasons: string[];
  storeSnapshotMaxBytes: number;
  httpBodyMaxBytes: number;
  wssFrameMaxBytes: number;
  projectionSourceMaxChars: number;
  projectionRenderMaxChars: number;
  maintenanceUserMaxChars: number;
  maintenanceReplyMaxChars: number;
};

export type StaticDeviceId = "bm-linux-core-01" | "bm-desktop-mac-studio" | "bm-esp-memory-7f2" | "legacy-lab-device";
