"""Jira calls for the THKAN trial. Every write goes through `write`, which allows only the trial project.

Environment: KV_JIRA (token), JIRA_LOGIN, JIRA_BASE. Nothing secret is printed.
"""
import base64, json, os, re, time, urllib.error, urllib.parse, urllib.request

PROJECT = 'THKAN'
NEVER_BOARDS = {'67', '439'}
BASE = os.environ['JIRA_BASE'].rstrip('/')
HEADERS = {
    'Authorization': 'Basic ' + base64.b64encode(f"{os.environ['JIRA_LOGIN']}:{os.environ['KV_JIRA']}".encode()).decode(),
    'Accept': 'application/json', 'Accept-Language': 'en', 'X-Force-Accept-Language': 'true', 'Content-Type': 'application/json',
}
SHOWN = '(statusCategory != Done OR resolved >= -15d OR statusCategoryChangedDate >= -15d)'
state = {'board': None, 'project_id': None}
log = []


def call(method, path, body=None):
    request = urllib.request.Request(BASE + path, method=method, headers=HEADERS, data=None if body is None else json.dumps(body).encode())
    try:
        reply = urllib.request.urlopen(request, timeout=60)
        status = reply.status
    except urllib.error.HTTPError as error:
        reply, status = error, error.code
    text = reply.read().decode()
    try:
        return status, json.loads(text) if text.strip() else None
    except ValueError:
        return status, text[:300]


def get(path):
    return call('GET', path)


def allowed(path, body):
    """A write is allowed only on the trial project, its issues and its one board."""
    text = json.dumps(body or {})
    keys = re.findall(r'\b[A-Z][A-Z0-9]+-\d+\b', path + ' ' + text)
    if any(not key.startswith(PROJECT + '-') for key in keys):
        return False
    board = re.search(r'/(?:board|backlog)/(\d+)', path)
    if board and (board.group(1) in NEVER_BOARDS or board.group(1) != str(state['board'])):
        return False
    if path == '/rest/api/3/project':
        return (body or {}).get('key') == PROJECT
    if path.startswith('/rest/api/3/issue') and not path.startswith(f'/rest/api/3/issue/{PROJECT}-') and path != '/rest/api/3/issue':
        return False
    if path == '/rest/api/3/issue':
        return str((body or {}).get('fields', {}).get('project', {}).get('id')) == str(state['project_id'])
    return bool(keys or board)


def write(method, path, body=None):
    assert allowed(path, body), f'refused by the guard: {method} {path}'
    status, answer = call(method, path, body)
    log.append((time.strftime('%H:%M:%S'), method, path, status))
    return status, answer


def find_board():
    boards = get(f'/rest/agile/1.0/board?projectKeyOrId={PROJECT}')[1]['values']
    assert len(boards) == 1 and boards[0]['type'] == 'simple' and str(boards[0]['id']) not in NEVER_BOARDS, boards
    state['board'] = boards[0]['id']
    state['project_id'] = get(f'/rest/api/3/project/{PROJECT}')[1]['id']
    return state['board']


def backlog_keys():
    query = urllib.parse.urlencode({'jql': SHOWN, 'fields': 'key', 'startAt': 0, 'maxResults': 100})
    answer = get(f"/rest/agile/1.0/board/{state['board']}/backlog?{query}")[1]
    return [issue['key'] for issue in answer['issues']], answer.get('total')


def searched(last_column_statuses):
    jql = f'project = "{PROJECT}" AND {SHOWN} AND status NOT IN ({", ".join(last_column_statuses)}) ORDER BY Rank ASC'
    answer = get('/rest/api/3/search/jql?' + urllib.parse.urlencode({'jql': jql, 'fields': 'key', 'maxResults': 100}))[1]
    return [issue['key'] for issue in answer['issues']]


def issue(key):
    answer = get(f'/rest/api/3/issue/{key}?fields=status,updated&expand=changelog')[1]
    histories = answer['changelog']['histories']
    return {
        'status': answer['fields']['status']['name'], 'status_id': answer['fields']['status']['id'], 'updated': answer['fields']['updated'],
        'history': [(h['id'], h['author'].get('accountId', '')[-6:], [(i['field'], i.get('fromString'), i.get('toString')) for i in h['items']]) for h in histories],
    }
