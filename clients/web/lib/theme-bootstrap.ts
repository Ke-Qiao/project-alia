// The root layout must render a string here, never a reference to a client module.
export const THEME_STORAGE_KEY = 'alia.theme';

/** Apply the saved appearance before first paint, even when storage is blocked. */
export const themeBootScript = `(() => {
  let theme;
  try { theme = localStorage.getItem('${THEME_STORAGE_KEY}'); } catch {}
  const dark = theme === 'dark' || (theme !== 'light' && matchMedia('(prefers-color-scheme: dark)').matches);
  document.documentElement.classList.toggle('dark', dark);
})();`;
