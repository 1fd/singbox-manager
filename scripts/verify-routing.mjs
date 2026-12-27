// Verify that the compiled sing-box route sends traffic where the configured
// rules say it should. Reads the live compiled config from the panel, loads
// the local source rule-sets it references and evaluates route.rules in order
// (same order sing-box uses) for sample domains / IPs.
//
// Usage (panel running):
//   node scripts/verify-routing.mjs [baseUrl]
// Env:
//   SB_ADMIN_PASSWORD  panel password (default: password)
//   SB_MOCKFS          mock filesystem root for resolving rule-set paths
//                      (default: data/mockfs, used when the compiled path does
//                      not exist on this machine)
import { existsSync, readFileSync } from 'node:fs'
import path from 'node:path'

const args = process.argv.slice(2)
const BASE =
  args.find((a) => a.startsWith('http')) ?? process.env.SB_BASE ?? 'http://127.0.0.1:8080'
const PASS = process.env.SB_ADMIN_PASSWORD ?? 'password'
const MOCKFS = process.env.SB_MOCKFS ?? 'data/mockfs'

let cookie = ''
async function login() {
  const r = await fetch(`${BASE}/api/v1/auth/login`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username: 'admin', password: PASS }),
  })
  if (!r.ok) throw new Error(`login failed: HTTP ${r.status}`)
  const list = r.headers.getSetCookie ? r.headers.getSetCookie() : [r.headers.get('set-cookie') || '']
  cookie = list.map((x) => x.split(';')[0]).filter(Boolean).join('; ')
}
async function api(pathname) {
  const r = await fetch(BASE + pathname, { headers: { Cookie: cookie } })
  const text = await r.text()
  if (!r.ok) throw new Error(`GET ${pathname}: HTTP ${r.status} ${text.slice(0, 160)}`)
  return text ? JSON.parse(text) : null
}

/* ------------------------------ rule-set data ----------------------------- */

function resolveLocal(compiledPath) {
  const candidates = [
    compiledPath,
    path.join(MOCKFS, compiledPath.replace(/^[A-Za-z]:/, '').replace(/^\/+/, '')),
    path.join(MOCKFS, path.basename(compiledPath)),
  ]
  return candidates.find((p) => existsSync(p)) ?? ''
}

/** Load source (JSON) rule-sets; binary .srs cannot be parsed here. */
function loadRuleSets(defs) {
  const out = new Map()
  for (const d of defs ?? []) {
    const tag = d.tag
    const format = d.format ?? (String(d.path || '').endsWith('.srs') ? 'binary' : 'source')
    const local = resolveLocal(d.path || '')
    if (format !== 'source' || !local) {
      out.set(tag, { tag, parsed: false, reason: format === 'binary' ? 'binary .srs' : '文件不存在' })
      continue
    }
    try {
      const doc = JSON.parse(readFileSync(local, 'utf8'))
      const entries = { domain: [], domain_suffix: [], domain_keyword: [], domain_regex: [], ip_cidr: [] }
      for (const r of doc.rules ?? []) {
        for (const k of Object.keys(entries)) {
          if (Array.isArray(r[k])) entries[k].push(...r[k])
        }
      }
      out.set(tag, { tag, parsed: true, file: local, entries })
    } catch (e) {
      out.set(tag, { tag, parsed: false, reason: `解析失败：${e.message}` })
    }
  }
  return out
}

/* -------------------------------- matching -------------------------------- */

function ipToBigInt(ip) {
  if (!/^\d{1,3}(\.\d{1,3}){3}$/.test(ip)) return null
  const parts = ip.split('.').map(Number)
  if (parts.some((p) => p > 255)) return null
  return parts.reduce((acc, p) => (acc << 8n) + BigInt(p), 0n)
}

function cidrMatch(ip, cidr) {
  const [addr, prefixRaw] = String(cidr).split('/')
  const prefix = prefixRaw === undefined ? 32 : Number(prefixRaw)
  const a = ipToBigInt(ip)
  const b = ipToBigInt(addr)
  if (a === null || b === null || !Number.isInteger(prefix) || prefix < 0 || prefix > 32) return false
  if (prefix === 0) return true
  const shift = BigInt(32 - prefix)
  return a >> shift === b >> shift
}

function isPrivateIp(ip) {
  const n = ipToBigInt(ip)
  if (n === null) return false
  const inRange = (base, bits) => {
    const b = ipToBigInt(base)
    return n >> BigInt(32 - bits) === b >> BigInt(32 - bits)
  }
  return (
    inRange('10.0.0.0', 8) ||
    inRange('172.16.0.0', 12) ||
    inRange('192.168.0.0', 16) ||
    inRange('127.0.0.0', 8) ||
    inRange('169.254.0.0', 16)
  )
}

function domainSuffixMatch(domain, suffix) {
  const d = domain.toLowerCase()
  const s = String(suffix).toLowerCase().replace(/^\./, '')
  return d === s || d.endsWith(`.${s}`)
}

function portMatch(spec, port) {
  if (port === undefined || port === null) return false
  const s = String(spec)
  if (s.includes(':') || s.includes('-')) {
    const [a, b] = s.split(/[:-]/)
    const lo = a === '' ? 0 : Number(a)
    const hi = b === '' ? 65535 : Number(b)
    return port >= lo && port <= hi
  }
  return Number(s) === port
}

function entriesMatch(entries, target) {
  const domain = target.domain?.toLowerCase()
  const ip = target.ip
  const port = target.port
  if (domain) {
    if (entries.domain.some((x) => x.toLowerCase() === domain)) return true
    if (entries.domain_suffix.some((x) => domainSuffixMatch(domain, x))) return true
    if (entries.domain_keyword.some((x) => domain.includes(String(x).toLowerCase()))) return true
    if (entries.domain_regex.some((x) => new RegExp(x, 'i').test(domain))) return true
  }
  if (ip) {
    if (entries.ip_cidr.some((x) => cidrMatch(ip, x))) return true
  }
  if (port !== undefined) {
    // Rule-set ports are rare in the presets; support them when present.
    if (Array.isArray(entries.port) && entries.port.includes(port)) return true
    if (Array.isArray(entries.port_range) && entries.port_range.some((x) => portMatch(x, port))) return true
  }
  return false
}

/**
 * Evaluate one compiled route rule against a target.
 * Returns { match: true|false|'uncertain', uncertainTag? }.
 */
function matchRule(rule, target, ruleSets) {
  if (rule.action === 'sniff' || rule.action === 'hijack-dns') return { skip: true }
  let matched = true
  let uncertainTag = ''
  const and = (cond) => {
    if (matched === false || uncertainTag) return
    if (cond === 'uncertain') uncertainTag = '?'
    else if (!cond) matched = false
  }

  if (Array.isArray(rule.domain)) {
    and(target.domain ? rule.domain.some((x) => x.toLowerCase() === target.domain.toLowerCase()) : false)
  }
  if (Array.isArray(rule.domain_suffix)) {
    and(target.domain ? rule.domain_suffix.some((x) => domainSuffixMatch(target.domain, x)) : false)
  }
  if (Array.isArray(rule.domain_keyword)) {
    and(target.domain ? rule.domain_keyword.some((x) => target.domain.toLowerCase().includes(String(x).toLowerCase())) : false)
  }
  if (Array.isArray(rule.domain_regex)) {
    and(target.domain ? rule.domain_regex.some((x) => new RegExp(x, 'i').test(target.domain)) : false)
  }
  if (rule.ip_is_private === true) {
    and(target.ip ? isPrivateIp(target.ip) : false)
  }
  if (Array.isArray(rule.ip_cidr)) {
    and(target.ip ? rule.ip_cidr.some((x) => cidrMatch(target.ip, x)) : false)
  }
  if (rule.port !== undefined) {
    const list = Array.isArray(rule.port) ? rule.port : [rule.port]
    and(target.port !== undefined ? list.some((p) => portMatch(p, target.port)) : false)
  }
  if (Array.isArray(rule.port_range)) {
    and(target.port !== undefined ? rule.port_range.some((p) => portMatch(p, target.port)) : false)
  }
  if (rule.network) {
    const nets = Array.isArray(rule.network) ? rule.network : [rule.network]
    and(target.network ? nets.includes(target.network) : false)
  }
  if (Array.isArray(rule.rule_set)) {
    let parsedMatch = false
    for (const tag of rule.rule_set) {
      const rs = ruleSets.get(tag)
      if (!rs) {
        uncertainTag = tag
        continue
      }
      if (!rs.parsed) {
        uncertainTag = tag
        continue
      }
      if (entriesMatch(rs.entries, target)) {
        parsedMatch = true
        break
      }
    }
    if (parsedMatch) {
      // A parsed set matched: this condition is satisfied even if another
      // referenced set was unparseable.
      uncertainTag = ''
    } else if (matched !== false) {
      if (uncertainTag) matched = 'uncertain'
      else matched = false
    }
  }

  if (matched === 'uncertain') {
    return { match: 'uncertain', uncertainTag }
  }
  if (rule.invert) matched = !matched
  return { match: matched, uncertainTag }
}

/** Follow route.rules in order; returns the outbound / action sing-box picks. */
function evaluate(route, target, ruleSets) {
  const rules = route.rules ?? []
  for (let i = 0; i < rules.length; i++) {
    const rule = rules[i]
    const res = matchRule(rule, target, ruleSets)
    if (res.skip) continue
    if (res.match === 'uncertain') {
      return { outcome: `未确定（规则 #${i + 1} 引用未解析规则集 ${res.uncertainTag}）`, index: i, rule }
    }
    if (res.match) {
      if (rule.action === 'reject') return { outcome: 'REJECT', index: i, rule }
      const out = rule.outbound ?? route.final ?? 'direct'
      return { outcome: out, index: i, rule }
    }
  }
  return { outcome: route.final ?? 'direct', index: -1, rule: null }
}

function summarizeRule(rule) {
  const parts = []
  for (const k of ['domain', 'domain_suffix', 'domain_keyword', 'domain_regex', 'ip_cidr', 'ip_is_private', 'port', 'port_range', 'network', 'rule_set', 'invert']) {
    if (rule[k] !== undefined) {
      const v = Array.isArray(rule[k]) ? rule[k].slice(0, 3).join(', ') + (rule[k].length > 3 ? `…(${rule[k].length})` : '') : String(rule[k])
      parts.push(`${k}=${v}`)
    }
  }
  if (rule.action && rule.action !== 'route') parts.push(`action=${rule.action}`)
  return parts.join(' ') || '(无条件)'
}

/* ---------------------------------- main ---------------------------------- */

await login()
const compiled = await api('/api/v1/policy/compiled')
const cfg = compiled.config ?? compiled
const route = cfg.route ?? {}
const ruleSets = loadRuleSets(route.rule_set)

console.log(`\n编译配置 route.final = ${route.final}`)
console.log(`规则集 ${ruleSets.size} 个：`)
for (const rs of ruleSets.values()) {
  console.log(`  - ${rs.tag}: ${rs.parsed ? `可解析（${Object.values(rs.entries).reduce((a, b) => a + b.length, 0)} 条）` : `跳过（${rs.reason}）`}`)
}

console.log('\n路由规则（按命中顺序）：')
;(route.rules ?? []).forEach((r, i) => {
  const out = r.action === 'reject' ? 'REJECT' : r.outbound ?? route.final
  console.log(`  #${String(i + 1).padStart(2, '0')} ${summarizeRule(r)} → ${out}`)
})

// Build test targets from the parseable rule-sets that a rule actually
// references, plus LAN and fallback samples.
const cases = []
const referenced = new Set()
for (const rule of route.rules ?? []) {
  if (!Array.isArray(rule.rule_set)) continue
  for (const tag of rule.rule_set) {
    const rs = ruleSets.get(tag)
    if (!rs?.parsed || referenced.has(tag)) continue
    referenced.add(tag)
    const e = rs.entries
    const sample = e.domain_suffix[0] ?? e.domain[0] ?? e.ip_cidr[0] ?? e.domain_keyword[0]
    if (!sample) continue
    const isIp = e.ip_cidr.includes(sample) && !e.domain_suffix.includes(sample) && !e.domain.includes(sample)
    const out = rule.action === 'reject' ? 'REJECT' : rule.outbound ?? route.final ?? 'direct'
    cases.push({
      name: `规则集 ${tag}`,
      target: isIp ? `IP ${sample}` : `域名 ${sample}`,
      input: isIp ? { ip: String(sample).split('/')[0], port: 443, network: 'tcp' } : { domain: sample, port: 443, network: 'tcp' },
      expected: out,
    })
  }
}
cases.push({
  name: '局域网私有地址',
  target: 'IP 192.168.1.10',
  input: { ip: '192.168.1.10', port: 443, network: 'tcp' },
  expected: 'direct',
})

let pass = 0
let fail = 0
console.log('\n命中验证：')
for (const c of cases) {
  const res = evaluate(route, c.input, ruleSets)
  const ok = res.outcome === c.expected
  if (ok) pass++
  else fail++
  console.log(
    `  ${ok ? 'PASS' : 'FAIL'}  ${c.name.padEnd(28)} ${c.target.padEnd(44)} 期望 ${String(c.expected).padEnd(10)} 实际 ${res.outcome}` +
      (res.index >= 0 ? `  (规则 #${res.index + 1})` : '  (route.final)'),
  )
}
console.log(`\n结果：${pass} 通过，${fail} 失败（共 ${cases.length} 项）`)
if (fail > 0) process.exitCode = 1
