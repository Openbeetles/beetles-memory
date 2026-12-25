import { invoke } from "@tauri-apps/api/core";

type DesktopConsoleResponse = {
  statusCode: number;
  body: string;
};

export class ConsoleApiResponseError extends Error {
  constructor(
    public readonly statusCode: number,
    message: string,
    public readonly errorKey: string | null = null,
    public readonly reason: string | null = null,
    public readonly capability: string | null = null,
  ) {
    super(message);
    this.name = "ConsoleApiResponseError";
  }
}

export function buildConsoleApiError(
  statusCode: number,
  rawBody: string,
  fallbackStatusText = "",
): ConsoleApiResponseError {
  let errorKey: string | null = null;
  let reason: string | null = null;
  let capability: string | null = null;
  const trimmed = rawBody.trim();
  if (trimmed.startsWith("{")) {
    try {
      const parsed = JSON.parse(trimmed) as Record<string, unknown>;
      if (typeof parsed.error_key === "string" && parsed.error_key.trim()) {
        errorKey = parsed.error_key.trim();
      }
      if (typeof parsed.reason === "string" && parsed.reason.trim()) {
        reason = parsed.reason.trim();
      }
      if (typeof parsed.capability === "string" && parsed.capability.trim()) {
        capability = parsed.capability.trim();
      }
    } catch {
      // Non-JSON response body falls back to raw status text below.
    }
  }
  const detail = reason ?? errorKey ?? (trimmed || fallbackStatusText.trim());
  const message = detail ? `${statusCode} ${detail}` : String(statusCode);
  return new ConsoleApiResponseError(statusCode, message, errorKey, reason, capability);
}

export async function apiJson<T>(path: string, init: RequestInit = {}): Promise<T> {
  if (isTauriRuntime()) {
    return await tauriJson<T>(path, init);
  }
  return await httpJson<T>(path, init);
}

async function httpJson<T>(path: string, init: RequestInit): Promise<T> {
  const headers = new Headers(init.headers);
  headers.set("content-type", "application/json");
  const response = await fetch(path, {
    ...init,
    headers,
  });
  if (!response.ok) {
    const rawBody = await response.text().catch(() => "");
    throw buildConsoleApiError(response.status, rawBody, response.statusText);
  }
  return await response.json() as T;
}

async function tauriJson<T>(path: string, init: RequestInit): Promise<T> {
  const headers = new Headers(init.headers);
  const response = await invoke<DesktopConsoleResponse>("console_request", {
    request: {
      method: (init.method ?? "GET").toUpperCase(),
      path,
      body: requestBody(init.body),
      idempotencyKey: headers.get("x-idempotency-key") ?? "",
    },
  });
  if (response.statusCode < 200 || response.statusCode >= 300) {
    throw buildConsoleApiError(response.statusCode, response.body);
  }
  return JSON.parse(response.body) as T;
}

function requestBody(body: BodyInit | null | undefined): string {
  if (body == null) return "";
  if (typeof body === "string") return body;
  throw new Error("Tauri console API only accepts string JSON bodies");
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined"
    && ("__TAURI_INTERNALS__" in window || "__TAURI__" in window);
}
