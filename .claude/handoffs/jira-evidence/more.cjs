const fs=require('fs');const rows=fs.readFileSync(process.argv[2],'utf8').trim().split('\n').map(l=>JSON.parse(l));
const words=s=>[...new Set(s.match(/zq[0-9a-z]+?x(?![0-9a-z])/g)||[])];
const lost=rows.filter(r=>{const j=JSON.stringify(r.adf);return words(r.md).some(x=>!j.includes(x))});
console.log('lost',lost.length,'without ~~~~ fence',lost.filter(r=>!/~~~/.test(r.md)).length);
lost.filter(r=>!/~~~/.test(r.md)).sort((a,b)=>a.md.length-b.md.length).slice(0,5).forEach(r=>{const j=JSON.stringify(r.adf);console.log(words(r.md).filter(x=>!j.includes(x)),JSON.stringify(r.md).slice(0,400))});
// mentions: compare against occurrences left as plain text in nodes without a link or code mark
let bad=0,ex=[];const strip=r=>{let c=0;const walk=n=>{if(n.type==='text'&&/@anna/.test(n.text)&&!(n.marks||[]).some(m=>m.type==='link'||m.type==='code'))c++;(n.content||[]).forEach(walk)};walk(r.adf);return c};
for(const r of rows){if(strip(r)){bad++;ex.push(r)}}console.log('plain @anna outside links/code',bad);
ex.sort((a,b)=>a.md.length-b.md.length).slice(0,5).forEach(r=>console.log('PLAIN',JSON.stringify(r.md).slice(0,260)));
// first difference for unstable documents
const diff=(a,b,p)=>{if(JSON.stringify(a)===JSON.stringify(b))return null;if(a&&b&&a.content&&b.content&&a.type===b.type){for(let i=0;i<Math.max(a.content.length,b.content.length);i++){const d=diff(a.content[i],b.content[i],p+'/'+a.type);if(d)return d}}return p+' | '+JSON.stringify(a||null).slice(0,130)+' || '+JSON.stringify(b||null).slice(0,130)};
const kinds={};rows.filter(r=>!r.stable1).forEach(r=>{const d=diff(r.adf,r.adf2,'');const a=d.split(' | ')[1]||'';const b=(d.split(' || ')[1]||'');const t=s=>(s.match(/"type":"(\w+)"/g)||['none']).pop();const key=d.split(' | ')[0].split('/').slice(-1)+': '+t(a)+' -> '+t(b);(kinds[key]=kinds[key]||[]).push(d)});
for(const[k,a]of Object.entries(kinds).sort((x,y)=>y[1].length-x[1].length).slice(0,10))console.log(a.length,k,'\n   ',a.sort((x,y)=>x.length-y.length)[0].slice(0,330));
