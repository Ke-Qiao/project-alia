// Runtime-neutral API primitives. Keep this file free of React Native and `@/`
// imports so node:test can load it directly.

export type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

export type ApiErrorPayload = {
  error?: string;
  message?: string;
  code?: string;
};

export class ApiError extends Error {
  status: number;
  payload: ApiErrorPayload | JsonValue | null;

  constructor(status: number, message: string, payload: ApiErrorPayload | JsonValue | null = null) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.payload = payload;
  }
}

/**
 * The server rejected both the access token and the refresh token. Credentials
 * have been cleared; the app shell redirects to /login.
 */
export class AuthExpiredError extends ApiError {
  constructor(message = 'Your session has expired. Please sign in again.') {
    super(401, message);
    this.name = 'AuthExpiredError';
  }
}

export function isAuthRejection(error: unknown): error is ApiError {
  return error instanceof ApiError && error.status === 401;
}
