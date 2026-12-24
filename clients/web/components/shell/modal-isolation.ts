'use client';

let openPortals = 0;
let restoreInert = false;
let returnTarget: HTMLElement | null = null;

/** Callback ref on a modal viewport. Keep the covered page out of the accessibility tree. */
export function isolateModalPage(viewport: HTMLElement | null) {
  if (!viewport?.querySelector('[aria-modal="true"]')) return;
  const doc = viewport.ownerDocument;
  const page = doc.querySelector<HTMLElement>('[data-slot="app-page"]');
  if (!page || page.contains(viewport)) return;
  if (openPortals === 0) {
    restoreInert = page.inert;
    const trigger = doc.activeElement;
    returnTarget = trigger instanceof HTMLElement && page.contains(trigger) ? trigger : null;
    returnTarget?.blur();
    page.inert = true;
  }
  openPortals++;
  return () => {
    openPortals--;
    if (openPortals > 0) return;
    page.inert = restoreInert;
    const trigger = returnTarget;
    returnTarget = null;
    // Controlled dialogs may open without a Dialog.Trigger. Respect focus chosen by the caller.
    queueMicrotask(() => {
      if (trigger && !page.inert && doc.activeElement === doc.body && page.contains(trigger)) {
        trigger.focus({ preventScroll: true });
      }
    });
  };
}
