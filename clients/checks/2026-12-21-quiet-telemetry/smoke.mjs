// Run against a local mock build. Uses new browser contexts and no saved credentials.
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);
const engine = process.env.BROWSER || 'chromium';
assert.match(engine, /^(chromium|webkit|firefox)$/);
const browserType = require(process.env.PLAYWRIGHT_PACKAGE || 'playwright')[engine];
const port = Number(process.env.PORT || 3100);
assert.ok(Number.isSafeInteger(port) && port > 0 && port <= 65535);
const baseURL = 'http://127.0.0.1:' + port;
const browser = await browserType.launch({ headless: true });
console.log(engine, browser.version());

async function verify(width, height, colorScheme) {
  const mobile = width < 768;
  const context = await browser.newContext({
    baseURL, colorScheme, viewport: { width, height }, isMobile: engine !== 'firefox' && mobile, hasTouch: mobile,
    locale: 'zh-CN', timezoneId: 'Asia/Shanghai', reducedMotion: 'reduce', serviceWorkers: 'block'
  });
  const issues = [];
  await context.route('**/*', route => {
    const r = route.request(), url = new URL(r.url());
    if (url.origin !== baseURL || url.pathname.startsWith('/api/') || url.pathname === '/health' || r.method() !== 'GET') {
      issues.push(r.method() + ' ' + url.pathname);
      return route.abort();
    }
    return route.continue();
  });
  const page = await context.newPage();
  page.setDefaultTimeout(8000);
  page.on('pageerror', e => issues.push(e.message));
  page.on('response', r => { if (r.status() >= 400) issues.push(r.status() + ' ' + new URL(r.url()).pathname); });
  const role = (kind, name) => page.getByRole(kind, { name, exact: typeof name === 'string' }).filter({ visible: true }).first();
  const button = name => role('button', name);
  const visible = pattern => page.getByText(pattern, { exact: typeof pattern === 'string' }).filter({ visible: true }).first().waitFor();
  const choose = async (name, at) => {
    await button('模拟数据，选择演示情景').click();
    const dialog = role('dialog', '演示情景');
    await dialog.waitFor();
    if (at) await page.clock.setFixedTime(new Date(at));
    await dialog.getByRole('button', { name, exact: true }).first().click();
    await dialog.waitFor({ state: 'hidden' });
  };
  async function settlePrefetch() {
    // Give WebKit time to finish link prefetches before replacing the whole document.
    if (engine === 'webkit' && page.url() !== 'about:blank') await page.waitForLoadState('networkidle');
  }
  async function visit(path) {
    await settlePrefetch();
    const response = await page.goto(path, { waitUntil: 'domcontentloaded' });
    assert.ok(response?.ok(), path);
    await page.waitForFunction(() => !!window.aliaMock);
  }
  async function checkWidth() {
    await page.evaluate(() => document.fonts.ready);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), 0, page.url());
  }
  try {
    await page.clock.setFixedTime(new Date('2026-12-21T14:03:00+08:00'));
    await visit('/login');
    await button('用演示账号登录').click();
    await page.waitForURL(url => url.pathname === '/');
    // Trigger a replay between two display ticks. Its first countdown must start at 38.
    await choose('重新演示审批', '2026-12-21T14:03:00.700+08:00');
    const firstCount = page.getByText(/3[89] 秒后过期/).filter({ visible: true }).first();
    assert.match(await firstCount.innerText(), /38 秒后过期/);
    await visit('/actions/e-4a7c9');
    await button('批准').waitFor();
    // The tab was hidden past the deadline. On return it should remove both decisions.
    await page.clock.setFixedTime(new Date('2026-12-21T14:03:38.700+08:00'));
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await visible('这项请求已过期');
    assert.equal(await button('批准').count() + await button('拒绝').count(), 0);
    await visit('/');
    await choose('重新演示审批');
    await visible(/38 秒后过期/);
    await checkWidth();
    assert.equal(await page.evaluate(() => document.documentElement.classList.contains('dark')), colorScheme === 'dark');
    const dot = page.locator(mobile ? 'button[aria-label=打开导航] img:visible' : '[data-slot=sidebar-header] img[src*="presence"]:visible').first();
    await dot.waitFor();
    assert.equal(await dot.evaluate(img => getComputedStyle(img).animationName), 'none');
    await page.emulateMedia({ reducedMotion: 'no-preference' });
    await page.waitForFunction(selector => [...document.querySelectorAll(selector)].some(img => img.offsetWidth && getComputedStyle(img).animationName === 'alia-breathe'),
      mobile ? 'button[aria-label=打开导航] img' : '[data-slot=sidebar-header] img');
    await page.emulateMedia({ reducedMotion: 'reduce' });
    await visit('/actions/e-4a7c9');
    await visible(/第 12 轮/);
    await choose('模拟设备离线');
    await visible(/请先恢复模拟设备连接/);
    assert.ok(await button('批准').isDisabled());
    assert.ok(await button('拒绝').isEnabled());
    await choose('恢复设备连接');
    await button('批准').click();
    await visible(/等待设备回执/);
    await choose('模拟超时');
    await visible('结果未确认');
    await button('查询本次结果').click();
    await visible(/已查询这条指令/);
    await visible('结果未确认');
    await choose('收到回执');
    await visible('已完成');
    await settlePrefetch();
    await page.reload();
    await visible('已完成');
    await checkWidth();
    await visit('/capabilities/tools/turn-head');
    await role('link', '查看关联请求').click();
    await visible('清除筛选');
    await visible('看向门口');
    assert.ok(!await page.getByText(/把书房灯调到/).count());
    await role('link', /^待审批/).click();
    await visible('本页没有匹配的待审批动作');
    await role('link', '清除筛选').click();
    await visible(/第 11 轮/);
    await checkWidth();
    await visit('/capabilities/graphs');
    await visible('接线工作台需要连接真实服务');
    assert.equal(await page.locator('[data-testid=graph-publish]').count(), 0);
    await checkWidth();
    await visit('/settings/account');
    const edit = button('编辑');
    await edit.press('Enter');
    const dialog = page.getByRole('dialog');
    await dialog.waitFor();
    await page.keyboard.press('Control+b');
    assert.equal(await dialog.count(), 1);
    await page.keyboard.press('Escape');
    await dialog.waitFor({ state: 'hidden' });
    await page.waitForFunction(() => document.activeElement?.innerText === '编辑');
    await visit('/memory');
    const group = role('radiogroup', '分类');
    const first = group.getByRole('radio').first();
    await first.press('ArrowRight');
    assert.equal(await group.getByRole('radio').nth(1).getAttribute('aria-checked'), 'true');
    await page.keyboard.press('Home');
    assert.equal(await first.getAttribute('aria-checked'), 'true');
    assert.equal(await group.locator('[role=radio][tabindex="0"]').count(), 1);
    if (mobile) {
      await button(/正在读《沙丘》/).press('Enter');
      await page.waitForFunction(() => document.activeElement?.getAttribute('aria-label') === '记忆列表' || document.activeElement?.innerText === '记忆列表');
      await page.keyboard.press('Enter');
      await page.waitForFunction(() => document.activeElement?.innerText?.includes('正在读《沙丘》'));
    }
    await checkWidth();
    assert.deepEqual(issues, []);
    console.log(width + '×' + height, colorScheme, 'passed');
  } catch (error) {
    console.error(width, page.url(), issues, (await page.locator('body').innerText().catch(() => '')).slice(-300));
    throw error;
  } finally {
    await context.close();
  }
}

try {
  for (const [width, height, theme] of [[1440, 1023, 'light'], [390, 844, 'dark'], [320, 640, 'light']]) {
    await verify(width, height, theme);
  }
} finally {
  await browser.close();
}
