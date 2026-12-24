// Responsive audit: capture the key screens at four widths and report any
// horizontal overflow (the one failure mode that silently breaks a layout).
//
// Usage: node scripts/ui-audit-responsive.mjs [baseUrl] [outDir]
import { spawn, execSync } from 'node:child_process'
import { mkdir, writeFile, rm, readdir } from 'node:fs/promises'
import { existsSync } from 'node:fs'
import { setTimeout as sleep } from 'node:timers/promises'
import path from 'node:path'

const BASE = process.argv[2] ?? 'http://127.0.0.1:8080'
const OUT = process.argv[3] ?? './.ui-audit-responsive'
const PORT = Number(process.env.CDP_PORT ?? 9339)
const USER = process.env.SB_ADMIN_USER ?? 'admin'
const PASS = process.env.SB_ADMIN_PASSWORD ?? 'password'

const WIDTHS = [
  { w: 375, h: 812, tag: '375' },
  { w: 768, h: 1024, tag: '768' },
  { w: 1024, h: 900, tag: '1024' },
  { w: 1440, h: 1000, tag: '1440' },
]

const ROUTES = [
  ['/', 'home'],
  ['/nodes', 'nodes'],
  ['/rules', 'rules'],
]

const CANDIDATES = [
  process.env.CHROME_BIN,
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  '/usr/bin/google-chrome',
].filter(Boolean)
const bin = CANDIDATES.find((p) => existsSync(p))
if (!bin) {
  console.error('no chrome binary found; set CHROME_BIN')
  process.exit(1)
}

const profile = path.resolve(`./.ui-resp-profile-${process.pid}`)

// Chrome can recreate its profile directory for a moment after the process
// exits, so the delete at the end of a run is best effort. Sweep whatever a
// previous run left behind before starting: the scripts are run one at a time,
// so any profile that is not ours is stale.
for (const d of await readdir('.').catch(() => [])) {
  if (d.includes('-profile-') && d !== path.basename(profile)) {
    await rm(d, { recursive: true, force: true }).catch(() => {})
  }
}

await mkdir(OUT, { recursive: true })

const chrome = spawn(
  bin,
  [
    '--headless=new',
    `--remote-debugging-port=${PORT}`,
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--disable-gpu',
    '--hide-scrollbars',
    '--window-size=1440,1000',
    'about:blank',
  ],
  { stdio: 'ignore' },
)

let devtoolsUp = false
for (let i = 0; i < 100; i++) {
  try {
    const r = await fetch(`http://127.0.0.1:${PORT}/json/version`)
    if (r.ok) {
      devtoolsUp = true
      break
    }
  } catch {
    /* not up yet */
  }
  await sleep(150)
}
if (!devtoolsUp) {
  throw new Error(`Chrome devtools did not start on port ${PORT}; set CDP_PORT to a free port`)
}

const target = await (
  await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })
).json()
const ws = new WebSocket(target.webSocketDebuggerUrl)
await new Promise((res, rej) => {
  ws.addEventListener('open', res, { once: true })
  ws.addEventListener('error', rej, { once: true })
})

let seq = 0
const pending = new Map()
const problems = []
const listeners = new Set()

ws.addEventListener('message', (ev) => {
  const m = JSON.parse(ev.data)
  if (m.id !== undefined) {
    const p = pending.get(m.id)
    if (p) {
      pending.delete(m.id)
      m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result)
    }
    return
  }
  for (const fn of listeners) fn(m)
})

const send = (method, params = {}) => {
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

let current = 'boot'
listeners.add((m) => {
  if (m.method === 'Runtime.exceptionThrown') {
    problems.push({ at: current, kind: 'exception', text: m.params.exceptionDetails.text })
  }
  if (m.method === 'Runtime.consoleAPICalled' && m.params.type === 'error') {
    problems.push({
      at: current,
      kind: 'console.error',
      text: m.params.args.map((a) => a.value ?? a.description ?? '').join(' '),
    })
  }
})

await send('Page.enable')
await send('Runtime.enable')

const evaluate = async (expression) => {
  const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true })
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text)
  return r.result.value
}

// Login once at desktop size; the cookie persists for the whole run.
await send('Emulation.setDeviceMetricsOverride', {
  width: 1440,
  height: 1000,
  deviceScaleFactor: 1,
  mobile: false,
})
await send('Page.navigate', { url: `${BASE}/login` })
await sleep(1300)
await evaluate(`
  fetch('/api/v1/auth/login', {
    method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'include',
    body: JSON.stringify({ username: ${JSON.stringify(USER)}, password: ${JSON.stringify(PASS)} }),
  }).then(r => r.status)
`)

const rows = []

for (const { w, h, tag } of WIDTHS) {
  await send('Emulation.setDeviceMetricsOverride', {
    width: w,
    height: h,
    deviceScaleFactor: 1,
    mobile: w < 700,
  })
  for (const [route, name] of ROUTES) {
    current = `${tag}${route}`
    await send('Page.navigate', { url: `${BASE}${route}` })
    await sleep(1500)

    const metrics = await evaluate(`
      (() => {
        const de = document.documentElement;
        const wide = [...document.querySelectorAll('body *')]
          .filter((el) => {
            const s = getComputedStyle(el);
            if (s.position === 'fixed' || s.display === 'none' || s.visibility === 'hidden') return false;
            return el.getBoundingClientRect().right > de.clientWidth + 1;
          })
          .slice(0, 5)
          .map((el) => el.tagName.toLowerCase() + '.' + String(el.className || '').split(' ')[0]);
        return { docWidth: de.scrollWidth, viewWidth: de.clientWidth, wide };
      })()
    `)

    const m = await send('Page.getLayoutMetrics')
    const size = m.cssContentSize ?? m.contentSize
    const shot = await send('Page.captureScreenshot', {
      format: 'png',
      captureBeyondViewport: true,
      clip: { x: 0, y: 0, width: Math.ceil(size.width), height: Math.min(Math.ceil(size.height), 4000), scale: 1 },
    })
    await writeFile(path.join(OUT, `${tag}-${name}.png`), Buffer.from(shot.data, 'base64'))

    const overflow = metrics.docWidth > metrics.viewWidth + 1
    rows.push({ width: tag, route, overflow, ...metrics })
  }
}

console.log('width route                 doc  view  overflow  offenders')
for (const r of rows) {
  console.log(
    `${r.width.padEnd(6)}${r.route.padEnd(22)}${String(r.docWidth).padEnd(5)}${String(r.viewWidth).padEnd(6)}` +
      `${(r.overflow ? 'YES' : 'no').padEnd(10)}${r.wide.join(', ')}`,
  )
}
console.log('\nproblems:', problems.length ? JSON.stringify(problems, null, 2) : 'none')
console.log('screenshots ->', OUT)

// A headless Chrome profile is ~57 MB; leaving one behind per run quietly
// filled the system disk. Remove it once the browser is gone.
// `chrome.kill()` only reaps the launcher; the browser process it starts keeps
// running and recreates the profile we are about to delete, so every run used to
// leak ~57 MB. Ask the browser to shut down over its own debug port instead,
// then wait for that port to go quiet before removing the profile.
async function closeBrowser() {
  try {
    const v = await (await fetch(`http://127.0.0.1:${PORT}/json/version`)).json()
    const bws = new WebSocket(v.webSocketDebuggerUrl)
    await new Promise((res, rej) => {
      bws.addEventListener('open', res, { once: true })
      bws.addEventListener('error', rej, { once: true })
    })
    bws.send(JSON.stringify({ id: 1, method: 'Browser.close' }))
    await sleep(600)
    bws.close()
  } catch {
    /* already gone */
  }
  chrome.kill()
}
await closeBrowser()
if (process.platform === 'win32' && chrome.pid) {
  try {
    execSync(`taskkill /PID ${chrome.pid} /T /F`, { stdio: 'ignore' })
  } catch {
    /* already gone */
  }
}
for (let i = 0; i < 25; i++) {
  try {
    await fetch(`http://127.0.0.1:${PORT}/json/version`)
    await sleep(200)
  } catch {
    break
  }
}
// Windows can hold the handles for a moment after the process exits; retry
// rather than give up and leak the profile.
for (let i = 0; i < 15; i++) {
  try {
    await rm(profile, { recursive: true, force: true })
    break
  } catch {
    await sleep(400)
  }
}

process.exit(0)
