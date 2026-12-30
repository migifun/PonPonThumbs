// UI check in a browser: clicks, large view, capture-time text. No Tauri, no
// real files: mock.js stands in for the backend. Needs Google Chrome.
//
//   npm run build && node scripts/uicheck/run.mjs [dist folder]
//
// CHROME=/path/to/chrome to use another browser binary.
import { createServer } from 'node:http'
import { readFileSync, existsSync } from 'node:fs'
import { join, extname, dirname } from 'node:path'
import { execFile } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { tmpdir } from 'node:os'
import { runMouse } from './mouse.mjs'

const here = dirname(fileURLToPath(import.meta.url))
const dist = process.argv[2] || join(here, '../../dist')
const chrome =
  process.env.CHROME ||
  [
    '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
    'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
    'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
    '/usr/bin/google-chrome',
    '/usr/bin/chromium',
  ].find(existsSync)
if (!chrome) {
  console.log('Chrome not found (set CHROME)')
  // In CI a missing browser must not pass silently.
  process.exit(process.env.CI ? 1 : 0)
}
// A small valid PNG for every picture URL.
const png = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAQAAAADCAIAAAA7ljmRAAAAFklEQVR4nGP8z8Dwn4EIwESMIlI0AQAm3gMDQq3sGwAAAABJRU5ErkJggg==',
  'base64',
)
// ...and a portrait one (3:4) for files named "tall".
const tallPng = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAMAAAAECAIAAADETxJQAAAAEElEQVR4nGMISCiAIAa8LAAMtw2B2S3uTQAAAABJRU5ErkJggg==', 'base64')
const types = { '.js': 'text/javascript', '.css': 'text/css', '.html': 'text/html', '.png': 'image/png' }
const server = createServer((req, res) => {
  const url = new URL(req.url, 'http://x')
  if (url.pathname.startsWith('/img/')) {
    // (a picture asked for with the number of a folder session that is over: refused, as the backend does)
    const now = /^\/img\/view\/s(\d+)\//.exec(url.pathname)
    if (now && url.searchParams.get('g') !== now[1]) {
      res.writeHead(404)
      return res.end()
    }
    const name = decodeURIComponent(url.pathname)
    const send = () => {
      res.writeHead(200, { 'Content-Type': 'image/png' })
      res.end(name.includes('tall') ? tallPng : png)
    }
    // (see pictures.mjs)
    if (now && name.includes('/picbad')) {
      res.writeHead(415)
      return res.end()
    }
    const slow = now && /\/pic(\d+)\//.exec(name)
    return slow ? void setTimeout(send, Number(slow[1])) : send()
  }
  const mocks = { '/uicheck-mock.js': 'mock.js', '/uicheck-chain.js': 'chain.js', '/uicheck-review.js': 'review.js' }
  if (mocks[url.pathname]) {
    res.writeHead(200, { 'Content-Type': 'text/javascript' })
    return res.end(readFileSync(join(here, mocks[url.pathname])))
  }
  const f = join(dist, url.pathname === '/' ? 'index.html' : url.pathname)
  if (!existsSync(f)) {
    res.writeHead(404)
    return res.end()
  }
  let body = readFileSync(f)
  if (f.endsWith('index.html')) {
    const mock = url.searchParams.has('chain') ? '/uicheck-chain.js' : url.searchParams.has('review') ? '/uicheck-review.js' : '/uicheck-mock.js'
    body = body.toString().replace('<script type="module"', `<script src="${mock}"></script>\n<script type="module"`)
  }
  res.writeHead(200, { 'Content-Type': types[extname(f)] || 'application/octet-stream' })
  res.end(body)
})
// One page load in headless Chrome; the results the mock left in the page.
function runPage(port, query, profile) {
  const args = [
    '--headless=new',
    '--disable-gpu',
    `--user-data-dir=${profile}`,
    '--window-size=1200,800',
    '--virtual-time-budget=90000',
    '--dump-dom',
    `http://127.0.0.1:${port}/${query}`,
  ]
  return new Promise((resolve) => {
    execFile(chrome, args, { maxBuffer: 1 << 24 }, (err, stdout) => {
      const m = /data-result="([^"]*)"/.exec(stdout)
      if (!m) return resolve([{ name: `page ${query || '/'}`, ok: false, detail: 'no result ' + (err ? String(err) : '') }])
      resolve(JSON.parse(m[1].replace(/&quot;/g, '"').replace(/&amp;/g, '&').replace(/&lt;/g, '<').replace(/&gt;/g, '>')))
    })
  })
}

server.listen(0, '127.0.0.1', async () => {
  const port = server.address().port
  const base = join(tmpdir(), 'ppt-uicheck-' + process.pid)
  // The main run, and next to it the app opened twice in one profile (closed and
  // opened again), and the checks with real mouse input (mouse.mjs).
  const [main, chain, reopen, mouse] = await Promise.all([
    runPage(port, '', base + '-main'),
    runPage(port, '?chain=1', base + '-chain'),
    (async () => [...(await runPage(port, '?reopen=1', base + '-reopen')), ...(await runPage(port, '?reopen=2', base + '-reopen'))])(),
    process.env.UICHECK_ONLY === 'dump' ? [] : runMouse(chrome, port, base),
  ])
  const quiet = process.env.UICHECK_ONLY === 'dump' ? [] : await runMouse(chrome, port, base, 'alone')
  server.close()
  const results = [...main, ...chain, ...reopen, ...mouse, ...quiet]
  let failed = 0
  for (const r of results) {
    if (!r.ok) failed++
    console.log(`${r.ok ? 'ok  ' : 'FAIL'} ${r.name}${r.ok ? '' : '  — ' + r.detail}`)
  }
  console.log(`${results.length - failed} passed, ${failed} failed`)
  process.exit(failed ? 1 : 0)
})
