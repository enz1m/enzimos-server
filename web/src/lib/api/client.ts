import type { ApiError } from "./generated/ApiError";
import type { Disk } from "./generated/Disk";
import type { Health } from "./generated/Health";
import type { LoginResponse } from "./generated/LoginResponse";
import type { Notification } from "./generated/Notification";
import type { Session } from "./generated/Session";

/** An API failure carrying the server's stable error code. */
export class ApiFailure extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    readonly retryAfter?: number,
  ) {
    super(message);
  }
}

let csrfToken = "";

/** Remembers the session's CSRF token for every change request. */
export function setCsrfToken(token: string): void {
  csrfToken = token;
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if (method !== "GET" && csrfToken) headers["X-CSRF-Token"] = csrfToken;
  let response: Response;
  try {
    response = await fetch(`/api/v1${path}`, {
      method,
      credentials: "same-origin",
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  } catch {
    throw new ApiFailure(0, "unreachable", "network error");
  }
  if (!response.ok) {
    let error: ApiError = { code: "http-error", message: response.statusText };
    try {
      error = (await response.json()) as ApiError;
    } catch {
      // Non-JSON bodies keep the generic code.
    }
    throw new ApiFailure(response.status, error.code, error.message, error.retryAfter);
  }
  if (response.status === 204) return undefined as T;
  return (await response.json()) as T;
}

export const api = {
  health: () => request<Health>("GET", "/health"),
  session: () => request<Session>("GET", "/session"),
  setup: (setupToken: string, name: string, password: string) =>
    request<LoginResponse>("POST", "/setup", { setupToken, name, password }),
  login: (name: string, password: string) => request<LoginResponse>("POST", "/auth/login", { name, password }),
  loginCode: (pendingToken: string, code: string) =>
    request<LoginResponse>("POST", "/auth/login/totp", { pendingToken, code }),
  logout: () => request<void>("POST", "/auth/logout", {}),
  disks: () => request<Disk[]>("GET", "/disks"),
  notifications: () => request<Notification[]>("GET", "/notifications"),
  markRead: (upTo: number) => request<void>("POST", "/notifications/read", { upTo }),
};
