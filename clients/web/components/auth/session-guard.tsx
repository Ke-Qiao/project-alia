'use client';

import { useRouter } from 'next/navigation';
import { useEffect } from 'react';
import { SWRConfig } from 'swr';

import { Spinner } from '@/components/ui/spinner';
import { useSession } from '@/lib/auth/session';

// Scope the cache and unsaved component state to one account, including cross-tab changes.
const privateCache = { provider: () => new Map() };

const pendingScreen = (
  <div className="flex flex-1 items-center justify-center">
    <Spinner />
  </div>
);

/** Renders children only for a signed-in user; otherwise sends the browser to /login. */
export function RequireSession({ children }: React.PropsWithChildren) {
  const session = useSession();
  const router = useRouter();

  useEffect(() => {
    if (session === null) router.replace('/login');
  }, [session, router]);

  if (!session) return pendingScreen;
  const { id, role, status } = session.user;
  return <SWRConfig key={JSON.stringify([id, role, status])} value={privateCache}>{children}</SWRConfig>;
}

/** Renders children only for a signed-out visitor; a signed-in user goes to the overview. */
export function RequireGuest({ children }: React.PropsWithChildren) {
  const session = useSession();
  const router = useRouter();

  useEffect(() => {
    if (session) router.replace('/');
  }, [session, router]);

  if (session !== null) return pendingScreen;
  return children;
}
