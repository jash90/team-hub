import json, sys, time
sys.path.insert(0, '.')
import trial as t

b = t.find_board()
print('enable backlog', t.write('PUT', f'/rest/agile/1.0/board/{b}/features', {'boardId': b, 'feature': 'jsw.agility.backlog', 'enabling': True})[0])
time.sleep(3)
features = t.get(f'/rest/agile/1.0/board/{b}/features')[1]
print({x['feature']: x['state'] for x in features['features'] if x['feature'] in ('jsw.agility.backlog', 'jsw.agility.sprints')})

# key number -> (on board, status)
WANTED = {1: (False, 'To Do'), 2: (False, 'In Progress'), 3: (True, 'In Progress'), 4: (True, 'In Review'), 5: (False, 'To Do'),
          6: (True, 'Done'), 7: (False, 'Done'), 8: (True, 'To Do'), 9: (True, 'To Do'), 10: (False, 'In Review')}
for number in WANTED:
    status, answer = t.write('POST', '/rest/api/3/issue', {'fields': {'project': {'id': t.state['project_id']}, 'issuetype': {'name': 'Task'}, 'summary': f'Trial issue {number}'}})
    assert status == 201 and answer['key'] == f'THKAN-{number}', (status, answer)
time.sleep(5)
waiting, total = t.backlog_keys()
print('after creation, backlog', waiting, total)

for number, (on_board, _) in WANTED.items():
    key = f'THKAN-{number}'
    there = key not in waiting
    if on_board != there:
        print('move', key, t.write('POST', f'/rest/agile/1.0/{"board" if on_board else "backlog"}/{b}/issue', {'issues': [key]})[0])

for number, (_, name) in WANTED.items():
    key = f'THKAN-{number}'
    if t.issue(key)['status'] == name:
        continue
    steps = t.get(f'/rest/api/3/issue/{key}/transitions')[1]['transitions']
    step = next(s for s in steps if s['to']['name'] == name)
    print('status', key, name, t.write('POST', f'/rest/api/3/issue/{key}/transitions', {'transition': {'id': step['id']}})[0])

time.sleep(10)
waiting, total = t.backlog_keys()
print('backlog', waiting, total)
for number, (on_board, name) in WANTED.items():
    key = f'THKAN-{number}'
    now = t.issue(key)
    print(key, 'wanted', 'board' if on_board else 'backlog', name, '| is', 'backlog' if key in waiting else 'board', now['status'])
json.dump(t.log, open('setup-log.json', 'w'))
