const fs=require('fs');const rows=fs.readFileSync(process.argv[2],'utf8').trim().split('\n').map(l=>JSON.parse(l));
let out=[];for(const r of rows){let c=0;const walk=(n,code)=>{code=code||n.type==='codeBlock';if(!code&&n.type==='text'&&/@anna/.test(n.text)&&!(n.marks||[]).some(m=>m.type==='link'||m.type==='code'))c++;(n.content||[]).forEach(x=>walk(x,code))};walk(r.adf,false);if(c)out.push(r)}
console.log('plain @anna outside link, code and code block:',out.length);out.sort((a,b)=>a.md.length-b.md.length).slice(0,4).forEach(r=>console.log(JSON.stringify(r.md).slice(0,220)));
