// End-to-end check for the simplified (ssr-plus style) panel:
//   overview -> nodes (paste import / manual add / use / delay / delete)
//   -> rules (mode switch, built-in toggles, custom rule, port, save & apply)
//   -> password validation -> legacy route redirects.
//
// Usage (mock mode):
//   SB_MODE=mock SB_MOCK_INSTALLED=true ./target/debug/singbox-manager-rs &
//   node scripts/ui-simple-flow.mjs [baseUrl]
import { spawn } from 'node:child_process'
import { existsSync, mkdirSync, writeFileSync } from 'node:fs'
import { rm, readdir } from 'node:fs/promises'
import { setTimeout as sleep } from 'node:timers/promises'
import path from 'node:path'

const BASE = process.argv[2] ?? 'http://127.0.0.1:8080'
const PORT = Number(process.env.CDP_PORT ?? 9377)
const PASS = process.env.SB_ADMIN_PASSWORD ?? 'password'

const CANDIDATES = [
  process.env.CHROME_BIN,
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  '/usr/bin/google-chrome',
].filter(Boolean)
const bin = CANDIDATES.find((p) => existsSync(p))
if (!bin) {
  console.error('no chrome/edge binary found; set CHROME_BIN')
  process.exit(1)
}

/* ------------------------- API helpers (test setup) ----------------------- */
let cookie = ''
async function apiLogin() {
  const r = await fetch(`${BASE}/api/v1/auth/login`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username: 'admin', password: PASS }),
  })
  const list = r.headers.getSetCookie ? r.headers.getSetCookie() : [r.headers.get('set-cookie') || '']
  cookie = list.map((x) => x.split(';')[0]).filter(Boolean).join('; ')
  return r.status
}
async function api(pathname, opts = {}) {
  const r = await fetch(BASE + pathname, {
    ...opts,
    headers: { 'Content-Type': 'application/json', Cookie: cookie, ...(opts.headers || {}) },
  })
  const text = await r.text()
  let data = null
  try {
    data = text ? JSON.parse(text) : null
  } catch {
    data = text
  }
  return { status: r.status, data }
}
async function getPolicy() {
  const r = await api('/api/v1/policy')
  return r.data
}
async function waitApi(label, predicate, timeout = 15000) {
  const end = Date.now() + timeout
  let last = null
  while (Date.now() < end) {
    last = await getPolicy()
    if (await predicate(last)) return last
    await sleep(200)
  }
  let diag = ''
  try {
    diag = await evaluate(`JSON.stringify({
      alert: [...document.querySelectorAll('.alert')].map((e) => e.textContent.trim()).filter(Boolean),
      toast: [...document.querySelectorAll('.toast, .toast-msg, [class*=toast]')].map((e) => e.textContent.trim()).filter(Boolean).slice(0, 3),
      mode: document.querySelector('.mode-card.active .mode-name')?.textContent.trim(),
      checked: document.querySelector('.mode-card input:checked')?.value,
      btn: [...document.querySelectorAll('.btn')].map((b) => b.textContent.trim() + (b.disabled ? '(disabled)' : '')),
    })`)
  } catch {
    /* page unavailable */
  }
  throw new Error(`timeout waiting for API state: ${label} ${diag}`)
}

if ((await apiLogin()) !== 200) {
  console.error('API login failed — is the mock server running?')
  process.exit(1)
}
// Deterministic starting point.
await api('/api/v1/policy/reset', { method: 'POST', body: '{}' })
const st = await api('/api/v1/status')
if (st.data?.mode === 'mock') {
  // Seed fake binary rule-sets so the rules page never needs the network.
  const dir = path.resolve('data/mockfs/usr/local/share/sing-box')
  mkdirSync(dir, { recursive: true })
  for (const name of ['geosite-cn.srs', 'geoip-cn.srs', 'geosite-category-ads-all.srs']) {
    const f = path.join(dir, name)
    if (!existsSync(f)) writeFileSync(f, Buffer.concat([Buffer.from('SRS\x01'), Buffer.alloc(200)]))
  }
}

/* ------------------------------ browser setup ----------------------------- */
const profile = path.resolve(`./.simple-profile-${process.pid}`)
for (const d of await readdir('.').catch(() => [])) {
  if (d.includes('-profile-') && d !== path.basename(profile)) {
    await rm(d, { recursive: true, force: true }).catch(() => {})
  }
}
const chrome = spawn(
  bin,
  [
    '--headless=new',
    `--remote-debugging-port=${PORT}`,
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--disable-gpu',
    '--window-size=1440,1000',
    'about:blank',
  ],
  { stdio: 'ignore' },
)
let up = false
for (let i = 0; i < 100; i++) {
  try {
    if ((await fetch(`http://127.0.0.1:${PORT}/json/version`)).ok) {
      up = true
      break
    }
  } catch {
    /* not up yet */
  }
  await sleep(150)
}
if (!up) throw new Error(`Chrome devtools did not start on port ${PORT}`)

const target = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json()
const ws = new WebSocket(target.webSocketDebuggerUrl)
await new Promise((res, rej) => {
  ws.addEventListener('open', res, { once: true })
  ws.addEventListener('error', rej, { once: true })
})

let seq = 0
const pending = new Map()
const listeners = new Set()
ws.addEventListener('message', (ev) => {
  const msg = JSON.parse(ev.data)
  if (msg.id !== undefined) {
    const p = pending.get(msg.id)
    if (p) {
      pending.delete(msg.id)
      msg.error ? p.rej(new Error(JSON.stringify(msg.error))) : p.res(msg.result)
    }
    return
  }
  for (const fn of listeners) fn(msg)
})
function send(method, params = {}) {
  const id = ++seq
  ws.send(JSON.stringify({ id, method, params }))
  return new Promise((res, rej) => {
    pending.set(id, { res, rej })
    setTimeout(() => {
      if (pending.has(id)) {
        pending.delete(id)
        rej(new Error(`${method} timed out`))
      }
    }, 20000)
  })
}

let phase = 'boot'
const problems = []
const ignorable = [/\/favicon\.ico$/, /401 .*\/api\/v1\/auth\/me$/]

listeners.add((msg) => {
  if (msg.method === 'Page.javascriptDialogOpening') {
    void send('Page.handleJavaScriptDialog', { accept: true })
  }
})
listeners.add((msg) => {
  if (msg.method === 'Runtime.exceptionThrown') {
    const d = msg.params.exceptionDetails
    problems.push({ phase, kind: 'exception', text: d.exception?.description ?? d.text })
  }
  if (msg.method === 'Runtime.consoleAPICalled' && ['error', 'warning'].includes(msg.params.type)) {
    problems.push({
      phase,
      kind: `console.${msg.params.type}`,
      text: msg.params.args.map((a) => a.value ?? a.description ?? a.type).join(' '),
    })
  }
  if (msg.method === 'Network.responseReceived') {
    const { url, status } = msg.params.response
    if (status >= 400 && !ignorable.some((re) => re.test(`${status} ${url}`))) {
      problems.push({ phase, kind: `http.${status}`, text: url.replace(BASE, '') })
    }
  }
  if (msg.method === 'Network.loadingFailed' && !msg.params.canceled) {
    problems.push({ phase, kind: 'net.fail', text: msg.params.errorText })
  }
})

await send('Page.enable')
await send('Runtime.enable')
await send('Network.enable')

const evaluate = async (expression) => {
  const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true })
  if (r.exceptionDetails) {
    throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text)
  }
  return r.result.value
}

async function goto(url) {
  await send('Page.navigate', { url })
  await sleep(1400)
}
async function waitFor(expr, label, timeout = 8000) {
  const deadline = Date.now() + timeout
  while (Date.now() < deadline) {
    try {
      if (await evaluate(expr)) return true
    } catch {
      /* navigation in flight */
    }
    await sleep(120)
  }
  throw new Error(`timeout waiting for ${label}`)
}
async function clickText(selector, text) {
  const deadline = Date.now() + 10000
  let reason = 'not found'
  while (Date.now() < deadline) {
    const res = await evaluate(`(() => {
      const els = [...document.querySelectorAll(${JSON.stringify(selector)})];
      const el = els.find((e) => e.textContent.trim().startsWith(${JSON.stringify(text)}));
      if (!el) return 'not found';
      if (el.disabled) return 'disabled';
      el.click();
      return 'ok';
    })()`)
    if (res === 'ok') {
      await sleep(250)
      return
    }
    reason = res
    await sleep(150)
  }
  throw new Error(`cannot click ${selector} matching "${text}" (${reason})`)
}
async function setInput(id, value) {
  const ok = await evaluate(`(() => {
    const el = document.getElementById(${JSON.stringify(id)});
    if (!el) return false;
    const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, ${JSON.stringify(value)});
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
  })()`)
  if (!ok) throw new Error(`input #${id} not found`)
  await sleep(80)
}
async function pickSelect(id, label) {
  const ok = await evaluate(`(() => {
    const el = document.getElementById(${JSON.stringify(id)});
    if (!el) return false;
    const root = el.closest('.p-select') || el;
    root.click();
    return true;
  })()`)
  if (!ok) throw new Error(`select #${id} not found`)
  await sleep(250)
  const picked = await evaluate(`(() => {
    const opts = [...document.querySelectorAll('.p-select-overlay .p-select-option')];
    const o = opts.find((x) => x.textContent.trim() === ${JSON.stringify(label)} || x.textContent.trim().startsWith(${JSON.stringify(label)}));
    if (!o) return false;
    for (const t of ['mousedown', 'mouseup', 'click']) {
      o.dispatchEvent(new MouseEvent(t, { bubbles: true, cancelable: true }));
    }
    return true;
  })()`)
  if (!picked) throw new Error(`option "${label}" not found in #${id}`)
  await sleep(250)
}
async function clickMode(label) {
  const ok = await evaluate(`(() => {
    const card = [...document.querySelectorAll('.mode-card')].find((c) => c.textContent.includes(${JSON.stringify(label)}));
    if (!card) return false;
    const input = card.querySelector('input[type=radio]');
    (input || card).click();
    return true;
  })()`)
  if (!ok) throw new Error(`mode card "${label}" not found`)
  await sleep(200)
}
async function toggleSwitch(label, on) {
  const ok = await evaluate(`(() => {
    const sw = [...document.querySelectorAll('.switch')].find((s) => s.textContent.includes(${JSON.stringify(label)}));
    if (!sw) return false;
    const input = sw.querySelector('input[type=checkbox]');
    if (input.checked !== ${on}) input.click();
    return true;
  })()`)
  if (!ok) throw new Error(`switch "${label}" not found`)
  await sleep(200)
}
async function clickSeg(label) {
  const ok = await evaluate(`(() => {
    const b = [...document.querySelectorAll('.seg-item')].find((x) => x.textContent.trim() === ${JSON.stringify(label)});
    if (!b) return false;
    b.click();
    return true;
  })()`)
  if (!ok) throw new Error(`segmented item "${label}" not found`)
  await sleep(200)
}
async function clickRowButton(rowText, buttonText) {
  // Row actions are disabled while another node action (e.g. switching the
  // current node) is still applying, so wait for the button to become enabled.
  const deadline = Date.now() + 10000
  let reason = 'not found'
  while (Date.now() < deadline) {
    reason = await evaluate(`(() => {
      const row = [...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes(${JSON.stringify(rowText)}));
      if (!row) return 'not found';
      const b = [...row.querySelectorAll('button')].find((x) => x.textContent.trim() === ${JSON.stringify(buttonText)});
      if (!b) return 'not found';
      if (b.disabled) return 'disabled';
      b.click();
      return 'ok';
    })()`)
    if (reason === 'ok') {
      await sleep(200)
      return
    }
    await sleep(150)
  }
  throw new Error(`button "${buttonText}" in row "${rowText}" not clickable (${reason})`)
}

let passed = 0
const failures = []
function check(name, ok, detail = '') {
  if (ok) {
    passed++
    console.log(`  \x1b[32mPASS\x1b[0m ${name}`)
  } else {
    failures.push(`${name}${detail ? ` — ${detail}` : ''}`)
    console.log(`  \x1b[31mFAIL\x1b[0m ${name}${detail ? ` — ${detail}` : ''}`)
  }
}

try {
  /* ------------------------------- login -------------------------------- */
  phase = 'login'
  await goto(`${BASE}/login`)
  await waitFor(`!!document.querySelector('#login-password')`, 'login form')
  await setInput('login-password', PASS)
  await evaluate(`document.querySelector('.login-card button[type=submit]').click()`)
  await waitFor(`location.pathname === '/' && document.body.innerText.includes('概览')`, 'home after login')

  /* ------------------------------- home --------------------------------- */
  phase = 'home'
  await waitFor(`!!document.querySelector('.page-head h1')`, 'home heading')
  await waitFor(`document.querySelectorAll('.client-row').length > 0`, 'client rows')
  const home = await evaluate(`JSON.stringify({
    h1: document.querySelector('.page-head h1')?.textContent.trim(),
    nav: [...document.querySelectorAll('.nav-link')].map((n) => n.textContent.trim()),
    buttons: [...document.querySelectorAll('.btn')].map((b) => b.textContent.trim()),
    select: !!document.getElementById('current-node'),
    kpi: document.querySelectorAll('.kpi').length,
    latency: document.querySelectorAll('.latency-card').length,
    clientRows: document.querySelectorAll('.client-row').length,
    hasLiveConns: !!document.getElementById('live-connections'),
    liveRows: document.querySelectorAll('#live-connections .conn-row').length,
    hasTraffic: !!document.querySelector('.traffic-panel'),
    splitCols: document.querySelector('.cc-split') ? getComputedStyle(document.querySelector('.cc-split')).gridTemplateColumns : '',
    hasRouter: !!document.querySelector('.router-panel'),
    logRows: document.querySelectorAll('.log-panel .log-row').length,
    hasLog: !!document.querySelector('.log-panel'),
    row2: [...document.querySelectorAll('.dash-row-2 > .panel .panel-title')].map((n) => n.textContent.trim()),
    row3: [...document.querySelectorAll('.dash-row-3 > .panel .panel-title')].map((n) => n.textContent.trim()),
  })`)
  const h = JSON.parse(home)
  check('概览页渲染', h.h1 === '概览', h1Text(h))
  check(
    '顶部导航包含四个入口',
    h.nav.length === 4 && h.nav.includes('节点') && h.nav.includes('规则与设置') && h.nav.includes('系统设置'),
    JSON.stringify(h.nav),
  )
  check('首页不再显示服务状态与登录页背景面板', await evaluate(`!document.querySelector('.sys-service-panel') && !document.querySelector('.kernel-update') && !document.querySelector('.wp-panel')`))
  check('当前节点选择器存在', h.select)
  check('KPI 与延迟卡片渲染', h.kpi === 4 && h.latency === 4, `kpi=${h.kpi} latency=${h.latency}`)
  check(
    '客户端列表与实时连接列表渲染（已移除实时流量卡片）',
    h.hasTraffic === false && h.clientRows > 0 && h.liveRows > 0,
    `traffic=${h.hasTraffic} clients=${h.clientRows} conns=${h.liveRows}`,
  )
  check('首页已移除路由器状态并显示实时日志', h.hasRouter === false && h.hasLog === true && h.logRows > 0, `router=${h.hasRouter} logRows=${h.logRows}`)
  check(
    '首页布局：上网信息/当前代理两列，客户端与实时连接合并左右两栏',
    h.row2.join(',') === '上网信息,当前代理' &&
      h.row3.join(',') === '客户端' &&
      h.hasLiveConns === true &&
      h.splitCols.split(' ').length === 2,
    JSON.stringify({ row2: h.row2, row3: h.row3, split: h.splitCols }),
  )

  /* ------------------------------- system -------------------------------- */
  phase = 'system'
  await evaluate(`document.querySelector('.nav-link[href="/system"]').click()`)
  await waitFor(`location.pathname === '/system' && document.querySelector('.page-head h1')?.textContent.trim() === '系统设置'`, 'system page')
  await waitFor(`!!document.querySelector('.kernel-update') && !!document.querySelector('.wp-panel .wp-thumb') && !!document.querySelector('.fw-panel') && !!document.querySelector('.sys-basic-panel #listen-port') && !!document.querySelector('.sys-pwd-panel')`, 'system panels')
  const sys = await evaluate(`JSON.stringify({
    buttons: [...document.querySelectorAll('.btn')].map((b) => b.textContent.trim()),
    statusMeta: [...document.querySelectorAll('.sys-service-panel .sys-svc-tile strong')].map((s) => s.textContent.trim()),
    runState: document.querySelector('.sys-service-panel .sys-run-val')?.textContent.trim() ?? '',
    hasMemStrip: !!document.querySelector('.sys-service-panel .sys-mem-strip'),
    hasService: !!document.querySelector('.sys-service-panel'),
    hasKernel: !!document.querySelector('.kernel-update'),
    hasFw: !!document.querySelector('.fw-panel'),
    hasBasic: !!document.querySelector('.sys-basic-panel') && !!document.querySelector('#listen-port') && !!document.querySelector('.sys-basic-panel .switch'),
    hasPwd: !!document.querySelector('.sys-pwd-panel') && !!document.querySelector('#pwd-current') && !!document.querySelector('#pwd-confirm'),
    fwModes: [...document.querySelectorAll('.fw-panel .fw-seg .seg-item')].map((b) => b.textContent.trim()),
    wpThumbs: document.querySelectorAll('.wp-panel .wp-thumb').length,
    wpModes: [...document.querySelectorAll('.wp-panel .wp-seg .seg-item')].map((b) => b.textContent.trim()),
  })`)
  const s = JSON.parse(sys)
  check('系统设置页包含服务状态、透明代理与登录页背景', s.hasService && s.hasKernel && s.hasFw && s.wpThumbs >= 6 && s.wpModes.length === 4, JSON.stringify({ hasService: s.hasService, hasKernel: s.hasKernel, hasFw: s.hasFw, thumbs: s.wpThumbs, modes: s.wpModes }))
  check('系统设置页包含修改密码', s.hasPwd === true)
  check('系统设置页透明代理含四种方式', s.fwModes.join(',') === '关闭,TUN,TPROXY,重定向', JSON.stringify(s.fwModes))
  check('系统设置页服务操作按钮齐全', ['启动', '停止', '重启'].every((b) => s.buttons.includes(b)), JSON.stringify(s.buttons))
  check('系统设置页显示运行状态 / 内核版本 / 运行时长 / 代理端口 / 内核内存 / 主机内存', s.runState.includes('运行中') && s.statusMeta.length === 4 && s.statusMeta.every((x) => x && x !== '—') && s.hasMemStrip, JSON.stringify({ run: s.runState, meta: s.statusMeta, mem: s.hasMemStrip }))
  check('系统设置页包含基础设置', s.hasBasic === true)
  await setInput('listen-port', '7891')
  await toggleSwitch('监听 0.0.0.0', true)
  await clickText('.sys-basic-panel .btn', '保存并应用')
  const basicPol = await waitApi('basic settings applied', (p) => p.inbounds.some((i) => i.listen_port === 7891 && i.listen === '0.0.0.0'))
  check('系统设置页保存基础设置：端口与监听地址已更新', basicPol.inbounds.some((i) => i.listen_port === 7891 && i.listen === '0.0.0.0'))

  /* ------------------------------- nodes -------------------------------- */
  phase = 'nodes'
  await evaluate(`document.querySelector('.nav-link[href="/nodes"]').click()`)
  await waitFor(`location.pathname === '/nodes' && document.querySelector('.page-head h1')?.textContent.trim() === '节点'`, 'nodes page')

  // 1) paste a share link with a Chinese name + REALITY params
  await clickSeg('粘贴链接')
  const link =
    'vless://11111111-2222-3333-4444-555555555555@example.com:443?security=reality&sni=www.microsoft.com&pbk=PUBKEY123&sid=ab12&fp=chrome&flow=xtls-rprx-vision#%E9%A6%99%E6%B8%AF%2001%20%7C%20IPLC'
  await setInput('paste-links', link)
  await clickText('.btn', '导入')
  await waitFor(`document.body.innerText.includes('解析 1 条')`, 'import result text')
  let pol = await waitApi('imported node', (p) => p.nodes.some((n) => n.tag === '01-IPLC'))
  const imported = pol.nodes.find((n) => n.tag === '01-IPLC')
  check('粘贴中文名 REALITY 链接导入成功（tag 自动规范化）', !!imported, imported?.tag ?? '')
  check(
    '导入节点保留 REALITY / uTLS 参数',
    imported?.extra?.tls?.reality?.public_key === 'PUBKEY123' &&
      imported?.extra?.tls?.reality?.short_id === 'ab12' &&
      imported?.extra?.tls?.utls?.fingerprint === 'chrome',
    JSON.stringify(imported?.extra ?? {}),
  )
  check('新节点自动加入代理组', pol.groups[0].members.includes('01-IPLC'), JSON.stringify(pol.groups[0].members))

  // 2) manual add (VLESS + TLS)
  await clickSeg('手动添加')
  await setInput('manual-tag', 'Manual-1')
  await setInput('manual-server', 'manual.example.com')
  await setInput('manual-port', '8443')
  await setInput('manual-uuid', 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee')
  await setInput('manual-sni', 'manual.example.com')
  await clickText('.btn', '添加节点')
  pol = await waitApi('manual node', (p) => p.nodes.some((n) => n.tag === 'Manual-1'))
  const manual = pol.nodes.find((n) => n.tag === 'Manual-1')
  check('手动添加节点成功', manual?.type === 'vless' && manual?.server_port === 8443, JSON.stringify(manual ?? {}))
  check(
    '手动表单正确生成 TLS 参数',
    manual?.extra?.uuid === 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee' &&
      manual?.extra?.tls?.enabled === true &&
      manual?.extra?.tls?.server_name === 'manual.example.com',
    JSON.stringify(manual?.extra ?? {}),
  )

  // node groups: a new node joins both `proxy` (selector) and `Fallback` (urltest)
  const groupsOf = (p) => Object.fromEntries((p.groups ?? []).map((g) => [g.tag, g]))
  let gr = groupsOf(pol)
  check(
    '新节点自动加入「全球加速」proxy 与「自动选择」Fallback 节点组',
    gr.proxy?.members.includes('Manual-1') &&
      gr.Fallback?.members.includes('Manual-1') &&
      !gr.Fallback?.members.includes('direct'),
    JSON.stringify({ proxy: gr.proxy?.members, Fallback: gr.Fallback?.members }),
  )
  check(
    'Fallback 为自动测速组，默认关闭自动测速（间隔 0）并使用 204 测速地址',
    gr.Fallback?.strategy === 'urltest' &&
      gr.Fallback?.url === 'http://cp.cloudflare.com/generate_204' &&
      gr.Fallback?.interval === '0' &&
      gr.proxy?.strategy === 'selector' &&
      gr.proxy?.default === 'Fallback',
    JSON.stringify({ proxy: gr.proxy, fallback: gr.Fallback }),
  )
  await waitFor(`document.querySelectorAll('.node-group-card').length === 2`, 'node group cards')
  await waitFor(
    `!!document.querySelector('.node-group-card[data-group="proxy"] .group-member-x[aria-label*="Manual-1"]')`,
    'manual node chip in proxy group',
  )
  const groupUi = await evaluate(`JSON.stringify({
    cards: [...document.querySelectorAll('.node-group-card')].map((c) => c.dataset.group),
    proxyText: document.querySelector('.node-group-card[data-group="proxy"]')?.textContent ?? '',
    fallbackText: document.querySelector('.node-group-card[data-group="Fallback"]')?.textContent ?? '',
    draggable: [...document.querySelectorAll('.node-row')].every((r) => r.getAttribute('draggable') === 'true'),
    proxyCards: [...document.querySelectorAll('.node-group-card[data-group="proxy"] .group-member-card')].map((c) => c.textContent.replace(/\\s+/g, ' ').trim()),
    fallbackCards: [...document.querySelectorAll('.node-group-card[data-group="Fallback"] .group-member-card')].map((c) => c.textContent.replace(/\\s+/g, ' ').trim()),
  })`)
  const gu = JSON.parse(groupUi)
  check(
    '节点页展示节点组卡片（proxy / Fallback）且节点可拖动',
    gu.cards.join(',') === 'proxy,Fallback' &&
      gu.proxyText.includes('PROXY') &&
      gu.proxyText.includes('Manual-1') &&
      gu.fallbackText.includes('FALLBACK') &&
      gu.fallbackText.includes('cp.cloudflare.com/generate_204') &&
      !gu.proxyText.includes('SELECTOR') &&
      !gu.fallbackText.includes('URLTEST') &&
      gu.fallbackText.includes('Manual-1') &&
      gu.draggable,
    groupUi,
  )
  check(
    '节点组成员以小卡片显示（含协议/类型徽标与名称）',
    gu.proxyCards.some((t) => t.includes('Manual-1') && t.toUpperCase().includes('VLESS')) &&
      gu.fallbackCards.some((t) => t.includes('Manual-1')) &&
      gu.proxyCards.some((t) => t.includes('FALLBACK')),
    JSON.stringify({ proxyCards: gu.proxyCards, fallbackCards: gu.fallbackCards }),
  )

  // remove Manual-1 from `proxy` via chip ×, then drag it back in
  const removed = await evaluate(`(() => {
    const btn = document.querySelector('.node-group-card[data-group="proxy"] .group-member-x[aria-label*="Manual-1"]');
    if (!btn) return false;
    btn.click();
    return true;
  })()`)
  if (!removed) throw new Error('proxy group remove button for Manual-1 not found')
  pol = await waitApi(
    'node removed from proxy group',
    (p) => !(p.groups ?? []).find((g) => g.tag === 'proxy')?.members.includes('Manual-1'),
  )
  gr = groupsOf(pol)
  check(
    '节点组卡片 × 可把节点移出 proxy 组（仍保留在 Fallback）',
    !gr.proxy.members.includes('Manual-1') && gr.Fallback.members.includes('Manual-1'),
    JSON.stringify({ proxy: gr.proxy.members, Fallback: gr.Fallback.members }),
  )
  await waitFor(
    `!document.querySelector('.node-group-card[data-group="proxy"] .group-member-x[aria-label*="Manual-1"]') && !document.querySelector('.group-member-x:disabled')`,
    'group card refreshed',
  )
  await evaluate(`(() => {
    const row = [...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Manual-1'));
    const card = document.querySelector('.node-group-card[data-group="proxy"]');
    if (!row || !card) return false;
    const dt = new DataTransfer();
    row.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true, dataTransfer: dt }));
    card.dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, dataTransfer: dt }));
    card.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }));
    row.dispatchEvent(new DragEvent('dragend', { bubbles: true, cancelable: true, dataTransfer: dt }));
    return true;
  })()`)
  pol = await waitApi(
    'node dragged into proxy group',
    (p) => (p.groups ?? []).find((g) => g.tag === 'proxy')?.members.includes('Manual-1'),
  )
  check(
    '拖动节点到节点组卡片可重新加入 proxy 组',
    groupsOf(pol).proxy.members.includes('Manual-1'),
    JSON.stringify(groupsOf(pol).proxy.members),
  )
  await waitFor(`!document.querySelector('.group-member-x:disabled')`, 'drag apply finished')

  // 3) use node
  await waitFor(`[...document.querySelectorAll('.node-row')].some((r) => r.textContent.includes('Manual-1'))`, 'manual row')
  await clickRowButton('Manual-1', '使用')
  pol = await waitApi('current node switched', (p) => p.groups[0].default === 'Manual-1')
  check('点「使用」切换当前节点', pol.groups[0].default === 'Manual-1', pol.groups[0].default)

  // 4) delay test — clicking the latency text itself refreshes that node
  await evaluate(`(() => {
    const row = [...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Manual-1'));
    row?.querySelector('.delay-btn')?.click();
  })()`)
  await waitFor(
    `[...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Manual-1'))?.querySelector('.delay-label')?.textContent.includes('ms')`,
    'delay result',
  )
  const delayText = await evaluate(
    `[...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Manual-1'))?.querySelector('.delay-label')?.textContent.trim()`,
  )
  check('节点测速显示延迟', /\d+\s*ms/.test(delayText || ''), delayText || '')

  // 4b) edit the node in place (dialog prefilled from the stored outbound)
  await clickRowButton('Manual-1', '修改')
  await waitFor(`!!document.querySelector('.node-edit-modal')`, 'edit modal')
  const editPrefill = await evaluate(`JSON.stringify({
    tag: document.getElementById('edit-tag')?.value,
    server: document.getElementById('edit-server')?.value,
    port: document.getElementById('edit-port')?.value,
    sni: document.getElementById('edit-sni')?.value,
  })`)
  const pf = JSON.parse(editPrefill)
  check('修改节点弹窗预填现有参数', pf.tag === 'Manual-1' && pf.server === 'manual.example.com' && pf.port === '8443' && pf.sni === 'manual.example.com', editPrefill)
  await setInput('edit-port', '9443')
  await setInput('edit-sni', 'edited.example.com')
  await clickText('.node-edit-modal .btn', '保存并应用')
  pol = await waitApi('node edited', (p) => p.nodes.some((n) => n.tag === 'Manual-1' && n.server_port === 9443))
  const edited = pol.nodes.find((n) => n.tag === 'Manual-1')
  check(
    '修改节点保存并应用',
    edited?.server === 'manual.example.com' &&
      edited?.server_port === 9443 &&
      edited?.extra?.tls?.server_name === 'edited.example.com' &&
      edited?.extra?.uuid === 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee',
    JSON.stringify(edited ?? {}),
  )
  await waitFor(
    `[...document.querySelectorAll('.node-row')].some((r) => r.textContent.includes('Manual-1') && r.textContent.includes('manual.example.com:9443'))`,
    'edited row',
  )
  await waitFor(`!document.querySelector('.node-edit-modal')`, 'edit modal closed')

  /* ------------------------------- rules -------------------------------- */
  phase = 'rules'
  await goto(`${BASE}/rules`)
  await waitFor(`document.querySelector('.page-head h1')?.textContent.trim() === '规则与设置'`, 'rules page')
  const modes = await evaluate(`JSON.stringify({
    count: document.querySelectorAll('.mode-card').length,
    labels: [...document.querySelectorAll('.mode-name')].map((e) => e.textContent.trim()),
    checked: document.querySelector('.mode-card input:checked')?.value,
  })`)
  const m = JSON.parse(modes)
  check(
    '三种分流模式可选（规则模式 / 全局代理 / 直连模式）',
    m.count === 3 && m.labels.join(',') === '规则模式,全局代理,直连模式' && m.checked === 'rule',
    JSON.stringify(m),
  )

  // 规则模式 + 广告拦截 + 自定义规则（直连 / 指定节点）+ 内置规则改出口
  await clickMode('规则模式')
  await toggleSwitch('广告拦截', true)
  await setInput('rule-value', 'example.org')
  await pickSelect('rule-action', '直连（DIRECT）')
  await clickText('.btn', '添加')
  await waitFor(`[...document.querySelectorAll('.custom-row')].some((r) => r.textContent.includes('example.org'))`, 'custom rule row')
  await setInput('rule-value', 'example.net')
  await pickSelect('rule-action', '节点 · Manual-1')
  await clickText('.btn', '添加')
  await waitFor(`[...document.querySelectorAll('.custom-row')].some((r) => r.textContent.includes('example.net'))`, 'custom node rule row')
  await pickSelect('builtin-cn-domain-target', '自动选择最快节点（Fallback）')
  await clickText('.btn', '保存并应用')
  pol = await waitApi(
    'rule mode applied',
    (p) =>
      p.settings.default_outbound === 'direct' &&
      p.rules.some((r) => r.name === '内置·大陆域名直连' && r.enabled && r.outbound === 'Fallback'),
  )
  const rules1 = Object.fromEntries(pol.rules.map((r) => [r.name, r]))
  check(
    '规则模式写入大陆域名 / IP 规则且默认直连',
    rules1['内置·大陆域名直连']?.outbound === 'Fallback' && rules1['内置·大陆IP直连']?.outbound === 'direct',
    JSON.stringify({ cnDomain: rules1['内置·大陆域名直连'], cnIp: rules1['内置·大陆IP直连'] }),
  )
  check('广告拦截开关生效（REJECT）', rules1['内置·广告拦截']?.enabled === true && rules1['内置·广告拦截']?.outbound === 'block')
  check(
    '局域网直连默认开启（DIRECT）',
    rules1['内置·局域网直连']?.enabled === true && rules1['内置·局域网直连']?.outbound === 'direct',
  )
  check(
    '自定义规则可按 Surge 风格指定直连或具体节点',
    pol.rules[0]?.outbound === 'direct' &&
      JSON.stringify(pol.rules[0]?.conditions) === JSON.stringify({ domain_suffix: ['example.org'] }) &&
      pol.rules[1]?.outbound === 'Manual-1' &&
      JSON.stringify(pol.rules[1]?.conditions) === JSON.stringify({ domain_suffix: ['example.net'] }),
    JSON.stringify(pol.rules.slice(0, 2)),
  )
  check('默认出口为直连（DIRECT）', pol.settings.default_outbound === 'direct', pol.settings.default_outbound)
  const compiled = (await api('/api/v1/policy/compiled')).data
  const cfg0 = compiled?.config ?? compiled
  const route = cfg0?.route ?? {}
  const ruleSets = (route.rule_set ?? []).map((r) => r.tag)
  const outbounds0 = Object.fromEntries((cfg0?.outbounds ?? []).map((o) => [o.tag, o]))
  check(
    '编译结果包含所需规则集与拦截动作',
    ['geosite-cn', 'geoip-cn', 'geosite-category-ads-all'].every((t) => ruleSets.includes(t)) &&
      (route.rules ?? []).some((r) => r.action === 'reject'),
    JSON.stringify(ruleSets),
  )
  check(
    '编译结果中规则可指向具体节点与节点组',
    (route.rules ?? []).some((r) => r.outbound === 'Manual-1') &&
      (route.rules ?? []).some((r) => r.outbound === 'Fallback'),
    JSON.stringify((route.rules ?? []).map((r) => r.outbound)),
  )
  check(
    '编译结果包含 selector 与 urltest 节点组（含测试地址）',
    outbounds0.proxy?.type === 'selector' &&
      outbounds0.proxy?.default === 'Manual-1' &&
      outbounds0.Fallback?.type === 'urltest' &&
      outbounds0.Fallback?.url === 'http://cp.cloudflare.com/generate_204' &&
      (outbounds0.Fallback?.outbounds ?? []).includes('Manual-1') &&
      !(outbounds0.Fallback?.outbounds ?? []).includes('direct'),
    JSON.stringify({ proxy: outbounds0.proxy, fallback: outbounds0.Fallback }),
  )
  check('编译结果 final 为 direct', route.final === 'direct', String(route.final))

  // 全局代理
  await clickMode('全局代理')
  await clickText('.btn', '保存并应用')
  pol = await waitApi(
    'global applied',
    (p) => p.rules.some((r) => r.name === '内置·全局代理') && p.settings.default_outbound === 'proxy',
  )
  check('全局代理模式写入兜底代理规则', pol.rules.some((r) => r.name === '内置·全局代理' && r.outbound === 'proxy'))
  check(
    '全局代理模式移除大陆域名 / IP 规则',
    !pol.rules.some((r) => r.name === '内置·大陆域名直连' || r.name === '内置·大陆IP直连'),
  )

  // 全局代理可把出口改为指定节点
  await pickSelect('rule-final-target', '节点 · Manual-1')
  await clickText('.btn', '保存并应用')
  pol = await waitApi(
    'global node target applied',
    (p) =>
      p.settings.default_outbound === 'Manual-1' &&
      p.rules.some((r) => r.name === '内置·全局代理' && r.outbound === 'Manual-1'),
  )
  check('全局代理可把出口改为指定节点', pol.settings.default_outbound === 'Manual-1', pol.settings.default_outbound)

  // 直连模式
  await clickMode('直连模式')
  await clickText('.btn', '保存并应用')
  pol = await waitApi(
    'direct applied',
    (p) => p.rules.some((r) => r.name === '内置·直连') && p.settings.default_outbound === 'direct',
  )
  check('直连模式写入兜底直连规则', pol.rules.some((r) => r.name === '内置·直连' && r.outbound === 'direct'))
  check('直连模式移除全局代理规则', !pol.rules.some((r) => r.name === '内置·全局代理'))

  /* --------------------------- password validation ----------------------- */
  phase = 'password'
  await goto(`${BASE}/system`)
  await waitFor(`!!document.querySelector('.sys-pwd-panel #pwd-current')`, 'system password panel')
  await setInput('pwd-current', PASS)
  await setInput('pwd-new', 'newpassword1')
  await setInput('pwd-confirm', 'newpassword2')
  await clickText('.sys-pwd-panel .btn', '修改密码')
  await waitFor(`document.querySelector('#pwd-error')?.textContent.includes('两次输入的新密码不一致')`, 'password mismatch error')
  const pwdErr = await evaluate(`document.querySelector('#pwd-error')?.textContent ?? ''`)
  check('修改密码前端校验两次输入一致', pwdErr.includes('不一致'), pwdErr)
  await setInput('pwd-current', '')
  await setInput('pwd-new', '')
  await setInput('pwd-confirm', '')

  /* ---------------------------- delete node ------------------------------ */
  phase = 'delete'
  await goto(`${BASE}/nodes`)
  await waitFor(`[...document.querySelectorAll('.node-row')].some((r) => r.textContent.includes('Manual-1'))`, 'nodes list')
  await clickRowButton('Manual-1', '删除')
  pol = await waitApi('node deleted', (p) => !p.nodes.some((n) => n.tag === 'Manual-1'))
  check('删除节点后从代理组移除', !pol.groups[0].members.includes('Manual-1'), JSON.stringify(pol.groups[0].members))
  check(
    '删除节点后从 Fallback 自动选择组移除',
    !(pol.groups.find((g) => g.tag === 'Fallback')?.members ?? []).includes('Manual-1'),
    JSON.stringify(pol.groups.find((g) => g.tag === 'Fallback')?.members),
  )
  check('删除当前节点后自动回退到 Fallback 自动选择组', pol.groups[0].default === 'Fallback', pol.groups[0].default)
  check(
    '指向已删除节点的规则改走 proxy 组',
    pol.rules.find((r) => r.name === '自定义·example.net')?.outbound === 'proxy',
    JSON.stringify(pol.rules.find((r) => r.name === '自定义·example.net') ?? {}),
  )

  /* ----------------------------- redirects ------------------------------- */
  phase = 'redirects'
  await goto(`${BASE}/settings`)
  await waitFor(`location.pathname === '/system'`, '/settings -> /system')
  await goto(`${BASE}/policy`)
  await waitFor(`location.pathname === '/rules'`, '/policy -> /rules')
  await goto(`${BASE}/proxies`)
  await waitFor(`location.pathname === '/nodes'`, '/proxies -> /nodes')
  await goto(`${BASE}/connections`)
  await waitFor(`location.pathname === '/'`, '/connections -> /')
  check('旧链接自动跳转到新页面', true)
} catch (e) {
  failures.push(`[${phase}] ${e.message}`)
  console.log(`  \x1b[31mFAIL\x1b[0m [${phase}] ${e.message}`)
}

// Cleanup: reset the mock policy so manual runs start fresh.
try {
  await api('/api/v1/policy/reset', { method: 'POST', body: '{}' })
} catch {
  /* ignore */
}

console.log('')
const realProblems = problems.filter((p) => !(p.kind === 'net.fail' && /ERR_ABORTED/.test(p.text)))
if (realProblems.length) {
  console.log('Console / network problems:')
  for (const p of realProblems.slice(0, 12)) console.log(`  [${p.phase}] ${p.kind}: ${p.text}`)
} else {
  console.log('No console errors, uncaught exceptions or failed requests.')
}
if (failures.length) {
  console.log(`\n${failures.length} failure(s):`)
  for (const f of failures) console.log(`  - ${f}`)
}
console.log(`\n${passed} passed, ${failures.length} failed, ${realProblems.length} problem(s)`)

ws.close()
try {
  chrome.kill()
} catch {
  /* ignore */
}
await sleep(400)
await rm(profile, { recursive: true, force: true }).catch(() => {})
process.exit(failures.length || realProblems.length ? 1 : 0)

function h1Text(h) {
  return h.h1 ?? ''
}
