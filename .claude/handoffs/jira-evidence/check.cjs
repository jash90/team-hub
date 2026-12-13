const fs=require('fs');const Ajv=require('ajv-draft-04').default||require('ajv-draft-04');
const schema=JSON.parse(fs.readFileSync(process.argv[2]));const v=new Ajv({strict:false,validateFormats:false}).compile(schema);
const rows=fs.readFileSync(process.argv[3],'utf8').trim().split('\n').map(l=>JSON.parse(l));
rows.sort((a,b)=>a.md.length-b.md.length);
const good=x=>v(x);
// control: what Jira must refuse
const d=c=>({version:1,type:'doc',content:c}),t=(x,m)=>({type:'text',text:x,...(m?{marks:m.map(y=>({type:y}))}:{})}),p=(...c)=>({type:'paragraph',content:c});
console.log('controls: valid',good(d([p(t('a'))])),'| empty text',good(d([p(t(''))])),'| code+strong',good(d([p(t('a',['code','strong']))])),'| quote in item',good(d([{type:'bulletList',content:[{type:'listItem',content:[p(t('a')),{type:'blockquote',content:[p(t('b'))]}]}]}])),'| panel in item',good(d([{type:'bulletList',content:[{type:'listItem',content:[p(t('a')),{type:'panel',attrs:{panelType:'info'},content:[p(t('b'))]}]}]}])),'| taskList in item',good(d([{type:'bulletList',content:[{type:'listItem',content:[p(t('a')),{type:'taskList',attrs:{localId:'x'},content:[{type:'taskItem',attrs:{localId:'y',state:'TODO'},content:[t('b')]}]}]}]}])),'| codeBlock in panel',good(d([{type:'panel',attrs:{panelType:'info'},content:[{type:'codeBlock',content:[t('b')]}]}])),'| codeBlock first in item',good(d([{type:'bulletList',content:[{type:'listItem',content:[{type:'codeBlock',content:[t('b')]}]}]}])),'| tip panel',good(d([{type:'panel',attrs:{panelType:'tip'},content:[p(t('b'))]}])));
const seen=new Set(),bad=[];for(const r of rows){const k=JSON.stringify(r.adf);if(seen.has(k))continue;seen.add(k);if(!good(r.adf))bad.push(r)}
console.log('rows',rows.length,'distinct',seen.size,'invalid',bad.length,'unstable1',rows.filter(r=>!r.stable1).length,'unstable2',rows.filter(r=>!r.stable2).length);
for(const r of bad.slice(0,25))console.log('BAD',JSON.stringify(r.md),'=>',JSON.stringify(r.adf.content).slice(0,200));
for(const r of rows.filter(r=>!r.stable2).slice(0,10))console.log('UNSTABLE2',JSON.stringify(r.md),'->',JSON.stringify(r.back).slice(0,110));
for(const r of rows.filter(r=>!r.stable1&&r.stable2).slice(0,20))console.log('UNSTABLE1',JSON.stringify(r.md),'->',JSON.stringify(r.back).slice(0,110));
