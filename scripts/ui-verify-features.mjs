// End-to-end feature verification against the local mock server:
//   SB_MODE=mock SB_MOCK_INSTALLED=true ./target/debug/singbox-manager-rs.exe
//   node scripts/ui-verify-features.mjs
// Covers node import (manual / paste / subscription + online refresh), node card
// display, all four routing modes, custom-rule validation, transparent proxy
// (tproxy / tun / redirect / off), online rule-set state, the manual "更新规则集"
// button (needs network), kernel upgrade API and the "检查更新 / 升级" UI on the
// overview page (mock mode switches the simulated version).
// Compiled configs are dumped to .ui-verify/compiled-*.json so they can be
// checked with a real kernel: sing-box check -c .ui-verify/compiled-<mode>.json
// (run from the repo root so the relative rule-set paths resolve).
import { spawn } from 'node:child_process'
import { createServer } from 'node:http'
import { setTimeout as sleep } from 'node:timers/promises'
import { mkdir, writeFile, rm } from 'node:fs/promises'
import path from 'node:path'

const BASE = 'http://127.0.0.1:8080'
const OUT = '.ui-verify'
const PORT = 9346
const SUB_PORT = 18999
const profile = path.resolve(`./.ui-verify-profile-${process.pid}`)
await rm(OUT, { recursive: true, force: true }).catch(() => {})
await mkdir(OUT, { recursive: true })

const b64 = (s) => Buffer.from(s, 'utf8').toString('base64')
const linkA = 'trojan://pass1@sub1.example.com:443?security=tls&sni=sub1.example.com#Sub-A'
const linkB = 'ss://YWVzLTI1Ni1nY206cGFzc3dvcmQ=@sub2.example.com:8388#Sub-B'
const linkC = 'trojan://pass3@sub3.example.com:443?security=tls&sni=sub3.example.com#Sub-C'
let subLinks = [linkA, linkB]
let subHits = 0
const subServer = createServer((req, res) => {
  if (req.url?.startsWith('/sub')) {
    subHits++
    res.writeHead(200, { 'Content-Type': 'text/plain; charset=utf-8' })
    res.end(b64(subLinks.join('\n')))
    return
  }
  res.writeHead(404); res.end('not found')
})
await new Promise((r) => subServer.listen(SUB_PORT, '127.0.0.1', r))

const chrome = spawn('C:/Program Files/Google/Chrome/Application/chrome.exe', [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--hide-scrollbars', '--window-size=1440,1000', 'about:blank',
], { stdio: 'ignore' })

const results = []
function check(name, ok, detail = '') {
  results.push({ name, ok: !!ok, detail })
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? ' — ' + detail : ''}`)
}

try {
  let up = false
  for (let i = 0; i < 80; i++) {
    try { const r = await fetch(`http://127.0.0.1:${PORT}/json/version`); if (r.ok) { up = true; break } } catch {}
    await sleep(150)
  }
  if (!up) throw new Error('no devtools')
  const target = await (await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })).json()
  const ws = new WebSocket(target.webSocketDebuggerUrl)
  await new Promise((res, rej) => { ws.addEventListener('open', res, { once: true }); ws.addEventListener('error', rej, { once: true }) })
  let seq = 0; const pending = new Map(); const problems = []
  ws.addEventListener('message', (ev) => {
    const m = JSON.parse(ev.data)
    if (m.id !== undefined) { const p = pending.get(m.id); if (p) { pending.delete(m.id); m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result) } return }
    if (m.method === 'Runtime.exceptionThrown') problems.push('exception: ' + (m.params.exceptionDetails.exception?.description ?? m.params.exceptionDetails.text))
    if (m.method === 'Runtime.consoleAPICalled' && m.params.type === 'error') problems.push('console.error: ' + m.params.args.map((a) => a.value ?? a.description ?? '').join(' '))
  })
  const send = (method, params = {}) => { const id = ++seq; ws.send(JSON.stringify({ id, method, params })); return new Promise((res, rej) => { pending.set(id, { res, rej }); setTimeout(() => pending.has(id) && (pending.delete(id), rej(new Error(method + ' timeout'))), 20000) }) }
  const evaluate = async (expression) => { const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text); return r.result.value }
  const shot = async (name) => {
    const m = await send('Page.getLayoutMetrics'); const size = m.cssContentSize ?? m.contentSize
    const r = await send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: true, clip: { x: 0, y: 0, width: Math.ceil(size.width), height: Math.min(Math.ceil(size.height), 4200), scale: 1 } })
    await writeFile(path.join(OUT, `${name}.png`), Buffer.from(r.data, 'base64'))
  }
  const waitFor = async (expr, label, timeout = 15000) => {
    const t0 = Date.now()
    while (Date.now() - t0 < timeout) {
      if (await evaluate(`!!(${expr})`)) return true
      await sleep(200)
    }
    throw new Error('timeout: ' + label)
  }
  const api = (p, opts) => evaluate(`fetch(${JSON.stringify(p)}, Object.assign({ credentials: 'include' }, ${JSON.stringify(opts ?? {})})).then(async (r) => { const t = await r.text(); try { return { status: r.status, body: JSON.parse(t) } } catch { return { status: r.status, body: t } } })`)
  const setInput = async (id, value) => {
    const ok = await evaluate(`(() => {
      const el = document.getElementById(${JSON.stringify(id)}); if (!el) return false;
      const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, ${JSON.stringify(value)});
      el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true })); return true;
    })()`)
    if (!ok) throw new Error('input not found: ' + id)
    await sleep(80)
  }
  const clickBtn = async (scopeSel, text, exact = true) => {
    const ok = await evaluate(`(() => {
      const scope = ${JSON.stringify(scopeSel)} ? document.querySelector(${JSON.stringify(scopeSel)}) : document;
      const b = [...(scope?.querySelectorAll('button, a.btn') ?? [])].find((x) => ${exact} ? x.textContent.trim() === ${JSON.stringify(text)} : x.textContent.includes(${JSON.stringify(text)}));
      if (!b || b.disabled) return false; b.click(); return true;
    })()`)
    if (!ok) throw new Error(`button not clickable: ${text} in ${scopeSel}`)
    await sleep(250)
  }
  const clickSeg = async (scopeSel, text) => {
    const ok = await evaluate(`(() => {
      const b = [...document.querySelectorAll(${JSON.stringify(scopeSel)} + ' .seg-item')].find((x) => x.textContent.trim() === ${JSON.stringify(text)});
      if (!b) return false; b.click(); return true;
    })()`)
    if (!ok) throw new Error('seg not found: ' + text)
    await sleep(250)
  }
  // PrimeVue Select needs real mouse events on its overlay option.
  const pickSelect = async (id, label) => {
    const ok = await evaluate(`(() => {
      const el = document.getElementById(${JSON.stringify(id)});
      if (!el) return false;
      const root = el.closest('.p-select') || el;
      root.click();
      return true;
    })()`)
    if (!ok) throw new Error('select not found: ' + id)
    await sleep(300)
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
    await sleep(300)
  }

  await send('Page.enable'); await send('Runtime.enable')
  await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 1000, deviceScaleFactor: 1, mobile: false })
  await send('Page.navigate', { url: `${BASE}/login` }); await sleep(1200)
  await evaluate(`fetch('/api/v1/auth/login',{method:'POST',headers:{'Content-Type':'application/json'},credentials:'include',body:JSON.stringify({username:'admin',password:'password'})}).then(r=>r.status)`)
  const reset = await api('/api/v1/policy/reset', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' })
  check('策略重置接口可用', reset.status === 200, 'status=' + reset.status)
  const fwStop0 = await api('/api/v1/firewall/stop', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' })
  check('清理旧透明代理状态', fwStop0.status === 200, 'status=' + fwStop0.status)
  // Remove subscriptions left over from earlier runs so the node count shown
  // on the single subscription row is deterministic.
  const oldSubs = (await api('/api/v1/subscriptions')).body?.items ?? []
  for (const s of oldSubs) await api('/api/v1/subscriptions/' + s.id, { method: 'DELETE' })
  check('清理历史订阅', true, `removed=${oldSubs.length}`)

  /* ============================ 1. 节点导入与显示 ============================ */
  await send('Page.navigate', { url: `${BASE}/nodes` }); await sleep(1800)
  await waitFor(`document.querySelector('.add-panel-head')`, 'nodes loaded')

  // 手动添加 VLESS + TLS
  await clickSeg('.add-panel-head', '手动添加')
  await setInput('manual-tag', 'Manual-Test')
  await setInput('manual-server', 'manual.example.com')
  await setInput('manual-port', '8443')
  await setInput('manual-uuid', 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee')
  await setInput('manual-sni', 'manual.example.com')
  await clickBtn(null, '添加节点')
  await waitFor(`[...document.querySelectorAll('.node-row')].some((r) => r.textContent.includes('Manual-Test'))`, 'manual card', 12000)
  await sleep(1200)
  const manualCard = await evaluate(`(() => {
    const row = [...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Manual-Test'));
    return row ? { text: row.textContent.replace(/\\s+/g, ' ').trim(), badge: row.querySelector('.badge')?.textContent.trim(), endpoint: row.querySelector('.node-endpoint')?.textContent.trim() } : null;
  })()`)
  // Badge text is lowercase in the DOM; CSS `text-transform: uppercase` renders it as VLESS.
  check('手动添加节点并显示为卡片', (manualCard?.badge || '').toUpperCase() === 'VLESS' && manualCard?.endpoint?.includes('manual.example.com:8443') && manualCard?.endpoint?.includes('手动'), JSON.stringify(manualCard))
  let pol = (await api('/api/v1/policy')).body
  const manualNode = pol.nodes.find((n) => n.tag === 'Manual-Test')
  check('手动节点写入策略且 TLS 参数正确', manualNode?.type === 'vless' && manualNode?.extra?.uuid === 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee' && manualNode?.extra?.tls?.enabled === true && manualNode?.extra?.tls?.server_name === 'manual.example.com', JSON.stringify({ type: manualNode?.type, tls: manualNode?.extra?.tls }))
  const fbGroup = pol.groups.find((g) => g.tag === 'Fallback')
  check('新节点自动加入 proxy 与 Fallback 节点组', pol.groups.find((g) => g.tag === 'proxy')?.members.includes('Manual-Test') && fbGroup?.members.includes('Manual-Test') && fbGroup?.strategy === 'urltest' && fbGroup?.url === 'http://cp.cloudflare.com/generate_204' && fbGroup?.interval === '0', JSON.stringify(pol.groups))

  // 订阅链接：在线添加 + 在线更新
  await clickSeg('.add-panel-head', '订阅链接')
  await setInput('sub-url', `http://127.0.0.1:${SUB_PORT}/sub`)
  await setInput('sub-name', '本地订阅')
  await clickBtn(null, '添加并拉取')
  await waitFor(`[...document.querySelectorAll('.node-row')].some((r) => r.textContent.includes('Sub-A')) && [...document.querySelectorAll('.node-row')].some((r) => r.textContent.includes('Sub-B'))`, 'sub nodes', 20000)
  await sleep(1500)
  const subRows = await evaluate(`[...document.querySelectorAll('.sub-row')].map((r) => r.textContent.replace(/\\s+/g, ' ').trim())`)
  check('订阅链接在线添加并解析节点', subRows.some((t) => t.includes('本地订阅') && t.includes('2 个节点')), subRows.join(' || '))
  const subCards = await evaluate(`[...document.querySelectorAll('.node-row')].filter((r) => r.textContent.includes('本地订阅')).length`)
  check('订阅节点以卡片显示并标注来源', subCards === 2, 'cards=' + subCards)

  // 在线更新订阅：服务端新增 Sub-C 后点「更新」
  subLinks = [linkA, linkB, linkC]
  const hitsBefore = subHits
  await evaluate(`(() => {
    const row = [...document.querySelectorAll('.sub-row')].find((r) => r.textContent.includes('本地订阅'));
    const b = row ? [...row.querySelectorAll('button')].find((x) => x.textContent.trim() === '更新') : null;
    if (b) b.click();
  })()`)
  await waitFor(`[...document.querySelectorAll('.node-row')].some((r) => r.textContent.includes('Sub-C'))`, 'sub refreshed', 20000)
  await sleep(1200)
  check('订阅在线更新拉取到新增节点', subHits > hitsBefore && (await evaluate(`[...document.querySelectorAll('.node-row')].some((r) => r.textContent.includes('Sub-C'))`)), `hits=${hitsBefore}->${subHits}`)
  const subRows2 = await evaluate(`[...document.querySelectorAll('.sub-row')].map((r) => r.textContent.replace(/\\s+/g, ' ').trim())`)
  check('订阅在线更新后节点计数同步为 3', subRows2.some((t) => t.includes('本地订阅') && t.includes('3 个节点')), subRows2.join(' || '))

  // 卡片布局与交互
  const layout = await evaluate(`(() => {
    const list = document.querySelector('.node-list');
    const rows = [...document.querySelectorAll('.node-row')];
    const hs = rows.map((r) => Math.round(r.getBoundingClientRect().height));
    const cs = getComputedStyle(list);
    return { display: cs.display, cols: cs.gridTemplateColumns.split(' ').length, count: rows.length, heights: hs, min: Math.min(...hs), max: Math.max(...hs) };
  })()`)
  check('节点列表为卡片网格布局', layout.display === 'grid' && layout.count >= 4, JSON.stringify(layout))
  check('节点卡片高度一致', layout.min === layout.max, `min=${layout.min} max=${layout.max}`)

  await evaluate(`(() => {
    const row = [...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Sub-C'));
    const b = row ? [...row.querySelectorAll('button')].find((x) => x.textContent.trim() === '使用') : null;
    if (b) b.click();
  })()`)
  await waitFor(`[...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Sub-C'))?.classList.contains('current')`, 'current card', 15000)
  const curCard = await evaluate(`(() => {
    const row = [...document.querySelectorAll('.node-row')].find((r) => r.classList.contains('current'));
    return { tag: row?.querySelector('.node-tag')?.textContent.trim(), flag: row?.querySelector('.node-current-flag')?.textContent.trim() };
  })()`)
  pol = (await api('/api/v1/policy')).body
  check('切换当前节点：卡片高亮 + 当前标记 + 组默认值', curCard.tag === 'Sub-C' && curCard.flag === '当前' && pol.groups[0].default === 'Sub-C', JSON.stringify(curCard))

  await evaluate(`(() => {
    const row = [...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Manual-Test'));
    const b = row?.querySelector('.delay-btn');
    if (b) b.click();
  })()`)
  await waitFor(`[...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Manual-Test'))?.querySelector('.delay-label')?.textContent.includes('ms')`, 'delay', 15000)
  const delayTxt = await evaluate(`[...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Manual-Test'))?.querySelector('.delay-label')?.textContent.trim()`)
  check('节点测速显示延迟', /\d+\s*ms/.test(delayTxt || ''), delayTxt || '')

  // 修改节点：弹窗预填 → 改名/改地址/改端口/改 SNI → 保存并应用
  await evaluate(`(() => {
    const row = [...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Manual-Test'));
    const b = row ? [...row.querySelectorAll('button')].find((x) => x.textContent.trim() === '修改') : null;
    if (b) b.click();
  })()`)
  await waitFor(`!!document.querySelector('.node-edit-modal')`, 'edit modal')
  const editPrefill = await evaluate(`JSON.stringify({
    tag: document.getElementById('edit-tag')?.value,
    server: document.getElementById('edit-server')?.value,
    port: document.getElementById('edit-port')?.value,
    uuid: document.getElementById('edit-uuid')?.value,
    sni: document.getElementById('edit-sni')?.value,
    title: document.querySelector('.node-edit-modal .panel-title')?.textContent.trim(),
  })`)
  const ep = JSON.parse(editPrefill)
  check('修改节点弹窗预填现有参数', ep.title === '修改节点' && ep.tag === 'Manual-Test' && ep.server === 'manual.example.com' && ep.port === '8443' && ep.uuid === 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee' && ep.sni === 'manual.example.com', editPrefill)
  await setInput('edit-tag', 'Manual-Edit')
  await setInput('edit-server', 'edited.example.com')
  await setInput('edit-port', '9443')
  await setInput('edit-sni', 'edited.example.com')
  await clickBtn('.node-edit-modal', '保存并应用')
  await waitFor(`!document.querySelector('.node-edit-modal')`, 'edit modal closed', 15000)
  await waitFor(`[...document.querySelectorAll('.node-row')].some((r) => r.textContent.includes('Manual-Edit') && r.textContent.includes('edited.example.com:9443'))`, 'edited card', 15000)
  await sleep(800)
  pol = (await api('/api/v1/policy')).body
  const editedNode = pol.nodes.find((n) => n.tag === 'Manual-Edit')
  check('修改节点保存并应用：名称/地址/端口/SNI 更新且保留 UUID', !!editedNode && editedNode.server === 'edited.example.com' && editedNode.server_port === 9443 && editedNode.extra?.tls?.enabled === true && editedNode.extra?.tls?.server_name === 'edited.example.com' && editedNode.extra?.uuid === 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee', JSON.stringify(editedNode ? { tag: editedNode.tag, server: editedNode.server, port: editedNode.server_port, tls: editedNode.extra?.tls, uuid: editedNode.extra?.uuid } : null))
  check('修改节点后代理组引用同步（旧名移除、当前节点不变）', !pol.nodes.some((n) => n.tag === 'Manual-Test') && !pol.groups[0].members.includes('Manual-Test') && pol.groups[0].members.includes('Manual-Edit') && pol.groups[0].default === 'Sub-C', JSON.stringify({ members: pol.groups[0].members, def: pol.groups[0].default }))

  // 订阅节点修改提示 + 取消不落库
  await evaluate(`(() => {
    const row = [...document.querySelectorAll('.node-row')].find((r) => r.textContent.includes('Sub-A'));
    const b = row ? [...row.querySelectorAll('button')].find((x) => x.textContent.trim() === '修改') : null;
    if (b) b.click();
  })()`)
  await waitFor(`!!document.querySelector('.node-edit-modal')`, 'edit modal for sub node')
  const subEditHint = await evaluate(`document.querySelector('.node-edit-modal .node-edit-hint')?.textContent.trim() || ''`)
  await clickBtn('.node-edit-modal', '取消')
  await waitFor(`!document.querySelector('.node-edit-modal')`, 'edit modal cancelled')
  check('修改订阅节点提示会被订阅覆盖，取消后不修改', subEditHint.includes('本地订阅') && subEditHint.includes('覆盖'), subEditHint)
  await shot('01-nodes')

  /* ================================ 2. 规则 ================================ */
  await send('Page.navigate', { url: `${BASE}/rules` }); await sleep(1800)
  await waitFor(`document.querySelectorAll('.mode-card').length === 3`, 'rules loaded')
  await evaluate(`(() => { const c = [...document.querySelectorAll('.mode-card')].find((x) => x.textContent.includes('规则模式')); c?.querySelector('input[type=radio]')?.click(); })()`)
  await sleep(200)
  await evaluate(`(() => { const sw = [...document.querySelectorAll('.switch')].find((s) => s.textContent.includes('广告拦截')); const i = sw?.querySelector('input'); if (i && !i.checked) i.click(); })()`)
  await sleep(200)
  // 无效自定义规则校验
  await setInput('rule-value', 'bad domain')
  await clickBtn(null, '添加')
  await sleep(300)
  const ruleErr = await evaluate(`document.querySelector('#rule-error')?.textContent.trim()`)
  check('自定义规则非法输入有内联校验', ruleErr === '域名中不能包含空格', ruleErr || '')
  await setInput('rule-value', 'example.org')
  await clickBtn(null, '添加')
  await waitFor(`[...document.querySelectorAll('.custom-row')].some((r) => r.textContent.includes('example.org'))`, 'custom row')
  await clickBtn(null, '保存并应用')
  await waitFor(`document.querySelector('.toast.success')?.textContent.includes('已保存并应用')`, 'rules saved', 25000)
  await sleep(1000)
  pol = (await api('/api/v1/policy')).body
  const compRes = (await api('/api/v1/policy/compiled')).body
  const cfg = compRes.config ?? compRes
  const rules = cfg.route?.rules ?? []
  const first = rules[0] ?? {}
  // sing-box requires the sniff rule first, then the DNS hijack rule; user
  // rules come right after them.
  const firstRoute = rules.find((r) => r.action !== 'sniff' && r.action !== 'hijack-dns') ?? {}
  const customRule = first.action === 'sniff' && rules.some((r) => r.action === 'hijack-dns' && r.protocol === 'dns') && firstRoute.outbound === 'proxy' && JSON.stringify(firstRoute).includes('example.org')
  check('自定义规则编译为首条路由规则（紧随 sniff 与 DNS 劫持）', customRule, JSON.stringify(firstRoute).slice(0, 160))
  const adsRule = rules.find((r) => JSON.stringify(r).includes('geosite-category-ads-all'))
  check('广告拦截规则动作 reject', adsRule?.action === 'reject' && adsRule?.rule_set?.includes('geosite-category-ads-all'), JSON.stringify(adsRule))
  const cnRules = rules.filter((r) => r.outbound === 'direct' && JSON.stringify(r).includes('geosite-cn'))
  check('规则模式写入 geosite-cn/geoip-cn 直连', cnRules.length >= 1 && rules.some((r) => r.outbound === 'direct' && JSON.stringify(r).includes('geoip-cn')), JSON.stringify(cnRules[0] ?? {}).slice(0, 160))
  check('默认出口为直连（direct）', cfg.route?.final === 'direct', String(cfg.route?.final))
  const ruleSetTags = (cfg.route?.rule_set ?? []).map((r) => r.tag)
  check('编译结果包含所需规则集定义', ['geosite-cn', 'geoip-cn', 'geosite-category-ads-all'].every((t) => ruleSetTags.includes(t)), ruleSetTags.join(','))
  check('编译结果包含导入的节点出口', ['Manual-Edit', 'Sub-A', 'Sub-B', 'Sub-C'].every((t) => (cfg.outbounds ?? []).some((o) => o.tag === t)), (cfg.outbounds ?? []).map((o) => o.tag).join(','))
  const rsBadges = await evaluate(`[...document.querySelectorAll('.builtin-ruleset-row .badge')].map((b) => b.textContent.trim())`)
  check('规则集状态显示为已下载', rsBadges.length > 0 && rsBadges.every((t) => t === '已下载'), rsBadges.join(','))
  await writeFile(path.join(OUT, 'compiled-bypass-cn.json'), JSON.stringify(cfg, null, 2))

  // 手动「更新规则集」：强制重新在线下载全部内置规则集，并重启内核应用（需要网络）
  const geoBefore = (await api('/api/v1/geo')).body
  const modBefore = Object.fromEntries((geoBefore.assets ?? []).map((a) => [a.rule_set_tag, a.modified]))
  await clickBtn('.ruleset-head', '更新规则集')
  await waitFor(`document.querySelector('.ruleset-list .field-hint[role=status]')?.textContent.includes('规则集已更新并应用') || !!document.querySelector('.ruleset-list .field-error')`, 'rulesets refreshed', 150000)
  await sleep(500)
  const rulesetNote = await evaluate(`document.querySelector('.ruleset-list .field-hint[role=status]')?.textContent.trim() ?? ''`)
  const rulesetErr = await evaluate(`document.querySelector('.ruleset-list .field-error')?.textContent.trim() ?? ''`)
  const geoAfter = (await api('/api/v1/geo')).body
  const srsAssets = (geoAfter.assets ?? []).filter((a) => a.valid && a.format === 'srs')
  const refreshed = srsAssets.filter((a) => modBefore[a.rule_set_tag] !== a.modified).length
  check('手动更新规则集：重新下载并应用', rulesetNote.includes('规则集已更新并应用') && !rulesetErr && srsAssets.length === 3, `${rulesetNote}${rulesetErr ? ' | ' + rulesetErr : ''} files=${srsAssets.length} changed=${refreshed}`)
  const rsBadges2 = await evaluate(`[...document.querySelectorAll('.builtin-ruleset-row .badge')].map((b) => b.textContent.trim())`)
  check('手动更新后规则集仍显示已下载', rsBadges2.length === 3 && rsBadges2.every((t) => t === '已下载'), rsBadges2.join(','))
  const rsMeta = await evaluate(`[...document.querySelectorAll('.builtin-ruleset-row .crs-meta')].map((b) => b.textContent.replace(/\\s+/g, ' ').trim())`)
  check('规则集条目显示大小与更新时间', rsMeta.length === 3 && rsMeta.every((t) => /大小/.test(t) && /更新/.test(t) && /KB|MB|B/.test(t)), rsMeta.join(' | '))

  // 全局代理模式编译校验：兜底路由走 proxy，且不再包含大陆域名 / IP 规则
  await evaluate(`(() => { const c = [...document.querySelectorAll('.mode-card')].find((x) => x.textContent.includes('全局代理')); c?.querySelector('input[type=radio]')?.click(); })()`)
  await sleep(200)
  await clickBtn(null, '保存并应用')
  await sleep(2500)
  const cfgGlobal = (await api('/api/v1/policy/compiled')).body
  const globalCfg = cfgGlobal.config ?? cfgGlobal
  const globalRules = globalCfg.route?.rules ?? []
  check('全局代理模式编译为无条件 → proxy', globalRules.some((r) => r.action === 'route' && r.outbound === 'proxy' && !r.rule_set && !r.domain_suffix && !r.ip_is_private && !r.invert) && globalCfg.route?.final === 'proxy', JSON.stringify(globalRules.slice(-2)).slice(0, 160))
  check('全局代理模式不再包含 geosite-cn 直连规则', !globalRules.some((r) => r.outbound === 'direct' && JSON.stringify(r).includes('geosite-cn')), JSON.stringify(globalRules).slice(0, 160))
  const globalOutbounds = Object.fromEntries((globalCfg.outbounds ?? []).map((o) => [o.tag, o]))
  check('编译结果包含 selector（proxy）与 urltest（Fallback，204 测速地址）节点组', globalOutbounds.proxy?.type === 'selector' && (globalOutbounds.proxy?.outbounds ?? []).includes(globalOutbounds.proxy?.default) && (globalOutbounds.proxy?.outbounds ?? []).includes('Fallback') && globalOutbounds.Fallback?.type === 'urltest' && globalOutbounds.Fallback?.url === 'http://cp.cloudflare.com/generate_204' && globalOutbounds.Fallback?.interval === undefined && (globalOutbounds.Fallback?.outbounds ?? []).includes('Sub-C') && !(globalOutbounds.Fallback?.outbounds ?? []).includes('direct'), JSON.stringify({ proxy: globalOutbounds.proxy, fallback: globalOutbounds.Fallback }))
  await writeFile(path.join(OUT, 'compiled-global.json'), JSON.stringify(globalCfg, null, 2))

  // 直连模式：保存后编译结果应写入无条件直连路由
  for (const [label, outbound, file] of [['直连模式', 'direct', 'compiled-direct.json']]) {
    await evaluate(`(() => { const c = [...document.querySelectorAll('.mode-card')].find((x) => x.textContent.includes(${JSON.stringify(label)})); c?.querySelector('input[type=radio]')?.click(); })()`)
    await sleep(200)
    await clickBtn(null, '保存并应用')
    let okMode = false, modeCfg = null
    for (let i = 0; i < 40; i++) {
      await sleep(400)
      const r = (await api('/api/v1/policy/compiled')).body
      modeCfg = r.config ?? r
      const hit = (modeCfg?.route?.rules ?? []).some((x) => x.action === 'route' && x.outbound === outbound && !x.rule_set && !x.domain_suffix && !x.ip_is_private && !x.invert && x.domain === undefined)
      if (hit && modeCfg?.route?.final === outbound) { okMode = true; break }
    }
    if (modeCfg) await writeFile(path.join(OUT, file), JSON.stringify(modeCfg, null, 2))
    check(`${label}编译为无条件 → ${outbound}`, okMode, JSON.stringify((modeCfg?.route?.rules ?? []).slice(-2)).slice(0, 160))
    await waitFor(`![...document.querySelectorAll('button')].find((b) => b.textContent.trim() === '保存并应用')?.disabled`, 'save idle', 20000)
  }
  // 切回规则模式，作为后续透明代理编译的基准
  await evaluate(`(() => { const c = [...document.querySelectorAll('.mode-card')].find((x) => x.textContent.includes('规则模式')); c?.querySelector('input[type=radio]')?.click(); })()`)
  await sleep(200)
  await clickBtn(null, '保存并应用')
  for (let i = 0; i < 40; i++) {
    await sleep(400)
    const r = (await api('/api/v1/policy/compiled')).body
    const c = r.config ?? r
    if ((c?.route?.rules ?? []).some((x) => x.outbound === 'direct' && JSON.stringify(x).includes('geosite-cn'))) break
  }
  await waitFor(`![...document.querySelectorAll('button')].find((b) => b.textContent.trim() === '保存并应用')?.disabled`, 'save idle', 20000)
  await sleep(400)
  await shot('02-rules')

  /* ============================ 2b. DNS 上游设置 ============================ */
  await waitFor(`!!document.querySelector('.dns-panel')`, 'dns panel')
  await sleep(400)
  const dnsInit = await evaluate(`(() => {
    const p = document.querySelector('.dns-panel');
    return { value: document.getElementById('dns-upstream')?.value ?? '', foreign: document.getElementById('dns-foreign')?.value ?? '', badge: p?.querySelector('.panel-head .badge')?.textContent.replace(/\\s+/g, ' ').trim() ?? '', resetDisabled: [...p.querySelectorAll('button')].find((b) => b.textContent.trim() === '恢复默认')?.disabled ?? null };
  })()`)
  check('DNS 分流面板：默认国内 223.5.5.5、国外 https://1.1.1.1 且使用默认 DNS', dnsInit.value === '223.5.5.5' && dnsInit.foreign === 'https://1.1.1.1' && dnsInit.badge.includes('使用默认 DNS') && dnsInit.resetDisabled === true, JSON.stringify(dnsInit))

  // 非法输入被拒绝
  await setInput('dns-upstream', 'ftp://1.2.3.4')
  await clickBtn('.dns-panel', '保存并应用')
  await waitFor(`!!document.querySelector('.dns-panel .field-error')`, 'dns invalid error')
  const dnsErr1 = await evaluate(`document.querySelector('.dns-panel .field-error')?.textContent.trim() ?? ''`)
  check('DNS 上游：不支持的协议给出错误提示', dnsErr1.includes('不支持的协议'), dnsErr1)
  await setInput('dns-upstream', '127.0.0.1:99999')
  await clickBtn('.dns-panel', '保存并应用')
  await waitFor(`document.querySelector('.dns-panel .field-error')?.textContent.includes('端口')`, 'dns port error')
  const dnsErr2 = await evaluate(`document.querySelector('.dns-panel .field-error')?.textContent.trim() ?? ''`)
  check('DNS 上游：非法端口给出错误提示', dnsErr2.includes('1–65535'), dnsErr2)

  // 写入自定义上游 127.0.0.1:5353（OxiDNS 典型地址）并保存应用
  await setInput('dns-upstream', '127.0.0.1:5353')
  await clickBtn('.dns-panel', '保存并应用')
  await waitFor(`document.querySelector('.dns-panel .dns-note')?.textContent.includes('主 DNS 上游已设为 127.0.0.1:5353') || !!document.querySelector('.dns-panel .field-error')`, 'dns saved', 20000)
  await sleep(600)
  const dnsNote1 = await evaluate(`document.querySelector('.dns-panel .dns-note')?.textContent.trim() ?? ''`)
  const dnsErr3 = await evaluate(`document.querySelector('.dns-panel .field-error')?.textContent.trim() ?? ''`)
  pol = (await api('/api/v1/policy')).body
  const cfgDns1 = (await api('/api/v1/policy/compiled')).body
  const d1 = cfgDns1.config ?? cfgDns1
  const localSrv = pol.dns.servers.find((s) => s.tag === 'local')
  const defSrv = pol.dns.servers.find((s) => s.tag === 'default')
  const localCompiled = (d1.dns?.servers ?? []).find((s) => s.tag === 'local')
  check('DNS 上游：一键写入 local 服务器并保存应用', !dnsErr3 && dnsNote1.includes('127.0.0.1:5353') && localSrv?.type === 'udp' && localSrv?.server === 'udp://127.0.0.1:5353' && localSrv?.detour === '', `${dnsNote1} ${dnsErr3} local=${JSON.stringify(localSrv)}`)
  check('DNS 上游：编译结果指向 127.0.0.1:5353 且保留默认 DNS', localCompiled?.type === 'udp' && localCompiled?.server === '127.0.0.1' && localCompiled?.server_port === 5353 && defSrv?.type === 'udp' && defSrv?.server === '223.5.5.5' && d1.dns?.final === 'local', JSON.stringify({ localCompiled, defSrv, final: d1.dns?.final }))
  const badge1 = await evaluate(`document.querySelector('.dns-panel .panel-head .badge')?.textContent.replace(/\\s+/g, ' ').trim() ?? ''`)
  check('DNS 上游：面板徽标提示自定义上游状态', ['自定义上游', '主上游无响应', '已切到默认 DNS'].some((t) => badge1.includes(t)), badge1)
  const dnsRules1 = pol.dns.rules ?? []
  const d1Rules = d1.dns?.rules ?? []
  check('DNS 分流：生成国内→local、国外（geosite-cn 取反）→remote 两条规则', dnsRules1.some((r) => r.server === 'local' && r.invert === false && (r.conditions?.rule_set ?? []).includes('geosite-cn')) && dnsRules1.some((r) => r.server === 'remote' && r.invert === true && (r.conditions?.rule_set ?? []).includes('geosite-cn')) && d1Rules.some((r) => r.server === 'local' && !r.invert) && d1Rules.some((r) => r.server === 'remote' && r.invert === true), JSON.stringify(d1Rules))

  // 设置国外 DNS（经代理）：tls://8.8.8.8
  await setInput('dns-foreign', 'tls://8.8.8.8')
  await clickBtn('.dns-panel', '保存并应用')
  await waitFor(`document.querySelector('.dns-panel .dns-note')?.textContent.includes('国外域名走 tls://8.8.8.8') || !!document.querySelector('.dns-panel .field-error')`, 'foreign dns saved', 20000)
  await sleep(500)
  const dnsNoteF = await evaluate(`document.querySelector('.dns-panel .dns-note')?.textContent.trim() ?? ''`)
  const dnsErrF = await evaluate(`document.querySelector('.dns-panel .field-error')?.textContent.trim() ?? ''`)
  pol = (await api('/api/v1/policy')).body
  const cfgDnsF = (await api('/api/v1/policy/compiled')).body
  const dF = cfgDnsF.config ?? cfgDnsF
  const remoteSrv = pol.dns.servers.find((s) => s.tag === 'remote')
  const remoteCompiled = (dF.dns?.servers ?? []).find((s) => s.tag === 'remote')
  check('DNS 分流：国外 DNS 写入 remote 并固定经代理出站', !dnsErrF && dnsNoteF.includes('tls://8.8.8.8') && remoteSrv?.type === 'tls' && remoteSrv?.server === 'tls://8.8.8.8' && remoteSrv?.detour === 'proxy' && remoteCompiled?.type === 'tls' && remoteCompiled?.server === '8.8.8.8' && remoteCompiled?.detour === 'proxy', `${dnsNoteF} ${dnsErrF} remote=${JSON.stringify(remoteSrv)} compiled=${JSON.stringify(remoteCompiled)}`)
  check('DNS 分流：修改国外 DNS 后国内 DNS 与兜底 final 保持不变', pol.dns.final_dns === 'local' && dF.dns?.final === 'local' && (pol.dns.rules ?? []).find((r) => !r.invert)?.server === 'local', `final=${pol.dns.final_dns} rules=${JSON.stringify(pol.dns.rules)}`)

  // 立即检测：127.0.0.1:5353 没有服务，连续失败后自动切到默认 DNS
  const checkDns = async () => {
    await clickBtn('.dns-panel', '立即检测')
    await waitFor(`(() => { const b = [...document.querySelectorAll('.dns-panel button')].find((x) => x.textContent.includes('立即检测')); return b && !b.disabled; })()`, 'dns check finished', 15000)
    await sleep(500)
  }
  let degraded = false
  for (let i = 0; i < 4 && !degraded; i++) {
    await checkDns()
    degraded = await evaluate(`!!document.querySelector('.dns-panel .dns-note')?.textContent.includes('已自动切换到默认 DNS')`)
  }
  const dnsNote2 = await evaluate(`document.querySelector('.dns-panel .dns-note')?.textContent.trim() ?? ''`)
  pol = (await api('/api/v1/policy')).body
  const cfgDns2 = (await api('/api/v1/policy/compiled')).body
  const d2 = cfgDns2.config ?? cfgDns2
  const badge2 = await evaluate(`document.querySelector('.dns-panel .panel-head .badge')?.textContent.replace(/\\s+/g, ' ').trim() ?? ''`)
  const fbBadge = await evaluate(`document.querySelector('.dns-fallback-box .badge')?.textContent.trim() ?? ''`)
  const resolverTag = (v) => (typeof v === 'string' ? v : v?.server)
  check('DNS 上游：失效时自动切换到默认 DNS 并重启生效', degraded && pol.dns.final_dns === 'default' && d2.dns?.final === 'default' && resolverTag(d2.route?.default_domain_resolver) === 'default', `${dnsNote2} final=${pol.dns.final_dns} compiled=${d2.dns?.final}/${JSON.stringify(d2.route?.default_domain_resolver)}`)
  check('DNS 上游：切换后界面显示已切到默认 DNS', badge2.includes('已切到默认 DNS') && fbBadge.includes('正在接管解析'), `${badge2} | ${fbBadge}`)
  await shot('02b-dns-degraded')

  // 恢复默认：一键把主上游写回 223.5.5.5，final 回到 local
  await clickBtn('.dns-panel', '恢复默认')
  await waitFor(`document.querySelector('.dns-panel .dns-note')?.textContent.includes('已恢复默认 DNS 223.5.5.5') || !!document.querySelector('.dns-panel .field-error')`, 'dns reset', 20000)
  await sleep(800)
  const dnsNote3 = await evaluate(`document.querySelector('.dns-panel .dns-note')?.textContent.trim() ?? ''`)
  const dnsVal3 = await evaluate(`document.getElementById('dns-upstream')?.value ?? ''`)
  const dnsForeignVal3 = await evaluate(`document.getElementById('dns-foreign')?.value ?? ''`)
  pol = (await api('/api/v1/policy')).body
  const cfgDns3 = (await api('/api/v1/policy/compiled')).body
  const d3 = cfgDns3.config ?? cfgDns3
  const localSrv3 = pol.dns.servers.find((s) => s.tag === 'local')
  const remoteSrv3 = pol.dns.servers.find((s) => s.tag === 'remote')
  const badge3 = await evaluate(`document.querySelector('.dns-panel .panel-head .badge')?.textContent.replace(/\\s+/g, ' ').trim() ?? ''`)
  const fbBadge3 = await evaluate(`document.querySelector('.dns-fallback-box .badge')?.textContent.trim() ?? ''`)
  check('DNS 上游：恢复默认后写回 223.5.5.5 并切回主上游', dnsNote3.includes('已恢复默认 DNS 223.5.5.5') && dnsVal3 === '223.5.5.5' && localSrv3?.server === '223.5.5.5' && pol.dns.final_dns === 'local' && d3.dns?.final === 'local' && resolverTag(d3.route?.default_domain_resolver) === 'local', `${dnsNote3} val=${dnsVal3} final=${pol.dns.final_dns} compiled=${d3.dns?.final}/${JSON.stringify(d3.route?.default_domain_resolver)}`)
  check('DNS 分流：恢复默认同时还原国外 DNS 与国内规则', dnsForeignVal3 === 'https://1.1.1.1' && remoteSrv3?.type === 'https' && remoteSrv3?.server === '1.1.1.1' && remoteSrv3?.detour === 'proxy' && (pol.dns.rules ?? []).find((r) => !r.invert)?.server === 'local', `foreign=${dnsForeignVal3} remote=${JSON.stringify(remoteSrv3)} rules=${JSON.stringify(pol.dns.rules)}`)
  check('DNS 上游：恢复默认后徽标回到使用默认 DNS', badge3.includes('使用默认 DNS') && fbBadge3.includes('待命'), `${badge3} | ${fbBadge3}`)
  await checkDns()
  const dnsNote4 = await evaluate(`document.querySelector('.dns-panel .dns-note')?.textContent.trim() ?? ''`)
  check('DNS 上游：使用默认 DNS 时立即检测给出提示', dnsNote4.includes('当前使用默认 DNS'), dnsNote4)

  /* ============================ 3. 透明代理设置 ============================ */
  await send('Page.navigate', { url: `${BASE}/system` }); await sleep(1800)
  await waitFor(`!!document.querySelector('.fw-panel')`, 'system fw panel')
  await clickSeg('.fw-seg', 'TPROXY')
  await sleep(300)
  await setInput('fw-port', '7895')
  await setInput('fw-allow', '8443')
  await clickBtn('.fw-panel', '应用透明代理')
  await waitFor(`document.querySelector('.fw-panel .badge')?.textContent.includes('已开启')`, 'tproxy applied', 25000)
  await sleep(1200)
  let fw = (await api('/api/v1/firewall')).body
  pol = (await api('/api/v1/policy')).body
  const cfgTp = (await api('/api/v1/policy/compiled')).body
  const tpCfg = cfgTp.config ?? cfgTp
  const tpIn = pol.inbounds.find((i) => i.type === 'tproxy')
  check('TPROXY 应用后生成 tproxy 入站', tpIn?.listen_port === 7895 && tpIn?.listen === '0.0.0.0', JSON.stringify(tpIn ?? {}))
  check('TPROXY 防火墙状态为已启用', fw.active === true && fw.backend === 'mock', JSON.stringify({ active: fw.active, backend: fw.backend }))
  check('编译配置包含 tproxy 入站', (tpCfg.inbounds ?? []).some((i) => i.type === 'tproxy' && i.listen_port === 7895), JSON.stringify((tpCfg.inbounds ?? []).map((i) => i.type)))
  await writeFile(path.join(OUT, 'compiled-tproxy.json'), JSON.stringify(tpCfg, null, 2))
  await clickBtn('.fw-panel', '预览规则')
  await waitFor(`!!document.querySelector('.fw-details')`, 'plan preview')
  await sleep(300)
  const planTxt = await evaluate(`document.querySelector('.fw-code')?.textContent ?? ''`)
  check('nftables 规则预览包含 tproxy 与放行端口', planTxt.includes('tproxy to :7895') && planTxt.includes('8443') && planTxt.includes('22'), 'len=' + planTxt.length)
  const warnTxt = await evaluate(`[...document.querySelectorAll('.fw-plan .alert.warn')].map((e) => e.textContent).join(' ')`)
  check('TPROXY 预览给出 nf_tproxy 依赖提示', warnTxt.includes('nf_tproxy_ipv4'), warnTxt.slice(0, 80))
  await shot('03-fw-tproxy')

  // 直接切换到 TUN：旧 nft 规则与 tproxy 入站应被清理
  await clickSeg('.fw-seg', 'TUN')
  await sleep(300)
  await clickBtn('.fw-panel', '应用透明代理')
  await waitFor(`document.querySelector('.fw-panel .badge')?.textContent.includes('TUN')`, 'tun applied', 25000)
  await sleep(1500)
  fw = (await api('/api/v1/firewall')).body
  pol = (await api('/api/v1/policy')).body
  const tunIn = pol.inbounds.find((i) => i.type === 'tun')
  const stillTp = pol.inbounds.some((i) => i.type === 'tproxy' || i.type === 'redirect')
  check('TPROXY → TUN 切换后只保留 tun 入站', !!tunIn && tunIn.extra?.auto_route === true && !stillTp, JSON.stringify(pol.inbounds.map((i) => i.type)))
  check('TPROXY → TUN 切换后清理旧 nft 规则', fw.active === false, JSON.stringify({ active: fw.active }))
  { const r = (await api('/api/v1/policy/compiled')).body; await writeFile(path.join(OUT, 'compiled-tun.json'), JSON.stringify(r.config ?? r, null, 2)) }

  // 切换到重定向：入站类型应随模式变为 redirect
  await clickSeg('.fw-seg', '重定向')
  await sleep(300)
  await clickBtn('.fw-panel', '应用透明代理')
  await waitFor(`document.querySelector('.fw-panel .badge')?.textContent.includes('重定向')`, 'redirect applied', 25000)
  await sleep(1500)
  fw = (await api('/api/v1/firewall')).body
  pol = (await api('/api/v1/policy')).body
  const redirIn = pol.inbounds.find((i) => ['tproxy', 'redirect'].includes(i.type))
  check('TUN → 重定向切换后入站类型为 redirect', redirIn?.type === 'redirect' && redirIn?.listen_port === 7895 && !pol.inbounds.some((i) => i.type === 'tun'), JSON.stringify(pol.inbounds.map((i) => ({ type: i.type, port: i.listen_port }))))
  check('重定向模式防火墙规则已启用', fw.active === true, 'active=' + fw.active)
  const planRedir = (await api('/api/v1/firewall/plan', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ mode: 'redirect', port: 7895, allow_ports: [] }) })).body
  check('重定向规则使用 nat redirect', (planRedir?.plan?.content ?? '').includes('redirect to :7895'), 'ok')
  { const r = (await api('/api/v1/policy/compiled')).body; await writeFile(path.join(OUT, 'compiled-redirect.json'), JSON.stringify(r.config ?? r, null, 2)) }

  // 关闭透明代理
  await clickSeg('.fw-seg', '关闭')
  await sleep(300)
  await clickBtn('.fw-panel', '关闭透明代理')
  await waitFor(`document.querySelector('.fw-panel .badge')?.textContent.includes('未开启')`, 'closed', 25000)
  await sleep(1200)
  fw = (await api('/api/v1/firewall')).body
  pol = (await api('/api/v1/policy')).body
  check('关闭后透明入站被清理', !pol.inbounds.some((i) => ['tun', 'tproxy', 'redirect'].includes(i.type)), JSON.stringify(pol.inbounds.map((i) => i.type)))
  check('关闭后防火墙状态为未启用', fw.active === false, 'active=' + fw.active)
  await shot('04-fw-closed')

  /* ============================ 4. 在线更新能力 ============================ */
  const releases = (await api('/api/v1/releases')).body
  check('在线版本列表接口可用', Array.isArray(releases.items) && releases.items.length > 0, `count=${releases.items?.length} source=${releases.source}`)
  const upg = await api('/api/v1/lifecycle/upgrade', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ version: 'v1.12.4' }) })
  let upgTask = upg.body
  if (upgTask?.id) {
    for (let i = 0; i < 40; i++) {
      await sleep(250)
      upgTask = (await api('/api/v1/tasks/' + upgTask.id)).body
      if (['succeeded', 'failed', 'canceled'].includes(upgTask.status)) break
    }
  }
  check('内核在线升级接口可执行（当前版本无操作）', upg.status === 201 && upgTask?.status === 'succeeded', `status=${upg.status} task=${upgTask?.status} ${(upgTask?.logs ?? []).map((l) => l.message).join(' | ').slice(0, 120)}`)
  const geo = (await api('/api/v1/geo')).body
  const validTags = (geo.assets ?? []).filter((a) => a.valid && a.format === 'srs' && a.rule_set_tag).map((a) => a.rule_set_tag)
  check('内置规则集文件有效（已安装且校验通过）', ['geosite-cn', 'geoip-cn', 'geosite-category-ads-all'].every((t) => validTags.includes(t)), validTags.join(','))

  /* ====================== 5. 界面按钮：内核在线升级 ====================== */
  await send('Page.navigate', { url: `${BASE}/system` }); await sleep(1800)
  await waitFor(`!!document.querySelector('.kernel-update')`, 'system page loaded')
  await clickBtn('.kernel-update', '检查更新')
  await waitFor(`!!document.querySelector('.kernel-upgrade-row')`, 'releases loaded', 20000)
  await sleep(400)
  const relHint = await evaluate(`document.querySelector('.kernel-update-head .field-hint')?.textContent.replace(/\\s+/g, ' ').trim() ?? ''`)
  check('内核升级界面：检查更新并显示版本列表', relHint.includes('已是最新稳定版') && (await evaluate(`!!document.getElementById('kernel-version')`)), relHint)

  // 选一个较低版本模拟"切换"，完成后切回 v1.12.4
  await pickSelect('kernel-version', 'v1.12.3')
  await sleep(300)
  const btnLow = await evaluate(`document.querySelector('.kernel-upgrade-row .btn-primary')?.textContent.trim() ?? ''`)
  check('内核升级界面：选择低版本时按钮提示降级', btnLow === '降级到 v1.12.3', btnLow)
  await clickBtn('.kernel-upgrade-row', '降级到 v1.12.3')
  await waitFor(`document.querySelector('.kernel-update .field-hint[role=status]')?.textContent.includes('内核已升级到 v1.12.3')`, 'downgrade task', 40000)
  await sleep(800)
  let st = (await api('/api/v1/status')).body
  const verShown = await evaluate(`document.querySelector('.sys-service-panel .sys-svc-tile strong')?.textContent.trim() ?? ''`)
  check('内核升级界面：任务完成且状态更新为 v1.12.3', st.version === 'v1.12.3' && verShown === 'v1.12.3', `status=${st.version} shown=${verShown}`)

  await pickSelect('kernel-version', 'v1.12.4')
  await sleep(300)
  const btnUp = await evaluate(`document.querySelector('.kernel-upgrade-row .btn-primary')?.textContent.trim() ?? ''`)
  check('内核升级界面：选择高版本时按钮提示升级', btnUp === '升级到 v1.12.4', btnUp)
  await clickBtn('.kernel-upgrade-row', '升级到 v1.12.4')
  await waitFor(`document.querySelector('.kernel-update .field-hint[role=status]')?.textContent.includes('内核已升级到 v1.12.4')`, 'upgrade task', 40000)
  await sleep(800)
  st = (await api('/api/v1/status')).body
  const btnDone = await evaluate(`(() => { const b = document.querySelector('.kernel-upgrade-row .btn-primary'); return b ? { text: b.textContent.trim(), disabled: b.disabled } : null })()`)
  check('内核升级界面：升级回 v1.12.4 并禁用重复升级', st.version === 'v1.12.4' && btnDone?.text === '当前已是 v1.12.4' && btnDone?.disabled === true, `status=${st.version} btn=${JSON.stringify(btnDone)}`)
  await shot('05-kernel-upgrade')

  console.log('\n--- summary ---')
  const failed = results.filter((r) => !r.ok)
  console.log(`${results.length - failed.length}/${results.length} passed, problems: ${problems.length}`)
  if (problems.length) console.log(JSON.stringify(problems, null, 2))
  if (failed.length) console.log('FAILED:\n' + failed.map((f) => `- ${f.name} ${f.detail}`).join('\n'))
  ws.close()
} finally {
  chrome.kill()
  subServer.close()
  await sleep(300)
  await rm(profile, { recursive: true, force: true }).catch(() => {})
}
