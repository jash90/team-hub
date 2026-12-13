import json, sys, time
sys.path.insert(0, '.')
import trial as t

b = t.find_board()
LAST = ['10340']
results = []


def look(key):
    waiting, total = t.backlog_keys()
    return {'backlog': key in waiting, 'search': key in t.searched(LAST), 'total': total, **t.issue(key)}


def move(name, key, to, keys=None, then=None):
    before = look(key)
    path = f'/rest/agile/1.0/{"board" if to == "board" else "backlog"}/{b}/issue'
    started = time.time()
    status, answer = t.write('POST', path, {'issues': keys or [key]})
    if then:
        steps = t.get(f'/rest/api/3/issue/{key}/transitions')[1]['transitions']
        step = next(s for s in steps if s['to']['name'] == then)
        print('  then', then, t.write('POST', f'/rest/api/3/issue/{key}/transitions', {'transition': {'id': step['id']}})[0])
    seen = None
    while time.time() - started < 150:
        now = look(key)
        if now['backlog'] == (to == 'backlog'):
            seen = round(time.time() - started)
            break
        time.sleep(5)
    time.sleep(3)
    after = look(key)
    fresh = [h for h in after['history'] if h[0] not in {x[0] for x in before['history']}]
    row = {'case': name, 'key': key, 'to': to, 'http': status, 'answer': answer, 'listed_after_s': seen,
           'backlog': [before['backlog'], after['backlog']], 'search': [before['search'], after['search']],
           'status': [before['status'], after['status']], 'updated_changed': before['updated'] != after['updated'], 'new_history': fresh}
    results.append(row)
    print(json.dumps(row, ensure_ascii=False))


move('A backlog->board, To Do', 'THKAN-1', 'board')
move('B backlog->board, In Progress', 'THKAN-2', 'board')
move('B2 backlog->board, In Review', 'THKAN-10', 'board')
move('C board->backlog, In Progress', 'THKAN-3', 'backlog')
move('D board again, already there, In Review', 'THKAN-4', 'board')
move('D2 backlog again, already there, To Do', 'THKAN-5', 'backlog')
move('E backlog->board, then status In Progress', 'THKAN-5', 'board', then='In Progress')
move('F board->backlog, Done (last column)', 'THKAN-6', 'backlog')
move('F2 board, Done, hidden from the backlog listing', 'THKAN-7', 'board')
move('C2 board->backlog->board, In Progress', 'THKAN-3', 'board')
move('H unknown key', 'THKAN-999', 'board') if False else None
status, answer = t.write('POST', f'/rest/agile/1.0/board/{b}/issue', {'issues': ['THKAN-999']})
print(json.dumps({'case': 'H unknown key alone', 'http': status, 'answer': answer}))
status, answer = t.write('POST', f'/rest/agile/1.0/backlog/{b}/issue', {'issues': ['THKAN-9', 'THKAN-999']})
print(json.dumps({'case': 'H2 known and unknown to backlog', 'http': status, 'answer': answer, 'THKAN-9 in backlog': 'THKAN-9' in t.backlog_keys()[0]}))
json.dump({'results': results, 'log': t.log}, open('cases-result.json', 'w'), ensure_ascii=False, indent=1)
