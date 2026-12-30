// Isolated loopback-only HLS fixture for cold_start.py. No external fetches.
import { readFileSync } from 'node:fs'
import { createSecureServer } from 'node:http2'
import { performance } from 'node:perf_hooks'
const [certPath, keyPath, tsPath] = process.argv.slice(2)
const options = {cert: readFileSync(certPath), key: readFileSync(keyPath)}
const segment = readFileSync(tsPath)
if (segment.length <= 288768 || segment.length % 16) throw Error('Unexpected fixture length')
const master = Buffer.from('#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=650000,RESOLUTION=448x252\nvideo.m3u8\n')
const playlist = Buffer.from('#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:0\n' +
  '#EXT-X-KEY:METHOD=AES-128,URI="https://localhost:18771/key",IV=0x00000000000000000000000000000000\n' +
  Array.from({length:12}, (_,i) => `#EXTINF:6.0,\nhttps://localhost:18772/${i}.ts\n`).join(''))
let seq = 0
for (const port of [18770, 18771, 18772]) {
  const server = createSecureServer(options)
  server.on('session', s => {s.n = ++seq})
  server.on('stream', (stream, headers) => {
    const start = performance.now(), conn = stream.session.n
    const path = headers[':path'], method = headers[':method']
    stream.on('error', () => {})
    let data, delay
    if (method === 'HEAD' && path === '/') {
      stream.respond({':status': 204})
      stream.end()
      return
    } else if (method === 'GET' && port === 18770 && path === '/master.m3u8') {
      data = master; delay = 250
    } else if (method === 'GET' && port === 18770 && path === '/video.m3u8') {
      data = playlist; delay = 250
    } else if (method === 'GET' && port === 18771 && path === '/key') {
      data = Buffer.alloc(16); delay = 160
    } else if (method === 'GET' && port === 18772 && /^\/([0-9]|1[01])\.ts$/.test(path)) {
      data = segment; delay = 200
    } else {
      stream.respond({':status':404}); stream.end(); return
    }
    setTimeout(() => {
      if (stream.destroyed) return
      const actual = performance.now() - start
      console.log(JSON.stringify({at: Date.now(), conn, path, delay, actual: Math.round(actual)}))
      stream.respond({':status':200, 'content-length':data.length,'cache-control':'no-store',
        'content-type':data === segment ? 'video/mp2t' : port === 18771 ? 'application/octet-stream' : 'application/vnd.apple.mpegurl'})
      if (data !== segment) return stream.end(data)
      stream.write(data.subarray(0, 110000))
      setTimeout(() => {if (!stream.destroyed) stream.write(data.subarray(110000, 300000))}, 120)
      setTimeout(() => {if (!stream.destroyed) stream.end(data.subarray(300000))}, 240)
    }, delay)
  })
  server.listen(port,'127.0.0.1')
}
