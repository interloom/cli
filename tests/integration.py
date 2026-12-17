"""Exercise the built CLI and MCP transports against a local HTTP server."""
import json
import re
import subprocess
import sys
import threading
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory


class API(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        body = self.rfile.read(int(self.headers.get('Content-Length', 0)))
        requests.append((self.command, self.path, self.headers.get('Authorization'),
                         self.headers.get('Idempotency-Key'), body))
        if self.path.startswith(('/307/', '/308/')):
            self.send_response(int(self.path[1:4]))
            self.send_header('Location', self.path[4:])
            self.end_headers()
            return
        if self.path.endswith('/cases/parallel'):
            parallel.wait(timeout=5)
        self.send_response(204 if self.command == 'DELETE' else status)
        self.end_headers()
        if self.command == 'DELETE':
            return
        if 'cursor=stall' in self.path:
            self.wfile.write(b'{"data":[')
            stalled.set()
            self.connection.settimeout(6)
            try:
                if not self.connection.recv(1):
                    disconnected.set()
            except ConnectionResetError:
                disconnected.set()
        elif 'cursor=first-page' in self.path:
            self.wfile.write(b'{"data":[],"has_more":true,"next_cursor":"stall"}')
        elif self.path == '/signed':
            self.wfile.write(b'\x00\xff\n')
        elif status >= 400:
            self.wfile.write(b'not JSON' if status == 500 else b'{"error":{"message":"bad"}}')
        else:
            self.wfile.write(json.dumps(dict(organization=dict(slug='org'),
                data=[{'n': 18446744073709551617}], has_more='cursor=next' not in self.path,
                next_cursor='next', download_url=base + '/signed')).encode())

    do_POST = do_DELETE = do_PATCH = do_GET


def cli(*args, exit_code=0, **overrides):
    requests.clear()
    p = subprocess.run([binary, *args], env={**env, **overrides}, input=b'',
                       capture_output=True, timeout=5)
    assert p.returncode == exit_code, (args, p)
    if exit_code:
        assert not p.stdout
        return json.loads(p.stderr)['error']
    return p.stdout


def test_cli(root):
    global status
    for shell in ('bash', 'fish', 'powershell', 'zsh'):
        for flags in ([], ['--no-descriptions']):
            script = cli('completion', shell, *flags)
            assert b'cases' in script and b'limit' in script and not re.search(rb'\btui\b', script)
            if shell != 'bash':
                assert (b'List cases' in script) == (not flags)
    assert 'npm install -g @interloom/cli@0.34.0' in cli('tui', exit_code=1)['message']
    for cmd in ('cases list --limit bad', 'databases list', 'cases get', 'cases list --unknown'):
        assert cli(*cmd.split(), exit_code=1)['message'] and not requests
    for limit in ('08', '010'):
        cli('cases', 'list', '--limit', limit)
        assert f'limit={int(limit)}' in requests[0][1]
    assert json.loads(cli('cases', 'delete', 'test\v')) == {'id': 'test\v', 'deleted': True}
    assert json.loads(cli('cases', 'list', '--all')) == {'data': [{'n': 18446744073709551617}] * 2}
    assert len(requests) == 2 and 'cursor=next' in requests[1][1]
    raw = '{ "title": "a & b" }\n'
    cli('cases', 'create', '--data', raw)
    assert requests[0][-1] == raw.encode()
    cli('notes', 'create', '--title', 'hello', '--tags', '"a,b",c', '--tags', 'end')
    assert json.loads(requests[0][-1])['tags'] == ['a,b', 'c', 'end']
    path = root / 'a&b'
    cli('files', 'download', 'a&b', '--out', str(path))
    assert path.read_bytes() == b'\x00\xff\n' and requests[-1][2] is None
    for status, code in [(400, 5), (401, 3), (403, 3), (404, 4), (409, 1), (422, 5), (500, 1)]:
        assert cli('cases', 'get', 'id', exit_code=code)['message']
    status = 200
    for redirect in (307, 308):
        for cmd in ('cases create --title x --idempotency-key retry', 'cases update z --title y', 'cases delete z'):
            cli(*cmd.split(), INTERLOOM_BASE_URL=f'{base}/{redirect}')
            first, second = requests
            assert first[0] == second[0] and first[2:] == second[2:]
            if first[0] == 'POST':
                assert second[3] == 'retry' and json.loads(second[4]) == {'title': 'x'}
    cli('cases', 'get', 'a', HTTP_PROXY=base, HTTPS_PROXY='http://127.0.0.1:1',
        INTERLOOM_BASE_URL='http://api.test', NO_PROXY='api.test:8080')
    assert requests[0][1] == 'http://api.test/api/v1/public/cases/a'
    cli('cases', 'get', 'a', HTTP_PROXY=base)
    assert requests[0][1] == '/api/v1/public/cases/a'
    login = json.loads(cli('auth', 'login', base))
    assert login['organization_slug'] == 'org'
    assert b'api_key' not in cli('config', 'list')
    assert json.loads(cli('auth', 'status', INTERLOOM_API_KEY='', INTERLOOM_BASE_URL=''))['status'] == 'ok'
    assert all(p.stat().st_mode & 0o777 == 0o600 for p in (root / 'interloom').glob('*.json'))


def rpc(method, params, number=None):
    msg = dict(jsonrpc='2.0', method=method, params=params)
    if number is not None:
        msg['id'] = number
    return json.dumps(msg)


init = dict(protocolVersion='2025-06-18', capabilities={}, clientInfo=dict(name='test', version='1'))


def test_stdio():
    with subprocess.Popen([binary, 'mcp'], env=env, text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as p:
        def send(*args):
            print(rpc(*args), file=p.stdin, flush=True)

        def receive():
            return json.loads(p.stdout.readline())

        send('initialize', init, 1)
        assert 'tools' in receive()['result']['capabilities']
        send('notifications/initialized', {})
        send('tools/list', {}, 2)
        tools = receive()['result']['tools']
        assert len({t['name'] for t in tools}) == len(tools)
        for n in (3, 4):
            send('tools/call', dict(name='cases_get', arguments=dict(id='parallel')), n)
        replies = [receive(), receive()]
        assert {r['id'] for r in replies} == {3, 4}
        assert all(not r['result'].get('isError') for r in replies)
        send('tools/call', dict(name='cases_list', arguments=dict(all=True, cursor='first-page')), 5)
        assert stalled.wait(5), 'list did not reach the API'
        send('notifications/cancelled', dict(requestId=5))
        assert disconnected.wait(5), 'cancelled request still holds the connection'
        send('tools/call', dict(name='users_me', arguments={}), 6)
        reply = receive()
        if reply['id'] == 5:
            reply = receive()
        assert reply['id'] == 6 and not reply['result'].get('isError')
        p.stdin.close()
        assert p.wait(timeout=5) == 0


def test_http():
    p = subprocess.Popen([binary, 'mcp', '--http', '--addr', '127.0.0.1:0', '--endpoint', 'custom'],
                         env=env, stderr=subprocess.PIPE, text=True)
    try:
        host = re.search('http://([^/]+)/custom', p.stderr.readline())[1]
        headers = {'Content-Type': 'application/json', 'Accept': 'application/json, text/event-stream'}
        conn = HTTPConnection(host, timeout=5)
        conn.request('POST', '/custom', rpc('initialize', init, 1), headers)
        response = conn.getresponse()
        headers['Mcp-Session-Id'] = response.getheader('Mcp-Session-Id')
        assert response.status == 200 and headers['Mcp-Session-Id']
        response.read()
        conn.request('POST', '/custom', rpc('notifications/initialized', {}), headers)
        response = conn.getresponse()
        assert response.status == 202 and not response.read()
        stream = HTTPConnection(host, timeout=5)
        stream.request('GET', '/custom', headers=headers)
        events = stream.getresponse()
        assert events.status == 200 and events.getheader('Content-Type').startswith('text/event-stream')
        conn.request('DELETE', '/custom', headers=headers)
        response = conn.getresponse()
        assert response.status in (202, 204) and not response.read()
        events.read()
        assert events.isclosed(), 'session deletion left the event stream open'
        stream.close()
        conn.close()
    finally:
        p.terminate()
        assert p.wait(timeout=5) == 0


binary, = sys.argv[1:]
requests = []
parallel = threading.Barrier(2)
stalled = threading.Event()
disconnected = threading.Event()
status = 200
with TemporaryDirectory() as directory, ThreadingHTTPServer(('127.0.0.1', 0), API) as server:
    base = f'http://127.0.0.1:{server.server_port}'
    env = dict(INTERLOOM_BASE_URL=base, INTERLOOM_API_KEY='test', XDG_CONFIG_HOME=directory)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        test_cli(Path(directory))
        test_stdio()
        test_http()
    finally:
        server.shutdown()
