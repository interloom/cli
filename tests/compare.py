"""Run against the stripped v0.34.0 Go CLI and a local Rust build. No live API."""
import json
import re
import subprocess
import sys
import tempfile
import threading
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class API(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path.endswith('/cases/parallel'):
            parallel.wait(timeout=5)
        mime = self.headers.get('Content-Type', '')
        data = self.rfile.read(int(self.headers.get('Content-Length', 0)))
        if self.headers.get('Transfer-Encoding') == 'chunked':
            while size := int(self.rfile.readline(), 16):
                data += self.rfile.read(size)
                self.rfile.readline()
            self.rfile.readline()
        if 'boundary=' in mime:
            mime, boundary = mime.split('; boundary=')
            data = sorted(data.split(boundary.encode()))
        elif testing_mcp and mime == 'application/json' and data:
            # MCP SDKs can reserialize object arguments. Keep CLI byte checks strict.
            data = json.loads(data)
        requests.append((self.command, self.path, self.headers.get('Authorization'),
                         self.headers.get('Idempotency-Key'), mime, data))
        if self.path.startswith(('/307/', '/308/')):
            self.send_response(int(self.path[1:4]))
            self.send_header('Location', self.path[4:])
            self.end_headers()
            return
        code = 204 if self.command == 'DELETE' else status
        self.send_response(code)
        self.end_headers()
        if code == 204:
            return
        if self.path == '/signed':
            self.wfile.write(b'\x00\xff\n')
        elif code >= 400:
            self.wfile.write(b'not JSON' if code == 500 else b'{"error":{"message":"bad"}}')
        else:
            self.wfile.write(json.dumps(dict(organization=dict(slug='org'), data=[{'n': 2}],
                has_more='cursor=next' not in self.path, next_cursor='next',
                download_url=base+'/signed')).encode())

    do_POST = do_PUT = do_DELETE = do_PATCH = do_GET


requests = []
testing_mcp = False
parallel = threading.Barrier(2)
status = 200
server = ThreadingHTTPServer(('127.0.0.1', 0), API)
threading.Thread(target=server.serve_forever, daemon=True).start()
base = 'http://127.0.0.1:' + str(server.server_port)
bins = sys.argv[1:]
assert len(bins) == 2, 'usage: python3 tests/compare.py GO_BINARY RUST_BINARY'
temp = tempfile.TemporaryDirectory()
root = Path(temp.name)
audio = root / 'test.wav'
audio.write_bytes(b'\x00\xff\n')
envs = [dict(INTERLOOM_API_KEY='fixture', INTERLOOM_BASE_URL=base,
             XDG_CONFIG_HOME=str(root / str(i))) for i in range(2)]
failures = []
count = 0


def compare(label, invoke):
    global count
    results = []
    for i in range(2):
        requests.clear()
        results.append((invoke(i), requests.copy()))
    count += 1
    if results[0] != results[1]:
        failures.append(label)
        print(label, *(str(r)[:600] for r in results), sep='\n')
    return results[0][0]


def cli(args, **env):
    def run(i):
        p = subprocess.run([bins[i], *args], env={**envs[i], **env}, input=b'{"x":1}',
                           capture_output=True, timeout=5)
        out = p.stdout
        if i == 0 and args == ['--help']:
            out = re.sub(rb'^  tui +Browse .*\n', b'', out, flags=re.M)
        return p.returncode, out, p.stderr
    result = compare(args, run)
    if args[:2] == ['auth', 'login']:
        def configs(i):
            directory = root / str(i) / 'interloom'
            return {p.name: (p.stat().st_mode & 0o777, p.read_bytes()) for p in directory.glob('*.json')}
        compare('saved config contents and permissions', configs)
    return result


def commands(path):
    # Discover commands and flag types from Go, independently of the Rust catalog.
    _, out, _ = cli(path + ['--help'])
    help_text = out.decode()
    if 'Available Commands:\n' in help_text:
        children = help_text.split('Available Commands:\n')[1].split('\n\n')[0]
        for line in children.splitlines():
            yield from commands(path + [line.split()[0]])
    usage = help_text.split('Usage:\n')[1].splitlines()[0]
    if '[command]' not in usage and path[0] not in ('help', 'auth', 'config', 'mcp'):
        local = help_text.split('\nFlags:\n')[1].split('\n\n')[0]
        flags = dict(re.findall(r'--([\w-]+) (\w*)', local))
        yield path, usage.count('<'), flags


for path, arity, flags in commands([]):
    name = ' '.join(path)
    args = path + ['a/b &+', 'other'][:arity]
    cli(path + ['--unknown'])
    if arity:
        cli(path)
    if name.startswith('completion '):
        cli(args)
        continue
    if name in ('dictation transcribe', 'files upload', 'case-ingestions create'):
        args[-1] = str(audio)
    if 'data' in flags:
        cli(args + ['-d', '{"raw":1}'])
    for key, kind in flags.items():
        if key in ('help', 'data', 'file', 'out', 'content-type'):
            continue
        val = {'group-by':'model', 'limit':'2', 'recorded-seconds':'1.25'}.get(key, 'a &+b')
        if kind == 'strings':
            val = 'first,second'
        if not kind:
            val = 'true'
        args.append('--' + key + '=' + val)
    cli(args)

for shell in ('bash', 'fish', 'zsh', 'powershell'):
    cli(['completion', shell, '--no-descriptions'])
for limit in ('08', '010', '0x12', '999999999999999999999'):
    cli(['cases', 'list', '--limit', limit])
for tags in ('', 'a"', '"bad', '"a,b",c', '"a""b",c'):
    cli(['notes', 'create', '--title', 'hello', '--tags', tags, '--tags', 'end'])
cli(['__complete', 'cases', 'list', '-'])
cli(['__complete', 'cases', 'list', '--all', '--a'])
cli(['__completeNoDesc', 'cases', 'list', '--status', 'open', '--s'])
cli(['files', 'download', 'a&b', '--out', str(root / 'a&b')])
cli(['cases', 'create', '--file', '-'])
cli(['cases', 'create', '--file', str(audio)])
for cmd in ['cases list', 'cases list --limit bad', 'cases list --bad', 'cases get',
            'databases list', 'databases list --space-id s', 'cases list --all --status open --status started',
            'spaces usage breakdowns x', 'config current', 'config list', 'config use missing',
            'auth login '+base, 'config current', 'config list', 'auth status',
            'config use 127.0.0.1-'+str(server.server_port)+'-org',
            'config delete 127.0.0.1-'+str(server.server_port)+'-org',
            'mcp --addr x', 'mcp --http --addr 0.0.0.0:1234', 'notes create --body abc',
            'cases create --title x -d {}', 'threads messages create x --file-ids a,b']:
    cli(cmd.split())
for status in (400, 401, 403, 404, 409, 422, 500):
    cli(['cases', 'get', 'id'])
status = 200

for redirect in (307, 308):
    for cmd in ['cases create --title x --idempotency-key retry', 'cases update z --title y', 'cases delete z']:
        assert cli(cmd.split(), INTERLOOM_BASE_URL=f'{base}/{redirect}')[0] == 0
        assert len(requests) == 2
        first, second = requests
        assert first[0] == second[0] and first[2:] == second[2:]

assert cli(['cases', 'get', 'a'], HTTP_PROXY=base, HTTPS_PROXY='http://127.0.0.1:1',
           INTERLOOM_BASE_URL='http://api.test', NO_PROXY='api.test:8080')[0] == 0
assert requests[0][1] == 'http://api.test/api/v1/public/cases/a'
assert cli(['cases', 'get', 'a'], HTTP_PROXY=base)[0] == 0
assert requests[0][1] == '/api/v1/public/cases/a'

for args in (['tui'], ['tui', '-c', 'dev']):
    p = subprocess.run([bins[1], *args], env=envs[1], capture_output=True, timeout=5)
    assert p.returncode == 1 and not p.stdout
    notice = json.loads(p.stderr)['error']['message']
    assert 'TUI was removed' in notice and 'npm install -g @interloom/cli@0.34.0' in notice

testing_mcp = True
processes = [subprocess.Popen([exe, 'mcp'], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True, env=env) for exe, env in zip(bins, envs)]


def mcp_reply(method, msg):
    # Compare tool behavior across SDKs, including the negotiated version and tool schemas.
    result = msg.get('result', {})
    if method == 'initialize':
        capabilities = result['capabilities']
        assert 'tools' in capabilities
        capabilities.pop('logging', None)
        capabilities['tools'].pop('listChanged', None)
    elif method == 'tools/list':
        result.pop('ttlMs', None)
        result.pop('cacheScope', None)
    elif method == 'tools/call' and result.get('isError') is False:
        del result['isError']
    return msg


def rpc(method, params, label, notify=False):
    def run(i):
        p = processes[i]
        msg = dict(jsonrpc='2.0', method=method, params=params)
        if not notify:
            msg['id'] = count
        print(json.dumps(msg), file=p.stdin, flush=True)
        if not notify:
            return mcp_reply(method, json.loads(p.stdout.readline()))
    return compare(label, run)


rpc('initialize', dict(protocolVersion='2025-06-18', capabilities={},
    clientInfo=dict(name='test', version='1')), 'initialize')
rpc('notifications/initialized', {}, 'ready', True)
tools = rpc('tools/list', {}, 'list')['result']['tools']
for tool in tools:
    schema = tool['inputSchema']
    rpc('tools/call', dict(name=tool['name'], arguments={}), tool['name'] + ' empty')
    args = {}
    for key, spec in schema['properties'].items():
        if key == 'data' and key not in schema.get('required', []):
            continue
        args[key] = {'string':'abc', 'boolean':True, 'array':['x','y'], 'integer':2,
                     'number':1.25, 'object':{'raw':1}}[spec['type']]
        if key in ('path','manifest','audio'):
            args[key] = str(audio)
        if key == 'out':
            args[key] = str(root / 'download')
    rpc('tools/call', dict(name=tool['name'], arguments=args), tool['name'])

for status in (422, 500):
    reply = rpc('tools/call', dict(name='users_me', arguments={}), f'MCP API error {status}')
    assert reply['result']['isError']
status = 200


def concurrent_calls(i):
    # The API waits for both calls before it returns either response.
    p = processes[i]
    for request_id in (1001, 1002):
        msg = dict(jsonrpc='2.0', id=request_id, method='tools/call',
                   params=dict(name='cases_get', arguments=dict(id='parallel')))
        print(json.dumps(msg), file=p.stdin, flush=True)
    replies = [mcp_reply('tools/call', json.loads(p.stdout.readline())) for _ in range(2)]
    assert all(not r['result'].get('isError') for r in replies)
    return sorted(replies, key=lambda r: r['id'])


compare('parallel MCP calls', concurrent_calls)
for p in processes:
    p.stdin.close()
    assert p.wait(timeout=5) == 0


def http_session(i):
    p = subprocess.Popen([bins[i], 'mcp', '--http', '--addr', '127.0.0.1:0', '--endpoint', 'custom'],
                         env=envs[i], stderr=subprocess.PIPE, text=True)
    results = []
    try:
        host = re.search('http://([^/]+)/custom', p.stderr.readline())[1]
        headers = {'Content-Type':'application/json', 'Accept':'application/json, text/event-stream'}
        for n, (method, params) in enumerate([
                ('initialize', dict(protocolVersion='2025-06-18', capabilities={},
                                    clientInfo=dict(name='test', version='1'))),
                ('notifications/initialized', {}), ('tools/list', {}),
                ('tools/call', dict(name='users_me', arguments={})),
                ('tools/call', dict(name='cases_get', arguments={})),
                ('tools/call', dict(name='bad', arguments={})), ('delete', {})]):
            conn = HTTPConnection(host, timeout=5)
            req = dict(jsonrpc='2.0', method=method, params=params)
            if n != 1:
                req['id'] = n
            conn.request('DELETE' if method == 'delete' else 'POST', '/custom', json.dumps(req), headers)
            response = conn.getresponse()
            if n == 0:
                headers['Mcp-Session-Id'] = response.getheader('Mcp-Session-Id')
                assert headers['Mcp-Session-Id']
            body = response.read()
            if method == 'delete':
                assert response.status in (202, 204) and not body
                events.read()  # Deleting the session must also close its event stream.
            elif n == 1:
                assert response.status == 202 and not body
            else:
                assert response.status == 200
                if response.getheader('Content-Type').startswith('text/event-stream'):
                    # The SDK sends a retry event with empty data before the reply.
                    [body] = [line[5:].strip() for line in body.splitlines()
                              if line.startswith(b'data:') and line[5:].strip()]
                results.append(mcp_reply(method, json.loads(body)))
            conn.close()
            if n == 1:
                stream = HTTPConnection(host, timeout=5)
                stream.request('GET', '/custom', headers=headers)
                events = stream.getresponse()
                results.append((events.status, events.getheader('Content-Type')))
        events.close()
        stream.close()
    finally:
        p.terminate()
        results.append(p.wait(timeout=5))
    return results


compare('MCP HTTP session', http_session)
server.shutdown()
print(count, 'comparisons,', len(failures), 'differences:', failures)
sys.exit(bool(failures))
