# Alia Web · 静默刻度

[设计封面](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=0-1)指向 `clients/web`。本次基于现有控制台完善现场、对话、动作、人格、能力、设备、记忆和设置，覆盖桌面与手机浏览器，保留浅色、深色和跟随系统的首次显示。原生客户端、后端代码及生产环境不在本次改动范围内。

[桌面现场](desktop.png) · [手机现场](phone.png) · [手机深色](phone-dark.png) · [对话](chat.png) · [审批键盘焦点](approval-focus.png) · [回执超时](timeout.png)

## 先试一次审批

1. 打开[本机演示](http://127.0.0.1:3100/login)，点击「用演示账号登录」。如果已有会话，直接进入「现场」。在同一网址用过真实账号时，请用独立浏览器配置文件演示。
2. 点击页头「模拟数据」，手机上显示「模拟」。选择「重新演示审批」。两条示例分别在 38 秒和 220 秒后过期，已有对话、记忆和设置会保留。
3. 在「转头看你」到期前点「批准」。再打开演示面板，选「模拟超时」。打开[该动作详情](http://127.0.0.1:3100/actions/e-4a7c9)，点击「查询本次结果」。没有回执时仍应显示「结果未确认」。再从演示面板点「收到回执」，刷新后应仍为「已完成」。

演示使用浏览器里的示例数据，不控制设备。入口在 `clients/web/components/mock-badge.tsx`，倒计时和状态在 `clients/web/lib/console/time.ts` 及 `clients/web/lib/mock/{dataset,host}.ts`。

## 改动前后

在相同的 Chromium 测试条件下，320 像素宽的记忆页和人格页原先分别超出屏幕 47 和 52 像素，现均为 0。24 次深色页面加载中误显示浅色的次数从 11 降到 0。37 次长文本测试中出现溢出的次数从 28 降到 0。交互流程由 32 项通过增至 35 项全部通过。原始检查在本机的 `run/quiet-telemetry-20261221/qa/before/`，汇总见 [beforeAndAfter](results.json)。

## 验收结果

[结果明细](results.json)记录 2026-12-21 UTC 的测试范围、节点、视窗、方法、差异、接口和实测时间。同一功能会在不同尺寸重复检查，各行不相加。完整本机图集在 `run/quiet-telemetry-20261221/qa/release/index.html`。离线压缩包解压后打开顶层 `index.html`。

| 检查 | 观察 |
| --- | --- |
| [桌面](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=128-180)、[深色与手机](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=128-181)、[跨页流程](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=285-170) | 54、28、9 个画框共 91 个。各状态均已在浏览器中复现并截图，包含重复出现的页面。 |
| [桌面现场](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=332-8751)和[手机现场](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=338-3001) | 14 个现场状态各测 8 个区域，112 处位置与尺寸一致。27 份 SVG 与来源文件相同，79 次渲染尺寸检查通过。 |
| 页面布局 | Chromium 151、Firefox 153、WebKit 26.5 各跑 33 条路径与 8 组尺寸和主题，共 792 组。没有发现空白页、横向溢出、图片加载失败或超出视口的可用控件。Firefox 用窄视窗和触控模拟。 |
| 操作 | 35 项流程、35 项演示情景、112 项按钮命中与导航、100 项旋转和缩放、37 项长文本、24 项暗色加载及 10 项故障恢复通过。另测了 209 条历史记录按 100、100、9 分页和按工具筛选。 |
| 实际计时 | 桌面和手机都从 38 秒起跳。两个请求到期后详情页在下一次刷新计时显示时移除审批按钮，重新载入仍显示过期。点击处理会单独检查当下时间。 |
| 键盘与可读性 | 浅色和深色各查 58 个页面状态、19 个对话框、242 次键盘焦点移动和 2,623 处普通文本。对话框均能留住并归还焦点，所测文字未发现低对比度。开启 Chromium 完整无障碍树时，每种主题记录 38 条焦点辅助元素 `span` 的 `aria-hidden` 警告。未用真人读屏器验证。 |
| 关闭模拟模式，浏览器提供接口响应 | 两种宽度共 64 项通过。涵盖网络中断、服务端冲突、无权访问、设备重启、停止请求及回执不匹配。审批跨页时只发出一次确认。 |
| 关闭模拟模式，连接本机 Rust 和独立 PostgreSQL | 19 项通过，包括注册、消息刷新读回、配置保存、人格发布和新成员查看、跨标签页登出。199 次请求中含 9 次写入。未绑定设备的 3 种设备查询返回预期的 404，页面没有填入示例读数。模型、语音和向量使用空实现。测试服务和数据库已关闭。 |
| 代码与构建 | 47 项单元测试、ESLint、TypeScript、启用和关闭模拟的 Next.js 生产构建均通过。 |

## 设计取舍与限制

- 全部抽检的 196 处布局中有 194 处完全一致。手机[浅色抽屉](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=416-5727)和[深色抽屉](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=416-5985)后面的底栏相差 123 像素。设计把 967 高的背景放进了 844 高的画框。网页将底栏固定在实际视窗底部，打开抽屉后锁住背景。
- 首页按剩余审批时间排序，仪表条按读数计算。真实模式区分服务端开始处理、设备收到指令和设备确认停稳。无回执时查询原记录，未下发才可撤回。依据在 `clients/web/lib/console/{action-evidence,actions,presence}.ts`。动作筛选和导出按当前页计算，每页最多 100 条。最近 24 小时设备活动只依据取回的最近 100 条记录。
- [桌面](desktop.png)和[手机](phone.png)的浅色现场有完整的 Figma 图像和节点资料。套餐限制使部分设计上下文无法取得，包括[封面](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=18-218)、[深色手机现场](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=344-3284)及范围外的[安卓对话](https://www.figma.com/design/YK35RJls7f8Z7UGRkGicmu/Alia-Web-Quiet-Telemetry?node-id=577-6307)。封面图和网页画框元数据可读。其余页面结合这些资料与已有组件实现，未逐屏逐像素认证。
- 沙箱起初阻止 Chromium 启动和 PostgreSQL 的 `initdb` 共享内存操作，获得许可后均已重跑。`sysctl` 的硬件查询受限，`mdls` 未能读取 MiSans 字体信息，字体另用 `fc-scan` 和浏览器核对。`alia-server --help` 走到了原配置解析，遇到 `active_embedding_profile` 字段错误。联测使用隔离配置，未改原配置。
- 未实测物理 Pi、真实灯具或机械动作、麦克风和语音链路、外部 OAuth、模型回复质量、实体手机、原生 iOS 与 Android 或生产部署。浏览器引擎测试不能替代真机验收。

## 复测

在仓库根目录运行下列命令。如果已有本机预览，可直接运行后面的浏览器检查。

```sh
pnpm web:test
pnpm web:typecheck
pnpm web:lint
NEXT_PUBLIC_ALIA_MOCK=1 NEXT_PUBLIC_ALIA_API_URL=http://127.0.0.1:3100 pnpm web:build
pnpm --dir clients/web exec next start --hostname 127.0.0.1 --port 3100
```

在另一个终端，使用已安装的 Playwright 和对应浏览器运行[关键流程检查](smoke.mjs)。脚本只允许本机的只读页面和资源请求，会拦截真实 API 和外部访问。若 Node 找不到 Playwright，将 `PLAYWRIGHT_PACKAGE` 指向本机已安装的 Playwright 包目录。测试时使用 Playwright 1.62.1。脚本覆盖每个引擎的三个视窗。完整截图与延时测试是另外运行的。

```sh
for engine in chromium firefox webkit
do
  BROWSER="$engine" PORT=3100 node clients/checks/2026-12-21-quiet-telemetry/smoke.mjs || break
done
```
