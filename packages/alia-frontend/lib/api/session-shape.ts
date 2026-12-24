import type { SessionUser } from '@/lib/session/provider';

export type SessionContextShape = {
  effectiveBaseUrl: string | null;
  accessToken: string | null;
  refreshToken: string | null;
  user: SessionUser | null;
  authGeneration: number;
  refreshAccessToken: (
    failedAccessToken: string,
    requestBaseUrl: string | null,
    requestAuthGeneration: number
  ) => Promise<string>;
  expireAuth: (expected: {
    baseUrl: string | null;
    authGeneration: number;
    accessToken?: string | null;
    refreshToken?: string | null;
  }) => Promise<void>;
};
