// End-to-end verification of the overview latency strip against the local mock
// server:
//   SB_MODE=mock SB_MOCK_INSTALLED=true ./target/debug/singbox-manager-rs.exe
//   node scripts/ui-latency.mjs
// Covers: default targets (baidu direct / others proxied), single-click manual
// refresh, 5s / 10s / 30s / off auto refresh, double-click customize dialog
// (add / edit / validate / save / reset), persistence via /api/v1/runtime/latency.
import { spawn } from 'node:child_process'
import { setTimeout as sleep } from 'node:timers/promises'
import { mkdir, writeFile, rm } from 'node:fs/promises'
import path from 'node:path'

const BASE = process.env.SB_BASE || 'http://127.0.0.1:8080'
const OUT = '.ui-verify'
const PORT = 9349
const profile = path.resolve(`./.ui-verify-profile-${process.pid}`)
await rm(OUT, { recursive: true, force: true }).catch(() => {})
await mkdir(OUT, { recursive: true })

const chrome = spawn('C:/Program Files/Google/Chrome/Application/chrome.exe', [
  '--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--no-first-run', '--disable-gpu', '--hide-scrollbars', '--window-size=1440,1000', 'about:blank',
], { stdio: 'ignore' })

const results = []
let ws = null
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
  ws = new WebSocket(target.webSocketDebuggerUrl)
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
  const waitFor = async (expr, label, timeout = 12000) => {
    const t0 = Date.now()
    while (Date.now() - t0 < timeout) {
      if (await evaluate(`!!(${expr})`)) return true
      await sleep(150)
    }
    throw new Error('timeout: ' + label)
  }
  const api = (p, opts) => evaluate(`fetch(${JSON.stringify(p)}, Object.assign({ credentials: 'include' }, ${JSON.stringify(opts ?? {})})).then(async (r) => { const t = await r.text(); try { return { status: r.status, body: JSON.parse(t) } } catch { return { status: r.status, body: t } } })`)
  const setInput = async (id, value) => {
    const ok = await evaluate(`(() => {
      const el = document.getElementById(${JSON.stringify(id)}); if (!el) return false;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, ${JSON.stringify(value)});
      el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true })); return true;
    })()`)
    if (!ok) throw new Error('input not found: ' + id)
    await sleep(80)
  }
  const clickText = async (scopeSel, text, exact = true) => {
    const ok = await evaluate(`(() => {
      const scope = ${JSON.stringify(scopeSel)} ? document.querySelector(${JSON.stringify(scopeSel)}) : document;
      const b = [...(scope?.querySelectorAll('button, a.btn') ?? [])].find((x) => ${exact} ? x.textContent.trim() === ${JSON.stringify(text)} : x.textContent.includes(${JSON.stringify(text)}));
      if (!b || b.disabled) return false; b.click(); return true;
    })()`)
    if (!ok) throw new Error(`button not clickable: ${text} in ${scopeSel}`)
    await sleep(250)
  }
  const pickSelect = async (id, label) => {
    const ok = await evaluate(`(() => {
      const el = document.getElementById(${JSON.stringify(id)});
      if (!el) return false;
      (el.closest('.p-select') || el).click();
      return true;
    })()`)
    if (!ok) throw new Error('select not found: ' + id)
    await sleep(300)
    const picked = await evaluate(`(() => {
      const opts = [...document.querySelectorAll('.p-select-overlay .p-select-option')];
      const o = opts.find((x) => x.textContent.trim() === ${JSON.stringify(label)} || x.textContent.trim().startsWith(${JSON.stringify(label)}));
      if (!o) return false;
      for (const t of ['mousedown', 'mouseup', 'click']) o.dispatchEvent(new MouseEvent(t, { bubbles: true, cancelable: true }));
      return true;
    })()`)
    if (!picked) throw new Error(`option "${label}" not found in #${id}`)
    await sleep(300)
  }
  const latApi = async () => (await api('/api/v1/runtime/latency')).body
  const panelState = () => evaluate(`(() => {
    const p = document.querySelector('.latency-panel');
    if (!p) return null;
    return {
      sub: p.querySelector('.panel-sub')?.textContent.trim() ?? '',
      overall: p.querySelector('.latency-overall')?.textContent.trim() ?? '',
      cards: [...p.querySelectorAll('.latency-card')].map((c) => ({
        label: c.querySelector('.latency-name-text')?.textContent.trim() ?? '',
        value: c.querySelector('.latency-ms')?.textContent.replace(/\\s+/g, ' ').trim() ?? '',
        tag: c.querySelector('.latency-tag')?.textContent.trim() ?? '',
        via: c.querySelector('.latency-via')?.textContent.trim() ?? '',
        tone: [...c.classList].find((x) => x.startsWith('tone-')) ?? '',
      })),
      intervals: [...p.querySelectorAll('.latency-interval .seg-item')].map((b) => ({ text: b.textContent.trim(), active: b.classList.contains('active') })),
      refreshing: p.classList.contains('is-refreshing'),
      error: p.querySelector('.latency-error')?.textContent.trim() ?? '',
    };
  })()`)

  await send('Page.enable'); await send('Runtime.enable')
  await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 1000, deviceScaleFactor: 1, mobile: false })
  await send('Page.navigate', { url: `${BASE}/login` }); await sleep(1200)
  await evaluate(`fetch('/api/v1/auth/login',{method:'POST',headers:{'Content-Type':'application/json'},credentials:'include',body:JSON.stringify({username:'admin',password:'password'})}).then(r=>r.status)`)
  const resetApi = await api('/api/v1/runtime/latency/reset', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' })
  check('测速项重置接口可用', resetApi.status === 200 && resetApi.body.targets?.length === 4, `status=${resetApi.status} n=${resetApi.body?.targets?.length}`)
  await evaluate(`localStorage.removeItem('sb.latency.interval')`)

  await send('Page.navigate', { url: `${BASE}/` }); await sleep(1500)
  await waitFor(`document.querySelectorAll('.latency-card').length === 4`, 'latency cards')
  await sleep(500)

  /* ------------------------------ 1. 默认状态 ------------------------------ */
  let st = await panelState()
  const first = st.cards[0]
  const viaOf = Object.fromEntries(st.cards.map((c) => [c.label, c.via]))
  check('默认 4 个测速项：百度直连、国外走代理', st.cards.length === 4 && viaOf['百度'] === '直连' && viaOf['Google'] === '代理' && viaOf['GitHub'] === '代理' && viaOf['OpenAI'] === '代理', JSON.stringify(viaOf))
  check('默认刷新间隔为 5 秒且控件有 5/10/30/关闭', st.intervals.map((x) => x.text).join(',') === '5 秒,10 秒,30 秒,关闭' && st.intervals.find((x) => x.active)?.text === '5 秒', JSON.stringify(st.intervals))
  check('面板提示单击刷新 / 双击自定义', st.sub.includes('单击刷新') && st.sub.includes('双击自定义') && st.sub.includes('更新于'), st.sub)
  check('百度读数处于直连快档（mock 直连值 < 150）', /^\d+/.test(first.value) && Number(first.value.split(/\s+/)[0]) < 150 && first.tone === 'tone-fast', JSON.stringify(first))
  await shot('01-latency-home')

  /* ---------------------------- 2. 5 秒自动刷新 ---------------------------- */
  const t0 = (await latApi()).latency.measured_at
  await sleep(6200)
  const t1 = (await latApi()).latency.measured_at
  check('5 秒间隔自动刷新（measured_at 前进）', t1 > t0, `${t0} -> ${t1}`)
  const subAfterAuto = (await panelState()).sub
  check('自动刷新后页面时间同步更新', subAfterAuto.includes('更新于'), subAfterAuto)

  /* ---------------------------- 3. 单击手动刷新 ---------------------------- */
  const beforeClick = (await latApi()).latency
  await evaluate(`document.querySelector('.latency-panel').click()`)
  await sleep(900)
  const afterClick = (await latApi()).latency
  check('单击面板立即手动刷新', afterClick.measured_at > beforeClick.measured_at, `${beforeClick.measured_at} -> ${afterClick.measured_at}`)
  const valChanged = beforeClick.items.some((it, i) => it.value !== afterClick.items[i]?.value)
  check('手动刷新后读数发生变化（mock 抖动）', valChanged, `${beforeClick.items.map((i) => i.value).join(',')} -> ${afterClick.items.map((i) => i.value).join(',')}`)

  /* ---------------------------- 4. 切换 10 秒刷新 ---------------------------- */
  await evaluate(`[...document.querySelectorAll('.latency-interval .seg-item')].find((b) => b.textContent.trim() === '10 秒').click()`)
  await sleep(700)
  st = await panelState()
  const savedInterval = await evaluate(`localStorage.getItem('sb.latency.interval')`)
  check('切换 10 秒后高亮并持久化到 localStorage', st.intervals.find((x) => x.active)?.text === '10 秒' && savedInterval === '10', `active=${st.intervals.find((x) => x.active)?.text} ls=${savedInterval}`)
  const t10a = (await latApi()).latency.measured_at
  await sleep(2500)
  const t10b = (await latApi()).latency.measured_at
  check('10 秒模式在 2.5 秒内不重复测速', t10b === t10a, `${t10a} -> ${t10b}`)
  await sleep(8500)
  const t10c = (await latApi()).latency.measured_at
  check('10 秒模式到点后自动刷新', t10c > t10b, `${t10b} -> ${t10c}`)

  /* ------------------------------ 5. 关闭自动 ------------------------------ */
  await evaluate(`[...document.querySelectorAll('.latency-interval .seg-item')].find((b) => b.textContent.trim() === '关闭').click()`)
  await sleep(600)
  const tOffA = (await latApi()).latency.measured_at
  await sleep(3300)
  const tOffB = (await latApi()).latency.measured_at
  check('选择「关闭」后不再自动测速', tOffB === tOffA, `${tOffA} -> ${tOffB}`)
  await evaluate(`[...document.querySelectorAll('.latency-interval .seg-item')].find((b) => b.textContent.trim() === '5 秒').click()`)
  await sleep(500)

  /* --------------------------- 6. 双击打开自定义 --------------------------- */
  await evaluate(`document.querySelector('.latency-panel').dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))`)
  await waitFor(`document.querySelector('.latency-edit-modal')`, 'latency dialog')
  await sleep(300)
  const dlg0 = await evaluate(`(() => {
    const m = document.querySelector('.latency-edit-modal');
    return {
      title: document.getElementById('latency-edit-title')?.textContent.trim() ?? '',
      rows: m.querySelectorAll('.latency-edit-row').length,
      firstLabel: document.getElementById('latency-label-0')?.value ?? '',
      firstUrl: document.getElementById('latency-url-0')?.value ?? '',
      firstTimeout: document.getElementById('latency-timeout-0')?.value ?? '',
      addDisabled: [...m.querySelectorAll('button')].find((b) => b.textContent.includes('添加测速项'))?.disabled ?? null,
    };
  })()`)
  check('双击延迟面板打开自定义弹窗并预填 4 项', dlg0.title === '自定义测速项' && dlg0.rows === 4 && dlg0.firstLabel === '百度' && dlg0.firstUrl === 'https://www.baidu.com' && dlg0.firstTimeout === '3000' && dlg0.addDisabled === false, JSON.stringify(dlg0))
  await shot('02-latency-dialog')

  /* --------------------------- 7. 表单校验 --------------------------- */
  await setInput('latency-url-0', 'http://www.baidu.com')
  await clickText('.latency-edit-modal .modal-foot', '保存并测速')
  await sleep(400)
  const errHttp = await evaluate(`document.querySelector('.latency-edit-modal .latency-edit-error')?.textContent.trim() ?? ''`)
  check('非 https 地址被拒绝并保留弹窗', errHttp.includes('https://') && (await evaluate(`!!document.querySelector('.latency-edit-modal')`)), errHttp)
  await setInput('latency-url-0', 'https://www.baidu.com')
  await setInput('latency-timeout-0', '100')
  await clickText('.latency-edit-modal .modal-foot', '保存并测速')
  await sleep(400)
  const errTimeout = await evaluate(`document.querySelector('.latency-edit-modal .latency-edit-error')?.textContent.trim() ?? ''`)
  check('超时范围校验（500–10000）', errTimeout.includes('500') && errTimeout.includes('10000'), errTimeout)

  /* --------------------------- 8. 编辑 + 新增并保存 --------------------------- */
  await setInput('latency-timeout-0', '2500')
  await setInput('latency-label-0', '百度直连')
  await setInput('latency-url-0', 'https://www.baidu.com/generate_204')
  await clickText('.latency-edit-modal', '添加测速项')
  await sleep(250)
  await setInput('latency-label-4', 'Cloudflare')
  await setInput('latency-url-4', 'https://1.1.1.1')
  await setInput('latency-timeout-4', '2000')
  await pickSelect('latency-via-4', '直连')
  const rowsNow = await evaluate(`document.querySelectorAll('.latency-edit-row').length`)
  check('可添加第 5 个测速项并选择线路', rowsNow === 5, 'rows=' + rowsNow)
  await clickText('.latency-edit-modal .modal-foot', '保存并测速')
  await waitFor(`!document.querySelector('.latency-edit-modal')`, 'dialog closed')
  await sleep(900)
  st = await panelState()
  const labelsNow = st.cards.map((c) => c.label)
  const cfgNow = await latApi()
  const edited = cfgNow.targets.find((t) => t.label === '百度直连')
  const added = cfgNow.targets.find((t) => t.label === 'Cloudflare')
  check('保存后弹窗关闭且面板更新为 5 项', labelsNow.includes('百度直连') && labelsNow.includes('Cloudflare') && labelsNow.length === 5, labelsNow.join(','))
  check('修改项写回后端（URL/超时/保留 key）', edited?.key === 'baidu' && edited?.url === 'https://www.baidu.com/generate_204' && edited?.timeout_ms === 2500 && edited?.via === 'direct', JSON.stringify(edited))
  check('新增项写入后端并生成 key（直连/2000ms）', !!added?.key && added.via === 'direct' && added.timeout_ms === 2000, JSON.stringify(added))
  check('保存后自动测速且新项有读数', cfgNow.latency?.items?.length === 5 && cfgNow.latency.items.every((i) => typeof i.value === 'number'), JSON.stringify(cfgNow.latency?.items?.map((i) => [i.label, i.value])))
  const addedCard = st.cards.find((c) => c.label === 'Cloudflare')
  check('新增卡片标注直连且为快档', addedCard?.via === '直连' && addedCard?.tone === 'tone-fast', JSON.stringify(addedCard))
  await shot('03-latency-custom')

  /* --------------------------- 9. 恢复默认 --------------------------- */
  await evaluate(`document.querySelector('.latency-panel').dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))`)
  await waitFor(`document.querySelector('.latency-edit-modal')`, 'latency dialog again')
  await clickText('.latency-edit-modal .modal-foot', '恢复默认')
  await waitFor(`!document.querySelector('.latency-edit-modal')`, 'dialog closed after reset')
  await sleep(900)
  st = await panelState()
  const cfgReset = await latApi()
  check('恢复默认回到 4 项且百度直连', st.cards.length === 4 && st.cards[0].label === '百度' && st.cards[0].via === '直连' && cfgReset.targets.length === 4 && cfgReset.targets[0].via === 'direct', JSON.stringify(st.cards.map((c) => `${c.label}:${c.via}`)))

  /* --------------------------- 10. 移动端布局截图 --------------------------- */
  await send('Emulation.setDeviceMetricsOverride', { width: 390, height: 844, deviceScaleFactor: 2, mobile: true })
  await sleep(500)
  await evaluate(`document.querySelector('.latency-panel').dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))`)
  await waitFor(`document.querySelector('.latency-edit-modal')`, 'mobile dialog')
  await sleep(400)
  const overflow = await evaluate(`document.documentElement.scrollWidth - document.documentElement.clientWidth`)
  check('移动端自定义弹窗无横向溢出', overflow <= 0, 'overflow=' + overflow)
  await shot('04-latency-dialog-mobile')
  await evaluate(`document.querySelector('.latency-edit-modal .node-edit-x').click()`)
  await sleep(300)
  await send('Emulation.setDeviceMetricsOverride', { width: 1440, height: 1000, deviceScaleFactor: 1, mobile: false })

  check('无控制台错误 / 未捕获异常', problems.length === 0, problems.join(' | ').slice(0, 300))
} catch (e) {
  check('脚本执行未中断', false, e?.message ?? String(e))
} finally {
  ws?.close?.()
  chrome.kill()
  await sleep(400)
  await rm(profile, { recursive: true, force: true }).catch(() => {})
  const failed = results.filter((r) => !r.ok)
  console.log(`\nsummary: ${results.length - failed.length}/${results.length} passed`)
  if (failed.length) process.exitCode = 1
}
