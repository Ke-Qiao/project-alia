'use client';

import { useCallback } from 'react';

import { logout } from '@/lib/api/generated';
import { sessionStore } from '@/lib/auth/session';
import { signOut } from '@/lib/auth/sign-out';
import { useMutation } from '@/lib/data';

export function useSignOut() {
  const { trigger } = useMutation(logout);
  return useCallback(() => signOut(sessionStore, refreshToken => trigger({ body: { refresh_token: refreshToken } })), [trigger]);
}
