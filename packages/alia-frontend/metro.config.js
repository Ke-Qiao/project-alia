const { getDefaultConfig } = require('expo/metro-config');
const path = require('path');
const { withUniwindConfig } = require('uniwind/metro');

const projectRoot = __dirname;
const workspaceRoot = path.resolve(projectRoot, '../..');
const config = getDefaultConfig(projectRoot);
const packageRouterRoot = path.relative(workspaceRoot, path.join(projectRoot, 'app')).replace(/\\/g, '/');

// Metro needs the workspace root for pnpm's symlinked node_modules layout.
// Expo CLI still owns the app root from this package, while Metro's file map
// needs the workspace root so real paths under node_modules/.pnpm do not escape
// the transform root.
config.projectRoot = workspaceRoot;
config.watchFolders = [projectRoot];
config.resolver.nodeModulesPaths = [
  path.resolve(projectRoot, 'node_modules'),
  path.resolve(workspaceRoot, 'node_modules'),
];
config.transformer.unstable_allowRequireContext = true;

const rewriteRequestUrl = config.server.rewriteRequestUrl;
config.server.rewriteRequestUrl = (url) => {
  const rewritten = rewriteRequestUrl ? rewriteRequestUrl(url) : url;

  if (!rewritten.includes('.bundle?')) {
    return rewritten;
  }

  const baseUrl = 'https://alia.local';
  const parsed = new URL(rewritten, baseUrl);
  if (parsed.searchParams.get('transform.routerRoot') === 'app') {
    parsed.searchParams.set('transform.routerRoot', packageRouterRoot);
  }

  return rewritten.startsWith('/') ? `${parsed.pathname}${parsed.search}` : parsed.toString();
};

module.exports = withUniwindConfig(config, {
  // relative path to your global.css file (from previous step)
  cssEntryFile: './global.css',
  // (optional) path where we gonna auto-generate typings
  // defaults to project's root
  dtsFile: './uniwind-types.d.ts',
});
