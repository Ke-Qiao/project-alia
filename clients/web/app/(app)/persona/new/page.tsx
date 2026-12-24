import type { Metadata } from 'next';
import { Suspense } from 'react';

import PageLoading from '@/app/(app)/loading';
import { PersonaEditorView } from '@/components/views/persona-editor-view';

export const metadata: Metadata = { title: '新建人格 · Alia' };

export default function NewPersonaPage() {
  return (
    <Suspense fallback={<PageLoading />}>
      <PersonaEditorView />
    </Suspense>
  );
}
