"""The branch's server against the real Jira, through a proxy that lets writes reach only THKAN.

Run from this directory with KV_JIRA, JIRA_LOGIN, JIRA_BASE set. Prints what it sees; no secret.
"""
import http.server, json, os, re, shutil, sqlite3, subprocess, sys, threading, time, urllib.error, urllib.request
sys.path.insert(0, '.')
import trial as t

S = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
W = '/Users/bartlomiejzimny/Projects/team-hub-kanban-backlog'
DATA = S + '/data-real'
UPSTREAM = os.environ['JIRA_BASE'].rstrip('/')
BOARD = str(t.find_board())
writes, blocked = [], []


def safe(method, path, body):
    if method == 'POST' and path.split('?')[0] == '/rest/api/3/issue':
        project = json.loads(body or b'{}').get('fields', {}).get('project', {})
        return project.get('key') == 'THKAN' or str(project.get('id')) == t.state['project_id']
    keys = re.findall(rb'\b[A-Z][A-Z0-9]+-\d+\b', path.encode() + b' ' + (body or b''))
    if any(not key.startswith(b'THKAN-') for key in keys):
        return False
    board = re.search(r'/(?:board|backlog)/(\d+)', path)
    if board and board.group(1) != BOARD:
        return False
    return bool(keys or board) or 'search/approximate-count' in path


class Proxy(http.server.BaseHTTPRequestHandler):
    def go(self):
        size = int(self.headers.get('content-length') or 0)
        body = self.rfile.read(size) if size else None
        if self.command != 'GET':
            if not safe(self.command, self.path, body):
                blocked.append(f'{self.command} {self.path}')
                return self.answer(403, b'{"errorMessages":["blocked by the trial proxy"]}')
            if 'approximate-count' not in self.path:
                writes.append(f'{time.strftime("%H:%M:%S")} {self.command} {self.path.split("?")[0]} {(body or b"").decode()[:100]}')
        headers = {k: v for k, v in self.headers.items() if k.lower() not in ('host', 'content-length', 'connection', 'accept-encoding')}
        request = urllib.request.Request(UPSTREAM + self.path, data=body, method=self.command, headers=headers)
        try:
            reply = urllib.request.urlopen(request, timeout=60)
            status = reply.status
        except urllib.error.HTTPError as error:
            reply, status = error, error.code
        self.answer(status, reply.read(), reply.headers.get('content-type', 'application/json'))

    def answer(self, status, data, kind='application/json'):
        self.send_response(status)
        self.send_header('content-type', kind)
        self.send_header('content-length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = do_POST = do_PUT = do_DELETE = go

    def log_message(self, *_):
        pass


shutil.rmtree(DATA, ignore_errors=True)
os.makedirs(DATA)
threading.Thread(target=http.server.ThreadingHTTPServer(('127.0.0.1', 8197), Proxy).serve_forever, daemon=True).start()
log = open(DATA + '/server.log', 'w')
hub = subprocess.Popen([S + '/team-hub-branch'], cwd=W, stdout=log, stderr=log, env={
    **{k: v for k, v in os.environ.items() if k not in ('KV_JIRA', 'JIRA_LOGIN', 'JIRA_BASE')},
    'TEAM_HUB_PORT': '8191', 'TEAM_HUB_BIND': '127.0.0.1', 'TEAM_HUB_DATA_DIR': DATA,
    'TEAM_HUB_WEB_DIR': W + '/web/dist', 'TEAM_HUB_BASE_URL': 'http://127.0.0.1:8191'})
auth = {}


def api(method, path, body=None):
    request = urllib.request.Request('http://127.0.0.1:8191/api' + path, method=method, data=None if body is None else json.dumps(body).encode(),
                                     headers={'content-type': 'application/json', **auth})
    reply = urllib.request.urlopen(request)
    data = reply.read()
    return reply, json.loads(data) if data else None


def db(query):
    connection = sqlite3.connect(f'file:{DATA}/team-hub.db?mode=ro', uri=True)
    try:
        return connection.execute(query).fetchall()
    finally:
        connection.close()


def until(check, limit):
    started = time.time()
    while time.time() - started < limit:
        if check():
            return round(time.time() - started)
        time.sleep(2)
    return 'TIMEOUT'


def here():
    rows = db("SELECT i.key, i.on_board, s.name FROM issue i JOIN issue_type ty ON ty.id = i.type_id JOIN status s ON s.id = i.status_id WHERE ty.level = 'standard' ORDER BY i.number")
    return {key: (bool(on), status) for key, on, status in rows}


def there():
    waiting = set(t.backlog_keys()[0])
    return {f'THKAN-{n}': (f'THKAN-{n}' not in waiting, t.issue(f'THKAN-{n}')['status']) for n in range(1, 12)}


NAMES = {'To Do': 'Do zrobienia', 'In Progress': 'W toku', 'In Review': 'W trakcie weryfikacji', 'Done': 'Gotowe'}


def compare(label):
    a, b = here(), there()
    b = {key: (on, NAMES.get(status, status)) for key, (on, status) in b.items()}
    differs = {key: {'here': a.get(key), 'jira': b[key]} for key in b if a.get(key) != b[key]}
    problems = api('GET', '/m/jira/write-back')[1][0]
    print(label, '| differs:', differs, '| problems:', [(p['issueKey'], p['subject'], p['reason'][:80]) for p in problems['problems']],
          '| conflicts:', len(problems['conflicts']), '| error:', problems['error'], flush=True)


def step(label, work):
    count = len(writes)
    work()
    print(label, '| writes:', writes[count:], flush=True)


try:
    until(lambda: subprocess.run(['curl', '-s', '-o', '/dev/null', 'http://127.0.0.1:8191/'], capture_output=True).returncode == 0, 30)
    reply, session = api('POST', '/setup', {'name': 'Trial Admin', 'email': 'trial@example.com', 'password': 'a-long-enough-password'})
    auth.update({'cookie': reply.headers['set-cookie'].split(';')[0], 'x-csrf-token': session['csrf']})
    api('PUT', '/m/jira/settings', {'baseUrl': 'http://127.0.0.1:8197', 'email': os.environ['JIRA_LOGIN'], 'token': os.environ['KV_JIRA']})
    job = api('POST', '/m/jira/import', {'projectKey': 'THKAN'})[1]
    print('import', until(lambda: api('GET', f"/m/jira/jobs/{job['id']}")[1]['state'] not in ('queued', 'running'), 300), api('GET', f"/m/jira/jobs/{job['id']}")[1]['state'], flush=True)
    projects = [p['key'] for p in api('GET', '/projects')[1]]
    listed = [entry['projectKey'] for entry in api('GET', '/m/jira/write-back')[1]]
    print('projects here', projects, 'write-back list', listed, flush=True)
    assert projects == ['THKAN'] and listed == ['THKAN'], 'only THKAN may be here'
    api('PATCH', '/projects/THKAN', {'boardMode': 'kanban'})
    step('switch on and first round', lambda: (api('PUT', '/m/jira/write-back/THKAN', {'on': True}),
                                                print('  split after s', until(lambda: db('SELECT kanban_backlog FROM project')[0][0] == 1, 150), flush=True), time.sleep(5)))
    compare('1 after the first round (Jira API view: last column counts as board)')
    now = here()
    print('  last column here: THKAN-6', now['THKAN-6'], 'THKAN-7', now['THKAN-7'], '| Jira UI: THKAN-6 hidden (in its backlog), THKAN-7 on the board', flush=True)
    print('  THKAN-3 here', now['THKAN-3'], flush=True)

    def close_in_backlog():
        steps = t.get('/rest/api/3/issue/THKAN-3/transitions')[1]['transitions']
        step_id = next(s for s in steps if s['to']['name'] == 'Done')['id']
        print('  Jira transition', t.write('POST', '/rest/api/3/issue/THKAN-3/transitions', {'transition': {'id': step_id}})[0], flush=True)
        print('  Done here after s', until(lambda: here()['THKAN-3'][1] == 'Gotowe', 420), flush=True)
        time.sleep(5)
    step('2 THKAN-3 closed to Done from Jira\'s backlog', close_in_backlog)
    print('  THKAN-3 here', here()['THKAN-3'], '(expected: backlog, i.e. False)', flush=True)
    compare('2 after the next read')

    print('blocked by the proxy:', blocked, flush=True)
    for line in open(DATA + '/server.log'):
        if 'ERROR' in line or 'panick' in line:
            print('server:', line[:200].rstrip())
finally:
    hub.terminate()
    hub.wait()
