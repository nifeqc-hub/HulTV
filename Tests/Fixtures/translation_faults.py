"""One loopback run per simulator. No user input, credentials or audio."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Lock
from collections import Counter
import json
import time

expected = Counter({'401': 1, '403': 1, '456': 1, '429': 1, '503': 1, '500': 3,
                    'redirect': 1, 'oversize': 1, 'timeout': 1, 'ready': 1})
seen = Counter()
lock = Lock()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        with lock:
            seen['unexpected'] += 1
        self.send_error(400)

    def do_POST(self):
        size = int(self.headers.get('Content-Length', 0))
        if self.path != '/translate' or not 0 < size <= 4096:
            return self.do_GET()
        request = json.loads(self.rfile.read(size))
        name = request.get('q')
        if name not in expected or request != dict(q=name, source='en', target='zh', format='text'):
            return self.do_GET()
        with lock:
            seen[name] += 1
            if name == 'ready':
                print('PASS counts' if seen == expected else 'FAIL counts', flush=True)
        code = int(name) if name.isdecimal() else 307 if name == 'redirect' else 200
        if name == 'timeout':
            time.sleep(5)
        body = json.dumps({'translatedText': '就绪', 'extra': 'x' * (17000 if name == 'oversize' else 0)}).encode()
        try:
            self.send_response(code)
            if code == 307:
                self.send_header('Location', '/forbidden')
            if code in (429, 503):
                self.send_header('Retry-After', '30')
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except OSError:
            pass


if __name__ == '__main__':
    with ThreadingHTTPServer(('127.0.0.1', 18775), Handler) as server:
        server.serve_forever()
