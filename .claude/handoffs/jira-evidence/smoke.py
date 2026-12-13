import http.server, urllib.request, urllib.error, threading, subprocess, os, json, time, base64, tempfile, shutil
W='/Users/bartlomiejzimny/Projects/team-hub-jira-write'
down=[False]; log=[]
class P(http.server.BaseHTTPRequestHandler):
    def do(self):
        n=int(self.headers.get('content-length') or 0); body=self.rfile.read(n) if n else None
        if down[0]:
            self.send_response(503); self.send_header('content-length','0'); self.end_headers(); return
        if self.command!='GET': log.append(self.command+' '+self.path)
        r=urllib.request.Request('http://127.0.0.1:8195'+self.path,data=body,method=self.command,headers={k:v for k,v in self.headers.items() if k.lower() not in('host','content-length','connection','accept-encoding')})
        try: a=urllib.request.urlopen(r); s=a.status
        except urllib.error.HTTPError as e: a=e; s=e.code
        d=a.read(); self.send_response(s); self.send_header('content-type',a.headers.get('content-type','application/json')); self.send_header('content-length',str(len(d))); self.end_headers(); self.wfile.write(d)
    do_GET=do_POST=do_PUT=do_DELETE=do
    def log_message(self,*a): pass
px=http.server.ThreadingHTTPServer(('127.0.0.1',8197),P); threading.Thread(target=px.serve_forever,daemon=True).start()
data=tempfile.mkdtemp(); hublog=open(data+'.log','w')
procs=[subprocess.Popen([W+'/target/debug/examples/fake_jira','8195','cloud'],stdout=subprocess.DEVNULL),
 subprocess.Popen([W+'/target/debug/team-hub'],cwd=W,env={**os.environ,'TEAM_HUB_PORT':'8191','TEAM_HUB_BIND':'127.0.0.1','TEAM_HUB_DATA_DIR':data,'TEAM_HUB_WEB_DIR':W+'/web/dist','TEAM_HUB_BASE_URL':'http://127.0.0.1:8191'},stdout=hublog,stderr=hublog)]
auth={}
def api(m,p,b=None,ok=True):
    r=urllib.request.Request('http://127.0.0.1:8191/api'+p,method=m,data=None if b is None else json.dumps(b).encode(),headers={'content-type':'application/json',**auth})
    try: a=urllib.request.urlopen(r)
    except urllib.error.HTTPError as e:
        raise SystemExit(f'{m} {p} {e.code} {e.read()[:300]}')
    d=a.read(); return a,(json.loads(d) if d else None)
basic={'authorization':'Basic '+base64.b64encode(b'admin@example.com:demo-token-1234').decode(),'content-type':'application/json'}
def jira(m,p,b=None):
    a=urllib.request.urlopen(urllib.request.Request('http://127.0.0.1:8195/rest/api/3'+p,method=m,data=None if b is None else json.dumps(b).encode(),headers=basic)); d=a.read(); return json.loads(d) if d else None
def until(f,limit):
    t=time.time()
    while time.time()-t<limit:
        if f(): return round(time.time()-t,1)
        time.sleep(.3)
    return 'TIMEOUT'
try:
    time.sleep(4)
    a,s=api('POST','/setup',{'name':'Ada Admin','email':'ada@example.com','password':'a-long-enough-password'})
    auth.update({'cookie':a.headers['set-cookie'].split(';')[0],'x-csrf-token':s['csrf']})
    api('PUT','/m/jira/settings',{'baseUrl':'http://127.0.0.1:8197','email':'admin@example.com','token':'demo-token-1234'})
    _,j=api('POST','/m/jira/import',{'projectKey':'WEB'})
    until(lambda: api('GET',f"/m/jira/jobs/{j['id']}")[1]['state'] not in('queued','running'),60)
    print('import',api('GET',f"/m/jira/jobs/{j['id']}")[1]['state'])
    api('PUT','/m/jira/write-back/WEB',{'on':True})
    state=lambda: api('GET','/m/jira/write-back')[1][0]
    err=lambda: state().get('error')
    time.sleep(3)
    api('PATCH','/issues/WEB-5',{'summary':'From the hub'})
    print('hub->jira s:',until(lambda: jira('GET','/issue/WEB-5?fields=summary&expand=changelog')['fields']['summary']=='From the hub',30), 'error',err())
    down[0]=True
    api('PATCH','/issues/WEB-6',{'summary':'While down'})
    print('503 shown s:',until(lambda: err(),30), err())
    time.sleep(2); down[0]=False; jira('PUT','/issue/WEB-7',{'fields':{'summary':'From Jira'}})
    t=time.time()
    print('error cleared s:',until(lambda: not err(),150))
    print('sent after s:',until(lambda: jira('GET','/issue/WEB-6?fields=summary&expand=changelog')['fields']['summary']=='While down',60))
    print('jira->hub s:',until(lambda: 'From Jira' in json.dumps(api('GET','/issues/WEB-7')[1]),330))
    # two-step: create then edit at once
    meta=api('GET','/projects/WEB')[1]
    _,n=api('POST','/issues',{'projectKey':'WEB','typeId':[x for x in meta['types'] if x['level']=='standard'][0]['id'],'summary':'Made here'})
    key=n.get('key') or n['issue']['key']
    api('PATCH','/issues/'+key,{'points':5,'labels':['fresh'],'summary':'Made and renamed'})
    print('create+edit',key,until(lambda: jira('GET',f'/issue/{key}?fields=*all&expand=changelog')['fields']['summary']=='Made and renamed',30),jira('GET',f'/issue/{key}?fields=*all&expand=changelog')['fields']['labels'])
    time.sleep(3); st=state(); print('conflicts',len(st['conflicts']),'problems',st['problems'],'error',st.get('error'))
    print(log)
finally:
    for p in procs: p.terminate()
    for p in procs: p.wait()
    print(''.join(l for l in open(data+'.log') if 'ERROR' in l or 'panick' in l)[:800])
    shutil.rmtree(data,ignore_errors=True); os.remove(data+'.log')
