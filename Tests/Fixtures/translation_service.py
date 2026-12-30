"""Local neural translator for isolated playback tests. No downloads or saved subtitles.

Pass one or more extracted Argos directories with a sentencepiece.model
and CTranslate2 model/. Install ctranslate2 and sentencepiece separately.
"""
import argparse
import json
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

import ctranslate2
import sentencepiece


class Translator:
    def __init__(self, root):
        info = json.loads((root / 'metadata.json').read_text())
        self.pair = (info['from_code'], info['to_code'])
        self.sp = sentencepiece.SentencePieceProcessor(model_file=str(root / 'sentencepiece.model'))
        self.engine = ctranslate2.Translator(str(root / 'model'), device='cpu',
                                             compute_type='int8', intra_threads=2, inter_threads=1)

    def __call__(self, text):
        tokens = self.sp.encode(text, out_type=str)
        if not tokens or len(tokens) > 256:
            raise ValueError()
        result = self.engine.translate_batch([tokens], beam_size=3, max_decoding_length=128)
        output = result[0].hypotheses[0]
        if len(output) >= 128:
            raise ValueError()
        return ''.join(output).replace('▁', ' ').strip()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        start = time.monotonic()
        try:
            length = int(self.headers.get('Content-Length', 0))
            if self.path != '/translate' or not 0 < length <= 16384:
                raise ValueError()
            data = json.loads(self.rfile.read(length))
            if set(data) != {'q', 'source', 'target', 'format'} or data['format'] != 'text':
                raise ValueError()
            translator = self.server.models[data['source'], data['target']]
            if not isinstance(data['q'], str) or len(data['q'].encode()) > 4096:
                raise ValueError()
            body = json.dumps({'translatedText': translator(data['q'])}).encode()
            print(*translator.pair, round((time.monotonic()-start)*1000), 'ms', flush=True)
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except (KeyError, ValueError, TypeError):
            self.send_error(400)
        except OSError:
            pass
        except RuntimeError:
            self.send_error(503)


class LocalServer(HTTPServer):
    request_queue_size = 1

    def get_request(self):
        sock, addr = super().get_request()
        sock.settimeout(4)
        return sock, addr


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('models', nargs='+', type=Path)
    parser.add_argument('--port', type=int, default=18773)
    args = parser.parse_args()
    with LocalServer(('127.0.0.1', args.port), Handler) as server:
        server.models = {t.pair: t for t in map(Translator, args.models)}
        print('Ready', list(server.models), flush=True)
        server.serve_forever()
