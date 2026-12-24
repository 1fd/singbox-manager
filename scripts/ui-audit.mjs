// UI audit: drive headless Chrome over CDP, log in, walk every route,
// capture a screenshot per page and collect console / runtime errors.
//
// Usage: node scripts/ui-audit.mjs [baseUrl] [outDir]
// Requires a Chrome/Edge binary; set CHROME_BIN to override the default path.
import { spawn } from 'node:child_process'
import { mkdir, writeFile, rm } from 'node:fs/promises'
import { existsSync } from 'node:fs'
import { setTimeout as sleep } from 'node:timers/promises'
import path from 'node:path'

const BASE = process.argv[2] ?? 'http://127.0.0.1:8080'
const OUT = process.argv[3] ?? './.ui-audit'
const PORT = Number(process.env.CDP_PORT ?? 9333)
const USER = process.env.SB_ADMIN_USER ?? 'admin'
const PASS = process.env.SB_ADMIN_PASSWORD ?? 'password'

const CANDIDATES = [
  process.env.CHROME_BIN,
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  '/usr/bin/google-chrome',
  '/usr/bin/chromium',
].filter(Boolean)

const bin = CANDIDATES.find((p) => existsSync(p))
if (!bin) {
  console.error('no chrome/edge binary found; set CHROME_BIN')
  process.exit(1)
}

// Unique per run: a stale profile from an earlier run keeps a lock that the
// sandbox delete shim refuses to clear.
const profile = path.resolve(`./.ui-audit-profile-${process.pid}`)
await mkdir(OUT, { recursive: true })

const chrome = spawn(
  bin,
  [
    '--headless=new',
    `--remote-debugging-port=${PORT}`,
    `--user-data-dir=${profile}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-gpu',
    '--hide-scrollbars',
    '--window-size=1440,1000',
    'about:blank',
  ],
  { stdio: 'ignore' },
)

async function waitForDevtools() {
  for (let i = 0; i < 100; i++) {
    try {
      const r = await fetch(`http://127.0.0.1:${PORT}/json/version`)
      if (r.ok) return await r.json()
    } catch {
      /* not up yet */
    }
    await sleep(150)
  }
  throw new Error('devtools endpoint never came up')
}

const version = await waitForDevtools()

// Create a blank page target and talk to it directly.
const newTarget = await fetch(`http://127.0.0.1:${PORT}/json/new?about:blank`, { method: 'PUT' })
const target = newTarget.ok ? await newTarget.json() : null
if (!target?.webSocketDebuggerUrl) throw new Error(`cannot create target: ${newTarget.status}`)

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

let currentRoute = 'boot'
listeners.add((msg) => {
  if (msg.method === 'Runtime.exceptionThrown') {
    const d = msg.params.exceptionDetails
    problems.push({
      route: currentRoute,
      kind: 'exception',
      text: d.exception?.description ?? d.text ?? 'unknown exception',
    })
  }
  if (msg.method === 'Runtime.consoleAPICalled' && ['error', 'warning'].includes(msg.params.type)) {
    problems.push({
      route: currentRoute,
      kind: `console.${msg.params.type}`,
      text: msg.params.args.map((a) => a.value ?? a.description ?? a.type).join(' '),
    })
  }
  if (msg.method === 'Log.entryAdded' && ['error', 'warning'].includes(msg.params.entry.level)) {
    const e = msg.params.entry
    problems.push({ route: currentRoute, kind: `log.${e.level}`, text: `${e.source}: ${e.text}` })
  }
})

await send('Page.enable')
await send('Runtime.enable')
await send('Log.enable')
await send('Network.enable')

async function evaluate(expression) {
  const r = await send('Runtime.evaluate', {
    expression,
    awaitPromise: true,
    returnByValue: true,
  })
  if (r.exceptionDetails) {
    throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text)
  }
  return r.result.value
}

async function goto(url) {
  const loaded = new Promise((res) => {
    const fn = (msg) => {
      if (msg.method === 'Page.loadEventFired') {
        listeners.delete(fn)
        res()
      }
    }
    listeners.add(fn)
  })
  await send('Page.navigate', { url })
  await Promise.race([loaded, sleep(8000)])
  await sleep(1400) // let the first poll round land
}

async function shot(name) {
  // Full-page capture: a clipped viewport hides the tail of long pages.
  const m = await send('Page.getLayoutMetrics')
  const size = m.cssContentSize ?? m.contentSize
  const height = Math.min(Math.ceil(size.height), 4000)
  const r = await send('Page.captureScreenshot', {
    format: 'png',
    captureBeyondViewport: true,
    clip: { x: 0, y: 0, width: Math.ceil(size.width), height, scale: 1 },
  })
  await writeFile(path.join(OUT, `${name}.png`), Buffer.from(r.data, 'base64'))
  return height
}

// --- login (fetch keeps the HttpOnly cookie inside the browser) ---
currentRoute = 'login'
await goto(`${BASE}/login`)
await shot('00-login')
const loginResult = await evaluate(`
  fetch('/api/v1/auth/login', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    credentials: 'include',
    body: JSON.stringify({ username: ${JSON.stringify(USER)}, password: ${JSON.stringify(PASS)} }),
  }).then(async (r) => r.status + ' ' + (await r.text()).slice(0, 120))
`)
console.log('login:', loginResult)

const routes = [
  ['/', '01-home'],
  ['/nodes', '02-nodes'],
  ['/rules', '03-rules'],
  ['/system', '04-system'],
]

const layout = []
for (const [route, name] of routes) {
  currentRoute = route
  const before = problems.length
  await goto(`${BASE}${route}`)
  await shot(name)
  // Detect overflow / invisible text: elements wider than the viewport.
  const metrics = await evaluate(`
    (() => {
      const de = document.documentElement;
      const overflow = [...document.querySelectorAll('body *')]
        .filter((el) => el.scrollWidth > de.clientWidth + 2 && getComputedStyle(el).position !== 'fixed')
        .slice(0, 5)
        .map((el) => el.tagName.toLowerCase() + '.' + (el.className || '').toString().split(' ')[0]);
      return {
        path: location.pathname + location.search,
        docWidth: de.scrollWidth,
        viewWidth: de.clientWidth,
        overflow,
        text: document.body.innerText.slice(0, 90).replace(/\\s+/g, ' '),
      };
    })()
  `)
  layout.push({ ...metrics, newProblems: problems.length - before })
}

console.log('\n--- pages ---')
for (const m of layout) {
  const bad = m.docWidth > m.viewWidth + 2 ? ` OVERFLOW ${m.docWidth}>${m.viewWidth}` : ''
  const errs = m.newProblems ? ` errors=${m.newProblems}` : ''
  console.log(`${m.path.padEnd(26)} ${bad}${errs} | ${m.text.slice(0, 60)}`)
  if (m.overflow.length) console.log(`   wide: ${m.overflow.join(', ')}`)
}

console.log('\n--- problems ---')
if (problems.length === 0) console.log('none')
for (const p of problems) console.log(`[${p.route}] ${p.kind}: ${p.text.slice(0, 400)}`)

ws.close()

// `chrome.kill()` only reaps the launcher; headless Chrome spawns a tree of
// renderer/GPU children that survive. Ask the browser to shut itself down
// through its own CDP endpoint instead.
async function closeBrowser() {
  try {
    const bws = new WebSocket(version.webSocketDebuggerUrl)
    await new Promise((res, rej) => {
      bws.addEventListener('open', res, { once: true })
      bws.addEventListener('error', rej, { once: true })
    })
    bws.send(JSON.stringify({ id: 1, method: 'Browser.close' }))
    await sleep(600)
    bws.close()
  } catch {
    /* fall through to the hard kill */
  }
  chrome.kill()
}

await closeBrowser()
await sleep(500)
// The sandbox's delete shim may refuse to trash the profile dir; that is
// cosmetic and must not fail the audit.
await rm(profile, { recursive: true, force: true }).catch(() => {})
console.log(`\nscreenshots -> ${OUT}`)
