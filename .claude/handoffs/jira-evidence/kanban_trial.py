"""Trial of moves between board and backlog on a disposable project. Reads only, unless --write.

  source /tmp/kv_secrets/jira.env; export JIRA_BASE=… JIRA_LOGIN=…
  python3 kanban_trial.py read THKAN-2              # status, side, history
  python3 kanban_trial.py board THKAN-2 --write     # POST board/{b}/issue, read before and after
  python3 kanban_trial.py backlog THKAN-3 --write
"""
import base64, json, os, re, sys, time, urllib.error, urllib.parse, urllib.request

PROJECT = 'THKAN'
NEVER = {'67', '439'}
BASE = os.environ['JIRA_BASE'].rstrip('/')
HEADERS = {'Authorization': 'Basic ' + base64.b64encode(f"{os.environ['JIRA_LOGIN']}:{os.environ['KV_JIRA']}".encode()).decode(),
           'Accept': 'application/json', 'Accept-Language': 'en', 'X-Force-Accept-Language': 'true', 'Content-Type': 'application/json'}
J = '(statusCategory != Done OR resolved >= -15d OR statusCategoryChangedDate >= -15d)'


def call(method, path, body=None):
    request = urllib.request.Request(BASE + path, method=method, headers=HEADERS, data=None if body is None else json.dumps(body).encode())
    try:
        reply = urllib.request.urlopen(request, timeout=60)
        status = reply.status
    except urllib.error.HTTPError as error:
        reply, status = error, error.code
    text = reply.read().decode()
    return status, json.loads(text) if text.strip().startswith(('{', '[')) else text


def board():
    boards = call('GET', f'/rest/agile/1.0/board?projectKeyOrId={PROJECT}')[1]['values']
    assert len(boards) == 1 and boards[0]['type'] == 'simple' and str(boards[0]['id']) not in NEVER, boards
    return boards[0]['id']


def state(b, key):
    issue = call('GET', f'/rest/api/3/issue/{key}?fields=status,updated&expand=changelog')[1]
    backlog = call('GET', f'/rest/agile/1.0/board/{b}/backlog?fields=key&startAt=0&maxResults=100&jql=' + urllib.parse.quote(J))[1]
    history = [(h['id'], h['author'].get('accountId'), [(i['field'], i.get('fromString'), i.get('toString')) for i in h['items']]) for h in issue.get('changelog', {}).get('histories', [])]
    return {'status': issue.get('fields', {}).get('status', {}).get('name'), 'updated': issue.get('fields', {}).get('updated'),
            'in backlog': key in {i['key'] for i in backlog['issues']}, 'total': backlog['total'], 'history': history[:3]}


what, key = sys.argv[1:3]
assert what in ('read', 'board', 'backlog') and re.fullmatch(PROJECT + r'-\d+', key), 'only issues of the trial project'
b = board()
print('before', json.dumps(state(b, key), ensure_ascii=False))
if what != 'read':
    assert '--write' in sys.argv, 'nothing is sent without --write'
    print(call('POST', f'/rest/agile/1.0/board/{b}/issue' if what == 'board' else f'/rest/agile/1.0/backlog/{b}/issue', {'issues': [key]}))
    start = time.time()
    while time.time() - start < 300:
        now = state(b, key)
        if now['in backlog'] == (what == 'backlog'):
            break
        time.sleep(10)
    print('after', round(time.time() - start), 's', json.dumps(now, ensure_ascii=False))
